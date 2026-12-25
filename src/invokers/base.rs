//! Shared process supervision and observable transport outcomes.
use super::{AccessMode, InvocationOutcome, InvocationReport};
use anyhow::Result;
use std::process::{Command, Stdio};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

const CLAUDE_NESTING_ENV_VARS: &[&str] = &["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"];
const OUTPUT_LIMIT: usize = 16 * 1024 * 1024;
const PROHIBITED_CLAUDE_PRINT_MSG: &str = "Headless `claude -p` / `--print` is prohibited; Claude must run in an interactive tmux session over GPTQueue";

/// Returns `true` if `cmd` targets the `claude` CLI with a print-mode flag before `--`.
pub(super) fn is_prohibited_claude_print_invocation(cmd: &str, args: &[&str]) -> bool {
    let is_claude = std::path::Path::new(cmd)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "claude" | "claude.exe" | "claude.cmd" | "claude.bat" | "claude.ps1"
            )
        });
    if !is_claude {
        return false;
    }
    for arg in args {
        if *arg == "--" {
            break;
        }
        if *arg == "-p"
            || arg.starts_with("-p=")
            || *arg == "--print"
            || arg.starts_with("--print=")
        {
            return true;
        }
    }
    false
}

#[cfg(unix)]
struct ProcessGroup(Option<u32>);
#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0 {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
    }
}

async fn capture(mut stream: impl AsyncRead + Unpin) -> std::io::Result<(String, bool)> {
    let mut output = Vec::new();
    let mut truncated = false;
    let mut chunk = [0; 8192];
    loop {
        let count = stream.read(&mut chunk).await?;
        if count == 0 {
            break;
        }
        let retained = count.min(OUTPUT_LIMIT.saturating_sub(output.len()));
        output.extend_from_slice(&chunk[..retained]);
        truncated |= retained < count;
    }
    Ok((String::from_utf8_lossy(&output).into_owned(), truncated))
}

#[cfg(test)]
pub(super) struct BuiltinCliSpec<'a> {
    pub name: &'a str,
    pub command: &'a str,
    pub base_args: &'a [&'a str],
    pub readonly_args: &'a [&'a str],
    pub write_args: &'a [&'a str],
}

#[cfg(test)]
pub(super) struct BuiltinCall<'a> {
    pub prompt: &'a str,
    pub timeout: u64,
    pub access_mode: AccessMode,
    pub model: Option<&'a str>,
}

#[cfg(test)]
pub(super) fn build_builtin_args<'a>(
    spec: &BuiltinCliSpec<'a>,
    access_mode: AccessMode,
    model: Option<&'a str>,
) -> (Vec<&'a str>, Vec<String>) {
    let mut args: Vec<&'a str> = spec.base_args.to_vec();
    if let Some(m) = model {
        args.push("--model");
        args.push(m);
    }
    let access_args = match access_mode {
        AccessMode::ReadOnly => spec.readonly_args,
        AccessMode::WorkspaceWrite => spec.write_args,
    };
    args.extend_from_slice(access_args);
    let submitted_access_args = access_args.iter().map(|arg| (*arg).to_owned()).collect();
    (args, submitted_access_args)
}

#[cfg(test)]
pub(super) async fn execute_builtin_report(
    invoker: &dyn super::Invoker,
    spec: &BuiltinCliSpec<'_>,
    call: BuiltinCall<'_>,
) -> InvocationReport {
    let mut report = InvocationReport::unknown(spec.name, call.model, call.access_mode);
    report.command = Some(spec.command.into());
    report.capabilities.model_selection = Some(true);
    report.capabilities.provenance = "builtin_adapter".into();
    report.access.provenance = "builtin_adapter".into();
    if let Err(error) = invoker.validate_model(call.model) {
        return InvocationReport {
            outcome: InvocationOutcome::Rejected,
            diagnostic: Some(error.to_string()),
            ..report
        };
    }

    let (args, submitted_access_args) = build_builtin_args(spec, call.access_mode, call.model);
    report.access.submitted_args = submitted_access_args;
    execute_command_report(spec.command, &args, call.prompt, call.timeout, report).await
}

fn build_command(cmd: &str, args: &[&str]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(cmd);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for var in CLAUDE_NESTING_ENV_VARS {
        command.env_remove(var);
    }
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
}

fn build_completed_report(
    report: InvocationReport,
    status: std::process::ExitStatus,
    stdout: (String, bool),
    stderr: (String, bool),
    elapsed_ms: u64,
) -> InvocationReport {
    let (stdout, out_cut) = stdout;
    let (stderr, err_cut) = stderr;
    let outcome = if !status.success() {
        InvocationOutcome::Failed
    } else if out_cut {
        InvocationOutcome::IoFailed
    } else {
        InvocationOutcome::Succeeded
    };
    let diagnostic = if out_cut || err_cut {
        Some("Captured output truncated at 16 MiB per stream".into())
    } else if !status.success() {
        Some(format!("Command failed with status {status}"))
    } else {
        None
    };
    InvocationReport {
        outcome,
        stdout,
        stderr,
        exit_code: status.code(),
        elapsed_ms,
        diagnostic,
        ..report
    }
}

/// Execute with a typed process outcome. Provider completion/identity remain unknown.
pub async fn execute_command_report(
    cmd: &str,
    args: &[&str],
    input: &str,
    timeout: u64,
    report: InvocationReport,
) -> InvocationReport {
    execute_command_report_with_env(cmd, args, input, timeout, &[], report).await
}

/// Execute with optional non-secret child environment variables and a typed process outcome.
pub async fn execute_command_report_with_env(
    cmd: &str,
    args: &[&str],
    input: &str,
    timeout: u64,
    env: &[(String, String)],
    report: InvocationReport,
) -> InvocationReport {
    if is_prohibited_claude_print_invocation(cmd, args) {
        return InvocationReport {
            outcome: InvocationOutcome::Rejected,
            diagnostic: Some(PROHIBITED_CLAUDE_PRINT_MSG.into()),
            ..report
        };
    }
    let started = std::time::Instant::now();
    let mut command = build_command(cmd, args);
    for (k, v) in env {
        if !CLAUDE_NESTING_ENV_VARS.iter().any(|var| k == var) {
            command.env(k, v);
        }
    }
    for var in CLAUDE_NESTING_ENV_VARS {
        command.env_remove(var);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return InvocationReport {
                outcome: InvocationOutcome::SpawnFailed,
                diagnostic: Some(error.to_string()),
                ..report
            }
        }
    };
    #[cfg(unix)]
    let group = ProcessGroup(child.id());
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let input = input.as_bytes().to_vec();
    // All pipe futures live within this scope, so cancellation cannot detach them.
    let execution = async {
        // Own stdin so completing the writer closes the pipe. ChildStdin::shutdown
        // alone does not drop the handle, and readers such as cat require EOF.
        let write = async move {
            stdin.write_all(&input).await?;
            stdin.shutdown().await
        };
        let (status, stdout, stderr, ()) =
            tokio::try_join!(child.wait(), capture(stdout), capture(stderr), write)?;
        Ok::<_, std::io::Error>((status, stdout, stderr))
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(timeout), execution).await;
    // Terminate remaining descendants on every exit, including successful parent exit.
    #[cfg(unix)]
    drop(group);
    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    match result {
        Ok(Ok((status, stdout, stderr))) => {
            build_completed_report(report, status, stdout, stderr, elapsed_ms)
        }
        failed => {
            // kill() waits for the direct child; bound cleanup separately from execution.
            let cleanup =
                tokio::time::timeout(std::time::Duration::from_secs(1), child.kill()).await;
            let (outcome, reason) = match failed {
                Err(_) => (
                    InvocationOutcome::TimedOut,
                    format!("Command timed out after {timeout} seconds"),
                ),
                Ok(Err(error)) => (InvocationOutcome::IoFailed, error.to_string()),
                Ok(Ok(_)) => unreachable!(),
            };
            InvocationReport {
                outcome,
                elapsed_ms,
                diagnostic: Some(format!(
                    "{reason}; partial output unavailable{}",
                    if cleanup.is_err() {
                        "; cleanup deadline exceeded"
                    } else {
                        ""
                    }
                )),
                ..report
            }
        }
    }
}

pub async fn execute_command(
    cmd: &str,
    args: &[&str],
    input: &str,
    timeout: u64,
) -> Result<String> {
    execute_command_report(
        cmd,
        args,
        input,
        timeout,
        InvocationReport::unknown(cmd, None, AccessMode::ReadOnly),
    )
    .await
    .into_text()
}

/// Check if a command exists in PATH, or at an explicit path when it contains a separator.
pub fn command_exists(cmd: &str) -> bool {
    if cmd.contains('/') || (cfg!(windows) && cmd.contains('\\')) {
        let path = std::path::Path::new(cmd);
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            return meta.permissions().mode() & 0o111 != 0;
        }
        #[cfg(not(unix))]
        {
            return true;
        }
    }
    Command::new("which")
        .arg(cmd)
        .output()
        .ok()
        .is_some_and(|o| o.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_execute_command_basic() {
        let result = execute_command("echo", &["hello world"], "", 5).await;
        assert!(result.is_ok());
        assert_eq!(result.unwrap().trim(), "hello world");
    }

    #[tokio::test]
    async fn test_execute_command_timeout() {
        let result = execute_command("sleep", &["30"], "", 1).await;
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("timed out"),
            "expected timeout error, got: {err}"
        );
    }

    #[test]
    fn build_command_removes_claude_nesting_env_vars() {
        let command = build_command("env", &[]);
        let envs: Vec<_> = command.as_std().get_envs().collect();
        for var in ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"] {
            assert!(
                envs.iter()
                    .any(|(key, value)| *key == std::ffi::OsStr::new(var) && value.is_none()),
                "{var} should be explicitly removed on child command"
            );
        }
    }

    struct RejectingModelInvoker;

    #[async_trait::async_trait]
    impl super::super::Invoker for RejectingModelInvoker {
        async fn invoke(
            &self,
            _prompt: &str,
            _timeout: u64,
            _access_mode: AccessMode,
            _model: Option<&str>,
        ) -> anyhow::Result<String> {
            unreachable!("validate_model rejection must short-circuit before spawn")
        }

        fn validate_model(&self, model: Option<&str>) -> anyhow::Result<()> {
            if model == Some("bad-model") {
                anyhow::bail!("custom model rejected");
            }
            Ok(())
        }

        fn name(&self) -> &str {
            "fixture-builtin"
        }

        fn is_available(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn execute_builtin_report_delegates_validate_model_without_spawn() {
        let spec = BuiltinCliSpec {
            name: "fixture-builtin",
            command: "/nonexistent/gptengage-should-not-spawn",
            base_args: &["exec"],
            readonly_args: &["--ro"],
            write_args: &["--rw"],
        };
        let report = execute_builtin_report(
            &RejectingModelInvoker,
            &spec,
            BuiltinCall {
                prompt: "prompt",
                timeout: 5,
                access_mode: AccessMode::ReadOnly,
                model: Some("bad-model"),
            },
        )
        .await;
        assert_eq!(report.outcome, InvocationOutcome::Rejected);
        assert_eq!(
            report.command.as_deref(),
            Some("/nonexistent/gptengage-should-not-spawn")
        );
        assert_eq!(report.capabilities.model_selection, Some(true));
        assert_eq!(report.capabilities.provenance, "builtin_adapter");
        assert_eq!(report.access.provenance, "builtin_adapter");
        assert_eq!(report.diagnostic.as_deref(), Some("custom model rejected"));
    }

    #[cfg(unix)]
    #[test]
    fn build_completed_report_handles_success_failure_and_truncation() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;

        let base = InvocationReport::unknown("fixture", None, AccessMode::ReadOnly);

        let ok = build_completed_report(
            base.clone(),
            ExitStatus::from_raw(0),
            ("out".into(), false),
            ("err".into(), false),
            12,
        );
        assert_eq!(ok.outcome, InvocationOutcome::Succeeded);
        assert_eq!(ok.exit_code, Some(0));
        assert_eq!(ok.elapsed_ms, 12);
        assert!(ok.diagnostic.is_none());

        let out_cut = build_completed_report(
            base.clone(),
            ExitStatus::from_raw(0),
            ("cut".into(), true),
            (String::new(), false),
            15,
        );
        assert_eq!(out_cut.outcome, InvocationOutcome::IoFailed);
        assert!(out_cut
            .diagnostic
            .as_deref()
            .unwrap()
            .contains("truncated at 16 MiB"));

        let err_cut = build_completed_report(
            base.clone(),
            ExitStatus::from_raw(0),
            ("ok".into(), false),
            ("cut".into(), true),
            16,
        );
        assert_eq!(err_cut.outcome, InvocationOutcome::Succeeded);
        assert!(err_cut
            .diagnostic
            .as_deref()
            .unwrap()
            .contains("truncated at 16 MiB"));

        let failed = build_completed_report(
            base,
            ExitStatus::from_raw(7 << 8),
            (String::new(), false),
            ("boom".into(), false),
            20,
        );
        assert_eq!(failed.outcome, InvocationOutcome::Failed);
        assert_eq!(failed.exit_code, Some(7));
        assert!(failed
            .diagnostic
            .as_deref()
            .unwrap()
            .contains("Command failed with status"));
    }
    #[tokio::test]
    async fn report_keeps_exit_code_and_both_streams() {
        let report = execute_command_report(
            "sh",
            &["-c", "printf answer; printf diagnosis >&2; exit 7"],
            "",
            5,
            InvocationReport::unknown("fixture", None, AccessMode::ReadOnly),
        )
        .await;
        assert_eq!(report.outcome, InvocationOutcome::Failed);
        assert_eq!(report.exit_code, Some(7));
        assert_eq!(report.stdout, "answer");
        assert_eq!(report.stderr, "diagnosis");
        assert!(report.effective_model.is_none());
        assert!(report.completion.is_none());
        assert!(report.usage.is_none());
    }

    #[test]
    fn detects_prohibited_claude_print_invocations() {
        assert!(is_prohibited_claude_print_invocation("claude", &["-p"]));
        assert!(is_prohibited_claude_print_invocation(
            "/usr/local/bin/claude",
            &["--print", "hi"]
        ));
        assert!(is_prohibited_claude_print_invocation(
            "claude.cmd",
            &["-p", "hi"]
        ));
        assert!(is_prohibited_claude_print_invocation(
            "claude.bat",
            &["--print"]
        ));
        assert!(is_prohibited_claude_print_invocation(
            "claude.ps1",
            &["--print=foo"]
        ));
        assert!(is_prohibited_claude_print_invocation(
            "claude",
            &["--model", "x", "--print=foo"]
        ));
        assert!(!is_prohibited_claude_print_invocation(
            "claude",
            &["--", "-p"]
        ));
        assert!(!is_prohibited_claude_print_invocation(
            "codex",
            &["exec", "-p"]
        ));
        assert!(!is_prohibited_claude_print_invocation(
            "claude",
            &["--version"]
        ));
    }

    #[tokio::test]
    async fn execute_command_report_rejects_claude_print_without_spawn() {
        for cmd in ["claude", "/nonexistent/claude"] {
            let report = execute_command_report(
                cmd,
                &["-p"],
                "prompt",
                5,
                InvocationReport::unknown("fixture", None, AccessMode::ReadOnly),
            )
            .await;
            assert_eq!(report.outcome, InvocationOutcome::Rejected);
            let diag = report.diagnostic.as_deref().unwrap_or_default();
            assert!(diag.contains("prohibited"));
            assert!(diag.contains("tmux"));
        }
    }

    #[tokio::test]
    async fn report_distinguishes_spawn_failure() {
        let report = execute_command_report(
            "/nonexistent/gptengage-fixture",
            &[],
            "",
            5,
            InvocationReport::unknown("fixture", None, AccessMode::ReadOnly),
        )
        .await;
        assert_eq!(report.outcome, InvocationOutcome::SpawnFailed);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn report_timeout_stops_descendant_before_side_effect() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("survived");
        let path = marker.to_str().unwrap();
        let report = execute_command_report(
            "sh",
            &["-c", "(sleep 2; touch \"$1\") & wait", "fixture", path],
            "",
            1,
            InvocationReport::unknown("fixture", None, AccessMode::ReadOnly),
        )
        .await;
        assert_eq!(report.outcome, InvocationOutcome::TimedOut);
        tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
        assert!(!marker.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn early_stdin_close_is_bounded_and_visible() {
        let report = execute_command_report(
            "sh",
            &["-c", "exec 0<&-; sleep 10"],
            &"x".repeat(256 * 1024),
            1,
            InvocationReport::unknown("fixture", None, AccessMode::ReadOnly),
        )
        .await;
        assert!(matches!(
            report.outcome,
            InvocationOutcome::IoFailed | InvocationOutcome::TimedOut
        ));
    }
}
