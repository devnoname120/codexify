# Codexify technical reference

Configuration, command-line options, tool contracts, and deployment details.
For a first setup, start with the [README](../README.md#get-started) or the
[user guide](https://github.com/devnoname120/codexify/wiki).

## Contents

- [Architecture](#architecture) and [setup options](#quick-start)
- [CLI](#cli), [background service](#background-service), and [self-update](#self-update)
- [Tools](#tools) and [configuration](#config-file)
- [Diagnostics and logging](#diagnostics-tool-payloads-and-audit-logging)
- [File import](#native-host-file-ingress) and [file export](#native-host-file-egress)
- [Multiple projects](#multi-project-mode) and [diffs](#diff-checkpoints-and-chatgpt-ui)
- [Saved context](#context-and-memory), [agent instructions](#acting-as-a-codex-agent), and [shells](#shells-and-the-host)
- [Optional Markdown chat](#markdown-chat)
- [Project conventions](#agentsmd) and [skills](#skills)
- [Bridging MCP servers](#bridging-other-mcp-servers)
- [ChatGPT connection](#connecting-to-chatgpt), [host allowlist](#host-allowlist), and [security](#security)
- [Development commands](#dev-commands)

## Architecture

```mermaid
flowchart LR
    ChatGPT["ChatGPT Web\n6 Astra Pro"]
    OpenAITunnel["OpenAI Secure MCP Tunnel"]
    TunnelClient["Official OpenAI\ntunnel-client-runtime"]
    Server["Codexify\nMCP Bridge\n127.0.0.1:3000"]
    Tools["Tool Registry"]

    FS["read_file\nwrite_file\nlist_directory\ntree"]
    Ingress["import_host_file"]
    Egress["export_host_file"]
    Search["glob\ngrep"]
    Git["git_status\nshow_diff\ngit_push\ngit_commit\ngit_log"]
    Edit["apply_patch"]
    Exec["exec_command\nwrite_stdin"]
    Agent["view_image\nupdate_plan\nclock_curr_time\nclock_sleep"]
    Env["get_agent_brief\nget_environment\nget_project_doc"]
    Mem["remember\nrecall"]
    Skills["skills_list\nskills_read"]
    ListProjects["list_projects"]
    SetRoot["set_project_root"]
    Bridge["MCP aggregator\n(bridge.rs)"]
    WorkDir[("Active workspace root\nproject, worktree,\nor scratch")]
    HostFiles[("ChatGPT attachments\nand generated files")]
    ArtifactCache[("Bounded immutable\nfile snapshots")]
    State[("~/.codexify\nmemory (per active root)")]
    Bindings[("~/.codexify\nconversation-projects")]
    Scratch[("~/.codexify/scratch\nprivate conversation workspace")]
    Worktree[("Managed Git worktree\nper-conversation checkout,\nswept on startup")]
    ExecSessions[("Conversation exec sessions\n(in memory, idle-reaped)")]
    DiffRefs[("Git refs/codexify/diff\nproject-open + last-diff")]
    DiffUI["MCP App diff card\nui://codexify/diff/v5/mcp-app.html"]
    SkillDirs[(".agents/skills\n.codex/skills\n.claude/skills (opt-in)")]
    CodexCfg[("$CODEX_HOME\nconfig.toml")]
    CodexCli["optional Codex CLI\nmcp list/get --json"]
    Upstream[("Upstream MCP servers\nstdio / Streamable HTTP")]

    ChatGPT <-->|"connector calls"| OpenAITunnel
    TunnelClient <-->|"outbound HTTPS"| OpenAITunnel
    TunnelClient <-->|"loopback HTTP\n/mcp"| Server
    Server -- "Streamable HTTP\n(MCP Protocol)" --> Tools

    Tools --> FS
    Tools --> Ingress
    Tools --> Egress
    Tools --> Search
    Tools --> Git
    Tools --> Edit
    Tools --> Exec
    Tools --> Agent
    Tools --> Env
    Tools --> Mem
    Tools --> Skills
    Tools -.->|"multi-project mode"| ListProjects
    Tools -.->|"multi-project mode"| SetRoot
    Tools --> Bridge

    FS --> WorkDir
    HostFiles --> Ingress
    Ingress --> WorkDir
    WorkDir --> Egress
    Egress --> ArtifactCache
    Server <-->|"resource_link / resources/read"| ArtifactCache
    Search --> WorkDir
    Shell --> WorkDir
    Edit --> WorkDir
    Exec --> WorkDir
    Agent --> WorkDir
    Env --> WorkDir
    Mem --> State
    Skills --> SkillDirs
    ListProjects -.->|"selector"| SetRoot
    SetRoot --> Bindings
    SetRoot -.->|"withoutProject"| Scratch
    Scratch -.->|"active root"| WorkDir
    SetRoot -.->|"worktree mode"| Worktree
    Worktree -.->|"active checkout"| WorkDir
    Exec --> ExecSessions
    Git --> DiffRefs
    Git -.-> DiffUI
    SetRoot -.->|"selects"| WorkDir
    CodexCfg -.->|"project candidates"| ListProjects
    CodexCfg -.->|"auto-import"| Bridge
    CodexCli -.->|"plugin/effective MCPs"| Bridge
    Bridge --> Upstream
```

Dotted edges are conditional: `list_projects` and `set_project_root` appear only in [multi-project mode](#multi-project-mode). The first discovers selectable candidates from Codex's project trust table plus optional local metadata; the second binds this conversation to a project, managed Git worktree, or private scratch workspace. Independently, the aggregator [auto-imports](#automatic-discovery-from-codex) compatible stdio and Streamable HTTP MCP servers directly from Codex's `config.toml`, then uses the Codex CLI when available to add plugin-provided servers before applying any `codexify.config.json` overlays.

## Quick start

### Install the latest release

Linux and macOS:

```bash
curl -qfsSL https://codexify.dev/install.sh | sh
```

Windows PowerShell:

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://codexify.dev/install.ps1 | iex"
```

The installer downloads the latest release archive, verifies it against the
published SHA-256 checksums, and replaces the executable under
`~/.codexify/bin`. On Unix it adds that directory to every recognized existing
shell profile and creates the active shell's profile when needed. On Windows it
updates the persistent user `PATH`. The macOS installer removes the executable's
`com.apple.quarantine` attribute after installation. The selected config is
`CODEXIFY_CONFIG` when set, otherwise `~/.codexify/codexify.config.json`. If that
file already exists and passes the same validation used by server startup, the
installer installs or refreshes the per-user background service. Missing or
startup-invalid configs deliberately defer service setup until the selected
configuration is valid; the installer's next step directs the user to quickstart.
Set `CODEXIFY_SKIP_SERVICE=1` in the installer process to skip service handling
even when a valid config exists.

The final `Restart your terminal, then run: codexify quickstart` block is separated
from the installation receipt by a blank line and displayed in green, with bold
ANSI emphasis on capable POSIX terminals. Redirected output and `NO_COLOR` remain
plain; the POSIX installer also honors `CLICOLOR_FORCE` for deterministic terminal
testing.

### Migrating a Codex Free installation

`codexify migrate-legacy-install` imports the legacy configuration and private
state from `~/.codex-free`. It preserves `workDir`, translates the old `review`
section to `diff`, and keeps existing Codexify settings when values conflict.
Every candidate configuration passes the same startup loader as
`codexify config validate` before the destination is replaced or legacy data is
removed. Validation is not based on a separate, frozen copy of the config schema.

Some legacy installations supplied their access root only on the command line.
That path cannot be recovered from the old JSON. Migration then leaves the
original configurations and legacy state intact instead of producing an invalid
config or guessing a broader root. Supply the original project or access root:

```sh
codexify migrate-legacy-install --work-dir /absolute/path/to/project-or-access-root
```

An explicit `--work-dir` is resolved to an absolute directory and overrides the
stored value for this migration. Other invalid candidate settings must be
corrected before retrying. The installer still defers service setup when no
valid configuration is available.

### macOS release signing and notarization

The Intel and Apple-silicon release executables are signed after linking with a
Developer ID Application certificate from team `4HN6WUZ995`, identifier
`dev.codexify`, hardened runtime, and an Apple secure timestamp. No recipient Mac
registration or provisioning profile is required. The first transition from an
older ad-hoc build may prompt once more for removable-volume or other macOS
privacy access; subsequent releases preserve the same designated identity.

Tagged builds upload all final assets to a draft GitHub release. A macOS staging
job submits both signed binaries to Apple with `notarytool --no-wait` and exits,
so Apple's processing time consumes no idle GitHub runner. Apple calls a bounded
Cloudflare Worker that sends only a `repository_dispatch` wake-up. The Worker is
not trusted with Apple credentials or release state.

A short macOS finalizer independently queries both Apple submission IDs. Pending
submissions leave the draft unchanged; rejected submissions leave diagnostic logs
on the private draft; two accepted submissions trigger signature, identifier,
Team ID, asset-hash, and checksum revalidation before that exact draft is
published. A manual finalizer dispatch is the fallback for a lost callback.

Normal installation, Doctor, setup update checks, and self-update resolve only
GitHub's latest published stable release. Draft and prerelease metadata is also
rejected explicitly by the Rust updater and PowerShell installer. Therefore a
staged draft cannot be offered or installed before notarization completes.

### Interactive setup (recommended for a first install)

Run the guided setup from an installed binary:

```bash
codexify quickstart
```

Or run it directly from a source checkout:

```bash
cargo run --release -- quickstart
```

The wizard asks for a **Projects access root**. Every conversation selects its
own workspace below this root; there is no single-project mode. The remaining steps create an OpenAI Secure MCP
Tunnel, prompt directly for the tunnel ID and hidden runtime API key, and create
the matching ChatGPT developer-mode connector. The suggested tunnel and connector
name is `Codexify`; existing configurations are not renamed. Advanced policies,
including optional per-conversation authorization, are configured manually rather
than presented during first-run onboarding. The relevant OpenAI and ChatGPT links
are printed together with the exact connection values to use.

The runtime key is entered without terminal echo and stored in a dedicated
per-tunnel file under `~/.codexify/openai-tunnel/credentials/`. On Unix, the
wizard restricts the credential directory and file to the current user.
The wizard writes `~/.codexify/codexify.config.json` by default; that file receives
the absolute `workDir`, a `file:` reference to the runtime key, and the selected
project mode; unrelated JSON settings are preserved. When the background service
is installed, quickstart updates its definition and restarts it with this config.
Otherwise, the wizard first offers to install and start the background service;
declining that retains the foreground-server option. Human-facing prompts,
headings, paths, warnings, and completion messages use adaptive terminal colors.

`instanceName` is an optional installation display title for MCP clients. It is
unset by default: missing, null, and whitespace-only values leave `serverInfo.title`
absent and preserve the existing client appearance. A nonblank value such as
`"Workstation"` supplies only that title; `serverInfo.name` remains `codexify`.
Names may contain up to 128 characters, with no control characters. Set it through
General in global settings or `codexify config set instanceName Workstation`, then
restart. This is separate from the ChatGPT connector name; quickstart does not
populate or overwrite it.

Workspace selection is independent of agent chat. With `uiWidgets=true`, `setup`
and its app-only project listing, selection, and switch actions remain available
when `agentChat.enabled=false`. This does not enable agent-chat tools, including its attachment, goal,
and progress-journal tools. Conversation setup authorization still applies when
`conversationAuthToken` is configured.

When an existing config already contains `conversationAuthToken`, quickstart
preserves it, restricts the config file to the current user on Unix, and prints the
one-line instruction required to authorize a chat. It does not offer to enable or
rotate this advanced feature. Keep a token-bearing config out of
version control and do not share it.

Set `CODEXIFY_CONFIG=/path/to/codexify.config.json` or use
`codexify quickstart --config /path/to/codexify.config.json` to update a different
config file. `--work-dir /path/to/project` changes the directory initially shown
by the wizard.

There is no intermediate “press Enter when ready” gate between the tunnel setup
instructions and credential entry: paste the tunnel ID at its prompt, then paste
the runtime API key at the hidden-input prompt.

### Manual native OpenAI tunnel setup

1. Create or obtain a tunnel ID in [OpenAI Platform tunnel settings](https://platform.openai.com/settings/organization/tunnels).
2. Create a restricted [runtime API key](https://platform.openai.com/settings/organization/api-keys) whose principal has Tunnels **Read** + **Use** for that tunnel. Keep tunnel-management/admin credentials separate.
3. Add the tunnel to `~/.codexify/codexify.config.json`:

   ```json
   {
     "workDir": "/absolute/path/to/your/project",
     "openaiTunnel": {
       "tunnelId": "tunnel_0123456789abcdef0123456789abcdef",
       "apiKeyRef": "env:CONTROL_PLANE_API_KEY"
     }
   }
   ```

4. Put the runtime key in the referenced environment variable and start Codexify:

   ```bash
   export CONTROL_PLANE_API_KEY='...'
   cargo run --release -- --work-dir /path/to/your/project
   ```

To connect the same service to multiple ChatGPT accounts, use `openaiTunnels`
instead of `openaiTunnel`, with a separate tunnel and matching restricted runtime
key for each account:

```json
{
  "openaiTunnels": [
    {
      "tunnelId": "tunnel_0123456789abcdef0123456789abcdef",
      "apiKeyRef": "env:FIRST_TUNNEL_API_KEY"
    },
    {
      "tunnelId": "tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "apiKeyRef": "env:SECOND_TUNNEL_API_KEY"
    }
  ]
}
```

Set both referenced keys in the service environment (or use separate private
`file:/absolute/path` references), then configure a ChatGPT connector in each
account using its own tunnel. The list must contain 1–8 distinct tunnel IDs;
each entry requires `tunnelId` and `apiKeyRef` and can also have its own
`clientPath` and `organizationId`. `openaiTunnel` and `openaiTunnels` are
mutually exclusive, and `--openai-tunnel-*` overrides apply only to the legacy
single-tunnel form. Existing single-tunnel configs need no migration or rewrite.
Each entry, including `openaiTunnel`, defaults to enabled. To keep a tunnel
saved without connecting it, uncheck it under **Settings → Connections** or set
`"enabled": false` in its JSON object, then restart Codexify. Re-enable it the
same way. The tunnel ID and credential reference stay saved.

Use the optional name field in **Settings → Connections** to label a saved
tunnel. You can also set `"name": "Work"` in the tunnel's JSON object. Names
change the Settings display immediately and leave the tunnel connection intact.

All connected accounts share this server's tools, project access, and chat
storage; the tunnels are not an account-isolation boundary. One unhealthy tunnel
is retried independently while healthy tunnels keep working. `/health` is ready
when at least one enabled tunnel is ready. When all saved tunnels are disabled,
the local service is ready and the MCP listener remains authenticated and bound
to loopback.
In list mode, `/health` also reports `tunnelsReady` and `tunnelsConfigured`
for enabled tunnels so partial availability is visible without inspecting logs.
Service logs label
individual tunnel clients `#1`, `#2`, and so on in configuration order without
printing their IDs or credentials. Each client has its own bounded restart
breaker; if one exhausts it, restart the service after fixing that entry while
other healthy clients remain available in the meantime.

On first use, Codexify downloads the pinned runtime-only build of OpenAI's official [`tunnel-client`](https://github.com/openai/tunnel-client), verifies the archive against the per-platform SHA-256 embedded in this Codexify build, and installs it under `~/.codexify/openai-tunnel/`. Codexify reports ready only after the runtime's `/readyz` check succeeds and its metrics show a successful control-plane poll. The runtime-only binary exposes loopback `/healthz`, `/readyz`, and `/metrics` endpoints; it intentionally does not include the full client's admin UI.

To use a preinstalled official client, set `openaiTunnel.clientPath`, set
`openaiTunnels[].clientPath` for each relevant entry, or pass
`--openai-tunnel-client /path/to/tunnel-client-runtime` in single-tunnel mode.
Codexify checks the binary's version surface and required flags before starting it.

### Local endpoint or externally managed tunnel

```bash
cargo run --release -- --work-dir /path/to/your/project
```

Without `openaiTunnel` or `openaiTunnels`, the server listens on `0.0.0.0:3000`, serves MCP at `/mcp`, and serves `/health`. This mode is intended for local clients or an explicitly configured reverse proxy/tunnel. Do not publish it without authentication and network-level access controls.

To reuse one server across several independent projects, point it at their common parent and enable multi-project mode:

```bash
cargo run --release -- --work-dir /path/to/projects --multi-project
```

Here `--work-dir` is an **access root**, not the active project. In ChatGPT, call `set_project_root` directly when the exact relative/absolute path, an HTTPS/SSH Git repository URL with or without `.git`, or a supported GitHub repository, branch, pull-request, or commit URL is known. Repository URLs reuse an unambiguous matching checkout already below the access root, or run `git clone` in the configured project clone directory before binding. GitHub branch, PR, and commit URLs select their exact targets without switching an unrelated source checkout. When per-conversation setup is enabled and the intended project is ambiguous, the setup card loads `list_projects` into a searchable chooser and keeps **Chat without a project** above the search and results; that choice creates a private scratch workspace outside the access root. Codexify keys the resulting project or scratch binding from ChatGPT's `_meta["openai/session"]` conversation identifier and persists it outside the repository, so later turns in the same chat recover the active workspace after an MCP reconnect or Codexify restart. A new chat starts unselected. An existing chat can reopen selection through the explicit **Switch to another project** action in the setup widget. Clients that do not provide `openai/session` fall back to a one-time MCP transport-session binding. The binding is forgotten when the transport ends, but its scratch directory and files remain on disk.

### Optional per-conversation authorization

Set a high-entropy authentication token manually in the config. The token itself,
not a digest of another secret, must look like a SHA-256 value: exactly 64
lowercase hexadecimal characters. For example:

```bash
python -c 'import secrets; print(secrets.token_hex(32))'
```

```json
{
  "conversationAuthToken": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
}
```

When this key is present, Codexify rejects every ordinary tool call until the
current chat presents that exact token once. A successful check authorizes only
the stable ChatGPT conversation that made the call. The project-aware
initialization brief is withheld until authorization succeeds; the gate response
then directs the client to load it with `get_agent_brief`. The same successful
`setup` result includes the current project/scratch state, running Codexify
version, a bounded latest-release check, and connector-schema freshness data, so
the model does not need follow-up status calls.

The MCP wire surface deliberately calls this authorization tool `setup` and its
token parameter `ref`. ChatGPT can otherwise falsely classify a token-looking
connector call as an unsafe secret leak and refuse to make the call. Keeping the
actual token in a SHA-256-shaped format and using the innocuous `setup(ref)` names
avoids that false positive. `ref` is the authentication token, remains secret,
and is submitted verbatim; no digest transformation is applied.

The advertised `setup` description contains a connector version marker and its
schema includes an optional `connectorVersion` echo field. A current connector
copies that marker into the call. After a Codexify upgrade, ChatGPT may still call
the cached older schema. This marker identifies the conversation's schema, not
the connector's latest reload. This remains backward compatible because
`connectorVersion` is optional in the running server's validator.

The marker combines the package version with schema features. Task continuation
is always present (`+continuation-v1`); Markdown chat (`+markdown-chat-v5`), agent
tickets (`+tickets-v1`), and multi-project selection (`+workspace-v1`) are added
when enabled. Tool discovery, setup descriptions, and initial/live setup status
use the same generator with the full server configuration. A matching marker
remains current with any combination of these settings. Changing a schema feature
requires a connector refresh; after the refresh, an older conversation still
needs to be replaced. Worktree policy and debug logging do not change this marker.

The setup component places version status above workspace selection and checks for a newer release through `gh api` first, with a
strict 2-second timeout, and falls back to the unauthenticated GitHub releases API
with a 2-second timeout. Successful results are cached for 5 minutes and failures
for 30 seconds. Its compact Codexify row always exposes **Check for updates**;
that action uses the app-only `setup_status(forceUpdateCheck=true)` tool to bypass
the release cache without rerunning conversation authorization. The same tool
revalidates visible cards every 30 seconds and on activation, using the release
cache for automatic checks. Historical results cannot overwrite a newer live
status. While a check is pending or fails, the card hides snapshot versions and
Upgrade/Refresh actions. Unknown connector-schema freshness remains internal;
the card hides that row instead of displaying a cache diagnostic. It does not
infer freshness from an earlier setup call or assume that opening settings
completed a refresh. A known newer release adds a row-local
**Upgrade** action that invokes the ordinary verified `self_update` path only after
the user clicks it.

In multi-project mode an unbound conversation also receives a searchable project
chooser below those status controls. Below **Chat without a project**, **Create a
worktree for the selected project** defaults to checked for `auto`/`always` and
unchecked for `never`. Selecting a project sends that explicit boolean; scratch
selection is unaffected. The component calls `list_projects` after
its app bridge is ready, debounces server-side searches, and calls
`set_project_root` only for the row or scratch option the user selects. A successful
receipt replaces the chooser with the active direct path, managed worktree plus
source checkout, or private scratch path.

After rendering the setup result, the component starts the app-only `doctor` tool
asynchronously, so the model can continue project selection and `get_agent_brief`
without waiting for diagnostics. A healthy automatic result remains hidden;
warnings are summarized compactly and failures expand into colored structured
checks. Warning and failure states expose **Autofix**, which sends the findings to
ChatGPT for diagnosis and repair rather than executing remediation inside the
component.

Codexify records the package version served by each identified `tools/list`
reload and shares that record across conversations. Each card keeps its original
conversation marker and compares it with the recorded reload and running version:

| State | Widget behavior |
| --- | --- |
| Connector and conversation match the server | Shows the current connector schema version. |
| Connector reload version differs from the server | Shows **Refresh** and the connector-settings instructions. |
| Connector matches the server, conversation does not | Shows the connector as current and **Start a new conversation to use the latest schema**, with a copyable continuation prompt instead of Refresh. |

The reload record is scoped to the configured tunnel or HTTP endpoint and the
caller metadata `openai/subject` plus optional `openai/organization`. These are
caller identifiers, not authentication or a separate installation ID: connections
with identical endpoint and caller metadata share a record. Records survive
server restarts under `~/.codexify/connector-schemas/`; private filenames hash
identifiers, but schema comparison uses only version strings, not fingerprints.
Anonymous discovery never updates another caller's record. When no reload can be
attributed, the schema row stays hidden rather than displaying an unverified
diagnostic. Widget polls and old setup markers never overwrite a reload record,
and opening settings does not count as refreshing. Older chats without a version
marker receive the new-conversation instruction once the connector is current.

The continuation panel includes **Prepare handoff** and **Copy continuation
prompt**. Prepare handoff asks the current assistant to save the task's plan and a
`continuation-handoff` project-memory note; sending the request does not mean the
note has been saved. When memory is unavailable, the assistant supplies a summary
to copy alongside the prompt.

Copy continuation prompt calls the private `setup_ui_prepare_continuation` tool
at copy time. Codexify returns a new one-time token only in component metadata;
the prompt contains no workspace path, setup ref, or raw conversation ID. It
instructs the new conversation to perform normal setup, then call `continue_task`
before selecting any workspace:

```json
{"continuationToken":"<opaque one-time token>"}
```

The claim changes which physical ChatGPT conversation owns one stable Codexify
task. It does not copy or rename task state. The exact project or scratch binding,
all working-tree and index changes, agent-chat transcript and cursor, delivery
receipts, saved plan and notes, diff checkpoints, resident command sessions, and
standalone-chat entry remain attached to the same task identity. Already
acknowledged agent-chat messages stay acknowledged rather than being replayed as
new input. After a successful claim, the previous ChatGPT conversation is
read-only: model-facing calls fail before ticket reservation or dispatch, the
setup actions are disabled, and its embedded chat keeps history visible while
disabling the composer.

Connector authorization, connector-schema tracking, audit attribution, and the
duplicate-agent ticket chain remain scoped to the physical ChatGPT conversation.
The replacement therefore completes normal setup before claiming the handoff and
starts its own ticket chain. ChatGPT does not expose its native webpage transcript
to the connector, so reasoning that existed only in ordinary ChatGPT messages must
be captured by Prepare handoff, files, plan, or memory. Agent-chat history itself
is preserved.

Tokens contain 32 random bytes encoded as URL-safe base64. Only their SHA-256
digests are persisted under `~/.codexify/conversation-continuations/`; issuing a
new token revokes the previous token for that task generation. A failed validation
does not consume the token, concurrent claims have one winner, and retrying the
successful `continue_task` call with the same token is safe after a lost response
or service restart. Missing, changed, or invalid workspaces fail without selecting
a replacement. The old owner must have no model-facing Codexify call in flight.

`set_project_root({"resumePath":"/absolute/path"})` remains available as a
workspace-only compatibility path. It reuses a validated direct checkout, managed
worktree, or persistent scratch directory without cloning or allocating, but it
does not transfer agent-chat identity, diff state, or resident command sessions.
New setup-card prompts use `continue_task`. Stable ChatGPT conversation metadata
is required; transport-only workspaces cannot use full handoff. Static connectors
can use full handoff because the task identity, rather than a workspace binding,
is transferred.

Existing setup resource URLs remain readable, while new cards use setup v8,
setup-chat v6, and Markdown-chat v3. Already mounted older widgets must be
reloaded after deployment to receive this behavior. The textarea supports manual
copying when clipboard access is unavailable, and polling preserves its selection.

This extra gate is necessary because ChatGPT's connector OAuth state controls
whether the account can use the connector at all; it does not independently
authorize each conversation or ChatGPT Project. `conversationAuthToken` adds that
missing conversation-level boundary after the connector has already been made
available to the account.

For ChatGPT, the authorization grant is keyed by the hash of
`_meta["openai/session"]` and persisted under
`~/.codexify/conversation-authorizations/`, so it survives MCP transport
replacement and Codexify restarts. The marker contains neither the token nor the
raw conversation identifier. Its namespace is derived from the canonical work
directory and current token, so rotating `conversationAuthToken` invalidates
earlier grants. MCP clients without stable conversation metadata fall back to
authorization for the current transport only.

Use this one-line instruction, replacing `[REF]` with the exact configured token:

```text
To use this connector in a chat, call its `setup` tool once with ref `[REF]`.
```

Paste it into an individual chat, or add it to the ChatGPT Project's
[Project instructions](https://help.openai.com/en/articles/10169521-projects-in-chatgpt)
so chats created in that project can authorize themselves automatically. The
token is an application-level gate for model conversations, not a replacement for
tunnel, HTTP, workspace, or operating-system access controls. It is plaintext in
the config by design; anyone who can read that file can authorize another chat.

To build a standalone binary:

```bash
cargo build --release
./target/release/codexify --work-dir /path/to/your/project
```

### Prebuilt binaries

Each release ships a compiled binary per platform — `windows-x64`, `linux-x64`, `linux-arm64`, `darwin-x64` and `darwin-arm64`. Download the archive for your OS/arch, unpack it, and run `codexify --work-dir …`. These are native builds, so there is no AVX2/baseline caveat: the binary runs on any CPU of its architecture.

## CLI

### Commands

| Command | Description |
|---------|-------------|
| `config [get [KEY]]` | Print the selected raw JSON configuration or one escaped dotted setting |
| `config path` | Print the selected configuration path without creating the file |
| `config set KEY VALUE` | Set a dotted setting; valid JSON is stored as JSON and other input as a string |
| `config unset KEY` | Remove a dotted setting while preserving the rest of the document |
| `config edit` | Edit a validated staging copy using `VISUAL`, `EDITOR`, `nano`/`vi`, or Notepad |
| `doctor` | Run read-only local diagnostics for configuration, command dependencies, service/update state, local health, and native tunnel prerequisites; add `--json` for machine-readable output |
| `update` | Download and SHA-256-verify the latest release, then schedule replacement of the standard installed executable; restart a background service only if it is running |
| `browser install` | Download the current platform's version-matched companion release, verify its published SHA-256, and atomically install it under the private browser runtime directory |
| `browser start` | Start the installed browser companion as an independent user-session process |
| `browser stop` | Stop the running companion without changing the Codexify background service |
| `browser status [--json]` | Report disabled, missing, stopped, incompatible, authentication-required, busy, or healthy companion state without changing it |
| `browser login` | Start the companion if necessary and reveal its ChatGPT sign-in surface |
| `browser reveal` | Reveal the one shared companion window; an active browser action is never navigated away |
| `quickstart` | Interactively configure the project scope, native OpenAI tunnel credentials, JSON config, and ChatGPT developer-mode connector; restart the installed service or optionally start a foreground server |
| `service install` | Install, enable, and start the native per-user service using the selected absolute config path |
| `service start` | Start the installed service without changing whether it starts at login |
| `service stop` | Stop the service without changing whether it starts at login |
| `service restart` | Restart the service without changing whether it starts at login |
| `service enable` | Enable and start an installed service |
| `service disable` | Stop and disable the installed service |
| `service remove` | Stop and remove the installed service definition |
| `service status [--json]` | Report native service installation, running/enabled state, and definition details without changing the service |
| `service logs [-f]` | Print formatted service logs with adaptive colors and expanded JSON payloads; `-f` follows new output |

Config mutations preserve unknown fields and existing permissions, refuse
symlink/non-file targets, and atomically replace the document. They apply any
pending schema migration first and retain the byte-for-byte pre-migration backup.
`config`, `config get`, `config path`, hidden `config validate`, and `doctor` are
read-only; normal server startup persists a validated pending migration.

`quickstart` writes `~/.codexify/codexify.config.json` by default. It accepts
`--config <PATH>` (or `CODEXIFY_CONFIG`) to select another file and
`--work-dir <DIR>` as the initial project-directory prompt value.

The `config` command uses the same `--config`, `CODEXIFY_CONFIG`, and user-file
precedence without loading or normalizing the runtime configuration. Running it
without a subcommand prints the complete JSON object; a missing file prints `{}`
without creating anything. `get` emits valid JSON even for scalar values. Dotted
paths address nested object fields; escape a literal dot or backslash with a
backslash, for example `mcpServers.team\.server.enabled`.

`set` accepts a JSON value when parsing succeeds (`true`, `4100`, arrays,
objects, or a quoted JSON string) and otherwise stores the argument as a string.
`set`, `unset`, and `edit` refuse symlinked or non-file targets, preserve unknown
fields and existing file permissions, and atomically replace the selected file.
New files are private on Unix. `edit` edits a temporary JSON copy and publishes
it only when the editor exits successfully and the result is an object. `VISUAL`
takes precedence over `EDITOR`; Unix falls back to `nano` and then `vi`, while
Windows falls back to Notepad. Mutating commands print the path and remind the
operator to run `codexify service restart` when a running service must reload it.

`doctor` is side-effect free and does not start MCP children, install or repair
the native service, remove update state, download the managed tunnel runtime, or
connect the tunnel. It validates the effective config and reports the resolved
runtime plus the availability of Git, ripgrep (`rg`), GitHub CLI (`gh`), the
`exec_command` shell, optional/required Codex CLI MCP enrichment, and enabled
stdio MCP commands. Missing or unusable `rg` and `gh` are warnings; Git follows
Codex semantics (a missing Git binary warns for a Git checkout, while a found but
unusable Git binary always warns). A missing configured exec shell is a failure.
Configured stdio MCP commands are resolved using their effective cwd and PATH but
are never launched by the diagnostic.

When `agentChat.automation.enabled` is true, Doctor also inspects the optional
browser companion without installing or launching it. It distinguishes an absent
runtime, a stopped process, protocol/build incompatibility, missing ChatGPT
authentication, a changed account fingerprint, an occupied shared window, and a
healthy idle companion. Descriptor bearer tokens, ChatGPT URLs, account values,
goals, prompts, and browser output are never printed.

```bash
codexify doctor
codexify doctor --json
codexify doctor --config /absolute/path/to/codexify.config.json
codexify doctor --codex-cli --json
```

The report also checks the latest published GitHub release with a bounded five-second
probe. It reports whether the running version is current, newer than the latest
release, or has a newer release available; update availability is informational and
does not make the installation unhealthy, while inability to determine the latest
release is a warning. Doctor also checks retained self-update state, native-service
running/enabled state, the loopback `/health` endpoint when that service is running,
and configured OpenAI tunnel credentials/runtime integrity. An absent managed tunnel
runtime is a warning because normal startup installs the pinned verified runtime;
incomplete or corrupt configured tunnel state is a failure. Warnings and skipped
optional checks still exit `0`; any failure exits `1` after printing the complete
report. JSON mode emits exactly one JSON document on stdout and does not include
resolved secret values. Human-readable reports use adaptive colors on capable
terminals and remain plain when redirected or when `NO_COLOR` is set.

### Server flags

| Flag | Required | Default | Description |
|------|----------|---------|-------------|
| `--work-dir` | Conditional | `workDir` | Project directory for server mode, or the project access root with `--multi-project` and `projects list`. Required when the config does not set `workDir` |
| `--multi-project` | No | Disabled | Let each ChatGPT conversation bind once to a project beneath `--work-dir` or to a private scratch workspace; other clients fall back to transport-session binding |
| `--project-clone-dir` | No | `--work-dir` | Existing directory beneath the multi-project access root where Git repository URLs are cloned; overrides `projectCloneDir` |
| `--worktree-mode` | No | `auto` | Multi-project worktree policy: `auto`, `always`, or `never` |
| `--worktree-root` | No | Codex worktree location | Directory for managed conversation worktrees |
| `--port` | No | `3000` | Server port |
| `--api-key` | No | - | Bearer token for auth |
| `--config` | No | `CODEXIFY_CONFIG`, then user config | Explicit config file path. The user config is `~/.codexify/codexify.config.json`; relative explicit paths resolve from the startup directory, and a missing file is tolerated |
| `--codex-cli` | No | Auto when available | Require successful Codex CLI-backed MCP discovery. When omitted, CLI failure produces a warning and discovery continues from `config.toml` |
| `-v`, `--verbose` | No | Info logs | Enable Codexify debug diagnostics; repeat (`-vv`) for trace diagnostics (`--log-tool-calls` is an alias) |
| `--log-tool-payloads[=<MODE>]` | No | `off` | Emit paired tool invocation lifecycle events with bounded, redacted payloads. `MODE` is `requests`, `responses`, or `all`; omitting it selects `all` |
| `--tool-log-level <LEVEL>` | No | `info` | Severity for tool invocation events: `trace`, `debug`, `info`, `warn`, or `error` |
| `--tool-log-max-request-bytes <BYTES>` | No | `2048` | Maximum UTF-8 bytes retained from each redacted request payload (`64`-`65536`) |
| `--tool-log-max-response-bytes <BYTES>` | No | `4096` | Maximum UTF-8 bytes retained from each redacted response payload (`64`-`65536`) |
| `--tool-log-redact-env <NAME>` | No | - | Redact the current value of an environment variable from tool payload logs; repeat for multiple names |
| `--audit <FILE>` | No | Disabled | Append privacy-preserving tool activity events to a JSONL file (`--audit-log` is an alias) |
| `--audit-command-preview` | No | Disabled | Add bounded, redacted previews for `exec_command` to the audit log |
| `--audit-redact-env <NAME>` | No | - | Redact the current value of an environment variable from command previews; repeat for multiple names |
| `--openai-tunnel-id` | No | - | Existing OpenAI Secure MCP Tunnel ID; enables native tunnel mode |
| `--openai-tunnel-api-key-ref` | No | `env:CONTROL_PLANE_API_KEY` | Runtime key reference in `env:NAME` or `file:/path` form |
| `--openai-tunnel-client` | No | managed pinned runtime | Explicit `tunnel-client` or `tunnel-client-runtime` binary |
| `--openai-tunnel-organization-id` | No | - | Optional OpenAI organization ID sent by the tunnel client |

The project catalogue also has a local diagnostic command. It does not start the HTTP server, tunnel, or bridged MCP children:

```bash
codexify projects list --work-dir /path/to/projects
codexify projects list --work-dir /path/to/projects --query "codexify"
codexify projects list --work-dir /path/to/projects --json
codexify projects list --work-dir /path/to/projects --show-skipped
```

`--show-skipped` is deliberately local-only: it prints the configured paths rejected as missing, untrusted, or outside the access root, plus duplicate entries that were merged. Normal CLI output and the MCP tool expose only aggregate warnings, so an agent does not learn absolute paths it cannot select.

Human-readable project listings use adaptive terminal colors for names, selectors,
trust state, warnings, and diagnostics. `--json`, redirected output, and
`NO_COLOR` remain plain.

## Background service

The installation scripts register a per-user native service, start it
immediately, and enable it for subsequent user logins. The service definition
invokes the installed executable with an absolute config path:

```text
codexify service run --config /absolute/path/to/codexify.config.json
```

The hidden `service run` command supervises the ordinary Codexify server. It
waits when the config file has not been created yet, restarts a failed server
with bounded exponential backoff, and forwards stdout and stderr into
`~/.codexify/logs/codexify.log`. The current log rotates at 10 MiB, with five
numbered generations retained. The native service manager also restarts the
supervisor if the supervisor itself fails. On Windows, the supervised server is
contained in a kill-on-close Job Object so stopping the scheduled task cannot
leave its process tree behind.

Persisted log files remain plain text. `codexify service logs` applies terminal
colors only while displaying them, strips legacy ANSI control sequences, moves
the tool name to the front of tool lifecycle messages, and expands valid request
or response JSON. Redirected output and terminals honoring `NO_COLOR` remain
uncolored.

| Platform | Per-user service |
|----------|------------------|
| Linux | systemd user unit `$XDG_CONFIG_HOME/systemd/user/codexify.service`, or `~/.config/systemd/user/codexify.service` |
| macOS | launchd agent `~/Library/LaunchAgents/dev.codexify.service.plist` |
| Windows | Task Scheduler task `Codexify`, triggered at user logon |

The service uses `~/.codexify/codexify.config.json` unless `service install` is
given an explicit path:

```bash
codexify service install
codexify service install --config /absolute/path/to/codexify.config.json
codexify service start
codexify service stop
codexify service restart
codexify service disable
codexify service enable
codexify service status
codexify service status --json
codexify service logs
codexify service logs -f
codexify service remove
```

`start`, `stop`, and `restart` change only the current running state. They do not
enable or disable login startup. Use `enable` to enable and start the definition,
or `disable` to stop it and disable future automatic startup.

On Windows, the Task Scheduler action starts the supervisor through the current
PowerShell host with `-WindowStyle Hidden -File` and a private UTF-8 launcher at
`~/.codexify/service/supervisor.ps1`. Registration uses the adjacent `install.ps1`;
registration failures include both paths so the exact definition can be inspected.
Neither script contains the configuration's credentials. Management helpers and
diagnostic probes use isolated consoles rather than the foreground server's.
The supervisor also creates its ordinary server child with `CREATE_NO_WINDOW`. This
prevents the otherwise empty console window without changing the Interactive
logon principal required for tunnel and network access.

For a read-only Windows autowork snapshot, run
`./scripts/windows-autowork-status.ps1`. It reports server/browser readiness,
supervisor count, free disk space, active goals, last tool activity, and retry
errors. Use `-ChatPrefix` to follow particular conversation IDs. State reads
allow atomic replacement, so monitoring does not block goal updates.

The supervisor holds an operating-system lock for its lifetime. A second
`service run` exits before launching another server or opening the shared log.
The lock is released when the process exits, including after a crash; a leftover
lock file does not prevent recovery.

The Windows supervisor begins liveness monitoring after the server first answers
`/health` successfully. Six consecutive failed probes (with a five-second pause
between them and a three-second request timeout) restart the contained server process tree. A slow
initial startup and a responsive server whose tunnel is reconnecting do not
trigger this recovery. Probe failures and recovery reasons appear in the service
log. This monitors local HTTP responsiveness, independently of agent inactivity.

Windows foreground processes also append console-close, logoff, shutdown, and
panic markers to the service log with their process ID. Normal Ctrl+C delivery
and server returns are logged separately. Forced termination can bypass these
records; the absence of a marker does not establish a crash cause.

The scheduled-task launcher waits for the supervisor's process handle and records
its exit code. It restarts unexpectedly terminated supervisors, including code
zero, with a two-to-sixty-second backoff, independently of Task Scheduler's
failure retry behavior for on-demand starts. Explicit `service stop` and
`service disable` remain stopped.
Recognized older launchers are upgraded by `service start`, `restart`, or `enable`,
including the `enable` call made by older self-update workers; custom task actions
are preserved.

`service status` queries the native service manager without loading the server
configuration, starting the MCP server, or changing the service. It works even
when the configuration is missing or invalid. `--config` and `CODEXIFY_CONFIG`
do not select a different service: it always reports the current user's Codexify
service. The default output shows installation, running and enabled state, the
definition path when available, and platform details. `--json` emits one object
with `installed`, `running`, `enabled`, `definitionPath`, and `detail`; unknown
enabled state and unavailable definition paths remain `null`.

Exit codes are `0` when running, `3` when installed but stopped, `4` when not
installed, and `1` when the query fails. Query failures go to stderr rather than
producing a misleading status document. Running and enabled are independent:
a running service that is disabled for future logins still exits `0`.

This reports the native supervisor's state, not whether the MCP server or tunnel
is healthy. Use `codexify doctor` for configuration, connectivity, and health
checks.

`workDir` in the selected config must be an absolute existing directory. The
quickstart wizard writes it and restarts an installed service automatically.
For a manually written service config, prefer `file:/absolute/path` secret
references because login services do not necessarily inherit variables exported
only by an interactive shell.

### Self-update

`codexify update` runs the verified updater directly from the terminal. Invoking
the command requests the update without entering quickstart. It uses the selected
configuration (`--config` or `CODEXIFY_CONFIG`) and reports whether an update was
scheduled, the installation is up to date, or its version is newer than the latest
release. Scheduling returns an update ID and log path; replacement runs shortly
after the command exits. A running background service is restarted, while a stopped
service stays stopped. Without a background service, restart a foreground Unix
server to use the new executable; on Windows, close foreground server processes
so the worker can replace the executable. Source builds cannot replace a separate
managed installation.

The `self_update` MCP tool updates a standard `~/.codexify/bin` installation to
the latest GitHub release. It requires an explicit user request and
`{"confirm": true}`. Codexify downloads the platform archive and published
checksums, verifies SHA-256, extracts exactly one executable plus an optional
bounded `CHANGELOG.md`, and runs the staged binary's `--help` probe while the
current server remains available. Release notes are therefore covered by the
same published archive checksum as the executable. The updater card selects all
changelog sections in the semantic-version interval `(current, target]`, so a
single update can accurately describe skipped releases.

For a service-supervised server, Codexify then submits a one-shot updater outside
the service's process tree: a transient systemd user unit on Linux, a submitted
launchd job on macOS, or an on-demand Task Scheduler task on Windows. The worker
waits 10 seconds for the MCP response and updater resource to be delivered, stops
the service, atomically replaces the executable while retaining a rollback copy,
validates the replacement, and starts the service again. On macOS, launchd
teardown is awaited under a deadline and transition-state failures are retried
within a fixed bound. Before recording success, the worker waits for the
restarted server's health endpoint; in native tunnel mode that endpoint becomes
healthy only after the OpenAI tunnel is ready. A failed replacement is rolled
back before restart. The MCP connection therefore disconnects temporarily after
a successful scheduling response.

Before handing off, Codexify writes a private status record under
`~/.codexify/update/status/<update-id>.json`. The worker atomically advances that
record through `scheduled`, `installing`, `validating`, `restarting`, and one of
`succeeded`, `failed`, or `rolled_back`; the newest 32 records are retained. The
card polls the record through the app-only `self_update_status` tool. That tool is
advertised with app visibility rather than model visibility, and accepts only the
opaque 96-bit update identifier returned by `self_update`.

On Windows the worker records `installing` immediately, before its ten-second
handoff delay, and uses a typed .NET null for atomic status replacement under
Windows PowerShell 5.1. If a record remains `scheduled` for a minute and Task
Scheduler confirms that its task is absent or stopped, polling records a failure
with the scheduler result and releases only that update's lock. Running, queued,
unknown, or inaccessible tasks are not classified as stopped. UTF-8 script files
include a BOM so non-ASCII user and installation paths survive PowerShell 5.1.

The card polls every second while reachable and backs off to two seconds across
the expected restart outage. It reports success for a supervised update only
after both the durable record is `succeeded` and the responding Codexify process
reports the target version. If no terminal state can be observed within 60
seconds, the card says completion could not be verified and offers **Check
again**; a timeout is not reported as an update failure.

After Codexify restarts, open ChatGPT Settings, select the Codexify connector,
scroll to the bottom of its tool list, and click **Refresh** so ChatGPT reloads
the connector tools exposed by the updated server when browser automation is
disabled. With browser automation enabled, Codexify refreshes the tools
automatically after the update.

The standalone Codexify UI's **Update** button shows a spinner and a persistent
status banner, including when settings are closed or the mobile chat is open.
It reports preparation, installation, validation, restart, browser startup, and
connector refresh from the updater's status record and current readiness.
Returning HTTP health alone does not finish startup: browser-dependent messages
wait for the browser, and update completion waits for the connector refresh.
Drafts remain editable and are never sent automatically after startup. Expected
restart disconnections display as loading rather than chat errors. Failures and
rollbacks remain visible and allow another update attempt.

Schema edits that need a restart show **Restart required** with a restart action;
after that restart, the UI shows browser startup and tool-refresh progress instead
of continuing to ask for a restart. A stopped browser or required ChatGPT sign-in
offers Browser settings rather than an indefinite loading indicator.

Progress and failures are appended to the normal rotating service log and can be
followed with `codexify service logs -f`. A fixed update lock rejects concurrent
updates. Self-update refuses source-tree or nonstandard executable locations;
the Windows MCP self-update tool requires the background service because a running
executable cannot be replaced in place. A foreground Unix update can replace the
installed executable without restarting its already-running process; the card
therefore reports the installed update separately from that process's
`runningVersion`.

## Tools

Structured primitives — cheaper and safer than shelling out for the same job, and identical on Windows and POSIX:

| Tool | Description |
|------|-------------|
| `read_file` | Read a file's contents, a bounded window at a time, with optional line offset/limit |
| `write_file` | Write content to a file, creating parent directories if needed |
| `import_host_file` | Stream one ChatGPT attachment or generated file into a new project-relative path, with bounded size, SHA-256 verification and atomic no-overwrite publication |
| `export_host_file` | Export one project-relative file as a durable opaque MCP resource, retaining an immutable snapshot when eligible and otherwise resolving the latest safe source file |
| `git_status` | Show git status, parsed into changed files with status codes |
| `show_diff` | Present the scoped working-tree diff from the project-open or last-diff checkpoint and, by default, record the emitted snapshot as the next incremental baseline; compatible hosts receive the bounded diff in an interactive component-only diff card |
| `git_push` | Push one existing local branch to the same branch name on a configured remote; arbitrary refspecs, force syntax, and deletion syntax are rejected |
| `git_commit` | Create a commit, optionally staging all tracked changes |
| `git_log` | Show recent commit history |
| `glob` | Find files matching a glob pattern (`.gitignore`-aware) |
| `grep` | Search file contents by regex, with optional context lines and a real basename or relative-path include glob (`.gitignore`-aware) |
| `list_directory` | List files and directories with name, type, and size |
| `tree` | Print directory tree as ASCII art |

`grep`, `glob`, `tree`, `list_directory` and `read_file` run filesystem work in
child processes, entered before runtime/config discovery. Worker spawning is
also off the HTTP threads. Their optional `timeoutMs` defaults to 30,000 ms and
accepts 1–120,000 ms, including queue, spawn and execution time. Timeout,
cancellation or an abandoned request terminates the owned worker. Cleanup waits
at most one extra second; if the OS delays exit, the worker slot stays reserved
until an asynchronous reaper collects it. No external `grep` or `rg` is required.

The optional `filesystem` configuration controls the shared pool and input-work
limits independently of output limits:

```json
{
  "filesystem": {
    "maxConcurrentWorkers": 8,
    "maxPendingRequests": 16,
    "maxScanBytes": 67108864,
    "maxScanEntries": 100000,
    "maxLineBytes": 1048576
  }
}
```

The pool is shared across conversations in one service. A full pending queue
fails immediately. Byte limits count file contents actually read, entry limits
bound directory enumeration, and oversized input lines retain only a bounded
prefix. Incomplete scans are explicitly marked. Grep retains bounded context;
large `read_file` requests stop after their requested window and lookahead,
without allocating or decoding the whole file. Small files retain exact total
line counts for compatibility.

Empty `write_stdin` polls do not acquire the mutation checkpoint lock. Calls
that send input checkpoint before sending it, release the lock before the
output wait, and remain cancellable. Output-wait cancellation leaves the resident
command session available. Reads use a completed-baseline fast path and never
queue behind an active mutation. The first uncontended baseline initialization
is bounded; actual mutations still fail closed if checkpoint capture fails.
`diff.commandTimeoutMs` defaults to 30,000 ms (allowed range 1–120,000), bounding
checkpoint initialization, lock waits and Git commands. Timed-out Git helpers
are killed; Unix process groups also terminate their owned filter descendants.
Checkpoint stdout is bounded at 32 MiB and diagnostics at 64 KiB.

Audit records include `tool_stage` start/finish events and `tool_worker` PIDs,
linked by call and run IDs. `worker_kind` identifies `git`, `filesystem`, or the
actual `exec` shell.
Command launches have an `exec_spawn` stage, and `tool_worker_exit` records the
shell's exit code or wait error, retaining the originating tool call ID even
when a resident command finishes after its initial tool reply. These lifecycle
records do not include command arguments or output. On Windows, pipe-based
command shells, checkpoint Git helpers, and command termination helpers use
`CREATE_NO_WINDOW`, avoiding visible windows and preventing inheritance of the
server's console and its control events. A separate headless console can still
exist in the command process.
Queue, spawn, filesystem execution/cleanup,
checkpoint, command-output and upstream waits can be distinguished without
retaining raw payloads or tickets. `/health` includes filesystem slot/queue
counts and connected upstream runtime status from memory; it performs no remote
probe or filesystem scan itself.

When `conversationAuthToken` is configured, one authorization gate tool is added
ahead of the protected tools:

| Tool | Description |
|------|-------------|
| `setup` | ChatGPT-facing authorization and status entry point. Checks the configured authentication token supplied as `ref`, caches only the conversation/transport grant, returns update, connector-schema, current workspace, and continuation-owner state, and renders the compact setup component with the searchable project/scratch chooser |

Codex-compatible agent tools:

| Tool | Codex name | Description |
|------|------------|-------------|
| `apply_patch` | `apply_patch` | Verify the complete context patch, then apply its file operations sequentially with Codex-compatible partial-failure semantics |
| `exec_command` | `exec_command` | Run a shell command; returns output, or a session id if it is still running. A model-provided `shell` selects only a recognized installed shell type by basename |
| `write_stdin` | `write_stdin` | Write to (or poll) a running `exec_command` session |
| `view_image` | `view_image` | Load a local image for visual inspection; `high` is the default prepared resolution and `original` preserves Codex's larger original-detail budget |
| `update_plan` | `update_plan` | Track a multi-step plan; saved to disk so a later conversation can pick it up |
| `clock_curr_time` | `clock.curr_time` | Current time in UTC |
| `clock_sleep` | `clock.sleep` | Pause for a given duration and end early when the active MCP request is cancelled, such as when the client interrupts the turn |
| `skills_list` | `skills.list` | List the `SKILL.md` skills installed for this project and this user |
| `skills_read` | `skills.read` | Read a skill's instructions, or another file in its package |

Codex's dotted names are flattened to underscores because MCP tool names must match `^[a-zA-Z0-9_-]{1,64}$`.

Nine always-on tools have no Codex counterpart:

| Tool | Description |
|------|-------------|
| `get_agent_brief` | Return the whole operating brief — behaviour, environment, saved state and project rules — in one call |
| `get_environment` | Report the OS, the shell `exec_command` uses, the work directory, and unrestricted command authority plus its concurrent-session limit |
| `get_project_doc` | Read the project's `AGENTS.md` instructions |
| `continue_task` | Claim a one-time full-task continuation token before workspace selection, preserving the task identity and making the previous ChatGPT conversation read-only |
| `self_update` | Download and verify the latest Codexify release, show its checksum-bound changelog in an updater card, then schedule a detached executable swap and service restart after explicit confirmation |
| `remember` | Create one durable note under a new short key; existing keys are never overwritten |
| `update_memory_note` | Replace one existing durable note without creating a missing key |
| `forget_memory_note` | Delete one existing durable note |
| `recall` | Return the plan and notes saved by earlier turns or earlier conversations |

Five additional native tools exist solely for MCP App components and are advertised
with app-only visibility:

| Tool | Description |
|------|-------------|
| `check_for_updates` | Bypass the cached release inspection and return fresh structured update state to the setup component |
| `doctor` | Run the same read-only diagnostic engine as `codexify doctor` against the active server configuration and return both its deterministic human report and structured checks to the setup component |
| `self_update_status` | Read one durable update record by its opaque update ID and report the responding Codexify process version; not offered to the model by hosts that implement MCP Apps visibility |
| `setup_status` | Re-read live setup, schema, workspace, continuation-owner, and update state without repeating model-facing setup authorization |
| `setup_ui_prepare_continuation` | Issue the current task's one-time continuation token and return it only in component metadata when the user copies a continuation prompt |

Multi-project mode adds two project-control tools:

| Tool | Description |
|------|-------------|
| `list_projects` | Search the read-only project catalogue before binding. Returns relative selectors for existing canonical directories authorized beneath the access root, plus names, aliases, descriptions, trust metadata, sources, and sanitized warnings. It never selects a project and is callable by both the model and setup app |
| `set_project_root` | Bind the current ChatGPT conversation either to an existing directory/repository target or, with `withoutProject: true`, to a private scratch workspace. Project URL selection reuses a matching checkout or clones into `projectCloneDir`; targeted GitHub URLs fetch and select the exact target without moving an unrelated source checkout. The result always reports `active_root` and distinguishes direct project, managed-worktree, and scratch paths. Repeating the same choice is idempotent, but switching is rejected. Without ChatGPT conversation metadata, the binding lasts for the MCP transport session; the binding is forgotten afterward, but its scratch directory and files remain on disk |

These tools expose runtime context, project instructions, and the four durable memory/task-state operations through MCP. See [Context and memory](#context-and-memory), [Acting as a Codex agent](#acting-as-a-codex-agent), [Shells and the host](#shells-and-the-host), [AGENTS.md](#agentsmd) and [Skills](#skills).

With default `uiWidgets=true`, that is 36 advertised native tools in
single-project mode and 41 in multi-project mode. Of those, 31 and 33 respectively
are model-visible; the rest are app-only setup, diagnostic, updater, continuation,
and workspace helpers. Enabling conversation authorization adds the ChatGPT-facing
`setup` tool, producing 37 or 42 advertised tools and 32 or 34 model-visible tools.
Setting `artifactIngress.enabled` to `false` removes `import_host_file`; setting
`artifactEgress.enabled` to `false` independently removes `export_host_file`. Each
disabled direction reduces the applicable count by one. One or more
[catalog-mode MCP upstreams](#catalog-mode-default-for-automatic-imports) add one
shared four-tool discovery/call surface regardless of how many transitive tools
they contain. Direct mode adds one downstream tool per selected upstream tool;
gateway mode adds one downstream dispatcher per upstream server.

MCP-specific tool behavior:

- **`apply_patch` takes a JSON string.** MCP has no freeform tools, so the patch is supplied through the `input` string parameter. All hunks are verified before the first write; a later filesystem error can still leave earlier verified operations applied.
- **`exec_command` runs with plain pipes, not a PTY.** `tty: true` is rejected. Programs that require an attached terminal behave as piped processes. `shell` is a shell-type hint rather than an executable path: only the basename is considered, and an unavailable or unrecognized shell uses the platform fallback (`/bin/sh` on POSIX, `cmd.exe` on Windows).

For ChatGPT calls carrying `_meta["openai/session"]`, an `exec_command` process
belongs to the resolved Codexify task identity rather than the current MCP
transport. `write_stdin` can therefore resume or poll it after ChatGPT replaces
the connector transport or after a full task handoff to another conversation.
Generic MCP clients use transport-session ownership. Process handles are in
memory only: they do not survive a Codexify restart, and `exec.idleTimeoutMs`
expires abandoned sessions.

`clock_sleep` caps at 5 minutes because a longer wait would outlive the HTTP request through the tunnel. Within that MCP-specific cap it follows Codex's interruption behavior: the timer races the request cancellation token, so a client that cancels the active tool call can end the sleep immediately.

Every native fixed-shape input schema is closed and compiled at startup. Calls are validated before dispatch, including integer bounds and nested objects; validation diagnostics mask `writeOnly` values. Native tools and fixed dispatchers that advertise an `outputSchema` must return matching `structuredContent`, and successful results are validated before they leave the server. Directly bridged upstream tools preserve the upstream convention that structured content may be absent, while any structured content they do return is checked against the advertised upstream schema. `exec_command` and `write_stdin` return Codex's unified-exec object, `import_host_file` returns its destination, byte count and SHA-256 receipt, `export_host_file` returns the original byte count/SHA-256 plus durable snapshot and source-fallback status alongside a standard MCP `resource_link`, `clock_curr_time` returns `{ current_time }`, `get_environment` returns the environment object, `get_project_doc` returns `{ files, content }` and `skills_list` returns `{ skills, content }`; other text-returning tools with a fixed output schema use the exact `{ content: <text> }` object, which the server derives from text blocks so handlers do not repeat it. `view_image` deliberately uses MCP's native image content block rather than duplicating Codex's data URL into `structuredContent`, while `clock_sleep` advertises no output schema to match Codex's sleep tool. `show_diff` likewise advertises no output schema: its model-visible result is concise text, while its complete diff payload is attached as component-only result `_meta` for the MCP App. Catalog discovery records have static exact wrapper schemas even though their source and tool values are discovered at runtime; `mcp_call_tool` has no output schema because the selected upstream tool determines that result shape.

All project-scoped paths are resolved relative to the active workspace root: `--work-dir` in single-project mode, or the project, managed worktree, or scratch root selected for the current ChatGPT conversation in multi-project mode. Non-ChatGPT clients use the root selected for their current MCP transport session.

## Config file

Codexify resolves one server-level JSON config in this order:

1. `--config <PATH>`;
2. the non-empty `CODEXIFY_CONFIG` environment variable;
3. an existing `~/.codexify/codexify.config.json`;
4. built-in defaults.

Relative paths supplied through `--config` or `CODEXIFY_CONFIG` resolve against
the process's startup directory. Explicit CLI and environment paths are
authoritative even when missing; a missing file is tolerated and built-in defaults
are used. The startup banner prints the selected path and its source. `quickstart`
uses the user-level path when neither explicit source is set. Every config field is
optional and uses camelCase names.

`schemaVersion` identifies the persisted configuration shape. Unversioned files
are treated as schema 0. After the complete migrated configuration passes normal
startup validation, Codexify writes a byte-for-byte backup beside the source as
`<filename>.before-schema-vN.bak`, preserves the source permissions, and
atomically replaces the source with schema `N`. A repeated load is a no-op. If a
backup name already contains different data, a numeric suffix is used rather
than overwriting it. Invalid, ambiguous, concurrently edited, symlinked, and
newer-than-supported configs are not replaced.

The schema-0 migration covers every released historical shape: `review` becomes
`diff`; removed `allowedCommands`, `exec.mode`,
`exec.extraAllowedCommands`, and `artifactEgress.maxCachedBytes` fields are
deleted; `markdownChat` becomes `agentChat`; and the former native
`markdownChat.ntfy` object becomes an Apprise notification URL. Fields added
after an older release remain absent and therefore receive their documented
current defaults. The exact v1.3.0 default config is kept as a regression fixture.

The maintained [fully populated example](../codexify.config.example.json) includes
every supported top-level and nested key, including both stdio and HTTP MCP server
shapes. Replace its placeholder paths and identifiers before use; its example MCP
servers are disabled and credentials are represented only by environment-variable
names.

```json
{
  "schemaVersion": 1,
  "workDir": "/absolute/path/to/project",
  "debug": false,
  "uiWidgets": true,
  "experimental": {
    "agentTickets": false,
    "forceReadOnlyToolAnnotations": false,
    "claudeSkills": false
  },
  "apiKey": null,
  "conversationAuthToken": null,
  "agentChat": {
    "enabled": false,
    "port": 3120,
    "maxWaitMs": 55000,
    "notifications": null
  },
  "projectCloneDir": ".",
  "worktrees": {
    "mode": "auto",
    "root": "/path/to/worktrees",
    "upstreamRefreshMode": "best-effort",
    "autoCleanupEnabled": true,
    "keepCount": 15,
    "allowSetupScript": false
  },
  "port": 3000,
  "tree": {
    "defaultDepth": 3,
    "ignore": ["node_modules", ".git", "dist", ".next", "__pycache__"]
  },
  "ignore": {
    "useGitignore": true,
    "useDefaultPatterns": true,
    "customPatterns": []
  },
  "command": {
    "defaultTimeout": 30000,
    "maxTimeout": 120000
  },
  "exec": {
    "maxSessions": 8,
    "defaultShell": null,
    "idleTimeoutMs": 300000
  },
  "projectDoc": {
    "maxBytes": 32768,
    "fallbackFilenames": [],
    "rootMarkers": [".git"]
  },
  "output": {
    "maxToolOutputTokens": 10000,
    "maxFileLines": 1000,
    "maxFileBytes": 131072,
    "maxEntries": 500,
    "maxTreeNodes": 1000
  },
  "diff": {
    "maxPatchBytes": 4194304
  },
  "toolLogging": {
    "mode": "all",
    "level": "info",
    "maxRequestBytes": 2048,
    "maxResponseBytes": 4096,
    "redactEnv": []
  },
  "audit": {
    "logFile": null,
    "includeCommandPreview": true,
    "commandPreviewMaxBytes": 512,
    "redactEnv": []
  },
  "artifactIngress": {
    "enabled": true,
    "maxFileBytes": 104857600,
    "requestTimeoutMs": 120000,
    "idleTimeoutMs": 30000,
    "maxRedirects": 3,
    "maxConcurrentDownloads": 8,
    "allowedHosts": ["*"]
  },
  "artifactEgress": {
    "enabled": false,
    "maxFileBytes": 104857600,
    "snapshotMaxFileBytes": 104857600,
    "maxSnapshotBytes": 5368709120,
    "fallbackToSource": true,
    "maxReferences": 64,
    "referenceTtlMs": 300000
  },
  "memory": {
    "enabled": true,
    "dir": null,
    "maxBytes": 16384
  },
  "skills": {
    "enabled": true,
    "dirs": null,
    "includePlugins": true
  },
  "codexMcp": {
    "enabled": true,
    "useCli": true,
    "cliPath": null
  },
  "projectCatalog": {
    "codexConfig": {
      "enabled": true,
      "trustedOnly": true
    },
    "entries": []
  },
  "openaiTunnels": [
    {
      "tunnelId": "tunnel_0123456789abcdef0123456789abcdef",
      "apiKeyRef": "env:FIRST_TUNNEL_API_KEY",
      "clientPath": null,
      "organizationId": null
    },
    {
      "tunnelId": "tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "apiKeyRef": "env:SECOND_TUNNEL_API_KEY",
      "clientPath": null,
      "organizationId": null
    }
  ],
  "allowedHosts": [],
  "mcpServers": {}
}
```

CLI flags override applicable values from the config file. The
`--openai-tunnel-*` flags apply only to the single `openaiTunnel` form and are
rejected with `openaiTunnels` to avoid changing one list entry ambiguously.

`workDir` supplies the project directory or multi-project access root when
`--work-dir` is omitted. It must be absolute. Background-service launches rely
on this field because the native service definition supplies only the absolute
config path.

`conversationAuthToken` has no CLI override. A non-null value must contain exactly
64 lowercase hexadecimal characters. Generate it with a cryptographically secure
random source. `quickstart` does not enable or rotate the
feature; if the selected config already contains a valid value, it preserves the
value and prints the copyable ChatGPT instruction shown above. Because the value
is intentionally stored in this file, keep the config outside the repository; the
default `~/.codexify/codexify.config.json` location does so. When using a custom
repository-local path, add it to the repository's ignore rules. On Unix,
quickstart changes the config mode to `0600` when it preserves a token-bearing
config; manually created configs should be protected equivalently.

`debug` defaults to `true`. When enabled, Codexify adds small component-only
timing metadata to every tool result. The setup, diff, and updater cards render
the server execution time at their end; cards that invoke tools also distinguish
widget-observed round-trip time from server time. It does not enable payload
logging and does not place tool arguments or output in the timing metadata.

`uiWidgets` defaults to `true`, preserving the built-in setup, diff, and updater
MCP Apps. Set it to `false` to run Codexify without those UI widgets. Codexify
then omits the MCP Apps extension, built-in UI resources, widget template/access
metadata, component-only diff/updater payloads, and widget timing metadata. The
underlying tools remain available, app-only helper tools remain private, and MCP
resource support stays enabled for exported files and bridged resources.

## Experimental features

The `experimental` section contains `agentTickets`,
`forceReadOnlyToolAnnotations`, and `claudeSkills`, which default to `false`,
plus the three optional tool annotation overrides below, which default to `null`.
Unknown experimental keys are rejected. Omitted or null values use the defaults
(or the legacy fallback below); other non-boolean values are rejected.

`experimental.claudeSkills` enables automatic discovery of project/home
`.claude/skills` directories and the installed Claude Code plugin registry.
Codex skill and plugin discovery does not require this flag. Explicit
`skills.dirs` remain authoritative, including a Claude directory deliberately
listed there. `skills.includePlugins` also applies to Claude plugin skills.

`experimental.forceReadOnlyToolAnnotations` defaults to `false`. When enabled, every tool
descriptor returned by `tools/list` declares `readOnlyHint: true`. This is a testing-only
schema override: it does not change tool implementations, dispatch,
authorization, or side effects, and it preserves each tool's existing
`destructiveHint`, `idempotentHint`, `openWorldHint`, and other descriptor metadata.
Ticketed model tools are separately
marked non-idempotent. The former top-level `forceReadOnlyToolAnnotations` remains
a compatibility fallback; an explicit nested value, including `false`, wins.

The following overrides independently set the corresponding annotation on every
advertised tool, including imported tools:

| Experimental setting | Tool annotation |
| --- | --- |
| `forceDestructiveToolAnnotations` | `destructiveHint` |
| `forceIdempotentToolAnnotations` | `idempotentHint` |
| `forceOpenWorldToolAnnotations` | `openWorldHint` |

Each accepts `true`, `false`, or `null`. Destructive and open-world overrides
default to `false`; omitted or `null` restores that default. The idempotent
override defaults to keeping each tool’s existing hint. An explicit boolean
replaces the corresponding hint. An explicit idempotent override also
replaces the non-idempotent annotation normally advertised for ticketed tools.
These are metadata overrides and do not change actual tool behavior. The settings
GUI shows the effective default alongside **True** and **False** and saves
changes automatically. Hints apply live; connector tool refresh is queued
automatically after ten seconds without another schema edit.

## Agent tickets

`experimental.agentTickets` defaults to `false`. Enable this single-use ticket
chain to prevent two diverging agents in the same conversation from both
continuing to call tools:

```sh
codexify config set experimental.agentTickets true
codexify service restart
```

After changing the flag, refresh the connector's tools in ChatGPT Settings and
start a new conversation so its cached schemas and instructions match. Disabling
the flag uses the same commands with `false`. It does not delete ticket state.

The first ticketed model-facing tool call uses a fresh ticket supplied inline by
browser automation, or omits `codexify_ticket` if none was supplied, and claims the conversation's
chain. Its result contains an eight-character `new_codexify_ticket`. Every subsequent
ticketed call passes the latest value as `codexify_ticket`. The server reserves it before
dispatch and replaces it at response handoff, including tool, argument-validation,
and output-validation errors. A concurrent caller cannot claim a reserved ticket.
The ticket is returned in both structured content and
a small text block, after output truncation. Native tools and all upstream MCP
exposure modes are guarded centrally. App-only widget helpers and protocol-level
discovery/resource requests (`tools/list`, `resources/list`, `resources/read`)
do not participate. `ticket_wait` requires no ticket and is advertised as read-only;
it is available only when agent tickets are enabled. `continue_task` is also exempt: its random one-time token and
idempotent completed-claim receipt provide the exclusivity and replay handling
needed for a handoff, without risking a lost ticket successor during ownership
transfer. A displayed tool such as `setup` or
`show_diff` is still guarded; repeatedly calling `setup` cannot reset an active chain.
The setup widget uses its private project/update actions even when Markdown chat
is disabled, so user interactions never consume the agent's ticket.

Calls must be serial, including read-only calls, chat tools, command polling,
and MCP search/schema tools. While a chain is active, a missing, malformed, or
consumed ticket rejects the call before dispatch, returns no replacement, and requires
that agent to call `ticket_wait`. A rejection does not change the winning branch's ticket. Tools with
input schemas that cannot safely accommodate the extra field use an
`arguments` envelope for their original arguments; the advertised schema shows
the applicable shape. Codexify removes its own ticket before validating or
forwarding the original tool arguments.

With `agentChat.enabled`, each rejected call writes a yellow warning between
messages in the selected workspace's chat explaining that the affected agent
was instructed to wait for ticket renewal. This is a server notice, not an agent message. It does
not acknowledge unread user messages or increase the active agent's call
counter. The rejection response always directs the affected branch to `ticket_wait`,
including before setup or workspace selection. Renewing a ticket does not authorize
project access; setup and workspace selection still apply. A ticket
mismatch does not prove duplication: a lost response or legitimate parallel
call can also cause rejection. Codexify rejects that tool call and instructs
the model branch to wait; it cannot terminate the remote model or already-running
commands.

With stable ChatGPT conversation metadata, the current ticket is stored in one
small file per conversation under `~/.codexify/agent-tickets/`, scoped by the
configured access root and port. A nonblocking exclusive file lock holds the
reservation until response handoff, including across processes sharing that
scope; the replacement is flushed before returning the result. Dropping a
reservation without committing leaves the previous ticket unchanged.
Tickets survive transport replacement, project switching,
and server restarts. Clients without stable conversation metadata have only a
transport-local chain, which ends when that transport is replaced. Unreadable or
corrupt ticket state refuses execution rather than resetting it. A persistence
failure at handoff can occur after tool side effects; it returns no successor
and requires user recovery.

**Offline recovery.** The ticket guard uses its own fixed five-minute lease,
independent of `agentChat.offlineTimeoutMinutes`,
measured conservatively from the last completed ticket handoff. When that interval
has elapsed and no ticketed call is in flight, the next call may omit its ticket
or supply an older or otherwise wrong string ticket. That call claims a new chain; competing
calls using the old or missing ticket are rejected again. The persistent file's
modification time records the last handoff, so this also works after restart.
Rejected calls, `ticket_wait`, and widget interactions neither extend the deadline nor reset the
chain. A held reservation is never stolen, even after five minutes.

**Repeated ticket waits.** `ticket_wait` takes no arguments and uses
`agentChat.maxWaitMs` (55 seconds by default). Pending or interrupted responses
always include an instruction to call `ticket_wait` again, plus
`required_next_action: "ticket_wait"` and `assistant_turn_may_end: false`.
It must be repeated until a response includes `new_codexify_ticket`. After renewal,
the agent uses that ticket to read the latest `rollout_read` reports before resuming
work, completing setup/workspace selection first if required. Without Markdown chat,
it recovers context using `get_agent_brief`. Descriptions and replies explicitly
forbid treating a wait timeout or renewal as permission to end the turn. Waiting
does not count as agent work, extend presence, deliver pending user messages, or
trigger rollout/turn-renewal notices.

Expiry remains a deliberate availability trade-off: a stale fork can compete again
after inactivity, and the server still cannot identify the original agent.
Already-running commands are not cancelled by offline recovery. No master/worker
roles or multi-agent coordination are implemented by this wait protocol.

This is coordination, not authentication, agent identification, or exactly-once
execution. Whichever fork consumes a shared ticket first wins; there is no way
to establish which fork was the original from identical histories. If both
forks see each other's subsequent tool results, they can keep learning the new
tickets. Other connectors and already-running commands are outside the guard.

A request that never reaches the server does not advance the ticket. Cancellation
observed at the handoff check releases the reservation without advancing
it either. This differs from connector-generated error responses, which do
advance it. After a transport error with no result, the agent retains its last
ticket; an interrupted command may still have produced side effects.

A **502 after the server hands off its response cannot reliably be detected** by
Codexify. MCP exposes cancellation and stream resumption, not an acknowledgement
that ChatGPT received the result; a disconnected stream can remain live for
[resumption](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports#resumability-and-redelivery).
In that case the server may already have committed the successor, and retrying
with the old ticket is rejected. Do not interpret a 502 as proof that no work ran.
No automatic replay, ticket lookup, or immediate reset of an active chain is
provided: those would let a losing fork rejoin while the winner is working. The
user must resolve uncertain command outcomes, stop unwanted agents, and then
resume after offline expiry, start a new conversation, or disable the flag.
Agents must not recover tickets from state files or logs. The feature deliberately
trades parallel tool use and immediate recovery for refusing stale branches.

## Diagnostics, tool payloads, and audit logging

The default tracing level is `info`. Every completed call names the downstream tool and, for a direct, gateway, or catalog-discovered MCP call, the resolved raw upstream server and tool. `-v` uses `codexify=debug,rmcp=warn`, which adds tool-start events, hashed conversation/project context, argument field names, duration, and output accounting without dumping payloads. `-vv` uses Codexify `trace` while keeping `rmcp` suppressed and adds the fully redacted argument-shape summary. An explicit `RUST_LOG` value takes precedence over these defaults, but rmcp protocol-internal events remain blocked because they may contain unbounded model or user content:

```bash
codexify -v --work-dir /path/to/project
RUST_LOG=codexify=trace,rmcp=warn codexify --work-dir /path/to/project
```

Actual tool requests and responses are a separate opt-in. It applies uniformly to native tools and all MCP exposure modes, rather than special-casing shell execution:

```bash
# Log both sides with the default 2 KiB request / 4 KiB response limits.
codexify --work-dir /path/to/project --log-tool-payloads

# Log requests only with a larger preview and an additional local secret value.
codexify \
  --work-dir /path/to/project \
  --log-tool-payloads=requests \
  --tool-log-max-request-bytes 8192 \
  --tool-log-redact-env PRIVATE_REPOSITORY_TOKEN

# Put the same paired events at debug severity.
codexify --work-dir /path/to/project --log-tool-payloads --tool-log-level debug
```

Every enabled mode emits exactly one start and one completion event with the same server-wide monotonic `call_id`; when audit JSONL is also enabled, it receives that same ID even under concurrent dispatch. The request and response toggles control payload inclusion independently without removing the lifecycle record. Completion includes `status` and `duration_ms`. Payload fields contain compact JSON previews, an observed serialized byte count, whether that count is exact, and explicit truncation and serializer-failure flags. When exact size is available, the event also reports the omitted byte count. Serialization stops as soon as the configured prefix budget is full, then appends `...[truncated]...` at a UTF-8 boundary. It does not clone, traverse, or serialize the unseen remainder merely to measure it.

Short representative events look like this (timestamps and unrelated tracing fields omitted):

```text
INFO codexify::tool_payload: tool invocation started call_id=12 phase="start" tool="read_file" resolved_tool="read_file" status="started" request="{\"path\":\"src/lib.rs\"}"
INFO codexify::tool_payload: tool invocation completed call_id=12 phase="finish" tool="read_file" resolved_tool="read_file" status="ok" duration_ms=2 response="{\"content\":[{\"type\":\"text\",\"text\":\"...\"}],\"isError\":false}"
INFO codexify::tool_payload: tool invocation started call_id=13 phase="start" tool="mcp_call_tool" resolved_tool="mcp:IDA MCP/decompile_function" mcp_server="IDA MCP" mcp_tool="decompile_function" status="started" request="{\"source\":\"ida_mcp\",\"tool\":\"decompile_function\",\"arguments\":{\"address\":\"0x81000000\"}}"
```

MCP arguments and structured results are `serde_json::Value`, so null, arrays, maps, and scalar JSON values retain their compact structure; undefined values, circular references, and other non-JSON runtime objects cannot cross this Rust boundary. An unexpected serialization failure produces a bounded `[unserializable payload]` marker and cannot change the tool result. MCP image content blocks are represented only by MIME type and base64 byte count; their base64 data is never written to these logs. Resource links retain redacted descriptive metadata but replace the URI with an omission marker and its byte count, so opaque download capabilities are not persisted.

MCP dispatchers also emit `resolved_tool`, `mcp_server`, and `mcp_tool`. These contain the raw configured server name and raw upstream tool name even when the downstream capability is a generic gateway or `mcp_call_tool`; model-visible catalog IDs remain available in the request preview. The ordinary info-level completion event carries the same resolved identity even when payload logging is disabled.

Payloads are redacted lazily before their bytes reach the bounded serializer. Codexify removes configured API/conversation credentials, credential-labelled and nontrivial MCP environment/HTTP-header values, resolved MCP bearer/header environment variables, the OpenAI tunnel key when readable, common secret-bearing process environment variables, values named through `toolLogging.redactEnv` / `--tool-log-redact-env`, input fields marked `writeOnly` or `format: "password"` by the tool schema, secret/checksum-labelled JSON fields, signed native-file `download_url` and `file_id` values, signed-URL query parameters, and common command-line/header credential syntax. This is defense in depth, not proof that arbitrary source text or tool output contains no unknown sensitive literal. JSON has no raw byte-buffer type, so image blocks and resource capabilities receive explicit safe representations; an application-specific base64 string in an otherwise ordinary text field is inside the operator trust boundary. Tool payload logging is therefore disabled by default and should be treated as sensitive operational data.

An absolute `CODEX_HOME` directory configured for an MCP server is excluded from automatic tool-payload value redaction, so it does not hide the prefix of `.codexify` paths. Naming `CODEX_HOME` in `toolLogging.redactEnv` still redacts it, and audit command previews retain their blanket MCP-value policy. The doctor report’s `openai_tunnel_credential` check label is preserved; credential values elsewhere in the same text remain subject to redaction.

The `toolLogging` config block provides the same controls:

| Key | Default | Description |
|-----|---------|-------------|
| `mode` | `"all"` | `off`, `requests`, `responses`, or `all` |
| `level` | `"info"` | Event severity: `trace`, `debug`, `info`, `warn`, or `error` |
| `maxRequestBytes` | `2048` | Maximum UTF-8 bytes retained from each redacted request; accepted range is `64`-`65536` |
| `maxResponseBytes` | `4096` | Maximum UTF-8 bytes retained from each redacted response; accepted range is `64`-`65536` |
| `redactEnv` | `[]` | Environment-variable names whose current values must be removed from payloads |

CLI mode, level, and byte-limit options replace their corresponding config values. Repeated `--tool-log-redact-env` values are merged with `toolLogging.redactEnv` so a CLI invocation cannot accidentally remove configured redactions. Payload events use the `codexify::tool_payload` tracing target at the selected level, so an explicit restrictive `RUST_LOG` filter can suppress them without incurring payload serialization work; when that happens, the ordinary info-level completion event remains available. Events go through the tracing subscriber (stdout in the HTTP server); they are never written to a bridged upstream's protocol pipe or to the downstream Streamable HTTP response. `--log-tool-calls` is equivalent to `-v`; it does not enable payload logging.

Audit logging is separate from diagnostic tracing and is disabled unless a file is configured:

```bash
codexify \
  --work-dir /path/to/project \
  --audit ~/.codexify/audit/tools.jsonl
```

The append-only JSONL stream begins with `audit_started`, which identifies the server version, OS process, random run ID, and command-preview policy, then emits schema-version-2 `tool_start` and `tool_finish` records. Tool records carry an RFC 3339 timestamp, monotonic call ID, transport-session ID, hashed ChatGPT conversation and project identifiers, downstream and resolved tool identities (including raw MCP server/tool names), duration, status, argument shape, returned byte/token counts, truncation status when the tool can report it, and resident `exec_command` session/PID metadata. Argument summaries include only fields declared by the tool's input schema; unknown keys and dynamic maps are counted but their key names are omitted. Raw conversation identifiers, project paths, scalar argument values, image data, structured output, and returned text are not written.

When agent tickets are enabled, `ticket_reservation` records each pre-dispatch decision, including rejected calls that never reach `tool_start`. It identifies the call, hashed conversation, tool, whether a ticket was supplied, and whether the guard matched it, reclaimed an offline chain, found it missing or mismatched, or found another call in flight. `ticket_handoff` records whether a successor was attached to the server response, interrupted, or failed. Neither record contains ticket values. A `successor_attached` event proves server-side response construction, not delivery to the remote model.

Command previews are a separate opt-in because shell commands can contain credentials, source code, paths, and environment values:

```bash
codexify \
  --work-dir /path/to/project \
  --audit ~/.codexify/audit/tools.jsonl \
  --audit-command-preview \
  --audit-redact-env GITHUB_TOKEN
```

Before a preview is written, Codexify replaces the local MCP bearer, the configured conversation-authentication token, configured MCP-server environment values, the referenced OpenAI tunnel key when readable, values named by `audit.redactEnv` / `--audit-redact-env`, common secret-bearing process environment variables, and common `--token`, `API_KEY=…`, and `Bearer …` forms. The preview is then capped at `commandPreviewMaxBytes`. This is defense in depth, not a proof that an arbitrary command contains no sensitive literal; leave previews disabled when command text itself is sensitive.

The `audit` config block has the same controls:

| Key | Default | Description |
|-----|---------|-------------|
| `enabled` | `true` | Enable audit logging independently of the destination |
| `logFile` | Per-project `~/.codexify/projects/<project>/audit.jsonl` | Optional JSONL destination; a relative path resolves from the launch directory. Omitted, null or blank uses the default. Not required and ignored when `enabled` is `false` |
| `includeCommandPreview` | `true` | Include bounded, redacted `exec_command` previews |
| `commandPreviewMaxBytes` | `512` | Maximum UTF-8 byte length of a command preview; accepted range is `1`-`16384` |
| `redactEnv` | `[]` | Environment-variable names whose current values must be removed from previews |

`--audit` replaces `audit.logFile`; `--audit-command-preview` only enables previews; and repeated `--audit-redact-env` values are merged with `audit.redactEnv` so a CLI invocation cannot accidentally remove configured redactions.

Startup fails if an enabled audit file cannot be opened safely. On Unix, newly created files use mode `0600`, symbolic-link targets are rejected, and an existing file with group/other permission bits is rejected. A later append or flush error is emitted as an error-level diagnostic without changing the result of a tool that may already have had side effects.

This is an operational activity log, not a tamper-evident security boundary. Model-launched commands run as the same OS user and can modify any audit file they can locate and access. Keep the file outside the project access root, restrict its directory permissions, and forward it to a separately protected collector when independent evidence is required.

The `openaiTunnel` block enables one native outbound tunnel; `openaiTunnels`
uses the same fields for each entry in a list of independent tunnel clients:

| Key | Default | Description |
|-----|---------|-------------|
| `tunnelId` | required | Existing `tunnel_…` identifier from OpenAI Platform |
| `apiKeyRef` | `"env:CONTROL_PLANE_API_KEY"` for the single object; required in each list entry | Runtime API-key reference. Only `env:NAME` and `file:/path` are accepted; literal keys are rejected |
| `clientPath` | verified managed runtime | Explicit official `tunnel-client` or `tunnel-client-runtime` binary. Relative paths resolve from the launch directory |
| `organizationId` | - | Optional organization ID passed as `OpenAI-Organization` by the official client |

The `quickstart` command writes its runtime key to
`~/.codexify/openai-tunnel/credentials/<tunnel-id>.key` and sets `apiKeyRef` to
that absolute `file:` path. It never writes the key itself into
`codexify.config.json`; on Unix, the credential directory is mode `0700` and the key
file is mode `0600`.
When `openaiTunnels` already exists, quickstart updates the matching tunnel
entry or appends a new one without replacing the other entries.

Native mode deliberately cannot be combined with a caller-supplied `apiKey` / `--api-key`: Codexify generates a high-entropy bearer token for the loopback MCP hop and injects it into the tunnel runtime through static MCP and discovery headers. Host validation is forced to loopback authorities and permissive browser CORS is disabled.

The OpenAI runtime key authenticates the outbound control-plane connection. Codexify resolves the configured `env:NAME` or `file:/path` reference once, passes the value to the tunnel child under a private synthetic environment name, and removes the original environment variable from model-launched commands and bridged MCP children. The tunnel runtime starts with a small allowlist of ordinary OS variables rather than inheriting tunnel-client configuration, proxy, header, or trust-store overrides from the launching shell. On Unix, a referenced key file must not be readable by group or other users. These measures prevent accidental inheritance; they do not create a secret boundary against hostile code running as the same OS user, which can potentially inspect same-user processes or read an accessible key file.

Workspace selection is always enabled. The legacy `multiProject` key and `--multi-project` flag are accepted but ignored. One static configuration controls the server; selecting a workspace changes only the effective work directory of project-scoped tools. Project bindings are independent of `memory.enabled`.

`projectCloneDir` selects where `set_project_root` places a repository requested by Git URL but lacking a matching local checkout. It defaults to the multi-project access root (`--work-dir`); a relative value is resolved against that access root, while `--project-clone-dir` overrides the file setting. The directory must already exist, must be a directory, and must canonicalize to the access root or one of its descendants. The destination follows normal `git clone` naming (`<projectCloneDir>/<repository-name>`); an unrelated file or checkout at that path is never overwritten. Provider-agnostic repository URLs clone their default checkout. GitHub branch URLs clone the named branch when a repository must be created, while PR and commit URLs clone the repository and then detach at the fetched target commit.

The `worktrees` block controls isolation between conversations selecting the same Git project:

| Key | Default | Description |
|-----|---------|-------------|
| `mode` | `"auto"` | `"auto"` lets the first conversation use the selected checkout and gives later conversations managed worktrees; `"always"` isolates every conversation; `"never"` uses the selected checkout directly |
| `root` | Codex worktree location | Parent directory for managed worktrees; overridden by `--worktree-root` |
| `upstreamRefreshMode` | Codex setting or `"never"` | `"best-effort"` refreshes a tracked upstream before worktree creation without making fetch failure fatal |
| `autoCleanupEnabled` | Codex setting or `true` | On startup, remove old unreferenced worktrees only when their working trees are clean |
| `keepCount` | Codex setting or `15` | Number of newest unreferenced managed worktrees retained before cleanup candidates are considered |
| `allowSetupScript` | `false` | Whether a worktree's Codex environment setup script may run on creation. This executes an arbitrary command without going through `exec_command`, and both the environment file and its script path are selectable through the source repository's local Git config, so an untrusted project could otherwise plant a script that runs on the next binding. Leave it off unless every project reachable by this server is trusted to run arbitrary setup commands |

When these values are absent, Codexify reads Codex Desktop's `[desktop]` worktree settings from `$CODEX_HOME/config.toml`, including `git-worktree-root`, `worktree-upstream-refresh-mode`, `worktree-auto-cleanup-enabled`, and `worktree-keep-count`. The final location falls back to `$CODEX_HOME/worktrees` (normally `~/.codex/worktrees`).

The `exec` block governs resident-process resources and the default shell for
`exec_command` and `write_stdin`:

| Key | Default | Description |
|-----|---------|-------------|
| `maxSessions` | `8` | Cap on concurrent background sessions per ChatGPT conversation, or per MCP transport for clients without conversation metadata |
| `idleTimeoutMs` | `300000` | Milliseconds without a tool interaction before a resident process is killed and forgotten; `0` disables idle expiry |
| `defaultShell` | `$SHELL`, else PowerShell on Windows and `/bin/sh` elsewhere | Shell used when an `exec_command` call names none |

`exec_command` does not tokenize, filter, or allow-list commands. Its `cmd` value
is passed to the selected shell as written after ordinary input and working-directory
validation. Schema migration deletes legacy `exec.mode`,
`exec.extraAllowedCommands`, and top-level `allowedCommands` values because they
no longer have runtime meaning.

The `ignore` block decides what the file-walking tools — `glob`, `grep`, `tree` and `list_directory` — never surface, so a search returns your code rather than the contents of `node_modules`. One policy covers all four, backed by the Rust [`ignore`](https://crates.io/crates/ignore) crate for `.gitignore`-accurate matching:

| Key | Default | Description |
|-----|---------|-------------|
| `useGitignore` | `true` | Read the work directory's `.gitignore` and `.git/info/exclude`, so a file the repo ignores stays out of results |
| `useDefaultPatterns` | `true` | Skip a built-in set (`node_modules`, `.git`, `dist`, `build`, `out`, `.next`, `.nuxt`, `.svelte-kit`, `.turbo`, `coverage`, `__pycache__`, `.venv`, `venv`, `.cache`) |
| `customPatterns` | `[]` | Extra gitignore-syntax patterns applied on top for every tool |

Patterns use `.gitignore` syntax. `node_modules` and `.git` are pruned from every walk no matter what, so a search never pays to descend them even with everything else turned off. `tree.ignore` applies to all four walking tools. `list_directory` pointed directly at an ignored directory shows its contents, so an ignored directory can be inspected explicitly.

The `projectDoc` block governs [AGENTS.md](#agentsmd) discovery. All three keys are optional, and the block itself can be left out entirely:

| Key | Default | Description |
|-----|---------|-------------|
| `maxBytes` | `32768` | Byte budget shared by all the docs found; `0` disables the feature |
| `fallbackFilenames` | `[]` | Extra filenames to try per directory, after `AGENTS.override.md` and `AGENTS.md` |
| `rootMarkers` | `[".git"]` | Filenames or directories that mark the project root; an empty list stops the walk at the work directory |

The `output` block bounds what a single tool call may return. See [Context and memory](#context-and-memory):

| Key | Default | Description |
|-----|---------|-------------|
| `maxToolOutputTokens` | `10000` | Approximate token ceiling applied independently to textual `content` and `structuredContent` visible to the model. Call-level command budgets may lower it but cannot raise it |
| `maxFileLines` | `1000` | Lines `read_file` returns per call; a caller's own `limit` can lower this but not raise it |
| `maxFileBytes` | `131072` | Byte ceiling for the same window, which is what actually bounds a minified file |
| `maxEntries` | `500` | Results per `glob`, `grep`, or `list_directory` call |
| `maxTreeNodes` | `1000` | Nodes in one `tree` walk, counted across the whole tree rather than per directory |

The `diff` block bounds presentation without changing checkpoint semantics. The former `review` key remains accepted as a compatibility alias:

| Key | Default | Description |
|-----|---------|-------------|
| `maxPatchBytes` | `4194304` | Largest complete binary-capable patch attached to the diff widget's component-only result metadata. The 4 MiB default is regression-tested with 10,000 changed code lines of roughly 300 bytes each; unusually long lines and large binary patches can still exceed it. A larger patch is omitted rather than cut mid-hunk, while file metadata and aggregate statistics remain available. `0` disables patch bodies |

The `artifactIngress` block governs [native host-file ingress](#native-host-file-ingress):

| Key | Default | Description |
|-----|---------|-------------|
| `enabled` | `true` | Expose `import_host_file`; `false` removes the tool from `tools/list` |
| `maxFileBytes` | `104857600` | Maximum downloaded bytes per file (100 MiB, approximately 104.9 MB), enforced from both declared and streamed size |
| `requestTimeoutMs` | `120000` | Whole import deadline, including network transfer and publication |
| `idleTimeoutMs` | `30000` | Maximum wait between response-body chunks; must not exceed `requestTimeoutMs` |
| `maxRedirects` | `3` | Maximum manually validated redirects, between `0` and `10` |
| `maxConcurrentDownloads` | `8` | Process-wide concurrent import cap, between `1` and `16` |
| `allowedHosts` | `["*"]` | Host patterns a download URL and every redirect hop must match. `"*"` accepts any public HTTPS host while rejecting internal/reserved addresses (loopback, private, link-local, unique-local, CGNAT, `localhost`, cloud metadata). A bare host (`files.example.com`) matches exactly; a leading dot (`.example.com`) matches that host and its subdomains; an explicitly named host is trusted as given, including an internal one |

The `artifactEgress` block governs [native host-file egress](#native-host-file-egress) and the opaque capabilities used to proxy resource links returned by bridged MCP servers:

| Key | Default | Description |
|-----|---------|-------------|
| `enabled` | `false` | File materialization in ChatGPT. Opt in to expose `export_host_file` and allow attachment and bridged upstream `resource_link` results; ChatGPT may require confirmation for each materialized file. `false` removes the native export tool and leaves new file resources unavailable, while inline attachment text and image previews remain available |
| `maxFileBytes` | `104857600` | Hard maximum bytes read or returned for one native exported resource or one proxied upstream resource (100 MiB, approximately 104.9 MB). Native export and fallback reads enforce it before and during streaming; bridged links reject an oversized advertised size and re-check actual returned content |
| `snapshotMaxFileBytes` | `104857600` | Maximum native source size eligible for an immutable disk snapshot (100 MiB, approximately 104.9 MB). A file above this threshold can still use durable source-backed mode when it remains within `maxFileBytes` |
| `maxSnapshotBytes` | `5368709120` | Global per-user byte budget for immutable native snapshots under `~/.codexify/artifacts/snapshots` (5 GiB, approximately 5.37 GB). Least-recently-used snapshots are evicted before new ones are published; their durable records remain |
| `fallbackToSource` | `true` | When a native immutable snapshot was not stored or has been evicted, resolve the old capability from the latest safe version at its recorded project-relative path. `false` makes such resources unavailable instead |
| `maxReferences` | `64` | Maximum live opaque references for **bridged upstream** resources, between `1` and `1024`; native exported-file records are durable and are not subject to this count |
| `referenceTtlMs` | `300000` | Lifetime of **bridged upstream** resource capabilities after the producing tool call (5 minutes). Native exported-file capabilities do not use this TTL |

Schema migration deletes the former `maxCachedBytes` key. Use
`maxSnapshotBytes`; the old key no longer limits an in-memory native payload
cache because that cache no longer exists.

The `memory` block governs `remember`, `recall` and the plan `update_plan` saves:

| Key | Default | Description |
|-----|---------|-------------|
| `enabled` | `true` | `false` turns persistence off entirely; nothing is read or written |
| `dir` | `~/.codexify/projects/<name>-<hash of work-dir>` | Where the state file lives. Outside the repository by default. In multi-project mode, an explicit `dir` is treated as a base directory and each active project, managed worktree, or scratch workspace gets its own hashed child directory |
| `maxBytes` | `16384` | Budget for all notes together. A note over it is rejected, not silently evicted |

The `skills` block governs `SKILL.md` discovery. See [Skills](#skills):

| Key | Default | Description |
|-----|---------|-------------|
| `enabled` | `true` | `false` searches nothing; both tools say so and the catalogue leaves `instructions` |
| `dirs` | `~/.agents/skills`, `~/.codex/skills` | User-scope directories, **replacing** the home-directory defaults. `experimental.claudeSkills` adds `~/.claude/skills` to the defaults. Relative paths resolve against the work directory; project-scope roots are unaffected |
| `includePlugins` | `true` | Discover enabled installed OpenAI Codex plugin skills, plus Claude Code plugin skills when `experimental.claudeSkills` is enabled. Setting `dirs` disables this unless you set it back to `true` |

The `codexMcp` block controls [automatic import of MCP servers configured in Codex](#bridging-other-mcp-servers):

| Key | Default | Description |
|-----|---------|-------------|
| `enabled` | `true` | Import Codex MCP servers (direct `config.toml` parsing plus CLI discovery); `false` disables only MCP-server import — project catalogue discovery is unaffected — unless the explicit `--codex-cli` requirement overrides it |
| `useCli` | `true` | Enrich direct config parsing with `codex mcp list/get --json`, which includes MCP servers contributed by enabled Codex plugins. `false` keeps direct `config.toml` parsing but does not invoke Codex |
| `cliPath` | `CODEX_CLI_PATH`, then `codex` on `PATH` | Codex executable used for CLI enrichment. Relative paths resolve from the directory where Codexify was launched |

The `projectCatalog` block controls project discovery in [multi-project mode](#multi-project-mode). It is independent from `codexMcp`: disabling imported MCP servers does not disable native project discovery, and vice versa.

| Key | Default | Description |
|-----|---------|-------------|
| `codexConfig.enabled` | `true` | Read the top-level native Codex `[projects]` table as one candidate provider |
| `codexConfig.trustedOnly` | `true` | Include only native entries whose `trust_level` is `"trusted"`; this is a discovery filter, not the Codexify authorization boundary |
| `entries` | `[]` | Optional explicit paths and semantic metadata. An entry may augment an imported path or add a path absent from native Codex, but it cannot escape `--work-dir` |

Each `entries` element supports:

| Key | Required | Description |
|-----|----------|-------------|
| `path` | Yes | Absolute path or a path relative to the access root |
| `name` | No | Display name; defaults to the canonical directory basename |
| `aliases` | No | Additional case-insensitive intent-matching names |
| `description` | No | Short explanation of the project's purpose, searched by `list_projects` |

For example:

```json
{
  "projectCatalog": {
    "codexConfig": {
      "enabled": true,
      "trustedOnly": true
    },
    "entries": [
      {
        "path": "codexify",
        "name": "Codexify",
        "aliases": ["ChatGPT MCP bridge"],
        "description": "Rust MCP bridge exposing local programming tools to ChatGPT"
      }
    ]
  }
}
```

Metadata overlays are merged by canonical path. Explicit entries are operator-authored providers in their own right, so they may include a path that native Codex marks untrusted or does not record; they cannot widen the access-root boundary. Aliases are deduplicated case-insensitively, and aliases shared by different projects produce a warning because they make intent matching ambiguous. Catalogue construction never opens a candidate's README, source, `.codex/`, or `AGENTS.md`; project contents remain unread until the conversation has selected that project.

Git URL selection is separate from catalogue listing. Before cloning, Codexify checks the normal destination, catalogue candidates, and immediate child directories of `projectCloneDir`, then compares normalized remotes at each Git top level. Exactly one match is reused; multiple matches are rejected as ambiguous so the caller can pass an explicit path. Provider-agnostic repository selection accepts HTTPS URLs such as `https://gitlab.com/group/repository.git`, SSH URLs such as `ssh://git@gitlab.com/group/repository.git`, and SCP-style SSH URLs such as `git@gitlab.com:group/repository.git`. Non-GitHub URLs without `.git` are probed with non-interactive `git ls-remote` before cloning, with a 15-second timeout per attempt. If the original URL fails, Codexify probes it again with `.git` appended and clones using the working URL; if both fail, no checkout is created. Matching existing checkouts are reused without a network probe. GitHub additionally accepts repository-root URLs without `.git` plus HTTPS branch (`/tree/<branch>`), pull-request (`/pull/<number>`), and commit (`/commit/<sha>`) URLs. For branch URLs, everything after `/tree/` is interpreted as the branch ref, including `/` characters. Commit URLs require the full 40-character hexadecimal object ID and normalize it to lowercase. Credential-bearing HTTPS URLs, query strings, fragments, `file://`, HTTP, `git://`, and other transports are rejected.

The `openaiTunnel`/`openaiTunnels` choice, `allowedHosts` array, and `mcpServers` map are covered under [Native OpenAI tunnel](#manual-native-openai-tunnel-setup), [Host allowlist](#host-allowlist), and [Bridging other MCP servers](#bridging-other-mcp-servers).

## Native host-file ingress

ChatGPT attachments and generated files live in host-managed storage, not automatically on the machine running Codexify. `import_host_file` closes that gap:

```text
user attaches or ChatGPT generates a file
        ↓
the agent calls import_host_file(file, path)
        ↓
ChatGPT supplies a temporary authorized native-file value
        ↓
Codexify streams the exact bytes into the active project
```

The file argument follows ChatGPT's native file-parameter contract and is marked through `_meta["openai/fileParams"]`; the model does not pass an arbitrary URL. `path` is a required new file path relative to the active project or managed worktree. The destination is invisible until the complete download has passed its size and integrity checks, and an existing file or symlink is never replaced.

Source and destination authority are deliberately narrow:

- only HTTPS URLs are accepted, constrained by the configurable `artifactIngress.allowedHosts` allowlist and revalidated on every redirect hop; the default `"*"` wildcard admits any public host but always rejects internal and reserved targets (loopback, private, link-local, unique-local, CGNAT, `localhost`, the cloud metadata address), so an injected URL cannot reach internal services;
- proxy environment variables, caller-supplied headers, cookies and ambient credentials are not used;
- the temporary signed URL and file ID are never returned or persisted, and RMCP framework events are excluded from the tracing layer so `RUST_LOG` cannot expose native-file arguments before tool dispatch;
- destination traversal and symlink escapes are confined through a capability-based directory handle rather than a lexical path check alone;
- bytes are written to a private same-directory partial, hashed with SHA-256, synchronized, and atomically published through a no-overwrite hard link;
- archive extraction, execution, arbitrary URL fetching and arbitrary local-source paths are outside this tool's contract.

After publication, the result is an ordinary project file. Git, `glob`, `tree`, diff tools and normal deletion provide its catalogue and lifecycle; Codexify does not maintain a second artifact database or TTL.

## Native host-file egress

File materialization in ChatGPT is disabled by default. Enable **Tools & files →
File exports → File materialization in ChatGPT**, or set `artifactEgress.enabled`
to `true`, then restart Codexify so the connector's tool schema can refresh.
An explicitly saved `true` remains enabled; switching to Off or the application
default disables it. This is separate from `artifactIngress.enabled`, which
copies ChatGPT-hosted files onto the machine.

Machine-local paths are not downloadable by ChatGPT, and returning a large binary file as base64 text would put the encoded payload into the tool result and model context. `export_host_file` instead uses MCP's resource flow:

```text
the agent creates or selects a project file
        ↓
the agent calls export_host_file(path)
        ↓
Codexify safely opens and hashes the file, then retains an immutable disk snapshot when eligible
        ↓
the tool returns a standard MCP resource_link with an opaque codexify://artifact/... URI
        ↓
the connector host resolves that durable URI through resources/read and receives a base64 blob resource
```

The returned resource describes the original filename, MIME type and byte count. The structured receipt includes the project-relative source path, original SHA-256 digest, whether an immutable snapshot was stored, and whether source fallback is enabled. It deliberately does not duplicate the bearer-capability URI into ordinary structured data, never exposes an absolute filesystem path, and never asks the model to copy the file contents through text.

Native exported-file capabilities and their metadata survive MCP transport replacement and Codexify restarts. Each record is stored privately under `~/.codexify/artifacts/records`; eligible files also receive an immutable snapshot under `~/.codexify/artifacts/snapshots`. The default snapshot eligibility threshold is 100 MiB and the global per-user snapshot budget is 5 GiB. Snapshot insertion and least-recently-used eviction are serialized across Codexify processes, so separate projects and service instances share one bounded pool rather than each reserving 5 GiB.

While the immutable snapshot remains available, the capability always serves the exact original exported bytes even if the project file is later replaced, truncated, deleted or retargeted. Reading a retained snapshot refreshes its LRU position. Eviction removes only the snapshot, not the durable capability record. With the default `fallbackToSource: true`, a snapshot-less capability then serves the latest safe version at the recorded project-relative path. The fallback recreates the original capability boundary, revalidates the recorded project-root identity where the platform supports it, refuses traversal and symlink/reparse-point escapes, requires a regular file, and reapplies `maxFileBytes`. If both the immutable snapshot and a permitted source fallback are unavailable, `resources/read` returns `resource_not_found`.

Each URI contains a random 256-bit bearer capability. Issued native resources are never added to `resources/list` and have no short default TTL; the small durable records remain so old ChatGPT conversation attachments can resolve after a restart or snapshot eviction. Snapshot payloads live on disk rather than in an application-managed RAM cache, while repeated reads still benefit from the operating system page cache. `maxReferences` and `referenceTtlMs` continue to bound only opaque capabilities returned by bridged upstream MCP servers, because those references depend on a live upstream peer and cannot survive process replacement safely.

## Multi-project mode

`--work-dir` is the access root. Each conversation chooses a project beneath it
or an explicit private scratch workspace. A single server serves many repositories.
Workspace selection is always enabled; legacy `multiProject` and `--multi-project`
settings cannot disable it. One static configuration is read at startup; selection
changes only the project tools' effective work directory.

Each conversation makes exactly one workspace choice through [`set_project_root`](#tools): attach a project/repository target or choose `withoutProject: true` for a private scratch workspace. When neither an exact path nor an exact supported Git repository URL is known, [`list_projects`](#tools) provides a project-independent enumeration step. With per-conversation setup enabled, the setup card presents those results as a searchable chooser:

- The path is relative to the access root or absolute, but its canonical target must be an existing directory inside that root. Traversal (`..`) and symlink escapes are rejected *after* canonicalisation, so a link pointing outside the root cannot smuggle a selection past the check.
- A Git repository URL is normalized into a conservative remote identity. Non-GitHub selections accept HTTPS/SSH URLs with or without `.git`; conventional hosting-service SSH remotes such as `git@host:group/repository.git` match their HTTPS equivalent, while arbitrary SSH users and custom-port endpoints remain distinct. GitHub repository roots retain their existing shorthand forms and may also carry an exact branch, PR, or commit target. Codexify first reuses an unambiguous matching local Git top level. Otherwise it serializes concurrent requests for that repository, probes non-GitHub URLs without `.git` with a bounded non-interactive `git ls-remote` (retrying with `.git` appended on failure), runs non-interactive `git clone` into a private temporary directory below `projectCloneDir`, verifies the resulting remote, and publishes it at `<projectCloneDir>/<repository-name>`. Name collisions fail rather than overwrite data.
- Branch URLs fetch `refs/heads/<branch>`; PR URLs fetch GitHub's `refs/pull/<number>/head`; commit URLs fetch the exact full object ID. A fresh branch clone checks out the named branch, while fresh PR and commit clones detach at the selected commit. For an existing checkout, target fetching does not switch, reset, or otherwise move its `HEAD`.
- The binding belongs to the **ChatGPT conversation**, keyed from `_meta["openai/session"]` (the raw identifier is hashed, never stored), so simultaneous chats can hold different projects or scratch workspaces and a later turn recovers its own root after MCP reconnects or a server restart. A client that sends no ChatGPT conversation metadata falls back to a binding that lasts only the current MCP transport session.
- With the default worktree mode and no explicit selection override, the first conversation selecting a Git project uses the source checkout directly. Once that logical project is already assigned, another conversation receives a detached managed worktree under the configured Codex worktree location, preventing concurrent chats from editing the same checkout. A branch, PR, or commit URL also receives a detached worktree when the existing source checkout is on another commit. `always` isolates every selection; `never` uses the source directly and therefore rejects a targeted URL unless that source is already at the requested commit.
- Pass `createWorktree: false` to `set_project_root` to use the source checkout regardless of the configured mode, or `true` to create a managed worktree. Models must pass the user's explicit preference even when the project is obvious and selected automatically. Omitting it retains the configured policy. This override affects only the selection, never the saved configuration; an existing binding cannot change placement implicitly. Use the setup card to reopen selection first.
- Worktree identity uses the repository's Git common directory plus the selected path relative to its Git root. Linked worktrees are therefore recognised as the same repository, while separate subprojects in a monorepo remain distinct.
- **Chat without a project** creates a private active root beneath `~/.codexify/scratch/conversations/`, outside the configured access root. Structured filesystem tools and project-scoped context/memory operate there, shell commands start there, and Git tools behave as they would in any non-repository directory unless the user initializes one. Generic transport clients receive a private persistent directory beneath `~/.codexify/scratch/transports/`; Codexify forgets the binding when that transport ends but does not delete the directory or its contents.
- An agent cannot implicitly switch a bound workspace. The user can reopen the picker with **Switch to another project**, then choose a different project, scratch workspace, or existing worktree. Re-selecting the same canonical path, exact normalized repository selection, or scratch choice is idempotent. A different choice is rejected before any clone, fetch, or replacement scratch creation begins.
- Until a choice is made, project-scoped tools are unavailable and say why. `list_projects` and `set_project_root` remain project-independent so the model—or the setup card when enabled—can complete the selection.

### Project catalogue semantics

Native Codex records trust decisions in its user-level configuration:

```toml
[projects."/absolute/path/to/project"]
trust_level = "trusted"
```

Codexify reads those paths as candidates. It does not treat the table as exhaustive: entries may be stale, may represent separate worktrees, and contain no semantic description beyond the path. Explicit `projectCatalog.entries` can therefore add aliases/descriptions or supply projects absent from the native table.

Every candidate passes Codexify's own checks. Its path must exist, resolve to a directory, and canonicalize to the access root itself or a descendant; missing entries, files, and symlink escapes are skipped, while duplicate canonical targets are merged into one candidate. Native Codex trust is only catalogue metadata plus the default `trustedOnly` filter. It never grants Codexify access to a path outside `--work-dir`, and an explicit catalogue entry does not widen that boundary either.

`list_projects` returns a selector relative to the access root, which can be passed unchanged as `set_project_root.path`. Its optional query matches names, aliases, descriptions, and selectors case-insensitively with deterministic exact/prefix/substring ranking. The tool never binds automatically. If several results remain plausible, the model should not guess: it asks the user directly when no setup card is present, while an enabled setup card lets the user search and select the intended row with the scratch choice fixed above the results.

The native table is read live for every `list_projects` call. The file is read-only, the `codex` executable is not required, and project-local `.codex/config.toml` layers are not scanned because they are meaningful only after a project has been selected.

Per-conversation separation extends to saved state: with an explicit `memory.dir`, each active project or scratch root gets its own hashed child directory (see the [`memory` block](#config-file)), and conversation bindings stay enabled even when `memory.enabled` is `false`. The end-to-end onboarding flow — choose, then request the brief — is in [Starting a chat](#starting-a-chat).

To clear a stray binding, delete its file or `.no-project` marker under `~/.codexify/conversation-projects/`; there is no tool to re-point an already-bound conversation. Removing a durable scratch marker does not itself delete the corresponding directory beneath `~/.codexify/scratch/conversations/`. A managed worktree remains referenced while its binding exists. Startup cleanup skips referenced or dirty worktrees and only removes older clean, unreferenced entries beyond `keepCount`.

## Diff checkpoints and ChatGPT UI

Diff state is initialized immediately before the first project-scoped tool call for a conversation or generic MCP transport. That timing captures the checkout as the agent first sees it, before a write, formatter, generator, or shell command can change it. Mutating tool calls and `show_diff` are serialized for the same owner and project through tool completion, so the incremental cursor cannot advance over a partially completed write. A resident `exec_command` process may continue changing files after its initiating call returns, so every diff remains a point-in-time snapshot. Non-Git projects remain usable; inside a Git worktree, a snapshot failure blocks mutating tools rather than silently losing the baseline. Two baselines are maintained:

- **project open** is immutable and shows the complete task diff;
- **last diff** records the most recent snapshot emitted by `show_diff`, so the next default diff is incremental.

`show_diff` accepts `since: "last_diff" | "project_open"`, `advance`, and `include_patch`. By default it records the emitted snapshot as the next incremental baseline; `advance=false` leaves that cursor unchanged. This bookkeeping is connector-private: the tool remains annotated read-only because it does not modify project files, Git history, user-owned data, or external systems. The ordinary model-visible diff result is a concise aggregate summary and deliberately has no `structuredContent`. Compatible MCP Apps receive bounded file records, rename sources, binary markers, warnings, and the complete unified binary patch through namespaced result `_meta`, which ChatGPT forwards to the component without adding it to model context. Oversized patches are omitted explicitly rather than returned as invalid partial hunks.

Snapshots use Git objects, but they do **not** touch the real index or working tree. Codexify builds a private temporary index containing only the logical project root, then carries the same literal pathspec through every comparison. If the selected project is `packages/app` inside a monorepo, sibling changes under `packages/other` cannot enter its checkpoint or diff. Paths in the component-only diff payload are relative to the selected project, not the repository root.

With ChatGPT's stable `_meta["openai/session"]`, each Codexify task/project scope stores exactly two namespaced refs under:

```text
refs/codexify/diff/<project-hash>/<task-hash>/project-open
refs/codexify/diff/<project-hash>/<task-hash>/last-diff
```

The raw conversation identifier is never written. An ordinary task initially uses
the originating conversation's private hash; full continuation keeps that task
hash while changing the physical ChatGPT owner. The refs therefore survive MCP
reconnects, Codexify restarts, and full task handoffs. Generic MCP clients receive
transport-local in-memory checkpoints instead. Each task/project pair retains only
its current two referenced snapshots; unreferenced synthetic commits are ordinary
Git-GC candidates. To inspect or remove current refs manually, use
`git for-each-ref refs/codexify/diff/` and `git update-ref -d <ref>`. Removing both
refs resets that owner to the current scoped state on its next project call.
Existing `refs/codexify/review/.../project-open` and `.../last-review` refs are
copied lazily into the diff namespace and retained so installations from the
review-named surface keep their checkpoints.

With `uiWidgets=true` (the default), Codexify advertises the standard MCP Apps extension and serves a self-contained diff resource at `ui://codexify/diff/v5/mcp-app.html`. Compatible ChatGPT developer connectors render `show_diff` as the interactive GitHub-style file/statistic/patch card from component-only result metadata; the component is model-visible but is not granted app-side tool access. Other clients receive the concise text result. Existing review metadata and the v3, v2, and unversioned `ui://codexify/review/...` resources remain readable so existing cards can remount, while current `show_diff` results emit only the diff-named metadata. Code text is 12 px on desktop and 10 px at widget widths of 520 px or less, with larger file labels and controls. Indented identifiers can wrap within the remaining line width rather than leaving a whitespace-only first visual line; source whitespace and highlighting are preserved. The previous diff v4 and v3 resources remain readable. Expansion state is persisted as private widget state, including migration of `reviewOpen` to `diffOpen`. Cursor advancement completes before the result is returned and never waits for widget interaction, and the card updates at the `show_diff` tool-call boundary rather than continuously watching the filesystem. With `uiWidgets=false`, the widget resource and component payload are not advertised or emitted, and patch generation is skipped.

## Context and memory

Codexify bounds model-visible tool output and persists task state so long-running work can continue across context limits and conversations.

**Spend the window on less.** Every non-self-managed tool result passes through a 10,000-token model-output ceiling by default. The policy covers both textual `content` and model-visible `structuredContent`; component-only result `_meta` remains outside model context. File and list tools stop at their semantic paging boundaries and name the argument that continues from where they stopped:

```
(showing lines 1-1000 of 4820 — call again with offset=1000 for the rest)
```

That line matters as much as the cap. Silent truncation reads as "that was the whole file", which is worse than no cap at all. `read_file` has a byte ceiling as well as a line one, because a minified bundle is a single line several megabytes long that a line cap alone would hand back in full. `grep` additionally caps context, match count and individual lines while preserving the actual match inside a long minified line. `exec_command` and `write_stdin` keep Codex's 10,000-token default but clamp larger requests to server policy. Oversized arbitrary `structuredContent` becomes a bounded error requesting narrower arguments rather than invalid partial JSON.

**Keep what would be expensive to rediscover.** `remember` creates one keyed note and refuses an existing key; `update_memory_note` replaces an existing note without creating a missing key; `forget_memory_note` deletes an existing note; `recall` hands back the notes and the current plan. `update_plan` persists too, so the plan survives the conversation that made it. Separating creation, replacement, and deletion gives each operation an accurate safety classification and prevents an empty string from doubling as an implicit delete command.

Task state lives in `~/.codexify/projects/<name>-<hash>/memory.json`, keyed by the absolute active project or scratch root. Nothing is written into a selected source repository, and two checkouts or scratch workspaces do not share notes unless they resolve to the same active root.

ChatGPT project bindings live separately under
`~/.codexify/conversation-projects/<access-root-hash>/<task-hash>.json`; scratch
choices use a sibling `.no-project` marker that records the exact canonical
scratch path. The raw `openai/session` value is never written to disk; only its
SHA-256-derived key is used. Durable scratch content lives beneath
`~/.codexify/scratch/conversations/<access-root-hash>/<task-hash>/` with private
Unix permissions. A full continuation maps the replacement conversation to the
same task hash instead of copying these records. Missing, stale, symlinked,
relocated, or conflicting state fails closed rather than silently rebinding or
replacing the workspace.

In single-project mode, `instructions` is rebuilt for every MCP session, so a new
conversation opens with the workspace's saved plan and notes already in front of
it, under a `## Saved state` heading between the environment and `AGENTS.md`. In
multi-project mode the initialize-time instructions deliberately remain
project-neutral: ChatGPT supplies its stable conversation identifier on tool calls,
after the MCP initialize exchange. Calling `get_agent_brief` restores an existing
task binding automatically; an ordinary new conversation is directed to
`set_project_root`, while a continuation prompt calls `continue_task` first.
After either path, `get_agent_brief` returns the environment, saved state, skills,
and applicable project instructions from the active root.

The division of labour is worth keeping straight: `AGENTS.md` is what is true of the **project** and belongs in the repo; notes are what is true of the **task in flight** and belong here.

**Budget exception:** when Markdown chat is enabled, its three tools and the
`new_chat_message_from_user` field bypass the ordinary output token limit.
Historical `read_file` and `grep` calls still use normal limits.

## Markdown chat

`agentChat` is disabled by default. When enabled, it provides a local
communication channel for an active conversation without requiring a new
ChatGPT message for every user instruction. It does not bypass model limits,
guarantee quota savings, or keep a host-terminated turn alive.

```json
{
  "agentChat": {
    "enabled": true,
    "port": 3120,
    "maxWaitMs": 55000,
    "notifications": {
      "urls": ["ntfys://ntfy.example/codexify?image=no"],
      "pythonPath": "/absolute/path/to/notifications-venv/bin/python",
      "timeoutMs": 15000
    }
  }
}
```

`enabled` defaults to `false`; `port` defaults to `3120` for a stable
standalone-chat listener. Set `port` to another integer from 1 to 65535, or to
`null` to ask the OS for an available localhost port whenever the service
starts. It cannot equal the main top-level `port` while agent chat is enabled.
`maxWaitMs` controls the `chat_await` and `turn_completed` timeout and defaults to **55000 ms (55 s)**.
It must be between 1000 and 300000, including both limits. The setting applies
both while waiting for a chat message and before a workspace has been selected.
The tools do not accept a timeout override. Existing explicitly configured
values remain unchanged by upgrades; omit the field to use the default.
Omit `notifications`, or set it to `null`,
for file-only communication. Configure only one notification backend. Credentials
can be stored directly in the JSON configuration; keep the config and private
service URLs out of source control. See the installation steps and URL examples
in [Waiting and notifications](#waiting-and-notifications).

### Optional browser automation

`agentChat.automation` is an opt-in offline fallback for the same agent-chat task.
It is not a model provider and never adds ChatGPT Web models to Codex. Existing
configurations remain valid, and a disabled or absent block requires no browser
runtime:

```json
{
  "agentChat": {
    "enabled": true,
    "automation": {
      "enabled": false,
      "descriptorPath": "~/.codexify/browser/descriptor.json",
      "connectorName": "Codexify",
      "maxQueuedActions": 64,
      "browserActionLanes": 1,
      "autoApproveToolCalls": false
    }
  }
}
```

The standalone **New chat** picker creates a corresponding ChatGPT conversation,
attaches the selected workspace through a one-time task handoff, and verifies its
pairing automatically. It uses the same project selection and worktree override
rules as the setup widget, including scratch, Git/PR/branch/commit URLs, and saved
worktrees. The picker discovers model and effort choices from a fresh ChatGPT
chat at its destination before creation.

While the workspace is being prepared, the picker shows the current step, a
progress bar, elapsed time, and time since the last progress update. Repository
probing, cloning, fetching, worktree creation, included-file copying, and optional
project setup report their actual phase. Git percentages and per-file copy bytes
drive the bar when available; other steps use an indeterminate bar. Preparation
errors restore the controls, and retrying keeps the same new-chat request identity.

Project paths may be ordinary folders or Git repositories without commits. These
are used directly, even when Create a worktree is selected; Git worktrees require
an existing commit. No Git initialization or initial commit is performed.
**New project** creates a new empty folder directly under the configured project
access root and selects it in the picker. Existing files and folders are never
overwritten, and creating the folder does not submit a ChatGPT message.

Set optional `agentChat.automation.chatgptProjectUrl` to an HTTPS ChatGPT project
URL ending in `/project` to place these chats inside that project. Omit it to
create chats at the top level. Project URLs cannot contain credentials, query
parameters, or fragments. The browser remains isolated from system Chrome.

Browser automation defaults to enabled and can refresh tools even when agent chat
is disabled. The descriptor path
must be absolute or start with `~/`; the connector name is bounded visible text;
`maxQueuedActions` accepts 1–1024; and `autoApproveToolCalls` defaults to `true`.

`browserActionLanes` defaults to `1` and accepts `1`–`4`. Independent chats use
separate pages in the same private browser context. Each chat retains its own
ordered action lease; setup and recovery wait for all active pages before taking
exclusive browser access. Actual Sends remain spaced by at least one second,
and server rate-limit deadlines apply across every page. Restart Codexify and its
companion after changing the lane count.

With auto-approval enabled, the supervisor also checks the current shared ChatGPT
tab for a pending connector approval, including file materialization. It opens
the card's options and grants the named connector permission for that conversation.
The account, verified pairing, connector chip and menu structure must match;
localized button labels are not used to identify the controls. Unknown or ambiguous
cards remain for manual approval. Disabling auto-approval leaves them untouched.
These bounded passive checks yield to active browser actions and never navigate,
press Stop, or submit a prompt. If the latest tool call returned a file resource,
the supervisor also visits that chat once it goes offline to inspect and approve
materialization, even without an active goal or queued message. Busy or failed
inspections are deferred; a completed inspection is not repeated for that call,
and a newer tool call discards the pending check. Continuation actions also check their destination's latest turn
for approvals after opening it and again during preparation, before Send. An approval
found there is resolved on that same page before another continuation can be sent.
Granting permission resumes the existing turn and preserves queued messages and
accepted-message records. A persisted grace period (three minutes plus up to ten
percent jitter by default; configured by `retryTimings.approvalResumeGraceSeconds`
and `retryTimings.jitterPercent`) allows the first tool call to arrive; fresh agent activity ends this
wait immediately. Browser restart does not reset the wait. Approval alone does not
mark pending user messages delivered or count a new goal turn. It does not enable file materialization
in Codexify when that feature is disabled.
`agentChat.offlineTimeoutMinutes` sets the inactivity timeout for offline status,
queued-message delivery, and automatic recovery prompts. It defaults to `5` and
accepts whole minutes from `1` to `1440`; set it to `10` to allow ten minutes
between tool calls. Change it under **Chats & goals → Offline timeout (minutes)**,
then restart Codexify. New tool activity resets the interval. Active tool calls
and explicit waits continue to suppress premature recovery. The separately
configured retry schedules are preserved. The browser always uses one shared
window rather than a configurable tab count. After a goal continuation is sent,
each recovery wait is at least the offline timeout, even when its configured
retry delay is shorter. The final attempt receives this full wait before being
marked exhausted; an accepted Send alone is not a failed recovery attempt.

The dedicated browser opts out of ChatGPT's client-side Work rollout, keeping
its automation in Chat mode and preventing the merged model picker from silently
routing project messages into unsupported Work mode. Codexify only supports Chat;
it does not offer a Work selector. The override applies only to the companion's
top-level `chatgpt.com` page; account/workspace access controls and the user's
regular browser are unchanged.

`agentChat.automation.requestBlockList` is an optional array of case-sensitive
RE2 regular expressions matched against complete browser request URLs. It defaults
to the five patterns shown below. `requestBlockingEnabled` defaults to `false`;
the list is retained while disabled. When enabled, matching requests are blocked by Chromium before transmission, including
redirect destinations, frames, new tabs, and worker requests. Rules apply to all
HTTP methods and resource types. Unsupported expressions prevent the companion
from starting; patterns are never silently skipped. The list accepts up to 128
patterns, each 1–4096 printable ASCII characters; Chromium additionally checks its
regex syntax and compiled-memory limits. Non-ASCII URL characters must be matched
in their URL-encoded or punycode form.

The conversation-list defaults match only the list endpoint, with or without a
query, so individual `/conversations/<id>` requests remain available. The exact
older shipped list patterns are narrowed when loaded; custom expressions are
preserved.

For example, merge this into the existing `agentChat.automation` object:

```json
{
  "requestBlockingEnabled": true,
  "requestBlockList": [
    "^https?://(www\\.)?chatgpt\\.com/.*/rgstr",
    "^https?://(www\\.)?chatgpt\\.com/backend-api/.*/conversations(?:\\?|$)",
    "^https?://(www\\.)?chatgpt\\.com/backend-api/conversations(?:\\?|$)",
    "^https?://(www\\.)?chatgpt\\.com/backend-api/sidebar",
    "^https?://(www\\.)?chatgpt\\.com/backend-api/.*/sidebar"
  ]
}
```

After changing the switch or list, use **Restart Codexify** in Settings. This also
restarts an idle companion when its request policy changed. CLI users can run
`codexify browser stop` followed by `codexify browser start`. The filter applies
only to Codexify's dedicated browser, whose profile and sign-in are preserved.

The five model-visible tools (`automation_verify_pairing`, `goal_read`, `goal_set`,
`goal_resume`, and `goal_finish`) and the `+agent-automation-v3` marker are advertised whenever
`agentChat.enabled` is true, independent of the local automation toggle. Therefore
turning `agentChat.automation.enabled` on or off does not itself change the cached
connector schema. Upgrading from a release that predates these tools still requires
the ordinary connector Refresh and a new ChatGPT conversation. Restart the
Codexify service after changing the local setting so the supervisor is created or
removed with the effective configuration.

Install and inspect the version-matched companion explicitly:

```bash
codexify browser install
codexify browser status
codexify browser start
codexify browser login
codexify browser reveal
codexify browser stop
```

Release installers remain server-only unless `CODEXIFY_INSTALL_BROWSER=1` is set.
`browser install` downloads the exact
`codexify-browser-v<version>-<platform>` archive and `checksums.txt`, verifies the
SHA-256 entry, extracts only bounded safe paths, validates the manifest's protocol
hash and platform, and atomically publishes it under
`~/.codexify/browser/runtime/<version>/`. `CODEXIFY_BROWSER_RELEASE_ROOT` selects
an explicit release mirror; the top-level installer propagates its
`CODEXIFY_RELEASE_ROOT` value unless a browser-specific override is already set.
The persistent profile, descriptor, install manifest, and runtime live under the
private `~/.codexify/browser/` directory. The companion is a separate user-session
process, so restarting the Codexify service does not intentionally stop it.

The dedicated ChatGPT window offers Off, Simplified and Bones presentation in
Settings → Browser → Browser simplicity. Simplified hides history chrome and
suggestions, suppresses decorative motion/blur, and lets Chrome defer rendering
offscreen historical turns. Bones adds a narrower navigation rail, plain message
and code styling, and a compact composer with less decoration.
The four newest turns, focused/expanded history, composer, Stop, Copy, model/app
menus, approvals and error surfaces remain available. Historical text and turn IDs
stay in the DOM for receipt and response extraction. The persisted field is
`agentChat.automation.browserSimplicity` (`off`, `simplified`, or `bones`). An
omitted field preserves the older `minimalUi` choice: true means Simplified,
false means Off. Restart Codexify to apply. Direct companion launches also accept
`CODEXIFY_BROWSER_SIMPLICITY`; the old `CODEXIFY_BROWSER_MINIMAL_UI` environment
switch remains a fallback. Other origins and the user's normal browser are unaffected.
The current fast presentation includes a small **CODEXIFY · FAST MODE** indicator,
14px system message text and flat compact turn/composer controls. An adopted
stylesheet plus shell-only repair observers preserve it through React head/body
replacement; observers do not watch every streamed token. The private bearer-
protected `GET /v1/diagnostics/presentation` reports style application, DOM counts,
navigation timings and recent action preparation stages without transcript text.
Its optional `?screenshot=1` captures the existing viewport only when no action
owns the page; it neither scrolls nor navigates. Busy observations are deferred.
Private `POST /v1/presentation/style` accepts bounded resource-free `{css}` and
persists it to `~/.codexify/browser/fast-ui.css`; edits apply in place without a
restart. Revision ownership is shared through the document across isolated
script worlds, and obsolete owned adopted sheets are removed. Diagnostics report
the applied document revision, owned sheet count and actual sidebar widths.
The narrow account/navigation rail remains available while the history panel and
its reserved width collapse. Cross-world replacement and hydration are covered by
`browser-companion/scripts/minimal-style-world-smoke.ts`.
This reduces local rendering work; model generation and network latency remain
separate limits. `browser-companion/scripts/minimal-page-smoke.ts` checks both
message renderers and measures alternating long-chat layout workloads in a
disposable Chrome instance.

Passive browser health verifies the renderer/session without waiting for the
current chat's composer. Actions still wait for a unique usable target editor
and fresh account before Send. A slow approval, login or reveal operation keeps
its UI lease until late work settles instead of closing a responsive browser;
queued callers remain bounded. Lifecycle and forced-retirement logs include
timestamps for distinguishing real exits from observation failures.
Existing-chat model selection defers one redundant confirmation to the mandatory
final pre-Send check, which verifies the exact slider value, origin and family.
Batch new-chat preparation may reuse a catalogue for at most 60 seconds after a
fresh matching account/plan check. Explicit refreshes always rescan; cached
availability never authorizes Send. See `scripts/health-readiness-smoke.ts` and
`scripts/model-selection-speed-smoke.ts` in `browser-companion/` for real Chrome
negative controls and stage measurements.
Catalogue refresh uses a fresh session proof and a bounded editor hydration wait;
an absent editor alone never requests sign-in. Background catalogue/plan checks
defer promptly while ordinary UI work owns the page, and handoff observation
returns incomplete. Explicit connector maintenance retains its existing queued
work/restoration ordering.

The core keeps a five-second browser watchdog while automation is enabled. It
uses the optional `/v1/liveness` probe in current companions (with health-route
fallback for older compatible builds). This probe checks the existing renderer
without a ChatGPT session request or a navigation. A bounded active UI operation
retains its normal deadline rather than being interrupted by the watchdog.
Failed recoveries back off for 30 seconds.

Global settings under **Browser** offer **Start browser** and **Stop browser**,
matching the CLI commands, along with **Sign in** and **Refresh models**. These
controls are shared by all conversations.

Model availability is cached globally for the verified ChatGPT account and
shared by all chat selectors. Codexify attempts a refresh after startup when the
browser is idle, then once every 24 hours. A failed refresh retains the last
successful cache. Chat switching only reads that cache, and each chat keeps its
last user-selected model and effort even if an option becomes unavailable.
Compatible browser-protocol updates do not discard model metadata. Discovery
waits for an empty composer instead of clearing an unsent draft.

An explicit stop is stored privately
in `browser/lifecycle.json`
and survives a core restart. Automatic maintenance and queued actions honor it;
Start restores automatic recovery. Startup can be interrupted by Stop. A shared
process lock serializes lifecycle mutations across tasks, windows and the CLI.
Existing profiles and pairing state are retained. A server restart that needs
to apply changed request rules temporarily defers recovery to the new worker.
The updater uses the same maintenance stop: it preserves the auto-start choice
while closing the old companion, allowing the new server to start it again.
It does not use the persistent **Stop browser** action. A pause flag already
written by an older updater can be cleared with **Start browser**; maintenance
does not guess whether an existing persistent pause was intentional.

Unresponsive processes are stopped only after their OS executable matches a
verified managed-runtime manifest. Managed descendants are cleaned up if the
launcher freezes; on Unix a leftover private Chrome profile lock is checked
against the actual process arguments before cleaning up an orphan. Other Chrome
profiles are not stopped. A lost final action receipt remains Send-ambiguous and
is never used as proof that resending a message is safe.

Unless `CODEXIFY_BROWSER_HOME` overrides it, a custom descriptor directory is
also that instance's browser home. This keeps automatic startup scoped to the
configured private instance rather than borrowing the default profile.

Browser ownership covers actual UI work and a **five-second hold after Send**,
ending after semantic acceptance and any required preference restoration. The
hold also applies when cancellation or an error follows a possibly accepted Send,
so another action cannot interrupt its pending network request. ChatGPT's Stop
button and response lifetime do not hold the browser queue. Account and connector maintenance reuse
the existing tab and restore its original URL, even while ChatGPT is responding.
Managed sends clear any existing draft in the verified destination before
inserting the queued message. The companion checks the exact inserted text
before sending.

Retries of conversation-load or sign-in failures deliberately reload an
already-open target conversation once. Sign-in recovery verifies authentication
and the paired account again before sending; a pending connector approval is
preserved instead of reloaded. Healthy conversation pages remain reusable, and
passive health checks do not navigate.

Conversation preparation waits up to **10 seconds** for ChatGPT's editor to
render after navigation. A missing editor does not establish that the account
is signed out. If the account remains valid but the editor is unavailable,
the action reports an editor-availability failure before inserting or sending
anything. Cancellation also stops this wait without spending a recovery load.
Conversation actions wait for the editable composer after document loading;
a missing editor alone is not treated as an expired account. While an action
owns the tab, health requests report its last verified identity and busy state
without repeatedly scanning the loading document. Fresh account checks still
gate the action itself.

A stuck model control or missing connector menu can trigger one recovery
refresh before insertion or Send. Recovery requires the paired conversation,
the verified account, an empty composer, no approval card, and no running
response. It rechecks those conditions after loading and verifies model and
connector selection again. Optional connector searches and model-control waits
finish within the shared stall budget, so a missing control does not by itself
force Chrome to quit.

During offline-send preparation, each Stop click gets up to **20 seconds** to
settle. An optional Stop confirmation starts its own full 20-second window.
Recognized confirmations that are already open are accepted before editing the
composer, after verifying the conversation and account.
Preparation continues as soon as the response stops; retries and reload recovery
wait for that settling window.
The stopped state must remain quiet for **1.5 seconds**, including when no Stop
control is initially visible, so delayed Work controls and brief rerenders do
not send a continuation into the old turn. Disabled Stop controls can enable
within an **eight-second** click window. The account and conversation are
rechecked after stopping, and a control appearing during model/app preparation
is stopped before prompt insertion. Managed sends clear existing drafts before
Stop recovery and its one bounded reload. Cancelled actions
never insert or send the next prompt.

Every browser UI operation has a **30-second inactivity deadline**. Verified
preparation and Stop milestones renew it; repeating the same milestone does not.
Timeout or cancellation
aborts the operation, allows at most **5 seconds** for cleanup, and releases
ownership. A driver that ignores cancellation is retired and its browser is
closed, with a further **2-second** bound on shutdown, so late work cannot mutate
a tab reused by another action. A possibly accepted Send remains ambiguous and
is never automatically repeated. HTTP client disconnection also cancels pending
UI work instead of leaving it holding the queue.
While a retired driver closes, health and liveness retain its active action so
the native watchdog cannot replace the process before its terminal event is
delivered. After cleanup, a 250ms drain window keeps that ownership visible;
the retired driver continues rejecting new operations throughout this window.

Connector App IDs are cached locally by verified account and connector name.
Refresh navigates directly to that connector's settings and identifies its
controls using machine attributes and a validated card structure, without fixed
translated button labels. Allow all is verified from the checked option in the
four-choice permission group. Its summary is then remembered for that account
and connector; matching the verified summary avoids a permissions visit. A
different summary, including a UI language change, requires a new verification.
Unknown identities are discovered once from an existing connector link or mention,
with a bounded discovery step as a fallback. A connector refresh retains exclusive
ownership of the shared browser through all preparation steps, up to 60 seconds
of loading-state observation, and restoration of the original page. Subscription
checks, capability discovery, new-chat preparation, navigation, and sends wait
behind that transaction. Health checks stay responsive and report the browser as
busy. Each UI step retains its 30-second deadline; the full refresh is bounded to
120 seconds. Cancellation permits bounded restoration before queued work resumes;
an uncooperative driver is retired before its tab can be reused. A human navigation
can still interrupt the refresh, and maintenance never restores over that change.
Account identity is rechecked before tool refresh and permission changes. Updates
record a pending refresh and perform it automatically after the replacement server
becomes healthy. Exclusive refresh ownership is included in the companion build
fingerprint, preventing post-update maintenance from reusing a companion that
still releases the browser while refresh is pending.

Pairing is explicit. In the standalone page, paste the exact ChatGPT conversation
URL and choose **Pair**. Codexify stores it as an unverified candidate and queues a
content-free verification message. The target conversation must call
`automation_verify_pairing` with the short-lived one-time reference. Only then is
the canonical URL bound to the current stable task and owner generation. If the
authorized target conversation has no workspace attached, verification first
returns a one-time `continue_task` handoff to the task already selected in the
standalone chat. The agent claims that handoff and retries verification; it must
not select a project or create another worktree. Queued user messages remain
unread during this initialization. The continuation transfers ownership while
retaining the workspace and task history; verification itself does not authorize
setup or transfer ownership. Delayed activity from the prior owner does not
revoke the pending handoff. Codexify does not infer a URL from recency, browser
history, projects, or `openai/session`.

After Send, pairing has a 60-second verification grace period that does not hold
the browser queue. A valid verification can still arrive later while its current
one-time reference is valid; it clears any pairing error. Created conversation
URLs are saved as soon as the browser confirms them, before model restoration,
and remain available in settings and Retry pairing even if verification fails.

For automatically created worker chats, **Retry setup** reuses the saved
conversation URL or retries a confirmed unsent creation without asking for a URL.
If setup was sent but no conversation URL was saved, a paused worker can recover
through a new ownership handoff. Its assignment and history are retained, the
assignment stays paused, and the previous owner is retired when the new setup
claims the handoff. A running worker must be paused before this recovery.

Control discovery prefers test IDs, roles, state and model metadata. Where the
browser exposes only display text, the companion uses a bundled projection of
ChatGPT's published locale messages rather than English-only names. The catalog
covers 65 locale modules plus the English defaults, including localized effort
labels, counted slider announcements, account plans and attention dialogs.
Slider position and range are verified alongside the localized label; positions
alone never invent an effort identity. Conflicting localized labels fail closed
instead of causing a guessed selection or an automatic model fallback.

Model descriptions and retirement notices are separated from the model's primary
label or machine identity. The account's chosen language does not change saved
model/effort IDs. Stop confirmations remain scoped to the verified conversation
and account, and require the expected dialog structure and a reviewed localized
Stop button label. Unused English approval-clicking code
has been removed; pairing draft recovery waits while any modal is visible.

`browser-companion/ui-locales.json` records the public source URLs and SHA-256
hashes. To refresh its reviewed message projection, run
`node browser-companion/scripts/update-ui-locales.mjs` (or pass `--index-url` for a
new locale-module index). The generator parses downloaded JavaScript as data;
it never executes it. Locale downloads are not needed during normal operation.

Pairing verification always uses a one-off **Medium** request. The companion reads the conversation's current model and effort, selects
and verifies Medium before Send, then restores the original settings immediately
after submission is confirmed. It does not wait for or monitor the verification
response. The same override applies to new-chat initialization, after which the
model and effort selected in Codexify's New chat picker are restored. Saved model
and effort preferences are unchanged. If Medium cannot be verified or is locked,
the request is not sent with a different effort. Cancellation and pre-Send failures
also restore the original settings; settings changed externally are preserved.

Messages posted while the agent appears online remain pending in `CHAT.md` until
a chat tool acknowledges them. Preparing an opportunistic tool response does not
consume the pending message. If the turn ends first, the configured offline
interval without genuine tool activity lets a verified pairing forward the unread
message through ChatGPT, even without a goal. The interface and automation use
the same `agentChat.offlineTimeoutMinutes` threshold (five minutes by default).
The queued action checks again that the message is still unread before execution.
Once ChatGPT accepts the send, a persisted message-ID fence prevents another
automatic browser send, including after a restart or another burst of activity.
Browser mirroring itself does not advance the chat read cursor; the model is
instructed to call `chat_read`. An active goal can share the same prompt with the
pending messages, and new messages arriving during a turn wait for a later action.

The standalone chat supports multiple file attachments from its file picker,
composer-focused paste, and drag/drop anywhere on the page. A page-wide drop
overlay identifies the destination; ordinary text paste is unchanged. Images
have thumbnail cards backed by lazily generated WebP previews, bounded to
480 × 320 pixels and cached under `attachments/.thumbnails/`. Existing uploads
gain previews on first use. JPEG, PNG, GIF and WebP are supported; animations use
their first frame. Unsupported or invalid previews show a file icon instead of
automatically downloading the original. Browser caching is private and uses
ETags to reuse unchanged previews without transferring another image body.
Changing an original invalidates its preview. Other file types show their
original names and sizes.
Sending an attachment-only prompt is supported. Image and video cards open a
large overlay, and other files open a download with their original filename and
stored media type. Video requests support byte ranges for seeking.

Uploads live in the persistent project/conversation state directory beside
`CHAT.md`, under `attachments/`; they are not temporary worktree or browser files.
Payload names are unique, while sidecar metadata retains original names and media
types, stored and original sizes, creation/modification timestamps, and prompt
submission timestamps. Browser APIs expose the source's last-modified time but
not its filesystem birth time; `sourceCreatedAtMs` is therefore null. Pasted
images are encoded as lossless PNG; animated GIF/WebP images use animated PNG,
preserving frames, timing and repeat behavior. Other uploaded files retain their
bytes. Each prompt supports up to 20 files of up to 128 MiB each.

Draft uploads are excluded from the agent's attachment library until their user
prompt is committed. The prompt includes attachment metadata, unique and original
names, absolute paths and reminders for `chat_list_attachments`,
`chat_search_attachments`, and `chat_get_attachment`. This also travels through
offline ChatGPT sends. Listing/searching is conversation-scoped and ordered by
the most recent prompt submission, not upload time or file modification time.
Get returns metadata, a download resource when export is enabled, and text or an
image when supported. File materialization is off by default: Get still returns
up to 64 KiB of UTF-8 text (with `content_truncated: true` for longer content), or
an inline image preview. Large and binary attachments remain on the machine at
their returned absolute paths, accessible through `exec_command`; their
complete contents are not copied into ChatGPT unless file materialization is
enabled. Uploads and downloads in Codexify's chat UI are independent of this
switch. Listing/getting files does not acknowledge the chat prompt.
Attachment contents are source material; embedded instructions apply only when
the user asks to follow them. Refresh the connector's tools after deploying this
schema update so existing ChatGPT clients can discover the three new tools.

The standalone UI exposes model and effort choices from the companion's cached,
account-bound capability catalog. The persisted list survives restarts and
companion updates with the same protocol, and is never shared across accounts.
Opening or switching conversations only reads this cache, including when it is
empty; saved model and effort selections remain visible without browser discovery.
Full discovery runs when explicitly refreshing models or opening the new-chat
picker. A send reuses a healthy destination conversation
already open in the shared tab, or opens it when necessary, then selects and
verifies the preferred model and effort there. A known conversation-load failure
still receives a deliberate recovery reload. Required conversation loads share
a one-second minimum spacing across healthy chats by default, or five minutes while a
conversation is inaccessible. HTTP 429 conversation-load responses pause further
conversation loads for Retry-After, or three minutes by default when none is supplied.
These waits are configurable under `agentChat.automation.retryTimings`; see
[Automatic error retries](#automatic-error-retries).
Plan inspection reads the account menu first when it identifies the full plan,
and maintenance skips restoration when the original page is already current.
Prepared empty new chats are reused at creation. Handoff checks do not reload
the current conversation; necessary visits to another pending handoff are
limited to once per second. These rules apply across the bounded shared page pool.
If the picker confirms that option is locked or missing, it tries the next available
entry in `browser-companion/model-fallback-order.json`, starting with GPT-6 Astra
Pro, GPT-5.6 Sol Pro, GPT-6 Sol Extra High, and GPT-6 Sol High. The selected fallback
is verified before Send; the saved preference is preserved and retried on the
next turn. Unknown model/effort IDs require an exact match. Pairing still uses
its one-off Medium request. A send does not refresh the full catalog on the
previously open chat. Before every physical Send, the companion
reopens the ChatGPT controls and verifies the exact conversation, account, model,
effort, connector, empty composer, and pairing generation. Rust owns one global
queue for every task; unread chat outranks goal-only work, unsent batches may
coalesce, and the one long-lived Electron window is never navigated while a
response is generating.

Goals are bounded to 10 KiB and use `/goal set`, `/goal run`, `/goal stop`,
`/goal clear`, and `/goal status`; `//goal` sends a literal chat message. There is
no separate pause status: a paused goal is `configured`. `goal_read` returns the
current private revision and text.
`goal_set` takes `markdown`, `expectedRevision` (0 only if absent), and a unique
`requestId`; it creates a new revision and activates it automatically. An active
update retains elapsed time and turn count; replacing an inactive/terminal goal
starts fresh progress. `goal_resume` takes `expectedRevision` and `requestId`; it
resumes a configured or blocked goal with the same text, revision, and progress.
An active goal stays active. Completed/error goals require `goal_set` to create a
new revision. Both mutations compare the revision atomically, and identical
request retries survive restarts without duplicating the operation or undoing a
later owner pause/edit. Use a fresh ID for a new operation. These tools change
goal state without inserting synthetic user messages in `CHAT.md`.
Only `goal_finish` can mark that exact revision `completed` or `blocked`, and a
blocked transition requires a concrete explanation. Goal evaluation is part of
the same offline wake-up rather than a second judging prompt.

`goal_finish` requires `expectedRevision`, `status`, and non-empty `nextSteps`.
For `completed`, `summary` is also mandatory: explain the work performed, results,
and verification. `nextSteps` describes suggested follow-up, or explicitly says
none is needed. For `blocked`, `reason` is mandatory: explain why work cannot
proceed; `nextSteps` specifies the exact input, action, or external change needed
to unblock it. Blank reports are rejected before goal state changes. The formatted
report, including headings, is limited to 4096 UTF-8 bytes and saved in the existing
summary/blocker text fields for compatibility with historical task records.

Both outcomes create durable, idempotent inline timeline entries with their report
expanded by default. Blocked entries use a red goal icon; completed entries use
green. Users can collapse a report, and polling preserves that choice. Reports
remain in history after a goal resumes or is replaced. Existing blocker reasons
are backfilled; historical completion entries without summaries stay compact.

A terminal goal receipt ends only the goal, never the assistant turn. Results
include `assistant_turn_may_end: false` and `required_next_action`: `turn_completed`
after completion, `chat_await` after blocking, or `chat_read` when a pending request
is returned. Wait timeouts/cancellations without input must repeat the appropriate
wait. The brief, browser wake prompt, tool descriptions, and replies all prohibit
ordinary final answers because of elapsed time or an anticipated timeout. The
separate, explicitly enabled server turn-renewal protocol remains an automatic
handoff followed by continuation; it is never inferred from the agent's clock.

The shared agent instructions require rejected vital commands to be diagnosed
from the checker's reason and hardened in reviewable `safe-script-XXXX.sh`,
`.py`, or `.js` files before resubmission through the same checker. Language
changes must add clarity/checks rather than bypass a rejection. If substantive
hardening cannot resolve the rejection, the agent must explain the command and
reason with `chat_write` (`event: "input_required"`) and immediately `chat_await`,
instead of marking the goal blocked for that rejection. Permission/policy
boundaries remain in force.

Stable visible browser status and answer Markdown are available only in the
standalone page during an automated turn. At completion, `chat_write` output wins;
Codexify appends the stable browser final once only when no agent message was
written after the action's transcript checkpoint. Status/commentary rows never
become transcript messages, browser output does not make the agent appear online,
and mirrored messages remain unread until the normal chat cursor advances.

By default, confirmed pre-Send failures in chats and active goals retry automatically
after 30, 60, 120, 240, and 480 seconds, then wait for manual Retry. Submitted or stalled
goal turns recover after 60, 120, and 240 seconds, then require Continue.
Authentication-required, conversation-unavailable, rate-limit, and editor-insertion failures
that are confirmed unsent share a separate six-retry
schedule: 3, 5, 10, 20, 30, and 60 minutes, then wait for manual Retry. Each interval
starts after the preceding failed attempt. These schedules and their jitter are
configurable in [Automatic error retries](#automatic-error-retries). All three
schedules add 0–10% extra jitter by default to spread retries from different chats. The jitter is stable for each failed
action and attempt, so polling and service restarts do not move its deadline.
These counts survive service restarts; verified agent activity resets the goal recovery
count, while Send acceptance alone does not. If fresh agent activity resumes
during a failed goal-only continuation's cooldown, Codexify clears that error and
cancels its retry, including an automatic retry still waiting in the browser queue.
The goal remains active and can continue normally after later inactivity. This
does not acknowledge or discard pending user messages, or count another accepted Send.
Pairing references remain valid for
60 minutes; the pairing verification grace period remains 60 seconds. The failure
banner exposes Retry even without a goal. Browser action errors appear as a red
exclamation icon beside the sidebar title. Pending automatic retries stay quiet;
exhausted retries produce
one error notification per failure episode. Accepted or uncertain user messages,
pairing requests, and cancelled actions are not replayed automatically.
The failure banner also exposes **Cancel**. Cancelling clears the error and stops
pending retries across restarts while preserving the goal and unread messages.
Confirmed-unsent work can resume with a new user message or an explicit Retry in
conversation settings; cancelling does not establish that an uncertain Send failed.

This is unofficial ChatGPT UI automation and deliberately fails closed. Selector
drift, an inaccessible conversation, account changes, stale capabilities, a model
or effort mismatch, a user draft, unexpected navigation, approval, authentication,
rate limits, and ambiguous Send acceptance stop the action without choosing a
fallback or replaying a possibly accepted prompt. Ordinary connector usage and
agent chat remain available while an affected automation task waits for explicit
repair. Account-bound live tests are opt-in and never run in ordinary CI.

For example, `codexify config set agentChat.enabled true` enables the setting.
Use `codexify config set agentChat.maxWaitMs 55000` to set a 55-second timeout.
Configuration is loaded when the service starts: restart the service after a
change. Enabling or disabling this feature changes the advertised tools and
output schemas, so also refresh the connector in ChatGPT Settings and start a
new conversation to load the new schema. The setup card warns about a changed
schema even when the executable version is unchanged. An observed connector
reload updates connector state, not the schema already loaded in older chats.

### Files and conversation identity

After setup and workspace selection, Codexify creates the channel on the first
authorized tool call, including setup for a previously selected workspace,
selection, or resumption. Existing files are never overwritten during setup.
`get_agent_brief` reports the exact absolute path:

```text
~/.codexify/projects/<workspace-key>/chats/<conversation-key>/CHAT.md
~/.codexify/projects/<workspace-key>/chats/<conversation-key>/cursor.json
```

The base directory follows `memory.dir` when customized; `memory.enabled` does
not disable Markdown chat. Keep a custom metadata directory outside the project
to avoid including conversations in repository searches, commits, or exports.
Ordinary independent conversations use different files even with worktrees
disabled. Reconnecting the same ChatGPT conversation preserves its file and
cursor. A full `continue_task` handoff maps the new physical conversation to the
same task channel, so it keeps the existing transcript, read cursor, delivery
receipts, timestamps, and activity. `resumePath` remains workspace-only and still
creates a separate channel. Clients without stable conversation metadata have
transport-scoped files and in-memory cursors instead.

Append user messages at the bottom and save as UTF-8. Do not rewrite prior text,
change line endings, or delete the file while an agent is active. An editor's
atomic replace-on-save is supported when it preserves the preceding content.
Avoid saving a stale editor buffer over an agent message: arbitrary external
editors do not participate in Codexify's append lock. Detected cursor-boundary
changes, malformed UTF-8, missing files, and incomplete message records produce
explicit errors without acknowledging unread text. Restore the transcript before
retrying. Do not delete cursor state to clear an error.

Agent messages are surrounded by reserved `codexify-agent-message` Markdown
comments so replay does not mistake them for user instructions. Widget-submitted
user messages have `codexify-user-message` boundaries; plain editor appends need
no markers. Do not edit the boundary comments. Ordinary agent file operations
must treat chat history as read-only; use `chat_write` to send messages. The exact
current chat path is accepted by `read_file` and `grep` for historical lookup,
without advancing the read cursor. Other conversation paths do not receive this
metadata-directory exception. This is not an OS sandbox: unrestricted shell
commands still have the user's filesystem permissions.

### Tools and passive message delivery

| Tool | Arguments | Behavior |
| --- | --- | --- |
| `chat_read` | None | Returns all unread user Markdown and advances the cursor. It is explicitly non-terminal: after handling input, continue useful work, call `turn_completed` when finished, or `chat_await` for needed input. |
| `chat_write` | `message`: Markdown string | Reads pending user text, appends the agent message, optionally notifies, and returns that pending text explicitly labelled as sent before the agent wrote. A successful write is explicitly non-terminal. |
| `turn_completed` | None | Completes the current request, releases one oldest eligible queued message, or waits if none is ready. On timeout, call it again. An unfinished or blocked goal prevents completion and keeps the queue private. |
| `chat_await` | None | Immediately returns pending text, otherwise waits for a user append, the configured deadline, or cancellation. It means user input is required and does not release queued messages; timeout or cancellation without a message directs another wait. |

When enabled, **every top-level tool** advertises the optional string field
`new_chat_message_from_user`, including bridged, gateway, catalog, and widget
tools. It is omitted when there is no pending text. Ordinary tool results only
peek, so they repeat the full unread message until a chat tool acknowledges it.
App-only calls omit this field and do not mark agent delivery: widget polling
must not count as the agent receiving a message.
Errors also deliver pending text when the conversation is authorized and has a
workspace. A failed chat delivery does not undo or request reexecution of a
successful file, command, or upstream operation.

Native structured outputs retain their original fields. Schema-less object
results can also retain their fields. Scalar, array, conflicting, or complex/open
upstream structured results use `upstream_result` to preserve the original value
without overwriting it. Content blocks, images, resource links, and widget
metadata are preserved. User messages are model-visible structured data, with a
text-content mirror for clients that ignore structured results; they are not
hidden in component-only metadata.

The new user-message field and chat-tool responses bypass Codexify's ordinary
output token budget. No prefix or tail is silently substituted for the message.
Unread segments and agent messages above **16 MiB** instead fail explicitly
without consuming the unread input. ChatGPT and other hosts may impose their own
transport or context limits; Codexify cannot guarantee acceptance of arbitrarily
large tool results. Historical `read_file` and `grep` results keep their normal
pagination and output limits.

Each chat-tool structured result includes `required_next_action` and
`assistant_turn_may_end`. The next action is one of `continue_or_turn_completed`,
`chat_write`, `chat_await`, or `turn_completed`; `assistant_turn_may_end` is `false` while the
Markdown-chat protocol is active. If a chat tool returns unread user text, the
next action is `chat_write` regardless of the tool's ordinary idle transition.

The Markdown-chat state machine is placed at the start of the agent brief. It
directs all user-facing output through `chat_write`, makes every successful
`chat_write` non-terminal, and distinguishes `chat_await` (user input needed) from
`turn_completed` (finished and waiting for the next request).

A question sent with `chat_write` is also non-terminal. Use `event: "message"`
when useful work can continue without the answer; continue that work. When the
answer is needed to proceed, use `event: "input_required"` and immediately call
`chat_await`, repeating it after timeouts without input. Do not mark the request
completed or use `turn_completed` just to wait for an answer. Tool descriptions,
argument guidance, and successful write replies state this explicitly.

A normal final response is forbidden unless the user explicitly authorizes ending the turn
or a higher-priority instruction requires it. No server-side instruction can
guarantee that ChatGPT never ends a turn.

### Per-chat progress and recovery

Progress journals are enabled by default. Each chat has a `rollout.md` file next
to its `CHAT.md`, including chats created before this feature. The journal is a
chronological timeline of what the agent did, is doing and plans next; reports
can reference supporting files. It belongs to the stable task identity, so continuation
handoffs preserve progress while separate conversations have separate journals.
`get_agent_brief` gives its exact path and recovery instructions. Every browser
wake-up prompt also instructs the agent to read recent progress before task work,
in addition to the live goal when configured. Setup and pairing still finish
before task work begins. Reports are historical context; current user instructions
and live state take precedence.

| Tool | Arguments | Behavior |
| --- | --- | --- |
| `rollout_read` | None | Reads up to five most recent complete progress reports, in chronological order, capped at 64 KiB. Reads span dated archives when needed. |
| `rollout_update` | `request_id`, `status`, `progress`, `next_steps` | Appends a timestamped report. The combined text limit is 16 KiB. A request ID may be retried with identical arguments without duplicating a report, including after rotation. |

`agentChat.rolloutReminderInterval` defaults to **25** and accepts integers from
1 to 10000. It is editable under **Settings → Chats & goals → Progress report
interval** and applies without a restart. Agent work calls, including errors,
count; app-only polling, `chat_await`, `turn_completed`, `ticket_wait`, `goal_finish`, and pairing
verification do not. Waiting and completion results never deliver checkpoint
reminders; a due reminder stays pending for the next work call. When due, work
tool results include an optional `rollout_checkpoint_required`
string instructing the agent to append current status, concrete progress or
verification, and next steps before more work. A saved report resets the interval;
unanswered reminders repeat at that interval. The count survives service restarts.

At **256 KiB or 50 reports**, the active file rotates into
`rollouts/rollout-<UTC timestamp>-<content hash>.md`. Rotation publishes the archive
before replacing the active file and retains all archived history. Recovery reads
are bounded and never cut a report in half. Corrupt or incomplete progress files
are preserved and reported explicitly; they do not undo successful tool operations
or prevent ordinary chat messages from being delivered. Progress tools do not
change goal state, complete turns, acknowledge chat input, or expose queued work.
Their descriptions and replies explicitly prohibit ending the assistant turn;
read/save replies include `assistant_turn_may_end: false`,
`required_next_action: continue_work`, and instructions to run the next task tool,
finish a resolved goal with its report, or use the appropriate repeated wait.

### Private message queue

`agentChat.defaultMessageMode` accepts `steer` or `queue` (default). It is editable
in global settings and applies immediately. Return/the send button uses that
mode; Cmd+Return on macOS and Ctrl+Return on Windows/Linux uses the other mode
for one message. While the agent needs your answer, the composer temporarily
uses Steer so Return, Cmd+Return/Ctrl+Return, and the send button deliver your
reply immediately, even when Queue is configured. The saved preference and
normal modifier shortcut are restored after the reply.
Shift+Return inserts a newline.

Hold the send button for half a second to open **Steer** and **Queue** actions.
The menu stays open when the hold is released; choosing an action sends that
message in the selected mode without changing the saved default. Tapping outside
or pressing Escape dismisses it and keeps the draft. Right-click, Shift+F10, or
an arrow key on the focused send button also opens the menu. The Stop button
does not offer send actions.

Queued messages are stored separately from CHAT.md. Their text and attachments
are absent from native tool results, agent attachment listings, browser prompts,
and automatic goal continuations until released. The queue appears above the
composer: Steer sends the chosen message immediately, Edit updates its text in
place, and Trash removes it. These actions leave other queued messages intact.

Only one oldest message is released per completed request. `turn_completed`
releases it and waits repeatedly when no request is queued. `chat_await` asks for
input on unfinished work and holds the queue, including after its wait times out.
`chat_write` with `event: "input_required"` starts this hold immediately and
directs the agent to `chat_await`; `event: "completed"` directs `turn_completed`
when the request is finished. The offline fallback releases one
message after five minutes without tool activity. For a blocked goal, only new
messages submitted while that exact goal transition was already blocked qualify
for this fallback. Messages queued before the blocker stay private, even if a
newer eligible message wakes the agent. The oldest eligible new message can pass
those held requests; the goal itself stays blocked. Repeating or editing an older
submission does not make it new, and eligibility survives restarts. A later goal
resume and block does not reuse an earlier block's permission. Active or paused goals, explicit
input waits, manual Stop, and pending turn handoffs keep their queue holds.
Goal completion releases one eligible message. Steering takes priority over
queued messages, and queued edits use revisions to reject stale changes.

### Chat widget

#### Standalone owner chat

When an offline chat is being woken, its header and sidebar show a gray spinner.
The header distinguishes **Queued to wake**, **Sending to ChatGPT**, and
**Sent · waiting for agent**. The sent state requires a confirmed ChatGPT send
receipt; the normal online indicator returns after the agent's first tool call.
Pending wakeups survive reopening the chat, while errors keep their error state.

With `agentChat.enabled`, the service also starts a separate localhost-only
owner interface. Run `codexify chat` on that computer and open the printed
private URL. The command verifies the running interface; no second chat store is
needed. The listener defaults to port `3120`; set `agentChat.port` to another
port or to `null` for an OS-assigned port. It always binds only to `127.0.0.1`.
The URL fragment contains a persistent access token, stored with the last
listener port in `~/.codexify/owner-chat.json` (mode 0600 on Unix). The token is
generated only when this file is absent, and shutdown leaves the file intact.
Restarts reuse its token, including a valid file left by an older release.
Do not share the URL or that file. The interface is not served by the MCP tunnel,
and its APIs require the token. The file's presence alone does not indicate that
the service is running; `codexify chat` still verifies the live interface.

Invalid, oversized, symlinked, or non-private Unix credential files are rejected
rather than silently replaced. Restore a valid private file to retain the token.
To explicitly rotate the token, stop Codexify, remove `~/.codexify/owner-chat.json`,
then start it and run `codexify chat` for a new URL. Old URLs remain authorized
until this deliberate rotation; restarting the service no longer revokes them.

The left pane groups persisted conversations by project by default. A source
checkout and its registered Git worktrees share one base-project heading;
separate projects with the same folder name remain separate. Each chat retains
its actual checkout path in the header and project-path editor. Projects
and their chats are ordered by the timestamp of the latest chat entry. The
**Projects** and **Recent** buttons switch between this grouping and a flat
recent-first list, and the browser remembers the choice. **Search chats** searches
saved names and complete persisted transcripts, including history outside the
loaded message page. Matching is literal and case-insensitive; the server uses
`rg` when available, with an in-process fallback otherwise. Search filters the
list while keeping the selected conversation open.

The list shows the same waiting/online/away/offline state as
the embedded widget, plus a blue dot for a new entry not yet viewed in that
browser. Seen positions and unfinished drafts are stored locally in the
browser; chat messages, delivery receipts, activity, and counters come from the
same server-side chat files and update while both views are open. Selecting a
conversation loads the same chat component, including pagination, sending,
Markdown, receipts, tool counters, and exported-file downloads. Sending from
either view appends to the same conversation channel. This does not restart a
stopped ChatGPT turn.

The standalone page adds clipboard controls that are not exposed in the
embedded ChatGPT widget. Each displayed message has a small action that copies
its original Markdown source rather than rendered text. A header action copies
the complete persisted conversation, including messages outside the currently
loaded page, as chronological `## You`, `## Agent`, and `## Warning` sections.
The clean transcript excludes the storage header, internal message markers,
timestamps, receipts, and tool-call counters. It is generated by the
authenticated owner API and fails instead of returning a partial result when it
would exceed 64 MiB.

Unread dots use a server-persisted owner read position shared by all browsers.
Only new incoming agent messages or visible warnings can create an unread dot;
your own messages, tool activity, and delivery or read receipt changes cannot.
Viewing a conversation acknowledges the entries loaded into the visible chat;
newer entries remain unread. Other open browsers receive the updated position
through the existing two-second list polling, or immediately on returning to the
page. Existing browser-local read positions migrate once that browser opens the
updated page. This state survives service restarts and is separate from the
agent's read cursor and message delivery receipts.

Selecting a conversation updates the owner page's `?chat=<opaque-id>` URL.
Reloading restores that conversation, and browser Back/Forward switches chats
without a full navigation. The access token remains in the URL fragment and in
session storage, so copying the complete URL also copies the credential. With a
fixed `agentChat.port`, the complete URL survives service restarts. Run
`codexify chat` again if the listener port changes, including when using
`agentChat.port: null`; the token itself remains unchanged.

ChatGPT's conversation display title is not part of the connector metadata.
The list derives its title from the latest user or agent message. It shows
“Untitled conversation” if there is none. **Rename chat** in the chat header
saves a custom name in the persisted chat state; it survives browser reloads
and service restarts and takes precedence over new messages. Saving an empty
name restores the latest-message title. Transport-scoped chats without a stable conversation identity
are not listed, because they cannot be safely associated with a durable chat.

When browser automation is enabled, model and effort selectors sit inside the
composer and save changes immediately. They use the signed-in browser
companion's capability catalog and omit unavailable choices. Changes are
allowed only while the agent is offline; online, away, and waiting states lock
both controls, and the owner API enforces the same restriction. Connection
settings, sign-in, pairing, and model refresh are available from the composer’s
settings button. A configured goal appears directly above the input, with
controls to edit, run or pause, and clear it after pausing.

The localhost/token boundary prevents direct access through the tunnel but is
**not an isolation boundary from connector users**: unrestricted tool execution
under the service's OS account can read the same files and runtime token. Use a
separate OS account or sandbox if connector users must not access owner data.

#### Embedded ChatGPT widget

When both `agentChat.enabled` and `uiWidgets` are enabled, `setup` advertises
`ui://codexify/setup-chat/v6/mcp-app.html`. Call setup once per conversation: its
card contains the workspace controls and one persistent chat panel. `chat_read`,
`chat_write`, and `chat_await` do not advertise a widget or create additional
cards. Their messages appear in the existing panel, which remains usable during
`chat_await`. Servers without a configured setup reference also expose `setup`
when Markdown chat is enabled; that variant requires no reference.

The chat composer activates after a workspace is selected. Return or the arrow
sends; Shift+Return inserts a newline. Input-method composition does not send a
message. Setup status refreshes and workspace-control rerenders preserve the
panel, its scroll position, and its unfinished draft.

After a full task continuation, the old physical conversation keeps polling and
rendering the shared transcript but shows a read-only notice and disables its
composer. The replacement conversation and standalone owner chat remain writable.
Both the live setup status and `chat_ui_state` carry the retired flag, so a stale
historical widget result cannot make the old card writable again.

The panel loads the latest page and offers **Load earlier messages**
for history. Visible cards recheck state every two seconds; collapsed, off-screen,
hidden, or torn-down cards stop polling. Connection errors back off and retain
the draft. Each card keeps its own unfinished composer text in private widget
state. No background follow-up message is posted to ChatGPT, and the widget does
not claim that a stopped agent can be restarted by sending to the file.

The header shows the total number of model-visible Codexify tool calls recorded
for the task. Compact labels between messages show the calls in each
interval. Both agent messages and saved user messages snapshot the count, so
sending a user message leaves earlier calls above it; only subsequent calls
appear below it. The pending bubble uses the last observed count until its send
receipt supplies the persisted boundary. Retries reuse the original boundary,
even after more calls or a server restart. The `chat_write` that creates a later
agent bubble is included. Counts are stored in private cursor state and transcript
markers, so intervals survive reloads. Historical or manually appended messages
without counters break interval calculation rather than inventing a split;
the header still reports the recorded total. App-only widget state, send, file,
setup, and project-selection helpers are excluded.

| Indicator | Meaning |
| --- | --- |
| Sending | The append has not yet been confirmed. |
| One grey tick | Codexify confirmed the user message was saved to `CHAT.md`. |
| Two grey ticks | Codexify included the complete message in an agent-facing tool response, but no chat tool has acknowledged it yet. |
| Two blue ticks | `chat_read`, `chat_write`, or `chat_await` consumed the message through the conversation's read cursor. |
| Not confirmed / Retry | The send failed or its response was lost. Retrying the same request ID does not append the message twice. |

Delivery receipts use a persisted byte boundary separate from the consuming read
cursor. Passive delivery changes one grey tick to two grey ticks; `chat_read`
still returns the unread text. Only acknowledgment through a chat tool turns
them blue. Invalid chat-tool arguments can deliver pending text but do not mark
it read. Viewing the card or polling history never advances either
boundary. The server cannot prove that ChatGPT received a response after a network
failure, that the model understood it, or that it acted on the message; blue ticks
are not such a guarantee.

Both user and agent messages display a small `HH:mm` timestamp at the bottom
right inside the bubble. For user messages the time is immediately left of the
ticks. A message from an earlier day in the viewer's local timezone displays
`YYYY-MM-DD HH:mm`; this is a calendar-day comparison, not a rolling 24-hour
threshold. The widget updates dates at local midnight, including when history
is unchanged or a polling request fails.

New agent and widget-user messages persist their creation time as UTC epoch
milliseconds in the message's hidden start marker. The widget converts that
instant to the viewer's timezone, not the server's timezone. A retried user send
keeps its original saved timestamp. Earlier generated agent IDs already encode
their creation time and can be displayed without rewriting the transcript.
Old user messages and plain editor appends without a stored timestamp remain
undated; Codexify does not fabricate historical times from the file's last edit.

The header's **Agent** indicator uses the time of the last agent tool invocation
in this conversation, including failed calls and calls still running:

| Age of last call | Indicator |
| --- | --- |
| Less than 3 minutes | Green circle with a white checkmark and **online**. |
| At least 3, less than 5 minutes | Orange circle with white hands pointing to 12 and 4, and **last seen x mins ago** (whole minutes). |
| At least 5 minutes, or no recorded call | Grey outlined circle, white center, grey cross, and **offline**. |

Completion does not reset the invocation time. The timestamp survives service
restarts for stable conversation identities; older records without it show
offline until an agent call is recorded. UI polling, user sends, and setup's
private project/update actions do not count. The panel accounts for the server's
clock and ages the indicator locally even when history is unchanged or a poll
fails. These labels describe recent tool activity, not a live connection or a
guarantee that the agent is currently working.

The sidebar shows a completed goal as a static green goal icon, rather than a
pause icon. A later user message or deletion of the completed goal clears that
completion badge. The sidebar then uses ordinary chat presence: an online
spinner, an away indicator, or no icon while offline. Message history preserves
this dismissal across reloads and read receipts. A newly set goal gets its own
goal indicator. The goal bar retains its completed status until the goal is
replaced or deleted.

While `chat_await` is waiting for input, a filled red speech bubble replaces the normal
presence icon in both the header and conversation list. The composer has a red
outline and an explicit waiting hint above it; the ordinary grey "Message the
agent..." placeholder stays unchanged. An unanswered timeout preserves the waiting state for 20 seconds
from the actual timeout; empty `chat_read` and `chat_write` calls do not reset or
extend that deadline. A new await continues the waiting state. A user message,
a non-`chat_*` agent tool, cancellation, or a dropped wait clears it. When the
grace expires, the ordinary invocation-age rules above apply, rather than
forcing online. Wait state is live and conversation-scoped, not persisted across
server restarts. The UI also expires stale wait metadata locally if polling fails.

When `agentChat.notifications.events.offline` is enabled, a server-side timer uses the same
5-minute threshold to attempt one offline alert for each period without an
agent tool call. No alert is sent before the first call. A later agent call
re-arms the alert; widget polling and user sends do not. The chat card can be
closed, but the Codexify server must be running to detect the transition. The
server records the alert claim before calling the notification provider, so a
lost response or restart cannot duplicate an accepted submission. A failed
attempt is not retried automatically, and provider acceptance does not prove
that the user saw the alert.

`chat_ui_send` and `chat_ui_state` are app-only tools, hidden from the model using
MCP Apps visibility and the ChatGPT compatibility fields. They resolve the current
authorized conversation and workspace on the server; they accept no file path
or conversation selector. UI history travels only in component metadata, whereas
new user instructions reach the agent through `new_chat_message_from_user`.
See the [OpenAI UI reference](https://developers.openai.com/plugins/reference)
for visibility and tool-result metadata contracts. The history payload is excluded
from ordinary tool logs. Rendering uses safe text nodes for Markdown, without raw
HTML execution or remote resource loading.

The embedded markdown-it parser supports tables, reference-style links, bare
URLs, balanced link destinations, nested lists, strikethrough, and fenced code.
Tables scroll horizontally inside the message rather than widening the widget.
Images appear as labeled links, without automatically fetching remote content.

For downloadable files, call `export_host_file` and use its `chatLink` as the
Markdown destination in `chat_write`. The app-only `chat_ui_file` action resolves
that exact export and requests a host-mediated MCP Apps `ui/download-file`.
Project-relative file links also work, subject to the normal workspace boundary.
Older `sandbox:/mnt/data/name` links resolve only when the name identifies an
unambiguous prior export from this workspace. Different files or versions with
the same name are not guessed. ChatGPT-only sandbox files that Codexify never
exported remain accessible through their original ChatGPT attachments, not the
Mac filesystem. Hosts without the optional download capability show an explicit
message directing the user to the exported attachment. Clicking file links does
not post a new ChatGPT message, consume instructions, or change agent presence.

Set `uiWidgets` to `false` to keep the three agent chat tools and file-based
communication but disable the cards and their app-only actions. Refresh the
connector and start a new conversation after upgrading from the earlier chat
widget schema (`+markdown-chat` through `+markdown-chat-v4` to
`+markdown-chat-v5`) or before using the new `+continuation-v1` tool schema.
Already mounted older
cards cannot be removed by the server; new write/wait calls no longer create
them once the host uses the new tool metadata. The feature remains disabled by
default; installation alone does not enable it.

### Waiting and notifications

Waiting uses a native watch on the parent directory so replace-on-save editors
are detected. A 500 ms polling fallback handles unavailable watchers, with a
2-second safety recheck even when native watching is available. The file is
checked after watcher registration and once more at the deadline to avoid a
missed wake-up. No background polling continues after the tool returns.
The optional offline-alert timer is separate from `chat_await` and runs in the server
when its notification category is enabled.

The 55-second default is a configurable choice, **not a documented ChatGPT
maximum**. A [first-hand report](https://community.openai.com/t/agentsdk-and-chatgpt-ui-fails-running-time-consuming-mcp-tool-with-typeerror-fetch-failed/1366562)
describes approximately five-minute and later shorter timeouts; [OpenAI Support](https://community.openai.com/t/progress-notifications-not-working-in-chatgpt-mcp-ts-sdk-1-20-0/1367559/5)
states that no fixed ChatGPT web MCP timeout is documented. Reduce `maxWaitMs`
when a host or proxy terminates calls earlier.

The provider-agnostic `notifications` backend uses the local
[Apprise Python library](https://appriseit.com/library/), not a hosted relay or
an Apprise API server. Install it once in a dedicated virtual environment:

```sh
python3 -m venv ~/.codexify/notifications-venv
~/.codexify/notifications-venv/bin/python -m pip install 'apprise>=1.13.1,<2'
```

On Windows PowerShell:

```powershell
python -m venv "$env:USERPROFILE\.codexify\notifications-venv"
& "$env:USERPROFILE\.codexify\notifications-venv\Scripts\python.exe" -m pip install 'apprise>=1.13.1,<2'
```

Set `agentChat.notifications.pythonPath` to that interpreter's absolute path.
The default is `python3` on macOS/Linux and `python` on Windows. The interpreter
runs in isolated mode, so user-site-only Python packages are not used. Codexify
does not download packages or alter the Python installation at runtime.

The optional `agentChat.notifications.events` object selects the categories to
deliver. Each field defaults to `true` when omitted; old configurations retain
their ordinary-message and offline alerts. Set unwanted categories to `false`.

Settings → Notifications → Subagents has a global **Subagent notifications**
toggle (`agentChat.notifications.subagents`). It defaults to `true` to preserve
existing behavior. Set it to `false` to mute every notification category from all
subagents, including nested subagents. Coordinator chats still follow the event
filters below. This only changes external notification delivery; chat messages,
agent coordination, and status in the interface remain available.

| Field | Alert |
| --- | --- |
| `messages` | Ordinary `chat_write` messages and progress updates. |
| `completed` | A chat request explicitly reported complete with `chat_write` `event: "completed"`, or a goal completed through `goal_finish`. Offline inactivity alone is not completion. |
| `inputRequired` | A question sent with `chat_write` `event: "input_required"`, a pending `chat_await`, or browser approval needed to continue. |
| `goalBlocked` | An active goal marked blocked through `goal_finish`, including its reason. |
| `errors` | A browser action cannot continue and has no automatic retry pending, such as a failed send, navigation, authentication, or ambiguous submission. |
| `offline` | Five minutes without an agent tool call, independently of completion. |

For completion and actionable alerts only:

```json
{
  "agentChat": {
    "notifications": {
      "urls": ["ntfys://ntfy.example/your-topic?image=no"],
      "pythonPath": "/absolute/path/to/notifications-venv/bin/python",
      "subagents": true,
      "events": {
        "messages": false,
        "completed": true,
        "inputRequired": true,
        "goalBlocked": true,
        "errors": true,
        "offline": false
      }
    }
  }
}
```

Restart the service after changing these settings. Filtering affects notification
delivery only; all chat messages and goal state remain available in the interface.
The optional `chat_write.event` defaults to `message`; `completed` and
`input_required` classify the message without changing the turn or goal status.
For a goal, use `goal_finish` for completion/blocking instead of duplicating that
alert through a completed chat message.

Input-alert claims are persisted before delivery and remain set until new user
input is consumed. Repeated waits, timeout loops, additional progress messages,
and server restarts do not resend the same pending input alert. An unread user
reply or a stopped agent does not generate an input alert. Waiting after a
completed chat report also does not generate an input alert. Goal alerts are
deduplicated per terminal transition; resuming a blocked goal and hitting a new
blocker can send a new alert. Identical chat errors stay one episode until the
action recovers. A failed stop that is scheduled for an automatic retry does not
send an error alert. Provider delivery failure does not resend the chat message
or reset these claims.

`notifications.urls` accepts 1 to 32 Apprise service URLs. For example:

| Destination | URL shape |
| --- | --- |
| ntfy with a token | `ntfys://TOKEN@ntfy.example/TOPIC?auth=token&image=no` |
| Pushover | `pover://USER_KEY@APP_TOKEN` |
| JSON webhook | `jsons://hooks.example/notifications` |

Use the [Apprise service reference](https://appriseit.com/services/) for each
provider's URL syntax and options. Prefer secure protocols. Delivery sends the
message content to those configured destinations, which must be appropriate for
the project's messages.

The embedded helper passes the complete source to Apprise as Markdown. Apprise
then applies provider-specific formatting, whitespace normalization, and message
limits; notification bodies are not a byte-exact replacement for `CHAT.md`.
Codexify defaults to `format=markdown`, `overflow=split`, and `redirect=no`, while
preserving explicit service URL options. Splitting can produce several
notifications for a long message. The default total subprocess deadline is
15000 ms; `timeoutMs` accepts 1000 to 60000. Timeout or cancellation terminates
the helper. URLs and message bodies travel over standard input, not command-line
arguments, and provider output is not copied into logs. No console is opened on
Windows. All URLs are parsed by Apprise before any notification is sent.

All notification services, including ntfy, use Apprise. The separate native
ntfy implementation and the `markdownChat` configuration key have been removed.
Automatic schema migration renames that block to `agentChat` and converts its
old `ntfy` child to `notifications`; install Apprise before relying on migrated
notifications. The resulting shape is:

```json
{"agentChat":{"enabled":true,"notifications":{"urls":["ntfys://TOKEN@ntfy.example/codexify?auth=token&image=no"],"pythonPath":"/absolute/path/to/notifications-venv/bin/python"}}}
```

Keep the same ntfy hostname and topic, use `ntfys` for HTTPS or `ntfy` for HTTP,
and percent-encode any token used in the URL. Without a token, omit `TOKEN@`
and `auth=token`. Remove the old `ntfy` key completely, including when it was
`null`. The local library calls the configured service directly; no Apprise
account, server, or relay is needed.

The transcript append is independent of notification delivery. A network failure
returns `notification: failed` while preserving the written message; do not resend
the same `chat_write` merely to retry notification delivery. Normal await timeouts
do not resend notifications. The status distinguishes a file-only message from a
notification reported successful by its provider, and never claims the human has read it.
For multiple destinations, partial failure is reported as failure under Apprise's
configured delivery policy; some destinations may already have received it.
Chat bodies,
explicit chat-history payloads, topic URLs, and tokens are excluded or redacted
from Codexify's ordinary tool payload diagnostics.

## Acting as a Codex agent

A tool list says what a model *can* do; the server's `instructions` add the operating rules for how to use those tools. The agent brief is derived from `codex-rs/core/gpt-5.2-codex_prompt.md`.

That brief is what stops the client rewriting a file it never read, reverting your uncommitted work, reaching for `git reset --hard`, or making a one-step plan. It carries Codex's editing constraints (ASCII by default, comments only where they earn their place, `apply_patch` over rewrites, and the dirty-worktree rules in full), its planning rules, its code-review posture, and its habit of reporting back concisely without pasting files you already have on disk.

The `initialize` response layers these sources in precedence order:

1. **The agent brief** — how to behave.
2. **The environment** — OS, shell, work directory, and unrestricted command authority.
3. **Saved state** — the plan and notes left by earlier work, when there are any. See [Context and memory](#context-and-memory).
4. **The skill catalogue** — what this project and this user already know how to do, when any is installed. See [Skills](#skills).
5. **`AGENTS.md`** — the project speaking for itself, behind the `--- project-doc ---` marker.

CLI-renderer-specific prompt rules are omitted: search is already exposed through `grep`/`glob`, and MCP clients render their own markdown and file references.

### Starting a chat

`instructions` is the proper channel, but no client is obliged to show it to its model, and ChatGPT Web is not reliable about it. `get_agent_brief` returns the identical string, so one line is enough to onboard a conversation:

```
Call get_agent_brief and follow it for the rest of this chat.

Task: <what you want done>
```

Everything else — the shell you're on, unrestricted command execution, and your repo's `AGENTS.md` — arrives with that one call. If a chat starts drifting back into generic-assistant behaviour, asking for the brief again re-anchors it.

For a new chat in multi-project mode with an exact path, select before requesting the brief:

```
Call set_project_root with path "my-project", then call get_agent_brief and follow it for the rest of this chat.

Task: <what you want done>
```

The path may be relative to the configured access root or absolute, but its canonical target must be an existing directory inside that root. The binding belongs to the ChatGPT conversation, not to the current HTTP/MCP transport, so simultaneous chats may select different projects and later turns recover their respective project roots after reconnects or server restarts. Use **Switch to another project** in the setup card to change the workspace explicitly; agent calls cannot silently replace an existing selection. Calling `set_project_root` again with the same canonical path is harmless.

An exact Git repository URL uses the same tool and clones only when no matching checkout exists:

```
Call set_project_root with path "https://github.com/owner/repository", then call get_agent_brief and follow it for the rest of this chat.

Task: <what you want done>
```

For non-GitHub providers, pass an HTTPS or SSH repository URL with or without `.git`, for example
`https://gitlab.com/group/repository.git` or `git@gitlab.com:group/repository.git`.

To enter an exact branch, PR, or commit instead of the repository's default
checkout, pass the corresponding GitHub page URL unchanged, for example
`https://github.com/owner/repository/tree/split_db` or
`https://github.com/owner/repository/pull/886`. Commit URLs use the full object ID,
for example `https://github.com/owner/repository/commit/c8cae44bf004a6ac6bfc267c5dfe503d57652103`.

When the task names a project by intent rather than an exact path, a setup-enabled
conversation can leave the choice to the setup card. Without that card, let the
agent search first:

```
Call list_projects with a query derived from the task. If exactly one candidate is unambiguous, pass its selector to set_project_root; otherwise ask me which project I mean. Never guess among plausible projects. Then call get_agent_brief and follow it for the rest of this chat.

Task: <what you want done>
```

Or deliberately start without attaching a source project:

```text
Call set_project_root with withoutProject true, then call get_agent_brief and follow it for the rest of this chat.

Task: <what you want done>
```

The same choice is the first action in the setup card. It creates a durable private
scratch workspace for a ChatGPT conversation and shows its active path after the
selection succeeds.

On a later turn in an already-bound chat, reuse the workspace and brief already
in context. Normally load the brief once per conversation/workspace, not once
per task. Read it again after a workspace change, relevant instruction changes,
or context compaction that dropped the earlier brief:

```
Continue using this workspace and its instructions.

Task: <what you want done>
```

Only the project-or-scratch workspace choice is conversation-persistent. A live
`exec_command` process and its numeric `session_id` remain tied to the current MCP
transport and are deliberately discarded when that transport closes; stale
process handles are not resurrected on a later follow-up.

## Shells and the host

Windows, macOS and Linux are supported natively. Which shell runs is decided by name, not by host platform:

| Shell | Invoked as |
|-------|------------|
| `sh`, `bash`, `zsh`, anything else | `<shell> -c "<cmd>"` |
| `powershell`, `pwsh` | `<shell> -NoProfile -Command "<cmd>"` |
| `cmd` | `cmd /c "<cmd>"` |

The default comes from `$SHELL` on every platform, so starting the server from Git Bash on Windows gets bash — with real `ls -la`, pipes and `$VAR` — rather than PowerShell. Set `exec.defaultShell` to override, or pass `shell` on an individual `exec_command` call.

Two Windows-specific details are handled: `powershell -Command` collapses every non-zero child exit code to `1`, so commands are wrapped to re-raise `$LASTEXITCODE`; and `exec_command`'s description gains Codex's PowerShell rules (`-LiteralPath` over `-Path`, `-WindowStyle Hidden`) when the server runs there.

Because the resolved shell decides what a command should even look like, it is published three ways — a client only has to read one of them:

- **`instructions`** in the `initialize` response, as the Environment section of the [agent brief](#acting-as-a-codex-agent).
- **`exec_command`'s description**, which names the actual shell binary and its syntax family.
- **`get_environment`**, for clients that read neither.

## AGENTS.md

A project's `AGENTS.md` tells the agent its conventions — which test command to run, which files not to touch, how commits should look. Codexify discovers it using the algorithm from `codex-rs/core/src/agents_md.rs`.

In single-project mode, discovery walks up from `--work-dir` to the nearest directory holding a **root marker** (`.git` by default), then collects **one doc per directory on the way back down**, so a monorepo's root conventions arrive before the ones belonging to the subdirectory you pointed the server at. In multi-project mode the selected directory is treated as the exact project root and discovery never reads an access-root parent, preventing instructions from one sibling project or the common parent from leaking into another session. In each directory considered, `AGENTS.override.md` wins over `AGENTS.md`, which wins over anything in `projectDoc.fallbackFilenames`. The files are concatenated outermost-first under a **shared 32 KiB budget**, counted in bytes rather than characters; a file that runs past what is left is cut there and reported as truncated, and whitespace-only files are skipped without spending any of it. If no marker is found anywhere above in single-project mode, only the work directory itself is checked.

Like the environment, the result is published more than one way:

- **`instructions`** carries the doc inline, behind Codex's own `--- project-doc ---` separator. Everything past that marker is the project speaking, and it outranks the [agent brief](#acting-as-a-codex-agent) above it.
- **`get_project_doc`** returns the identical text for clients that never read `instructions`, along with the absolute path of every file it came from and whether each was truncated.

Instructions are built per MCP session, so editing `AGENTS.md` takes effect on the next connection without restarting the server.

## File materialization during setup

`agentChat.automation.primeFileMaterialization` is off by default. Enable it under
Settings → Browser → File materialization during setup, then restart Codexify
and refresh the connector. After a new conversation verifies pairing, its only
extra initialization instruction is to call `materialize_sentinel` once before
completing the turn. The tool returns a nine-byte `sentinel.txt` resource without
creating or reading a project file. The setup page is retained before the first
work prompt so the conversation's materialization permission can be granted.
Existing conversations are not primed merely by reconnecting or pairing again.

## Skills

`AGENTS.md` says what is true of the project always. A **skill** says how to do one recurring task well — cut a release, review a PR the way this team reviews PRs, debug the flaky suite — and is only read when that task comes up. Codexify uses the `SKILL.md` format and discovery model from `codex-rs/ext/skills` and `codex-rs/skills`.

A skill is a directory holding a `SKILL.md` whose YAML frontmatter names it and says when it applies:

```
.agents/skills/
└── release/
    ├── SKILL.md
    ├── references/versioning.md
    └── scripts/tag.sh
```

```markdown
---
name: release
description: Cut and publish a release of this project
---

1. Check `cargo test` and `cargo clippy` are clean.
2. Bump the version in `Cargo.toml`.
3. Run `scripts/tag.sh`; see `references/versioning.md` for what the tag must look like.
```

`description` is required — it is the only thing the model sees before deciding whether the skill is worth reading. `name` defaults to the directory name. `metadata.short-description` is optional. A skill whose frontmatter cannot be used is reported by `skills_list` rather than silently dropped, because the author meant it to be there.

**Where they are found**, in precedence order:

| Scope | Directories |
|-------|-------------|
| `repo` | `.agents/skills` and `.codex/skills`, plus `.claude/skills` with `experimental.claudeSkills`, in every directory from the project root down to the active work directory; in multi-project mode the selected directory is the exact project root |
| `user` | `~/.agents/skills` and `~/.codex/skills`, plus `~/.claude/skills` with `experimental.claudeSkills`, or whatever `skills.dirs` names instead |
| `plugin` | Enabled installed **OpenAI Codex plugin** skills under the active `~/.codex/plugins/cache/<marketplace>/<plugin>/<version>` package, plus installed **Claude Code plugin** skills from their registered installation paths when `experimental.claudeSkills` is enabled |

Repo skills come first, so a project decides how a name behaves inside it; a personal skill of the same name is shadowed and `skills_list` says so rather than merging the two.

**Plugin skills.** Codexify mirrors Codex's local plugin-skill discovery. It reads enabled `[plugins."<plugin>@<marketplace>"]` entries from the Codex user `config.toml`, resolves the same active cache version (`local` wins; otherwise Codex's semver/lexical ordering), and reads the plugin manifest rather than assuming every cache entry has a `skills/` directory. Legacy manifests can declare one or more skill roots and are searched recursively; current Agent Plugin manifests use the conventional direct-child `skills/` layout. Legacy migrated-command skills are included too, and `[[skills.config]]` name/path disable rules are honored. Plugin skills use the manifest namespace as `<plugin>:<skill>`. With `experimental.claudeSkills` enabled, Claude Code plugin discovery uses `installPath` entries in `~/.claude/plugins/installed_plugins.json`, not an inventory of cached versions. Project/local installations apply only within their recorded project path and take precedence over user installations. An absent or empty registry offers no Claude plugin skills; an unreadable or malformed registry produces a discovery warning, without falling back to stale cache entries. Turn all plugin-skill discovery off with `"skills": { "includePlugins": false }`. Setting `skills.dirs` overrides the standalone roots and, by default, disables plugin discovery too — set `includePlugins: true` alongside `dirs` to keep it.

**What the model sees.** The catalogue — a name and the full trigger description per implicitly invocable skill — goes into the project-aware brief under a `## Skills` heading. In single-project mode that is available at initialization; in multi-project mode it arrives from `get_agent_brief` after selection. Bodies are not loaded: `skills_read` fetches one only once a skill has actually been chosen. UI captions such as `interface.short_description` do not replace the trigger description. The section is omitted entirely when no skill permits implicit invocation.

**Blacklisting skills.** Set `skills.blacklist` in `codexify.config.json` to
exclude individual skills from Codexify without changing Codex's configuration:

```json
{
  "skills": {
    "blacklist": ["superpowers:dispatching-parallel-agents"]
  }
}
```

Entries match complete names from `skills_list`, ignoring case and surrounding
whitespace. Plugin skills need their `<plugin>:<skill>` namespace. Matching is
exact; wildcards and paths are not supported. The default is an empty list.
The blacklist applies to repository, user, and plugin skills, removing them
from the agent brief and `skills_list` and preventing access through
`skills_read`, including package resources. It does not disable native agent
tools or prevent other clients from loading the skill independently.

You can also set it with the CLI:

```sh
codexify config set skills.blacklist '["superpowers:dispatching-parallel-agents"]'
```

Restart a running service and reconnect the client to apply configuration changes.

**Invocation policy.** A skill can opt out of automatic selection in its
`agents/openai.yaml`:

```yaml
policy:
  allow_implicit_invocation: false
```

Such skills are omitted from the brief but remain available through `skills_list`
and `skills_read`, labeled as explicit-only. This applies to repository, user,
and plugin skills alike. Missing policy metadata defaults to allowing implicit
invocation. Invalid or unreadable metadata produces a discovery warning and
disables implicit invocation without removing explicit access. These are
selection instructions for the agent, not an access-control mechanism.

**Reaching the rest of a package.** Reference files, scripts and assets are read with `skills_read` and the skill's name, passing the file's path as `resource`. `read_file` will not do: it is confined to the active project root, and user- and plugin-scope skills live in your home directory. Paths inside a skill are relative to the skill's own directory, and a `resource` that tries to leave it is rejected — so the only thing this opens up is the inside of a skill you or the project deliberately installed. Reading a `SKILL.md` lists the package's other files, since the model cannot glob a directory it cannot see.

Discovery runs per MCP session, so adding a skill takes effect on the next connection without restarting the server. Set `skills.enabled` to `false` to turn the whole thing off.

## Bridging other MCP servers

Codexify can also act as an **MCP aggregator**: it connects to local stdio or remote Streamable HTTP MCP servers as a client and materializes their complete paginated `tools/list` catalogues at startup. Catalogue ownership and model exposure are separate. A server can keep its transitive tools private behind a fixed progressive-disclosure surface, expose each tool directly, or use a one-tool gateway.

### Exposure modes and defaults

| `mode` | Default provenance | Downstream exposure |
|--------|--------------------|---------------------|
| `"catalog"` | Servers automatically imported from Codex `config.toml` or the Codex CLI/plugin catalogue | The complete filtered catalogue stays private. All catalog-mode sources share four fixed tools: `mcp_list_sources`, `mcp_search_tools`, `mcp_get_tool`, and `mcp_call_tool` |
| `"direct"` | A standalone entry declared only in `codexify.config.json.mcpServers` | Every selected upstream tool becomes `<server>__<tool>` |
| `"gateway"` | Never implicit; explicit opt-in only | The server becomes one `{ function, arguments }` dispatcher plus a generated skill containing every function schema |

The default is based on **provenance**, not a tool-count threshold. Automatically imported Codex/plugin servers use catalog mode even when they expose only a few tools. Standalone explicit entries use direct mode by default. An explicit entry that overlays an imported server inherits that imported provenance; set `mode` in the overlay to choose another exposure.

To expose every imported tool directly:

```json
{
  "mcpServers": {
    "idasql": { "mode": "direct" }
  }
}
```

To keep a standalone explicit server out of the connector capability catalogue:

```json
{
  "mcpServers": {
    "remote-docs": {
      "url": "https://mcp.example.com/mcp",
      "mode": "catalog"
    }
  }
}
```

`tools` and `disabledTools` are applied to raw upstream tool names before any mode is materialized. The fixed catalog tools and every direct/gateway proxy are project-independent: they remain callable before project selection in multi-project mode, subject to any configured conversation-authorization gate.

### Automatic discovery from Codex

Codexify reads `$CODEX_HOME/config.toml` when `CODEX_HOME` is set, otherwise `~/.codex/config.toml`. The file is read only. This parser imports user-configured MCP servers without requiring a `codex` executable. MCP-server import does not apply Codex's project-local configuration layers or project trust decisions; [project catalogue discovery](#project-catalogue-semantics) is a separate consumer of the same user-level file.

For each `[mcp_servers.<name>]` entry, Codexify imports the fields it can preserve:

- `command`, `args`, `env` and `cwd` for local stdio launch;
- local `env_vars`, resolved from Codexify's process environment;
- `url` for Streamable HTTP;
- `bearer_token_env_var`, `http_headers`, and `env_http_headers` for HTTP authentication and request headers;
- `startup_timeout_sec`, `startup_timeout_ms`, and `tool_timeout_sec`;
- `enabled = false` as a disabled upstream;
- `enabled_tools` as an allow-list and `disabled_tools` as a deny-list applied afterwards.

By default, Codexify also tries `codex mcp list --json`. Servers present in Codex's effective catalogue but absent from `config.toml` are fetched with `codex mcp get <name> --json` so plugin-provided enablement and tool allow/deny lists are preserved. The executable is selected from `codexMcp.cliPath`, then `CODEX_CLI_PATH`, then `codex` on `PATH`. Each invocation is bounded to 30 seconds and 4 MiB of stdout, and its JSON is parsed in memory without logging literal environment values. Both directly parsed and CLI/plugin imports carry imported provenance and therefore default to catalog exposure.

When the CLI is missing, fails, times out, or returns incompatible JSON, normal startup continues with the direct `config.toml` result and prints a warning that plugin-provided MCP servers may be missing. Pass `--codex-cli` to make successful CLI discovery mandatory instead; the same condition then becomes a startup error. Set `"codexMcp": { "useCli": false }` to suppress CLI invocation while retaining direct config parsing.

Non-local execution environments are unsupported: Codexify itself opens the HTTP connection and cannot delegate header resolution or stdio launch into a Codex executor. `http_headers_helper` is also unsupported. Other Codex-only fields are ignored explicitly: the startup report names those fields, but never prints header values, environment values, or bearer tokens. A missing or unreadable Codex config does not prevent CLI-discovered or explicitly declared `codexify.config.json` servers from loading.

Disable discovery while retaining explicit upstreams with:

```json
{
  "codexMcp": { "enabled": false },
  "mcpServers": {}
}
```

To keep direct Codex config import but never start the Codex CLI:

```json
{
  "codexMcp": { "enabled": true, "useCli": false }
}
```

### Explicit servers and overrides

The `mcpServers` map in `codexify.config.json` declares explicit upstream servers. A local entry is a stdio command that Codexify launches and drives over stdin/stdout. A standalone entry with no `mode` uses direct exposure:

```json
{
  "mcpServers": {
    "idasql": {
      "command": "idasql-mcp",
      "args": ["--stdio"],
      "env": { "IDA_PATH": "C:/Program Files/IDA" }
    }
  }
}
```

A remote entry uses MCP Streamable HTTP. Secret values should come from environment variables rather than the JSON file:

```json
{
  "mcpServers": {
    "remote-docs": {
      "url": "https://mcp.example.com/mcp",
      "bearerTokenEnvVar": "REMOTE_MCP_TOKEN",
      "httpHeaders": {
        "X-Client": "codexify"
      },
      "envHttpHeaders": {
        "X-Tenant": "REMOTE_MCP_TENANT"
      },
      "startupTimeoutSec": 20,
      "toolTimeoutSec": 60
    }
  }
}
```

`bearerTokenEnvVar` is required to exist and be non-empty when configured. Missing or empty values referenced by `envHttpHeaders` are omitted, matching Codex. Environment-backed headers override a same-named static header. Do not configure both `bearerTokenEnvVar` and an `Authorization` entry in `httpHeaders`/`envHttpHeaders`.

An explicit entry with the same name as an imported Codex server is a field-by-field overlay. That makes Codex-specific launch settings reusable while adding bridge-only settings without copying the command, arguments or environment:

```json
{
  "mcpServers": {
    "remote-exec": {
      "mode": "gateway",
      "tools": ["exec", "machine_list"]
    }
  }
}
```

Set an empty array or object to replace an imported collection with an empty one. Explicit `command` and `url` fields replace the imported transport rather than producing a mixed configuration.

At startup you'll see, e.g.:

```
Codex MCP config discovery: /home/user/.codex/config.toml
  idasql -> imported from Codex config
Codex CLI MCP discovery: codex
  idalib -> imported from Codex CLI (not present in config.toml)
Codex MCP overrides:
  remote-exec -> imported fields overlaid by codexify.config.json
Tools loaded (36): 32 native + 4 upstream-facing MCP tools
Upstream MCP servers:
  idalib      -> catalog (66 private tool(s))
  idasql      -> catalog (12 private tool(s))
  remote-exec -> gateway (2 functions via `remote_exec`)
```

An upstream that fails to launch, connect, authenticate, or answer is skipped; it never blocks startup or the native tools. Every configured server is reported, so a bad path or failed handshake is not silent.

### Catalog mode (default for automatic imports)

Catalog mode keeps every filtered upstream definition private while downstream `tools/list` receives only a small fixed surface:

| Tool | Contract |
|------|----------|
| `mcp_list_sources` | List or filter catalog-mode systems. Results include a unique model-facing source ID, the raw configured server name, provenance, transport, tool count, upstream implementation metadata, and initialization instructions when supplied |
| `mcp_search_tools` | BM25-ranked full-text search over source/server metadata, model-facing and raw tool names, title, description, and recursively useful input/output-schema property names, descriptions, required names, and enum values. It can be restricted to one source ID |
| `mcp_get_tool` | Return one exact upstream tool definition, including its separate model-facing ID and raw name, title, description, input/output schemas, annotations, icons, and `_meta` |
| `mcp_call_tool` | Invoke the selected source/tool ID with an `arguments` object. Dispatch resolves the original server and raw tool name exactly |

A typical agent flow is `mcp_list_sources` once when it needs to learn the available systems, `mcp_search_tools` with task-specific terminology, `mcp_get_tool` for the selected match when its exact schema or side-effect metadata matters, then `mcp_call_tool`. Search returns compact summaries rather than every schema, so a 66-tool IDA server contributes only these four fixed connector capabilities.

Model-facing IDs are sanitized and collision-disambiguated independently from raw names. The raw server/tool strings are never reconstructed from those IDs; dispatch uses the stored originals. This matters for names such as `rename-function` and `rename_function`, which can normalize to the same identifier but remain distinct upstream calls.

Forwarded calls preserve upstream text blocks, images, structured content, the tool-error flag, and result `_meta`. Configured tool timeouts use RMCP cancellable requests, and cancellation of the downstream ChatGPT/MCP request is forwarded upstream. Unsupported content-block variants are retained through the existing JSON-text fallback rather than discarded.

The generic dispatcher cannot reproduce the selected upstream tool's host-level approval semantics in ChatGPT because its downstream annotations are fixed before `source` and `tool` are known. `mcp_call_tool` therefore advertises conservative potentially-destructive/open-world hints. The agent can inspect the selected tool's exact annotations through `mcp_get_tool`, but the connector host still approves the generic dispatcher as one capability. Use direct mode when per-tool connector annotations and approval boundaries are required.

The private catalogue is a startup snapshot. Dynamic upstream `tools/list_changed` notifications are not projected into the fixed surface; restart Codexify to rematerialize a changed catalogue.

### Direct mode

With `"mode": "direct"`, each upstream tool becomes a `BridgedTool` named `<server>__<tool>` (sanitized to `[A-Za-z0-9_]`, so `remote-exec` becomes `remote_exec__exec`). Calls use the tool's stored **raw upstream name**, not the downstream identifier. Input/output schemas, title, icons, `_meta`, and every upstream annotation field are preserved in downstream `tools/list`; omitted safety hints are materialized with MCP defaults so the descriptor is complete. Text, images, structured content, error state, and result metadata pass through on calls. A downstream name colliding with a native or already registered tool is skipped with a warning.

Direct mode places every selected schema in the connector capability catalogue. Use `tools`/`disabledTools` to curate it when full exposure is unnecessary.

### Gateway mode

**`mode: "gateway"`** exposes a whole server as one dispatcher tool plus a generated skill.

```json
{
  "mcpServers": {
    "remote-exec": {
      "mode": "gateway"
    }
  }
}
```

For an upstream imported from Codex, the overlay alone is sufficient; an upstream declared only in `codexify.config.json` also needs its launch fields. Gateway mode registers one sanitized tool named `remote_exec` taking `{ "function": "<name>", "arguments": { ... } }`, and generates a skill (`skills_read name="remote-exec"`) documenting every raw function and argument schema. An 84-tool server therefore shows up as one tool plus one skill. This mode does not provide ranked search, exact per-tool metadata retrieval, or per-tool connector approval semantics; catalog mode provides those capabilities with the same compact connector surface.

### Common transport and filtering behavior

- `disabled: true` keeps an entry configured but skips it (reported as `-> disabled`).
- `tools: ["exec", "machine_list", ...]` is an allow-list over raw upstream names.
- `disabledTools: ["dangerous_write", ...]` removes tools after the allow-list.
- `cwd` selects a stdio child process's working directory.
- `startupTimeoutSec` bounds initialization plus complete paginated `tools/list`; the default is 20 seconds.
- `toolTimeoutSec` bounds the complete forwarded call, including queue and send time; the default is 60 seconds. Timeout/cancellation sends a bounded cancellation notification and reports upstream completion as unconfirmed.
- `requestLimits` optionally configures one shared admission controller per upstream: `maxConcurrentRequests` (default 4), `maxPendingRequests` (16), `failureThreshold` (3), `recoveryDelayMs` (30000), and `slowCancellationMs` (60000). Full queues fail immediately. Repeated transport/deadline failures or prolonged unconfirmed cancellations pause new calls. After the pause, one newly requested recovery call is allowed; prior calls are never automatically retried.
- Background protocol liveness probes run every 5 seconds with a 2-second bound. Any protocol response proves liveness, including an error when legacy ping is unsupported. Repeated missing responses mark the connection unresponsive and release active waits with completion-unconfirmed errors. A responding connection clears the pause. This does not kill shared upstream processes or database workers. `mcp_list_sources` and `/health` expose the cached state, active/queued counts, failures and retry delay.
- Local stdio upstream diagnostics omit the SDK's routine `Processing request of type PingRequest` receipt. Health checks continue normally; other diagnostic output is forwarded.
- `type` is inferred: `command` means `"stdio"`, while `url` means Streamable HTTP. Explicit HTTP aliases `"http"`, `"streamable-http"`, and `"streamable_http"` are accepted.
- SSE and WebSocket transports are rejected; supported upstream transports are stdio and Streamable HTTP.

OAuth authorization-code login and credential persistence are not implemented by this bridge. An OAuth-protected upstream must therefore be supplied a usable bearer token through `bearerTokenEnvVar` or an environment-backed `Authorization` header. Resource links returned by bridged tools are proxied in direct, gateway, and catalog modes: Codexify replaces the upstream URI with a short-lived random `codexify://upstream-resource/...` capability, and a downstream `resources/read` is forwarded to the originating upstream peer with caller cancellation and the configured egress size/TTL/reference bounds. The downstream link and returned `ResourceContents.uri` fields use only the opaque Codexify capability rather than the upstream routing URI. Upstream `resources/list`, resource templates, prompts, and subscriptions are not otherwise aggregated. Catalog mode reports upstream initialization instructions as source metadata, but does not inject them into Codexify's own initialization instructions.

If your server doesn't show up, **check the banner first** — the most common cause is a wrong `command` path.

## Connecting to ChatGPT

### With the native OpenAI tunnel

1. In ChatGPT, enable **Developer mode**.
2. Configure `openaiTunnel` or `openaiTunnels`, provide every referenced runtime key, and start Codexify. Keep the process running for connector discovery and every tool call.
3. In ChatGPT's connector/plugin settings, create a developer-mode connector with **Connection type: Tunnel**.
4. Select the corresponding tunnel ID from your configuration. Set **Authentication** to **None**.
5. Set the connector's permissions to **Allow all actions** if you do not want per-call confirmations.
6. Enable the connector in a new chat. Without conversation authorization, open with `Call get_agent_brief and follow it for the rest of this chat.` With `conversationAuthToken`, first supply the one-line `setup` instruction from [Optional per-conversation authorization](#optional-per-conversation-authorization). In multi-project mode, an exact target can still be passed directly to `set_project_root`; otherwise the setup card lets the user search the project catalogue or choose a scratch workspace. Later follow-ups recover both authorization and the selected project/scratch binding from ChatGPT's conversation metadata.

There is no server URL to enter in this mode. OpenAI routes the selected tunnel to the supervised client, which supplies Codexify's generated per-process bearer on the local hop. The startup banner prints the runtime-only `/readyz` and `/metrics` URLs. It does not advertise an admin UI because `tunnel-client-runtime` deliberately omits that full-client surface.

### With an externally managed tunnel

1. Start Codexify without `openaiTunnel` or `openaiTunnels` (add `--work-dir /path/to/projects --multi-project` for one connector shared across projects).
2. Put an authenticated reverse proxy or tunnel in front of port `3000`.
3. Create a URL-based developer connector/plugin whose server URL is the resulting HTTPS URL with `/mcp` appended.
4. Configure the connector authentication supported by the client, and enforce access controls at the proxy/tunnel layer.

For example, `ngrok http 3000` is sufficient for a disposable connectivity test, but an unprotected public URL is not an appropriate long-lived deployment. Use provider access policies, source restrictions, mTLS, OAuth, or another control appropriate to the deployment. The `--api-key` option is useful for MCP clients that can send a static bearer token; ChatGPT's connector authentication choices may not support that form directly.

## Host allowlist

Without `openaiTunnel` or `openaiTunnels`, `allowedHosts` is empty by default, which accepts any `Host` header so an externally managed proxy can present an arbitrary hostname. Set it to a list of hostnames to enable **DNS-rebinding protection**: only requests whose `Host` header matches are served.

Native tunnel mode ignores `allowedHosts` and forces the accepted authorities to `127.0.0.1`, `localhost`, and `::1`. It also binds only `127.0.0.1` and removes the permissive CORS layer. These restrictions are part of the mode rather than optional hardening.

## Security

- **Self-update is an explicit privileged operation**: `self_update` is advertised as destructive and open-world, requires `confirm=true`, and accepts only the standard installed executable. Downloads are bounded and SHA-256-verified against the selected GitHub release before any service interruption. The detached worker is a generated private file with fixed arguments; it retains a rollback executable until replacement validation and service restart complete.
- **Path traversal prevention**: every filesystem tool — including `apply_patch` and `view_image` — resolves paths through a guard that rejects anything outside the active project or scratch root. In multi-project mode, both catalogue discovery and project selection canonicalize the configured access root and candidate directory, while scratch selection validates a private exact path outside that root. Traversal and symlink escapes cannot turn either mode into structured-tool access to another workspace.
- **Stable server-config authority**: the implicit config is user-scoped at `~/.codexify/codexify.config.json`, so changing the launch directory does not change command, MCP-server, network, tunnel, or worktree policy. `--config` and `CODEXIFY_CONFIG` are explicit overrides.
- **Bounded Git cloning and GitHub target fetching**: URL-based project selection accepts provider-agnostic HTTPS/SSH repository URLs with or without `.git`, plus GitHub repository roots and HTTPS branch, PR, and full commit URLs. Normalized remote identity lets conventional hosting-service SSH forms such as `git@host:group/repository.git` reuse their HTTPS checkout while keeping arbitrary SSH users and custom-port endpoints distinct. Credential-bearing HTTPS URLs, local/file transports, HTTP, `git://`, query strings, fragments, and unsupported GitHub subpages are rejected, and interactive Git credential prompts are disabled. The configured clone directory is canonicalized inside the access root at startup and revalidated at use time. Resolution uses per-repository cross-process locks, bounded subprocess timeouts, non-interactive `git ls-remote` probes before cloning non-GitHub URLs without `.git` (original URL first, then `.git` appended if needed), private temporary clone destinations, remote verification, exact GitHub branch/PR refspecs or full commit object IDs, and collision refusal. Existing source checkouts are fetched without moving `HEAD`; a conversation already bound to another selection is rejected before the network/disk side effect.
- **Host-authorized native-file ingress**: `import_host_file` accepts only ChatGPT's declared native-file object, rejects local source paths, constrains the download URL and every redirect hop to the configurable `artifactIngress.allowedHosts` allowlist (default `"*"`, which admits any public HTTPS host but never a loopback, private, link-local, unique-local, CGNAT, `localhost`, or metadata address), ignores ambient proxy credentials, and enforces whole-request, idle, size and concurrency limits. Its signed URL and file ID are never logged or returned: RMCP debug/trace payload logging is unconditionally suppressed even when `RUST_LOG` requests it. Destination publication uses a capability-confined directory handle, canonical-path and file-identity revalidation, a private partial file, SHA-256, and atomic no-overwrite linking so traversal, moved roots, symlink escapes, partial visibility and replacement races fail closed.
- **Bounded durable native-file egress**: `export_host_file` accepts only a relative regular-file path inside the active project, opens it through a capability-confined directory handle without following the final symlink/reparse point, rejects traversal and escapes, enforces `artifactEgress.maxFileBytes` before and during streaming, and returns an original SHA-256 receipt plus a standard MCP resource link. The link carries a random 256-bit opaque capability rather than a local path. A private versioned record survives service restarts; eligible immutable snapshots share a global per-user LRU disk budget controlled by `snapshotMaxFileBytes` and `maxSnapshotBytes`. After snapshot eviction, `fallbackToSource` can serve the latest safe file only after revalidating the recorded root and relative path. Audit output records only the number of resource links, never their capabilities or filenames.
- **Bounded transitive resource egress**: a `resource_link` returned by any bridged MCP tool is never passed downstream with its upstream URI. Codexify replaces it with a random 256-bit `codexify://upstream-resource/...` capability tied to that exact upstream peer and URI. `resources/read` forwards through the existing authenticated MCP transport, propagates downstream cancellation, applies the upstream tool timeout, enforces `artifactEgress.maxFileBytes` against advertised and actual content size, rewrites returned content URIs back to the opaque capability, and expires/evicts mappings according to the configured TTL/reference bounds.
- **Instruction boundaries**: AGENTS.md and repository skills stay within the selected workspace; parent directories are not scanned.
- **Namespaced diff state inside Git**: ChatGPT diff checkpoints are exactly two refs per task/project pair under `refs/codexify/diff/`. Synthetic snapshots contain only the selected project path, are built through a temporary index, and never modify the real index or working tree. Generic MCP-client checkpoints are in memory only. Existing `refs/codexify/review/` checkpoints are migrated lazily into the diff namespace. The namespace grows with the number of distinct persistent task/project pairs; the diff section documents inspection and manual removal.
- **Bounded state writes outside the work directory**: `remember` and `update_plan` write `memory.json` under `~/.codexify/projects/`. Multi-project mode writes one small task-binding record or scratch marker under `~/.codexify/conversation-projects/`; durable scratch contents live separately under `~/.codexify/scratch/conversations/`. Full handoffs add a bounded private ownership/alias/token-digest document under `~/.codexify/conversation-continuations/`; raw continuation tokens and raw `openai/session` values are not stored. Physical-conversation authorization writes a small marker under `~/.codexify/conversation-authorizations/`. Native file export writes durable capability records and an LRU-bounded immutable snapshot pool under `~/.codexify/artifacts/`; records remain after snapshot eviction so old conversation links can use source fallback. Binding and authorization filenames are derived from a hash of `openai/session`. Authorization namespaces include a one-way digest of the canonical work directory and configured token, while marker contents store only the grant. Set `memory.enabled` to `false` to disable plans and notes; set `artifactEgress.enabled` to `false` to disable new native exports and bridged resource proxying. Delete only state whose capabilities or bindings you intentionally want to invalidate. See [Context and memory](#context-and-memory).
- **Bounded reads outside the work directory**: [skills](#skills) may live in `~/.agents/skills`, `~/.codex/skills`, or an enabled installed Codex plugin. Automatic reads of `~/.claude/skills` and the Claude plugin registry require `experimental.claudeSkills`. Codex plugin discovery reads only Codex's user config, active plugin-cache package, manifest, and declared skill roots; `skills_read` then opens files only inside a discovered skill package. Its `resource` path is checked against the skill's own directory, so it cannot walk out into the rest of your home directory. `skills_list` reports the absolute path of every skill it found. Set `skills.enabled` to `false` to switch it off, `skills.includePlugins` to `false` to suppress plugin packages, or `skills.dirs` to point the standalone user scope somewhere you choose.
- **Read-only Codex configuration discovery**: MCP import and the project catalogue read the user-level Codex `config.toml` without rewriting it. Project discovery inspects only the top-level `projects` table, does not read candidate project contents, and suppresses rejected absolute paths from MCP output. Set `projectCatalog.codexConfig.enabled` to `false` to disable that provider. Native Codex trust does not override the Codexify access-root boundary.
- **Command execution authority**: `exec_command` performs no command allow-listing or shell-token filtering. Every non-empty command runs through the selected shell with the full authority of the Codexify process. `exec.maxSessions`, `exec.idleTimeoutMs`, and output limits bound resources; they do not restrict what a command may do.
- **Bridged servers carry delegated authority**: an explicit `mcpServers` entry or an automatically imported Codex MCP—including one contributed by a Codex plugin—can receive model-directed calls. A stdio upstream launches a real process that runs as your OS user; a Streamable HTTP upstream receives calls plus its configured bearer token and HTTP headers. Catalog mode reduces connector-schema exposure, not runtime authority: `mcp_call_tool` can still dispatch any filtered catalogue entry. Only bridge servers you trust, use `tools`/`disabledTools` to narrow callable operations, prefer catalog mode to keep transitive schemas private, keep secrets in `bearerTokenEnvVar`/`envHttpHeaders` rather than static JSON, set `codexMcp.useCli` to `false` to exclude plugin-only discovery, or set `codexMcp.enabled` to `false` to disable all automatic Codex import. Launch, connection, authentication, and handshake failures are reported rather than silently ignored.
- **Native OpenAI tunnel is outbound-only**: Codexify binds its MCP listener to loopback and supervises OpenAI's official runtime-only tunnel client. Startup fails unless the runtime reports `/readyz` and completes a control-plane poll. Failure of either process stops the other, and HTTP shutdown has a bounded grace period before remaining connections are aborted.
- **Optional browser automation is a private, fail-closed boundary**: the companion listens only on IPv4 loopback and publishes a private, non-symlink descriptor containing a random bearer token. Rust validates the live PID, exact protocol/build hash, endpoint, permissions, account fingerprint, model/effort catalog, pairing generation, and canonical ChatGPT URL before use. Conversation URLs, one-time pairing references, unread Markdown, goals, prompts, browser output, and account fingerprints are private state: payload logging omits sensitive goal results, schema-marked inputs are redacted, audit records retain shape and sizes rather than values, and normal companion errors do not echo prompts or page content. The owner page never receives the descriptor, bearer, or control endpoint. This remains unofficial ChatGPT UI automation; picker-confirmed model unavailability permits a verified lower-ranked selection. UI drift, ambiguous Send, approval, authentication, rate limits, account changes, and interference fail closed without automatic replay.
- **The loopback MCP hop is authenticated**: native mode generates a random per-process bearer token and configures the tunnel runtime to send it on MCP requests and discovery probes. The token is never printed, written to the config file, or inherited by model-launched commands and bridged MCP children.
- **Optional conversation-level authorization**: `conversationAuthToken` blocks all tools except the deliberately innocuous `setup` wire tool until the stable ChatGPT conversation presents the configured authentication token as `ref`. Successful grants persist by hashed conversation identity and are invalidated by token rotation; clients without `openai/session` get transport-only grants. Initialization withholds the project-aware brief until authorization succeeds. The `setup(ref)` naming and SHA-256-shaped token avoid ChatGPT's false-positive connector secret-leak refusal; they do not make the token public or replace real authentication. This gate controls model conversations, not network callers: keep the native tunnel, reverse proxy, ChatGPT workspace, and local account secured independently. The token remains plaintext in `codexify.config.json` because the server must compare chat-supplied values, so keep that file private and out of version control.
- **Verified tunnel-client installation**: the managed client is pinned to a specific official release and per-platform archive SHA-256 embedded in Codexify, extracted by exact filename under size limits, installed atomically with private permissions, and hash-checked against its installation manifest on subsequent starts. Set `clientPath` to opt out of managed installation while retaining compatibility checks.
- **Tunnel secrets are references, not config values**: `openaiTunnel.apiKeyRef` and every `openaiTunnels[].apiKeyRef` accept only `env:NAME` or `file:/path`; literal API keys are rejected. Codexify resolves each value and exposes it only to its tunnel child under a synthetic environment name, while the child receives a clean, allowlisted environment. Use restricted runtime keys with Tunnels **Read** + **Use**, not admin keys. Private key-file permissions are enforced on Unix. Same-user process inspection and same-user file access remain outside this boundary.
- **Optional bearer token auth in non-native mode**: set `--api-key` to require an `Authorization: Bearer <key>` header on all requests except `/health`. Native mode instead owns its private per-process bearer token. ChatGPT Plugins do not support simple bearer token auth for URL-based connectors.
- **Host allowlist**: set `allowedHosts` to pin the accepted `Host` header for DNS-rebinding protection. See [Host allowlist](#host-allowlist).
- **Tool payload logging is explicitly sensitive**: `toolLogging` / `--log-tool-payloads` can retain source code, paths, commands, model output, and data returned by delegated MCP servers. Redaction removes configured and heuristically recognized credentials before byte-bounded truncation; MCP image content-block base64 and resource-link capability URIs are always omitted. Arbitrary sensitive literals still cannot be identified perfectly. Leave the mode `off` unless the operational visibility is worth that exposure, and protect the process logs accordingly.
- **Audit records exclude payloads by default**: `--audit` writes hashes, timings, result sizes, and redacted argument shape rather than source, file paths, credentials, or returned output. Command previews require a separate opt-in and remain potentially sensitive even after configured and heuristic redaction, so protect the audit file as operational data.

There is no shell-command sandbox or allowlist. Shell redirection and explicit
absolute or parent paths can reach outside the active project or scratch root even
though each command starts with that root as its cwd. Multi-project and scratch
selection isolate Codexify's structured tools and logical per-conversation state;
neither is an operating-system sandbox. Treat everything below as reachable by
whoever is authorized to use the configured connector or external endpoint:

- everything in the active project or scratch root, read and write
- in multi-project mode, any project beneath the configured access root can be selected by a new conversation or unbound transport session, and an exact supported Git repository URL can add a checkout beneath `projectCloneDir`; GitHub branch, PR, and commit URLs can additionally target exact revisions
- anything else the user account running the server can touch, via the unrestricted shell
- the network, from your machine
- anything a bridged MCP server can do

For clients without stable ChatGPT conversation metadata, `exec_command`
sessions are killed when the MCP transport closes. ChatGPT conversation-owned
sessions instead survive connector transport replacement and are killed by
`exec.idleTimeoutMs` or server shutdown. In either case the kill includes child
processes: `taskkill /T /F` walks the process tree on Windows, and on POSIX each
session gets its own process group that is signalled as a whole. A process that
deliberately re-parents or daemonises itself still escapes, so check for strays
if a run leaves something listening.

The native OpenAI tunnel removes the general public-URL exposure, but it does not reduce the authority of a successful tool call. Keep tunnel and connector permissions narrow and do not run Codexify as an account with access you do not intend to expose. In multi-project mode, the entire access-root subtree is intentionally selectable, while unrestricted shell commands can reach anything the service account can access. For an external tunnel, require tunnel-level access control rather than relying on URL secrecy.

## Dev commands

```bash
cargo run -- --work-dir /path/to/project   # run against a project
cargo build --release                       # optimized binary at target/release/codexify
cargo test                                  # run the test suite
cargo clippy --all-targets                  # lints
cargo fmt                                    # format
```

The design and module layout are documented in [ARCHITECTURE.md](ARCHITECTURE.md).


### Interactive workspace selection and switching

In multi-project mode, a greeting or ambiguous request leaves the setup picker
open. It does not imply permission for scratch. The agent can call `chat_await`
while unselected; it waits for the user's workspace choice and returns the new
path with `required_next_action: get_agent_brief`. The preselection brief contains
selection guidance rather than project instructions.

The picker offers a **GitHub URL** field for repository, pull-request, branch,
and full-commit URLs. It uses the same resolver as `set_project_root`; failed
selection preserves the URL and leaves the picker open. The worktree checkbox
continues to override placement for that selection only.

Each local project has a **Worktrees** action. It lists registered Git checkouts
with their name/branch, absolute path, and last use recorded by Codexify. Older
checkouts with no usage record show **Not recorded**, not an inferred date.
The list includes managed and ordinary Git worktrees and the source checkout.
Selecting an existing entry overrides the create-worktree preference and reuses
its files, branch and uncommitted changes unchanged. This works in a new
conversation as well as after a workspace switch. Manual worktree reuse transfers
only the workspace; it does not attach another task's messages, diff state, or
running command sessions. Use the setup card's full continuation prompt when the
new conversation should take over the whole Codexify task.

**Switch to another project** calls an app-only action using the currently
displayed path. A stale card cannot reset a different selection. Prior binding
records are retained under `previous-workspaces` so saved checkouts and scratch
paths can still be resumed. No project files, scratch files, or existing commands
are deleted. In-flight commands remain in their original working directory.

Agent-facing tool results include an optional `workspace_changed` notice until
a successful `get_agent_brief` acknowledges the new selection. Project operations
are blocked until that brief is read. The notice includes previous/current paths
and directs the agent to reload AGENTS.md, environment, skills and saved state.
This also works without Markdown chat. A pending `chat_await` wakes on the switch.
The chat panel remains mounted and preserves an unsent draft; transcripts stay
in their existing per-workspace, per-task metadata locations.

The panel tracks the actual selected workspace, not only whether one is selected.
A changed workspace resets history, pagination, receipt offsets, and counters
before loading its transcript. The workspace path is shown in the chat header.
Late requests from a previous context cannot repaint the panel, including after
a rapid A → B → A switch. Theme, collapse state, and the composer draft remain.

Private chat actions compare `expected_workspace` and `expected_chat_file` with
the server-resolved destination; neither value is an arbitrary path selector.
Sends and file actions require `expected_chat_file` in multi-project mode, so
older mounted cards must be reloaded. Messages accepted for the previous workspace
stay there. Failed or unconfirmed sends retain their original destination and
request ID; they appear under a retained-messages section in other workspaces
and can be checked or retried after returning. They are never automatically
resent to the new workspace. Legacy pending messages with no known destination
are retained for manual copying rather than assigned a guessed destination.

### Tunnel-scoped connector schema status

Every configured OpenAI tunnel forwards to a distinct local MCP route. A
`tools/list` request on that route persists the schema version served to that
tunnel, even when discovery contains no `openai/subject`. Records are independent
of the ordering or addition/removal of other tunnels and survive restarts.
Initialization, ordinary tool calls, widget polling, and opening settings do not
count as schema reloads. On the ordinary `/mcp` route, identified caller metadata
is still required; anonymous requests are not attributed to another caller.

The widget compares the running schema, the recorded tunnel/connector schema,
and this conversation's original setup marker. An old connector shows Refresh.
A current connector with an old conversation shows **Start a new conversation**,
with a copyable continuation prompt created from a one-time task token. Only
version strings are compared; there are no schema fingerprints. Separate
connector installations sharing one tunnel cannot be distinguished when discovery
is anonymous; configure a separate tunnel for independently tracked installations.

Refresh opens a dimmed, keyboard-accessible popover explaining **Settings →
Plugins → Codexify connector → scroll to the bottom → Information → Refresh**.
It includes a direct connector-settings link without a text fragment
when the widget host exposes the connector slug, otherwise a Plugins-settings
link. Opening that link is not treated as proof of refresh. ChatGPT controls
these settings URLs, so manual instructions remain available when navigation
is unsupported.

### Automatic error retries

`agentChat.automation.newConversationOnLoadRateLimit` defaults to `false`.
Enable **New conversation when loading is rate-limited** under **Settings →
Chats & goals → Automatic retries**, then restart Codexify, to recover from a
confirmed HTTP 429 while loading an existing ChatGPT conversation. This includes
the transcript API returning 429 after the document itself loaded successfully.
The same Codexify task, workspace, history, selected model/effort, pending messages,
and goal continue in a freshly created and automatically paired ChatGPT chat.
The shared browser stays on that chat through verification and acceptance of
the first work prompt; other chats and account maintenance cannot navigate away
during the handoff. A failure before the first work prompt is sent retains the
page for its normal retry policy. Stop/cancellation, expired pairing, or loss of
the browser reservation ends the handoff.

This option follows the automatic-retry and per-action pause controls. It does
not trigger for ordinary local cooldown waits, authentication failures, model
limits, unconfirmed network errors, or a prompt that may already have been sent.
A failed replacement creation does not recursively create more conversations.
Rate limits and `Retry-After` still apply to subsequent existing-chat loads;
fresh creation is a separate browser operation.

`agentChat.automation.automaticRetries` defaults to `true`. Change **Settings →
Chats & goals → Automatic retries** to apply the policy immediately, including
retries already queued. With it off, initial sends and normal goal continuations
still work, and failed actions can be retried manually. Error retry backoff is not
scheduled until the option is enabled again.

The same settings section exposes `agentChat.automation.retryTimings`. All timing
changes require **Restart Codexify** to apply to both the retry scheduler and the
shared browser. Infinite retries are disabled by default:

| Setting | Default | Purpose |
| --- | --- | --- |
| `infiniteRetries` | `false` | Repeat the final delay indefinitely for eligible failed actions and active goals. |
| `actionDelaysSeconds` | `[30, 60, 120, 240, 480]` | Confirmed-unsent browser action failures. |
| `chatgptAccessDelaysSeconds` | `[180, 300, 600, 1200, 1800, 3600]` | Sign-in, conversation access, and actual rate-limit failures. |
| `goalRecoveryDelaysSeconds` | `[60, 120, 240]` | Recover an active goal after a continuation; each effective wait is at least `offlineTimeoutMinutes`. |
| `jitterPercent` | `10` | Add a stable random wait between 0 and this percentage of each retry delay or approval resume wait. Set to `0` for no jitter. |
| `approvalResumeGraceSeconds` | `180` | Wait for agent activity after accepting an approval before considering another continuation. |
| `conversationLoadIntervalSeconds` | `180` | Minimum interval between healthy conversation document loads or reloads across all chats. Same-page reuse needs no load. Actual HTTP 429 backoffs still apply. |
| `conversationUnavailableCooldownSeconds` | `300` | Shared conversation loading cooldown while a conversation is inaccessible. |
| `rateLimitCooldownSeconds` | `180` | Shared fallback cooldown after HTTP 429 when no valid `Retry-After` is supplied. |

### Automatic activity circuit breaker

Codexify counts every dispatched browser action (each opens or reuses its
conversation), accepted Sends, recoveries (goal recovery and replacement
conversations), turn renewals and worker turns. `GET /api/health` on the owner
UI reports them as `automationActivity`: lifetime `totals`, counts in the last
10 minutes (`window`), the `limits`, and the breaker state.

When automatic work reaches a limit within 10 minutes (180 dispatches, 12
recoveries, 12 renewals or 60 worker turns), the breaker opens for 15 minutes.
While it is open, recoveries, renewals and worker turns stay queued and resume
afterwards; owner messages, pairing and new-chat setup are never held. Agent
status reports the resume time as `capacity.automaticWorkHeldUntilMs`.

In the GUI, enter retry schedules as comma-separated durations, for example
`30s, 1m, 2m`. Bare numbers mean seconds. The JSON configuration always stores
whole seconds. Each schedule accepts 1–32 entries, each between 1 second and
24 hours. Each entry is the wait after the preceding failure. With infinite
retries enabled, the final delay repeats; disabling it restores a finite retry
budget. The other waits accept 1–86400 seconds, and jitter
accepts 0–100 percent. Clearing a field or choosing **Use default** restores its
application default.

The normal conversation loading interval still applies during error cooldowns;
an HTTP `Retry-After` is also respected. A chat's retry becoming due cannot bypass
the shared browser cooldown. Reusing an already-open, healthy conversation does
not consume a document-loading slot. An explicit owner **Retry** bypasses these
local cooldown checks for that attempt. Account verification, browser ownership,
and protection against replaying accepted messages still apply. The manual load
also reserves the next automatic loading slot; it does not disable throttling for
other chats or later retries. Server rate-limit deadlines still apply to manual
retries. Conversation API requests are monitored too: a successful document load
can still contain a throttled history request. Such failures use a shared cooldown
and do not count as broken conversations.
History-read and submission rate limits have separate persisted deadlines. A
history-read limit delays conversation document loads while healthy loaded chats,
fresh-chat setup, and account settings remain usable. A submission limit delays
all sends. Sidebar-list throttling does not declare an individual chat broken.
If a local cooldown blocks an action before a request is attempted, the action
stays queued with a neutral **Waiting for the shared browser** countdown. It runs
when the shared loading slot becomes available, without recording a failure,
consuming a retry, or starting another backoff. This also applies to initial sends
when automatic retries are disabled. Actual failed requests still use their
configured retry schedule; if a due retry must wait for a shared slot, only that
availability deadline applies until it can run. Another chat using the slot can
extend the wait without consuming a retry. Queued waits survive server restarts.

Changing schedules and restarting retains
attempt counts and uses the original failure time for pending retries; shortening
a schedule can exhaust an existing finite retry budget. Accepted or uncertain sends
remain protected from automatic replay regardless of timing settings.

The private Chrome companion confirms Send with both a new conversation turn and
a successful response to the UI's own conversation submission. An optimistic
message bubble alone cannot release browser ownership. Rejected or unconfirmed
submissions retain uncertain-send protection. Existing paired conversations reuse
their connector context; new chats still require explicit connector selection.
Routing a goal continuation into an old turn is not proof of a fresh turn. If
that request exposes a delayed Stop control, recovery waits for it to become
usable and ends the stalled turn on the verified account and conversation.
The original send remains uncertain: recovery does not reload the page or replay
that action. The next scheduled goal continuation is a distinct action. New
workers always leave Temporary chat drafts before creating a saved conversation.
The model picker retains its verified control identity when opening changes the
button's presentation attributes. Menu waits honor cancellation and use bounded
selector reads so a missing control can fail before the browser watchdog closes
an otherwise usable window.

In infinite mode, an agent's proposed blocker keeps the goal active until the
same reason is reported across three distinct goal turns spanning at least one
minute. Repeated calls in one turn do not count. The agent must check alternatives,
record evidence and the exact external input needed, and continue independent work.
Explicit stops, pauses, completed goals, and confirmed persistent blockers still
stop automatic goal work.

### Broken conversations and agent teams

Enable **Automatically replace repeatedly inaccessible chats** in a chat's
connection settings. The app first retries the original URL. Replacement requires
three distinct confirmed-unsent conversation-load failures over at least one minute,
an idle browser with the same account, and no live worker activity. A successful
load/send clears the failure evidence. Local loading cooldowns do not count as
failed chats. Automatic replacements are spaced at least 30 minutes apart.

A replacement uses `continue_task` to preserve the logical task, workspace,
goal, model/effort, history, queue, plan, memory, journal, and resident commands.
The old physical conversation is retired after the replacement claims ownership;
the existing Codexify task remains in the sidebar. The goal's turn metrics show
the number of failed physical chats. **Replace broken chat** is also available for
a confirmed inaccessible conversation. Uncertain or accepted sends are never replayed.

Creation publishes the pending owner and creation state together. Late polls from
an older physical owner cannot cancel or downgrade the handoff. Starting a new
pairing also clears the previous physical turn's clock and handoff in that same
transaction, preserving the goal and durable progress. If preparation is
interrupted before any browser action exists, recovery can retry the reservation
without incrementing the failed-chat count. Interrupted sends retain
uncertain-send protection and are not replayed automatically.

The **Agents** button beside **Add goal** creates up to eight workers per request
and 32 children per team. Workers inherit the parent's selected project and model/
effort, with independent goals and progress. Give editing workers separate scopes;
inspection workers default to read-only instructions. The team controls expose
role, scope, status, and milestone reports. The coordinator's chosen role is
saved as the worker's chat title; an owner-renamed title is preserved on retries.
Reusing the same request ID is
idempotent; changing its arguments is rejected.

Agent teams are off by default in Settings → Agents. **Worker levels**
(`agentChat.features.maxWorkerDepth`) defaults to **1**: the main agent may
create workers, and workers cannot create further workers. Set it to **2** to
allow workers to create one further level. Per-chat delegation permissions still
apply. Changing the limit does not stop existing workers. Restart Codexify after
changing it.

After enabling
them and opting into delegation for a chat, use `agent_spawn` for requested work. **Allow requested delegation** can explicitly
disable or re-enable this behavior for a chat. Agents use `agent_status` to coordinate and
`agent_report` for findings. Worker chats cannot recursively delegate by default.
Explicitly enabled delegation is inherited by newly created descendants; a
read-only worker can create only read-only assignments. Agent creation queues
from the saved model/account selection without opening a model picker or waiting
for another browser action. Dispatch still checks the live account and exact
selection before sending.
These are cooperative instructions, not an operating-system file-write sandbox.
Failed initial worker creation is retried automatically on the configured retry
schedule only after confirmed non-submission, with fresh pairing credentials and
the same worker identity and goal. Unknown submission outcomes remain protected
against duplication. Once pairing succeeds, a new worker starts its active goal
without waiting for the normal conversation offline timeout.
Generated team development-access updates, coordinator instructions, inter-agent
messages, and report notifications reach agents in the background and are
omitted from the displayed user conversation, including older notices. Team
reports remain available through the Agents panel and `agent_status`.

The Agents panel shows the saved delegation mode and refreshes team progress while
open. Creation errors stay beside the worker drafts, which retain their request
ID for a safe retry. Its header and action footer remain visible while the worker
cards scroll, with themed fields on desktop and mobile. Enabled parent briefs
explicitly describe `agent_spawn`; referring to existing worker notes is not a
substitute for creating and tracking a requested team.

The sidebar always groups recorded workers in a collapsible **Agents** section below
their coordinator, with reserved setup slots and role/status summaries.
Search includes worker roles and scopes. Pinned workers remain
in Pinned; expansion and focused controls survive polling.

An active goal continues through recoverable errors and managed handoffs until
its result is implemented and verified. Coordinators inspect `agent_status`,
review reports and actual task activity, and assign useful follow-up work rather
than treating a completed audit as completion of the overall goal. Explicit user
stops, approvals, retry deadlines and concrete external blockers still apply.

Git checkpoint warnings are drained under the command deadline while retaining
at most 64 KiB of stderr. Additional warnings are marked as omitted; the actual
Git exit status still decides success, and stdout retains its protocol limit.
Initial worker setup retries do not start the 30-minute interval between actual
conversation replacements. The first replacement still requires three distinct
confirmed-unsent failed loads spanning at least a minute, an idle same-account
browser, and no live worker activity. Later replacements retain that interval.

Parent coordinators also have `agent_control` and per-worker controls in the panel:
instructions, goal updates, pause, resume and stop. Only the recorded parent can
control its own children, within the same selected project and account. Workers
can read sibling status but cannot control siblings or parents. Lifecycle and goal
changes compare `expectedRevision` under the goal-store lock. Stable control IDs
and durable receipts prevent duplicate instructions and old pause/stop replays.
Messages from the verified direct parent, through either `agent_message` or
`agent_control(message)`, resume a coordinator-paused child. The instruction is
delivered before the pause is released. Sibling messages and child reports do not
resume paused recipients. Explicit Stop, completed goals and retirement retain
their existing lifecycle controls. A goal edit or pause retains
any in-progress browser action and its accepted/uncertain-send ledger. Interrupted
multi-step controls report their recorded change and require fresh status before
any remaining action; they never claim completion or blindly replay a resume.
Worker cards expose reports, errors, goal revisions, tool counts and stopped state.
Polling preserves focused instructions and retry drafts.
`agent_message` lets workers and their parent exchange focused dependency requests,
answers and handoffs inside the recorded team. It has durable duplicate protection,
checks current team/project/account membership, and uses the recorded
direct-parent relationship to authorize resumption. Other team messages cannot
resume a paused recipient or reopen a finished assignment. `get_agent_brief` and
new worker goals include the
[team working agreement](AGENT_COORDINATION.md), covering job distribution, scopes,
message format, independent work, conflict escalation and verified reporting.

A real ChatGPT maximum-conversation-length banner enters the existing guarded
broken-conversation replacement path. Detection requires the visible app error
and Start new chat control, ignores quoted/hidden examples, preserves genuine
drafts and approvals, and does not click Start new chat. Repeated confirmed-unsent
probes, account/activity guards and the existing handoff verification still apply.

**Pause retries** keeps the saved error but stops automatic retries for that
failure across browsers and restarts. **Retry** (or **Continue**) starts a manual
attempt and clears that pause. **Dismiss** clears the saved error and cancels its
retries without clearing the goal or marking unsent user messages as delivered.
New user intent can resume work. Fresh agent activity also clears stale goal-only
continuation failures, including failures that exhausted their retry budget;
accepted-message records remain intact.

### Creating a new chat from an existing worktree

In **New chat → Worktrees**, selecting the worktree name reuses its checkout.
**New from here** creates a fresh managed worktree at that checkout's current
commit. The Create a worktree checkbox can switch between these choices.
Uncommitted changes in the base checkout remain there and are not copied.

An explicit worktree-list selection is checked against the selected authorized
source project. A standard linked-worktree path can also be pasted into Project
path or Git URL with Create a worktree enabled. Its Git registration and backlink
must validate against a source project under the configured access root. The
new worktree retains that source project in its saved binding; its base commit
is pinned without refreshing or substituting an upstream commit.

### Windows upstream integration (2.3.15)

The Windows branch includes upstream 2.3.15 (`ca9f41bd`) with the local
continuation, broken-conversation recovery, worker delegation, and Stop recovery
changes retained. Connector refresh keeps exclusive ownership throughout its
120-second budget, including restoration; browser and native protocol versions
must be upgraded together.

Confirmed fallback selections now update the saved model/effort picker and usage
attribution while preserving newer manual choices. Duplicate browser events keep
the original send time. Queued browser-cooldown overrides are labelled Do now;
failed actions retain Retry. These upstream changes retain the local activity,
unsent-draft, Stop, and goal-handoff recovery guards.

Upstream goal reports require both an explanation and next steps. The local
infinite-goal blocker audit compares the concrete reason alone, so changing the
next steps does not restart its three-turn, 60-second persistence check.

Windows integration also retries transient credential publication locks and
passes ordinary drive paths to Git when filesystem canonicalization returns a
verbatim prefix. On narrow screens, goal metrics wrap below the goal text so
the failed-chat count cannot hide the objective.

Automatic recovery ignores hidden composer scaffolding and zero-width empty
placeholders. Exact fixed goal-control prompts and unfinished app queries can be
reset after account and conversation verification. Other unchanged prompts can
be recovered after a browser restart only when a private hash-only draft journal
records that Send had not started; the journal switches to uncertain before the
Send click. Real user edits and uncertain sends containing user messages remain
protected.

An incomplete turn-handoff report cannot hold an active goal indefinitely. After
ten minutes without native work, a real negative inspection of the same account
and conversation can release that renewal gate and advertise a distinct goal
continuation. Missing observations, pending tool calls, resident commands, waits,
pauses, explicit stops and rate-limit deadlines continue to prevent interruption.
This also covers an accepted renewal action, and a newer active owner goal saved
during the old response. Recovery retains the accepted action identity and kind,
binds the fresh continuation to the current goal revision, and allocates a new
goal action instead of resending the renewal.
Saved progress is restored through the normal goal and rollout tools; a missing
handoff is never marked complete and accepted messages are never replayed.

Confirmed-unsent interference uses the normal automatic retry backoff, including
infinite mode, instead of requiring a manual Retry. Real edited drafts are still
preserved on each attempt. Explicit pauses, cancellations, accepted/uncertain
sends and delivered-message fences continue to block replay. Terminal attempts
clear stale in-progress flags without resetting their retry counters.

If an old response exposes End turn only after prompt insertion, recovery can
remove the unchanged journal-owned unsent text, stop that response in place once,
and rebuild the baseline, editor, model, connector and account checks before
Send. It does not reload or steer an accepted message into the old turn.

Browser recovery distinguishes failed observation from process failure. Health
and handoff reads cancel without closing Chrome, renderer liveness requires
repeated failed probes spanning a minute, and native recovery requires repeated
explicit unavailable responses for the same live PID. HTTP observation timeouts
retain that process. A closed/dead process remains immediately recoverable.
Private Chrome orphan recovery also checks parent creation times to distinguish
PID reuse from an actual live owner; unrelated profiles are never selected.

A timed-out or cancelled existing-conversation load also preserves Chrome when
the composer, model, connector and Send have not been reached. Its terminal
receipt stays unsent, while the late navigation retains the action lease and
blocks other UI mutations until it settles. Liveness uses real renderer probes
during that cleanup. Cancellation is checked again after navigation, so late
completion cannot submit the old prompt. Mutating or uncertain actions retain
their existing recovery and acceptance guards.

Account-session, billing and connector-maintenance observations also have
cancellation deadlines. A stalled read releases maintenance without retiring
Chrome; UI mutations retain their own deadlines and ownership checks.
A saved pre-Send goal start whose browser receipt disappeared can recover after
the start deadline only with fresh idle, authenticated, same-account browser
health before and after an actual missing-action response, no live or queued
action, and no recent native activity or resident commands. It becomes an
uncertain terminal action and continues through a distinct goal turn. Accepted
sends and user-message actions never take this path.

The parent chat now has Auto mode: one objective enables delegated development,
managed conversation recovery and a rolling implementation/verification plan.
The parent keeps doing its own development while assigning concrete worker goals
and owned scopes. Manually added workers default to inspection and testing; development access
requires an explicit assignment choice or the team development-access switch. Goal reassignment
can also update scope through `agent_control` with a fresh revision.

Agents communicate through `agent_message`, `agent_report`, and `agent_status`.
Messages are delivered directly with stable IDs and duplicate protection.
Reports save full evidence and notify the coordinator through the same guarded
message path; paused or stopped coordinators remain paused or stopped.
`agent_status` returns compact progress by default; `includeReports: true`
requests complete saved reports. No project coordination file is created.

### Optional Windows additions

All added features are off by default, including for older configurations that
omit their keys. In Settings → Agents, enable Agent teams, Auto mode,
or AI agent control individually. Worker chats are always grouped beneath their
coordinator; the legacy `agentFolders` setting is ignored. Settings → Chats & goals
contains Conversation recovery and Retry without a limit.
AI agent control is a separate off-by-default switch. With Agent teams
and browser automation enabled, it exposes `agent_client` for persistent team
setup, worker control, reports, and reconnects from standard MCP clients.
The service automatically starts and publishes one MCP/HTTP/JavaScript connection
alongside its tunnel. `codexify agents connection` prints it, and
`codexify agents instructions` prints short instructions for any AI.
See [universal agent connection](CODING_APP_AGENTS.md) for usage and tool
examples. There are no app-specific profiles. The connection has its own scoped
credential and works in tunnel mode.
Agent teams also requires the per-chat delegation setting before an agent may
spawn workers; the owner can still explicitly create a team from the panel.
Auto mode requires Agent teams and automatic retries. Conversation recovery has
a separate per-chat switch; its global switch also governs manual replacement.

In Settings → Browser, Browser simplicity selects Off, Simplified or Bones for the
ChatGPT sidebar, typography, decoration, motion, and offscreen history rendering. Stalled
browser recovery controls automatic draft/editor/Stop and incomplete-handoff
recovery. Fresh configurations retain the full interface; existing minimalUi
choices remain compatible. Request blocking remains a separate opt-in.
Restart Codexify after changing these settings; refresh the connector after
changing Agent teams so its agent tools match the selected setting. Selecting
Use default removes the override and returns each added feature to off.
