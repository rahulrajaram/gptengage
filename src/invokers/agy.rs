//! Antigravity CLI (`agy`) invoker using `stream-json` stdin/stdout to avoid argv limits.

use super::base::{command_exists, execute_command_report_with_env};
use super::{
    apply_backend_defaults, env_pairs, init_report, resolve_binary, AccessMode, InvocationOutcome,
    InvocationReport, InvocationRequest, Invoker, Usage,
};
use crate::config::BackendDefaults;
use async_trait::async_trait;

#[derive(Clone)]
pub struct AgyInvoker {
    defaults: BackendDefaults,
}

impl AgyInvoker {
    pub fn new() -> Self {
        Self::with_defaults(BackendDefaults::default())
    }

    pub fn with_defaults(defaults: BackendDefaults) -> Self {
        Self { defaults }
    }

    fn build_args(
        &self,
        req: &InvocationRequest<'_>,
        model: Option<&str>,
        effort: Option<super::EffortLevel>,
    ) -> (Vec<String>, Vec<String>) {
        let mut args = Vec::new();
        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }
        if let Some(e) = effort {
            args.push("--effort".to_string());
            args.push(e.as_agy_str().to_string());
        }
        if let Some(ref agent) = self.defaults.agent {
            args.push("--agent".to_string());
            args.push(agent.clone());
        }
        let access_args: Vec<String> = match req.access_mode {
            AccessMode::ReadOnly => self
                .defaults
                .readonly_args
                .clone()
                .unwrap_or_else(|| vec!["--mode".into(), "plan".into()]),
            AccessMode::WorkspaceWrite => self
                .defaults
                .write_args
                .clone()
                .unwrap_or_else(|| vec!["--mode".into(), "accept-edits".into()]),
        };
        args.extend(access_args.iter().cloned());
        if let Some(schema) = req.json_schema {
            args.push("--json-schema".to_string());
            args.push(schema.to_string_lossy().into_owned());
        }
        args.push("--input-format".to_string());
        args.push("stream-json".to_string());
        args.push("--output-format".to_string());
        args.push("stream-json".to_string());
        args.extend(self.defaults.extra_args.iter().cloned());
        args.push("-p".to_string());
        args.push(String::new());
        (args, access_args)
    }

    pub(crate) fn encode_prompt(prompt: &str) -> String {
        let msg = serde_json::json!({
            "event": "user",
            "message": { "content": prompt }
        });
        format!("{}\n", msg)
    }
}

/// Parse `agy --output-format stream-json` NDJSON events.
pub(crate) fn parse_agy_stream_json(report: &mut InvocationReport) {
    let mut saw_event = false;
    let mut result_text: Option<String> = None;
    let mut delta_text = String::new();

    for line in report.stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let Some(event) = value.get("event").and_then(|v| v.as_str()) else {
            continue;
        };
        saw_event = true;
        match event {
            "init" => {
                if let Some(id) = value.get("conversation_id").and_then(|v| v.as_str()) {
                    if !id.is_empty() {
                        report.session_id = Some(id.to_string());
                    }
                }
                if let Some(model) = value
                    .get("init")
                    .and_then(|i| i.get("model"))
                    .and_then(|v| v.as_str())
                {
                    report.effective_model = Some(model.to_string());
                    report.identity_provenance = "agy_stream_json".to_string();
                }
            }
            "step_update" => {
                if let Some(su) = value.get("step_update") {
                    if su.get("step_type").and_then(|v| v.as_str()) == Some("agent_response") {
                        if let Some(delta) = su.get("text_delta").and_then(|v| v.as_str()) {
                            delta_text.push_str(delta);
                        }
                    }
                }
            }
            "result" => {
                if let Some(res) = value.get("result") {
                    if let Some(id) = res.get("conversation_id").and_then(|v| v.as_str()) {
                        if !id.is_empty() {
                            report.session_id = Some(id.to_string());
                        }
                    }
                    if let Some(resp) = res.get("response").and_then(|v| v.as_str()) {
                        result_text = Some(resp.trim_end_matches('\n').to_string());
                    }
                    if let Some(reason) = res.get("finished_reason").and_then(|v| v.as_str()) {
                        report.completion = Some(reason.to_string());
                    }
                    if let Some(u) = res.get("usage") {
                        report.usage = Some(Usage {
                            input_tokens: u.get("input_tokens").and_then(|v| v.as_u64()),
                            output_tokens: u.get("output_tokens").and_then(|v| v.as_u64()),
                            provenance: "agy_stream_json".to_string(),
                        });
                    }
                    if res.get("status").and_then(|v| v.as_str()) == Some("ERROR") {
                        report.outcome = InvocationOutcome::Failed;
                        if let Some(err) = res.get("error").and_then(|v| v.as_str()) {
                            report.diagnostic = Some(err.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if !saw_event {
        return;
    }

    if let Some(text) = result_text {
        report.stdout = text;
    } else if !delta_text.is_empty() {
        report.stdout = delta_text.trim_end_matches('\n').to_string();
    }
}

#[async_trait]
impl Invoker for AgyInvoker {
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
            anyhow::bail!("Image input is not yet supported for 'agy'");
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
        let command = resolve_binary(&self.defaults, "agy");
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

        report.requested_model = resolved.model.clone();
        report.requested_effort = resolved.effort.map(|e| e.to_string());
        report.model_source = Some(resolved.model_source);
        report.effort_source = Some(resolved.effort_source);
        // Agy CLI does not accept or report a provider flag.
        report.provider = None;

        let (args, submitted_access) =
            self.build_args(req, resolved.model.as_deref(), resolved.effort);
        report.access.submitted_args = submitted_access;
        let args_ref: Vec<&str> = args.iter().map(String::as_str).collect();
        let stdin_payload = Self::encode_prompt(req.prompt);
        let env = env_pairs(&self.defaults);

        let mut finished = execute_command_report_with_env(
            &command,
            &args_ref,
            &stdin_payload,
            req.timeout,
            &env,
            report,
        )
        .await;
        parse_agy_stream_json(&mut finished);
        finished
    }

    fn name(&self) -> &str {
        "agy"
    }

    fn is_available(&self) -> bool {
        command_exists(&resolve_binary(&self.defaults, "agy"))
    }
}

impl Default for AgyInvoker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invokers::EffortLevel;

    #[test]
    fn encodes_large_prompt_as_stream_json_stdin() {
        let large = "a".repeat(200 * 1024);
        let encoded = AgyInvoker::encode_prompt(&large);
        assert!(encoded.ends_with('\n'));
        let parsed: serde_json::Value = serde_json::from_str(encoded.trim()).unwrap();
        assert_eq!(parsed["event"], "user");
        assert_eq!(
            parsed["message"]["content"].as_str().unwrap().len(),
            large.len()
        );
    }

    #[test]
    fn builds_stream_json_args_with_empty_p_and_effort() {
        let invoker = AgyInvoker::new();
        let req = InvocationRequest::simple("hi", 30, AccessMode::ReadOnly, None);
        let (args, _) = invoker.build_args(&req, Some("gemini-4-neon-low"), Some(EffortLevel::Off));
        assert_eq!(
            args,
            vec![
                "--model",
                "gemini-4-neon-low",
                "--effort",
                "none",
                "--mode",
                "plan",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "-p",
                ""
            ]
        );
    }

    #[test]
    fn parses_agy_stream_json_events_and_errors() {
        let mut report =
            InvocationReport::unknown("agy", Some("gemini-4-neon-low"), AccessMode::ReadOnly);
        report.outcome = InvocationOutcome::Succeeded;
        report.stdout = concat!(
            r#"{"event":"init","conversation_id":"conv-1","init":{"model":"gemini-4-neon-low"}}"#, "\n",
            r#"{"event":"result","result":{"conversation_id":"conv-1","status":"SUCCESS","response":"OK\n","finished_reason":"stop","usage":{"input_tokens":42,"output_tokens":7}}}"#, "\n"
        ).to_string();
        parse_agy_stream_json(&mut report);
        assert_eq!(report.stdout, "OK");
        assert_eq!(report.session_id.as_deref(), Some("conv-1"));
        assert_eq!(report.effective_model.as_deref(), Some("gemini-4-neon-low"));
        assert_eq!(report.identity_provenance, "agy_stream_json");
        assert_eq!(report.completion.as_deref(), Some("stop"));
        assert_eq!(report.usage.unwrap().input_tokens, Some(42));
    }
}
