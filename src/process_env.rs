//! Environment boundaries for subprocesses.

use std::ffi::{OsStr, OsString};

use tokio::process::Command;

use crate::types::AppConfig;

/// Pipe-based management helpers must not inherit a foreground server's
/// console or its control events. This boundary also applies to short probes.
pub(crate) fn isolate_console(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

pub const CHILD_CONTROL_PLANE_API_KEY_ENV: &str = "CODEXIFY_OPENAI_TUNNEL_API_KEY";
pub const CHILD_MCP_AUTHORIZATION_ENV: &str = "CODEXIFY_INTERNAL_MCP_AUTHORIZATION";
pub const SERVICE_SUPERVISED_ENV: &str = "CODEXIFY_SERVICE_SUPERVISED";

const TUNNEL_ENV_PASSTHROUGH: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "USERPROFILE",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
];

pub fn scrub_untrusted_child_env(command: &mut Command, config: &AppConfig) {
    for tunnel in config.configured_openai_tunnels() {
        if let Some(name) = tunnel.api_key_ref.strip_prefix("env:") {
            command.env_remove(OsStr::new(name));
        }
    }
    command
        .env_remove(CHILD_CONTROL_PLANE_API_KEY_ENV)
        .env_remove(CHILD_MCP_AUTHORIZATION_ENV)
        .env_remove(SERVICE_SUPERVISED_ENV);
}

pub fn isolate_tunnel_child_env(command: &mut Command) {
    let preserved = TUNNEL_ENV_PASSTHROUGH
        .iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (OsString::from(name), value)))
        .collect::<Vec<_>>();

    command.env_clear();
    command.envs(preserved);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::config::default_config;
    use crate::types::OpenAiTunnelConfig;

    #[test]
    fn untrusted_children_explicitly_remove_the_referenced_tunnel_key() {
        let mut config = default_config(PathBuf::from("/tmp"));
        config.openai_tunnel = Some(OpenAiTunnelConfig {
            enabled: true,
            tunnel_id: "tunnel_0123456789abcdefghijklmnopqrstuv".into(),
            api_key_ref: "env:PRIVATE_TUNNEL_KEY".into(),
            organization_id: None,
            client_path: None,
        });
        config.additional_openai_tunnels.push(OpenAiTunnelConfig {
            enabled: false,
            tunnel_id: "tunnel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            api_key_ref: "env:SECOND_PRIVATE_TUNNEL_KEY".into(),
            organization_id: None,
            client_path: None,
        });
        let mut command = Command::new("ignored");

        scrub_untrusted_child_env(&mut command, &config);

        let removed = command
            .as_std()
            .get_envs()
            .filter_map(|(name, value)| value.is_none().then_some(name))
            .collect::<Vec<_>>();
        assert!(removed.contains(&OsStr::new("PRIVATE_TUNNEL_KEY")));
        assert!(removed.contains(&OsStr::new("SECOND_PRIVATE_TUNNEL_KEY")));
        assert!(removed.contains(&OsStr::new(CHILD_CONTROL_PLANE_API_KEY_ENV)));
        assert!(removed.contains(&OsStr::new(CHILD_MCP_AUTHORIZATION_ENV)));
        assert!(removed.contains(&OsStr::new(SERVICE_SUPERVISED_ENV)));
    }

    #[test]
    fn tunnel_passthrough_excludes_configuration_and_secret_variables() {
        assert!(!TUNNEL_ENV_PASSTHROUGH.contains(&"CONTROL_PLANE_BASE_URL"));
        assert!(!TUNNEL_ENV_PASSTHROUGH.contains(&"CONTROL_PLANE_API_KEY"));
        assert!(!TUNNEL_ENV_PASSTHROUGH.contains(&"OPENAI_API_KEY"));
        assert!(!TUNNEL_ENV_PASSTHROUGH.contains(&"HTTP_PROXY"));
        assert!(!TUNNEL_ENV_PASSTHROUGH.contains(&"SSL_CERT_FILE"));
    }
}
