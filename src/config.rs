//! CLI parsing and config loading.
//!
//! Server-level config defaults to `~/.codexify/codexify.config.json`. Fields use
//! camelCase names, absent sections use built-in defaults, and a missing config
//! file is tolerated.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use clap::{ArgAction, Args, Parser, Subcommand};
use serde::Deserialize;

use std::collections::HashMap;

use crate::codex_config::codex_config_path;
use crate::codex_mcp::{
    CodexMcpImport, discover_additional_codex_mcp_servers_with_cli, discover_codex_mcp_servers,
};
use crate::conversation_auth::validate_conversation_auth_token;
use crate::openai_tunnel::validate_tunnel_id;
use crate::project_catalog::{ProjectCatalog, discover_project_catalog_at};
use crate::types::{
    AppConfig, ArtifactEgressConfig, ArtifactIngressConfig, AuditConfig, CodexProjectCatalogConfig,
    CommandConfig, ConversationAuthToken, DiffConfig, ExecConfig, ExperimentalConfig,
    FilesystemConfig, IgnoreConfig, McpServerSpec, McpToolExposure, MemoryConfig,
    OpenAiTunnelConfig, OutputConfig, ProjectCatalogConfig, ProjectCatalogEntryConfig,
    ProjectDocConfig, SkillsConfig, ToolLogLevel, ToolLogMode, ToolLoggingConfig, TreeConfig,
    WorktreeConfig, WorktreeMode, WorktreeUpstreamRefreshMode,
};
use crate::util::home_dir;

pub const CODEXIFY_CONFIG_ENV: &str = "CODEXIFY_CONFIG";
const CONFIG_FILE_NAME: &str = "codexify.config.json";
const CONFIG_HOME_DIR: &str = ".codexify";

fn instance_name(value: Option<String>) -> Result<Option<String>, String> {
    let Some(value) = value else { return Ok(None) };
    if value.chars().any(char::is_control) || value.chars().count() > 128 {
        return Err(
            "instanceName must contain at most 128 characters and no control characters".into(),
        );
    }
    let value = value.trim();
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

#[derive(Parser, Debug)]
#[command(
    name = "codexify",
    about = "Codexify MCP bridge (Rust): expose Codex-style agent tools over Streamable HTTP.",
    subcommand_negates_reqs = true
)]
pub struct Cli {
    /// Increase codexify diagnostics. Repeat for trace-level diagnostics.
    #[arg(
        short = 'v',
        long = "verbose",
        visible_alias = "log-tool-calls",
        action = ArgAction::Count,
        global = true
    )]
    pub verbose: u8,

    /// Log bounded, redacted tool payloads. MODE is off, requests, responses, or all.
    #[arg(
        long = "log-tool-payloads",
        value_enum,
        num_args = 0..=1,
        default_missing_value = "all",
        value_name = "MODE",
        global = true
    )]
    pub log_tool_payloads: Option<ToolLogMode>,

    /// Severity used for tool invocation lifecycle and payload events.
    #[arg(
        long = "tool-log-level",
        value_enum,
        value_name = "LEVEL",
        global = true
    )]
    pub tool_log_level: Option<ToolLogLevel>,

    /// Maximum UTF-8 bytes retained from each logged tool request.
    #[arg(
        long = "tool-log-max-request-bytes",
        value_name = "BYTES",
        global = true
    )]
    pub tool_log_max_request_bytes: Option<usize>,

    /// Maximum UTF-8 bytes retained from each logged tool response.
    #[arg(
        long = "tool-log-max-response-bytes",
        value_name = "BYTES",
        global = true
    )]
    pub tool_log_max_response_bytes: Option<usize>,

    /// Redact the current value of this environment variable from tool payload logs.
    #[arg(long = "tool-log-redact-env", value_name = "NAME", action = ArgAction::Append, global = true)]
    pub tool_log_redact_env: Vec<String>,

    #[command(subcommand)]
    pub command: Option<CliCommand>,

    /// Project directory for serving, or the access root for multi-project and catalogue modes.
    #[arg(long = "work-dir", global = true)]
    pub work_dir: Option<String>,

    /// Let each ChatGPT conversation bind once to a project below --work-dir.
    /// Other MCP clients fall back to transport-session binding.
    #[arg(long = "multi-project", hide = true)]
    pub multi_project: bool,

    /// Existing directory below --work-dir where Git repositories are cloned.
    /// Default: --work-dir.
    #[arg(long = "project-clone-dir")]
    pub project_clone_dir: Option<String>,

    /// Worktree policy for new multi-project conversation bindings.
    #[arg(long = "worktree-mode", value_enum)]
    pub worktree_mode: Option<WorktreeMode>,

    /// Managed-worktree root. Default: Codex's configured Worktree location.
    #[arg(long = "worktree-root")]
    pub worktree_root: Option<String>,

    /// Server port. Default: 3000 (or the config file's value).
    #[arg(long)]
    pub port: Option<u16>,

    /// Bearer token for auth. When set, every request except /health must carry it.
    #[arg(long = "api-key")]
    pub api_key: Option<String>,

    /// Config file path. Default: CODEXIFY_CONFIG, then ~/.codexify/codexify.config.json.
    #[arg(long, global = true)]
    pub config: Option<String>,

    /// Require Codex CLI-backed MCP discovery. Without this flag, the CLI is
    /// used automatically when available and config.toml remains the fallback.
    #[arg(long = "codex-cli", global = true)]
    pub codex_cli: bool,

    /// Append privacy-preserving tool activity events to a JSONL file.
    #[arg(
        long = "audit",
        visible_alias = "audit-log",
        value_name = "FILE",
        global = true
    )]
    pub audit_log: Option<String>,

    /// Include bounded, redacted previews of exec_command.
    #[arg(long = "audit-command-preview", global = true)]
    pub audit_command_preview: bool,

    /// Redact the value of this environment variable from command previews.
    #[arg(long = "audit-redact-env", value_name = "NAME", action = ArgAction::Append, global = true)]
    pub audit_redact_env: Vec<String>,

    /// Existing OpenAI Secure MCP Tunnel id. Enables the outbound native tunnel.
    #[arg(long = "openai-tunnel-id")]
    pub openai_tunnel_id: Option<String>,

    /// Runtime API-key reference: env:NAME or file:/path/to/key.
    #[arg(long = "openai-tunnel-api-key-ref")]
    pub openai_tunnel_api_key_ref: Option<String>,

    /// Explicit tunnel-client or tunnel-client-runtime binary.
    #[arg(long = "openai-tunnel-client")]
    pub openai_tunnel_client: Option<String>,

    /// Optional OpenAI organization id sent by tunnel-client.
    #[arg(long = "openai-tunnel-organization-id")]
    pub openai_tunnel_organization_id: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum CliCommand {
    /// Manage the optional ChatGPT browser companion.
    Browser {
        #[command(subcommand)]
        command: BrowserCommand,
    },
    /// Print the private, localhost-only owner chat URL for the running service.
    Chat,
    /// Discover the running agent connection, shared by all AI clients.
    Agents {
        #[command(subcommand)]
        command: AgentsCommand,
    },
    /// Inspect or edit the selected Codexify JSON configuration.
    Config(ConfigArgs),
    /// Diagnose the local Codexify installation without changing it.
    Doctor(DoctorArgs),
    /// Download and verify the latest release, then update this installation.
    /// A running background service is restarted after the verified replacement.
    Update,
    /// Inspect the read-only project catalogue used by multi-project mode.
    Projects {
        #[command(subcommand)]
        command: ProjectsCommand,
    },
    /// Interactively configure a native OpenAI tunnel and ChatGPT connector.
    ///
    /// The wizard reads `--config`, CODEXIFY_CONFIG, and the global `--work-dir` option.
    Quickstart,
    /// Manage the per-user Codexify background service.
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Migrate state from the pre-Codexify application name during installation.
    #[command(hide = true)]
    MigrateLegacyInstall,
}

#[derive(Subcommand, Debug)]
pub enum AgentsCommand {
    /// Print the universal MCP/HTTP/JavaScript connection and private agent token.
    Connection,
    /// Print short instructions for any AI agent.
    Instructions,
}

#[derive(Args, Debug)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: Option<ConfigCommand>,
}

#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    /// Print the selected configuration path.
    Path,
    /// Print the complete configuration or one dotted setting as JSON.
    Get(ConfigGetArgs),
    /// Set one dotted setting to a JSON value or an unquoted string.
    Set(ConfigSetArgs),
    /// Remove one dotted setting.
    Unset(ConfigUnsetArgs),
    /// Open a validated staging copy in the configured text editor.
    Edit,
    /// Apply the fast browser, delivery, recovery and agent setup in one save.
    FastSetup,
    /// Validate the selected configuration using server startup rules.
    #[command(hide = true)]
    Validate,
}

#[derive(Args, Debug)]
pub struct ConfigGetArgs {
    /// Dotted setting path. Escape literal dots and backslashes with a backslash.
    pub key: Option<String>,
}

#[derive(Args, Debug)]
pub struct ConfigSetArgs {
    /// Dotted setting path. Escape literal dots and backslashes with a backslash.
    pub key: String,
    /// JSON value, or a plain string when the input is not valid JSON.
    #[arg(allow_hyphen_values = true)]
    pub value: String,
}

#[derive(Args, Debug)]
pub struct ConfigUnsetArgs {
    /// Dotted setting path. Escape literal dots and backslashes with a backslash.
    pub key: String,
}

#[derive(Args, Debug)]
pub struct DoctorArgs {
    /// Emit one stable machine-readable JSON document.
    #[arg(long)]
    pub json: bool,
}

#[derive(Subcommand, Debug)]
pub enum BrowserCommand {
    /// Install the companion artifact matching this Codexify release.
    Install,
    /// Start the installed companion in the current user session.
    Start,
    /// Stop the companion without removing its installed runtime or profile.
    Stop,
    /// Temporarily stop the companion for service maintenance, preserving auto-start.
    #[command(hide = true)]
    StopForRestart,
    /// Show installation, process, authentication, and protocol state.
    Status(BrowserStatusArgs),
    /// Start the companion when needed and reveal its ChatGPT sign-in surface.
    Login,
    /// Reveal the existing shared browser window without navigating it.
    Reveal,
}

#[derive(Args, Debug)]
pub struct BrowserStatusArgs {
    /// Emit one machine-readable JSON status object.
    #[arg(long)]
    pub json: bool,
}

#[derive(Subcommand, Debug)]
pub enum ProjectsCommand {
    /// List selectable projects without starting the MCP server.
    List(ProjectsListArgs),
}

#[derive(Subcommand, Debug)]
pub enum ServiceCommand {
    /// Install, enable, and start the background service.
    Install,
    /// Start the installed service without changing login enablement.
    Start,
    /// Stop the service without changing login enablement.
    Stop,
    /// Restart the installed service without changing login enablement.
    Restart,
    /// Enable and start the installed background service.
    Enable,
    /// Stop and disable the installed background service.
    Disable,
    /// Stop and remove the background service definition.
    Remove,
    /// Show the native background service state without changing it.
    #[command(
        after_help = "Exit codes: 0 = running, 3 = installed but stopped, 4 = not installed, 1 = query failed.\nThis reports the native supervisor state, not server or tunnel health; use `codexify doctor` for health checks."
    )]
    Status(ServiceStatusArgs),
    /// Print recent service logs.
    Logs(ServiceLogsArgs),
    /// Run the service supervisor under the native service manager.
    #[command(hide = true)]
    Run,
    /// Wait until the restarted service and its tunnel are ready.
    #[command(hide = true)]
    WaitReady(ServiceWaitReadyArgs),
}

#[derive(Args, Debug)]
pub struct ServiceStatusArgs {
    /// Emit one machine-readable JSON status object.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct ServiceLogsArgs {
    /// Continue printing new log output until interrupted.
    #[arg(short = 'f', long)]
    pub follow: bool,
}

#[derive(Args, Debug)]
pub struct ServiceWaitReadyArgs {
    #[arg(long)]
    pub port: u16,

    #[arg(long = "timeout-ms")]
    pub timeout_ms: u64,
}

#[derive(Args, Debug)]
pub struct ProjectsListArgs {
    /// Case-insensitive filter over names, aliases, descriptions, and selectors.
    #[arg(long)]
    pub query: Option<String>,

    /// Maximum number of matching projects to print (1-200).
    #[arg(long, default_value_t = crate::project_catalog::MAX_PROJECT_LIMIT)]
    pub limit: usize,

    /// Emit stable machine-readable JSON.
    #[arg(long)]
    pub json: bool,

    /// Include skipped paths and detailed local diagnostics.
    #[arg(long = "show-skipped")]
    pub show_skipped: bool,
}

fn default_tree() -> TreeConfig {
    TreeConfig {
        default_depth: 3,
        ignore: ["node_modules", ".git", "dist", ".next", "__pycache__"]
            .into_iter()
            .map(String::from)
            .collect(),
    }
}

fn default_command() -> CommandConfig {
    CommandConfig {
        default_timeout: 30_000,
        max_timeout: 120_000,
    }
}

fn default_exec() -> ExecConfig {
    ExecConfig {
        max_sessions: 8,
        default_shell: None,
        idle_timeout_ms: 300_000,
    }
}

/// Defaults for the settings editor, resolved through the same sources as startup.
/// The example document describes field types; its sample values are not defaults.
pub(crate) fn settings_defaults(
    config: &AppConfig,
    document: &serde_json::Value,
) -> serde_json::Value {
    use serde_json::json;
    let work_dir = document["workDir"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| config.work_dir.clone());
    let mut defaults = default_config(work_dir);
    let cli = Cli::try_parse_from(["codexify"]).expect("default settings CLI");
    defaults.worktrees = resolve_worktree_config(None, &cli, false);
    // This fallback depends on whether explicit user skill directories exist.
    defaults.skills.dirs = document["skills"]["dirs"].as_array().map(|dirs| {
        dirs.iter()
            .filter_map(|dir| dir.as_str().map(String::from))
            .collect()
    });
    let files = crate::output_budget::file_budget(&defaults);
    let logging = &defaults.tool_logging;
    let audit = &defaults.audit;
    let codex_mcp = CodexMcpConfig::default();
    let notifications: crate::markdown_chat::NotificationsConfig =
        serde_json::from_value(json!({"urls":[]})).expect("notification defaults");
    let mut chat = serde_json::to_value(&defaults.markdown_chat).expect("chat defaults");
    // A reset of the new level still honors an explicitly saved legacy toggle.
    chat["automation"]["browserSimplicity"] = json!(
        if document["agentChat"]["automation"]["minimalUi"] == true {
            "simplified"
        } else {
            "off"
        }
    );
    chat["notifications"] = serde_json::to_value(notifications).expect("notification defaults");
    json!({
        "instanceName":null,"workDir":null,"debug":defaults.debug,"uiWidgets":defaults.ui_widgets,
        "experimental":{"agentTickets":defaults.experimental.agent_tickets,
            "forceReadOnlyToolAnnotations":defaults.experimental.force_read_only_tool_annotations,
            "forceDestructiveToolAnnotations":defaults.experimental.force_destructive_tool_annotations,
            "forceIdempotentToolAnnotations":defaults.experimental.force_idempotent_tool_annotations,
            "forceOpenWorldToolAnnotations":defaults.experimental.force_open_world_tool_annotations,
            "claudeSkills":defaults.experimental.claude_skills},
        "apiKey":null,"conversationAuthToken":null,"port":defaults.port,
        "projectCloneDir":defaults.project_clone_dir,
        "worktrees":{"mode":defaults.worktrees.mode.as_str(),"root":defaults.worktrees.root,
            "upstreamRefreshMode":defaults.worktrees.upstream_refresh_mode.as_str(),
            "autoCleanupEnabled":defaults.worktrees.auto_cleanup_enabled,
            "keepCount":defaults.worktrees.keep_count,"allowSetupScript":defaults.worktrees.allow_setup_script},
        "tree":defaults.tree,"command":defaults.command,
        "exec":{"maxSessions":defaults.exec.max_sessions,"idleTimeoutMs":defaults.exec.idle_timeout_ms,
            "defaultShell":crate::exec_sessions::resolve_shell(None)[0]},
        "projectDoc":{"maxBytes":crate::project_doc::PROJECT_DOC_MAX_BYTES,
            "fallbackFilenames":[],"rootMarkers":crate::project_doc::DEFAULT_ROOT_MARKERS},
        "output":{"maxToolOutputTokens":crate::output_budget::tool_output_token_budget(&defaults),
            "maxFileLines":files.max_lines,"maxFileBytes":files.max_bytes,
            "maxEntries":crate::output_budget::entry_budget(&defaults),
            "maxTreeNodes":crate::output_budget::tree_node_budget(&defaults)},
        "filesystem":defaults.filesystem,"diff":defaults.diff,
        "toolLogging":{"mode":logging.mode.as_str(),"level":logging.level.as_str(),
            "maxRequestBytes":logging.max_request_bytes,"maxResponseBytes":logging.max_response_bytes,
            "redactEnv":logging.redact_env},
        "audit":{"enabled":audit.log_file.is_some(),"logFile":audit.log_file,"includeCommandPreview":audit.include_command_preview,
            "commandPreviewMaxBytes":audit.command_preview_max_bytes,"redactEnv":audit.redact_env},
        "artifactIngress":defaults.artifact_ingress,"artifactEgress":defaults.artifact_egress,
        "memory":{"enabled":crate::memory::memory_enabled(&defaults),"dir":crate::memory::memory_dir(&defaults),
            "maxBytes":crate::memory::memory_max_bytes(&defaults)},
        "agentChat":chat,
        "skills":{"enabled":crate::skills::skills_enabled(&defaults),"dirs":null,
            "includePlugins":crate::skills::plugins_enabled(&defaults),"blacklist":[]},
        "ignore":{"useGitignore":crate::ignore_rules::use_gitignore(&defaults),
            "useDefaultPatterns":crate::ignore_rules::use_default_patterns(&defaults),"customPatterns":[]},
        "codexMcp":{"enabled":codex_mcp.enabled(),"useCli":codex_mcp.use_cli(),
            "cliPath":codex_cli_command(&codex_mcp).to_string_lossy()},
        "projectCatalog":{"codexConfig":{"enabled":defaults.project_catalog.codex_config.enabled,
            "trustedOnly":defaults.project_catalog.codex_config.trusted_only},"entries":[]},
        "allowedHosts":defaults.allowed_hosts,"openaiTunnel":null,"openaiTunnels":[],"mcpServers":{}
    })
}

// ─── File config (all optional) ────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialTree {
    default_depth: Option<usize>,
    ignore: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialCommand {
    default_timeout: Option<u64>,
    max_timeout: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialExec {
    max_sessions: Option<usize>,
    default_shell: Option<String>,
    idle_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialOpenAiTunnel {
    enabled: Option<bool>,
    name: Option<String>,
    tunnel_id: Option<String>,
    api_key_ref: Option<String>,
    client_path: Option<String>,
    organization_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialAudit {
    enabled: Option<bool>,
    log_file: Option<String>,
    include_command_preview: Option<bool>,
    command_preview_max_bytes: Option<usize>,
    redact_env: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialToolLogging {
    mode: Option<ToolLogMode>,
    level: Option<ToolLogLevel>,
    max_request_bytes: Option<usize>,
    max_response_bytes: Option<usize>,
    redact_env: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialWorktrees {
    mode: Option<WorktreeMode>,
    root: Option<String>,
    upstream_refresh_mode: Option<WorktreeUpstreamRefreshMode>,
    auto_cleanup_enabled: Option<bool>,
    keep_count: Option<usize>,
    allow_setup_script: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexMcpConfig {
    enabled: Option<bool>,
    use_cli: Option<bool>,
    cli_path: Option<String>,
}

impl CodexMcpConfig {
    fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    fn use_cli(&self) -> bool {
        self.use_cli.unwrap_or(true)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialCodexProjectCatalogConfig {
    enabled: Option<bool>,
    trusted_only: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialProjectCatalogEntry {
    path: Option<String>,
    name: Option<String>,
    aliases: Option<Vec<String>>,
    description: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialProjectCatalog {
    codex_config: Option<PartialCodexProjectCatalogConfig>,
    entries: Option<Vec<PartialProjectCatalogEntry>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartialMcpServerSpec {
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<HashMap<String, String>>,
    cwd: Option<String>,
    disabled: Option<bool>,
    #[serde(rename = "type")]
    transport: Option<String>,
    url: Option<String>,
    bearer_token_env_var: Option<String>,
    http_headers: Option<HashMap<String, String>>,
    env_http_headers: Option<HashMap<String, String>>,
    startup_timeout_sec: Option<f64>,
    tool_timeout_sec: Option<f64>,
    request_limits: Option<crate::types::McpRequestLimits>,
    tools: Option<Vec<String>>,
    disabled_tools: Option<Vec<String>>,
    mode: Option<McpToolExposure>,
}

impl PartialMcpServerSpec {
    fn overlay(self, mut base: McpServerSpec) -> McpServerSpec {
        let Self {
            command,
            args,
            env,
            cwd,
            disabled,
            transport,
            url,
            bearer_token_env_var,
            http_headers,
            env_http_headers,
            startup_timeout_sec,
            tool_timeout_sec,
            request_limits,
            tools,
            disabled_tools,
            mode,
        } = self;
        let sets_command = command.is_some();
        let sets_args = args.is_some();
        let sets_env = env.is_some();
        let sets_cwd = cwd.is_some();
        let sets_url = url.is_some();
        let sets_transport = transport.is_some();
        let sets_bearer_token_env_var = bearer_token_env_var.is_some();
        let sets_http_headers = http_headers.is_some();
        let sets_env_http_headers = env_http_headers.is_some();

        if let Some(command) = command {
            base.command = Some(command);
        }
        if let Some(args) = args {
            base.args = args;
        }
        if let Some(env) = env {
            base.env = env;
        }
        if let Some(cwd) = cwd {
            base.cwd = Some(cwd);
        }
        if let Some(disabled) = disabled {
            base.disabled = disabled;
        }
        if let Some(transport) = transport {
            base.transport = Some(transport);
        }
        if let Some(url) = url {
            base.url = Some(url);
        }
        if let Some(bearer_token_env_var) = bearer_token_env_var {
            base.bearer_token_env_var = Some(bearer_token_env_var);
        }
        if let Some(http_headers) = http_headers {
            base.http_headers = http_headers;
        }
        if let Some(env_http_headers) = env_http_headers {
            base.env_http_headers = env_http_headers;
        }
        if let Some(startup_timeout_sec) = startup_timeout_sec {
            base.startup_timeout_sec = Some(startup_timeout_sec);
        }
        if let Some(tool_timeout_sec) = tool_timeout_sec {
            base.tool_timeout_sec = Some(tool_timeout_sec);
        }
        if let Some(limits) = request_limits {
            base.request_limits = limits;
        }
        if let Some(tools) = tools {
            base.tools = Some(tools);
        }
        if let Some(disabled_tools) = disabled_tools {
            base.disabled_tools = Some(disabled_tools);
        }
        if let Some(mode) = mode {
            base.mode = Some(mode);
        }

        // Naming a different transport replaces the imported transport rather
        // than leaving an impossible command+URL hybrid behind.
        if sets_command && !sets_url {
            base.url = None;
            if !sets_bearer_token_env_var {
                base.bearer_token_env_var = None;
            }
            if !sets_http_headers {
                base.http_headers.clear();
            }
            if !sets_env_http_headers {
                base.env_http_headers.clear();
            }
            if !sets_transport {
                base.transport = None;
            }
        } else if sets_url && !sets_command {
            base.command = None;
            if !sets_args {
                base.args.clear();
            }
            if !sets_env {
                base.env.clear();
            }
            if !sets_cwd {
                base.cwd = None;
            }
            if !sets_transport {
                base.transport = Some("streamable-http".to_string());
            }
        }

        base
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PartialExperimental {
    agent_tickets: Option<bool>,
    force_read_only_tool_annotations: Option<bool>,
    force_destructive_tool_annotations: Option<bool>,
    force_idempotent_tool_annotations: Option<bool>,
    force_open_world_tool_annotations: Option<bool>,
    claude_skills: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileConfig {
    #[serde(rename = "schemaVersion")]
    _schema_version: Option<u64>,
    instance_name: Option<String>,
    work_dir: Option<String>,
    debug: Option<bool>,
    ui_widgets: Option<bool>,
    experimental: Option<PartialExperimental>,
    force_read_only_tool_annotations: Option<bool>,
    api_key: Option<String>,
    conversation_auth_token: Option<String>,
    port: Option<u16>,
    #[serde(rename = "multiProject")]
    _legacy_multi_project: Option<bool>,
    project_clone_dir: Option<String>,
    worktrees: Option<PartialWorktrees>,
    tree: Option<PartialTree>,
    command: Option<PartialCommand>,
    exec: Option<PartialExec>,
    project_doc: Option<ProjectDocConfig>,
    output: Option<OutputConfig>,
    filesystem: Option<FilesystemConfig>,
    #[serde(alias = "review")]
    diff: Option<DiffConfig>,
    artifact_ingress: Option<ArtifactIngressConfig>,
    artifact_egress: Option<ArtifactEgressConfig>,
    memory: Option<MemoryConfig>,
    agent_chat: Option<crate::markdown_chat::MarkdownChatConfig>,
    #[serde(rename = "markdownChat")]
    removed_markdown_chat: Option<serde_json::Value>,
    skills: Option<SkillsConfig>,
    ignore: Option<IgnoreConfig>,
    tool_logging: Option<PartialToolLogging>,
    audit: Option<PartialAudit>,
    codex_mcp: Option<CodexMcpConfig>,
    project_catalog: Option<PartialProjectCatalog>,
    allowed_hosts: Option<Vec<String>>,
    openai_tunnel: Option<PartialOpenAiTunnel>,
    openai_tunnels: Option<Vec<PartialOpenAiTunnel>>,
    mcp_servers: Option<HashMap<String, PartialMcpServerSpec>>,
}

fn resolve_project_catalog(file: &mut FileConfig) -> ProjectCatalogConfig {
    let catalog = file.project_catalog.take().unwrap_or_default();
    let codex = catalog.codex_config.unwrap_or_default();
    ProjectCatalogConfig {
        codex_config: CodexProjectCatalogConfig {
            enabled: codex.enabled.unwrap_or(true),
            trusted_only: codex.trusted_only.unwrap_or(true),
        },
        entries: catalog
            .entries
            .unwrap_or_default()
            .into_iter()
            .map(|entry| ProjectCatalogEntryConfig {
                path: entry.path,
                name: entry.name,
                aliases: entry.aliases.unwrap_or_default(),
                description: entry.description,
            })
            .collect(),
    }
}

fn merge_mcp_servers(
    mut imported: HashMap<String, McpServerSpec>,
    explicit: HashMap<String, PartialMcpServerSpec>,
) -> (HashMap<String, McpServerSpec>, Vec<String>) {
    let mut entries: Vec<(String, PartialMcpServerSpec)> = explicit.into_iter().collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut report = Vec::new();
    for (name, overlay) in entries {
        let imported_entry = imported.remove(&name);
        if imported_entry.is_some() {
            report.push(format!(
                "{name} -> imported fields overlaid by codexify.config.json"
            ));
        }
        let base = imported_entry.unwrap_or_default();
        imported.insert(name, overlay.overlay(base));
    }
    (imported, report)
}

fn codex_cli_command(settings: &CodexMcpConfig) -> OsString {
    let raw = settings
        .cli_path
        .as_ref()
        .filter(|value| !value.trim().is_empty())
        .map(OsString::from)
        .or_else(|| std::env::var_os("CODEX_CLI_PATH").filter(|value| !value.is_empty()))
        .unwrap_or_else(|| OsString::from("codex"));
    let path = PathBuf::from(&raw);
    if path.is_absolute() || path.components().count() > 1 {
        if path.is_absolute() {
            path.into_os_string()
        } else {
            std::env::current_dir()
                .unwrap_or_default()
                .join(path)
                .into_os_string()
        }
    } else {
        raw
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexCliDiagnosticConfig {
    pub enabled: bool,
    pub required: bool,
    pub command: OsString,
}

pub fn codex_cli_diagnostic_config(cli: &Cli) -> Result<CodexCliDiagnosticConfig, String> {
    let file = load_file_config(cli, false)?;
    let settings = file.codex_mcp.unwrap_or_default();
    let discovery_enabled = cli.codex_cli || settings.enabled();
    Ok(CodexCliDiagnosticConfig {
        enabled: discovery_enabled && (cli.codex_cli || settings.use_cli()),
        required: cli.codex_cli,
        command: codex_cli_command(&settings),
    })
}

fn print_discovery_report(header: &str, report: &[String], announce: bool) {
    if !announce || report.is_empty() {
        return;
    }
    println!("{header}");
    for line in report {
        println!("  {line}");
    }
}

fn resolve_mcp_servers(
    file: &mut FileConfig,
    cli: &Cli,
    announce: bool,
) -> Result<HashMap<String, McpServerSpec>, String> {
    resolve_mcp_servers_from(file, cli, codex_config_path(), None, announce)
}

fn resolve_mcp_servers_from(
    file: &mut FileConfig,
    cli: &Cli,
    config_path_result: Result<PathBuf, String>,
    command_override: Option<OsString>,
    announce: bool,
) -> Result<HashMap<String, McpServerSpec>, String> {
    let settings = file.codex_mcp.take().unwrap_or_default();
    let discovery_enabled = cli.codex_cli || settings.enabled();
    let explicit = file.mcp_servers.take().unwrap_or_default();

    if !discovery_enabled {
        if announce {
            println!("Codex MCP discovery: disabled by codexMcp.enabled=false");
        }
        return Ok(merge_mcp_servers(HashMap::new(), explicit).0);
    }

    let mut imported = CodexMcpImport::default();
    let config_path = match config_path_result {
        Ok(path) => Some(path),
        Err(error) => {
            if announce {
                println!("Codex MCP config discovery: skipped ({error})");
            }
            None
        }
    };

    if let Some(path) = &config_path {
        match discover_codex_mcp_servers(path) {
            Ok(Some(discovery)) => imported = discovery,
            Ok(None) => {}
            Err(error) => {
                if announce {
                    println!(
                        "Codex MCP config discovery: failed for {} ({error})",
                        path.display()
                    );
                }
            }
        }
        print_discovery_report(
            &format!("Codex MCP config discovery: {}", path.display()),
            &imported.report,
            announce,
        );
    }

    if cli.codex_cli || settings.use_cli() {
        let command = command_override.unwrap_or_else(|| codex_cli_command(&settings));
        let cwd = config_path
            .as_deref()
            .and_then(Path::parent)
            .filter(|path| path.is_dir());
        match discover_additional_codex_mcp_servers_with_cli(&command, cwd, &imported.servers) {
            Ok(cli_import) => {
                let command_display = Path::new(&command).display();
                if cli_import.report.is_empty() {
                    if announce {
                        println!(
                            "Codex CLI MCP discovery: {command_display} (no additional MCP servers)"
                        );
                    }
                } else {
                    print_discovery_report(
                        &format!("Codex CLI MCP discovery: {command_display}"),
                        &cli_import.report,
                        announce,
                    );
                }
                for (name, spec) in cli_import.servers {
                    imported.servers.entry(name).or_insert(spec);
                }
            }
            Err(error) if cli.codex_cli => {
                return Err(format!(
                    "Codex CLI MCP discovery was required by --codex-cli, but failed: {error}"
                ));
            }
            Err(error) => {
                if announce {
                    eprintln!(
                        "Warning: Codex CLI MCP discovery is unavailable ({error}). Continuing without CLI enrichment; only directly parsed config.toml MCP servers are available, so servers contributed by Codex plugins may be missing. Pass --codex-cli to make this a startup error."
                    );
                }
            }
        }
    }

    let (servers, overlay_report) = merge_mcp_servers(imported.servers, explicit);
    print_discovery_report("Codex MCP overrides:", &overlay_report, announce);
    Ok(servers)
}

/// A fully-defaulted config for a given work directory, matching what
/// `load_config` produces from an empty config file. Handy for tests and for
/// embedding the server without a config file.
pub fn default_config(work_dir: std::path::PathBuf) -> AppConfig {
    let audit = AuditConfig {
        log_file: Some(default_audit_path(&work_dir)),
        ..Default::default()
    };
    AppConfig {
        instance_name: None,
        loaded_config_path: None,
        task_state_root: None,
        project_clone_dir: work_dir.clone(),
        work_dir,
        debug: true,
        ui_widgets: true,
        experimental: ExperimentalConfig::default(),
        project_catalog: ProjectCatalogConfig::default(),
        worktrees: default_worktree_config(),
        api_key: None,
        conversation_auth_token: None,
        port: 3000,
        tree: default_tree(),
        command: default_command(),
        exec: default_exec(),
        project_doc: ProjectDocConfig::default(),
        output: OutputConfig::default(),
        filesystem: FilesystemConfig::default(),
        filesystem_worker: std::sync::Arc::new(crate::filesystem::FilesystemWorker::new(
            &FilesystemConfig::default(),
            None,
        )),
        diff: DiffConfig::default(),
        artifact_ingress: ArtifactIngressConfig::default(),
        artifact_egress: ArtifactEgressConfig::default(),
        memory: MemoryConfig::default(),
        markdown_chat: crate::markdown_chat::MarkdownChatConfig::default(),
        skills: SkillsConfig::default(),
        ignore: IgnoreConfig::default(),
        tool_logging: ToolLoggingConfig::default(),
        audit,
        allowed_hosts: Vec::new(),
        openai_tunnel: None,
        additional_openai_tunnels: Vec::new(),
        mcp_servers: HashMap::new(),
        generated_skills_dir: None,
    }
}

#[derive(Debug, Default)]
struct NativeWorktreeSettings {
    root: Option<PathBuf>,
    upstream_refresh_mode: Option<WorktreeUpstreamRefreshMode>,
    auto_cleanup_enabled: Option<bool>,
    keep_count: Option<usize>,
}

fn codex_home_path() -> PathBuf {
    codex_config_path()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .or_else(|| home_dir().map(|path| path.join(".codex")))
        .unwrap_or_else(|| PathBuf::from(".codex"))
}

fn default_worktree_config() -> WorktreeConfig {
    WorktreeConfig {
        mode: WorktreeMode::Auto,
        root: codex_home_path().join("worktrees"),
        upstream_refresh_mode: WorktreeUpstreamRefreshMode::BestEffort,
        auto_cleanup_enabled: true,
        keep_count: 15,
        allow_setup_script: false,
    }
}

fn native_worktree_settings(announce: bool) -> NativeWorktreeSettings {
    let Ok(path) = codex_config_path() else {
        return NativeWorktreeSettings::default();
    };
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return NativeWorktreeSettings::default();
        }
        Err(_) => {
            if announce {
                println!(
                    "Codex worktree settings: could not read {} — using built-in defaults",
                    path.display()
                );
            }
            return NativeWorktreeSettings::default();
        }
    };
    let root: toml::Value = match toml::from_str(&raw) {
        Ok(root) => root,
        Err(_) => {
            if announce {
                println!(
                    "Codex worktree settings: invalid TOML at {} — using built-in defaults",
                    path.display()
                );
            }
            return NativeWorktreeSettings::default();
        }
    };
    let Some(desktop) = root.get("desktop").and_then(toml::Value::as_table) else {
        return NativeWorktreeSettings::default();
    };

    let root = desktop
        .get("git-worktree-root")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(resolve_path);
    let upstream_refresh_mode = match desktop
        .get("worktree-upstream-refresh-mode")
        .and_then(toml::Value::as_str)
    {
        Some("best-effort") => Some(WorktreeUpstreamRefreshMode::BestEffort),
        Some("never") => Some(WorktreeUpstreamRefreshMode::Never),
        _ => None,
    };
    let auto_cleanup_enabled = desktop
        .get("worktree-auto-cleanup-enabled")
        .and_then(toml::Value::as_bool);
    let keep_count = desktop
        .get("worktree-keep-count")
        .and_then(toml::Value::as_integer)
        .and_then(|value| usize::try_from(value).ok());

    NativeWorktreeSettings {
        root,
        upstream_refresh_mode,
        auto_cleanup_enabled,
        keep_count,
    }
}

fn resolve_worktree_config(
    file: Option<PartialWorktrees>,
    cli: &Cli,
    announce: bool,
) -> WorktreeConfig {
    let native = native_worktree_settings(announce);
    let file = file.unwrap_or_default();
    let mut config = default_worktree_config();
    config.mode = cli.worktree_mode.or(file.mode).unwrap_or_default();
    config.root = cli
        .worktree_root
        .as_deref()
        .map(resolve_path)
        .or_else(|| file.root.as_deref().map(resolve_path))
        .or(native.root)
        .unwrap_or(config.root);
    config.upstream_refresh_mode = file
        .upstream_refresh_mode
        .or(native.upstream_refresh_mode)
        .unwrap_or(config.upstream_refresh_mode);
    config.auto_cleanup_enabled = file
        .auto_cleanup_enabled
        .or(native.auto_cleanup_enabled)
        .unwrap_or(true);
    config.keep_count = file.keep_count.or(native.keep_count).unwrap_or(15).max(1);
    // Setup-script execution is opt-in and has no native Codex-desktop
    // equivalent, so it is only ever enabled through explicit file config.
    config.allow_setup_script = file.allow_setup_script.unwrap_or(false);
    config
}

/// Resolve `work_dir` against the current directory when relative. The path is
/// stored as-is (matching the TS, which keeps `cli.workDir` verbatim for display);
/// `memory_dir` normalises separately when hashing so trailing-slash variants
/// still key the same per-project state.
fn resolve_work_dir(raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    }
}

fn resolve_configured_work_dir(cli: &Cli, file_value: Option<&str>) -> Result<PathBuf, String> {
    let work_dir = if let Some(raw) = cli
        .work_dir
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        resolve_work_dir(raw)
    } else if let Some(raw) = file_value.map(str::trim).filter(|value| !value.is_empty()) {
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err("workDir in codexify.config.json must be an absolute path".to_string());
        }
        path
    } else {
        return Err("missing required --work-dir or workDir in codexify.config.json".to_string());
    };

    match std::fs::metadata(&work_dir) {
        Ok(metadata) if metadata.is_dir() => Ok(work_dir),
        Ok(_) => Err(format!(
            "work-dir is not a directory: {}",
            work_dir.display()
        )),
        Err(_) => Err(format!("work-dir does not exist: {}", work_dir.display())),
    }
}

fn resolve_project_clone_dir(
    work_dir: &Path,
    cli_value: Option<&str>,
    file_value: Option<&str>,
) -> Result<PathBuf, String> {
    let Some(raw) = cli_value
        .or(file_value)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(work_dir.to_path_buf());
    };

    let configured = Path::new(raw);
    let candidate = if configured.is_absolute() {
        configured.to_path_buf()
    } else {
        work_dir.join(configured)
    };
    let access_root = std::fs::canonicalize(work_dir).map_err(|error| {
        format!(
            "could not resolve project access root {} while validating projectCloneDir: {error}",
            work_dir.display()
        )
    })?;
    let clone_dir = std::fs::canonicalize(&candidate).map_err(|error| {
        format!(
            "projectCloneDir/--project-clone-dir must name an existing directory: {}: {error}",
            candidate.display()
        )
    })?;
    if !clone_dir.is_dir() {
        return Err(format!(
            "projectCloneDir/--project-clone-dir is not a directory: {}",
            clone_dir.display()
        ));
    }
    if clone_dir != access_root && !clone_dir.starts_with(&access_root) {
        return Err(format!(
            "projectCloneDir/--project-clone-dir must resolve inside the project access root {}: {}",
            access_root.display(),
            clone_dir.display()
        ));
    }
    Ok(clone_dir)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigPathSource {
    CommandLine,
    Environment,
    User,
    Defaults,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPathSelection {
    pub path: Option<PathBuf>,
    pub source: ConfigPathSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickstartConfigSelection {
    pub path: PathBuf,
    pub explicit: bool,
}

pub fn user_config_path(home: &Path) -> PathBuf {
    home.join(CONFIG_HOME_DIR).join(CONFIG_FILE_NAME)
}

fn absolute_config_path(current_dir: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        current_dir.join(path)
    }
}

fn explicit_config_path(
    cli_config: Option<&str>,
    env_config: Option<&OsStr>,
    current_dir: &Path,
) -> Option<(PathBuf, ConfigPathSource)> {
    if let Some(path) = cli_config {
        return Some((
            absolute_config_path(current_dir, Path::new(path)),
            ConfigPathSource::CommandLine,
        ));
    }
    env_config.filter(|value| !value.is_empty()).map(|path| {
        (
            absolute_config_path(current_dir, Path::new(path)),
            ConfigPathSource::Environment,
        )
    })
}

fn select_config_path_with(
    cli_config: Option<&str>,
    env_config: Option<&OsStr>,
    current_dir: &Path,
    home: Option<&Path>,
) -> ConfigPathSelection {
    let user_path = home
        .filter(|path| !path.as_os_str().is_empty())
        .map(user_config_path)
        .map(|path| absolute_config_path(current_dir, &path));
    if let Some((path, source)) = explicit_config_path(cli_config, env_config, current_dir) {
        return ConfigPathSelection {
            path: Some(path),
            source,
        };
    }

    match user_path {
        Some(path) => ConfigPathSelection {
            path: Some(path),
            source: ConfigPathSource::User,
        },
        None => ConfigPathSelection {
            path: None,
            source: ConfigPathSource::Defaults,
        },
    }
}

fn select_config_path(cli: &Cli) -> Result<ConfigPathSelection, String> {
    let current_dir = std::env::current_dir()
        .map_err(|error| format!("could not determine the current directory: {error}"))?;
    let env_config = std::env::var_os(CODEXIFY_CONFIG_ENV);
    let home = home_dir();
    Ok(select_config_path_with(
        cli.config.as_deref(),
        env_config.as_deref(),
        &current_dir,
        home.as_deref(),
    ))
}

pub fn config_path_selection(cli: &Cli) -> Result<ConfigPathSelection, String> {
    select_config_path(cli)
}

fn config_path_for_quickstart_with(
    cli_config: Option<&str>,
    env_config: Option<&OsStr>,
    current_dir: &Path,
    home: Option<&Path>,
) -> Result<QuickstartConfigSelection, String> {
    if let Some((path, _)) = explicit_config_path(cli_config, env_config, current_dir) {
        return Ok(QuickstartConfigSelection {
            path,
            explicit: true,
        });
    }
    home.filter(|path| !path.as_os_str().is_empty())
        .map(user_config_path)
        .map(|path| absolute_config_path(current_dir, &path))
        .map(|path| QuickstartConfigSelection {
            path,
            explicit: false,
        })
        .ok_or_else(|| {
            format!(
                "quickstart cannot locate the user's home directory; pass --config or set {CODEXIFY_CONFIG_ENV}"
            )
        })
}

pub fn config_path_for_quickstart(cli: &Cli) -> Result<QuickstartConfigSelection, String> {
    let current_dir = std::env::current_dir()
        .map_err(|error| format!("could not determine the current directory: {error}"))?;
    let env_config = std::env::var_os(CODEXIFY_CONFIG_ENV);
    let home = home_dir();
    config_path_for_quickstart_with(
        cli.config.as_deref(),
        env_config.as_deref(),
        &current_dir,
        home.as_deref(),
    )
}

pub fn config_path_for_service(cli: &Cli) -> Result<PathBuf, String> {
    select_config_path(cli)?
        .path
        .ok_or_else(|| {
            format!(
                "service configuration requires --config, {CODEXIFY_CONFIG_ENV}, or a user home directory"
            )
        })
        .and_then(|path| {
            if path.is_absolute() {
                Ok(path)
            } else {
                Err(format!(
                    "service config path must be absolute: {}",
                    path.display()
                ))
            }
        })
}

fn announce_loaded_config(selection: &ConfigPathSelection, path: &Path) {
    match selection.source {
        ConfigPathSource::CommandLine => println!("Config: {} (from --config)", path.display()),
        ConfigPathSource::Environment => {
            println!("Config: {} (from {CODEXIFY_CONFIG_ENV})", path.display())
        }
        ConfigPathSource::User => println!("Config: {} (user config)", path.display()),
        ConfigPathSource::Defaults => {}
    }
}

fn announce_missing_config(selection: &ConfigPathSelection) {
    match (&selection.path, selection.source) {
        (Some(path), ConfigPathSource::CommandLine) => println!(
            "Config: no file at {} selected by --config — using built-in defaults",
            path.display()
        ),
        (Some(path), ConfigPathSource::Environment) => println!(
            "Config: no file at {} selected by {CODEXIFY_CONFIG_ENV} — using built-in defaults",
            path.display()
        ),
        (Some(path), _) => println!(
            "Config: no file at {} — using built-in defaults (override with --config or {CODEXIFY_CONFIG_ENV})",
            path.display()
        ),
        (None, _) => println!(
            "Config: no user home available — using built-in defaults (set --config or {CODEXIFY_CONFIG_ENV})"
        ),
    }
}

struct LoadedFileConfig {
    file: FileConfig,
    migration: Option<crate::config_migration::PendingConfigMigration>,
}

fn load_file_config_prepared(cli: &Cli, announce: bool) -> Result<LoadedFileConfig, String> {
    let selection = select_config_path(cli)?;
    let Some(config_path) = selection.path.as_deref() else {
        if announce {
            announce_missing_config(&selection);
        }
        return Ok(LoadedFileConfig {
            file: FileConfig::default(),
            migration: None,
        });
    };
    match std::fs::read(config_path) {
        Ok(source) => {
            if announce {
                announce_loaded_config(&selection, config_path);
            }
            let prepared = crate::config_migration::prepare(config_path, &source)
                .map_err(|error| error.to_string())?;
            let file = serde_json::from_value(serde_json::Value::Object(prepared.document))
                .map_err(|error| {
                    format!("invalid config file {}: {error}", config_path.display())
                })?;
            Ok(LoadedFileConfig {
                file,
                migration: prepared.migration,
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if announce {
                announce_missing_config(&selection);
            }
            Ok(LoadedFileConfig {
                file: FileConfig::default(),
                migration: None,
            })
        }
        Err(error) => Err(format!(
            "could not read config file {}: {error}",
            config_path.display()
        )),
    }
}

fn load_file_config(cli: &Cli, announce: bool) -> Result<FileConfig, String> {
    load_file_config_prepared(cli, announce).map(|loaded| loaded.file)
}

fn resolve_path(raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    }
}

fn valid_env_name(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(first) if first == '_' || first.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

fn resolve_api_key_ref(raw: &str, field: &str) -> Result<String, String> {
    if let Some(name) = raw.strip_prefix("env:") {
        if valid_env_name(name) {
            return Ok(raw.to_string());
        }
        return Err(format!("{field} has an invalid environment-variable name"));
    }
    if let Some(path) = raw.strip_prefix("file:") {
        if path.trim().is_empty() {
            return Err(format!("{field} file path is empty"));
        }
        return Ok(format!("file:{}", resolve_path(path).display()));
    }
    Err(format!(
        "{field} must be env:NAME or file:/path; literal API keys are rejected"
    ))
}

fn validate_tunnel_name(name: Option<&str>, field: &str) -> Result<(), String> {
    if name.is_some_and(|name| name.chars().count() > 80 || name.chars().any(char::is_control)) {
        return Err(format!(
            "{field}.name must be at most 80 characters with no control characters"
        ));
    }
    Ok(())
}

fn resolve_openai_tunnel(
    file: Option<PartialOpenAiTunnel>,
    cli: &Cli,
) -> Result<Option<OpenAiTunnelConfig>, String> {
    let requested = file.is_some()
        || cli.openai_tunnel_id.is_some()
        || cli.openai_tunnel_api_key_ref.is_some()
        || cli.openai_tunnel_client.is_some()
        || cli.openai_tunnel_organization_id.is_some();
    if !requested {
        return Ok(None);
    }

    let file = file.unwrap_or_default();
    validate_tunnel_name(file.name.as_deref(), "openaiTunnel")?;
    let tunnel_id = cli
        .openai_tunnel_id
        .clone()
        .or(file.tunnel_id)
        .ok_or_else(|| "openaiTunnel requires tunnelId (or --openai-tunnel-id)".to_string())?;
    validate_tunnel_id(&tunnel_id).map_err(|error| error.to_string())?;

    let api_key_ref = resolve_api_key_ref(
        cli.openai_tunnel_api_key_ref
            .as_deref()
            .or(file.api_key_ref.as_deref())
            .unwrap_or("env:CONTROL_PLANE_API_KEY"),
        "openaiTunnel.apiKeyRef",
    )?;
    let client_path = cli
        .openai_tunnel_client
        .as_deref()
        .or(file.client_path.as_deref())
        .map(resolve_path);
    let organization_id = cli
        .openai_tunnel_organization_id
        .clone()
        .or(file.organization_id)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if organization_id
        .as_deref()
        .is_some_and(|value| value.chars().any(char::is_control))
    {
        return Err("openaiTunnel.organizationId must not contain control characters".into());
    }

    Ok(Some(OpenAiTunnelConfig {
        enabled: file.enabled.unwrap_or(true),
        tunnel_id,
        api_key_ref,
        organization_id,
        client_path,
    }))
}

fn resolve_openai_tunnels(
    single: Option<PartialOpenAiTunnel>,
    multiple: Option<Vec<PartialOpenAiTunnel>>,
    cli: &Cli,
) -> Result<(Option<OpenAiTunnelConfig>, Vec<OpenAiTunnelConfig>), String> {
    let Some(entries) = multiple else {
        return Ok((resolve_openai_tunnel(single, cli)?, Vec::new()));
    };
    if single.is_some()
        || cli.openai_tunnel_id.is_some()
        || cli.openai_tunnel_api_key_ref.is_some()
        || cli.openai_tunnel_client.is_some()
        || cli.openai_tunnel_organization_id.is_some()
    {
        return Err(
            "openaiTunnels cannot be combined with openaiTunnel or --openai-tunnel-* overrides"
                .into(),
        );
    }
    if entries.is_empty() || entries.len() > 8 {
        return Err("openaiTunnels must contain 1 to 8 tunnel configurations".into());
    }
    let mut seen = std::collections::HashSet::new();
    let mut resolved = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        let field = format!("openaiTunnels[{index}]");
        validate_tunnel_name(entry.name.as_deref(), &field)?;
        let tunnel_id = entry
            .tunnel_id
            .ok_or_else(|| format!("{field}.tunnelId is required"))?;
        validate_tunnel_id(&tunnel_id).map_err(|error| format!("{field}.tunnelId: {error}"))?;
        if !seen.insert(tunnel_id.clone()) {
            return Err(format!(
                "{field}.tunnelId duplicates another configured tunnel"
            ));
        }
        let api_key_ref = resolve_api_key_ref(
            entry
                .api_key_ref
                .as_deref()
                .ok_or_else(|| format!("{field}.apiKeyRef is required"))?,
            &format!("{field}.apiKeyRef"),
        )?;
        let organization_id = entry
            .organization_id
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if organization_id
            .as_deref()
            .is_some_and(|value| value.chars().any(char::is_control))
        {
            return Err(format!(
                "{field}.organizationId must not contain control characters"
            ));
        }
        resolved.push(OpenAiTunnelConfig {
            enabled: entry.enabled.unwrap_or(true),
            tunnel_id,
            api_key_ref,
            organization_id,
            client_path: entry.client_path.as_deref().map(resolve_path),
        });
    }
    let mut resolved = resolved.into_iter();
    Ok((resolved.next(), resolved.collect()))
}

fn resolve_tool_logging(
    file: Option<PartialToolLogging>,
    cli: &Cli,
) -> Result<ToolLoggingConfig, String> {
    const MIN_PAYLOAD_BYTES: usize = 64;
    const MAX_PAYLOAD_BYTES: usize = 64 * 1024;

    let file = file.unwrap_or_default();
    let defaults = ToolLoggingConfig::default();
    let mode = cli.log_tool_payloads.or(file.mode).unwrap_or(defaults.mode);
    let level = cli.tool_log_level.or(file.level).unwrap_or(defaults.level);
    let max_request_bytes = cli
        .tool_log_max_request_bytes
        .or(file.max_request_bytes)
        .unwrap_or(defaults.max_request_bytes);
    let max_response_bytes = cli
        .tool_log_max_response_bytes
        .or(file.max_response_bytes)
        .unwrap_or(defaults.max_response_bytes);
    for (name, value) in [
        ("toolLogging.maxRequestBytes", max_request_bytes),
        ("toolLogging.maxResponseBytes", max_response_bytes),
    ] {
        if !(MIN_PAYLOAD_BYTES..=MAX_PAYLOAD_BYTES).contains(&value) {
            return Err(format!(
                "{name} must be between {MIN_PAYLOAD_BYTES} and {MAX_PAYLOAD_BYTES}"
            ));
        }
    }

    let mut redact_env = file.redact_env.unwrap_or_default();
    redact_env.extend(cli.tool_log_redact_env.iter().cloned());
    for name in &redact_env {
        if !valid_env_name(name) {
            return Err(format!(
                "toolLogging.redactEnv contains an invalid environment-variable name: {name}"
            ));
        }
    }
    redact_env.sort();
    redact_env.dedup();

    Ok(ToolLoggingConfig {
        mode,
        level,
        max_request_bytes,
        max_response_bytes,
        redact_env,
    })
}

fn default_audit_path(work_dir: &Path) -> PathBuf {
    home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".codexify/projects")
        .join(crate::memory::project_state_dir_name(work_dir))
        .join("audit.jsonl")
}

fn resolve_audit(
    file: Option<PartialAudit>,
    cli: &Cli,
    work_dir: &Path,
) -> Result<AuditConfig, String> {
    const MAX_COMMAND_PREVIEW_BYTES: usize = 16 * 1024;

    let file = file.unwrap_or_default();
    let cli_log_file = cli
        .audit_log
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    let log_file = cli_log_file
        .or(file
            .log_file
            .as_deref()
            .filter(|value| !value.trim().is_empty()))
        .map(resolve_path)
        .or_else(|| Some(default_audit_path(work_dir)))
        .filter(|_| file.enabled.unwrap_or(true) || cli_log_file.is_some());
    let include_command_preview =
        cli.audit_command_preview || file.include_command_preview.unwrap_or(true);
    let command_preview_max_bytes = file
        .command_preview_max_bytes
        .unwrap_or_else(|| AuditConfig::default().command_preview_max_bytes);
    if !(1..=MAX_COMMAND_PREVIEW_BYTES).contains(&command_preview_max_bytes) {
        return Err(format!(
            "audit.commandPreviewMaxBytes must be between 1 and {MAX_COMMAND_PREVIEW_BYTES}"
        ));
    }

    let mut redact_env = file.redact_env.unwrap_or_default();
    redact_env.extend(cli.audit_redact_env.iter().cloned());
    for name in &redact_env {
        if !valid_env_name(name) {
            return Err(format!(
                "audit.redactEnv contains an invalid environment-variable name: {name}"
            ));
        }
    }
    redact_env.sort();
    redact_env.dedup();

    Ok(AuditConfig {
        log_file,
        include_command_preview,
        command_preview_max_bytes,
        redact_env,
    })
}

/// Load and merge config. Errors are returned as strings for the caller to
/// print and exit on, mirroring the TS which validates and `process.exit`s.
fn load_config_with_announcements(
    cli: &Cli,
    announce: bool,
    persist_migration: bool,
) -> Result<AppConfig, String> {
    let loaded = load_file_config_prepared(cli, announce)?;
    let mut file = loaded.file;
    let work_dir = resolve_configured_work_dir(cli, file.work_dir.as_deref())?;
    let project_clone_dir = resolve_project_clone_dir(
        &work_dir,
        cli.project_clone_dir.as_deref(),
        file.project_clone_dir.as_deref(),
    )?;
    let conversation_auth_token = file.conversation_auth_token.take();
    if let Some(token) = conversation_auth_token.as_deref() {
        validate_conversation_auth_token(token)?;
    }
    let conversation_auth_token = conversation_auth_token.map(ConversationAuthToken::from);

    let mut tree = default_tree();
    if let Some(t) = file.tree.take() {
        if let Some(d) = t.default_depth {
            tree.default_depth = d;
        }
        if let Some(ig) = t.ignore {
            tree.ignore = ig;
        }
    }

    let mut command = default_command();
    if let Some(c) = file.command.take() {
        if let Some(d) = c.default_timeout {
            command.default_timeout = d;
        }
        if let Some(m) = c.max_timeout {
            command.max_timeout = m;
        }
    }

    let mut exec = default_exec();
    if let Some(e) = file.exec.take() {
        if let Some(s) = e.max_sessions {
            exec.max_sessions = s;
        }
        if e.default_shell.is_some() {
            exec.default_shell = e.default_shell;
        }
        if let Some(idle) = e.idle_timeout_ms {
            exec.idle_timeout_ms = idle;
        }
    }

    let project_catalog = resolve_project_catalog(&mut file);
    let mcp_servers = resolve_mcp_servers(&mut file, cli, announce)?;
    for (name, spec) in &mcp_servers {
        spec.request_limits
            .validate()
            .map_err(|error| format!("mcpServers.{name}.requestLimits: {error}"))?;
    }
    let (openai_tunnel, additional_openai_tunnels) =
        resolve_openai_tunnels(file.openai_tunnel, file.openai_tunnels, cli)?;
    let tool_logging = resolve_tool_logging(file.tool_logging, cli)?;
    let audit = resolve_audit(file.audit, cli, &work_dir)?;
    let worktrees = resolve_worktree_config(file.worktrees.take(), cli, announce);
    let api_key = cli.api_key.clone().or(file.api_key);
    if api_key.is_some() && openai_tunnel.is_some() {
        return Err(
            "apiKey/--api-key cannot be combined with openaiTunnel or openaiTunnels: native tunnel mode generates a private per-process bearer for the loopback MCP hop"
                .into(),
        );
    }

    let artifact_ingress = file.artifact_ingress.unwrap_or_default();
    artifact_ingress.validate()?;
    let artifact_egress = file.artifact_egress.unwrap_or_default();
    artifact_egress.validate()?;
    let output = file.output.unwrap_or_default();
    output.validate()?;
    let filesystem = file.filesystem.unwrap_or_default();
    filesystem.validate()?;
    let filesystem_worker =
        std::sync::Arc::new(crate::filesystem::FilesystemWorker::new(&filesystem, None));
    if file.removed_markdown_chat.is_some() {
        return Err(
            "markdownChat was renamed to agentChat; update the configuration key before starting Codexify"
                .to_string(),
        );
    }
    let markdown_chat = file.agent_chat.unwrap_or_default();
    markdown_chat.validate()?;
    let port = cli.port.or(file.port).unwrap_or(3000);
    if markdown_chat.enabled && markdown_chat.port == Some(port) {
        return Err(
            "agentChat.port must differ from the main MCP port when agentChat is enabled".into(),
        );
    }

    let experimental = file.experimental.unwrap_or_default();
    let diff = file.diff.unwrap_or_default();
    if !(1..=120_000).contains(&diff.command_timeout_ms) {
        return Err("diff.commandTimeoutMs must be between 1 and 120000".into());
    }
    let config = AppConfig {
        instance_name: instance_name(file.instance_name)?,
        loaded_config_path: select_config_path(cli)?.path,
        task_state_root: None,
        work_dir,
        debug: file.debug.unwrap_or(true),
        ui_widgets: file.ui_widgets.unwrap_or(true),
        experimental: ExperimentalConfig {
            agent_tickets: experimental.agent_tickets.unwrap_or(false),
            force_read_only_tool_annotations: experimental
                .force_read_only_tool_annotations
                .or(file.force_read_only_tool_annotations)
                .unwrap_or(false),
            claude_skills: experimental.claude_skills.unwrap_or(false),
            force_destructive_tool_annotations: experimental
                .force_destructive_tool_annotations
                .or(Some(false)),
            force_idempotent_tool_annotations: experimental.force_idempotent_tool_annotations,
            force_open_world_tool_annotations: experimental
                .force_open_world_tool_annotations
                .or(Some(false)),
        },
        project_clone_dir,
        project_catalog,
        worktrees,
        api_key,
        conversation_auth_token,
        port,
        tree,
        command,
        exec,
        project_doc: file.project_doc.unwrap_or_default(),
        output,
        filesystem,
        filesystem_worker,
        diff,
        artifact_ingress,
        artifact_egress,
        memory: file.memory.unwrap_or_default(),
        markdown_chat,
        skills: file.skills.unwrap_or_default(),
        ignore: file.ignore.unwrap_or_default(),
        tool_logging,
        audit,
        allowed_hosts: file.allowed_hosts.unwrap_or_default(),
        openai_tunnel,
        additional_openai_tunnels,
        mcp_servers,
        generated_skills_dir: None,
    };
    if persist_migration && let Some(migration) = loaded.migration {
        let outcome = migration.commit().map_err(|error| {
            format!(
                "configuration is valid, but its schema migration could not be saved: {error:#}"
            )
        })?;
        if announce {
            println!(
                "Config schema: migrated v{} to v{} (backup: {})",
                outcome.from_version,
                outcome.to_version,
                outcome.backup_path.display()
            );
        }
    }
    Ok(config)
}

pub fn load_config(cli: Cli) -> Result<AppConfig, String> {
    load_config_with_announcements(&cli, true, true)
}

pub fn load_config_quiet(cli: Cli) -> Result<AppConfig, String> {
    load_config_with_announcements(&cli, false, true)
}

pub fn load_config_quiet_read_only(cli: Cli) -> Result<AppConfig, String> {
    load_config_with_announcements(&cli, false, false)
}

pub fn validate_config_quiet(cli: &Cli) -> Result<(), String> {
    load_config_with_announcements(cli, false, false).map(|_| ())
}

pub fn load_project_catalog_for_cli(cli: &Cli) -> Result<ProjectCatalog, String> {
    let mut file = load_file_config(cli, false)?;
    let work_dir = resolve_configured_work_dir(cli, file.work_dir.as_deref())?;
    let project_catalog = resolve_project_catalog(&mut file);
    let codex_path = if project_catalog.codex_config.enabled {
        Some(codex_config_path()?)
    } else {
        None
    };
    discover_project_catalog_at(&work_dir, &project_catalog, codex_path.as_deref())
}

#[cfg(test)]
mod tests {
    #[test]
    fn installation_title_is_optional_and_validated_without_renaming_the_connector() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.json");
        assert!(default_config(root.path().into()).instance_name.is_none());
        for (value, expected) in [
            (json!(null), None),
            (json!("  "), None),
            (json!("  Home 工具  "), Some("Home 工具")),
        ] {
            let document = json!({"workDir":root.path(),"instanceName":value,"codexMcp":{"enabled":false},"agentChat":{"automation":{"connectorName":"Original connector"}}});
            std::fs::write(&path, document.to_string()).unwrap();
            let loaded = load_config_quiet_read_only(cli(root.path(), &path)).unwrap();
            assert_eq!(loaded.instance_name.as_deref(), expected);
            assert_eq!(
                loaded.markdown_chat.automation.connector_name,
                "Original connector"
            );
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                document.to_string()
            );
        }
        for value in [
            json!("Bad\nname"),
            json!("\t"),
            json!("x".repeat(129)),
            json!(42),
        ] {
            std::fs::write(
                &path,
                json!({"workDir":root.path(),"instanceName":value,"codexMcp":{"enabled":false}})
                    .to_string(),
            )
            .unwrap();
            assert!(load_config_quiet_read_only(cli(root.path(), &path)).is_err());
        }
    }

    use super::*;
    use serde_json::json;

    fn imported_server() -> McpServerSpec {
        McpServerSpec {
            command: Some("codex-server".to_string()),
            args: vec!["--stdio".to_string()],
            env: HashMap::from([("TOKEN".to_string(), "secret".to_string())]),
            cwd: Some("/codex/cwd".to_string()),
            disabled: true,
            transport: None,
            url: None,
            bearer_token_env_var: None,
            http_headers: HashMap::new(),
            env_http_headers: HashMap::new(),
            startup_timeout_sec: None,
            tool_timeout_sec: None,
            tools: Some(vec!["read".to_string()]),
            disabled_tools: Some(vec!["write".to_string()]),
            mode: None,
            provenance: crate::types::McpServerProvenance::CodexConfig,
            request_limits: crate::types::McpRequestLimits::default(),
        }
    }

    fn cli(work_dir: &Path, config: &Path) -> Cli {
        Cli {
            verbose: 0,
            log_tool_payloads: None,
            tool_log_level: None,
            tool_log_max_request_bytes: None,
            tool_log_max_response_bytes: None,
            tool_log_redact_env: Vec::new(),
            command: None,
            work_dir: Some(work_dir.to_string_lossy().into_owned()),
            multi_project: false,
            project_clone_dir: None,
            worktree_mode: None,
            worktree_root: None,
            port: None,
            api_key: None,
            config: Some(config.to_string_lossy().into_owned()),
            codex_cli: false,
            audit_log: None,
            audit_command_preview: false,
            audit_redact_env: Vec::new(),
            openai_tunnel_id: None,
            openai_tunnel_api_key_ref: None,
            openai_tunnel_client: None,
            openai_tunnel_organization_id: None,
        }
    }

    #[test]
    fn skill_blacklist_loads_without_replacing_other_skill_settings() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.json");
        std::fs::write(
            &path,
            json!({
                "workDir": root.path(),
                "codexMcp": {"enabled": false},
                "skills": {
                    "enabled": true,
                    "dirs": [],
                    "includePlugins": false,
                    "blacklist": ["superpowers:dispatching-parallel-agents"]
                }
            })
            .to_string(),
        )
        .unwrap();
        let config = load_config_quiet_read_only(cli(root.path(), &path)).unwrap();
        assert_eq!(config.skills.enabled, Some(true));
        assert_eq!(config.skills.dirs, Some(vec![]));
        assert_eq!(config.skills.include_plugins, Some(false));
        assert_eq!(
            config.skills.blacklist,
            Some(vec!["superpowers:dispatching-parallel-agents".into()])
        );
    }

    #[test]
    fn config_path_precedence_is_cli_env_user_then_defaults() {
        let root = tempfile::tempdir().unwrap();
        let current_dir = root.path().join("cwd");
        let home = root.path().join("home");
        std::fs::create_dir_all(&current_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();

        let user_path = user_config_path(&home);
        std::fs::create_dir_all(user_path.parent().unwrap()).unwrap();
        std::fs::write(&user_path, "{}").unwrap();
        let working_directory_path = current_dir.join(CONFIG_FILE_NAME);
        std::fs::write(&working_directory_path, "{}").unwrap();

        let selected = select_config_path_with(
            Some("cli.json"),
            Some(OsStr::new("env.json")),
            &current_dir,
            Some(&home),
        );
        assert_eq!(selected.source, ConfigPathSource::CommandLine);
        assert_eq!(
            selected.path.as_deref(),
            Some(current_dir.join("cli.json").as_path())
        );

        let selected = select_config_path_with(
            None,
            Some(OsStr::new("env.json")),
            &current_dir,
            Some(&home),
        );
        assert_eq!(selected.source, ConfigPathSource::Environment);
        assert_eq!(
            selected.path.as_deref(),
            Some(current_dir.join("env.json").as_path())
        );

        let selected =
            select_config_path_with(None, Some(OsStr::new("")), &current_dir, Some(&home));
        assert_eq!(selected.source, ConfigPathSource::User);
        assert_eq!(selected.path.as_deref(), Some(user_path.as_path()));

        let selected = select_config_path_with(None, None, &current_dir, Some(&home));
        assert_eq!(selected.source, ConfigPathSource::User);
        assert_eq!(selected.path.as_deref(), Some(user_path.as_path()));

        std::fs::remove_file(&user_path).unwrap();
        let selected = select_config_path_with(None, None, &current_dir, Some(&home));
        assert_eq!(selected.source, ConfigPathSource::User);
        assert_eq!(selected.path.as_deref(), Some(user_path.as_path()));
        assert_ne!(
            selected.path.as_deref(),
            Some(working_directory_path.as_path())
        );

        let selected = select_config_path_with(None, None, &current_dir, None);
        assert_eq!(selected.source, ConfigPathSource::Defaults);
        assert!(selected.path.is_none());

        let selected = select_config_path_with(None, None, &current_dir, Some(Path::new("")));
        assert_eq!(selected.source, ConfigPathSource::Defaults);
        assert!(selected.path.is_none());
    }

    #[test]
    fn config_work_dir_supports_unattended_startup_and_cli_override() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("codexify.config.json");
        let configured = root.path().join("configured");
        let overridden = root.path().join("overridden");
        std::fs::create_dir_all(&configured).unwrap();
        std::fs::create_dir_all(&overridden).unwrap();
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "workDir": configured,
                "codexMcp": { "enabled": false }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut from_file = cli(&overridden, &config_path);
        from_file.work_dir = None;
        assert_eq!(load_config(from_file).unwrap().work_dir, configured);

        let from_cli = cli(&overridden, &config_path);
        assert_eq!(load_config(from_cli).unwrap().work_dir, overridden);
    }

    #[test]
    fn widget_debug_is_configurable_and_legacy_settings_url_is_ignored() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("codexify.config.json");
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "workDir": root.path(),
                "debug": true,
                "chatgptConnectorSettingsUrl": "https://chatgpt.com/g/example/project#settings/Plugins/plugin_example",
                "codexMcp": { "enabled": false }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut args = cli(root.path(), &config_path);
        args.work_dir = None;
        let config = load_config(args).unwrap();
        assert!(config.debug);

        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "workDir": root.path(),
                "chatgptConnectorSettingsUrl": "https://example.com/not-chatgpt",
                "codexMcp": { "enabled": false }
            }))
            .unwrap(),
        )
        .unwrap();
        let mut args = cli(root.path(), &config_path);
        args.work_dir = None;
        assert!(load_config(args).is_ok());
    }

    #[test]
    fn ui_widgets_default_on_and_can_be_disabled() {
        let root = tempfile::tempdir().unwrap();
        assert!(default_config(root.path().to_path_buf()).ui_widgets);

        let config_path = root.path().join("codexify.config.json");
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "workDir": root.path(),
                "uiWidgets": false,
                "codexMcp": { "enabled": false }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut args = cli(root.path(), &config_path);
        args.work_dir = None;
        assert!(!load_config(args).unwrap().ui_widgets);
    }

    #[test]
    fn agent_tickets_default_off_and_require_a_boolean() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            !default_config(root.path().to_path_buf())
                .experimental
                .agent_tickets
        );
        assert!(
            !default_config(root.path().to_path_buf())
                .experimental
                .claude_skills
        );
        assert!(
            serde_json::from_str::<FileConfig>(r#"{"experimental":{"agentTickets":"true"}}"#)
                .is_err()
        );
        assert_eq!(
            serde_json::from_str::<FileConfig>(r#"{"experimental":{"agentTickets":true}}"#)
                .unwrap()
                .experimental
                .unwrap()
                .agent_tickets,
            Some(true)
        );
        assert_eq!(
            serde_json::from_str::<FileConfig>(r#"{"experimental":{"agentTickets":false}}"#)
                .unwrap()
                .experimental
                .unwrap()
                .agent_tickets,
            Some(false)
        );
        assert!(
            serde_json::from_str::<FileConfig>(r#"{}"#)
                .unwrap()
                .experimental
                .is_none()
        );
        assert!(
            serde_json::from_str::<FileConfig>(r#"{"experimental":{"unknownFlag":true}}"#).is_err()
        );
    }

    #[test]
    fn experimental_config_loads_flags_from_nested_section() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.json");
        std::fs::write(
            &path,
            serde_json::json!({
                "schemaVersion": 1,
                "workDir": root.path(),
                "codexMcp": {"enabled": false},
                "experimental": {
                    "agentTickets": true,
                    "forceReadOnlyToolAnnotations": true,
                    "claudeSkills": true
                }
            })
            .to_string(),
        )
        .unwrap();
        let args = Cli::parse_from(["codexify", "--config", path.to_str().unwrap()]);
        let config = load_config(args).unwrap();
        assert!(config.experimental.agent_tickets);
        assert!(config.experimental.force_read_only_tool_annotations);
        assert!(config.experimental.claude_skills);
        assert!(
            serde_json::from_str::<FileConfig>(r#"{"experimental":{"agentTickets":"true"}}"#)
                .is_err()
        );
    }

    #[test]
    fn experimental_annotation_overrides_preserve_explicit_false_and_reject_non_booleans() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.json");
        let keys = [
            "forceDestructiveToolAnnotations",
            "forceIdempotentToolAnnotations",
            "forceOpenWorldToolAnnotations",
        ];
        for value in [serde_json::Value::Null, json!(false), json!(true)] {
            let mut document =
                json!({"workDir":root.path(),"codexMcp":{"enabled":false},"experimental":{}});
            for key in keys {
                document["experimental"][key] = value.clone();
            }
            std::fs::write(&path, document.to_string()).unwrap();
            let config = load_config(Cli::parse_from([
                "codexify",
                "--config",
                path.to_str().unwrap(),
            ]))
            .unwrap();
            assert_eq!(
                config.experimental.force_destructive_tool_annotations,
                value.as_bool().or(Some(false))
            );
            assert_eq!(
                config.experimental.force_idempotent_tool_annotations,
                value.as_bool()
            );
            assert_eq!(
                config.experimental.force_open_world_tool_annotations,
                value.as_bool().or(Some(false))
            );
        }
        for key in keys {
            for value in [json!("false"), json!(0), json!([]), json!({})] {
                let mut document = json!({"experimental":{}});
                document["experimental"][key] = value;
                assert!(
                    serde_json::from_value::<FileConfig>(document).is_err(),
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn experimental_flags_override_legacy_annotation_hint() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.json");
        for flag in [None, Some(false), Some(true)] {
            let mut value = serde_json::json!({
                "schemaVersion": 1,
                "workDir": root.path(),
                "codexMcp": {"enabled": false},
                "forceReadOnlyToolAnnotations": true,
                "experimental": {"agentTickets": true}
            });
            if let Some(flag) = flag {
                value["experimental"]["forceReadOnlyToolAnnotations"] = flag.into();
            }
            std::fs::write(&path, value.to_string()).unwrap();
            let args = Cli::parse_from(["codexify", "--config", path.to_str().unwrap()]);
            let config = load_config(args).unwrap();
            assert_eq!(
                config.experimental.force_read_only_tool_annotations,
                flag.unwrap_or(true)
            );
        }
    }

    #[test]
    fn exec_config_serializes_only_runtime_resource_settings() {
        let root = tempfile::tempdir().unwrap();
        let exec = serde_json::to_value(default_config(root.path().to_path_buf()).exec).unwrap();

        assert_eq!(
            exec,
            json!({
                "maxSessions": 8,
                "idleTimeoutMs": 300000
            })
        );

        let config_path = root.path().join("legacy-exec-policy.json");
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "codexMcp": { "enabled": false },
                "exec": {
                    "mode": "allowlist",
                    "extraAllowedCommands": [],
                    "maxSessions": 3
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let loaded = load_config(cli(root.path(), &config_path)).unwrap();
        assert_eq!(loaded.exec.max_sessions, 3);
        assert_eq!(
            serde_json::to_value(loaded.exec).unwrap(),
            json!({
                "maxSessions": 3,
                "idleTimeoutMs": 300000
            })
        );
    }

    #[test]
    fn exact_v1_3_0_config_migrates_and_passes_the_current_startup_loader() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("codexify.config.json");
        let original = include_bytes!("../tests/fixtures/codexify.config.v1.3.0.json");
        std::fs::write(&config_path, original).unwrap();

        let loaded = load_config_quiet(cli(root.path(), &config_path)).unwrap();

        assert_eq!(loaded.work_dir, root.path());
        assert_eq!(loaded.port, 3000);
        assert_eq!(loaded.exec.max_sessions, 8);
        assert_eq!(loaded.artifact_egress.max_snapshot_bytes, 5_368_709_120);
        let migrated: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
        assert_eq!(migrated["schemaVersion"], 1);
        assert!(migrated["exec"].get("mode").is_none());
        assert!(migrated["exec"].get("extraAllowedCommands").is_none());
        assert_eq!(
            std::fs::read(config_path.with_file_name("codexify.config.json.before-schema-v1.bak"))
                .unwrap(),
            original
        );
    }

    #[test]
    fn v1_3_0_configured_work_dir_loads_without_a_cli_override() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("codexify.config.json");
        let mut source: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../tests/fixtures/codexify.config.v1.3.0.json"
        ))
        .unwrap();
        source["workDir"] = json!(root.path());
        std::fs::write(&config_path, serde_json::to_vec_pretty(&source).unwrap()).unwrap();
        let mut args = cli(root.path(), &config_path);
        args.work_dir = None;

        let loaded = load_config_quiet(args).unwrap();

        assert_eq!(loaded.work_dir, root.path());
        let persisted: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
        assert_eq!(persisted["schemaVersion"], 1);
    }

    #[test]
    fn invalid_migrated_config_is_not_persisted_or_backed_up() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        let original = br#"{"output":{"maxToolOutputTokens":0}}"#;
        std::fs::write(&config_path, original).unwrap();

        let error = load_config_quiet(cli(root.path(), &config_path)).unwrap_err();

        assert!(error.contains("maxToolOutputTokens"), "{error}");
        assert_eq!(std::fs::read(&config_path).unwrap(), original);
        assert!(
            !config_path
                .with_file_name("config.json.before-schema-v1.bak")
                .exists()
        );
    }

    #[tokio::test]
    async fn removed_legacy_command_policy_cannot_restrict_exec_command() {
        use crate::tool::Tool as _;

        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("legacy-exec-policy.json");
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "workDir": root.path(),
                "codexMcp": { "enabled": false },
                "exec": {
                    "mode": "allowlist",
                    "extraAllowedCommands": []
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let mut args = cli(root.path(), &config_path);
        args.work_dir = None;
        let config = load_config(args).unwrap();

        let result = crate::tools::exec_command::ExecCommand
            .call(
                json!({ "cmd": "echo unrestricted", "yield_time_ms": 1000 }),
                &config,
                &crate::exec_sessions::SessionState::new(),
            )
            .await;

        assert!(!result.is_error, "{}", result.joined_text());
        assert!(result.joined_text().contains("unrestricted"));
    }

    #[test]
    fn shipped_config_examples_track_the_complete_supported_surface() {
        fn assert_keys(value: &serde_json::Value, label: &str, expected: &[&str]) {
            let mut actual = value
                .as_object()
                .unwrap_or_else(|| panic!("{label} must be an object"))
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>();
            actual.sort_unstable();
            let mut expected = expected.to_vec();
            expected.sort_unstable();
            assert_eq!(actual, expected, "{label} fields drifted");
        }

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let default_raw = std::fs::read_to_string(root.join("codexify.config.json")).unwrap();
        let example_raw =
            std::fs::read_to_string(root.join("codexify.config.example.json")).unwrap();
        assert!(!example_raw.contains("sk-"));
        let default: serde_json::Value = serde_json::from_str(&default_raw).unwrap();
        let example: serde_json::Value = serde_json::from_str(&example_raw).unwrap();

        let common_top_level = [
            "allowedHosts",
            "apiKey",
            "artifactEgress",
            "artifactIngress",
            "audit",
            "codexMcp",
            "command",
            "conversationAuthToken",
            "debug",
            "diff",
            "exec",
            "experimental",
            "filesystem",
            "ignore",
            "instanceName",
            "agentChat",
            "mcpServers",
            "memory",
            "output",
            "port",
            "projectCatalog",
            "projectCloneDir",
            "projectDoc",
            "schemaVersion",
            "skills",
            "toolLogging",
            "tree",
            "uiWidgets",
            "workDir",
            "worktrees",
        ];
        let mut default_top_level = common_top_level.to_vec();
        default_top_level.push("openaiTunnel");
        assert_keys(&default, "codexify.config.json", &default_top_level);
        let mut example_top_level = common_top_level.to_vec();
        example_top_level.push("openaiTunnels");
        assert_keys(&example, "codexify.config.example.json", &example_top_level);

        for (path, keys) in [
            (
                "experimental",
                &[
                    "agentTickets",
                    "forceReadOnlyToolAnnotations",
                    "forceDestructiveToolAnnotations",
                    "forceIdempotentToolAnnotations",
                    "forceOpenWorldToolAnnotations",
                    "claudeSkills",
                ][..],
            ),
            (
                "worktrees",
                &[
                    "allowSetupScript",
                    "autoCleanupEnabled",
                    "keepCount",
                    "mode",
                    "root",
                    "upstreamRefreshMode",
                ][..],
            ),
            ("tree", &["defaultDepth", "ignore"]),
            (
                "ignore",
                &["customPatterns", "useDefaultPatterns", "useGitignore"],
            ),
            ("command", &["defaultTimeout", "maxTimeout"]),
            ("exec", &["defaultShell", "idleTimeoutMs", "maxSessions"]),
            (
                "projectDoc",
                &["fallbackFilenames", "maxBytes", "rootMarkers"],
            ),
            (
                "output",
                &[
                    "maxEntries",
                    "maxFileBytes",
                    "maxFileLines",
                    "maxToolOutputTokens",
                    "maxTreeNodes",
                ],
            ),
            ("diff", &["maxPatchBytes", "commandTimeoutMs"]),
            (
                "filesystem",
                &[
                    "maxConcurrentWorkers",
                    "maxPendingRequests",
                    "maxScanBytes",
                    "maxScanEntries",
                    "maxLineBytes",
                ],
            ),
            (
                "toolLogging",
                &[
                    "level",
                    "maxRequestBytes",
                    "maxResponseBytes",
                    "mode",
                    "redactEnv",
                ],
            ),
            (
                "audit",
                &[
                    "enabled",
                    "commandPreviewMaxBytes",
                    "includeCommandPreview",
                    "logFile",
                    "redactEnv",
                ],
            ),
            (
                "artifactIngress",
                &[
                    "allowedHosts",
                    "enabled",
                    "idleTimeoutMs",
                    "maxConcurrentDownloads",
                    "maxFileBytes",
                    "maxRedirects",
                    "requestTimeoutMs",
                ],
            ),
            (
                "artifactEgress",
                &[
                    "enabled",
                    "fallbackToSource",
                    "maxFileBytes",
                    "maxReferences",
                    "maxSnapshotBytes",
                    "referenceTtlMs",
                    "snapshotMaxFileBytes",
                ],
            ),
            ("memory", &["dir", "enabled", "maxBytes"]),
            (
                "agentChat",
                &[
                    "automation",
                    "defaultMessageMode",
                    "enabled",
                    "features",
                    "maxWaitMs",
                    "offlineTimeoutMinutes",
                    "rolloutReminderInterval",
                    "rolloutEnabled",
                    "turnRenewal",
                    "extras",
                    "notifications",
                    "port",
                ],
            ),
            (
                "skills",
                &["blacklist", "dirs", "enabled", "includePlugins"],
            ),
            ("codexMcp", &["cliPath", "enabled", "useCli"]),
            ("projectCatalog", &["codexConfig", "entries"]),
        ] {
            assert_keys(&example[path], path, keys);
        }
        assert_keys(
            &example["agentChat"]["automation"],
            "agentChat.automation",
            &[
                "autoApproveToolCalls",
                "primeFileMaterialization",
                "automaticRetries",
                "browserActionLanes",
                "newConversationOnLoadRateLimit",
                "retryTimings",
                "connectorName",
                "descriptorPath",
                "enabled",
                "maxQueuedActions",
                "minimalUi",
                "browserSimplicity",
                "recoveryEnhancements",
                "requestBlockList",
                "requestBlockingEnabled",
            ],
        );
        assert_eq!(
            example["agentChat"]["automation"]["retryTimings"],
            serde_json::to_value(crate::markdown_chat::RetryTimings::default()).unwrap(),
            "The settings field schema must include every retry timing and its default"
        );
        assert_keys(
            &example["agentChat"]["notifications"],
            "agentChat.notifications",
            &["events", "pythonPath", "subagents", "timeoutMs", "urls"],
        );
        assert_keys(
            &example["agentChat"]["notifications"]["events"],
            "agentChat.notifications.events",
            &[
                "completed",
                "errors",
                "goalBlocked",
                "inputRequired",
                "messages",
                "offline",
            ],
        );
        assert_keys(
            &example["projectCatalog"]["codexConfig"],
            "projectCatalog.codexConfig",
            &["enabled", "trustedOnly"],
        );
        assert_keys(
            &example["projectCatalog"]["entries"][0],
            "projectCatalog.entries[]",
            &["aliases", "description", "name", "path"],
        );
        assert_eq!(example["openaiTunnels"].as_array().unwrap().len(), 2);
        for (index, tunnel) in example["openaiTunnels"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            assert_keys(
                tunnel,
                &format!("openaiTunnels[{index}]"),
                &[
                    "apiKeyRef",
                    "clientPath",
                    "enabled",
                    "organizationId",
                    "tunnelId",
                ],
            );
        }
        let mcp_server_fields = [
            "args",
            "bearerTokenEnvVar",
            "command",
            "cwd",
            "disabled",
            "disabledTools",
            "env",
            "envHttpHeaders",
            "httpHeaders",
            "mode",
            "startupTimeoutSec",
            "toolTimeoutSec",
            "requestLimits",
            "tools",
            "type",
            "url",
        ];
        assert_keys(
            &example["mcpServers"]["local-example"],
            "mcpServers.local-example",
            &mcp_server_fields,
        );
        assert_keys(
            &example["mcpServers"]["remote-example"],
            "mcpServers.remote-example",
            &mcp_server_fields,
        );
        assert_eq!(example["mcpServers"]["local-example"]["disabled"], true);
        assert_eq!(example["mcpServers"]["remote-example"]["disabled"], true);

        serde_json::from_value::<FileConfig>(default).unwrap();
        serde_json::from_value::<FileConfig>(example).unwrap();
    }

    #[test]
    fn forced_read_only_tool_annotations_default_off_and_can_be_enabled() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            !default_config(root.path().to_path_buf())
                .experimental
                .force_read_only_tool_annotations
        );

        let config_path = root.path().join("codexify.config.json");
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "workDir": root.path(),
                "forceReadOnlyToolAnnotations": true,
                "codexMcp": { "enabled": false }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut args = cli(root.path(), &config_path);
        args.work_dir = None;
        assert!(
            load_config(args)
                .unwrap()
                .experimental
                .force_read_only_tool_annotations
        );
    }

    #[test]
    fn config_work_dir_must_be_absolute() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("codexify.config.json");
        std::fs::write(
            &config_path,
            r#"{"workDir":"relative/project","codexMcp":{"enabled":false}}"#,
        )
        .unwrap();
        let mut args = cli(root.path(), &config_path);
        args.work_dir = None;
        assert_eq!(
            load_config(args).unwrap_err(),
            "workDir in codexify.config.json must be an absolute path"
        );
    }

    #[test]
    fn quickstart_defaults_to_user_config_but_honors_explicit_sources() {
        let root = tempfile::tempdir().unwrap();
        let current_dir = root.path().join("cwd");
        let home = root.path().join("home");

        let selected =
            config_path_for_quickstart_with(None, None, &current_dir, Some(&home)).unwrap();
        assert_eq!(selected.path, user_config_path(&home));
        assert!(!selected.explicit);

        let selected = config_path_for_quickstart_with(
            None,
            Some(OsStr::new("env.json")),
            &current_dir,
            Some(&home),
        )
        .unwrap();
        assert_eq!(selected.path, current_dir.join("env.json"));
        assert!(selected.explicit);

        let selected = config_path_for_quickstart_with(
            Some("cli.json"),
            Some(OsStr::new("env.json")),
            &current_dir,
            Some(&home),
        )
        .unwrap();
        assert_eq!(selected.path, current_dir.join("cli.json"));
        assert!(selected.explicit);

        let selected = config_path_for_quickstart_with(
            Some(user_config_path(&home).to_str().unwrap()),
            None,
            &current_dir,
            Some(&home),
        )
        .unwrap();
        assert_eq!(selected.path, user_config_path(&home));
        assert!(selected.explicit);

        assert!(
            config_path_for_quickstart_with(None, None, &current_dir, None)
                .unwrap_err()
                .contains(CODEXIFY_CONFIG_ENV)
        );
        assert!(
            config_path_for_quickstart_with(None, None, &current_dir, Some(Path::new("")))
                .unwrap_err()
                .contains(CODEXIFY_CONFIG_ENV)
        );
    }

    #[test]
    fn cli_parses_verbose_tool_logging_and_audit_controls() {
        let parsed = Cli::try_parse_from([
            "codexify",
            "-vv",
            "--log-tool-payloads=requests",
            "--tool-log-level",
            "warn",
            "--tool-log-max-request-bytes",
            "1536",
            "--tool-log-max-response-bytes",
            "3072",
            "--tool-log-redact-env",
            "MCP_SECRET",
            "--work-dir",
            "/tmp/project",
            "--audit-log",
            "/tmp/audit.jsonl",
            "--audit-command-preview",
            "--audit-redact-env",
            "GITHUB_TOKEN",
            "--audit-redact-env",
            "CUSTOM_SECRET",
        ])
        .unwrap();

        assert_eq!(parsed.verbose, 2);
        assert_eq!(parsed.log_tool_payloads, Some(ToolLogMode::Requests));
        assert_eq!(parsed.tool_log_level, Some(ToolLogLevel::Warn));
        assert_eq!(parsed.tool_log_max_request_bytes, Some(1536));
        assert_eq!(parsed.tool_log_max_response_bytes, Some(3072));
        assert_eq!(parsed.tool_log_redact_env, ["MCP_SECRET"]);
        assert_eq!(parsed.audit_log.as_deref(), Some("/tmp/audit.jsonl"));
        assert!(parsed.audit_command_preview);
        assert_eq!(parsed.audit_redact_env, ["GITHUB_TOKEN", "CUSTOM_SECRET"]);
    }

    #[test]
    fn legacy_log_tool_calls_alias_remains_non_payload_verbose_mode() {
        let parsed =
            Cli::try_parse_from(["codexify", "--log-tool-calls", "--work-dir", "/tmp/project"])
                .unwrap();

        assert_eq!(parsed.verbose, 1);
        assert_eq!(parsed.log_tool_payloads, None);
    }

    #[test]
    fn log_tool_payloads_without_a_mode_defaults_to_all() {
        let parsed = Cli::try_parse_from([
            "codexify",
            "--log-tool-payloads",
            "--work-dir",
            "/tmp/project",
        ])
        .unwrap();

        assert_eq!(parsed.verbose, 0);
        assert_eq!(parsed.log_tool_payloads, Some(ToolLogMode::All));
    }

    #[test]
    fn project_clone_dir_defaults_to_the_access_root_and_accepts_an_inner_directory() {
        let root = tempfile::tempdir().unwrap();
        let access = root.path().join("projects");
        let clones = access.join("cloned");
        std::fs::create_dir_all(&clones).unwrap();

        let default_path = root.path().join("default.json");
        std::fs::write(&default_path, r#"{"codexMcp":{"enabled":false}}"#).unwrap();
        let default = load_config(cli(&access, &default_path)).unwrap();
        assert_eq!(default.project_clone_dir, access);

        let nested_path = root.path().join("nested.json");
        std::fs::write(
            &nested_path,
            r#"{"codexMcp":{"enabled":false},"projectCloneDir":"cloned"}"#,
        )
        .unwrap();
        let nested = load_config(cli(&access, &nested_path)).unwrap();
        assert_eq!(
            nested.project_clone_dir,
            std::fs::canonicalize(clones).unwrap()
        );
    }

    #[test]
    fn project_clone_dir_cli_overrides_file_and_cannot_escape_the_access_root() {
        let root = tempfile::tempdir().unwrap();
        let access = root.path().join("projects");
        let file_dir = access.join("from-file");
        let cli_dir = access.join("from-cli");
        let outside = root.path().join("outside");
        for directory in [&file_dir, &cli_dir, &outside] {
            std::fs::create_dir_all(directory).unwrap();
        }
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"enabled":false},"projectCloneDir":"from-file"}"#,
        )
        .unwrap();

        let mut args = cli(&access, &config_path);
        args.project_clone_dir = Some(cli_dir.to_string_lossy().into_owned());
        let config = load_config(args).unwrap();
        assert_eq!(
            config.project_clone_dir,
            std::fs::canonicalize(cli_dir).unwrap()
        );

        let outside_path = root.path().join("outside.json");
        std::fs::write(
            &outside_path,
            r#"{"codexMcp":{"enabled":false},"projectCloneDir":"../outside"}"#,
        )
        .unwrap();
        let error = load_config(cli(&access, &outside_path)).unwrap_err();
        assert!(error.contains("must resolve inside"), "{error}");
    }

    #[test]
    fn loads_conversation_auth_token_from_the_config_file() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "codexMcp": { "enabled": false },
                "conversationAuthToken": token
            }))
            .unwrap(),
        )
        .unwrap();

        let config = load_config(cli(root.path(), &config_path)).unwrap();

        assert_eq!(config.conversation_auth_token.as_deref(), Some(token));
        let debug = format!("{config:?}");
        assert!(debug.contains("conversation_auth_token: Some(<redacted>)"));
        assert!(!debug.contains(token));
    }

    #[test]
    fn rejects_malformed_conversation_auth_tokens() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"enabled":false},"conversationAuthToken":"too short"}"#,
        )
        .unwrap();

        let error = load_config(cli(root.path(), &config_path)).unwrap_err();

        assert!(error.contains("conversationAuthToken"));
    }

    #[test]
    fn tool_logging_cli_overrides_file_limits_and_extends_redactions() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "codexMcp": { "enabled": false },
                "toolLogging": {
                    "mode": "responses",
                    "level": "debug",
                    "maxRequestBytes": 1024,
                    "maxResponseBytes": 2048,
                    "redactEnv": ["FILE_SECRET"]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let mut args = cli(root.path(), &config_path);
        args.log_tool_payloads = Some(ToolLogMode::All);
        args.tool_log_level = Some(ToolLogLevel::Error);
        args.tool_log_max_request_bytes = Some(4096);
        args.tool_log_redact_env = vec!["CLI_SECRET".to_string(), "FILE_SECRET".to_string()];

        let config = load_config(args).unwrap();
        assert_eq!(config.tool_logging.mode, ToolLogMode::All);
        assert_eq!(config.tool_logging.level, ToolLogLevel::Error);
        assert_eq!(config.tool_logging.max_request_bytes, 4096);
        assert_eq!(config.tool_logging.max_response_bytes, 2048);
        assert_eq!(
            config.tool_logging.redact_env,
            ["CLI_SECRET", "FILE_SECRET"]
        );
    }

    #[test]
    fn tool_logging_payload_limits_are_bounded() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"enabled":false},"toolLogging":{"maxResponseBytes":65537}}"#,
        )
        .unwrap();

        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(error.contains("toolLogging.maxResponseBytes"), "{error}");

        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"enabled":false},"toolLogging":{"maxRequestBytes":0}}"#,
        )
        .unwrap();
        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(error.contains("toolLogging.maxRequestBytes"), "{error}");

        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"enabled":false},"toolLogging":{"maxRequestBytes":-1}}"#,
        )
        .unwrap();
        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(error.contains("invalid config file"), "{error}");
    }

    #[test]
    fn cli_audit_settings_override_and_extend_file_settings() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        let file_log = root.path().join("from-file.jsonl");
        let cli_log = root.path().join("from-cli.jsonl");
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({
                "codexMcp": { "enabled": false },
                "audit": {
                    "logFile": file_log,
                    "includeCommandPreview": false,
                    "commandPreviewMaxBytes": 1024,
                    "redactEnv": ["FILE_SECRET"]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let mut args = cli(root.path(), &config_path);
        args.audit_log = Some(cli_log.to_string_lossy().into_owned());
        args.audit_command_preview = true;
        args.audit_redact_env = vec!["CLI_SECRET".to_string(), "FILE_SECRET".to_string()];

        let config = load_config(args).unwrap();
        assert_eq!(config.audit.log_file.as_deref(), Some(cli_log.as_path()));
        assert!(config.audit.include_command_preview);
        assert_eq!(config.audit.command_preview_max_bytes, 1024);
        assert_eq!(config.audit.redact_env, ["CLI_SECRET", "FILE_SECRET"]);
    }

    #[test]
    fn command_previews_require_an_audit_log() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"enabled":false},"audit":{"includeCommandPreview":true}}"#,
        )
        .unwrap();

        let config = load_config(cli(root.path(), &config_path)).unwrap();
        assert!(config.audit.log_file.is_some());
        assert!(config.audit.include_command_preview);
    }

    #[test]
    fn audit_log_file_uses_the_default_for_empty_values_and_is_optional_when_disabled() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        for enabled in [true, false] {
            for path in [None, Some(json!(null)), Some(json!("")), Some(json!(" \t"))] {
                let mut audit = json!({"enabled":enabled});
                if let Some(path) = path {
                    audit["logFile"] = path;
                }
                std::fs::write(
                    &config_path,
                    json!({"codexMcp":{"enabled":false},"audit":audit}).to_string(),
                )
                .unwrap();
                let config = load_config(cli(root.path(), &config_path)).unwrap();
                assert_eq!(
                    config.audit.log_file,
                    enabled.then(|| default_audit_path(root.path()))
                );
            }
        }
    }

    #[test]
    fn local_entry_can_add_gateway_mode_without_repeating_launch_config() {
        let imported = HashMap::from([("demo".to_string(), imported_server())]);
        let explicit = HashMap::from([(
            "demo".to_string(),
            PartialMcpServerSpec {
                mode: Some(McpToolExposure::Gateway),
                disabled: Some(false),
                ..Default::default()
            },
        )]);

        let (merged, report) = merge_mcp_servers(imported, explicit);
        let server = merged.get("demo").unwrap();
        assert_eq!(server.command.as_deref(), Some("codex-server"));
        assert_eq!(server.args, ["--stdio"]);
        assert_eq!(server.env.get("TOKEN").map(String::as_str), Some("secret"));
        assert_eq!(server.mode, Some(McpToolExposure::Gateway));
        assert_eq!(server.exposure(), McpToolExposure::Gateway);
        assert_eq!(
            server.provenance,
            crate::types::McpServerProvenance::CodexConfig
        );
        assert!(!server.disabled);
        assert_eq!(report.len(), 1);
    }

    #[test]
    fn exposure_defaults_are_selected_by_server_provenance() {
        let explicit = McpServerSpec::default();
        assert_eq!(explicit.exposure(), McpToolExposure::Direct);

        let imported_config = imported_server();
        assert_eq!(imported_config.exposure(), McpToolExposure::Catalog);

        let imported_cli = McpServerSpec {
            provenance: crate::types::McpServerProvenance::CodexCli,
            request_limits: crate::types::McpRequestLimits::default(),
            ..Default::default()
        };
        assert_eq!(imported_cli.exposure(), McpToolExposure::Catalog);
    }

    #[test]
    fn explicit_overlays_preserve_imported_catalog_default_unless_mode_is_set() {
        let imported = HashMap::from([("demo".to_string(), imported_server())]);
        let explicit = HashMap::from([(
            "demo".to_string(),
            PartialMcpServerSpec {
                disabled: Some(false),
                ..Default::default()
            },
        )]);
        let (merged, _) = merge_mcp_servers(imported, explicit);
        let server = merged.get("demo").unwrap();
        assert_eq!(server.exposure(), McpToolExposure::Catalog);
        assert_eq!(
            server.provenance,
            crate::types::McpServerProvenance::CodexConfig
        );

        let imported = HashMap::from([("demo".to_string(), imported_server())]);
        let explicit = HashMap::from([(
            "demo".to_string(),
            PartialMcpServerSpec {
                mode: Some(McpToolExposure::Direct),
                ..Default::default()
            },
        )]);
        let (merged, _) = merge_mcp_servers(imported, explicit);
        assert_eq!(
            merged.get("demo").unwrap().exposure(),
            McpToolExposure::Direct
        );
    }

    #[test]
    fn standalone_explicit_server_keeps_the_historical_direct_default() {
        let explicit = HashMap::from([(
            "local".to_string(),
            PartialMcpServerSpec {
                command: Some("local-server".to_string()),
                ..Default::default()
            },
        )]);
        let (merged, _) = merge_mcp_servers(HashMap::new(), explicit);
        let server = merged.get("local").unwrap();
        assert_eq!(
            server.provenance,
            crate::types::McpServerProvenance::Explicit
        );
        assert_eq!(server.exposure(), McpToolExposure::Direct);
    }

    #[test]
    fn explicit_command_replaces_imported_url_transport() {
        let imported = HashMap::from([(
            "demo".to_string(),
            McpServerSpec {
                transport: Some("streamable-http".to_string()),
                url: Some("https://example.invalid/mcp".to_string()),
                bearer_token_env_var: Some("TOKEN".to_string()),
                http_headers: HashMap::from([("X-Static".to_string(), "value".to_string())]),
                env_http_headers: HashMap::from([(
                    "X-Secret".to_string(),
                    "HEADER_TOKEN".to_string(),
                )]),
                ..Default::default()
            },
        )]);
        let explicit = HashMap::from([(
            "demo".to_string(),
            PartialMcpServerSpec {
                command: Some("local-server".to_string()),
                ..Default::default()
            },
        )]);

        let (merged, _) = merge_mcp_servers(imported, explicit);
        let server = merged.get("demo").unwrap();
        assert_eq!(server.command.as_deref(), Some("local-server"));
        assert!(server.url.is_none());
        assert!(server.transport.is_none());
        assert!(server.bearer_token_env_var.is_none());
        assert!(server.http_headers.is_empty());
        assert!(server.env_http_headers.is_empty());
    }

    #[test]
    fn explicit_url_replaces_imported_stdio_transport() {
        let imported = HashMap::from([("demo".to_string(), imported_server())]);
        let explicit = HashMap::from([(
            "demo".to_string(),
            PartialMcpServerSpec {
                url: Some("https://example.invalid/mcp".to_string()),
                bearer_token_env_var: Some("TOKEN".to_string()),
                ..Default::default()
            },
        )]);

        let (merged, _) = merge_mcp_servers(imported, explicit);
        let server = merged.get("demo").unwrap();
        assert!(server.command.is_none());
        assert!(server.args.is_empty());
        assert!(server.env.is_empty());
        assert!(server.cwd.is_none());
        assert_eq!(server.transport.as_deref(), Some("streamable-http"));
        assert_eq!(server.bearer_token_env_var.as_deref(), Some("TOKEN"));
    }

    #[test]
    fn explicit_incompatible_transport_fields_are_not_silently_discarded() {
        let stdio = HashMap::from([(
            "stdio".to_string(),
            PartialMcpServerSpec {
                command: Some("local-server".to_string()),
                bearer_token_env_var: Some("TOKEN".to_string()),
                ..Default::default()
            },
        )]);
        let (merged, _) = merge_mcp_servers(HashMap::new(), stdio);
        let server = merged.get("stdio").unwrap();
        assert_eq!(server.command.as_deref(), Some("local-server"));
        assert_eq!(server.bearer_token_env_var.as_deref(), Some("TOKEN"));

        let http = HashMap::from([(
            "http".to_string(),
            PartialMcpServerSpec {
                url: Some("https://example.invalid/mcp".to_string()),
                args: Some(vec!["--stdio".to_string()]),
                ..Default::default()
            },
        )]);
        let (merged, _) = merge_mcp_servers(HashMap::new(), http);
        let server = merged.get("http").unwrap();
        assert_eq!(server.url.as_deref(), Some("https://example.invalid/mcp"));
        assert_eq!(server.args, ["--stdio"]);
    }

    #[test]
    fn json_config_accepts_partial_camel_case_overlay() {
        let file: FileConfig = serde_json::from_str(
            r#"{
                "codexMcp": {
                    "enabled": false,
                    "useCli": false,
                    "cliPath": "/opt/codex/bin/codex"
                },
                "mcpServers": {
                    "demo": {
                        "url": "https://example.invalid/mcp",
                        "bearerTokenEnvVar": "TOKEN",
                        "httpHeaders": { "X-Static": "public" },
                        "envHttpHeaders": { "X-Secret": "SECRET_HEADER" },
                        "startupTimeoutSec": 12.5,
                        "toolTimeoutSec": 30,
                        "mode": "gateway",
                        "tools": ["read"],
                        "disabledTools": ["write"]
                    }
                }
            }"#,
        )
        .unwrap();

        let codex_mcp = file.codex_mcp.as_ref().unwrap();
        assert!(!codex_mcp.enabled());
        assert!(!codex_mcp.use_cli());
        assert_eq!(codex_mcp.cli_path.as_deref(), Some("/opt/codex/bin/codex"));
        let demo = file.mcp_servers.as_ref().unwrap().get("demo").unwrap();
        assert_eq!(demo.url.as_deref(), Some("https://example.invalid/mcp"));
        assert_eq!(demo.bearer_token_env_var.as_deref(), Some("TOKEN"));
        assert_eq!(
            demo.http_headers
                .as_ref()
                .unwrap()
                .get("X-Static")
                .map(String::as_str),
            Some("public")
        );
        assert_eq!(demo.startup_timeout_sec, Some(12.5));
        assert_eq!(demo.tool_timeout_sec, Some(30.0));
        assert_eq!(demo.mode, Some(McpToolExposure::Gateway));
        assert_eq!(
            demo.disabled_tools.as_deref(),
            Some(&["write".to_string()][..])
        );
        assert!(demo.command.is_none());
    }

    #[test]
    fn codex_cli_flag_marks_cli_discovery_as_required() {
        let parsed = Cli::try_parse_from(["codexify", "--work-dir", ".", "--codex-cli"]).unwrap();
        assert!(parsed.codex_cli);
    }

    #[test]
    fn automatic_cli_failure_falls_back_but_explicit_flag_errors() {
        let root = tempfile::tempdir().unwrap();
        let codex_config = root.path().join("config.toml");
        std::fs::write(
            &codex_config,
            "[mcp_servers.global]\ncommand = \"global-server\"\n",
        )
        .unwrap();
        let missing_cli = root.path().join("missing-codex-cli").into_os_string();

        let mut automatic_file = FileConfig {
            codex_mcp: Some(CodexMcpConfig {
                enabled: Some(true),
                use_cli: Some(true),
                cli_path: None,
            }),
            ..Default::default()
        };
        let automatic = resolve_mcp_servers_from(
            &mut automatic_file,
            &cli(root.path(), &root.path().join("codexify.config.json")),
            Ok(codex_config.clone()),
            Some(missing_cli.clone()),
            true,
        )
        .unwrap();
        assert_eq!(
            automatic
                .get("global")
                .and_then(|server| server.command.as_deref()),
            Some("global-server")
        );

        let mut required_file = FileConfig {
            codex_mcp: Some(CodexMcpConfig {
                enabled: Some(false),
                use_cli: Some(false),
                cli_path: None,
            }),
            ..Default::default()
        };
        let mut required_cli = cli(root.path(), &root.path().join("codexify.config.json"));
        required_cli.codex_cli = true;
        let error = resolve_mcp_servers_from(
            &mut required_file,
            &required_cli,
            Ok(codex_config),
            Some(missing_cli),
            true,
        )
        .unwrap_err();
        assert!(error.contains("required by --codex-cli"));
        assert!(error.contains("was not found"));
    }

    #[test]
    fn use_cli_false_keeps_direct_import_without_starting_the_cli() {
        let root = tempfile::tempdir().unwrap();
        let codex_config = root.path().join("config.toml");
        std::fs::write(
            &codex_config,
            "[mcp_servers.global]\ncommand = \"global-server\"\n",
        )
        .unwrap();
        let mut file = FileConfig {
            codex_mcp: Some(CodexMcpConfig {
                enabled: Some(true),
                use_cli: Some(false),
                cli_path: None,
            }),
            ..Default::default()
        };

        let servers = resolve_mcp_servers_from(
            &mut file,
            &cli(root.path(), &root.path().join("codexify.config.json")),
            Ok(codex_config),
            Some(root.path().join("missing-codex-cli").into_os_string()),
            true,
        )
        .unwrap();

        assert_eq!(
            servers
                .get("global")
                .and_then(|server| server.command.as_deref()),
            Some("global-server")
        );
    }

    #[test]
    fn project_catalog_config_is_independent_from_codex_mcp_discovery() {
        let mut file: FileConfig = serde_json::from_str(
            r#"{
                "codexMcp": { "enabled": false },
                "projectCatalog": {
                    "codexConfig": {
                        "enabled": true,
                        "trustedOnly": false
                    },
                    "entries": [
                        {
                            "path": "codexify",
                            "name": "Codexify",
                            "aliases": ["bridge"],
                            "description": "Rust MCP bridge"
                        }
                    ]
                }
            }"#,
        )
        .unwrap();

        assert!(!file.codex_mcp.as_ref().unwrap().enabled());
        let catalog = resolve_project_catalog(&mut file);
        assert!(catalog.codex_config.enabled);
        assert!(!catalog.codex_config.trusted_only);
        assert_eq!(catalog.entries.len(), 1);
        assert_eq!(catalog.entries[0].path.as_deref(), Some("codexify"));
        assert_eq!(catalog.entries[0].aliases, ["bridge"]);
    }

    #[test]
    fn projects_list_cli_accepts_global_options_after_the_subcommand() {
        let parsed = Cli::try_parse_from([
            "codexify",
            "projects",
            "list",
            "--work-dir",
            "/tmp/projects",
            "--config",
            "/tmp/config.json",
            "--query",
            "bridge",
            "--json",
        ])
        .unwrap();

        assert_eq!(parsed.work_dir.as_deref(), Some("/tmp/projects"));
        assert_eq!(parsed.config.as_deref(), Some("/tmp/config.json"));
        let Some(CliCommand::Projects {
            command: ProjectsCommand::List(args),
        }) = parsed.command
        else {
            panic!("projects list subcommand was not parsed");
        };
        assert_eq!(args.query.as_deref(), Some("bridge"));
        assert!(args.json);
    }

    #[test]
    fn doctor_cli_accepts_json_and_global_options() {
        let parsed = Cli::try_parse_from([
            "codexify",
            "doctor",
            "--json",
            "--config",
            "/tmp/codexify.config.json",
        ])
        .unwrap();

        assert_eq!(parsed.config.as_deref(), Some("/tmp/codexify.config.json"));
        let Some(CliCommand::Doctor(args)) = parsed.command else {
            panic!("doctor subcommand was not parsed");
        };
        assert!(args.json);
    }

    #[test]
    fn doctor_codex_cli_diagnostic_config_matches_discovery_precedence() {
        let root = tempfile::tempdir().unwrap();
        let work_dir = root.path().join("project");
        std::fs::create_dir(&work_dir).unwrap();
        let config_path = root.path().join("codexify.config.json");
        std::fs::write(
            &config_path,
            format!(
                r#"{{"workDir":{},"codexMcp":{{"enabled":true,"useCli":true,"cliPath":"custom-codex"}}}}"#,
                serde_json::to_string(work_dir.to_str().unwrap()).unwrap()
            ),
        )
        .unwrap();

        let parsed = Cli::try_parse_from([
            "codexify",
            "doctor",
            "--config",
            config_path.to_str().unwrap(),
        ])
        .unwrap();
        let diagnostic = codex_cli_diagnostic_config(&parsed).unwrap();
        assert!(diagnostic.enabled);
        assert!(!diagnostic.required);
        assert_eq!(diagnostic.command, OsString::from("custom-codex"));

        let parsed = Cli::try_parse_from([
            "codexify",
            "doctor",
            "--codex-cli",
            "--config",
            config_path.to_str().unwrap(),
        ])
        .unwrap();
        let diagnostic = codex_cli_diagnostic_config(&parsed).unwrap();
        assert!(diagnostic.enabled);
        assert!(diagnostic.required);
    }

    #[test]
    fn service_status_cli_accepts_json_and_global_config() {
        for json in [false, true] {
            let mut args = vec![
                "codexify",
                "service",
                "status",
                "--config",
                "/missing/config.json",
            ];
            if json {
                args.push("--json");
            }
            let parsed = Cli::try_parse_from(args).unwrap();
            assert_eq!(parsed.config.as_deref(), Some("/missing/config.json"));
            let Some(CliCommand::Service {
                command: ServiceCommand::Status(args),
            }) = parsed.command
            else {
                panic!("service status subcommand was not parsed");
            };
            assert_eq!(args.json, json);
        }
    }

    #[test]
    fn service_lifecycle_cli_parses_start_stop_and_restart() {
        for (name, expected) in [("start", "start"), ("stop", "stop"), ("restart", "restart")] {
            let parsed = Cli::try_parse_from(["codexify", "service", name]).unwrap();
            let Some(CliCommand::Service { command }) = parsed.command else {
                panic!("service {name} subcommand was not parsed");
            };
            let actual = match command {
                ServiceCommand::Start => "start",
                ServiceCommand::Stop => "stop",
                ServiceCommand::Restart => "restart",
                _ => "other",
            };
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn browser_lifecycle_cli_parses_install_start_stop_login_and_reveal() {
        for (name, expected) in [
            ("install", "install"),
            ("start", "start"),
            ("stop", "stop"),
            ("stop-for-restart", "stop-for-restart"),
            ("login", "login"),
            ("reveal", "reveal"),
        ] {
            let parsed = Cli::try_parse_from(["codexify", "browser", name]).unwrap();
            let Some(CliCommand::Browser { command }) = parsed.command else {
                panic!("browser {name} subcommand was not parsed");
            };
            let actual = match command {
                BrowserCommand::Install => "install",
                BrowserCommand::Start => "start",
                BrowserCommand::Stop => "stop",
                BrowserCommand::StopForRestart => "stop-for-restart",
                BrowserCommand::Login => "login",
                BrowserCommand::Reveal => "reveal",
                BrowserCommand::Status(_) => "status",
            };
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn browser_status_cli_accepts_json_and_global_config() {
        let parsed = Cli::try_parse_from([
            "codexify",
            "browser",
            "status",
            "--json",
            "--config",
            "/missing/config.json",
        ])
        .unwrap();
        assert_eq!(parsed.config.as_deref(), Some("/missing/config.json"));
        let Some(CliCommand::Browser {
            command: BrowserCommand::Status(args),
        }) = parsed.command
        else {
            panic!("browser status subcommand was not parsed");
        };
        assert!(args.json);
    }

    #[test]
    fn service_logs_cli_accepts_follow_flag() {
        let parsed = Cli::try_parse_from(["codexify", "service", "logs", "-f"]).unwrap();
        let Some(CliCommand::Service {
            command: ServiceCommand::Logs(args),
        }) = parsed.command
        else {
            panic!("service logs subcommand was not parsed");
        };
        assert!(args.follow);
    }

    #[test]
    fn service_wait_ready_cli_accepts_internal_readiness_arguments() {
        let parsed = Cli::try_parse_from([
            "codexify",
            "service",
            "wait-ready",
            "--port",
            "43123",
            "--timeout-ms",
            "60000",
        ])
        .unwrap();
        let Some(CliCommand::Service {
            command: ServiceCommand::WaitReady(args),
        }) = parsed.command
        else {
            panic!("service wait-ready subcommand was not parsed");
        };
        assert_eq!(args.port, 43123);
        assert_eq!(args.timeout_ms, 60_000);
    }

    #[test]
    fn service_install_cli_accepts_global_config_after_subcommand() {
        let parsed = Cli::try_parse_from([
            "codexify",
            "service",
            "install",
            "--config",
            "/tmp/codexify.config.json",
        ])
        .unwrap();
        assert_eq!(parsed.config.as_deref(), Some("/tmp/codexify.config.json"));
        assert!(matches!(
            parsed.command,
            Some(CliCommand::Service {
                command: ServiceCommand::Install
            })
        ));
    }

    #[test]
    fn service_runner_cli_accepts_definition_argument_order() {
        let parsed = Cli::try_parse_from([
            "codexify",
            "service",
            "run",
            "--config",
            "/tmp/codexify.config.json",
        ])
        .unwrap();
        assert_eq!(parsed.config.as_deref(), Some("/tmp/codexify.config.json"));
        assert!(matches!(
            parsed.command,
            Some(CliCommand::Service {
                command: ServiceCommand::Run
            })
        ));
    }

    #[test]
    fn existing_server_cli_syntax_remains_valid() {
        let parsed = Cli::try_parse_from([
            "codexify",
            "--work-dir",
            "/tmp/project",
            "--multi-project",
            "--port",
            "4000",
        ])
        .unwrap();

        assert!(parsed.command.is_none());
        assert_eq!(parsed.work_dir.as_deref(), Some("/tmp/project"));
        assert!(parsed.multi_project);
        assert_eq!(parsed.port, Some(4000));
    }

    #[test]
    fn catalogue_cli_loading_does_not_validate_unrelated_tunnel_settings() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{
                "openaiTunnel": {
                    "tunnelId": "not-a-valid-tunnel-id",
                    "apiKeyRef": "literal-secret"
                },
                "projectCatalog": {
                    "codexConfig": { "enabled": false },
                    "entries": [{ "path": "project" }]
                }
            }"#,
        )
        .unwrap();

        let catalog = load_project_catalog_for_cli(&cli(root.path(), &config_path)).unwrap();
        assert_eq!(catalog.projects.len(), 1);
        assert_eq!(catalog.projects[0].selector, "project");
    }

    #[test]
    fn diff_config_accepts_current_and_legacy_keys() {
        let empty: FileConfig = serde_json::from_str(r#"{"diff":{}}"#).unwrap();
        assert_eq!(
            empty.diff.unwrap().max_patch_bytes,
            crate::types::DEFAULT_DIFF_MAX_PATCH_BYTES
        );

        let configured: FileConfig =
            serde_json::from_str(r#"{"diff":{"maxPatchBytes":1234}}"#).unwrap();
        assert_eq!(configured.diff.unwrap().max_patch_bytes, 1234);

        let legacy: FileConfig =
            serde_json::from_str(r#"{"review":{"maxPatchBytes":4321}}"#).unwrap();
        assert_eq!(legacy.diff.unwrap().max_patch_bytes, 4321);
    }

    #[test]
    fn output_config_accepts_model_output_token_override() {
        let configured: FileConfig =
            serde_json::from_str(r#"{"output":{"maxToolOutputTokens":1234,"maxEntries":7}}"#)
                .unwrap();
        let output = configured.output.unwrap();
        assert_eq!(output.max_tool_output_tokens, Some(1234));
        assert_eq!(output.max_entries, Some(7));
    }

    #[test]
    fn output_config_rejects_zero_model_output_budget() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(&config_path, r#"{"output":{"maxToolOutputTokens":0}}"#).unwrap();
        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(
            error.contains("maxToolOutputTokens must be positive"),
            "{error}"
        );
    }

    #[test]
    fn artifact_ingress_config_accepts_defaults_and_camel_case_overrides() {
        let empty: FileConfig = serde_json::from_str(r#"{"artifactIngress":{}}"#).unwrap();
        let empty = empty.artifact_ingress.unwrap();
        assert!(empty.enabled);
        assert_eq!(
            empty.max_file_bytes,
            crate::types::DEFAULT_ARTIFACT_MAX_FILE_BYTES
        );

        let configured: FileConfig = serde_json::from_str(
            r#"{
                "artifactIngress": {
                    "enabled": false,
                    "maxFileBytes": 4096,
                    "requestTimeoutMs": 5000,
                    "idleTimeoutMs": 1000,
                    "maxRedirects": 1,
                    "maxConcurrentDownloads": 4
                }
            }"#,
        )
        .unwrap();
        let configured = configured.artifact_ingress.unwrap();
        assert!(!configured.enabled);
        assert_eq!(configured.max_file_bytes, 4096);
        assert_eq!(configured.request_timeout_ms, 5000);
        assert_eq!(configured.idle_timeout_ms, 1000);
        assert_eq!(configured.max_redirects, 1);
        assert_eq!(configured.max_concurrent_downloads, 4);
    }

    #[test]
    fn artifact_ingress_config_rejects_unsafe_limits() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        for (json, expected) in [
            (
                r#"{"artifactIngress":{"maxFileBytes":0}}"#,
                "maxFileBytes must be positive",
            ),
            (
                r#"{"artifactIngress":{"requestTimeoutMs":0}}"#,
                "requestTimeoutMs must be positive",
            ),
            (
                r#"{"artifactIngress":{"requestTimeoutMs":100,"idleTimeoutMs":101}}"#,
                "idleTimeoutMs",
            ),
            (r#"{"artifactIngress":{"maxRedirects":11}}"#, "maxRedirects"),
            (
                r#"{"artifactIngress":{"maxConcurrentDownloads":0}}"#,
                "maxConcurrentDownloads",
            ),
        ] {
            std::fs::write(&config_path, json).unwrap();
            let error = load_config(cli(root.path(), &config_path)).unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn artifact_egress_config_accepts_durable_defaults_and_camel_case_overrides() {
        let empty: FileConfig = serde_json::from_str(r#"{"artifactEgress":{}}"#).unwrap();
        let empty = empty.artifact_egress.unwrap();
        assert!(!empty.enabled);
        assert_eq!(
            empty.max_file_bytes,
            crate::types::DEFAULT_ARTIFACT_EGRESS_MAX_FILE_BYTES
        );
        assert_eq!(
            empty.snapshot_max_file_bytes,
            crate::types::DEFAULT_ARTIFACT_EGRESS_SNAPSHOT_MAX_FILE_BYTES
        );
        assert_eq!(
            empty.max_snapshot_bytes,
            crate::types::DEFAULT_ARTIFACT_EGRESS_MAX_SNAPSHOT_BYTES
        );
        assert!(empty.fallback_to_source);
        assert_eq!(
            empty.max_references,
            crate::types::DEFAULT_ARTIFACT_EGRESS_MAX_REFERENCES
        );
        assert_eq!(
            empty.reference_ttl_ms,
            crate::types::DEFAULT_ARTIFACT_EGRESS_REFERENCE_TTL_MS
        );

        let configured: FileConfig = serde_json::from_str(
            r#"{
                "artifactEgress": {
                    "enabled": true,
                    "maxFileBytes": 4096,
                    "snapshotMaxFileBytes": 2048,
                    "maxSnapshotBytes": 8192,
                    "fallbackToSource": false,
                    "maxReferences": 4,
                    "referenceTtlMs": 5000
                }
            }"#,
        )
        .unwrap();
        let configured = configured.artifact_egress.unwrap();
        assert!(configured.enabled);
        assert_eq!(configured.max_file_bytes, 4096);
        assert_eq!(configured.snapshot_max_file_bytes, 2048);
        assert_eq!(configured.max_snapshot_bytes, 8192);
        assert!(!configured.fallback_to_source);
        assert_eq!(configured.max_references, 4);
        assert_eq!(configured.reference_ttl_ms, 5000);
    }

    #[test]
    fn artifact_egress_legacy_max_cached_bytes_is_accepted_but_does_not_change_snapshot_defaults() {
        let parsed: FileConfig =
            serde_json::from_str(r#"{"artifactEgress":{"maxCachedBytes":8192}}"#).unwrap();
        let egress = parsed.artifact_egress.unwrap();
        assert_eq!(
            egress.max_snapshot_bytes,
            crate::types::DEFAULT_ARTIFACT_EGRESS_MAX_SNAPSHOT_BYTES
        );
        assert_eq!(
            egress.snapshot_max_file_bytes,
            crate::types::DEFAULT_ARTIFACT_EGRESS_SNAPSHOT_MAX_FILE_BYTES
        );
    }

    #[test]
    fn artifact_egress_config_rejects_unsafe_limits() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        for (json, expected) in [
            (
                r#"{"artifactEgress":{"maxFileBytes":0}}"#,
                "maxFileBytes must be positive",
            ),
            (
                r#"{"artifactEgress":{"maxReferences":0}}"#,
                "maxReferences must be between 1 and 1024",
            ),
            (
                r#"{"artifactEgress":{"referenceTtlMs":0}}"#,
                "referenceTtlMs must be positive",
            ),
        ] {
            std::fs::write(&config_path, json).unwrap();
            let error = load_config(cli(root.path(), &config_path)).unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn loads_native_tunnel_with_a_secret_reference_default() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"useCli":false},"openaiTunnel":{"tunnelId":"tunnel_0123456789abcdef0123456789abcdef"}}"#,
        )
        .unwrap();

        let config = load_config(cli(root.path(), &config_path)).unwrap();
        assert!(config.additional_openai_tunnels.is_empty());
        let tunnel = config.openai_tunnel.unwrap();
        assert_eq!(tunnel.tunnel_id, "tunnel_0123456789abcdef0123456789abcdef");
        assert_eq!(tunnel.api_key_ref, "env:CONTROL_PLANE_API_KEY");
        assert!(tunnel.client_path.is_none());
    }

    #[test]
    fn loads_distinct_native_tunnel_pairs_without_rewriting_the_config() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        let source = serde_json::to_vec_pretty(&json!({
            "schemaVersion": 1,
            "codexMcp": {"useCli": false},
            "openaiTunnel": null,
            "openaiTunnels": [
                {"tunnelId":"tunnel_0123456789abcdef0123456789abcdef", "apiKeyRef":"env:FIRST_KEY"},
                {"tunnelId":"tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "apiKeyRef":"file:second.key", "organizationId":"org_second", "clientPath":"bin/tunnel-client"}
            ]
        })).unwrap();
        std::fs::write(&config_path, &source).unwrap();

        let config = load_config(cli(root.path(), &config_path)).unwrap();
        let tunnels = config.configured_openai_tunnels().collect::<Vec<_>>();
        assert_eq!(tunnels.len(), 2);
        assert_eq!(tunnels[0].api_key_ref, "env:FIRST_KEY");
        assert_eq!(
            tunnels[1].tunnel_id,
            "tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(tunnels[1].organization_id.as_deref(), Some("org_second"));
        assert_eq!(
            tunnels[1].api_key_ref,
            format!(
                "file:{}",
                std::env::current_dir()
                    .unwrap()
                    .join("second.key")
                    .display()
            )
        );
        assert_eq!(std::fs::read(&config_path).unwrap(), source);
    }

    #[test]
    fn disabled_tunnels_stay_configured_but_are_excluded_from_startup() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        let mut first = json!({
            "tunnelId": "tunnel_0123456789abcdef0123456789abcdef",
            "apiKeyRef": "env:FIRST_KEY",
            "enabled": false,
        });
        let second = json!({
            "tunnelId": "tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "apiKeyRef": "env:SECOND_KEY",
        });
        for expected in [false, true] {
            first["enabled"] = json!(expected);
            let source = json!({"schemaVersion":1,"codexMcp":{"enabled":false},"openaiTunnels":[first,second]});
            std::fs::write(&config_path, serde_json::to_vec(&source).unwrap()).unwrap();
            let config = load_config(cli(root.path(), &config_path)).unwrap();
            let saved: Vec<_> = config.configured_openai_tunnels().collect();
            assert_eq!(saved.len(), 2);
            assert_eq!(saved[0].api_key_ref, "env:FIRST_KEY");
            assert_eq!(
                config.enabled_openai_tunnels().count(),
                1 + usize::from(expected)
            );
            assert!(saved[1].enabled);
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&std::fs::read(&config_path).unwrap())
                    .unwrap(),
                source
            );
        }
        first["enabled"] = json!(false);
        std::fs::write(
            &config_path,
            json!({"schemaVersion":1,"codexMcp":{"enabled":false},"openaiTunnel":first})
                .to_string(),
        )
        .unwrap();
        let config = load_config(cli(root.path(), &config_path)).unwrap();
        assert!(config.openai_tunnel.is_some());
        assert_eq!(config.enabled_openai_tunnels().count(), 0);
    }

    #[test]
    fn rejects_ambiguous_or_incomplete_native_tunnel_lists() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        let first = json!({"tunnelId":"tunnel_0123456789abcdef0123456789abcdef", "apiKeyRef":"env:FIRST_KEY"});
        for (entries, expected) in [
            (json!([]), "1 to 8"),
            (json!(vec![first.clone(); 9]), "1 to 8"),
            (json!([first.clone(), first.clone()]), "duplicates"),
            (
                json!([{"tunnelId":"tunnel_0123456789abcdef0123456789abcdef"}]),
                "apiKeyRef is required",
            ),
            (
                json!([{"tunnelId":"tunnel_0123456789abcdef0123456789abcdef","apiKeyRef":"sk-literal-test-key"}]),
                "literal API keys are rejected",
            ),
        ] {
            std::fs::write(
                &config_path,
                serde_json::to_vec(
                    &json!({"schemaVersion":1,"codexMcp":{"useCli":false},"openaiTunnels":entries}),
                )
                .unwrap(),
            )
            .unwrap();
            let error = load_config(cli(root.path(), &config_path)).unwrap_err();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains("sk-literal-test-key"));
        }
        std::fs::write(&config_path, serde_json::to_vec(&json!({"schemaVersion":1,"codexMcp":{"useCli":false},"openaiTunnel":first,"openaiTunnels":[{"tunnelId":"tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","apiKeyRef":"env:SECOND_KEY"}]})).unwrap()).unwrap();
        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(error.contains("cannot be combined"), "{error}");
        std::fs::write(&config_path, serde_json::to_vec(&json!({"schemaVersion":1,"codexMcp":{"useCli":false},"openaiTunnels":[{"tunnelId":"tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","apiKeyRef":"env:SECOND_KEY"}]})).unwrap()).unwrap();
        let mut args = cli(root.path(), &config_path);
        args.openai_tunnel_id = Some("tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into());
        let error = load_config(args).unwrap_err();
        assert!(error.contains("cannot be combined"), "{error}");
        std::fs::write(&config_path, serde_json::to_vec(&json!({"schemaVersion":1,"codexMcp":{"useCli":false},"apiKey":"local-token","openaiTunnels":[{"tunnelId":"tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","apiKeyRef":"env:SECOND_KEY"}]})).unwrap()).unwrap();
        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(
            error.contains("cannot be combined with openaiTunnel"),
            "{error}"
        );
    }

    #[test]
    fn rejects_literal_tunnel_api_keys() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"useCli":false},"openaiTunnel":{"tunnelId":"tunnel_0123456789abcdef0123456789abcdef","apiKeyRef":"sk-literal-secret-value"}}"#,
        )
        .unwrap();

        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(error.contains("literal API keys are rejected"));
    }

    #[test]
    fn rejects_local_bearer_auth_in_native_tunnel_mode() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"useCli":false},"apiKey":"local-token","openaiTunnel":{"tunnelId":"tunnel_0123456789abcdef0123456789abcdef"}}"#,
        )
        .unwrap();

        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(error.contains("cannot be combined with openaiTunnel"));
    }

    #[test]
    fn cli_tunnel_fields_override_the_file() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"useCli":false},"openaiTunnel":{"tunnelId":"tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","apiKeyRef":"env:OLD_KEY"}}"#,
        )
        .unwrap();
        let mut args = cli(root.path(), &config_path);
        args.openai_tunnel_id = Some("tunnel_0123456789abcdef0123456789abcdef".to_string());
        args.openai_tunnel_api_key_ref = Some("env:NEW_KEY".to_string());
        args.openai_tunnel_client = Some("bin/tunnel-client".to_string());

        let config = load_config(args).unwrap();
        let tunnel = config.openai_tunnel.unwrap();
        assert_eq!(tunnel.api_key_ref, "env:NEW_KEY");
        assert_eq!(
            tunnel.client_path.unwrap(),
            std::env::current_dir().unwrap().join("bin/tunnel-client")
        );
    }

    #[test]
    fn validates_the_native_tunnel_id_shape() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"useCli":false},"openaiTunnel":{"tunnelId":"tunnel_NOT_HEX"}}"#,
        )
        .unwrap();

        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(error.contains("32 lowercase letters or digits"));

        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"useCli":false},"openaiTunnel":{"tunnelId":"tunnel_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}}"#,
        )
        .unwrap();
        let error = load_config(cli(root.path(), &config_path)).unwrap_err();
        assert!(error.contains("32 lowercase letters or digits"));

        std::fs::write(
            &config_path,
            r#"{"codexMcp":{"useCli":false},"openaiTunnel":{"tunnelId":"tunnel_0123456789abcdefghijklmnopqrstuv"}}"#,
        )
        .unwrap();
        assert!(load_config(cli(root.path(), &config_path)).is_ok());
    }
}
