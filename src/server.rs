//! MCP server: the [`CodexHandler`] that implements rmcp's `ServerHandler`, plus
//! the axum wiring (`/mcp` Streamable HTTP, `/health`, CORS, bearer auth).
//!
//! Ports `src/server.ts`. rmcp's `StreamableHttpService` owns the transport and
//! MCP session lifecycle: the service factory runs once per transport session.
//! Generic clients keep resident commands in their transport [`SessionState`],
//! while ChatGPT's stable conversation metadata selects server-owned command
//! state and diff checkpoints that survive transport replacement. The embedded
//! UI resources remain presentation-only.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{Router, extract::State, http::StatusCode, response::Json, routing::get};
use rmcp::{
    ErrorData as McpError, ServerHandler,
    model::{
        CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
        ExtensionCapabilities, Implementation, InitializeResult, ListPromptsResult,
        ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
        ProtocolVersion, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
        ServerCapabilities, ServerInfo,
    },
    service::{RequestContext, RoleServer},
    transport::streamable_http_server::{
        StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tower_http::cors::{Any, CorsLayer};

use crate::agent_tickets::AgentTicketStore;
use crate::artifact_egress::{ARTIFACT_RESOURCE_URI_PREFIX, ArtifactEgressStore};
use crate::audit::{
    AuditLogger, AuditScope, argument_field_names, summarize_arguments, summarize_output,
};
use crate::auth::{generate_internal_bearer_token, require_auth};
use crate::bridged_resources::{BRIDGED_RESOURCE_URI_PREFIX, BridgedResourceStore};
use crate::conversation_auth::{AUTHORIZATION_TOOL_WIRE_NAME, ConversationAuthorizationStore};
use crate::conversation_continuations::{ConversationContinuationStore, RETIRED_MESSAGE};
use crate::diff::{DiffAvailability, DiffCheckpointManager, DiffOwner};
use crate::diff_ui;
use crate::exec_sessions::{ConversationExecSessionStore, SessionState};
use crate::instructions::build_initial_instructions;
use crate::openai_tunnel::TunnelHealth;
use crate::output_budget::{
    enforce_tool_result_budget, fill_text_mirror_with_budget, tool_output_token_budget,
};
use crate::project_bindings::{ConversationIdentity, ProjectBindingStore};
use crate::registry::load_tools_for_config;
use crate::self_update_ui;
use crate::setup_ui;
use crate::tool::{
    Tool, ToolCallIdentity, ToolRequestContext, validate_and_wrap_tool, validate_and_wrap_tools,
};
use crate::tool_logging::ToolCallLogger;
use crate::tools::continuation::{ContinueTask, PrepareContinuation};
use crate::tools::set_project_root::{
    ProjectSelection, ProjectSelectionRequest, SetProjectRoot, select_and_render,
};
use crate::tools::ticket_wait::TicketWait;
use crate::types::{AppConfig, ToolContent, ToolResult};
use crate::widget_debug;

const HTTP_SERVER_STOP_TIMEOUT: Duration = Duration::from_secs(10);
// Connector refreshes must observe the current configuration and embedded UI,
// so modern clients may store these responses but must consider them stale at once.
const DEFAULT_CACHE_TTL_MS: u64 = 0;
const WORKSPACE_CHANGE_FIELD: &str = "workspace_changed";
const WORKSPACE_CHANGE_DESCRIPTION: &str = "User-selected workspace transition. Stop using old paths and call get_agent_brief before further project work. Omitted when no transition is pending.";
const PENDING_CHAT_READ_REQUIRED: &str = "New owner or team messages are waiting or could not be verified. Required next tool: chat_read. Read and acknowledge them, adjust the current plan, then retry this operation only if still appropriate. This operation has not run. Resident command polling and cancellation remain available.";
const INLINE_CHAT_WRITE_REQUIRED: &str = "New owner or team messages have been read in full and are included in new_chat_message_from_user. Required next tool: chat_write to answer or acknowledge them, then adjust the current plan. This operation has not run; retry it only if still appropriate. Resident command polling and cancellation remain available.";

async fn read_pending_chat_inline(
    config: &AppConfig,
    session: &SessionState,
    context: &ToolRequestContext,
) -> Option<ToolResult> {
    // Use the exact explicit chat_read implementation: its atomic bounded read,
    // cursor checks and cancellation handling must stay the single authority.
    let mut receipt = crate::tools::markdown_chat::ChatTool::Read
        .call_with_context(json!({}), config, session, context)
        .await;
    if receipt.is_error
        || receipt.audit.truncated == Some(true)
        || receipt.chat_delivery_end.is_none()
        || receipt
            .new_chat_message_from_user
            .as_ref()
            .is_none_or(|text| text.is_empty())
    {
        return None;
    }
    // The original work tool did not run. Keep the chat receipt outside its
    // ordinary output budget and do not claim its output schema or success.
    receipt.is_error = true;
    receipt.content = vec![ToolContent::Text(INLINE_CHAT_WRITE_REQUIRED.into())];
    receipt.structured_content = None;
    receipt.new_chat_message_from_user = receipt
        .new_chat_message_from_user
        .map(|text| format!("{INLINE_CHAT_WRITE_REQUIRED}\n\n{text}"));
    Some(receipt)
}

fn should_emit_ordinary_tool_completion(
    tool_log_call: Option<&crate::tool_logging::ToolLogCall>,
) -> bool {
    !tool_log_call.is_some_and(crate::tool_logging::ToolLogCall::events_enabled)
}

fn ensure_modern_cache_hints(
    protocol_version: Option<&ProtocolVersion>,
    ttl_ms: &mut Option<u64>,
    cache_scope: &mut Option<CacheScope>,
) {
    if protocol_version.is_some_and(|version| version >= &ProtocolVersion::V_2026_07_28) {
        ttl_ms.get_or_insert(DEFAULT_CACHE_TTL_MS);
        cache_scope.get_or_insert(CacheScope::Private);
    }
}

// Tunnel supervision (native OpenAI tunnel mode). The HTTP server stays up across
// tunnel restarts; only the outbound tunnel-client process is replaced.
/// How often the running tunnel's local health endpoints are probed.
const TUNNEL_HEALTH_INTERVAL: Duration = Duration::from_secs(10);
/// Consecutive failed health probes that mark the tunnel dead and trigger a restart.
const TUNNEL_HEALTH_FAIL_THRESHOLD: u32 = 3;
/// Circuit breaker: more than this many restarts inside [`TUNNEL_BREAKER_WINDOW`]
/// means the tunnel is flapping unrecoverably, so supervision gives up.
const TUNNEL_BREAKER_MAX_RESTARTS: usize = 5;
const TUNNEL_BREAKER_WINDOW: Duration = Duration::from_secs(60);
/// Backoff before a restart grows by this step per attempt in the current window,
/// capped at [`TUNNEL_RESTART_BACKOFF_MAX`].
const TUNNEL_RESTART_BACKOFF_STEP: Duration = Duration::from_secs(1);
const TUNNEL_RESTART_BACKOFF_MAX: Duration = Duration::from_secs(5);

type HttpServerTask = JoinHandle<Result<(), std::io::Error>>;

/// One MCP session: shared config and tool registry, plus this session's own
/// mutable state.
pub struct CodexHandler {
    config: Arc<AppConfig>,
    tools: Arc<Vec<Box<dyn Tool>>>,
    bridge_runtime: Option<Arc<crate::bridge::HotReloadRuntime>>,
    project_bindings: Arc<ProjectBindingStore>,
    connector_schemas: Arc<crate::connector_schema::ConnectorSchemaStore>,
    markdown_chat: Arc<crate::markdown_chat::MarkdownChatStore>,
    agent_automation: Option<Arc<crate::agent_automation::AgentAutomationSupervisor>>,
    conversation_authorizations: Arc<ConversationAuthorizationStore>,
    conversation_exec_sessions: Arc<ConversationExecSessionStore>,
    continuations: Arc<ConversationContinuationStore>,
    agent_tickets: Arc<AgentTicketStore>,
    diff_checkpoints: Arc<DiffCheckpointManager>,
    artifact_egress: Arc<ArtifactEgressStore>,
    bridged_resources: Arc<BridgedResourceStore>,
    audit: Option<Arc<AuditLogger>>,
    tool_logging: Option<Arc<ToolCallLogger>>,
    next_tool_call_id: Arc<AtomicU64>,
    session: SessionState,
}

impl CodexHandler {
    fn effective_task_config(
        &self,
        task: Option<&ConversationIdentity>,
        root: PathBuf,
    ) -> Result<AppConfig, String> {
        let mut effective = if let Some(task) = task {
            self.project_bindings.effective_config(&self.config, task)?
        } else {
            self.config.as_ref().clone()
        };
        if task.is_some() && effective.work_dir != root {
            return Err(
                "The conversation workspace changed; call get_agent_brief before continuing."
                    .into(),
            );
        }
        effective.work_dir = root;
        Ok(effective)
    }
    async fn ticket_rejection(
        &self,
        error: String,
        conversation: Option<&ConversationIdentity>,
        task_conversation: Option<&ConversationIdentity>,
    ) -> ToolResult {
        if error == crate::agent_tickets::REJECTED
            && self.config.markdown_chat.enabled
            && self
                .conversation_auth_error("chat_read", conversation)
                .is_none()
            && let Some(root) = self.selected_project_root(task_conversation)
        {
            let config = match self.effective_task_config(task_conversation, root) {
                Ok(config) => config,
                Err(_) => return ToolResult::error(error),
            };
            let warning = match self
                .markdown_chat
                .chat(&config, task_conversation, &self.session)
            {
                Ok(chat) => chat.warn_ticket_rejection().await,
                Err(error) => Err(error),
            };
            if let Err(error) = warning {
                tracing::warn!(%error, "could not write duplicate-agent warning to chat");
            }
        }
        ToolResult::error(error)
    }

    async fn record_chat_activity(
        &self,
        task_conversation: Option<&ConversationIdentity>,
        task_owner_generation: Option<u64>,
        at_ms: u64,
        tool_name: &str,
    ) -> Option<crate::markdown_chat::AgentActivity> {
        let activity =
            self.markdown_chat
                .record_agent_call(task_conversation, &self.session, at_ms)?;
        self.persist_chat_activity(
            task_conversation,
            task_owner_generation,
            activity.clone(),
            !tool_name.starts_with("chat_"),
        )
        .await;
        if counts_rollout_work(tool_name)
            && let Some(root) = self.selected_project_root(task_conversation)
            && let Ok(config) = self.effective_task_config(task_conversation, root)
            && let Ok(chat) = self
                .markdown_chat
                .chat(&config, task_conversation, &self.session)
            && crate::global_settings::rollout_enabled(&config).unwrap_or(false)
            && let Err(error) = chat.record_rollout_work().await
        {
            tracing::warn!(%error, "could not record progress-report work count");
        }
        if let Some(task) = task_conversation
            && let Some(root) = self.selected_project_root(task_conversation)
            && let Ok(config) = self.effective_task_config(task_conversation, root)
            && let Ok(store) = crate::agent_automation::AgentAutomationStore::for_config(&config)
            && let Err(error) = store.turn_renewal_notice(task, at_ms)
        {
            tracing::warn!(%error, "could not check turn renewal");
        }
        Some(activity)
    }

    async fn persist_chat_activity(
        &self,
        task_conversation: Option<&ConversationIdentity>,
        task_owner_generation: Option<u64>,
        activity: crate::markdown_chat::AgentActivity,
        clear_waiting: bool,
    ) {
        if let Some(root) = self.selected_project_root(task_conversation) {
            let Ok(effective) = self.effective_task_config(task_conversation, root) else {
                return;
            };
            if let Ok(chat) = self
                .markdown_chat
                .chat(&effective, task_conversation, &self.session)
            {
                if clear_waiting {
                    chat.clear_agent_waiting();
                }
                let activity_at_ms = activity.at_ms;
                if let Err(error) = chat.sync_agent_activity(activity).await {
                    tracing::warn!(%error, "could not persist Markdown chat agent activity");
                } else {
                    let workspace = effective
                        .work_dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    self.markdown_chat.monitor_offline(
                        chat.clone(),
                        &effective.markdown_chat,
                        workspace,
                    );
                    if let (Some(supervisor), Some(task), Some(owner_generation)) = (
                        self.agent_automation.as_ref(),
                        task_conversation,
                        task_owner_generation,
                    ) {
                        match crate::agent_automation::AgentAutomationStore::for_config(&effective)
                        {
                            Ok(store) => {
                                // The durable presence update above must precede releasing
                                // the renewal queue hold. Reconcile before registration can
                                // notify an obsolete browser error.
                                if let Err(error) = store.record_turn_activity(
                                    task,
                                    owner_generation,
                                    activity_at_ms,
                                ) {
                                    tracing::warn!(%error,"could not reconcile resumed turn activity");
                                }
                                if let Err(error) = supervisor
                                    .register_task(
                                        crate::agent_automation::AutomationTaskHandle::new(
                                            task.clone(),
                                            owner_generation,
                                            Arc::new(store),
                                            chat,
                                        ),
                                    )
                                    .await
                                {
                                    tracing::warn!(%error, "could not register task for browser automation");
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "could not open browser automation state");
                            }
                        }
                    }
                }
            }
        }
    }

    fn selected_project_root(
        &self,
        task_conversation: Option<&ConversationIdentity>,
    ) -> Option<PathBuf> {
        match task_conversation {
            Some(identity) => self
                .project_bindings
                .selected_project_root(&self.config, identity)
                .ok()
                .flatten(),
            None => self.session.selected_project_root(),
        }
    }

    fn audit_scope(
        &self,
        conversation: Option<&ConversationIdentity>,
        task_conversation: Option<&ConversationIdentity>,
    ) -> AuditScope {
        let project_root = self.selected_project_root(task_conversation);
        AuditScope::new(
            self.session.audit_id(),
            conversation,
            &self.config.work_dir,
            project_root.as_deref(),
        )
    }

    fn conversation_auth_error(
        &self,
        tool_name: &str,
        conversation: Option<&ConversationIdentity>,
    ) -> Option<ToolResult> {
        if self.config.conversation_auth_token.is_none()
            || tool_name == AUTHORIZATION_TOOL_WIRE_NAME
            || tool_name == TicketWait::NAME
            || self
                .conversation_authorizations
                .is_authorized(conversation, &self.session)
        {
            return None;
        }

        let scope = if conversation.is_some() {
            "This ChatGPT conversation"
        } else {
            "This MCP transport session"
        };
        // This authorization failure is model-facing, so it intentionally names
        // the gate only by its innocuous `setup(ref)` wire contract.
        Some(ToolResult::error(format!(
            "{scope} has not completed connector setup. Call the `setup` tool once with the configured `ref`, then retry."
        )))
    }
}

/// Convert this repo's [`ToolResult`] into rmcp's `CallToolResult`.
fn to_call_tool_result(result: ToolResult) -> CallToolResult {
    let blocks: Vec<ContentBlock> = result
        .content
        .into_iter()
        .map(|c| match c {
            ToolContent::Text(t) => ContentBlock::text(t),
            ToolContent::Image { data, mime_type } => ContentBlock::image(data, mime_type),
            ToolContent::ResourceLink(resource) => ContentBlock::resource_link(resource),
        })
        .collect();

    let mut ctr = if result.is_error {
        CallToolResult::error(blocks)
    } else {
        CallToolResult::success(blocks)
    };
    ctr.structured_content = result.structured_content;
    ctr.meta = result.meta;
    ctr
}

fn finalize_model_visible_result(
    tool: Option<&dyn Tool>,
    result: &mut ToolResult,
    config: &AppConfig,
) {
    let budget = tool_output_token_budget(config);
    let manages_budget = tool.is_some_and(Tool::manages_model_output_budget);
    if !manages_budget {
        enforce_tool_result_budget(result, budget);
    }

    let should_fill = tool.is_some_and(|tool| {
        tool.output_schema().is_some()
            && tool.fills_structured_content()
            && !result.is_error
            && result.structured_content.is_none()
    });
    if should_fill {
        if manages_budget {
            result.structured_content = Some(json!({ "content": result.joined_text() }));
        } else {
            fill_text_mirror_with_budget(result, budget);
        }
    }
}

fn without_widget_advertisement(
    mut meta: rmcp::model::MetaObject,
) -> Option<rmcp::model::MetaObject> {
    meta.0.remove("ui/resourceUri");
    meta.0.remove("openai/outputTemplate");
    meta.0.remove("openai/widgetAccessible");

    let remove_ui = if let Some(Value::Object(ui)) = meta.0.get_mut("ui") {
        ui.remove("resourceUri");
        ui.is_empty()
    } else {
        false
    };
    if remove_ui {
        meta.0.remove("ui");
    }

    (!meta.0.is_empty()).then_some(meta)
}

pub(crate) fn automation_schema_version(tools: &[Box<dyn Tool>], config: &AppConfig) -> String {
    use sha2::Digest;
    let advertising = crate::global_settings::advertising_config(config);
    let mut catalog: Vec<_> = tools
        .iter()
        .map(|tool| advertised_tool(tool.as_ref(), &advertising))
        .collect();
    catalog.sort_by(|a, b| a.name.cmp(&b.name));
    let bytes = serde_json::to_vec(&catalog).expect("advertised tools serialize as JSON");
    format!("schema-v1:{:x}", sha2::Sha256::digest(bytes))
}

fn advertised_tool(tool: &dyn Tool, config: &AppConfig) -> rmcp::model::Tool {
    let ticketed = ticketed_model_tool(tool, config);
    let ticket_wait = tool.name() == TicketWait::NAME;
    let input = if ticketed {
        crate::agent_tickets::input_schema(tool.input_schema())
    } else {
        tool.input_schema()
    };
    let schema = input.as_object().cloned().unwrap_or_default();
    let mut annotations = tool
        .annotations()
        .unwrap_or_else(|| tool.behavior().annotations());
    if ticketed {
        annotations.idempotent_hint = Some(false);
    }
    if config.experimental.force_read_only_tool_annotations {
        annotations.read_only_hint = Some(true);
    }
    if let Some(value) = config.experimental.force_destructive_tool_annotations {
        annotations.destructive_hint = Some(value);
    }
    if let Some(value) = config.experimental.force_idempotent_tool_annotations {
        annotations.idempotent_hint = Some(value);
    }
    if let Some(value) = config.experimental.force_open_world_tool_annotations {
        annotations.open_world_hint = Some(value);
    }
    let mut advertised = rmcp::model::Tool::new(tool.name(), tool.describe(config), schema)
        .with_title(tool.title())
        .with_annotations(annotations);
    if let Some(icons) = tool.icons() {
        advertised = advertised.with_icons(icons);
    }
    let meta = if config.markdown_chat.enabled && tool.name() == AUTHORIZATION_TOOL_WIRE_NAME {
        Some(crate::markdown_chat_ui::tool_meta())
    } else {
        tool.meta()
    }
    .and_then(|meta| {
        if config.ui_widgets {
            Some(meta)
        } else {
            without_widget_advertisement(meta)
        }
    });
    if let Some(meta) = meta {
        advertised = advertised.with_meta(meta);
    }
    let mut fields = Vec::new();
    if ticketed || ticket_wait {
        fields.push((
            crate::agent_tickets::OUTPUT_FIELD,
            crate::agent_tickets::OUTPUT_DESCRIPTION,
        ));
    }
    if config.markdown_chat.enabled && !ticket_wait {
        fields.push((
            crate::markdown_chat::USER_MESSAGE_FIELD,
            crate::markdown_chat::output::USER_MESSAGE_DESCRIPTION,
        ));
        if !app_only_tool(tool) {
            fields.push((
                crate::markdown_chat::rollout::REMINDER_FIELD,
                crate::markdown_chat::rollout::REMINDER_DESCRIPTION,
            ));
            fields.push((
                crate::agent_automation::turn_renewal::NOTICE_FIELD,
                crate::agent_automation::turn_renewal::NOTICE_DESCRIPTION,
            ));
        }
    }
    if !app_only_tool(tool) && !ticket_wait {
        fields.push((WORKSPACE_CHANGE_FIELD, WORKSPACE_CHANGE_DESCRIPTION));
    }
    let output = if fields.is_empty() {
        tool.output_schema()
    } else {
        let mut schema =
            crate::markdown_chat::output::schema_with_fields(tool.output_schema(), &fields);
        if tool.permits_missing_structured_content() {
            schema.as_object_mut().unwrap().remove("required");
        }
        Some(schema)
    };
    if let Some(output) = output
        && let Some(object) = output.as_object()
    {
        advertised = advertised.with_raw_output_schema(Arc::new(object.clone()));
    }
    advertised
}

fn app_only_tool(tool: &dyn Tool) -> bool {
    tool.meta().is_some_and(|meta| {
        meta.get("openai/visibility").and_then(Value::as_str) == Some("private")
            || meta
                .get("ui")
                .and_then(|ui| ui.get("visibility"))
                .and_then(Value::as_array)
                .is_some_and(|visibility| !visibility.contains(&json!("model")))
    })
}

fn counts_rollout_work(name: &str) -> bool {
    !matches!(
        name,
        "chat_await"
            | "turn_completed"
            | "goal_finish"
            | "automation_verify_pairing"
            | "ticket_wait"
    )
}

fn counts_request_work(name: &str) -> bool {
    !name.starts_with("chat_")
        && !matches!(
            name,
            "turn_completed"
                | "setup"
                | "continue_task"
                | "set_project_root"
                | "automation_verify_pairing"
                | "materialize_sentinel"
                | "ticket_wait"
                | "get_agent_brief"
                | "get_environment"
                | "clock_curr_time"
                | "clock_sleep"
                | "goal_read"
                | "rollout_read"
                | "agent_status"
        )
}

const INITIALIZATION_ONLY: &str = "This is the initialization turn. Complete the required setup, pairing verification and optional sentinel materialization, then finish this initialization turn. Do not perform task work or read ordinary requests here. Pending user messages are preserved for the separate task turn, which will start automatically after initialization finishes.";

fn initialization_in_progress(
    config: &AppConfig,
    task: Option<&ConversationIdentity>,
    owner: Option<u64>,
) -> bool {
    config.markdown_chat.automation.enabled
        && task.zip(owner).is_some_and(|(task, owner)| {
            crate::agent_automation::AgentAutomationStore::for_config(config)
                .and_then(|store| store.load(task))
                .is_ok_and(|state| state.initializing_owner(owner))
        })
}

fn initialization_call_allowed(name: &str) -> bool {
    matches!(
        name,
        "setup"
            | "continue_task"
            | "set_project_root"
            | "automation_verify_pairing"
            | "materialize_sentinel"
            | "get_agent_brief"
            | "get_environment"
    )
}

fn ticketed_model_tool(tool: &dyn Tool, config: &AppConfig) -> bool {
    config.experimental.agent_tickets
        && !app_only_tool(tool)
        && !matches!(tool.name(), ContinueTask::NAME | TicketWait::NAME)
}

fn builtin_ui_resources(ui_widgets: bool) -> Vec<rmcp::model::Resource> {
    if !ui_widgets {
        return Vec::new();
    }
    vec![
        diff_ui::resource(),
        self_update_ui::resource(),
        setup_ui::resource(),
    ]
}

fn paused_setup_call_allowed(
    name: &str,
    config: &AppConfig,
    task: Option<&ConversationIdentity>,
    owner: Option<u64>,
) -> bool {
    if !matches!(
        name,
        "setup"
            | "continue_task"
            | "automation_verify_pairing"
            | "materialize_sentinel"
            | "get_agent_brief"
            | "get_environment"
    ) {
        return false;
    }
    let Some((task, owner)) = task.zip(owner) else {
        return false;
    };
    crate::agent_automation::AgentAutomationStore::for_config(config)
        .and_then(|store| store.load(task))
        .is_ok_and(|state| state.permits_paused_setup(owner))
}

fn builtin_ui_contents(ui_widgets: bool, uri: &str) -> Option<rmcp::model::ResourceContents> {
    if !ui_widgets {
        return None;
    }
    diff_ui::contents_for_uri(uri)
        .or_else(|| self_update_ui::contents_for_uri(uri))
        .or_else(|| setup_ui::contents_for_uri(uri))
}

impl ServerHandler for CodexHandler {
    fn get_info(&self) -> ServerInfo {
        let mut capabilities = ServerCapabilities::builder()
            .enable_resources()
            .enable_tools()
            .build();
        if self.config.ui_widgets {
            let mut extensions = ExtensionCapabilities::new();
            extensions.insert(
                diff_ui::MCP_APPS_EXTENSION_ID.to_string(),
                json!({ "mimeTypes": [diff_ui::DIFF_UI_MIME_TYPE] })
                    .as_object()
                    .cloned()
                    .expect("static MCP Apps capability must be an object"),
            );
            capabilities.extensions = Some(extensions);
        }
        let mut server_info = Implementation::new("codexify", env!("CARGO_PKG_VERSION"));
        if let Some(name) = &self.config.instance_name {
            server_info = server_info.with_title(name);
        }
        InitializeResult::new(capabilities)
            .with_server_info(server_info)
            .with_instructions(build_initial_instructions(&self.config))
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let source = self.config.clone();
        let advertising = tokio::task::spawn_blocking(move || {
            crate::global_settings::advertising_config(&source)
        })
        .await
        .unwrap_or_else(|_| self.config.as_ref().clone());
        let mut names = std::collections::HashSet::new();
        let mut tools = Vec::new();
        for tool in self.tools.iter() {
            names.insert(tool.name());
            tools.push(advertised_tool(tool.as_ref(), &advertising));
        }
        if let Some(runtime) = &self.bridge_runtime {
            let view = runtime.snapshot();
            for tool in view.tools.iter() {
                if names.insert(tool.name()) {
                    tools.push(advertised_tool(tool.as_ref(), &advertising));
                }
            }
        }
        let mut result = ListToolsResult::with_all_items(tools);
        let caller = crate::connector_schema::caller_key(&context.meta).or_else(|| {
            request
                .as_ref()
                .and_then(|request| request.meta.as_ref())
                .and_then(crate::connector_schema::caller_key)
        });
        if let Err(error) = self.connector_schemas.discovered(
            caller.as_deref(),
            &crate::connector_schema::schema_version(&self.config),
        ) {
            tracing::warn!(%error, "could not save connector schema reload version");
        }

        ensure_modern_cache_hints(
            context.protocol_version().as_ref(),
            &mut result.ttl_ms,
            &mut result.cache_scope,
        );
        Ok(result)
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        let mut result = ListPromptsResult::with_all_items(Vec::new());
        ensure_modern_cache_hints(
            context.protocol_version().as_ref(),
            &mut result.ttl_ms,
            &mut result.cache_scope,
        );
        Ok(result)
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let mut resources = builtin_ui_resources(self.config.ui_widgets);
        if self.config.ui_widgets && self.config.markdown_chat.enabled {
            resources.push(crate::markdown_chat_ui::resource());
        }
        let mut result = ListResourcesResult::with_all_items(resources);
        ensure_modern_cache_hints(
            context.protocol_version().as_ref(),
            &mut result.ttl_ms,
            &mut result.cache_scope,
        );
        Ok(result)
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        let mut result = ListResourceTemplatesResult::with_all_items(Vec::new());
        ensure_modern_cache_hints(
            context.protocol_version().as_ref(),
            &mut result.ttl_ms,
            &mut result.cache_scope,
        );
        Ok(result)
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let protocol_version = context.protocol_version();
        if let Some(contents) = crate::tools::materialize_sentinel::contents(
            self.config
                .markdown_chat
                .automation
                .prime_file_materialization,
            &request.uri,
        ) {
            let mut result = ReadResourceResult::new(vec![contents]);
            ensure_modern_cache_hints(
                protocol_version.as_ref(),
                &mut result.ttl_ms,
                &mut result.cache_scope,
            );
            return Ok(result.into());
        }
        match self
            .bridged_resources
            .read_resource(&request.uri, &context.ct)
            .await
        {
            Ok(Some(mut result)) => {
                ensure_modern_cache_hints(
                    protocol_version.as_ref(),
                    &mut result.ttl_ms,
                    &mut result.cache_scope,
                );
                return Ok(result.into());
            }
            Ok(None) => {}
            Err(error) => {
                return Err(McpError::internal_error(error.to_string(), None));
            }
        }
        if request.uri.starts_with(BRIDGED_RESOURCE_URI_PREFIX) {
            return Err(McpError::resource_not_found(
                "Unknown or expired bridged MCP resource".to_string(),
                None,
            ));
        }
        match self
            .artifact_egress
            .read_resource(&request.uri, &context.ct)
            .await
        {
            Ok(Some(contents)) => {
                let mut result = ReadResourceResult::new(vec![contents]);
                ensure_modern_cache_hints(
                    protocol_version.as_ref(),
                    &mut result.ttl_ms,
                    &mut result.cache_scope,
                );
                return Ok(result.into());
            }
            Ok(None) => {}
            Err(error) => {
                return Err(McpError::internal_error(error.to_string(), None));
            }
        }
        if request.uri.starts_with(ARTIFACT_RESOURCE_URI_PREFIX) {
            return Err(McpError::resource_not_found(
                "Unknown or unavailable exported-file resource".to_string(),
                None,
            ));
        }
        let contents = builtin_ui_contents(self.config.ui_widgets, &request.uri).or_else(|| {
            (self.config.ui_widgets && self.config.markdown_chat.enabled)
                .then(|| crate::markdown_chat_ui::contents_for_uri(&request.uri))
                .flatten()
        });
        let Some(contents) = contents else {
            return Err(McpError::resource_not_found(
                format!("Unknown resource: {}", request.uri),
                None,
            ));
        };
        let mut result = ReadResourceResult::new(vec![contents]);
        ensure_modern_cache_hints(
            protocol_version.as_ref(),
            &mut result.ttl_ms,
            &mut result.cache_scope,
        );
        Ok(result.into())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let schema_caller = crate::connector_schema::caller_key(&context.meta).or_else(|| {
            request
                .meta
                .as_ref()
                .and_then(crate::connector_schema::caller_key)
        });
        let connector_schema_version = self
            .connector_schemas
            .connector_version(schema_caller.as_deref());
        let conversation = ConversationIdentity::from_request_meta(&context.meta).or_else(|| {
            request
                .meta
                .as_ref()
                .and_then(ConversationIdentity::from_request_meta)
        });
        let name = request.name.as_ref().to_string();
        let mut args = request
            .arguments
            .map(Value::Object)
            .unwrap_or_else(|| json!({}));
        // Pin only the selected upstream tool for this entire async dispatch.
        // Holding the full registry snapshot here would keep *unrelated* retired
        // MCP processes alive while another source runs a long request.
        let bridge_tool = self.bridge_runtime.as_ref().and_then(|runtime| {
            let view = runtime.snapshot();
            view.tools.iter().find(|tool| tool.name() == name).cloned()
        });
        let tool = self
            .tools
            .iter()
            .find(|tool| tool.name() == name)
            .map(|tool| tool.as_ref())
            .or(bridge_tool.as_deref());
        let ticket_wait = name == TicketWait::NAME && tool.is_some();
        let model_call = !tool.is_some_and(app_only_tool);
        let mut task_conversation = conversation.clone();
        let mut task_owner_generation = None;
        let mut conversation_retired = false;
        let mut _model_call_guard = None;
        if let Some(physical) = conversation.as_ref() {
            if model_call {
                match self.continuations.begin_model_call(physical) {
                    Ok((task, guard)) => {
                        let snapshot = match self.continuations.owner_snapshot(physical) {
                            Ok(snapshot)
                                if snapshot.active
                                    && snapshot.task.stable_key() == task.stable_key() =>
                            {
                                snapshot
                            }
                            Ok(_) => {
                                return Ok(to_call_tool_result(ToolResult::error(
                                    "Conversation ownership changed while the tool call was starting.",
                                ))
                                .into());
                            }
                            Err(error) => {
                                return Ok(to_call_tool_result(ToolResult::error(error)).into());
                            }
                        };
                        task_owner_generation = Some(snapshot.generation);
                        task_conversation = Some(task);
                        _model_call_guard = Some(guard);
                    }
                    Err(error) => {
                        return Ok(to_call_tool_result(ToolResult::error(error)).into());
                    }
                }
            } else {
                match self.continuations.owner_snapshot(physical) {
                    Ok(snapshot) if snapshot.active => {
                        task_owner_generation = Some(snapshot.generation);
                        task_conversation = Some(snapshot.task);
                    }
                    Ok(snapshot) if tool.is_some_and(|tool| tool.behavior().read_only) => {
                        task_owner_generation = Some(snapshot.generation);
                        task_conversation = Some(snapshot.task);
                        conversation_retired = true;
                    }
                    Ok(_) => {
                        return Ok(to_call_tool_result(ToolResult::error(RETIRED_MESSAGE)).into());
                    }
                    Err(error) => {
                        return Ok(to_call_tool_result(ToolResult::error(error)).into());
                    }
                }
            }
        }
        let ticketed = self.config.experimental.agent_tickets
            && model_call
            && !matches!(name.as_str(), ContinueTask::NAME | TicketWait::NAME);
        let call_id = self.next_tool_call_id.fetch_add(1, Ordering::Relaxed);
        let ticket_supplied = match args.get("codexify_ticket") {
            None => "missing",
            Some(Value::String(_)) => "present",
            Some(_) => "malformed",
        };
        let mut ticket_argument_error = None;
        let mut ticket_permit = if ticketed {
            if context.ct.is_cancelled() {
                if let Some(audit) = &self.audit {
                    audit.ticket_reservation(
                        call_id,
                        &name,
                        &self.audit_scope(conversation.as_ref(), task_conversation.as_ref()),
                        ticket_supplied,
                        "rejected",
                        "cancelled",
                    );
                }
                return Ok(to_call_tool_result(ToolResult::error(
                    "Call cancelled before ticket reservation; this call did not run and the ticket is unchanged.",
                ))
                .into());
            }
            let supplied = match crate::agent_tickets::take_ticket(&mut args) {
                Ok(ticket) => ticket,
                Err(error) => {
                    if let Some(audit) = &self.audit {
                        audit.ticket_reservation(
                            call_id,
                            &name,
                            &self.audit_scope(conversation.as_ref(), task_conversation.as_ref()),
                            ticket_supplied,
                            "rejected",
                            "malformed",
                        );
                    }
                    return Ok(to_call_tool_result(
                        self.ticket_rejection(
                            error,
                            conversation.as_ref(),
                            task_conversation.as_ref(),
                        )
                        .await,
                    )
                    .into());
                }
            };
            let next = match self
                .agent_tickets
                .reserve_for_call(
                    crate::agent_tickets::TicketCall {
                        conversation: conversation.as_ref(),
                        task: task_conversation.as_ref(),
                        owner_generation: task_owner_generation,
                        tool: &name,
                    },
                    &self.session,
                    supplied,
                    context.ct.clone(),
                )
                .await
            {
                Ok(ticket) => ticket,
                Err(error) => {
                    if let Some(audit) = &self.audit {
                        audit.ticket_reservation(
                            call_id,
                            &name,
                            &self.audit_scope(conversation.as_ref(), task_conversation.as_ref()),
                            ticket_supplied,
                            "rejected",
                            error.reason(),
                        );
                    }
                    return Ok(to_call_tool_result(
                        self.ticket_rejection(
                            error.to_string(),
                            conversation.as_ref(),
                            task_conversation.as_ref(),
                        )
                        .await,
                    )
                    .into());
                }
            };
            if let Some(audit) = &self.audit {
                audit.ticket_reservation(
                    call_id,
                    &name,
                    &self.audit_scope(conversation.as_ref(), task_conversation.as_ref()),
                    ticket_supplied,
                    "accepted",
                    next.acceptance(),
                );
            }
            if let Some(tool) = tool {
                ticket_argument_error =
                    crate::agent_tickets::unwrap_arguments(&mut args, &tool.input_schema()).err();
            }
            Some(next)
        } else {
            None
        };
        let reported_schema = (name == AUTHORIZATION_TOOL_WIRE_NAME)
            .then(|| args.get("connectorVersion").and_then(Value::as_str))
            .flatten()
            .filter(|value| !value.is_empty() && value.len() <= 128)
            .map(str::to_owned);
        let tool_context = ToolRequestContext {
            conversation: conversation.clone(),
            task_conversation: task_conversation.clone(),
            task_owner_generation,
            conversation_retired,
            connector_schema_version,
            conversation_schema_version: conversation
                .as_ref()
                .and_then(|identity| self.connector_schemas.conversation_version(identity)),
            markdown_chat: self.markdown_chat.clone(),
            conversation_authorizations: self.conversation_authorizations.clone(),
            project_bindings: self.project_bindings.clone(),
            diff_checkpoints: self.diff_checkpoints.clone(),
            artifact_egress: self.artifact_egress.clone(),
            agent_automation: None,
            agent_runtime: self.agent_automation.as_ref().map(|supervisor| {
                Arc::new(crate::agent_automation::agents::AgentRuntime::new(
                    self.config.clone(),
                    self.markdown_chat.clone(),
                    self.project_bindings.clone(),
                    self.continuations.clone(),
                    supervisor.clone(),
                ))
            }),
            cancellation: context.ct.clone(),
        };

        // Keep `tool` as an Option so that even an unknown-tool call flows through
        // the audit begin/finish pairing below rather than short-circuiting.
        let agent_call = self.config.markdown_chat.enabled
            && tool.is_some_and(|tool| !app_only_tool(tool))
            && !ticket_wait
            && !context.ct.is_cancelled();
        let called_at_ms = crate::markdown_chat::now_ms();
        let authorized_before = self
            .conversation_auth_error("chat_read", conversation.as_ref())
            .is_none();
        let workspace_at_start = if model_call && authorized_before && !ticket_wait {
            match task_conversation.as_ref() {
                Some(identity) => {
                    self.project_bindings
                        .dispatch_workspace(&self.config, identity)
                        .await
                }
                None => self.session.dispatch_workspace(&self.config).await,
            }
        } else {
            Ok((None, None))
        };
        // Selecting the correct folder does not attach this physical chat to
        // the original logical task. Recover that handoff before consuming its
        // one-time proof, even when the target already selected a workspace.
        let pairing_task_mismatch = name == "automation_verify_pairing"
            && authorized_before
            && task_conversation.as_ref().is_some_and(|task| {
                crate::tools::automation_pair::AutomationVerifyPairing::reference(&args)
                    .ok()
                    .and_then(|reference| {
                        crate::agent_automation::AgentAutomationStore::for_config(&self.config)
                            .ok()?
                            .pairing_task_key(&reference)
                            .ok()
                    })
                    .is_some_and(|key| key != task.stable_key())
            });
        let initializing = agent_call
            && self
                .selected_project_root(task_conversation.as_ref())
                .and_then(|root| {
                    self.effective_task_config(task_conversation.as_ref(), root)
                        .ok()
                })
                .is_some_and(|config| {
                    initialization_in_progress(
                        &config,
                        task_conversation.as_ref(),
                        task_owner_generation,
                    )
                });
        let _analytics_tool_guard = if agent_call
            && authorized_before
            && !initializing
            && name != ContinueTask::NAME
        {
            task_conversation
                .as_ref()
                .zip(task_owner_generation)
                .map(|(task, owner)| {
                    crate::agent_automation::turn_analytics::begin_tool(task.stable_key(), owner)
                })
        } else {
            None
        };
        let activity = if agent_call && authorized_before && name != ContinueTask::NAME {
            self.record_chat_activity(
                task_conversation.as_ref(),
                task_owner_generation,
                called_at_ms,
                &name,
            )
            .await
        } else {
            None
        };
        let _usage_guard = activity.as_ref().and_then(|activity| {
            let root = self.selected_project_root(task_conversation.as_ref())?;
            let config = self
                .effective_task_config(task_conversation.as_ref(), root)
                .ok()?;
            let chat = self
                .markdown_chat
                .chat(&config, task_conversation.as_ref(), &self.session)
                .ok()?;
            Some(crate::usage_analytics::tool(
                &config,
                chat.path(),
                activity,
                &name,
            ))
        });
        let call_identity = tool
            .map(|tool| tool.call_identity(&args))
            .unwrap_or_else(|| ToolCallIdentity::native(name.clone()));

        // Verbose-diagnostics / audit preamble (#15). `needs_scope` gates the cost
        // of building an audit scope and argument summaries to the cases that will
        // actually consume them.
        let needs_scope = self.audit.is_some()
            || tracing::enabled!(target: "codexify::tool", tracing::Level::DEBUG);
        let needs_input_schema = needs_scope
            || self
                .tool_logging
                .as_ref()
                .is_some_and(|logger| logger.logs_requests());
        let input_schema = needs_input_schema
            .then(|| tool.map(|tool| tool.input_schema()))
            .flatten();
        let tool_log_call = self
            .tool_logging
            .as_ref()
            .map(|logger| logger.begin(call_id, &call_identity, &args, input_schema.as_ref()));
        let start_scope = needs_scope
            .then(|| self.audit_scope(conversation.as_ref(), task_conversation.as_ref()));
        let audit_call = self.audit.as_ref().and_then(|audit| {
            start_scope.as_ref().map(|scope| {
                audit.begin_tool(call_id, &call_identity, &args, input_schema.as_ref(), scope)
            })
        });
        if let Some(scope) = start_scope.as_ref() {
            tracing::debug!(
                target: "codexify::tool",
                call_id,
                tool = %name,
                resolved_tool = %call_identity.resolved_tool(),
                mcp_server = call_identity.mcp_server.as_deref().unwrap_or("-"),
                mcp_tool = call_identity.mcp_tool.as_deref().unwrap_or("-"),
                transport_session_id = scope.transport_session_id,
                conversation_id = scope.conversation_id.as_deref().unwrap_or("-"),
                project_id = scope.project_id.as_deref().unwrap_or("-"),
                argument_fields = %argument_field_names(&args, input_schema.as_ref()),
                "tool started"
            );
        }
        if tracing::enabled!(target: "codexify::tool", tracing::Level::TRACE) {
            tracing::trace!(
                target: "codexify::tool",
                call_id,
                tool = %name,
                resolved_tool = %call_identity.resolved_tool(),
                mcp_server = call_identity.mcp_server.as_deref().unwrap_or("-"),
                mcp_tool = call_identity.mcp_tool.as_deref().unwrap_or("-"),
                argument_summary = %summarize_arguments(&args, input_schema.as_ref()),
                "tool arguments summarized"
            );
        }

        let started = Instant::now();
        // New work must not run past an unread owner/team instruction. Polling
        // or interrupting a resident command remains available through write_stdin.
        let work_preflight = if agent_call
            && authorized_before
            && let Some(root) = self.selected_project_root(task_conversation.as_ref())
            && let Ok(config) = self.effective_task_config(task_conversation.as_ref(), root)
            && let Ok(chat) =
                self.markdown_chat
                    .chat(&config, task_conversation.as_ref(), &self.session)
        {
            if chat.agent_stop_requested().await.unwrap_or(true)
                && tool.is_some_and(|tool| !tool.behavior().read_only)
                && !paused_setup_call_allowed(
                    &name,
                    &config,
                    task_conversation.as_ref(),
                    task_owner_generation,
                )
                && !matches!(
                    name.as_str(),
                    "chat_write"
                        | "chat_read"
                        | "chat_await"
                        | "turn_completed"
                        | "write_stdin"
                        | "rollout_update"
                        | "agent_report"
                )
            {
                Some((
                    chat.agent_suspension_message()
                        .await
                        .unwrap_or(crate::markdown_chat::AGENT_STOP_MESSAGE),
                    None,
                ))
            } else if matches!(
                name.as_str(),
                "exec_command"
                    | "apply_patch"
                    | "write_file"
                    | "edit_file"
                    | "agent_spawn"
                    | "agent_control"
                    | "agent_message"
                    | "goal_finish"
            ) {
                match chat.read_cancellable(false, context.ct.clone()).await {
                    Ok(snapshot) if !snapshot.text.is_empty() => {
                        Some((PENDING_CHAT_READ_REQUIRED, Some(config)))
                    }
                    // An unavailable or over-limit inbox must not permit work.
                    Err(_) => Some((PENDING_CHAT_READ_REQUIRED, None)),
                    Ok(_) => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        let mut inline_chat_read = false;
        let mut pairing_continuation = false;
        let execution = async {
            if let Some(error) = self.conversation_auth_error(&name, conversation.as_ref()) {
                error
            } else if ticketed && context.ct.is_cancelled() {
                ToolResult::error("Call cancelled before dispatch.")
            } else if let Some(error) = ticket_argument_error {
                ToolResult::error(format!("Invalid arguments for `{name}`: {error}"))
            } else if let Some(error) = tool.and_then(|tool| tool.validate_arguments(&args).err()) {
                ToolResult::error(format!("Invalid arguments for `{name}`: {error}"))
            } else if initializing && !initialization_call_allowed(&name) {
                ToolResult::error(INITIALIZATION_ONLY)
            } else if let Some((message, inline_config)) = work_preflight {
                if let Some(config) = inline_config
                    && matches!(&workspace_at_start, Ok((Some(root), None)) if root == &config.work_dir)
                    && !context.ct.is_cancelled()
                    && self
                        .conversation_auth_error("chat_read", conversation.as_ref())
                        .is_none()
                    && let Some(receipt) =
                        read_pending_chat_inline(&config, &self.session, &tool_context).await
                {
                    inline_chat_read = true;
                    receipt
                } else {
                    ToolResult::error(message)
                }
            } else {
                // A ChatGPT conversation gets its own exec-session view (#12); generic MCP
                // clients fall back to the transport-owned session.
                let conversation_exec_session = if tool.is_some_and(|t| t.uses_exec_session_state())
                {
                    task_conversation.as_ref().map(|identity| {
                        self.conversation_exec_sessions
                            .session_for(identity, &self.session)
                    })
                } else {
                    None
                };
                let session = conversation_exec_session.as_ref().unwrap_or(&self.session);

                match tool {
                    None => ToolResult::error(format!("Unknown tool: {name}")),
                    Some(_) if ticket_wait => {
                        if !self.config.experimental.agent_tickets {
                            ToolResult::error(
                                "Agent tickets are disabled; continue using the available task tools without a ticket.",
                            )
                        } else {
                            match self
                                .agent_tickets
                                .wait_for_ticket(
                                    conversation.as_ref(),
                                    &self.session,
                                    Duration::from_millis(self.config.markdown_chat.max_wait_ms),
                                    context.ct.clone(),
                                )
                                .await
                            {
                                Ok(crate::agent_tickets::TicketWaitOutcome::Renewed(permit)) => {
                                    if let Some(audit) = &self.audit {
                                        audit.ticket_reservation(
                                            call_id,
                                            &name,
                                            &self.audit_scope(
                                                conversation.as_ref(),
                                                task_conversation.as_ref(),
                                            ),
                                            "missing",
                                            "accepted",
                                            permit.acceptance(),
                                        );
                                    }
                                    ticket_permit = Some(permit);
                                    let next_action = if !authorized_before {
                                        AUTHORIZATION_TOOL_WIRE_NAME
                                    } else if self.config.markdown_chat.enabled
                                        && self
                                            .selected_project_root(task_conversation.as_ref())
                                            .is_some()
                                    {
                                        "rollout_read"
                                    } else {
                                        "get_agent_brief"
                                    };
                                    TicketWait::renewed(next_action)
                                }
                                Ok(crate::agent_tickets::TicketWaitOutcome::Pending) => {
                                    TicketWait::waiting(false)
                                }
                                Ok(crate::agent_tickets::TicketWaitOutcome::Interrupted) => {
                                    TicketWait::waiting(true)
                                }
                                Err(error) => TicketWait::unavailable(error),
                            }
                        }
                    }
                    Some(_)
                        if name == "automation_verify_pairing"
                            && (pairing_task_mismatch
                                || matches!(&workspace_at_start, Ok((None, _)))) =>
                    {
                        match (
                            conversation.as_ref(),
                            self.agent_automation.as_ref(),
                            crate::tools::automation_pair::AutomationVerifyPairing::reference(
                                &args,
                            ),
                        ) {
                            (Some(_), Some(supervisor), Ok(reference)) => {
                                let target_workspace = workspace_at_start
                                    .as_ref()
                                    .ok()
                                    .and_then(|(root, _)| root.as_deref());
                                match supervisor.pairing_continuation_for_chat(&reference, target_workspace).await {
                                    Ok((token, generation)) => crate::tools::automation_pair::AutomationVerifyPairing::continuation_required(&token, &reference, generation),
                                    Err(error) => ToolResult::error(error),
                                }
                            }
                            (_, _, Err(error)) => ToolResult::error(error),
                            _ => ToolResult::error(
                                "Pairing recovery requires stable ChatGPT conversation and browser automation context.",
                            ),
                        }
                    }
                    Some(_) if name == PrepareContinuation::NAME => {
                        let prepared = conversation
                        .as_ref()
                        .zip(task_conversation.as_ref())
                        .ok_or_else(|| {
                            "Conversation continuation requires stable ChatGPT conversation metadata."
                                .to_string()
                        })
                        .and_then(|(physical, task)| {
                            let root = self
                                .selected_project_root(Some(task))
                                .ok_or_else(|| {
                                    "Select a workspace before preparing a continuation.".to_string()
                                })?;
                            let root = std::fs::canonicalize(&root).map_err(|error| {
                                format!(
                                    "Could not verify the current continuation workspace {}: {error}",
                                    root.display()
                                )
                            })?;
                            let token = self.continuations.issue_token(physical, task, &root)?;
                            Ok((token, root))
                        });
                        match prepared {
                            Ok((token, root)) => {
                                PrepareContinuation::result(&token, &root.to_string_lossy())
                            }
                            Err(error) => ToolResult::error(error),
                        }
                    }
                    Some(_) if name == ContinueTask::NAME => {
                        let continued = (|| -> Result<_, String> {
                            let physical = conversation.as_ref().ok_or(
                                "Task continuation requires stable ChatGPT conversation metadata.",
                            )?;
                            let token = ContinueTask::token(&args)?;
                            if task_conversation
                                .as_ref()
                                .is_some_and(|task| task.stable_key() != physical.stable_key())
                            {
                                return self
                                .continuations
                                .repeated_claim(physical, &token)?
                                .ok_or_else(|| {
                                    "This ChatGPT conversation is already attached to a different Codexify task."
                                        .to_string()
                                });
                            }
                            let selected_target = self
                                .project_bindings
                                .selected_project_root(&self.config, physical)?;
                            self.continuations.claim_with_generation(physical, &token, |source_task, saved, owner| {
                            if let Some(target) = selected_target.as_ref() {
                                let next_owner = owner.checked_add(1).ok_or("Conversation owner generation overflow")?;
                                let permitted = target.canonicalize().ok().as_deref() == Some(saved)
                                    && self.effective_task_config(Some(source_task), saved.to_path_buf())
                                        .and_then(|config|crate::agent_automation::AgentAutomationStore::for_config(&config))
                                        .and_then(|store|store.pending_pairing_handoff(source_task, next_owner, crate::markdown_chat::now_ms()))?;
                                if !permitted {
                                    return Err("This ChatGPT conversation already has a workspace. Continue the task in a new conversation before selecting anything.".into());
                                }
                            }
                            let current = {
                                self.project_bindings
                                    .selected_project_root(&self.config, source_task)?
                                    .ok_or_else(|| {
                                        "The continued task no longer has a selected workspace."
                                            .to_string()
                                    })?
                            };
                            let current = std::fs::canonicalize(&current).map_err(|error| {
                                format!(
                                    "Could not verify the continued workspace {}: {error}",
                                    current.display()
                                )
                            })?;
                            if current != saved {
                                return Err(
                                    "The continued task's workspace changed after the prompt was copied. Prepare a new handoff from the current conversation."
                                        .into(),
                                );
                            }
                            Ok(())
                        })
                        })();
                        match continued {
                            Ok(claimed) => {
                                let physical = conversation
                                    .as_ref()
                                    .expect("continuation requires physical conversation");
                                match self.continuations.owner_snapshot(physical) {
                                    Ok(snapshot)
                                        if snapshot.active
                                            && snapshot.task.stable_key()
                                                == claimed.task.stable_key() =>
                                    {
                                        task_owner_generation = Some(snapshot.generation);
                                        task_conversation = Some(claimed.task);
                                        pairing_continuation = self.config.markdown_chat.automation.enabled
                                            && self.effective_task_config(task_conversation.as_ref(), claimed.workspace.clone())
                                                .and_then(|config| crate::agent_automation::AgentAutomationStore::for_config(&config))
                                                .and_then(|store| store.load(task_conversation.as_ref().expect("continued task")))
                                                .is_ok_and(|state| state.pairing.pending.as_ref().is_some_and(|pending| pending.owner_generation == snapshot.generation));
                                        ContinueTask::result(
                                            &claimed.workspace.to_string_lossy(),
                                            pairing_continuation,
                                        )
                                    }
                                    Ok(_) => ToolResult::error(
                                        "Conversation ownership changed while the continuation was completing.",
                                    ),
                                    Err(error) => ToolResult::error(error),
                                }
                            }
                            Err(error) => ToolResult::error(error),
                        }
                    }
                    Some(tool)
                        if matches!(
                            name.as_str(),
                            SetProjectRoot::NAME | crate::tools::setup_ui_action::SELECT_NAME
                        ) =>
                    {
                        if let Some(identity) = task_conversation.as_ref() {
                            select_and_render(&args, |request| async move {
                                match request {
                                    ProjectSelectionRequest::Resume(path) => {
                                        self.project_bindings
                                            .resume_workspace(&self.config, identity, &path)
                                            .await
                                    }
                                    ProjectSelectionRequest::Project {
                                        path,
                                        create_worktree,
                                    } => {
                                        let selected =
                                            crate::tools::set_project_root::selection_config(
                                                &self.config,
                                                create_worktree,
                                            );
                                        self.project_bindings
                                            .select_project_root(&selected, identity, &path)
                                            .await
                                            .map(ProjectSelection::Project)
                                    }
                                    ProjectSelectionRequest::WithoutProject => self
                                        .project_bindings
                                        .select_without_project(&self.config, identity)
                                        .await
                                        .map(ProjectSelection::WithoutProject),
                                }
                            })
                            .await
                        } else {
                            tool.call_with_context(args, &self.config, session, &tool_context)
                                .await
                        }
                    }
                    Some(tool) if tool.requires_project_root() => {
                        let resolved = if !model_call {
                            match task_conversation.as_ref() {
                                Some(identity) => self
                                    .project_bindings
                                    .effective_config(&self.config, identity),
                                None => session.effective_config(&self.config),
                            }
                        } else {
                            workspace_at_start.as_ref().map_err(Clone::clone).and_then(|(root, change)| {
                        if let Some(change) = change
                            && name != "get_agent_brief" {
                            return Err(change.notice(root.as_deref()));
                        }
                        let root = root.as_ref().ok_or_else(|| "No workspace is selected. Leave the setup project picker open for the user. A greeting is not consent to scratch. Use chat_await to wait for selection; do not pick a project merely to enable chat_write.".to_string())?;
                        self.effective_task_config(task_conversation.as_ref(), root.clone())
                    })
                        };
                        match resolved {
                            Err(_)
                                if name == "get_agent_brief"
                                    && matches!(&workspace_at_start, Ok((None, _))) =>
                            {
                                let mut config = self.config.as_ref().clone();
                                config.conversation_auth_token = None;
                                ToolResult::text(build_initial_instructions(&config))
                            }
                            Err(error) => ToolResult::error(error),
                            Ok(effective_config) => {
                                let mut effective_context = tool_context.clone();
                                if effective_config.markdown_chat.automation.enabled
                                    && matches!(
                                        name.as_str(),
                                        "automation_verify_pairing"
                                            | "chat_ui_send"
                                            | "goal_read"
                                            | "goal_set"
                                            | "goal_resume"
                                            | "goal_finish"
                                            | "get_agent_brief"
                                    )
                                {
                                    match crate::agent_automation::AgentAutomationStore::for_config(
                                        &effective_config,
                                    ) {
                                        Ok(store) => {
                                            effective_context.agent_automation =
                                                Some(Arc::new(store));
                                        }
                                        Err(error) => {
                                            tracing::warn!(%error, "agent automation state is unavailable for this tool call");
                                        }
                                    }
                                }
                                let owner = match task_conversation.as_ref() {
                                    Some(identity) => DiffOwner::conversation(identity),
                                    None => DiffOwner::transport(self.session.diff_state()),
                                };
                                if tool.manages_project_checkpoint() {
                                    tool.call_with_context(
                                        args,
                                        &effective_config,
                                        session,
                                        &effective_context,
                                    )
                                    .await
                                } else if tool.may_modify_project() {
                                    // Fail closed: refuse a mutating tool when the diff
                                    // checkpoint cannot be captured. The refusal is returned
                                    // as a value (not an early return) so the audit
                                    // finish_tool below still pairs with begin_tool.
                                    match crate::audit::stage(
                                        "checkpoint_wait",
                                        async {
                                            tokio::select! {
                                                biased;
                                                _ = tool_context.cancellation.cancelled() => Err("Checkpoint wait cancelled; mutation was not dispatched.".to_string()),
                                                result = self.diff_checkpoints.begin_mutation(&effective_config, owner) => result,
                                            }
                                        },
                                    )
                                    .await
                                    {
                                        Ok((availability, guard)) => {
                                            if let DiffAvailability::Unavailable(reason) =
                                                &availability
                                            {
                                                tracing::debug!(
                                                    "diff checkpoints unavailable for {name}: {reason}"
                                                );
                                            }
                                            let result = if tool_context.cancellation.is_cancelled() {
                                                ToolResult::error("Call cancelled before mutation dispatch.")
                                            } else { tool
                                                .call_with_context(
                                                    args,
                                                    &effective_config,
                                                    session,
                                                    &effective_context,
                                                )
                                                .await };
                                            drop(guard);
                                            result
                                        }
                                        Err(error) => ToolResult::error(format!(
                                            "Refusing to run mutating tool `{name}` because the project diff checkpoint could not be captured: {error}"
                                        )),
                                    }
                                } else {
                                    match self
                                        .diff_checkpoints
                                        .ensure_initialized_for_read(&effective_config, owner)
                                        .await
                                    {
                                        Ok(DiffAvailability::Ready) => {}
                                        Ok(DiffAvailability::Unavailable(reason)) => {
                                            tracing::debug!(
                                                "diff checkpoints unavailable for {name}: {reason}"
                                            );
                                        }
                                        Err(error) => {
                                            tracing::debug!(
                                                "diff checkpoint initialization skipped for {name}: {error}"
                                            );
                                        }
                                    }
                                    tool.call_with_context(
                                        args,
                                        &effective_config,
                                        session,
                                        &effective_context,
                                    )
                                    .await
                                }
                            }
                        }
                    }
                    Some(tool) => {
                        tool.call_with_context(args, &self.config, session, &tool_context)
                            .await
                    }
                }
            }
        };
        let mut result = crate::audit::observe(self.audit.clone(), call_id, execution).await;

        if agent_call
            && !result.is_error
            && self
                .conversation_auth_error("chat_read", conversation.as_ref())
                .is_none()
        {
            if name == ContinueTask::NAME || !authorized_before {
                self.record_chat_activity(
                    task_conversation.as_ref(),
                    task_owner_generation,
                    called_at_ms,
                    &name,
                )
                .await;
            } else if name == SetProjectRoot::NAME
                && let Some(activity) = activity.clone()
            {
                self.persist_chat_activity(
                    task_conversation.as_ref(),
                    task_owner_generation,
                    activity,
                    true,
                )
                .await;
            }
        }
        finalize_model_visible_result(tool, &mut result, &self.config);
        if !result.is_error
            && let Some(tool) = tool
            && let Err(error) = tool.validate_structured_output(result.structured_content.as_ref())
        {
            tracing::error!(tool = %name, %error, "tool returned structured content that violates its output schema");
            result = ToolResult::error(format!(
                "Tool `{name}` returned structured content that violates its declared output schema: {error}"
            ));
        }

        if agent_call
            && !result.is_error
            && !initializing
            && !inline_chat_read
            && counts_request_work(&name)
            && let Some(root) = self.selected_project_root(task_conversation.as_ref())
            && let Ok(config) = self.effective_task_config(task_conversation.as_ref(), root)
            && let Ok(chat) =
                self.markdown_chat
                    .chat(&config, task_conversation.as_ref(), &self.session)
            && let Err(error) = chat.queue_agent_work(true).await
        {
            tracing::warn!(%error, "could not record queued-message turn progress");
        }

        if !result.is_error
            && name == "get_agent_brief"
            && let Ok((Some(root), Some(change))) = &workspace_at_start
        {
            if let Some(identity) = task_conversation.as_ref() {
                if let Err(error) = self
                    .project_bindings
                    .acknowledge_workspace_change(&self.config, identity, &change.revision, root)
                    .await
                {
                    result = ToolResult::error(format!(
                        "Could not acknowledge the new workspace instructions: {error}"
                    ));
                }
            } else {
                self.session
                    .acknowledge_workspace_change(&change.revision, root)
                    .await;
            }
        }

        let used_root = if matches!(
            name.as_str(),
            SetProjectRoot::NAME | crate::tools::setup_ui_action::SELECT_NAME | ContinueTask::NAME
        ) {
            self.selected_project_root(task_conversation.as_ref())
        } else {
            workspace_at_start
                .as_ref()
                .ok()
                .and_then(|(root, _)| root.clone())
        };
        if (model_call || name == crate::tools::setup_ui_action::SELECT_NAME)
            && authorized_before
            && !result.is_error
            && let Some(root) = used_root
            && let Err(error) = crate::worktrees::touch_workspace(&self.config, &root)
        {
            tracing::debug!(%error, "could not record workspace last use");
        }

        if !result.is_error
            && self
                .conversation_auth_error("chat_read", conversation.as_ref())
                .is_none()
            && let Some(identity) = conversation.as_ref()
            && let Some(reported_schema) = reported_schema.as_deref()
            && let Err(error) = self
                .connector_schemas
                .remember_conversation_version(identity, reported_schema)
        {
            tracing::warn!(%error, "could not save conversation schema baseline");
        }

        let initializing_after = self
            .selected_project_root(task_conversation.as_ref())
            .and_then(|root| {
                self.effective_task_config(task_conversation.as_ref(), root)
                    .ok()
            })
            .is_some_and(|config| {
                initialization_in_progress(
                    &config,
                    task_conversation.as_ref(),
                    task_owner_generation,
                )
            });
        if (initializing_after
            || name == "automation_verify_pairing"
                && !result.is_error
                && result
                    .structured_content
                    .as_ref()
                    .is_some_and(|value| value["verified"] == true))
            && let (Some(activity), Some(root)) = (
                activity.as_ref(),
                self.selected_project_root(task_conversation.as_ref()),
            )
            && let Ok(chat) = self
                .effective_task_config(task_conversation.as_ref(), root)
                .and_then(|effective| {
                    self.markdown_chat
                        .chat(&effective, task_conversation.as_ref(), &self.session)
                })
            && let Err(error) = chat
                .finish_pairing_verification(
                    &activity.epoch,
                    activity.sequence,
                    crate::markdown_chat::now_ms(),
                )
                .await
        {
            tracing::warn!(%error, "could not expire pairing-only chat presence");
        }

        if agent_call
            && !result.is_error
            && result
                .content
                .iter()
                .any(|content| matches!(content, ToolContent::ResourceLink(_)))
            && let (Some(activity), Some(root)) = (
                activity.as_ref(),
                self.selected_project_root(task_conversation.as_ref()),
            )
            && let Ok(chat) = self
                .effective_task_config(task_conversation.as_ref(), root)
                .and_then(|config| {
                    self.markdown_chat
                        .chat(&config, task_conversation.as_ref(), &self.session)
                })
            && let Err(error) = chat
                .record_file_materialization(&activity.epoch, activity.sequence)
                .await
        {
            tracing::warn!(%error, "could not schedule offline file materialization approval");
        }

        let mut delivery = None;
        let chat_delivery_root = if inline_chat_read
            || (!result.is_error
                && matches!(
                    name.as_str(),
                    "chat_read" | "chat_write" | "chat_await" | "turn_completed"
                )) {
            workspace_at_start
                .as_ref()
                .ok()
                .and_then(|(root, _)| root.clone())
        } else {
            self.selected_project_root(task_conversation.as_ref())
        };
        if self.config.markdown_chat.enabled
            && name != "automation_verify_pairing"
            && !pairing_continuation
            && !ticket_wait
            && !tool.is_some_and(app_only_tool)
            && !context.ct.is_cancelled()
            && self
                .conversation_auth_error("chat_read", conversation.as_ref())
                .is_none()
            && let Some(root) = chat_delivery_root
        {
            let chat = self
                .effective_task_config(task_conversation.as_ref(), root.clone())
                .and_then(|effective| {
                    self.markdown_chat
                        .chat(&effective, task_conversation.as_ref(), &self.session)
                });
            let stop_requested = match &chat {
                Ok(chat) => chat.agent_stop_requested().await.unwrap_or(false),
                Err(_) => false,
            };
            let pending = if stop_requested || initializing_after {
                Ok(String::new())
            } else {
                match &chat {
                    // Preserve the complete consumed receipt. A later append
                    // stays unread for chat_write; never replace this input.
                    Ok(_) if inline_chat_read => Ok(String::new()),
                    Ok(chat)
                        if result.is_error
                            || !matches!(
                                name.as_str(),
                                "chat_read" | "chat_write" | "chat_await" | "turn_completed"
                            ) =>
                    {
                        chat.read(false).await.map(|snapshot| {
                            if !snapshot.text.is_empty() {
                                result.chat_delivery_end = Some(snapshot.end);
                            }
                            snapshot.text
                        })
                    }
                    Ok(chat) => chat.ensure().await.map(|_| String::new()),
                    Err(error) => Err(error.clone()),
                }
            };
            match pending {
                Ok(text) if !text.is_empty() => result.new_chat_message_from_user = Some(format!(
                    "The user wrote a new message in CHAT.md. Read it before continuing; use chat_read to acknowledge it:\n\n{text}"
                )),
                Ok(_) => {},
                Err(error) => result.content.push(ToolContent::Text(format!(
                    "Markdown chat is unavailable: {error}. The original tool result above is unchanged; do not repeat a successful operation just to retry chat delivery."
                ))),
            }
            let paused_setup = stop_requested
                && self
                    .effective_task_config(task_conversation.as_ref(), root.clone())
                    .is_ok_and(|config| {
                        paused_setup_call_allowed(
                            &name,
                            &config,
                            task_conversation.as_ref(),
                            task_owner_generation,
                        )
                    });
            if stop_requested && !paused_setup {
                let suspension_message = match &chat {
                    Ok(chat) => chat
                        .agent_suspension_message()
                        .await
                        .unwrap_or(crate::markdown_chat::AGENT_STOP_MESSAGE),
                    Err(_) => crate::markdown_chat::AGENT_STOP_MESSAGE,
                };
                result.new_chat_message_from_user = Some(if inline_chat_read {
                    format!(
                        "{}\n\n{}",
                        suspension_message,
                        result.new_chat_message_from_user.take().unwrap_or_default()
                    )
                } else {
                    suspension_message.into()
                });
            }
            if paused_setup
                && !result.is_error
                && (name == "materialize_sentinel"
                    || name == "automation_verify_pairing"
                        && result
                            .structured_content
                            .as_ref()
                            .and_then(|value| value.get("terminal"))
                            .and_then(serde_json::Value::as_bool)
                            == Some(true))
                && let (Some(task), Some(owner)) =
                    (task_conversation.as_ref(), task_owner_generation)
                && let Ok(config) = self.effective_task_config(task_conversation.as_ref(), root)
                && let Ok(store) =
                    crate::agent_automation::AgentAutomationStore::for_config(&config)
            {
                let _ = store.finish_paused_setup(task, owner);
            }
            if let Ok(chat) = chat
                && let Some(end) = result.chat_delivery_end
                && result
                    .new_chat_message_from_user
                    .as_ref()
                    .is_some_and(|text| !text.is_empty())
            {
                delivery = Some((chat, end));
            }
        }

        let duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        widget_debug::attach_configured_tool_timing(&self.config, &mut result, &name, duration_ms);
        if let (Some(logger), Some(call)) = (&self.tool_logging, tool_log_call.as_ref()) {
            logger.finish(call, &call_identity, &result, duration_ms);
        }
        if should_emit_ordinary_tool_completion(tool_log_call.as_ref()) {
            tracing::info!(
                target: "codexify::tool",
                call_id,
                tool = %name,
                resolved_tool = %call_identity.resolved_tool(),
                mcp_server = call_identity.mcp_server.as_deref().unwrap_or("-"),
                mcp_tool = call_identity.mcp_tool.as_deref().unwrap_or("-"),
                status = if result.is_error { "error" } else { "ok" },
                duration_ms,
                "tool completed"
            );
        }
        if tracing::enabled!(target: "codexify::tool", tracing::Level::DEBUG) {
            tracing::debug!(
                target: "codexify::tool",
                call_id,
                tool = %name,
                resolved_tool = %call_identity.resolved_tool(),
                mcp_server = call_identity.mcp_server.as_deref().unwrap_or("-"),
                mcp_tool = call_identity.mcp_tool.as_deref().unwrap_or("-"),
                output_summary = %summarize_output(&result),
                "tool output summarized"
            );
        }
        if let (Some(audit), Some(call), Some(start_scope)) =
            (&self.audit, audit_call.as_ref(), start_scope.as_ref())
        {
            if matches!(
                name.as_str(),
                SetProjectRoot::NAME
                    | crate::tools::setup_ui_action::SELECT_NAME
                    | ContinueTask::NAME
            ) {
                let finish_scope =
                    self.audit_scope(conversation.as_ref(), task_conversation.as_ref());
                audit.finish_tool(call, &call_identity, &result, duration_ms, &finish_scope);
            } else {
                audit.finish_tool(call, &call_identity, &result, duration_ms, start_scope);
            }
        }
        let mut output_fields = Vec::new();
        if self.config.markdown_chat.enabled && !ticket_wait {
            output_fields.push((
                crate::markdown_chat::USER_MESSAGE_FIELD,
                result.new_chat_message_from_user.take(),
            ));
            if agent_call
                && !context.ct.is_cancelled()
                && self
                    .conversation_auth_error("chat_read", conversation.as_ref())
                    .is_none()
                && let Some(root) = self.selected_project_root(task_conversation.as_ref())
                && let Ok(config) = self.effective_task_config(task_conversation.as_ref(), root)
                && let Ok(chat) =
                    self.markdown_chat
                        .chat(&config, task_conversation.as_ref(), &self.session)
            {
                // Deliver the deadline notice alongside pending messages. A busy
                // inbox must not keep an expired turn alive; messages remain
                // unacknowledged for the next turn and explicit stops still win.
                let renewal = if !chat.agent_stop_requested().await.unwrap_or(true)
                    && let Some(task) = task_conversation.as_ref()
                {
                    match crate::agent_automation::AgentAutomationStore::for_config(&config)
                        .and_then(|store| {
                            store.turn_renewal_notice(task, crate::markdown_chat::now_ms())
                        }) {
                        Ok(notice) => notice,
                        Err(error) => {
                            tracing::warn!(%error,"could not check turn renewal");
                            None
                        }
                    }
                } else {
                    None
                };
                let renewing = renewal.is_some();
                output_fields.push((crate::agent_automation::turn_renewal::NOTICE_FIELD, renewal));
                let notice = if !counts_rollout_work(&name)
                    || renewing
                    || !crate::global_settings::rollout_enabled(&config).unwrap_or(false)
                    || chat.agent_stop_requested().await.unwrap_or(true)
                {
                    Ok(None)
                } else {
                    match crate::global_settings::rollout_reminder_interval(&config) {
                        Ok(interval) => chat.rollout_reminder(interval).await,
                        Err(error) => Err(error),
                    }
                };
                let notice = match notice {
                    Ok(notice) => notice,
                    Err(error) => Some(format!(
                        "Progress checkpoint storage is unavailable: {error}. Existing reports are preserved. The original tool operation above is unchanged; do not repeat it to repair progress storage."
                    )),
                };
                output_fields.push((crate::markdown_chat::rollout::REMINDER_FIELD, notice));
            }
        }
        if !context.ct.is_cancelled()
            && let Some((chat, end)) = delivery
            && let Err(error) = chat.mark_delivered(end).await
        {
            tracing::warn!(%error, "could not persist Markdown chat delivery receipt");
        }
        if model_call && !ticket_wait {
            let notice = if authorized_before {
                let change = match task_conversation.as_ref() {
                    Some(identity) => self
                        .project_bindings
                        .pending_workspace_change(&self.config, identity),
                    None => Ok(self.session.pending_workspace_change()),
                };
                match change {
                    Ok(Some(change)) => Some(
                        change.notice(
                            self.selected_project_root(task_conversation.as_ref())
                                .as_deref(),
                        ),
                    ),
                    Ok(None) => None,
                    Err(error) => Some(format!(
                        "Workspace state could not be verified: {error}. Do not continue project work until get_agent_brief succeeds."
                    )),
                }
            } else {
                None
            };
            output_fields.push((WORKSPACE_CHANGE_FIELD, notice));
        }
        if let Some(permit) = ticket_permit {
            let next_ticket = match permit.commit(context.ct.clone()).await {
                Ok(Some(ticket)) => ticket,
                Ok(None) => {
                    if let Some(audit) = &self.audit {
                        audit.ticket_handoff(
                            call_id,
                            &name,
                            &self.audit_scope(conversation.as_ref(), task_conversation.as_ref()),
                            "interrupted",
                        );
                    }
                    if ticket_wait {
                        return Ok(to_call_tool_result(TicketWait::waiting(true)).into());
                    }
                    return Ok(to_call_tool_result(ToolResult::error(
                        "Call interrupted before ticket handoff. The original codexify_ticket is unchanged. Work may already have run; verify its outcome before retrying."
                    )).into());
                }
                Err(error) => {
                    if let Some(audit) = &self.audit {
                        audit.ticket_handoff(
                            call_id,
                            &name,
                            &self.audit_scope(conversation.as_ref(), task_conversation.as_ref()),
                            "failed",
                        );
                    }
                    return Ok(to_call_tool_result(if ticket_wait {
                        TicketWait::unavailable(error)
                    } else {
                        ToolResult::error(error)
                    })
                    .into());
                }
            };
            output_fields.push((crate::agent_tickets::OUTPUT_FIELD, Some(next_ticket)));
        }
        if !output_fields.is_empty() {
            crate::markdown_chat::output::attach_fields(
                &mut result,
                tool.and_then(|tool| tool.output_schema()).as_ref(),
                output_fields,
                tool_output_token_budget(&self.config),
            );
        }
        if ticketed && let Some(audit) = &self.audit {
            audit.ticket_handoff(
                call_id,
                &name,
                &self.audit_scope(conversation.as_ref(), task_conversation.as_ref()),
                "successor_attached",
            );
        }
        Ok(to_call_tool_result(result).into())
    }
}

#[derive(Clone)]
struct HealthState {
    tool_count: usize,
    ready: Arc<AtomicBool>,
    multi_tunnel: Option<(Arc<TunnelAvailability>, usize)>,
    upstreams:
        Arc<std::sync::RwLock<HashMap<String, Arc<crate::upstream_control::UpstreamControl>>>>,
    runtime: Option<Arc<crate::bridge::HotReloadRuntime>>,
    filesystem: Option<Arc<crate::filesystem::FilesystemWorker>>,
}

async fn health(State(state): State<HealthState>) -> (StatusCode, Json<Value>) {
    let tunnel_counts = state
        .multi_tunnel
        .as_ref()
        .map(|(availability, configured)| {
            (
                *availability
                    .active
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
                *configured,
            )
        });
    let is_ready = tunnel_counts.as_ref().map_or_else(
        || state.ready.load(Ordering::Acquire),
        |(active, configured)| *configured == 0 || *active > 0,
    );
    let exposed = state
        .runtime
        .as_ref()
        .map_or(0, |runtime| runtime.snapshot().tools.len());
    let mut payload = json!({
        "status": if is_ready { "ok" } else { "starting" },
        "tools": state.tool_count + exposed,
    });
    let upstreams = state.upstreams.read().unwrap();
    if !upstreams.is_empty() {
        payload["upstreams"] = Value::Object(
            upstreams
                .iter()
                .map(|(name, state)| (name.clone(), state.snapshot()))
                .collect(),
        );
    }
    if let Some(filesystem) = &state.filesystem {
        payload["filesystem"] = filesystem.snapshot();
    }
    if let Some((active, configured)) = tunnel_counts {
        payload["tunnelsReady"] = json!(active);
        payload["tunnelsConfigured"] = json!(configured);
    }
    if is_ready {
        (StatusCode::OK, Json(payload))
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, Json(payload))
    }
}

/// Build the axum app and serve it. Ports `startHttpServer`.
pub async fn start_http_server(mut config: AppConfig) -> anyhow::Result<()> {
    let native_tunnel = config.configured_openai_tunnels().next().is_some();
    // A saved native tunnel keeps the listener private even when every client is disabled.
    let enabled_tunnel_count = config.enabled_openai_tunnels().count();
    if native_tunnel {
        if config.api_key.is_some() {
            anyhow::bail!("native tunnel mode cannot use a caller-supplied local MCP API key");
        }
        config.api_key = Some(generate_internal_bearer_token()?);
    }
    let audit = AuditLogger::open(&config)?.map(Arc::new);
    let tool_logging = ToolCallLogger::new(&config).map(Arc::new);
    let next_tool_call_id = Arc::new(AtomicU64::new(1));
    // Gateway-mode upstreams write their generated skills here; keyed by port so
    // concurrent instances don't clobber each other, and rebuilt fresh per start.
    let gen_dir = std::env::temp_dir()
        .join("codexify-gateway-skills")
        .join(config.port.to_string());
    let _ = std::fs::remove_dir_all(&gen_dir);
    config.generated_skills_dir = Some(gen_dir);
    let project_bindings = Arc::new(ProjectBindingStore::for_current_user());
    let connector_schemas =
        Arc::new(crate::connector_schema::ConnectorSchemaStore::for_current_user(&config));
    let conversation_exec_sessions = Arc::new(ConversationExecSessionStore::new());
    let continuations = Arc::new(
        ConversationContinuationStore::for_current_user(&config).map_err(anyhow::Error::msg)?,
    );
    let agent_tickets =
        Arc::new(AgentTicketStore::for_current_user(&config).map_err(anyhow::Error::msg)?);
    conversation_exec_sessions
        .spawn_idle_reaper(Duration::from_millis(config.exec.idle_timeout_ms));
    let diff_checkpoints = Arc::new(DiffCheckpointManager::new());
    let artifact_egress = Arc::new(
        ArtifactEgressStore::new(config.artifact_egress.clone())
            .map_err(|error| anyhow::anyhow!("initialize artifact egress: {error}"))?,
    );
    let conversation_authorizations =
        Arc::new(ConversationAuthorizationStore::for_current_user(&config));

    // Sweep managed worktrees left by conversations that are no longer bound
    // before taking ownership of `config` behind an `Arc`.
    if config.worktrees.auto_cleanup_enabled {
        match project_bindings.referenced_managed_project_roots(&config) {
            Ok(referenced) => {
                for warning in
                    crate::worktrees::cleanup_managed_worktrees(&config, &referenced).await
                {
                    tracing::warn!("managed-worktree cleanup: {warning}");
                }
            }
            Err(error) => tracing::warn!("managed-worktree cleanup skipped: {error}"),
        }
    }
    let config = Arc::new(config);
    let _browser_recovery =
        crate::agent_automation::watch_browser_companion(&config.markdown_chat.automation);
    let agent_automation = config.markdown_chat.automation.enabled.then(|| {
        let executor = Arc::new(crate::agent_automation::BrowserAutomationExecutor::new(
            config.markdown_chat.automation.clone(),
        ));
        crate::agent_automation::AgentAutomationSupervisor::new(
            config.markdown_chat.automation.clone(),
            executor,
        )
    });
    // Connect to any configured upstream MCP servers and merge their tools in.
    // The returned services must stay alive for the whole server lifetime, so
    // they are held in `_bridge_services` until `axum::serve` returns.
    let bridge = crate::bridge::connect_upstreams(&config).await;
    let bridge_report = bridge.report;
    let bridged_resources = bridge.resources;
    let upstreams = bridge.upstreams;
    let bridge_runtime = bridge.runtime;
    // The test-facing startup tool vector holds references to generation 1.
    // Drop it immediately: only the runtime's replaceable snapshot may retain
    // active sources, or retired child processes would remain pinned forever.
    drop(bridge.tools);

    let mut all_tools = validate_and_wrap_tools(load_tools_for_config(&config))
        .map_err(|error| anyhow::anyhow!("invalid native tool contract: {error}"))?;
    let bridged_count = bridge_runtime.snapshot().tools.len();
    if !config.mcp_servers.is_empty() {
        all_tools.push(
            validate_and_wrap_tool(Box::new(crate::bridge::ReloadMcpTool {
                runtime: bridge_runtime.clone(),
            }))
            .map_err(|error| anyhow::anyhow!("invalid reload MCP tool contract: {error}"))?,
        );
    }
    let tools = Arc::new(all_tools);
    if let Some(supervisor) = &agent_automation {
        supervisor
            .enable_conversation_rollover(
                config.clone(),
                project_bindings.clone(),
                continuations.clone(),
                tools.clone(),
                agent_tickets.clone(),
            )
            .map_err(anyhow::Error::msg)?;
    }
    let _agent_automation_worker = agent_automation
        .as_ref()
        .map(|supervisor| supervisor.start());
    let tool_count = tools.len();
    let ready = Arc::new(AtomicBool::new(enabled_tunnel_count == 0));
    let multi_availability = (native_tunnel
        && (!config.additional_openai_tunnels.is_empty() || enabled_tunnel_count == 0))
        .then(|| {
            Arc::new(TunnelAvailability {
                active: Mutex::new(0),
                ready: ready.clone(),
            })
        });

    // Streamable HTTP transport config. `json_response` mirrors the TS
    // `enableJsonResponse: true` so simple request/response tools return
    // `application/json` rather than SSE.
    let mut http_config =
        rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default();
    http_config.json_response = true;
    let mcp_cancellation = http_config.cancellation_token.clone();
    // The original bridge accepted any Host so it works behind a tunnel that
    // presents an arbitrary hostname. Preserve that unless the operator lists
    // explicit hosts in the config.
    if native_tunnel {
        http_config.allowed_hosts = vec!["127.0.0.1".into(), "localhost".into(), "::1".into()];
    } else if config.allowed_hosts.is_empty() {
        http_config.allowed_hosts.clear();
    } else {
        http_config.allowed_hosts = config.allowed_hosts.clone();
    }

    crate::owner_chat::start_schema_refresh(config.clone(), agent_automation.clone());
    let owner_chat_store = Arc::new(
        crate::markdown_chat::MarkdownChatStore::with_offline_timeout(
            config.markdown_chat.offline_after_ms(),
        ),
    );
    let make_service = |factory_connector_schemas: Arc<
        crate::connector_schema::ConnectorSchemaStore,
    >| {
        let factory_config = config.clone();
        let factory_tools = tools.clone();
        let factory_project_bindings = project_bindings.clone();
        let factory_markdown_chat = owner_chat_store.clone();
        let factory_agent_automation = agent_automation.clone();
        let factory_conversation_authorizations = conversation_authorizations.clone();
        let factory_conversation_exec_sessions = conversation_exec_sessions.clone();
        let factory_continuations = continuations.clone();
        let factory_agent_tickets = agent_tickets.clone();
        let factory_diff_checkpoints = diff_checkpoints.clone();
        let factory_artifact_egress = artifact_egress.clone();
        let factory_bridged_resources = bridged_resources.clone();
        let factory_bridge_runtime = bridge_runtime.clone();
        let factory_audit = audit.clone();
        let factory_tool_logging = tool_logging.clone();
        let factory_next_tool_call_id = next_tool_call_id.clone();
        StreamableHttpService::new(
            move || {
                let session = SessionState::new();
                session
                    .spawn_idle_reaper(Duration::from_millis(factory_config.exec.idle_timeout_ms));
                Ok(CodexHandler {
                    config: factory_config.clone(),
                    tools: factory_tools.clone(),
                    project_bindings: factory_project_bindings.clone(),
                    connector_schemas: factory_connector_schemas.clone(),
                    markdown_chat: factory_markdown_chat.clone(),
                    agent_automation: factory_agent_automation.clone(),
                    conversation_authorizations: factory_conversation_authorizations.clone(),
                    conversation_exec_sessions: factory_conversation_exec_sessions.clone(),
                    continuations: factory_continuations.clone(),
                    agent_tickets: factory_agent_tickets.clone(),
                    diff_checkpoints: factory_diff_checkpoints.clone(),
                    artifact_egress: factory_artifact_egress.clone(),
                    bridged_resources: factory_bridged_resources.clone(),
                    bridge_runtime: Some(factory_bridge_runtime.clone()),
                    audit: factory_audit.clone(),
                    tool_logging: factory_tool_logging.clone(),
                    next_tool_call_id: factory_next_tool_call_id.clone(),
                    session,
                })
            },
            Arc::new(LocalSessionManager::default()),
            http_config.clone(),
        )
    };

    let mut mcp_routes = Router::new().nest_service("/mcp", make_service(connector_schemas));
    for tunnel in config.enabled_openai_tunnels() {
        mcp_routes = mcp_routes.nest_service(
            &crate::openai_tunnel::local_mcp_path(tunnel),
            make_service(Arc::new(
                crate::connector_schema::ConnectorSchemaStore::for_tunnel(&tunnel.tunnel_id),
            )),
        );
    }

    let app = Router::new()
        .route("/health", get(health))
        .with_state(HealthState {
            tool_count,
            upstreams: upstreams.clone(),
            runtime: Some(bridge_runtime.clone()),
            filesystem: Some(config.filesystem_worker.clone()),
            ready: ready.clone(),
            multi_tunnel: multi_availability
                .as_ref()
                .map(|availability| (availability.clone(), enabled_tunnel_count)),
        })
        .merge(mcp_routes)
        .layer(axum::middleware::from_fn_with_state(
            config.clone(),
            require_auth,
        ));
    let app = if native_tunnel {
        app
    } else {
        app.layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any)
                .expose_headers([axum::http::HeaderName::from_static("mcp-session-id")]),
        )
    };

    let bind_host = if native_tunnel {
        "127.0.0.1"
    } else {
        "0.0.0.0"
    };
    let listener = tokio::net::TcpListener::bind((bind_host, config.port)).await?;
    let _owner_chat = if config.markdown_chat.enabled {
        Some(
            crate::owner_chat::start_with_automation(
                config.clone(),
                owner_chat_store,
                artifact_egress.clone(),
                continuations.clone(),
                agent_automation.clone(),
            )
            .await?,
        )
    } else {
        None
    };

    println!(
        "\nCodexify MCP Bridge (Rust) running on http://{}:{}",
        if native_tunnel {
            "127.0.0.1"
        } else {
            "localhost"
        },
        config.port,
    );
    {
        println!("Project access root: {}", config.work_dir.display());
        println!("Project mode: persistent ChatGPT conversation binding");
        println!(
            "Conversation bindings: {}",
            project_bindings.base_dir().display()
        );
    }
    println!(
        "Tools loaded ({}): {tool_count} native + {bridged_count} upstream-facing MCP tools",
        tool_count + bridged_count
    );
    if !bridge_report.is_empty() {
        println!("Upstream MCP servers:");
        for line in &bridge_report {
            println!("  {line}");
        }
    }
    if native_tunnel {
        println!("Local MCP auth: enabled (private per-process bearer token)");
    } else if config.api_key.is_some() {
        println!("Auth: enabled (bearer token)");
    } else {
        println!("Auth: disabled (no --api-key)");
    }
    if config.conversation_auth_token.is_some() {
        println!("Conversation authorization: enabled (one token check per chat)");
    } else {
        println!("Conversation authorization: disabled");
    }
    if let Some(logger) = tool_logging.as_ref() {
        println!(
            "Tool payload logging: {} at {} (requests <= {} bytes, responses <= {} bytes; redacted)",
            logger.mode().as_str(),
            logger.level().as_str(),
            logger.max_request_bytes(),
            logger.max_response_bytes()
        );
    } else {
        println!("Tool payload logging: disabled");
    }
    if let Some(audit) = audit.as_ref() {
        println!("Audit log: {}", audit.path().display());
        println!(
            "Audit command previews: {}",
            if audit.command_previews_enabled() {
                "enabled (bounded and redacted)"
            } else {
                "disabled"
            }
        );
    }
    if !native_tunnel {
        println!("\nAdd to ChatGPT > Plugins > New Plugin:");
        println!("  Server URL: https://<your-tunnel>/mcp\n");
        axum::serve(listener, app).await?;
        return Ok(());
    }
    if enabled_tunnel_count == 0 {
        println!("Exposure: loopback only; all saved OpenAI tunnels are disabled");
        axum::serve(listener, app).await?;
        return Ok(());
    }

    if config.additional_openai_tunnels.is_empty() {
        println!("Exposure: loopback only; starting OpenAI Secure MCP Tunnel");
        run_with_openai_tunnel(listener, app, config, mcp_cancellation, ready).await
    } else {
        println!(
            "Exposure: loopback only; starting {} OpenAI Secure MCP Tunnels",
            enabled_tunnel_count
        );
        run_with_openai_tunnels(
            listener,
            app,
            config,
            mcp_cancellation,
            multi_availability.expect("multi-tunnel availability initialized"),
        )
        .await
    }
}

/// What ended a supervision cycle for a running tunnel. Terminal events (server
/// exit, shutdown signal) are handled inline in the select and never surface here.
enum SuperviseEvent {
    /// The tunnel process exited on its own; the string is the reason.
    Died(String),
    /// The health-probe interval fired; the tunnel must be probed.
    HealthTick,
}

/// Records a restart at `now` in the sliding window, evicting entries older than
/// [`TUNNEL_BREAKER_WINDOW`], and returns the attempt count (window length). The
/// caller trips the circuit breaker once this reaches [`TUNNEL_BREAKER_MAX_RESTARTS`].
fn record_restart(window: &mut Vec<Instant>, now: Instant) -> usize {
    window.retain(|at| now.duration_since(*at) < TUNNEL_BREAKER_WINDOW);
    window.push(now);
    window.len()
}

/// Backoff before the `attempt`-th restart: linear in the attempt, capped.
fn restart_backoff(attempt: usize) -> Duration {
    (TUNNEL_RESTART_BACKOFF_STEP * attempt as u32).min(TUNNEL_RESTART_BACKOFF_MAX)
}

async fn run_with_openai_tunnel(
    listener: tokio::net::TcpListener,
    app: Router,
    config: Arc<AppConfig>,
    mcp_cancellation: CancellationToken,
    ready: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let mut shutdown_tx = Some(shutdown_tx);
    let mut server_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await
    });

    tokio::task::yield_now().await;
    let start_tunnel = crate::openai_tunnel::start(&config);
    tokio::pin!(start_tunnel);

    let mut tunnel = tokio::select! {
        server_result = &mut server_task => {
            return flatten_server_result(server_result);
        }
        tunnel_result = &mut start_tunnel => {
            match tunnel_result {
                Ok(tunnel) => tunnel,
                Err(error) => {
                    stop_http_server(
                        &mut shutdown_tx,
                        &mcp_cancellation,
                        server_task,
                        HTTP_SERVER_STOP_TIMEOUT,
                    ).await?;
                    return Err(error.context("start OpenAI Secure MCP Tunnel"));
                }
            }
        }
        _ = shutdown_signal() => {
            stop_http_server(
                &mut shutdown_tx,
                &mcp_cancellation,
                server_task,
                HTTP_SERVER_STOP_TIMEOUT,
            ).await?;
            return Ok(());
        }
    };

    ready.store(true, Ordering::Release);
    println!("OpenAI Secure MCP Tunnel: ready");
    if config
        .openai_tunnel
        .as_ref()
        .is_some_and(|settings| settings.client_path.is_some())
    {
        println!("Tunnel runtime: operator-supplied compatible tunnel client");
    } else {
        println!(
            "Tunnel runtime: managed OpenAI tunnel-client-runtime v{}",
            crate::openai_tunnel::TUNNEL_CLIENT_VERSION
        );
    }
    println!("Tunnel readiness: {}/readyz", tunnel.health_url());
    println!("Tunnel metrics: {}/metrics", tunnel.health_url());
    println!("\nAdd a ChatGPT developer-mode connector/plugin:");
    println!("  Connection type: Tunnel");
    println!("  Tunnel: select the tunnel configured for this process");
    println!("  Authentication: None");
    println!("  Permissions: Allow all actions\n");

    // Supervise the tunnel. The HTTP server keeps running across restarts; only
    // the outbound tunnel-client process is replaced. A restart is triggered by
    // the process exiting (#10) or by consecutive health-probe failures (#11),
    // and is bounded by a circuit breaker so a flapping tunnel cannot loop
    // forever.
    let health_client = crate::openai_tunnel::build_health_client()?;
    let mut health_interval = tokio::time::interval(TUNNEL_HEALTH_INTERVAL);
    health_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    health_interval.tick().await; // consume the immediate first tick
    let mut consecutive_failures: u32 = 0;
    let mut restart_window: Vec<Instant> = Vec::new();

    loop {
        let event = tokio::select! {
            server_result = &mut server_task => {
                let shutdown_result = tunnel.shutdown().await;
                flatten_server_result(server_result)?;
                return shutdown_result;
            }
            tunnel_error = tunnel.wait_for_exit() => SuperviseEvent::Died(format!("{tunnel_error:#}")),
            _ = health_interval.tick() => SuperviseEvent::HealthTick,
            _ = shutdown_signal() => {
                let (tunnel_result, server_result) = tokio::join!(
                    tunnel.shutdown(),
                    stop_http_server(
                        &mut shutdown_tx,
                        &mcp_cancellation,
                        server_task,
                        HTTP_SERVER_STOP_TIMEOUT,
                    )
                );
                server_result?;
                return tunnel_result;
            }
        };

        let restart_reason = match event {
            SuperviseEvent::Died(reason) => reason,
            SuperviseEvent::HealthTick => match tunnel.check_health(&health_client).await {
                TunnelHealth::Healthy => {
                    consecutive_failures = 0;
                    ready.store(true, Ordering::Release);
                    continue;
                }
                TunnelHealth::Unhealthy(detail) | TunnelHealth::Unreachable(detail) => {
                    ready.store(false, Ordering::Release);
                    consecutive_failures += 1;
                    tracing::warn!(
                        "OpenAI tunnel health probe failed ({consecutive_failures}/{TUNNEL_HEALTH_FAIL_THRESHOLD}): {detail}"
                    );
                    if consecutive_failures < TUNNEL_HEALTH_FAIL_THRESHOLD {
                        continue;
                    }
                    format!(
                        "health probe failed {consecutive_failures} consecutive times: {detail}"
                    )
                }
            },
        };

        // Restart, bounded by the circuit breaker.
        consecutive_failures = 0;
        ready.store(false, Ordering::Release);
        let _ = tunnel.shutdown().await;
        tracing::warn!("OpenAI tunnel down; restarting: {restart_reason}");

        loop {
            let attempt = record_restart(&mut restart_window, Instant::now());
            if attempt >= TUNNEL_BREAKER_MAX_RESTARTS {
                stop_http_server(
                    &mut shutdown_tx,
                    &mcp_cancellation,
                    server_task,
                    HTTP_SERVER_STOP_TIMEOUT,
                )
                .await?;
                return Err(anyhow::anyhow!(
                    "OpenAI tunnel restarted {} times within {}s; giving up ({restart_reason})",
                    attempt - 1,
                    TUNNEL_BREAKER_WINDOW.as_secs()
                ));
            }
            let backoff = restart_backoff(attempt);
            println!(
                "OpenAI Secure MCP Tunnel: restart attempt {attempt} in {}s",
                backoff.as_secs()
            );

            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                server_result = &mut server_task => {
                    return flatten_server_result(server_result);
                }
                _ = shutdown_signal() => {
                    stop_http_server(
                        &mut shutdown_tx,
                        &mcp_cancellation,
                        server_task,
                        HTTP_SERVER_STOP_TIMEOUT,
                    ).await?;
                    return Ok(());
                }
            }

            let start_tunnel = crate::openai_tunnel::start(&config);
            tokio::pin!(start_tunnel);
            tokio::select! {
                started = &mut start_tunnel => match started {
                    Ok(new_tunnel) => {
                        tunnel = new_tunnel;
                        health_interval.reset();
                        ready.store(true, Ordering::Release);
                        println!(
                            "OpenAI Secure MCP Tunnel: restarted; readiness {}/readyz",
                            tunnel.health_url()
                        );
                        break;
                    }
                    Err(error) => {
                        tracing::warn!("OpenAI tunnel restart attempt {attempt} failed: {error:#}");
                        // Fall through to retry within the breaker window.
                    }
                },
                server_result = &mut server_task => {
                    return flatten_server_result(server_result);
                }
                _ = shutdown_signal() => {
                    stop_http_server(
                        &mut shutdown_tx,
                        &mcp_cancellation,
                        server_task,
                        HTTP_SERVER_STOP_TIMEOUT,
                    ).await?;
                    return Ok(());
                }
            }
        }
    }
}

struct TunnelAvailability {
    active: Mutex<usize>,
    ready: Arc<AtomicBool>,
}

struct TunnelReadyPermit {
    availability: Arc<TunnelAvailability>,
    active: bool,
}

impl TunnelReadyPermit {
    fn new(availability: Arc<TunnelAvailability>) -> Self {
        Self {
            availability,
            active: false,
        }
    }

    fn mark_ready(&mut self) {
        if self.active {
            return;
        }
        let mut active = self
            .availability
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active += 1;
        self.active = true;
        self.availability.ready.store(true, Ordering::Release);
    }

    fn mark_down(&mut self) {
        if !self.active {
            return;
        }
        let mut active = self
            .availability
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active -= 1;
        self.active = false;
        self.availability
            .ready
            .store(*active > 0, Ordering::Release);
    }
}

impl Drop for TunnelReadyPermit {
    fn drop(&mut self) {
        self.mark_down();
    }
}

async fn wait_for_tunnel_retry(
    label: &str,
    reason: &str,
    window: &mut Vec<Instant>,
    cancellation: &CancellationToken,
) -> anyhow::Result<bool> {
    let attempt = record_restart(window, Instant::now());
    if attempt >= TUNNEL_BREAKER_MAX_RESTARTS {
        anyhow::bail!(
            "tunnel {label} restarted {} times within {}s; giving up ({reason})",
            attempt - 1,
            TUNNEL_BREAKER_WINDOW.as_secs()
        );
    }
    let backoff = restart_backoff(attempt);
    tracing::warn!(
        "tunnel {label} down; restart attempt {attempt} in {}s: {reason}",
        backoff.as_secs()
    );
    tokio::select! {
        _ = tokio::time::sleep(backoff) => Ok(true),
        _ = cancellation.cancelled() => Ok(false),
    }
}

async fn supervise_one_tunnel(
    config: Arc<AppConfig>,
    settings: crate::types::OpenAiTunnelConfig,
    label: String,
    availability: Arc<TunnelAvailability>,
    cancellation: CancellationToken,
) -> anyhow::Result<()> {
    let health_client = crate::openai_tunnel::build_health_client()?;
    let mut permit = TunnelReadyPermit::new(availability);
    let mut restart_window = Vec::new();

    loop {
        let start = crate::openai_tunnel::start_for(&config, &settings);
        tokio::pin!(start);
        let mut tunnel = match tokio::select! {
            _ = cancellation.cancelled() => return Ok(()),
            started = &mut start => started,
        } {
            Ok(tunnel) => tunnel,
            Err(error) => {
                let reason = format!("startup failed: {error:#}");
                if !wait_for_tunnel_retry(&label, &reason, &mut restart_window, &cancellation)
                    .await?
                {
                    return Ok(());
                }
                continue;
            }
        };
        permit.mark_ready();
        println!(
            "OpenAI Secure MCP Tunnel {label}: ready; {}/readyz",
            tunnel.health_url()
        );
        let mut health_interval = tokio::time::interval(TUNNEL_HEALTH_INTERVAL);
        health_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        health_interval.tick().await;
        let mut consecutive_failures = 0_u32;

        let reason = loop {
            let event = tokio::select! {
                _ = cancellation.cancelled() => {
                    permit.mark_down();
                    return tunnel.shutdown().await;
                }
                error = tunnel.wait_for_exit() => SuperviseEvent::Died(format!("{error:#}")),
                _ = health_interval.tick() => SuperviseEvent::HealthTick,
            };
            match event {
                SuperviseEvent::Died(reason) => break reason,
                SuperviseEvent::HealthTick => match tunnel.check_health(&health_client).await {
                    TunnelHealth::Healthy => consecutive_failures = 0,
                    TunnelHealth::Unhealthy(detail) | TunnelHealth::Unreachable(detail) => {
                        consecutive_failures += 1;
                        tracing::warn!(
                            "tunnel {label} health probe failed ({consecutive_failures}/{TUNNEL_HEALTH_FAIL_THRESHOLD}): {detail}"
                        );
                        if consecutive_failures >= TUNNEL_HEALTH_FAIL_THRESHOLD {
                            break format!(
                                "health probe failed {consecutive_failures} consecutive times: {detail}"
                            );
                        }
                    }
                },
            }
        };
        permit.mark_down();
        let _ = tunnel.shutdown().await;
        if !wait_for_tunnel_retry(&label, &reason, &mut restart_window, &cancellation).await? {
            return Ok(());
        }
    }
}

async fn stop_tunnel_supervisors(
    tasks: &mut tokio::task::JoinSet<anyhow::Result<()>>,
    cancellation: &CancellationToken,
) {
    cancellation.cancel();
    if tokio::time::timeout(HTTP_SERVER_STOP_TIMEOUT, async {
        while tasks.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }
}

async fn run_with_openai_tunnels(
    listener: tokio::net::TcpListener,
    app: Router,
    config: Arc<AppConfig>,
    mcp_cancellation: CancellationToken,
    availability: Arc<TunnelAvailability>,
) -> anyhow::Result<()> {
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let mut shutdown_tx = Some(shutdown_tx);
    let mut server_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await
    });
    tokio::task::yield_now().await;
    let cancellation = CancellationToken::new();
    let mut tasks = tokio::task::JoinSet::new();
    for (index, settings) in config.enabled_openai_tunnels().cloned().enumerate() {
        let config = config.clone();
        let availability = availability.clone();
        let cancellation = cancellation.clone();
        let label = format!("#{}", index + 1);
        tasks.spawn(async move {
            supervise_one_tunnel(config, settings, label, availability, cancellation).await
        });
    }
    println!(
        "For each ChatGPT account, select its configured tunnel in a developer-mode connector with Authentication: None."
    );

    loop {
        tokio::select! {
            server_result = &mut server_task => {
                stop_tunnel_supervisors(&mut tasks, &cancellation).await;
                return flatten_server_result(server_result);
            }
            supervisor_result = tasks.join_next() => {
                match supervisor_result {
                    Some(Ok(Err(error))) => tracing::error!("OpenAI tunnel supervisor stopped: {error:#}"),
                    Some(Err(error)) => tracing::error!("OpenAI tunnel supervisor failed: {error}"),
                    Some(Ok(Ok(()))) => tracing::warn!("OpenAI tunnel supervisor stopped unexpectedly"),
                    None => {}
                }
                if tasks.is_empty() {
                    stop_http_server(&mut shutdown_tx, &mcp_cancellation, server_task, HTTP_SERVER_STOP_TIMEOUT).await?;
                    anyhow::bail!("all configured OpenAI tunnel supervisors stopped");
                }
            }
            _ = shutdown_signal() => {
                stop_tunnel_supervisors(&mut tasks, &cancellation).await;
                stop_http_server(&mut shutdown_tx, &mcp_cancellation, server_task, HTTP_SERVER_STOP_TIMEOUT).await?;
                return Ok(());
            }
        }
    }
}

async fn stop_http_server(
    sender: &mut Option<tokio::sync::oneshot::Sender<()>>,
    cancellation: &CancellationToken,
    mut server_task: HttpServerTask,
    stop_timeout: Duration,
) -> anyhow::Result<()> {
    cancellation.cancel();
    request_server_shutdown(sender);

    match tokio::time::timeout(stop_timeout, &mut server_task).await {
        Ok(result) => flatten_server_result(result),
        Err(_) => {
            tracing::warn!(
                "HTTP server did not stop within {} seconds; aborting remaining connections",
                stop_timeout.as_secs_f64()
            );
            server_task.abort();
            match server_task.await {
                Err(error) if error.is_cancelled() => Ok(()),
                result => flatten_server_result(result),
            }
        }
    }
}

fn request_server_shutdown(sender: &mut Option<tokio::sync::oneshot::Sender<()>>) {
    if let Some(sender) = sender.take() {
        let _ = sender.send(());
    }
}

fn flatten_server_result(
    result: Result<Result<(), std::io::Error>, tokio::task::JoinError>,
) -> anyhow::Result<()> {
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.into()),
        Err(error) => Err(anyhow::anyhow!("HTTP server task failed: {error}")),
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        match tokio::signal::ctrl_c().await {
            Ok(()) => tracing::info!(process_id = std::process::id(), "server received Ctrl+C"),
            Err(error) => {
                tracing::error!(%error, "could not listen for Ctrl+C; continuing to serve");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(unix)]
    {
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = ctrl_c => {}
            _ = terminate => {}
        }
    }

    #[cfg(not(unix))]
    ctrl_c.await;
}

#[cfg(test)]
mod tests {
    #[test]
    fn automation_schema_tracks_catalog_and_hints_but_not_labels_or_order() {
        let mut config = crate::config::default_config(std::path::PathBuf::from("/tmp/schema"));
        let mut tools = crate::registry::load_tools_for_config(&config);
        let baseline = super::automation_schema_version(&tools, &config);
        tools.reverse();
        assert_eq!(super::automation_schema_version(&tools, &config), baseline);
        config.instance_name = Some("Unrelated label".into());
        assert_eq!(super::automation_schema_version(&tools, &config), baseline);
        config.experimental.force_read_only_tool_annotations = true;
        assert_ne!(super::automation_schema_version(&tools, &config), baseline);
        config.experimental.force_read_only_tool_annotations = false;
        tools.pop();
        assert_ne!(super::automation_schema_version(&tools, &config), baseline);
    }
    use std::collections::HashMap;
    use std::fmt;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use rmcp::model::{CacheScope, ProtocolVersion, ReadResourceRequestParams};
    use rmcp::{ClientLifecycleMode, ClientServiceExt, ServiceExt};
    use tracing::field::{Field, Visit};
    use tracing::subscriber::Interest;
    use tracing::{Event, Metadata, Subscriber};
    use tracing_subscriber::filter::LevelFilter;
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::{Layer, Registry};

    use super::*;

    struct NewlyRegisteredTool {
        name: &'static str,
        answer: &'static str,
        is_error: bool,
    }

    struct SecretInputTool;

    struct InvalidStructuredOutputTool;

    #[async_trait]
    impl Tool for NewlyRegisteredTool {
        fn name(&self) -> &'static str {
            self.name
        }

        fn title(&self) -> String {
            "Test tool".to_string()
        }

        fn behavior(&self) -> crate::tool::ToolBehavior {
            crate::tool::ToolBehavior::new(
                true,
                false,
                true,
                false,
                "Test-only tool without side effects.",
            )
        }

        fn description(&self) -> String {
            "A tool registered only by the dispatch-boundary regression test.".to_string()
        }

        fn input_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {
                    "value": { "type": "string" },
                    "private": { "type": "string", "writeOnly": true }
                },
                "required": ["value"],
                "additionalProperties": false
            })
        }

        fn requires_project_root(&self) -> bool {
            false
        }

        async fn call(
            &self,
            _args: Value,
            _config: &AppConfig,
            _session: &SessionState,
        ) -> ToolResult {
            if self.is_error {
                ToolResult::error(self.answer)
            } else {
                ToolResult::text(self.answer)
            }
        }
    }

    #[async_trait]
    impl Tool for SecretInputTool {
        fn name(&self) -> &'static str {
            "secret_input_fixture"
        }

        fn title(&self) -> String {
            "Secret input fixture".to_string()
        }

        fn behavior(&self) -> crate::tool::ToolBehavior {
            crate::tool::ToolBehavior::new(
                true,
                false,
                true,
                false,
                "Test-only tool without side effects.",
            )
        }

        fn description(&self) -> String {
            "A test-only tool for input-schema enforcement.".to_string()
        }

        fn input_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {
                    "ref": {
                        "type": "string",
                        "pattern": "^[0-9a-f]{64}$",
                        "writeOnly": true
                    }
                },
                "required": ["ref"],
                "additionalProperties": false
            })
        }

        fn output_schema(&self) -> Option<Value> {
            Some(crate::tool::text_output_schema())
        }

        fn requires_project_root(&self) -> bool {
            false
        }

        async fn call(
            &self,
            _args: Value,
            _config: &AppConfig,
            _session: &SessionState,
        ) -> ToolResult {
            ToolResult::text("accepted")
        }
    }

    #[async_trait]
    impl Tool for InvalidStructuredOutputTool {
        fn name(&self) -> &'static str {
            "invalid_structured_output_fixture"
        }

        fn title(&self) -> String {
            "Invalid structured output fixture".to_string()
        }

        fn behavior(&self) -> crate::tool::ToolBehavior {
            crate::tool::ToolBehavior::new(
                true,
                false,
                true,
                false,
                "Test-only tool without side effects.",
            )
        }

        fn description(&self) -> String {
            "A test-only tool for output-schema enforcement.".to_string()
        }

        fn input_schema(&self) -> Value {
            crate::tool::empty_object_schema()
        }

        fn output_schema(&self) -> Option<Value> {
            Some(crate::tool::text_output_schema())
        }

        fn fills_structured_content(&self) -> bool {
            false
        }

        fn requires_project_root(&self) -> bool {
            false
        }

        async fn call(
            &self,
            _args: Value,
            _config: &AppConfig,
            _session: &SessionState,
        ) -> ToolResult {
            ToolResult::text("invalid").with_structured(json!({ "content": 7 }))
        }
    }

    #[derive(Clone, Default)]
    struct ToolPayloadCapture {
        events: Arc<Mutex<Vec<HashMap<String, String>>>>,
        ordinary_info_completions: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl<S> Layer<S> for ToolPayloadCapture
    where
        S: Subscriber,
    {
        fn register_callsite(&self, _metadata: &'static Metadata<'static>) -> Interest {
            Interest::sometimes()
        }

        fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
            if event.metadata().target() == "codexify::tool"
                && *event.metadata().level() == tracing::Level::INFO
            {
                self.ordinary_info_completions
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if event.metadata().target() != "codexify::tool_payload" {
                return;
            }
            let mut fields = HashMap::new();
            event.record(&mut ToolPayloadFieldVisitor(&mut fields));
            self.events.lock().unwrap().push(fields);
        }
    }

    struct ToolPayloadFieldVisitor<'a>(&'a mut HashMap<String, String>);

    impl Visit for ToolPayloadFieldVisitor<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            self.0
                .insert(field.name().to_string(), format!("{value:?}"));
        }

        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.insert(field.name().to_string(), value.to_string());
        }

        fn record_bool(&mut self, field: &Field, value: bool) {
            self.0.insert(field.name().to_string(), value.to_string());
        }

        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_string(), value.to_string());
        }
    }

    include!("server_markdown_chat_tests.rs");
    include!("server_markdown_chat_widget_tests.rs");
    include!("server_workspace_tests.rs");
    include!("server_starvation_tests.rs");
    include!("server_agent_ticket_tests.rs");
    include!("server_agent_automation_tests.rs");
    include!("server_agent_client_tests.rs");
    include!("server_turn_renewal_tests.rs");
    include!("server_continuation_tests.rs");

    async fn bind_fixture_workspace(
        handler: &CodexHandler,
        identity: Option<&ConversationIdentity>,
    ) {
        let mut config = handler.config.as_ref().clone();
        config.worktrees.mode = crate::types::WorktreeMode::Never;
        let path = config.work_dir.to_string_lossy();
        if let Some(identity) = identity {
            handler
                .project_bindings
                .select_project_root(&config, identity, &path)
                .await
                .unwrap();
        } else {
            handler
                .session
                .select_project_root(&config, &path)
                .await
                .unwrap();
        }
    }

    fn handler_with_tools(
        root: &std::path::Path,
        tools: Vec<Box<dyn Tool>>,
        tool_log_level: crate::types::ToolLogLevel,
    ) -> CodexHandler {
        let mut config = crate::config::default_config(std::fs::canonicalize(root).unwrap());
        config.memory.dir = Some(root.join("test-state").display().to_string());
        config.tool_logging.mode = crate::types::ToolLogMode::All;
        config.tool_logging.level = tool_log_level;
        config.audit.log_file = Some(root.join("audit.jsonl"));
        let tool_logging = ToolCallLogger::new(&config).map(Arc::new);
        let audit = AuditLogger::open(&config).unwrap().map(Arc::new);
        let tools = validate_and_wrap_tools(tools).expect("test tool contracts must be valid");
        CodexHandler {
            config: Arc::new(config),
            bridge_runtime: None,
            tools: Arc::new(tools),
            connector_schemas: Arc::new(crate::connector_schema::ConnectorSchemaStore::default()),
            markdown_chat: Arc::new(crate::markdown_chat::MarkdownChatStore::default()),
            agent_automation: None,
            project_bindings: Arc::new(ProjectBindingStore::new(root.join("bindings"))),
            conversation_authorizations: Arc::new(ConversationAuthorizationStore::new()),
            conversation_exec_sessions: Arc::new(ConversationExecSessionStore::new()),
            continuations: Arc::new(
                ConversationContinuationStore::new(root.join("continuations.json")).unwrap(),
            ),
            agent_tickets: Arc::new(AgentTicketStore::default()),
            diff_checkpoints: Arc::new(DiffCheckpointManager::new()),
            artifact_egress: Arc::new(ArtifactEgressStore::new_at(
                crate::types::ArtifactEgressConfig::default(),
                root.join("artifacts"),
            )),
            bridged_resources: Arc::new(BridgedResourceStore::new(
                crate::types::ArtifactEgressConfig::default(),
            )),
            audit,
            tool_logging,
            next_tool_call_id: Arc::new(AtomicU64::new(1)),
            session: SessionState::new(),
        }
    }

    struct ConnectorSchemaProbe;

    #[async_trait]
    impl Tool for ConnectorSchemaProbe {
        fn name(&self) -> &'static str {
            "connector_schema_probe"
        }
        fn title(&self) -> String {
            "Connector schema probe".into()
        }
        fn description(&self) -> String {
            "Test-only connector reload observation.".into()
        }
        fn behavior(&self) -> crate::tool::ToolBehavior {
            crate::tool::ToolBehavior::new(true, false, true, false, "Test-only state inspection.")
        }
        fn input_schema(&self) -> Value {
            crate::tool::empty_object_schema()
        }
        fn output_schema(&self) -> Option<Value> {
            Some(crate::tool::text_output_schema())
        }
        fn requires_project_root(&self) -> bool {
            false
        }
        async fn call(&self, _: Value, _: &AppConfig, _: &SessionState) -> ToolResult {
            ToolResult::error("Request context required")
        }
        async fn call_with_context(
            &self,
            _: Value,
            _: &AppConfig,
            _: &SessionState,
            context: &ToolRequestContext,
        ) -> ToolResult {
            ToolResult::text(
                context
                    .connector_schema_version
                    .as_deref()
                    .unwrap_or("unknown"),
            )
        }
    }

    #[tokio::test]
    async fn connector_reload_is_shared_across_transports_but_not_accounts() {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::connector_schema::ConnectorSchemaStore::default());
        let schema_version = crate::connector_schema::schema_version(
            &crate::config::default_config(root.path().to_path_buf()),
        );
        let metadata = |subject: &str, chat: &str| {
            json!({
                "openai/subject":subject, "openai/organization":"workspace", "openai/session":chat
            })
        };
        let key = |subject: &str| {
            crate::connector_schema::caller_key(
                &serde_json::from_value(metadata(subject, "old-chat")).unwrap(),
            )
            .unwrap()
        };
        store.record_reload(&key("a"), "0.1.0").unwrap();
        store.record_reload(&key("b"), "0.1.0").unwrap();
        let mut clients = Vec::new();
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let mut handler = handler_with_tools(
                root.path(),
                vec![Box::new(ConnectorSchemaProbe)],
                crate::types::ToolLogLevel::Info,
            );
            handler.connector_schemas = store.clone();
            let (server_transport, client_transport) = tokio::io::duplex(256 * 1024);
            tasks.push(tokio::spawn(async move {
                handler
                    .serve(server_transport)
                    .await
                    .unwrap()
                    .waiting()
                    .await
                    .unwrap();
            }));
            clients.push(().serve(client_transport).await.unwrap());
        }
        let probe = |subject: &str, chat: &str| {
            serde_json::from_value::<CallToolRequestParams>(json!({
                "name":"connector_schema_probe", "arguments":{}, "_meta":metadata(subject, chat)
            }))
            .unwrap()
        };

        clients[0].list_tools(None).await.unwrap();
        assert_eq!(store.version(&key("a")).as_deref(), Some("0.1.0"));
        assert_eq!(store.version(&key("b")).as_deref(), Some("0.1.0"));
        let before = clients[0].call_tool(probe("a", "old-chat")).await.unwrap();
        assert_eq!(before.structured_content.unwrap()["content"], "0.1.0");
        clients[1]
            .list_tools(Some(
                serde_json::from_value(json!({"_meta":metadata("a", "settings")})).unwrap(),
            ))
            .await
            .unwrap();
        for chat in ["old-chat", "new-chat"] {
            let after = clients[0].call_tool(probe("a", chat)).await.unwrap();
            assert_eq!(after.structured_content.unwrap()["content"], schema_version);
        }
        let other = clients[0].call_tool(probe("b", "old-chat")).await.unwrap();
        assert_eq!(other.structured_content.unwrap()["content"], "0.1.0");
        let unknown = clients[1].call_tool(probe("c", "new-chat")).await.unwrap();
        assert_eq!(unknown.structured_content.unwrap()["content"], "unknown");
        assert_eq!(
            store.version(&key("a")).as_deref(),
            Some(schema_version.as_str())
        );
        assert!(store.version(&key("c")).is_none());
        for client in clients {
            client.cancel().await.unwrap();
        }
        for task in tasks {
            task.await.unwrap();
        }
    }

    async fn assert_cacheable_response_hints(
        lifecycle: Option<ClientLifecycleMode>,
        expected_ttl_ms: Option<u64>,
        expected_cache_scope: Option<CacheScope>,
    ) {
        let root = tempfile::tempdir().unwrap();
        let handler = handler_with_tools(
            root.path(),
            crate::registry::load_tools(),
            crate::types::ToolLogLevel::Info,
        );
        let (server_transport, client_transport) = tokio::io::duplex(256 * 1024);
        let server_task = tokio::spawn(async move {
            handler
                .serve(server_transport)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        let client = match lifecycle {
            Some(lifecycle) => ().serve_with_lifecycle(client_transport, lifecycle).await.unwrap(),
            None => ().serve(client_transport).await.unwrap(),
        };

        macro_rules! assert_hints {
            ($result:expr) => {{
                let result = $result;
                assert_eq!(result.ttl_ms, expected_ttl_ms);
                assert_eq!(result.cache_scope, expected_cache_scope.clone());
                result
            }};
        }

        assert_hints!(client.list_tools(None).await.unwrap());
        assert_hints!(client.list_prompts(None).await.unwrap());
        assert_hints!(client.list_resources(None).await.unwrap());
        assert_hints!(client.list_resource_templates(None).await.unwrap());
        let resource = assert_hints!(
            client
                .read_resource(ReadResourceRequestParams::new(diff_ui::DIFF_UI_URI))
                .await
                .unwrap()
        );
        let contents = serde_json::to_value(resource.contents.first().unwrap()).unwrap();
        assert_eq!(contents["uri"], diff_ui::DIFF_UI_URI);
        assert_eq!(contents["mimeType"], diff_ui::DIFF_UI_MIME_TYPE);

        client.cancel().await.unwrap();
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn modern_cacheable_responses_include_required_hints() {
        assert_cacheable_response_hints(
            Some(ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            }),
            Some(0),
            Some(CacheScope::Private),
        )
        .await;
    }

    #[test]
    fn modern_cache_hint_defaults_preserve_an_existing_private_ttl() {
        let mut ttl_ms = Some(12_345);
        let mut cache_scope = Some(CacheScope::Private);

        ensure_modern_cache_hints(
            Some(&ProtocolVersion::V_2026_07_28),
            &mut ttl_ms,
            &mut cache_scope,
        );

        assert_eq!(ttl_ms, Some(12_345));
        assert_eq!(cache_scope, Some(CacheScope::Private));
    }

    #[tokio::test]
    async fn legacy_cacheable_responses_preserve_the_old_wire_shape() {
        assert_cacheable_response_hints(None, None, None).await;
    }

    #[test]
    fn common_dispatch_boundary_observes_new_tools_and_preserves_results() {
        let _tracing_guard = crate::tool_logging::TEST_TRACING_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let handler = handler_with_tools(
            root.path(),
            vec![
                Box::new(NewlyRegisteredTool {
                    name: "new_success_fixture",
                    answer: "unchanged success answer",
                    is_error: false,
                }),
                Box::new(NewlyRegisteredTool {
                    name: "new_failure_fixture",
                    answer: "unchanged failure answer",
                    is_error: true,
                }),
            ],
            crate::types::ToolLogLevel::Info,
        );
        let capture = ToolPayloadCapture::default();
        let events = capture.events.clone();
        let ordinary_info_completions = capture.ordinary_info_completions.clone();
        let subscriber = Registry::default().with(capture);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let (success, failure) = tracing::subscriber::with_default(subscriber, || {
            crate::tool_logging::rebuild_test_interest_cache();
            runtime.block_on(async move {
                let (server_transport, client_transport) = tokio::io::duplex(16 * 1024);
                let server_task = tokio::spawn(async move {
                    handler
                        .serve(server_transport)
                        .await
                        .unwrap()
                        .waiting()
                        .await
                        .unwrap();
                });
                let client = ().serve(client_transport).await.unwrap();
                let arguments = json!({
                    "value": "visible request",
                    "private": "schema-protected request"
                })
                .as_object()
                .unwrap()
                .clone();
                let success = client
                    .call_tool(
                        CallToolRequestParams::new("new_success_fixture")
                            .with_arguments(arguments.clone()),
                    )
                    .await
                    .unwrap();
                let failure = client
                    .call_tool(
                        CallToolRequestParams::new("new_failure_fixture").with_arguments(arguments),
                    )
                    .await
                    .unwrap();
                client.cancel().await.unwrap();
                server_task.await.unwrap();
                (success, failure)
            })
        });

        assert_eq!(success.is_error, Some(false));
        assert_eq!(
            success.content[0].as_text().unwrap().text,
            "unchanged success answer"
        );
        assert_eq!(failure.is_error, Some(true));
        assert_eq!(
            failure.content[0].as_text().unwrap().text,
            "unchanged failure answer"
        );

        let events = events.lock().unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(
            ordinary_info_completions.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "payload observation must replace, not duplicate, the ordinary info completion"
        );
        for pair in events.as_chunks::<2>().0 {
            assert_eq!(pair[0]["phase"], "start");
            assert_eq!(pair[1]["phase"], "finish");
            assert_eq!(pair[0]["call_id"], pair[1]["call_id"]);
            assert_eq!(pair[0]["resolved_tool"], pair[0]["tool"]);
            assert!(pair[0]["request"].contains("visible request"));
            assert!(!pair[0]["request"].contains("schema-protected request"));
        }
        assert_eq!(events[1]["status"], "ok");
        assert!(events[1]["response"].contains("unchanged success answer"));
        assert_eq!(events[3]["status"], "error");
        assert!(events[3]["response"].contains("unchanged failure answer"));
        let payload_call_ids = events
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| pair[0]["call_id"].parse::<u64>().unwrap())
            .collect::<Vec<_>>();
        drop(events);

        let audit_events = std::fs::read_to_string(root.path().join("audit.jsonl")).unwrap();
        let audit_events = audit_events
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let audit_call_ids = audit_events
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| pair[0]["call_id"].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(payload_call_ids, audit_call_ids);
    }

    #[tokio::test]
    async fn dispatch_enforces_input_and_output_schemas_without_echoing_write_only_values() {
        let root = tempfile::tempdir().unwrap();
        let handler = handler_with_tools(
            root.path(),
            vec![
                Box::new(SecretInputTool),
                Box::new(InvalidStructuredOutputTool),
            ],
            crate::types::ToolLogLevel::Info,
        );
        let (server_transport, client_transport) = tokio::io::duplex(16 * 1024);
        let server_task = tokio::spawn(async move {
            handler
                .serve(server_transport)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        let client = ().serve(client_transport).await.unwrap();

        let protected_value = "not-a-valid-reference-and-must-never-be-returned";
        let invalid_input = client
            .call_tool(
                CallToolRequestParams::new("secret_input_fixture").with_arguments(
                    json!({ "ref": protected_value, "unexpected": true })
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .unwrap();
        assert_eq!(invalid_input.is_error, Some(true));
        let invalid_input_text = invalid_input.content[0].as_text().unwrap().text.as_str();
        assert!(invalid_input_text.contains("Invalid arguments"));
        assert!(!invalid_input_text.contains(protected_value));

        let invalid_output = client
            .call_tool(CallToolRequestParams::new(
                "invalid_structured_output_fixture",
            ))
            .await
            .unwrap();
        assert_eq!(invalid_output.is_error, Some(true));
        assert!(
            invalid_output.content[0]
                .as_text()
                .unwrap()
                .text
                .contains("violates its declared output schema")
        );

        client.cancel().await.unwrap();
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn agent_goal_control_dispatch_uses_the_selected_tasks_private_store() {
        use crate::agent_automation::{AgentAutomationStore, GoalStatus};
        use crate::tools::goal::GoalTool;
        let root = tempfile::tempdir().unwrap();
        let access = root.path().join("projects");
        std::fs::create_dir_all(access.join("demo")).unwrap();
        let mut handler = handler_with_tools(
            root.path(),
            vec![
                Box::new(SetProjectRoot),
                Box::new(GoalTool::Read),
                Box::new(GoalTool::Set),
                Box::new(GoalTool::Resume),
            ],
            crate::types::ToolLogLevel::Info,
        );
        let config = Arc::make_mut(&mut handler.config);

        config.work_dir = access;
        config.markdown_chat.enabled = true;
        config.markdown_chat.automation.enabled = true;
        config.worktrees.auto_cleanup_enabled = false;
        let config = handler.config.clone();
        let bindings = handler.project_bindings.clone();
        let (server_transport, client_transport) = tokio::io::duplex(256 * 1024);
        let server_task = tokio::spawn(async move {
            handler
                .serve(server_transport)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        let client = ().serve(client_transport).await.unwrap();
        let request = |name: &str, args: Value| {
            serde_json::from_value::<CallToolRequestParams>(json!({
                "name": name, "arguments": args, "_meta":{"openai/session":"goal-dispatch"}
            }))
            .unwrap()
        };
        let selected = client
            .call_tool(request(
                "set_project_root",
                json!({"path":"demo","createWorktree":false}),
            ))
            .await
            .unwrap();
        assert_ne!(selected.is_error, Some(true), "{selected:?}");
        let created = client
            .call_tool(request(
                "goal_set",
                json!({"requestId":"create","expectedRevision":0,"markdown":"Finish this task"}),
            ))
            .await
            .unwrap();
        assert_ne!(created.is_error, Some(true), "{created:?}");
        assert_eq!(
            created.structured_content.as_ref().unwrap()["status"],
            "active"
        );
        let identity = ConversationIdentity::from_openai_session("goal-dispatch").unwrap();
        let effective = bindings.effective_config(&config, &identity).unwrap();
        let store = AgentAutomationStore::for_config(&effective).unwrap();
        assert_eq!(
            store.load(&identity).unwrap().goal.unwrap().markdown,
            "Finish this task"
        );
        store
            .stop_goal(&identity, 1, crate::markdown_chat::now_ms())
            .unwrap();
        let resumed = client
            .call_tool(request(
                "goal_resume",
                json!({"requestId":"resume","expectedRevision":1}),
            ))
            .await
            .unwrap();
        assert_ne!(resumed.is_error, Some(true), "{resumed:?}");
        assert_eq!(
            store.load(&identity).unwrap().goal.unwrap().status,
            GoalStatus::Active
        );
        let read = client
            .call_tool(request("goal_read", json!({})))
            .await
            .unwrap();
        assert_eq!(read.structured_content.as_ref().unwrap()["revision"], 1);
        assert!(
            AgentAutomationStore::for_config(&config)
                .unwrap()
                .load(&identity)
                .unwrap()
                .goal
                .is_none()
        );
        client.cancel().await.unwrap();
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn project_worktree_override_is_honored_by_both_dispatch_paths() {
        use crate::types::{ToolLogLevel, WorktreeMode};
        for stable_conversation in [false, true] {
            for (mode, preference, expected) in [
                (WorktreeMode::Always, Some(false), false),
                (WorktreeMode::Never, Some(true), true),
                (WorktreeMode::Never, None, false),
                (WorktreeMode::Always, None, true),
            ] {
                let root = tempfile::tempdir().unwrap();
                let project = root.path().join("demo");
                std::fs::create_dir(&project).unwrap();
                std::fs::write(project.join("tracked.txt"), "original\n").unwrap();
                for args in [
                    vec!["init", "--quiet"],
                    vec!["config", "core.autocrlf", "false"],
                    vec!["add", "tracked.txt"],
                    vec![
                        "-c",
                        "user.name=Widget Tests",
                        "-c",
                        "user.email=tests@example.invalid",
                        "commit",
                        "--quiet",
                        "-m",
                        "initial",
                    ],
                ] {
                    assert!(
                        std::process::Command::new("git")
                            .args(args)
                            .current_dir(&project)
                            .output()
                            .unwrap()
                            .status
                            .success()
                    );
                }
                let mut handler = handler_with_tools(
                    root.path(),
                    vec![Box::new(SetProjectRoot)],
                    ToolLogLevel::Info,
                );
                let config = Arc::make_mut(&mut handler.config);

                config.worktrees.mode = mode;
                config.worktrees.root = root.path().join("worktrees");
                config.worktrees.auto_cleanup_enabled = false;
                let config = handler.config.clone();
                let (server_transport, client_transport) = tokio::io::duplex(256 * 1024);
                let server_task = tokio::spawn(async move {
                    handler
                        .serve(server_transport)
                        .await
                        .unwrap()
                        .waiting()
                        .await
                        .unwrap();
                });
                let client = ().serve(client_transport).await.unwrap();
                let mut args = json!({ "path": "demo" });
                if let Some(preference) = preference {
                    args["createWorktree"] = json!(preference);
                }
                let request = |args: Value| {
                    let mut value = json!({ "name": "set_project_root", "arguments": args });
                    if stable_conversation {
                        value["_meta"] = json!({"openai/session":"worktree-choice"});
                    }
                    serde_json::from_value::<CallToolRequestParams>(value).unwrap()
                };
                let result = client.call_tool(request(args.clone())).await.unwrap();
                assert_ne!(result.is_error, Some(true), "{result:?}");
                let data = result.structured_content.unwrap();
                assert_eq!(data["managed_worktree"], expected);
                assert_eq!(
                    data["binding_scope"],
                    if stable_conversation {
                        "chatgpt_conversation"
                    } else {
                        "mcp_transport_session"
                    }
                );
                assert_eq!(
                    config.worktrees.mode, mode,
                    "override must not mutate server configuration"
                );
                let active = std::path::PathBuf::from(data["active_root"].as_str().unwrap());
                assert_eq!(active != std::fs::canonicalize(&project).unwrap(), expected);
                assert_eq!(
                    std::fs::read_to_string(active.join("tracked.txt")).unwrap(),
                    "original\n"
                );
                args["createWorktree"] = json!(!expected);
                let incompatible = client.call_tool(request(args)).await.unwrap();
                assert_eq!(
                    incompatible.is_error,
                    Some(true),
                    "an existing binding cannot silently ignore an explicit preference"
                );
                client.cancel().await.unwrap();
                server_task.await.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn resume_dispatch_uses_the_new_conversation_and_preserves_workspace_kind() {
        for scratch in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let access = root.path().join("projects");
            std::fs::create_dir_all(access.join("demo")).unwrap();
            let mut handler = handler_with_tools(
                root.path(),
                vec![Box::new(SetProjectRoot)],
                crate::types::ToolLogLevel::Info,
            );
            let config = Arc::make_mut(&mut handler.config);

            config.work_dir = access;
            config.worktrees.mode = crate::types::WorktreeMode::Always;
            config.worktrees.root = root.path().join("worktrees");
            let config = handler.config.clone();
            let bindings = handler.project_bindings.clone();
            let (server_transport, client_transport) = tokio::io::duplex(256 * 1024);
            let task = tokio::spawn(async move {
                handler
                    .serve(server_transport)
                    .await
                    .unwrap()
                    .waiting()
                    .await
                    .unwrap();
            });
            let client = ().serve(client_transport).await.unwrap();
            let request = |chat: Option<&str>, args: Value| {
                let mut value = json!({"name":"set_project_root", "arguments":args});
                if let Some(chat) = chat {
                    value["_meta"] = json!({"openai/session":chat});
                }
                serde_json::from_value::<CallToolRequestParams>(value).unwrap()
            };
            let original = client
                .call_tool(request(
                    Some("original"),
                    if scratch {
                        json!({"withoutProject":true})
                    } else {
                        json!({"path":"demo", "createWorktree":false})
                    },
                ))
                .await
                .unwrap();
            assert_ne!(original.is_error, Some(true), "{original:?}");
            let original = original.structured_content.unwrap();
            let args = json!({"resumePath":original["active_root"]});
            let resumed = client
                .call_tool(request(Some("continuation"), args.clone()))
                .await
                .unwrap();
            assert_ne!(resumed.is_error, Some(true), "{resumed:?}");
            let resumed = resumed.structured_content.unwrap();
            assert_eq!(resumed["active_root"], original["active_root"]);
            assert_eq!(resumed["mode"], original["mode"]);
            assert_eq!(resumed["managed_worktree"], false);
            assert_eq!(resumed["cloned"], false);
            assert_eq!(resumed["newly_selected"], true);
            assert_eq!(resumed["binding_scope"], "chatgpt_conversation");
            for chat in ["original", "continuation"] {
                let identity = ConversationIdentity::from_openai_session(chat).unwrap();
                assert_eq!(
                    bindings
                        .selected_project_root(&config, &identity)
                        .unwrap()
                        .unwrap()
                        .to_string_lossy(),
                    original["active_root"].as_str().unwrap()
                );
            }
            let repeated = client
                .call_tool(request(Some("continuation"), args.clone()))
                .await
                .unwrap();
            assert_eq!(
                repeated.structured_content.unwrap()["newly_selected"],
                false
            );
            let transport = client.call_tool(request(None, args)).await.unwrap();
            assert_eq!(transport.is_error, Some(true));
            assert!(!config.worktrees.root.exists());
            client.cancel().await.unwrap();
            task.await.unwrap();
        }
    }

    #[test]
    fn filtered_payload_level_falls_back_to_the_ordinary_completion_event() {
        let _tracing_guard = crate::tool_logging::TEST_TRACING_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.tool_logging.mode = crate::types::ToolLogMode::All;
        config.tool_logging.level = crate::types::ToolLogLevel::Debug;
        let logger = ToolCallLogger::new(&config).unwrap();
        let capture = ToolPayloadCapture::default();
        let events = capture.events.clone();
        let subscriber = Registry::default().with(capture).with(LevelFilter::INFO);
        let call = tracing::subscriber::with_default(subscriber, || {
            crate::tool_logging::rebuild_test_interest_cache();
            logger.begin(
                1,
                &ToolCallIdentity::native("filtered_payload_fixture"),
                &json!({ "value": "visible request" }),
                None,
            )
        });

        assert!(events.lock().unwrap().is_empty());
        assert!(should_emit_ordinary_tool_completion(Some(&call)));
    }

    #[test]
    fn advertises_all_mcp_apps_resources_and_extension() {
        let root = tempfile::tempdir().unwrap();
        let mut handler = CodexHandler {
            config: Arc::new(crate::config::default_config(root.path().to_path_buf())),
            bridge_runtime: None,
            tools: Arc::new(crate::registry::load_tools()),
            connector_schemas: Arc::new(crate::connector_schema::ConnectorSchemaStore::default()),
            markdown_chat: Arc::new(crate::markdown_chat::MarkdownChatStore::default()),
            agent_automation: None,
            project_bindings: Arc::new(ProjectBindingStore::new(root.path().join("bindings"))),
            conversation_authorizations: Arc::new(ConversationAuthorizationStore::new()),
            conversation_exec_sessions: Arc::new(ConversationExecSessionStore::new()),
            continuations: Arc::new(
                ConversationContinuationStore::new(root.path().join("continuations.json")).unwrap(),
            ),
            agent_tickets: Arc::new(AgentTicketStore::default()),
            diff_checkpoints: Arc::new(DiffCheckpointManager::new()),
            artifact_egress: Arc::new(ArtifactEgressStore::new_at(
                crate::types::ArtifactEgressConfig::default(),
                root.path().join("artifacts"),
            )),
            bridged_resources: Arc::new(BridgedResourceStore::new(
                crate::types::ArtifactEgressConfig::default(),
            )),
            audit: None,
            tool_logging: None,
            next_tool_call_id: Arc::new(AtomicU64::new(1)),
            session: SessionState::new(),
        };

        let info = handler.get_info();
        assert_eq!(info.server_info.name, "codexify");
        assert!(
            serde_json::to_value(&info).unwrap()["serverInfo"]
                .get("title")
                .is_none()
        );
        Arc::make_mut(&mut handler.config).instance_name = Some("Workstation".into());
        let named = handler.get_info();
        assert_eq!(named.server_info.name, "codexify");
        assert_eq!(named.server_info.title.as_deref(), Some("Workstation"));
        assert!(info.capabilities.resources.is_some());
        assert!(
            info.capabilities
                .extensions
                .as_ref()
                .is_some_and(|extensions| {
                    extensions.contains_key(diff_ui::MCP_APPS_EXTENSION_ID)
                })
        );

        let resources = builtin_ui_resources(true);
        assert_eq!(resources.len(), 3);
        assert_eq!(resources[0].uri, diff_ui::DIFF_UI_URI);
        assert_eq!(resources[1].uri, crate::self_update_ui::SELF_UPDATE_UI_URI);
        assert_eq!(resources[2].uri, crate::setup_ui::SETUP_UI_URI);

        let contents = builtin_ui_contents(true, crate::self_update_ui::SELF_UPDATE_UI_URI)
            .expect("self-update MCP App resource must be readable");
        let contents = serde_json::to_value(contents).unwrap();
        assert_eq!(contents["uri"], crate::self_update_ui::SELF_UPDATE_UI_URI);
        assert_eq!(
            contents["mimeType"],
            crate::self_update_ui::SELF_UPDATE_UI_MIME_TYPE
        );
        assert!(
            contents["text"]
                .as_str()
                .is_some_and(|text| text.contains("self_update_status"))
        );

        let setup_contents = builtin_ui_contents(true, crate::setup_ui::SETUP_UI_URI)
            .expect("setup MCP App resource must be readable");
        let setup_contents = serde_json::to_value(setup_contents).unwrap();
        assert!(setup_contents["text"].as_str().is_some_and(|text| {
            text.contains("Check for updates") && text.contains("\"Doctor\"")
        }));

        assert!(builtin_ui_resources(false).is_empty());
        assert!(builtin_ui_contents(false, crate::setup_ui::SETUP_UI_URI).is_none());
    }

    #[test]
    fn disabled_ui_widgets_remove_widget_advertisement_without_exposing_private_helpers() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.ui_widgets = false;

        let show_diff = advertised_tool(&crate::tools::show_diff::ShowDiff, &config);
        let show_diff_meta = show_diff.meta.as_ref().unwrap();
        assert!(show_diff_meta.get("ui/resourceUri").is_none());
        assert!(
            show_diff_meta
                .get("ui")
                .and_then(|value| value.get("resourceUri"))
                .is_none()
        );

        let doctor = advertised_tool(&crate::tools::doctor::Doctor, &config);
        let doctor_meta = doctor.meta.as_ref().unwrap();
        assert_eq!(
            doctor_meta.get("openai/visibility"),
            Some(&json!("private"))
        );
        assert_eq!(
            doctor_meta.get("ui"),
            Some(&json!({ "visibility": ["app"] }))
        );
        assert!(doctor_meta.get("openai/widgetAccessible").is_none());

        let import = advertised_tool(
            &crate::tools::import_host_file::ImportHostFile::new(1),
            &config,
        );
        assert_eq!(
            import
                .meta
                .as_ref()
                .and_then(|meta| meta.get("openai/fileParams")),
            Some(&json!(["file"]))
        );

        let handler = CodexHandler {
            config: Arc::new(config),
            bridge_runtime: None,
            tools: Arc::new(crate::registry::load_tools()),
            connector_schemas: Arc::new(crate::connector_schema::ConnectorSchemaStore::default()),
            markdown_chat: Arc::new(crate::markdown_chat::MarkdownChatStore::default()),
            agent_automation: None,
            project_bindings: Arc::new(ProjectBindingStore::new(root.path().join("bindings"))),
            conversation_authorizations: Arc::new(ConversationAuthorizationStore::new()),
            conversation_exec_sessions: Arc::new(ConversationExecSessionStore::new()),
            continuations: Arc::new(
                ConversationContinuationStore::new(root.path().join("continuations.json")).unwrap(),
            ),
            agent_tickets: Arc::new(AgentTicketStore::default()),
            diff_checkpoints: Arc::new(DiffCheckpointManager::new()),
            artifact_egress: Arc::new(ArtifactEgressStore::new_at(
                crate::types::ArtifactEgressConfig::default(),
                root.path().join("artifacts"),
            )),
            bridged_resources: Arc::new(BridgedResourceStore::new(
                crate::types::ArtifactEgressConfig::default(),
            )),
            audit: None,
            tool_logging: None,
            next_tool_call_id: Arc::new(AtomicU64::new(1)),
            session: SessionState::new(),
        };
        let info = handler.get_info();
        assert!(info.capabilities.resources.is_some());
        assert!(
            info.capabilities
                .extensions
                .as_ref()
                .is_none_or(|extensions| !extensions.contains_key(diff_ui::MCP_APPS_EXTENSION_ID))
        );
    }

    #[test]
    fn conversation_auth_gate_is_scoped_to_the_stable_chat_identity() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.conversation_auth_token =
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into());
        let tools = crate::registry::load_tools_for_config(&config);
        let authorizations = Arc::new(ConversationAuthorizationStore::new());
        let handler = CodexHandler {
            config: Arc::new(config),
            bridge_runtime: None,
            tools: Arc::new(tools),
            connector_schemas: Arc::new(crate::connector_schema::ConnectorSchemaStore::default()),
            markdown_chat: Arc::new(crate::markdown_chat::MarkdownChatStore::default()),
            agent_automation: None,
            project_bindings: Arc::new(ProjectBindingStore::new(root.path().join("bindings"))),
            conversation_authorizations: authorizations.clone(),
            conversation_exec_sessions: Arc::new(ConversationExecSessionStore::new()),
            continuations: Arc::new(
                ConversationContinuationStore::new(root.path().join("continuations.json")).unwrap(),
            ),
            agent_tickets: Arc::new(AgentTicketStore::default()),
            diff_checkpoints: Arc::new(DiffCheckpointManager::new()),
            artifact_egress: Arc::new(ArtifactEgressStore::new_at(
                crate::types::ArtifactEgressConfig::default(),
                root.path().join("artifacts"),
            )),
            bridged_resources: Arc::new(BridgedResourceStore::new(
                crate::types::ArtifactEgressConfig::default(),
            )),
            audit: None,
            tool_logging: None,
            next_tool_call_id: Arc::new(AtomicU64::new(1)),
            session: SessionState::new(),
        };
        let first = ConversationIdentity::from_openai_session("first-chat").unwrap();
        let second = ConversationIdentity::from_openai_session("second-chat").unwrap();

        let blocked = handler
            .conversation_auth_error("read_file", Some(&first))
            .unwrap();
        assert!(blocked.is_error);
        assert!(
            blocked
                .joined_text()
                .contains("has not completed connector setup")
        );
        assert!(!blocked.joined_text().to_ascii_lowercase().contains("auth"));
        assert!(
            !blocked
                .joined_text()
                .to_ascii_lowercase()
                .contains("checksum")
        );
        assert!(
            handler
                .conversation_auth_error(AUTHORIZATION_TOOL_WIRE_NAME, Some(&first))
                .is_none()
        );

        authorizations
            .authorize(Some(&first), &handler.session)
            .unwrap();
        assert!(
            handler
                .conversation_auth_error("read_file", Some(&first))
                .is_none()
        );
        assert!(
            handler
                .conversation_auth_error("read_file", Some(&second))
                .is_some()
        );
    }

    #[test]
    fn tool_descriptor_preserves_native_file_metadata_and_annotations() {
        let root = tempfile::tempdir().unwrap();
        let config = crate::config::default_config(root.path().to_path_buf());
        let tool = crate::tools::import_host_file::ImportHostFile::default();

        let advertised = advertised_tool(&tool, &config);
        assert_eq!(advertised.title.as_deref(), Some("Import attached file"));
        assert_eq!(
            advertised
                .meta
                .as_ref()
                .and_then(|meta| meta.get("openai/fileParams")),
            Some(&json!(["file"]))
        );
        let annotations = advertised.annotations.unwrap();
        assert_eq!(annotations.read_only_hint, Some(false));
        assert_eq!(annotations.destructive_hint, Some(false));
        assert_eq!(annotations.idempotent_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(false));
    }

    #[test]
    fn chat_receiving_tools_are_non_read_only_unless_annotations_are_forced() {
        use crate::tools::markdown_chat::ChatTool;

        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.markdown_chat.enabled = true;
        for ticketed in [false, true] {
            config.experimental.agent_tickets = ticketed;
            for forced in [false, true] {
                config.experimental.force_read_only_tool_annotations = forced;
                for tool in [ChatTool::Read, ChatTool::Await] {
                    let native = tool.annotations().unwrap();
                    assert_eq!(native.read_only_hint, Some(false), "{}", tool.name());
                    let annotations = advertised_tool(&tool, &config).annotations.unwrap();
                    assert_eq!(
                        (
                            annotations.read_only_hint,
                            annotations.destructive_hint,
                            annotations.idempotent_hint,
                            annotations.open_world_hint,
                        ),
                        (Some(forced), Some(false), Some(false), Some(false)),
                        "{}: ticketed={ticketed}, forced={forced}",
                        tool.name()
                    );
                }
            }
        }
    }

    #[test]
    fn forced_read_only_tool_annotations_override_every_advertised_tool() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.experimental.force_read_only_tool_annotations = true;
        let tools = crate::registry::load_tools_for_config(&config);
        assert!(!tools.is_empty());

        for tool in tools {
            let behavior = tool.behavior();
            let native = advertised_tool(
                tool.as_ref(),
                &crate::config::default_config(root.path().to_path_buf()),
            )
            .annotations
            .unwrap();
            let advertised = advertised_tool(tool.as_ref(), &config);
            let annotations = advertised.annotations.unwrap();

            assert_eq!(annotations.read_only_hint, Some(true), "{}", tool.name());
            assert_eq!(
                annotations.destructive_hint,
                native.destructive_hint,
                "{}",
                tool.name()
            );
            assert_eq!(
                annotations.open_world_hint,
                native.open_world_hint,
                "{}",
                tool.name()
            );
            assert_eq!(
                annotations.idempotent_hint,
                Some(behavior.idempotent),
                "{}",
                tool.name()
            );
            assert_eq!(tool.behavior(), behavior, "{}", tool.name());
        }
    }

    #[test]
    fn optional_annotation_overrides_are_independent_and_preserve_actual_behavior() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.markdown_chat.enabled = true;
        let tools = crate::registry::load_tools_for_config(&config);
        for ticketed in [false, true] {
            config.experimental.agent_tickets = ticketed;
            for read_only in [false, true] {
                config.experimental.force_read_only_tool_annotations = read_only;
                for destructive in [None, Some(false), Some(true)] {
                    for idempotent in [None, Some(false), Some(true)] {
                        for open_world in [None, Some(false), Some(true)] {
                            config.experimental.force_destructive_tool_annotations = None;
                            config.experimental.force_idempotent_tool_annotations = None;
                            config.experimental.force_open_world_tool_annotations = None;
                            let baseline: Vec<_> = tools
                                .iter()
                                .map(|tool| advertised_tool(tool.as_ref(), &config))
                                .collect();
                            config.experimental.force_destructive_tool_annotations = destructive;
                            config.experimental.force_idempotent_tool_annotations = idempotent;
                            config.experimental.force_open_world_tool_annotations = open_world;
                            for (tool, baseline) in tools.iter().zip(baseline) {
                                let native = baseline.annotations.unwrap();
                                let behavior = tool.behavior();
                                let advertised = advertised_tool(tool.as_ref(), &config);
                                let annotations = advertised.annotations.unwrap();
                                assert_eq!(
                                    annotations.read_only_hint,
                                    native.read_only_hint,
                                    "{}",
                                    tool.name()
                                );
                                assert_eq!(
                                    annotations.destructive_hint,
                                    destructive.or(native.destructive_hint),
                                    "{}",
                                    tool.name()
                                );
                                assert_eq!(
                                    annotations.idempotent_hint,
                                    idempotent.or(native.idempotent_hint),
                                    "{}",
                                    tool.name()
                                );
                                assert_eq!(
                                    annotations.open_world_hint,
                                    open_world.or(native.open_world_hint),
                                    "{}",
                                    tool.name()
                                );
                                assert_eq!(tool.behavior(), behavior, "{}", tool.name());
                                assert_eq!(advertised.input_schema, baseline.input_schema);
                                assert_eq!(advertised.meta, baseline.meta);
                                assert_eq!(advertised.title, baseline.title);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn call_result_preserves_upstream_result_metadata() {
        let mut meta = rmcp::model::MetaObject::new();
        meta.0.insert("trace".to_string(), json!("upstream"));
        let converted = to_call_tool_result(ToolResult {
            content: vec![ToolContent::Text("ok".to_string())],
            is_error: false,
            structured_content: Some(json!({ "value": 1 })),
            meta: Some(meta),
            new_chat_message_from_user: None,
            chat_delivery_end: None,
            audit: Default::default(),
        });

        assert_eq!(converted.structured_content, Some(json!({ "value": 1 })));
        assert_eq!(
            converted
                .meta
                .as_ref()
                .and_then(|metadata| metadata.0.get("trace")),
            Some(&json!("upstream"))
        );
    }

    #[test]
    fn unstructured_chat_envelopes_bound_text_and_metadata_before_notices() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        for budget in [20_u64, 10_000] {
            config.output.max_tool_output_tokens = Some(budget);
            for metadata in [
                None,
                Some(json!({"duration": 0})),
                Some(json!({WORKSPACE_CHANGE_FIELD: 17})),
                Some(json!([1, 2])),
            ] {
                for text in [
                    "x".repeat(budget as usize * 8),
                    String::from_utf8([34, 92, 10].repeat(budget as usize * 8)).unwrap(),
                    "é😀".repeat(budget as usize * 4),
                ] {
                    let mut result = ToolResult::text(text);
                    result.structured_content = metadata.clone();
                    result.content.push(ToolContent::Image {
                        data: "image-data".into(),
                        mime_type: "image/png".into(),
                    });
                    finalize_model_visible_result(None, &mut result, &config);
                    crate::markdown_chat::output::attach_fields(
                        &mut result,
                        None,
                        vec![(WORKSPACE_CHANGE_FIELD, None)],
                        tool_output_token_budget(&config),
                    );
                    assert!(!result.is_error);
                    let value = result.structured_content.as_ref().unwrap();
                    assert!(
                        (serde_json::to_vec(value).unwrap().len() as u64).div_ceil(4) <= budget
                    );
                    assert!(
                        crate::output_budget::approx_token_count(&result.joined_text()) <= budget
                    );
                    assert_eq!(value["content"], result.joined_text());
                    assert_eq!(result.audit.truncated, Some(true));
                    assert!(result.content.iter().any(|block| matches!(block, ToolContent::Image { data, .. } if data == "image-data")));
                    if let Some(original) = metadata.as_ref() {
                        if original.is_array() || original.get(WORKSPACE_CHANGE_FIELD).is_some() {
                            assert_eq!(&value["upstream_result"], original);
                        } else {
                            assert_eq!(value["duration"], original["duration"]);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn bounded_unstructured_text_keeps_full_user_notices_and_ticket_handoff() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.output.max_tool_output_tokens = Some(20);
        let user = "Complete user instructions\n".repeat(10_000);
        let mut result =
            ToolResult::text("x".repeat(1_000)).with_structured(json!({"duration": 0}));
        finalize_model_visible_result(None, &mut result, &config);
        crate::markdown_chat::output::attach_fields(
            &mut result,
            None,
            vec![
                (crate::markdown_chat::USER_MESSAGE_FIELD, Some(user.clone())),
                (
                    crate::agent_tickets::OUTPUT_FIELD,
                    Some("next-ticket".into()),
                ),
            ],
            tool_output_token_budget(&config),
        );
        assert!(!result.is_error);
        let mut value = result.structured_content.clone().unwrap();
        let object = value.as_object_mut().unwrap();
        assert_eq!(
            object.remove(crate::markdown_chat::USER_MESSAGE_FIELD),
            Some(json!(user))
        );
        assert_eq!(
            object.remove(crate::agent_tickets::OUTPUT_FIELD),
            Some(json!("next-ticket"))
        );
        assert_eq!(object["duration"], 0);
        assert!((serde_json::to_vec(&value).unwrap().len() as u64).div_ceil(4) <= 20);
        assert!(result.joined_text().contains("Complete user instructions"));
    }

    #[test]
    fn tiny_unstructured_mirror_budget_returns_a_bounded_error_without_empty_json() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        for budget in [1, 2, 3] {
            config.output.max_tool_output_tokens = Some(budget);
            let mut result = ToolResult::text("original text");
            finalize_model_visible_result(None, &mut result, &config);
            crate::markdown_chat::output::attach_fields(
                &mut result,
                None,
                vec![(WORKSPACE_CHANGE_FIELD, None)],
                tool_output_token_budget(&config),
            );
            assert!(result.is_error);
            assert!(result.structured_content.is_none());
            assert!(!result.joined_text().is_empty());
            assert!(crate::output_budget::approx_token_count(&result.joined_text()) <= budget);
        }
    }

    #[test]
    fn finalizer_bounds_text_and_generated_structured_mirror() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.output.max_tool_output_tokens = Some(20);
        let tool = crate::tools::grep::Grep::default();
        let mut result = ToolResult::text("\"\\\n".repeat(1_000));

        finalize_model_visible_result(Some(&tool), &mut result, &config);

        assert!(!result.is_error);
        assert_eq!(result.audit.truncated, Some(true));
        let structured = result.structured_content.as_ref().unwrap();
        let text = result.joined_text();
        assert_eq!(
            structured.get("content").and_then(Value::as_str),
            Some(text.as_str())
        );
        let serialized = serde_json::to_string(structured).unwrap();
        assert!(crate::output_budget::approx_token_count(&serialized) <= 20);
    }

    #[test]
    fn finalizer_rejects_oversized_explicit_structured_content() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.output.max_tool_output_tokens = Some(20);
        let tool = crate::tools::grep::Grep::default();
        let mut result = ToolResult::text("fallback").with_structured(json!({
            "payload": "x".repeat(10_000)
        }));

        finalize_model_visible_result(Some(&tool), &mut result, &config);

        assert!(result.is_error);
        assert!(result.structured_content.is_none());
        assert!(
            result
                .joined_text()
                .contains("Retry with narrower arguments")
        );
        assert!(crate::output_budget::approx_token_count(&result.joined_text()) <= 20);
    }

    #[test]
    fn paused_setup_permission_is_owner_scoped_and_never_allows_task_tools() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::default_config(root.path().into());
        config.task_state_root = Some(root.path().join("metadata"));
        let task = ConversationIdentity::from_openai_session("paused-setup-permission").unwrap();
        let store = crate::agent_automation::AgentAutomationStore::for_config(&config).unwrap();
        let goal = store.set_goal(&task, "Keep actual work paused", 1).unwrap();
        store
            .issue_creation_pairing(&task, "https://chatgpt.com/new", 2, 2)
            .unwrap();
        let path = store.task_directory(&task).unwrap().join("automation.json");
        let mut record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["pairing"]["allowPausedSetup"] = json!(true);
        std::fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
        for name in [
            "setup",
            "continue_task",
            "automation_verify_pairing",
            "materialize_sentinel",
            "get_agent_brief",
            "get_environment",
        ] {
            assert!(
                paused_setup_call_allowed(name, &config, Some(&task), Some(2)),
                "{name}"
            );
            assert!(
                !paused_setup_call_allowed(name, &config, Some(&task), Some(1)),
                "old owner: {name}"
            );
        }
        for name in [
            "exec_command",
            "write_file",
            "apply_patch",
            "agent_spawn",
            "goal_run",
            "goal_finish",
            "read_file",
        ] {
            assert!(
                !paused_setup_call_allowed(name, &config, Some(&task), Some(2)),
                "{name}"
            );
        }
        store.run_goal(&task, goal.revision, 3).unwrap();
        assert!(!paused_setup_call_allowed(
            "automation_verify_pairing",
            &config,
            Some(&task),
            Some(2)
        ));
    }

    #[test]
    fn call_result_serializes_exported_files_as_resource_links() {
        let resource = rmcp::model::Resource::new(
            "codexify://artifact/abcdefghijklmnopqrstuvwxyz0123456789_-ABCDE",
            "report.bin",
        )
        .with_mime_type("application/octet-stream")
        .with_size(42);
        let converted = to_call_tool_result(ToolResult {
            content: vec![ToolContent::ResourceLink(resource)],
            is_error: false,
            structured_content: None,
            meta: None,
            new_chat_message_from_user: None,
            chat_delivery_end: None,
            audit: Default::default(),
        });
        let value = serde_json::to_value(converted).unwrap();

        assert_eq!(value["content"][0]["type"], "resource_link");
        assert_eq!(value["content"][0]["name"], "report.bin");
        assert_eq!(value["content"][0]["mimeType"], "application/octet-stream");
        assert_eq!(value["content"][0]["size"], 42);
    }

    #[tokio::test]
    async fn http_shutdown_aborts_after_the_grace_period() {
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let mut shutdown_tx = Some(shutdown_tx);
        let cancellation = CancellationToken::new();
        let task = tokio::spawn(async move {
            let _ = shutdown_rx.await;
            std::future::pending::<Result<(), std::io::Error>>().await
        });

        stop_http_server(
            &mut shutdown_tx,
            &cancellation,
            task,
            Duration::from_millis(10),
        )
        .await
        .unwrap();

        assert!(shutdown_tx.is_none());
        assert!(cancellation.is_cancelled());
    }

    #[test]
    fn restart_window_evicts_entries_older_than_the_breaker_window() {
        let base = Instant::now();
        let mut window = Vec::new();

        // Restarts spaced 40s apart: by t=80s the first (t=0) has aged out of the
        // 60s window, so the count stays at 2 rather than growing to 3.
        assert_eq!(record_restart(&mut window, base), 1);
        assert_eq!(
            record_restart(&mut window, base + Duration::from_secs(40)),
            2
        );
        assert_eq!(
            record_restart(&mut window, base + Duration::from_secs(80)),
            2
        );
    }

    #[test]
    fn restart_window_trips_the_breaker_after_five_rapid_restarts() {
        let base = Instant::now();
        let mut window = Vec::new();
        let mut last = 0;
        for i in 0..TUNNEL_BREAKER_MAX_RESTARTS {
            last = record_restart(&mut window, base + Duration::from_secs(i as u64));
        }
        // Five restarts inside the 60s window: the attempt count reaches the cap.
        assert_eq!(last, TUNNEL_BREAKER_MAX_RESTARTS);
        assert!(last >= TUNNEL_BREAKER_MAX_RESTARTS);
    }

    #[test]
    fn restart_backoff_is_linear_then_capped() {
        assert_eq!(restart_backoff(1), Duration::from_secs(1));
        assert_eq!(restart_backoff(4), Duration::from_secs(4));
        assert_eq!(restart_backoff(5), TUNNEL_RESTART_BACKOFF_MAX);
        assert_eq!(restart_backoff(100), TUNNEL_RESTART_BACKOFF_MAX);
    }

    #[test]
    fn multiple_tunnels_keep_health_ready_until_the_last_one_goes_down() {
        let ready = Arc::new(AtomicBool::new(false));
        let availability = Arc::new(TunnelAvailability {
            active: Mutex::new(0),
            ready: ready.clone(),
        });
        let mut first = TunnelReadyPermit::new(availability.clone());
        let mut second = TunnelReadyPermit::new(availability);
        first.mark_ready();
        second.mark_ready();
        assert!(ready.load(Ordering::Acquire));
        first.mark_down();
        assert!(ready.load(Ordering::Acquire));
        drop(second);
        assert!(!ready.load(Ordering::Acquire));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_tunnel_supervisor_does_not_stop_a_healthy_peer() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let health_url = format!(
            "http://127.0.0.1:{}/",
            listener.local_addr().unwrap().port()
        );
        let health = Router::new()
            .route("/readyz", get(|| async { "ready" }))
            .route(
                "/metrics",
                get(|| async { "commands_poll_last_successful_timestamp_seconds 1\n" }),
            );
        let health_task = tokio::spawn(async move {
            axum::serve(listener, health).await.unwrap();
        });
        let key = root.path().join("key");
        std::fs::write(&key, "TEST_RUNTIME_KEY").unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let make_client = |name: &str, fail: bool| {
            let path = root.path().join(name);
            let run = if fail {
                "exit 1".to_string()
            } else {
                format!(
                    "while [ \"$#\" -gt 0 ]; do\n  if [ \"$1\" = \"--health.url-file\" ]; then shift; printf '%s' '{}' > \"$1\"; break; fi\n  shift\ndone\nexec sleep 60",
                    health_url
                )
            };
            std::fs::write(&path, format!("#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.0.12; exit 0; fi\nif [ \"$1\" = \"run\" ] && [ \"$2\" = \"--help\" ]; then echo '--control-plane.tunnel-id --mcp.server-url --mcp.extra-headers --mcp.discovery-extra-headers --health.url-file'; exit 0; fi\n{run}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let good_client = make_client("good-client", false);
        let bad_client = make_client("bad-client", true);
        let mut config = crate::config::default_config(root.path().to_path_buf());
        config.api_key = Some("TEST_INTERNAL_BEARER".into());
        let config = Arc::new(config);
        let availability = Arc::new(TunnelAvailability {
            active: Mutex::new(0),
            ready: Arc::new(AtomicBool::new(false)),
        });
        let cancellation = CancellationToken::new();
        let settings = |tunnel_id: &str, client_path| crate::types::OpenAiTunnelConfig {
            enabled: true,
            tunnel_id: tunnel_id.into(),
            api_key_ref: format!("file:{}", key.display()),
            organization_id: None,
            client_path: Some(client_path),
        };
        let good = tokio::spawn(supervise_one_tunnel(
            config.clone(),
            settings("tunnel_0123456789abcdef0123456789abcdef", good_client),
            "#1".into(),
            availability.clone(),
            cancellation.clone(),
        ));
        tokio::time::timeout(Duration::from_secs(10), async {
            while !availability.ready.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        let bad = tokio::spawn(supervise_one_tunnel(
            config,
            settings("tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", bad_client),
            "#2".into(),
            availability.clone(),
            cancellation.clone(),
        ));
        let failure = tokio::time::timeout(Duration::from_secs(30), bad)
            .await
            .unwrap()
            .unwrap();
        assert!(failure.is_err());
        assert!(availability.ready.load(Ordering::Acquire));
        cancellation.cancel();
        assert!(
            tokio::time::timeout(Duration::from_secs(10), good)
                .await
                .unwrap()
                .unwrap()
                .is_ok()
        );
        assert!(!availability.ready.load(Ordering::Acquire));
        health_task.abort();
    }

    #[tokio::test]
    async fn health_reports_tunnel_readiness() {
        let ready = Arc::new(AtomicBool::new(false));
        let state = HealthState {
            tool_count: 38,
            upstreams: Arc::new(std::sync::RwLock::new(HashMap::new())),
            runtime: None,
            filesystem: None,
            ready: ready.clone(),
            multi_tunnel: None,
        };

        let (status, Json(payload)) = health(State(state.clone())).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(payload, json!({ "status": "starting", "tools": 38 }));

        ready.store(true, Ordering::Release);
        let (status, Json(payload)) = health(State(state)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload, json!({ "status": "ok", "tools": 38 }));
    }

    #[tokio::test]
    async fn health_exposes_partial_multi_tunnel_availability() {
        let ready = Arc::new(AtomicBool::new(false));
        let availability = Arc::new(TunnelAvailability {
            active: Mutex::new(0),
            ready: ready.clone(),
        });
        let state = HealthState {
            tool_count: 38,
            upstreams: Arc::new(std::sync::RwLock::new(HashMap::new())),
            runtime: None,
            filesystem: None,
            ready,
            multi_tunnel: Some((availability.clone(), 0)),
        };
        let (code, Json(payload)) = health(State(state.clone())).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(payload["tunnelsReady"], 0);
        assert_eq!(payload["tunnelsConfigured"], 0);
        let state = HealthState {
            multi_tunnel: Some((availability.clone(), 2)),
            ..state
        };
        let (code, Json(payload)) = health(State(state.clone())).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(payload["tunnelsReady"], 0);
        assert_eq!(payload["tunnelsConfigured"], 2);
        let mut first = TunnelReadyPermit::new(availability);
        first.mark_ready();
        let (code, Json(payload)) = health(State(state)).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(payload["tunnelsReady"], 1);
        assert_eq!(payload["tunnelsConfigured"], 2);
    }
}
