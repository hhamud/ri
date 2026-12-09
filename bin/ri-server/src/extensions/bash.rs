use super::contained::CagedWorkspace;
use anyhow::Result;
use async_trait::async_trait;
use ri_sdk::extension::{Extension, ToolContext, ToolManifest, ToolResult};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(crate) fn sh_dq(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '\"' | '$' | '`' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

pub fn bash_env_prefix(session_id: &str, config: &crate::cage::CageConfig) -> String {
    let scratch = config.scratch_dir.join(session_id);
    let scratch = scratch.display().to_string();
    let uv_bin = sh_dq(config.uv_bin_dir.trim());
    let scratch_q = sh_dq(&scratch);
    let toolchain_bins = config
        .toolchain_dirs
        .iter()
        .map(|dir| {
            let dir = dir.trim_end_matches('/');
            if std::path::Path::new(dir)
                .file_name()
                .is_some_and(|name| name == "bin")
            {
                sh_dq(dir)
            } else {
                sh_dq(&format!("{dir}/bin"))
            }
        })
        .collect::<Vec<_>>()
        .join(":");
    let toolchain_path = if toolchain_bins.is_empty() {
        String::new()
    } else {
        format!("{toolchain_bins}:")
    };
    let mut prefix = String::new();
    prefix.push_str(&format!(
        "export PATH=\"{toolchain_path}{uv_bin}:{scratch_q}/venv/bin:{scratch_q}/uv-tools/bin:$PATH\"; "
    ));
    prefix.push_str(&format!("export UV_CACHE_DIR=\"{scratch_q}/uv-cache\"; "));
    prefix.push_str(&format!("export UV_TOOL_DIR=\"{scratch_q}/uv-tools\"; "));
    prefix.push_str(&format!(
        "export UV_PYTHON_INSTALL_DIR=\"{scratch_q}/uv-python\"; "
    ));
    prefix.push_str(&format!("export VIRTUAL_ENV=\"{scratch_q}/venv\"; "));
    prefix.push_str(&format!("export CARGO_HOME=\"{scratch_q}/cargo-home\"; "));
    prefix.push_str(&format!(
        "export CARGO_TARGET_DIR=\"{scratch_q}/cargo-target\"; "
    ));
    prefix.push_str(&format!("export TMPDIR=\"{scratch_q}/tmp\"; "));
    prefix.push_str(&format!("export XDG_CACHE_HOME=\"{scratch_q}/cache\"; "));
    prefix.push_str(&format!("export XDG_CONFIG_HOME=\"{scratch_q}/config\"; "));
    prefix.push_str(&format!("export XDG_STATE_HOME=\"{scratch_q}/state\"; "));
    let session_config = crate::cage::gh::session_config_dir(&config.scratch_dir.join(session_id));
    let session_config = sh_dq(&session_config.display().to_string());
    let host_config = sh_dq(&config.gh_config_dir.to_string_lossy());
    prefix.push_str(&format!(
        "if [ -d \"{session_config}\" ]; then export GH_CONFIG_DIR=\"{session_config}\"; else export GH_CONFIG_DIR=\"{host_config}\"; fi; "
    ));
    prefix.push_str("export GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1; ");
    let staged_token = crate::cage::gh::session_token_path(&config.scratch_dir.join(session_id));
    let staged_token = sh_dq(&staged_token.display().to_string());
    prefix.push_str(&format!(
        "if [ -s \"{staged_token}\" ]; then export GH_TOKEN=\"$(<\"{staged_token}\")\"; fi; "
    ));
    prefix.push_str("export GIT_CONFIG_COUNT=4 GIT_CONFIG_KEY_0=credential.https://github.com.helper GIT_CONFIG_VALUE_0='' GIT_CONFIG_KEY_1=credential.https://github.com.helper GIT_CONFIG_VALUE_1='!gh auth git-credential' GIT_CONFIG_KEY_2=url.https://github.com/.insteadOf GIT_CONFIG_VALUE_2=git@github.com: GIT_CONFIG_KEY_3=url.https://github.com/.insteadOf GIT_CONFIG_VALUE_3=ssh://git@github.com/; ");
    prefix.push_str(
        "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_TERMINAL_PROMPT=0; ",
    );
    prefix.push_str("export PYTHONDONTWRITEBYTECODE=1; ");
    prefix
}

#[derive(Clone)]
pub struct BashExtension {
    call_count: Arc<AtomicU64>,
    coordinator: Arc<crate::cage::CageCoordinator>,
}

impl BashExtension {
    pub fn new() -> Self {
        Self::with_coordinator(Arc::new(crate::cage::CageCoordinator::new(
            crate::cage::CageConfig::default(),
        )))
    }

    pub fn call_count(&self) -> u64 {
        self.call_count.load(Ordering::Relaxed)
    }

    pub fn with_coordinator(coordinator: Arc<crate::cage::CageCoordinator>) -> Self {
        Self {
            coordinator,
            call_count: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl Default for BashExtension {
    fn default() -> Self {
        Self::with_coordinator(Arc::new(crate::cage::CageCoordinator::new(
            crate::cage::CageConfig::default(),
        )))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
struct BashArgs {
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout: Option<u64>,
}

#[async_trait]
impl Extension for BashExtension {
    fn name(&self) -> &str {
        "bash"
    }

    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "bash".to_string(),
            description: format!("Execute bash commands with {} containment and the session workspace as the working directory. Use ONLY for builds, tests, linters, git, gh, scripts, and provisioning CLIs via uv/uvx — NEVER use bash with `cat`, `head`, `tail`, `nl`, `sed`, `awk`, `grep`, `rg`, `find`, `fd`, `ls`, `tree`, `wc`, `xargs`, `tee`, `echo >`, heredocs, or shell loops over files/directories to read, write, edit, search, list, or aggregate workspace files; always use the dedicated `read`, `write`, `edit`, `find` (supports `mode: \"stats\"`, `mode: \"dirs\"`, `depth: 1`, batch `paths: [...]`, and `include_stats: true`), and `grep` tools instead. Stay within the workspace and session scratch. Shared toolchains are read/execute only; Cargo caches/build outputs and temporary files are session-owned. Git skips host global config. gh uses the host GitHub CLI login — staged into the session when the host keeps it in the login keychain; HTTPS GitHub fetch, pull and push authenticate through gh. Use gh for GitHub API, PR and issue operations. Network access still follows the session cage policy.", self.coordinator.backend_name()),
            parameters: schemars::schema_for!(BashArgs),
        }
    }

    fn is_available(&self) -> bool {
        self.coordinator.is_available()
    }

    async fn execute(
        &self,
        args: ri_sdk::extension::ToolArguments,
        ctx: &ToolContext,
    ) -> Result<ToolResult> {
        let args: BashArgs = serde_json::from_str(args.as_str())?;

        let Some(session_id) = ctx.session_id.as_deref() else {
            return Ok(ToolResult::error(
                "[ri-cage] tool execution requires a session id",
            ));
        };
        if let Err(blocked) = crate::cage::command_policy::check_bash_command(&args.command) {
            return Ok(ToolResult::error(blocked.message));
        }
        let timeout = args.timeout.unwrap_or(ctx.timeout_secs);
        let access = self.coordinator.effective_session_access(session_id).await;

        self.call_count.fetch_add(1, Ordering::Relaxed);

        if access.mode == ri_sdk::protocol::SessionAccessMode::FullHost {
            let cwd = if ctx.working_dir.is_dir() {
                ctx.working_dir.clone()
            } else {
                dirs_next::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/"))
            };
            return self
                .coordinator
                .run_host_unrestricted_cancellable(
                    session_id,
                    &cwd,
                    &args.command,
                    timeout,
                    access.credential_guard,
                    &ctx.cancel_token,
                )
                .await;
        }

        let workspace = CagedWorkspace::existing(ctx)?;
        let workspace_dir = workspace.path().to_path_buf();
        let command = format!(
            "{}{}",
            bash_env_prefix(session_id, &self.coordinator.config().await),
            args.command
        );

        self.coordinator
            .run_caged_cancellable(
                session_id,
                &workspace_dir,
                &command,
                timeout,
                &ctx.cancel_token,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ri_sdk::extension::{ToolArguments, ToolContext};
    use std::collections::HashMap;

    #[test]
    fn bash_env_prefix_pins_uv_to_session_owned_dirs() {
        let config = crate::cage::CageConfig {
            toolchain_dirs: Vec::new(),
            ..crate::cage::CageConfig::default()
        };
        let prefix = bash_env_prefix("sess-1", &config);
        let scratch = config.scratch_dir.join("sess-1");
        for needle in [
            format!("UV_CACHE_DIR=\"{}/uv-cache\"", scratch.display()),
            format!("UV_TOOL_DIR=\"{}/uv-tools\"", scratch.display()),
            format!("UV_PYTHON_INSTALL_DIR=\"{}/uv-python\"", scratch.display()),
            format!("VIRTUAL_ENV=\"{}/venv\"", scratch.display()),
            "PYTHONDONTWRITEBYTECODE=1".to_string(),
            format!("{}/venv/bin", scratch.display()),
            format!("{}/uv-tools/bin", scratch.display()),
        ] {
            assert!(
                prefix.contains(&needle),
                "prefix missing {needle}: {prefix}"
            );
        }
        if !config.uv_bin_dir.trim().is_empty() {
            let expected = format!(
                "export PATH=\"{}:{}/venv/bin:{}/uv-tools/bin:$PATH\";",
                config.uv_bin_dir.trim(),
                scratch.display(),
                scratch.display()
            );
            assert!(
                prefix.starts_with(&expected),
                "PATH must lead with the uv bin dir and session bins. expected={expected:?} prefix={prefix:?}"
            );
        }
        let full = format!("{prefix}echo hi");
        assert!(full.trim_end().ends_with("echo hi"));
    }

    #[test]
    fn bash_environment_uses_selected_toolchain_and_ignores_host_git_config() {
        let tmp = tempfile::tempdir().unwrap();
        let toolchain = tmp.path().join("toolchain");
        std::fs::create_dir_all(toolchain.join("bin")).unwrap();
        let shared_bin = tmp.path().join("brew/bin");
        std::fs::create_dir_all(&shared_bin).unwrap();
        let config = crate::cage::CageConfig {
            toolchain_dirs: vec![
                toolchain.display().to_string(),
                shared_bin.display().to_string(),
            ],
            scratch_dir: tmp.path().join("scratch"),
            ..crate::cage::CageConfig::default()
        };
        let script = format!("{}printf '%s\\n' \"$PATH\" \"$CARGO_HOME\" \"$CARGO_TARGET_DIR\" \"$TMPDIR\" \"$GIT_CONFIG_GLOBAL\"", bash_env_prefix("env", &config));
        let output = std::process::Command::new("bash")
            .args(["--noprofile", "--norc", "-c", &script])
            .env_remove("BASH_ENV")
            .output()
            .unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        let lines = stdout.lines().collect::<Vec<_>>();
        assert!(lines[0].starts_with(&format!(
            "{}/bin:{}:",
            toolchain.display(),
            shared_bin.display()
        )));
        let scratch = config.scratch_dir.join("env");
        assert_eq!(lines[1], scratch.join("cargo-home").display().to_string());
        assert_eq!(lines[2], scratch.join("cargo-target").display().to_string());
        assert_eq!(lines[3], scratch.join("tmp").display().to_string());
        assert_eq!(lines[4], "/dev/null");
    }

    #[test]
    fn github_git_credentials_use_gh_without_host_git_config() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("tools/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let gh = bin.join("gh");
        std::fs::write(&gh, "#!/bin/sh\n[ \"$1 $2\" = 'auth git-credential' ] || exit 9\nprintf 'username=test\\npassword=fixture-only\\n'\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let config = crate::cage::CageConfig {
            toolchain_dirs: vec![tmp.path().join("tools").display().to_string()],
            gh_config_dir: tmp.path().join("gh config $literal"),
            ..crate::cage::CageConfig::default()
        };
        let script = format!(
            "{}test \"$GH_CONFIG_DIR\" = \"{}\" && test \"$XDG_STATE_HOME\" = \"{}/state\" && git credential fill",
            bash_env_prefix("gh", &config),
            sh_dq(&config.gh_config_dir.to_string_lossy()),
            sh_dq(&config.scratch_dir.join("gh").display().to_string())
        );
        let mut child = std::process::Command::new("bash")
            .args(["--noprofile", "--norc", "-c", &script])
            .env_remove("BASH_ENV")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"protocol=https\nhost=github.com\n\n")
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("password=fixture-only"));
    }

    #[test]
    fn caged_gh_uses_the_session_token_only_when_one_is_staged() {
        let tmp = tempfile::tempdir().unwrap();
        let config = crate::cage::CageConfig {
            scratch_dir: tmp.path().join("scratch"),
            gh_config_dir: tmp.path().join("host-gh"),
            ..crate::cage::CageConfig::default()
        };
        let scratch = config.scratch_dir.join("gh");
        std::fs::create_dir_all(&scratch).unwrap();
        let token_seen = || {
            let script = format!(
                "{}printf '%s' \"${{GH_TOKEN-unset}}\"",
                bash_env_prefix("gh", &config)
            );
            let output = std::process::Command::new("bash")
                .args(["--noprofile", "--norc", "-c", &script])
                .env_remove("BASH_ENV")
                .env_remove("GH_TOKEN")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        let staged = crate::cage::gh::session_token_path(&scratch);
        let config_seen = || {
            let script = format!(
                "{}printf '%s' \"$GH_CONFIG_DIR\"",
                bash_env_prefix("gh", &config)
            );
            let output = std::process::Command::new("bash")
                .args(["--noprofile", "--norc", "-c", &script])
                .env_remove("BASH_ENV")
                .env_remove("GH_CONFIG_DIR")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };

        assert_eq!(
            config_seen(),
            config.gh_config_dir.display().to_string(),
            "the shared config is used when no login was staged"
        );
        assert_eq!(token_seen(), "unset", "no staged login means no GH_TOKEN");
        std::fs::write(&staged, "").unwrap();
        assert_eq!(token_seen(), "unset", "an empty file is not a login");
        std::fs::write(&staged, "gho_fixture\n").unwrap();
        assert_eq!(token_seen(), "gho_fixture");
        let session_config = crate::cage::gh::session_config_dir(&scratch);
        std::fs::create_dir_all(&session_config).unwrap();
        assert_eq!(
            config_seen(),
            session_config.display().to_string(),
            "a staged login switches the caged config directory"
        );
        let prefix = bash_env_prefix("gh", &config);
        assert!(
            !prefix.contains("gho_fixture"),
            "the token leaked into the command prefix: {prefix}"
        );
    }

    #[test]
    fn sh_dq_escapes_everything_active_inside_double_quotes() {
        assert_eq!(sh_dq("plain/path"), "plain/path");
        assert_eq!(sh_dq("a\"b"), "a\\\"b");
        assert_eq!(sh_dq("$x`y`"), "\\$x\\`y\\`");
        assert_eq!(sh_dq("back\\slash"), "back\\\\slash");
    }

    #[test]
    fn bash_env_prefix_handles_hostile_session_ids_without_breaking_shell_syntax() {
        let config = crate::cage::CageConfig::default();
        let prefix = bash_env_prefix("weird\"id", &config);
        let syntax = std::process::Command::new("bash")
            .args(["--noprofile", "--norc", "-n", "-c", &prefix])
            .env_remove("BASH_ENV")
            .output()
            .unwrap();
        assert!(
            syntax.status.success(),
            "{}",
            String::from_utf8_lossy(&syntax.stderr)
        );
        assert!(
            prefix.contains("weird\\\"id"),
            "escaped id in prefix: {prefix}"
        );
    }

    #[tokio::test]
    async fn caged_commands_share_the_prompt_workspace() {
        let mut config = crate::cage::CageConfig::default();
        if cfg!(target_os = "macos") {
            config.apply_net_posture("hermetic", Vec::new());
            config.connect_loopback = false;
        }
        let extension =
            BashExtension::with_coordinator(Arc::new(crate::cage::CageCoordinator::new(config)));
        if !extension.is_available() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let context = ToolContext {
            working_dir: workspace.path().to_path_buf(),
            env: HashMap::new(),
            cancel_token: Default::default(),
            timeout_secs: 30,
            progress_tx: None,
            engine_event_tx: None,
            session_id: Some(format!("unit-{}", std::process::id())),
            current_tool_call_id: None,
            provider_name: None,
            provider_api_url: None,
            provider_api_key: None,
            provider_model: None,
            last_screenshot_path: None,
        };

        #[derive(serde::Serialize)]
        struct CommandArgs<'a> {
            command: &'a str,
        }
        let create = extension
            .execute(
                serde_json::to_string(&CommandArgs {
                    command: "touch generated.txt",
                })
                .unwrap()
                .into(),
                &context,
            )
            .await
            .unwrap();
        assert!(create.is_success(), "{create:?}");
        let verify = extension
            .execute(
                ToolArguments::new(r#"{"command":"test -f generated.txt && stat generated.txt"}"#),
                &context,
            )
            .await
            .unwrap();
        assert!(verify.is_success(), "{verify:?}");
        assert!(verify.output.contains("generated.txt"));

        for blocked_cmd in [
            "cat generated.txt",
            "head -100 generated.txt",
            "sed -n '1,10p' generated.txt",
            "sed -i '' 's/a/b/' generated.txt",
            "grep -rn foo .",
            "find . -name '*.rs'",
            "ls -la",
            "wc -l generated.txt",
            "for d in */; do n=$(find \"$d\" -name '*.rs' | wc -l); echo \"$d $n\"; done",
        ] {
            let res = extension
                .execute(
                    serde_json::to_string(&CommandArgs {
                        command: blocked_cmd,
                    })
                    .unwrap()
                    .into(),
                    &context,
                )
                .await
                .unwrap();
            assert!(
                !res.is_success(),
                "expected `{blocked_cmd}` to be blocked by cage policy, got: {res:?}"
            );
            let err_msg = res.error_message().unwrap_or("");
            assert!(
                err_msg.contains("[ri-cage] bash command"),
                "unexpected denial message for `{blocked_cmd}`: {res:?}"
            );
        }
    }
}
