//! Claude Code CLI invoker (always interactive tmux + GPTQueue; never headless `-p`).

use super::base::command_exists;
use super::{
    init_report, resolve_binary, AccessMode, InvocationOutcome, InvocationReport,
    InvocationRequest, Invoker,
};
use crate::config::BackendDefaults;
use async_trait::async_trait;

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::{io::AsyncWriteExt, process::Command};

#[derive(Clone)]
pub struct ClaudeInvoker {
    defaults: BackendDefaults,
    tmux: String,
}

#[async_trait]
impl Invoker for ClaudeInvoker {
    async fn invoke(
        &self,
        prompt: &str,
        timeout: u64,
        access_mode: AccessMode,
        model: Option<&str>,
    ) -> anyhow::Result<String> {
        self.invoke_report(prompt, timeout, access_mode, model)
            .await
            .into_text()
    }

    async fn invoke_report(
        &self,
        prompt: &str,
        timeout: u64,
        access_mode: AccessMode,
        model: Option<&str>,
    ) -> InvocationReport {
        self.invoke_request(&InvocationRequest::simple(
            prompt,
            timeout,
            access_mode,
            model,
        ))
        .await
    }

    async fn invoke_request(&self, req: &InvocationRequest<'_>) -> InvocationReport {
        let command = resolve_binary(&self.defaults, "claude");
        let mut report = init_report(self.name(), command, req);
        report.capabilities.model_selection = Some(true);
        report.capabilities.effort_selection = Some(true);
        let started = Instant::now();
        let budget = Duration::from_secs(req.timeout);
        let outcome =
            tokio::time::timeout(budget, self.run(req, &mut report, started, budget)).await;
        match outcome {
            Ok(Ok(reply)) => {
                report.stdout = reply;
                report.outcome = InvocationOutcome::Succeeded;
            }
            Ok(Err(error)) => report.diagnostic = Some(format!("{error:#}")),
            Err(_) => {
                report.outcome = InvocationOutcome::TimedOut;
                let stage = report.diagnostic.as_deref().unwrap_or("startup");
                report.diagnostic = Some(format!(
                    "Claude timed out during {stage} after {}s",
                    req.timeout
                ));
            }
        }
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        report
    }

    fn name(&self) -> &str {
        "claude"
    }

    fn is_available(&self) -> bool {
        command_exists(&resolve_binary(&self.defaults, "claude"))
            && command_exists(&self.tmux)
            && command_exists(&self.queue())
    }
}

impl Default for ClaudeInvoker {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeInvoker {
    pub fn new() -> Self {
        Self::with_defaults(BackendDefaults::default())
    }

    pub fn with_defaults(defaults: BackendDefaults) -> Self {
        Self {
            defaults,
            tmux: "tmux".into(),
        }
    }
}

/// A private tmux socket makes cleanup independent of the caller's sessions.
/// This guard also runs if the invocation future is cancelled.
struct Session<'a> {
    tmux: &'a str,
    name: String,
}

impl Session<'_> {
    fn command(&self) -> Command {
        let mut cmd = Command::new(self.tmux);
        cmd.args(["-L", &self.name, "-f", "/dev/null"])
            .env_remove("TMUX")
            .kill_on_drop(true);
        cmd
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // Bound the synchronous cancellation path even if the tmux client hangs.
        if let Ok(mut child) = std::process::Command::new(self.tmux)
            .args(["-L", &self.name, "kill-server"])
            .env_remove("TMUX")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            let start = Instant::now();
            while matches!(child.try_wait(), Ok(None)) {
                if start.elapsed() >= Duration::from_secs(1) {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

impl ClaudeInvoker {
    fn queue(&self) -> String {
        self.resolve_queue(std::env::var("GPTQUEUE_BIN").ok().as_deref())
    }

    fn resolve_queue(&self, process_binary: Option<&str>) -> String {
        [
            self.defaults.gptqueue_binary.as_deref(),
            self.defaults.env.get("GPTQUEUE_BIN").map(String::as_str),
            process_binary,
        ]
        .into_iter()
        .flatten()
        .find(|s| !s.trim().is_empty())
        .map(crate::config::expand_tilde)
        .unwrap_or_else(|| "gptqueue".into())
    }

    async fn run(
        &self,
        req: &InvocationRequest<'_>,
        report: &mut InvocationReport,
        started: Instant,
        budget: Duration,
    ) -> Result<String> {
        ensure!(
            req.images.is_empty() && req.json_schema.is_none(),
            "Claude transport accepts text only"
        );
        ensure!(
            req.timeout > 0 && !req.prompt.is_empty(),
            "Claude requires a positive timeout and prompt"
        );
        let d = super::apply_backend_defaults(
            &self.defaults,
            req.model,
            req.effort,
            req.provider,
            req.model_source,
            req.effort_source,
        )?;
        report.requested_model = d.model.clone();
        report.model_source = Some(d.model_source);
        report.requested_effort = d.effort.map(|e| e.to_string());
        report.effort_source = Some(d.effort_source);
        let mut args = vec![];
        if let Some(model) = d.model {
            ensure!(!model.starts_with('-'), "Invalid Claude model");
            args.extend(["--model".into(), model]);
        }
        if let Some(effort) = d.effort {
            args.extend(["--effort".into(), effort.to_string()]);
        }
        let access = match req.access_mode {
            AccessMode::ReadOnly => self
                .defaults
                .readonly_args
                .clone()
                .unwrap_or_else(|| vec!["--tools".into(), "Read".into()]),
            AccessMode::WorkspaceWrite => self.defaults.write_args.clone().unwrap_or_default(),
        };
        report.access.submitted_args = access.clone();
        args.extend(access);
        args.extend(self.defaults.extra_args.clone());
        let refs: Vec<_> = args.iter().map(String::as_str).collect();
        ensure!(
            !super::base::is_prohibited_claude_print_invocation("claude", &refs)
                && !refs
                    .iter()
                    .any(|a| *a == ";" || a.ends_with(';') || *a == "--"),
            "Claude print flags and tmux command separators are prohibited in interactive sessions"
        );
        args.extend(["--allowedTools".into(), "mcp__gptqueue__claim_tasks,mcp__gptqueue__send_message,mcp__gptqueue__acknowledge_tasks".into()]);
        let binary = resolve_binary(&self.defaults, "claude");
        ensure!(!binary.ends_with(';'), "Invalid Claude binary");
        report.outcome = InvocationOutcome::Failed;
        let id = correlation_id()?;
        let name = format!("engage-{id}");
        let session = Session {
            tmux: &self.tmux,
            name: name.clone(),
        };
        report.diagnostic = Some(format!("tmux startup ({name})"));
        let mut launch = session.command();
        launch
            .envs(&self.defaults.env)
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env("GPTQ_AGENT_NAME", &name)
            .env("GPTQUEUE_WORKER", "0");

        // Only generated identifiers and integers enter the watchdog shell.
        let watchdog = format!("n={}; while kill -0 {} 2>/dev/null && [ \"$n\" -gt 0 ]; do sleep 1; n=$((n-1)); done; tmux -L {name} kill-server",
            req.timeout.saturating_add(2), std::process::id());
        launch
            .args(["new-session", "-d", "-s", &name, "--", &binary])
            .args(args)
            .args([";", "run-shell", "-b", &watchdog]);
        tmux_output(&mut launch, report).await?;
        let input = || {
            json!({"version":1, "recipient":name, "correlation_id":id,
            "timeout_ms":budget.saturating_sub(started.elapsed()).as_millis().min(i32::MAX as u128)})
        };
        self.call("ready", input(), report).await?;
        let mut send = input();
        send["prompt"] = json!(req.prompt);
        let receipt = self.call("send", send, report).await?;
        let message = receipt["message_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("Missing GPTQueue message_id")?;
        // Wake the UI with fixed instructions only. The prompt travels via JSON stdin.
        report.diagnostic = Some(format!("tmux wake ({name})"));
        tmux_output(session.command().args(["send-keys", "-t", &name,
            "Use GPTQueue claim_tasks for your task. Send the answer via send_message to its from address with type result (error on failure) and in_reply_to set to its id, then acknowledge_tasks.",
            "Enter"]), report).await?;
        let mut wait = input();
        wait["message_id"] = json!(message);
        let reply = self.call("wait", wait, report).await?;
        ensure!(
            reply["message_id"] == message,
            "GPTQueue reply message_id mismatch"
        );
        Ok(reply["reply"]
            .as_str()
            .context("Missing GPTQueue reply")?
            .to_owned())
    }

    async fn call(&self, op: &str, input: Value, report: &mut InvocationReport) -> Result<Value> {
        report.diagnostic = Some(format!("GPTQueue {op} ({})", input["correlation_id"]));
        report.exit_code = None;
        let mut child = Command::new(self.queue())
            .args(["request", op, "--json"])
            .envs(&self.defaults.env)
            .env("GPTQ_REQUEST_SENDER", "gptengage")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("starting GPTQueue")?;
        let mut stdin = child.stdin.take().context("opening GPTQueue stdin")?;
        let bytes = serde_json::to_vec(&input)?;
        let (written, output) = tokio::join!(
            async move { stdin.write_all(&bytes).await },
            child.wait_with_output()
        );
        let output = output?;
        report
            .stderr
            .push_str(&String::from_utf8_lossy(&output.stderr));
        report.exit_code = output.status.code();
        if report.exit_code == Some(4) {
            report.outcome = InvocationOutcome::TimedOut;
        }
        let body: Value = serde_json::from_slice(&output.stdout).with_context(|| {
            format!(
                "Invalid GPTQueue {op} response: {}",
                String::from_utf8_lossy(&output.stdout)
            )
        })?;
        if !output.status.success() {
            bail!("GPTQueue {op}: {}", body["error"]);
        }
        written?;
        let expected = match op {
            "ready" => "ready",
            "send" => "sent",
            _ => "replied",
        };
        ensure!(
            body["version"] == 1
                && body["status"] == expected
                && body["error"].is_null()
                && body["recipient"] == input["recipient"]
                && body["correlation_id"] == input["correlation_id"],
            "Unexpected or mismatched GPTQueue {op} response"
        );
        report.diagnostic = None;
        Ok(body)
    }
}

fn correlation_id() -> Result<String> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|error| anyhow::anyhow!("Failed to generate Claude correlation ID: {error}"))?;
    Ok(format!("{:032x}", u128::from_be_bytes(nonce)))
}

async fn tmux_output(cmd: &mut Command, report: &mut InvocationReport) -> Result<()> {
    let output = cmd.output().await.context("starting tmux")?;
    report
        .stderr
        .push_str(&String::from_utf8_lossy(&output.stderr));
    ensure!(output.status.success(), "tmux failed: {}", report.stderr);
    Ok(())
}

#[cfg(test)]
mod resolution_tests {
    use super::*;

    #[test]
    fn queue_skips_blank_candidates_in_precedence_order() {
        for (config, backend, process, expected) in [
            ("config", "backend", "process", "config"),
            ("", "backend", "process", "backend"),
            ("  ", "", "process", "process"),
            ("", "  ", "process", "process"),
            ("", "", "  ", "gptqueue"),
        ] {
            let invoker = ClaudeInvoker::with_defaults(BackendDefaults {
                gptqueue_binary: Some(config.into()),
                env: [("GPTQUEUE_BIN".into(), backend.into())].into(),
                ..Default::default()
            });
            assert_eq!(invoker.resolve_queue(Some(process)), expected);
        }
    }

    #[test]
    fn correlation_ids_are_fresh_and_tmux_safe() {
        let id = correlation_id().unwrap();
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(id, correlation_id().unwrap());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture(mode: &str) -> (tempfile::TempDir, ClaudeInvoker) {
        let dir = tempfile::tempdir().unwrap();
        let script = |name: &str, body: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path.display().to_string()
        };
        let tmux = script("tmux", r#"echo "$*" >> "$0.log""#);
        let queue = script(
            "queue",
            r#"
set -eu
test "$1" = request && test "$3" = --json
echo "$2" >> "$0.log"
input=$(cat)
id=$(printf '%s' "$input" | sed -n 's/.*"correlation_id":"\([^"]*\)".*/\1/p')
case "$2" in
 ready) status=ready
    if [ "$MODE" = offline ]; then echo '{"error":{"message":"offline"}}'; exit 5; fi ;;
 send) status=sent; echo "$input" | grep -q '"prompt":"private prompt"' ;;
 wait) status=replied; echo "$input" | grep -q '"message_id":"abc"'
    case "$MODE" in
      timeout) echo diagnostic >&2; echo '{"error":{"message":"deadline"}}'; exit 4 ;;
      hang) exec sleep 5 ;;
      stale) id=stale ;;
    esac ;;
esac
printf '{"version":1,"recipient":"engage-%s","correlation_id":"%s","message_id":"abc","status":"%s","reply":"ok"}' "$id" "$id" "$status"
"#,
        );
        let mut defaults: BackendDefaults =
            toml::from_str(&format!("gptqueue_binary = '{queue}'")).unwrap();
        defaults.env.insert("MODE".into(), mode.into());
        (dir, ClaudeInvoker { defaults, tmux })
    }

    #[tokio::test]
    async fn interactive_transport_correlates_and_cleans_up() {
        for (mode, outcome) in [
            ("ok", InvocationOutcome::Succeeded),
            ("offline", InvocationOutcome::Failed),
            ("stale", InvocationOutcome::Failed),
            ("timeout", InvocationOutcome::TimedOut),
            ("hang", InvocationOutcome::TimedOut),
        ] {
            let (dir, invoker) = fixture(mode);
            let report = invoker
                .invoke_report("private prompt", 1, AccessMode::ReadOnly, Some("opus"))
                .await;
            assert_eq!(report.outcome, outcome, "{mode}: {report:?}");
            let calls = std::fs::read_to_string(dir.path().join("queue.log")).unwrap();
            assert_eq!(
                calls,
                if mode == "offline" {
                    "ready\n"
                } else {
                    "ready\nsend\nwait\n"
                }
            );
            let commands = std::fs::read_to_string(dir.path().join("tmux.log")).unwrap();
            assert!(commands.contains("new-session") && commands.contains("--model opus"));
            assert!(!commands.contains("private prompt"));
            assert!(commands.trim_end().ends_with("kill-server"));
            if mode == "ok" {
                assert_eq!(report.stdout, "ok");
            }
            if mode == "timeout" {
                assert!(report.stderr.contains("diagnostic"));
                assert!(report.diagnostic.unwrap().contains("deadline"));
            }
        }
    }

    #[tokio::test]
    async fn configured_print_never_starts_tmux() {
        for flag in ["-p", "-p=true", "--print", "--print=true"] {
            let (dir, mut invoker) = fixture("ok");
            invoker.defaults.extra_args.push(flag.into());
            let report = invoker
                .invoke_report("test", 1, AccessMode::WorkspaceWrite, None)
                .await;
            assert_eq!(report.outcome, InvocationOutcome::Rejected);
            assert!(!dir.path().join("tmux.log").exists());
        }
    }
}
