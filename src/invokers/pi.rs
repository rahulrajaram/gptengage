//! Pi CLI invoker with provider/model/thinking flags and JSONL parsing.

use super::base::{command_exists, execute_command_report_with_env};
use super::{
    apply_backend_defaults, env_pairs, init_report, resolve_binary, AccessMode, EffortLevel,
    InvocationOutcome, InvocationReport, InvocationRequest, Invoker, Usage,
};
use crate::config::BackendDefaults;
use async_trait::async_trait;

#[derive(Clone)]
pub struct PiInvoker {
    defaults: BackendDefaults,
}

impl PiInvoker {
    pub fn new() -> Self {
        Self::with_defaults(BackendDefaults::default())
    }

    pub fn with_defaults(defaults: BackendDefaults) -> Self {
        Self { defaults }
    }

    fn build_args(
        &self,
        req: &InvocationRequest<'_>,
        provider: Option<&str>,
        model: Option<&str>,
        effort: Option<EffortLevel>,
    ) -> (Vec<String>, Vec<String>) {
        let mut args = vec!["-p".to_string(), "--mode".to_string(), "json".to_string()];
        if let Some(m) = model.filter(|m| !m.trim().is_empty()) {
            if let Some(p) = provider.filter(|p| !p.trim().is_empty()) {
                if !m.contains('/') {
                    args.push("--provider".to_string());
                    args.push(p.to_string());
                }
            }
            args.push("--model".to_string());
            args.push(m.to_string());
        }
        if let Some(e) = effort {
            args.push("--thinking".to_string());
            args.push(e.as_str().to_string());
        }
        let access_args: Vec<String> = match req.access_mode {
            AccessMode::ReadOnly => self
                .defaults
                .readonly_args
                .clone()
                .unwrap_or_else(|| vec!["--tools".into(), "read,grep,find,ls".into()]),
            AccessMode::WorkspaceWrite => self.defaults.write_args.clone().unwrap_or_default(),
        };
        args.extend(access_args.iter().cloned());
        if self.defaults.extra_args.is_empty() {
            args.push("--no-extensions".to_string());
            args.push("--no-session".to_string());
        } else {
            args.extend(self.defaults.extra_args.iter().cloned());
        }
        (args, access_args)
    }
}

/// Extract assistant text and verified identity/usage metadata from Pi `--mode json` JSONL.
pub(crate) fn parse_pi_jsonl(report: &mut InvocationReport) {
    let mut saw_event = false;
    let mut last_assistant: Option<serde_json::Value> = None;

    for line in report.stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let Some(event_type) = value.get("type").and_then(|v| v.as_str()) else {
            continue;
        };
        saw_event = true;
        match event_type {
            "session" => {
                if let Some(id) = value.get("id").and_then(|v| v.as_str()) {
                    report.session_id = Some(id.to_string());
                }
            }
            "message_end" => {
                if let Some(msg) = value.get("message") {
                    if msg.get("role").and_then(|v| v.as_str()) == Some("assistant") {
                        last_assistant = Some(msg.clone());
                    }
                }
            }
            "agent_end" => {
                if let Some(messages) = value.get("messages").and_then(|v| v.as_array()) {
                    if let Some(msg) = messages
                        .iter()
                        .rev()
                        .find(|m| m.get("role").and_then(|v| v.as_str()) == Some("assistant"))
                    {
                        last_assistant = Some(msg.clone());
                    }
                }
            }
            _ => {}
        }
    }

    if !saw_event {
        return;
    }

    if let Some(msg) = last_assistant {
        if let Some(content) = msg.get("content").and_then(|v| v.as_array()) {
            let texts: Vec<&str> = content
                .iter()
                .filter(|c| c.get("type").and_then(|v| v.as_str()) == Some("text"))
                .filter_map(|c| c.get("text").and_then(|v| v.as_str()))
                .collect();
            if !texts.is_empty() {
                report.stdout = texts.join("\n");
            }
        }
        if let Some(p) = msg.get("provider").and_then(|v| v.as_str()) {
            report.provider = Some(p.to_string());
        }
        if let Some(m) = msg.get("model").and_then(|v| v.as_str()) {
            report.effective_model = Some(m.to_string());
            report.identity_provenance = "pi_jsonl".to_string();
        }
        if let Some(t) = msg.get("thinkingLevel").and_then(|v| v.as_str()) {
            report.effective_effort = Some(t.to_string());
        }
        if let Some(r) = msg.get("stopReason").and_then(|v| v.as_str()) {
            report.completion = Some(r.to_string());
        }
        if let Some(u) = msg.get("usage") {
            report.usage = Some(Usage {
                input_tokens: u.get("input").and_then(|v| v.as_u64()),
                output_tokens: u.get("output").and_then(|v| v.as_u64()),
                provenance: "pi_jsonl".to_string(),
            });
        }
    }
}

#[async_trait]
impl Invoker for PiInvoker {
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

    fn validate_request(&self, req: &InvocationRequest<'_>) -> anyhow::Result<()> {
        self.validate_model(req.model)?;
        if !req.images.is_empty() {
            anyhow::bail!("Image input is not yet supported for 'pi'");
        }
        if req.json_schema.is_some() {
            anyhow::bail!("Pi CLI does not support --json-schema");
        }
        Ok(())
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
        let command = resolve_binary(&self.defaults, "pi");
        let mut report = init_report(self.name(), command.clone(), req);
        report.capabilities.model_selection = Some(true);
        report.capabilities.effort_selection = Some(true);
        report.capabilities.usage_reporting = Some(true);
        report.capabilities.effective_model_reporting = Some(true);

        if let Err(error) = self.validate_request(req) {
            report.outcome = InvocationOutcome::Rejected;
            report.diagnostic = Some(error.to_string());
            return report;
        }

        let resolved = match apply_backend_defaults(
            &self.defaults,
            req.model,
            req.effort,
            req.provider,
            req.model_source,
            req.effort_source,
        ) {
            Ok(v) => v,
            Err(error) => {
                report.outcome = InvocationOutcome::Rejected;
                report.diagnostic = Some(error.to_string());
                return report;
            }
        };

        if resolved.provider.is_some() && resolved.model.is_none() {
            report.outcome = InvocationOutcome::Rejected;
            report.diagnostic = Some("Pi requires --model when --provider is set".to_string());
            return report;
        }

        report.requested_model = resolved.model.clone();
        report.requested_effort = resolved.effort.map(|e| e.to_string());
        report.provider = resolved.provider.clone();
        report.model_source = Some(resolved.model_source);
        report.effort_source = Some(resolved.effort_source);

        let (args, submitted_access) = self.build_args(
            req,
            resolved.provider.as_deref(),
            resolved.model.as_deref(),
            resolved.effort,
        );
        report.access.submitted_args = submitted_access;
        let args_ref: Vec<&str> = args.iter().map(String::as_str).collect();
        let env = env_pairs(&self.defaults);

        let mut finished = execute_command_report_with_env(
            &command,
            &args_ref,
            req.prompt,
            req.timeout,
            &env,
            report,
        )
        .await;
        parse_pi_jsonl(&mut finished);
        finished
    }

    fn name(&self) -> &str {
        "pi"
    }

    fn is_available(&self) -> bool {
        command_exists(&resolve_binary(&self.defaults, "pi"))
    }
}

impl Default for PiInvoker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_pi_args_with_provider_model_and_thinking() {
        let invoker = PiInvoker::new();
        let req = InvocationRequest::simple("hi", 30, AccessMode::ReadOnly, None);
        let (args, _) = invoker.build_args(
            &req,
            Some("opencode-go"),
            Some("deepseek-v4.1-flash"),
            Some(EffortLevel::Low),
        );
        assert_eq!(
            args,
            vec![
                "-p",
                "--mode",
                "json",
                "--provider",
                "opencode-go",
                "--model",
                "deepseek-v4.1-flash",
                "--thinking",
                "low",
                "--tools",
                "read,grep,find,ls",
                "--no-extensions",
                "--no-session"
            ]
        );
    }

    #[test]
    fn parses_pi_jsonl_and_ignores_warnings() {
        let mut report = InvocationReport::unknown("pi", None, AccessMode::ReadOnly);
        report.outcome = InvocationOutcome::Succeeded;
        report.stdout = concat!(
            "Warning: something\n",
            r#"{"type":"session","id":"sess-9"}"#, "\n",
            r#"{"type":"agent_end","messages":[{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"OK"}],"provider":"opencode-go","model":"deepseek-v4.1-flash","thinkingLevel":"low","stopReason":"stop","usage":{"input":200,"output":10}}]}"#, "\n"
        ).to_string();
        parse_pi_jsonl(&mut report);
        assert_eq!(report.stdout, "OK");
        assert_eq!(report.session_id.as_deref(), Some("sess-9"));
        assert_eq!(report.provider.as_deref(), Some("opencode-go"));
        assert_eq!(
            report.effective_model.as_deref(),
            Some("deepseek-v4.1-flash")
        );
        assert_eq!(report.effective_effort.as_deref(), Some("low"));
        assert_eq!(report.completion.as_deref(), Some("stop"));
        assert_eq!(report.identity_provenance, "pi_jsonl");
        let usage = report.usage.unwrap();
        assert_eq!(usage.input_tokens, Some(200));
        assert_eq!(usage.output_tokens, Some(10));
    }
}
