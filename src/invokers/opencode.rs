//! OpenCode CLI invoker with provider/model#variant composition and JSONL parsing.

use super::base::{command_exists, execute_command_report_with_env};
use super::{
    apply_backend_defaults, env_pairs, init_report, resolve_binary, AccessMode, EffortLevel,
    InvocationOutcome, InvocationReport, InvocationRequest, Invoker, Usage,
};
use crate::config::{expand_tilde, BackendDefaults};
use async_trait::async_trait;

#[derive(Clone)]
pub struct OpenCodeInvoker {
    defaults: BackendDefaults,
}

impl OpenCodeInvoker {
    pub fn new() -> Self {
        Self::with_defaults(BackendDefaults::default())
    }

    pub fn with_defaults(defaults: BackendDefaults) -> Self {
        Self { defaults }
    }

    fn resolve_command(&self) -> String {
        if self
            .defaults
            .binary
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            return resolve_binary(&self.defaults, "opencode");
        }
        if command_exists("opencode") {
            return "opencode".to_string();
        }
        let guest_path = expand_tilde("~/.opencode/bin/opencode");
        if command_exists(&guest_path) {
            return guest_path;
        }
        "opencode".to_string()
    }

    pub(crate) fn compose_model_spec(
        provider: Option<&str>,
        model: Option<&str>,
        effort: Option<EffortLevel>,
    ) -> anyhow::Result<Option<String>> {
        let Some(raw_model) = model.filter(|m| !m.trim().is_empty()) else {
            if effort.is_some() {
                anyhow::bail!("OpenCode requires a model when --effort is set");
            }
            return Ok(None);
        };
        let mut full = if let Some(prov) = provider.filter(|p| !p.trim().is_empty()) {
            if raw_model.contains('/') {
                raw_model.to_string()
            } else {
                format!("{prov}/{raw_model}")
            }
        } else {
            raw_model.to_string()
        };
        if let Some(e) = effort {
            if !full.contains('#') {
                full.push('#');
                full.push_str(e.as_str());
            }
        }
        Ok(Some(full))
    }

    fn build_args(
        &self,
        req: &InvocationRequest<'_>,
        model_spec: Option<&str>,
    ) -> (Vec<String>, Vec<String>) {
        let mut args = vec!["run".to_string()];
        if let Some(m) = model_spec {
            args.push("-m".to_string());
            args.push(m.to_string());
        }
        args.push("--format".to_string());
        args.push("json".to_string());
        if let Some(ref endpoint) = self.defaults.endpoint {
            if !endpoint.trim().is_empty() {
                args.push("--server".to_string());
                args.push(endpoint.clone());
            }
        }
        let access_args: Vec<String> = match req.access_mode {
            AccessMode::ReadOnly => self.defaults.readonly_args.clone().unwrap_or_else(|| {
                let agent = self
                    .defaults
                    .agent
                    .clone()
                    .unwrap_or_else(|| "plan".to_string());
                vec!["--agent".into(), agent]
            }),
            AccessMode::WorkspaceWrite => self
                .defaults
                .write_args
                .clone()
                .unwrap_or_else(|| vec!["--agent".into(), "build".into()]),
        };
        args.extend(access_args.iter().cloned());
        for img in req.images {
            args.push("-f".to_string());
            args.push(img.to_string_lossy().into_owned());
        }
        if self.defaults.extra_args.is_empty() {
            args.push("--archived".to_string());
        } else {
            args.extend(self.defaults.extra_args.iter().cloned());
        }
        (args, access_args)
    }
}

/// Parse `opencode run --format json` NDJSON events.
///
/// Keeps `effective_model` as `None` unless OpenCode explicitly reports it.
pub(crate) fn parse_opencode_jsonl(report: &mut InvocationReport) {
    let mut saw_event = false;
    let mut texts = Vec::new();
    let mut session_id: Option<String> = None;
    let mut input_tokens: Option<u64> = None;
    let mut output_tokens: Option<u64> = None;
    let mut completion: Option<String> = None;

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
        if let Some(id) = value.get("sessionID").and_then(|v| v.as_str()) {
            session_id = Some(id.to_string());
        }
        match event_type {
            "text" => {
                if let Some(text) = value
                    .get("part")
                    .and_then(|p| p.get("text"))
                    .and_then(|v| v.as_str())
                {
                    texts.push(text.to_string());
                }
            }
            "step_finish" => {
                if let Some(part) = value.get("part") {
                    if let Some(reason) = part.get("reason").and_then(|v| v.as_str()) {
                        completion = Some(reason.to_string());
                    }
                    if let Some(tokens) = part.get("tokens") {
                        if let Some(v) = tokens.get("input").and_then(|v| v.as_u64()) {
                            input_tokens = Some(input_tokens.unwrap_or(0) + v);
                        }
                        if let Some(v) = tokens.get("output").and_then(|v| v.as_u64()) {
                            output_tokens = Some(output_tokens.unwrap_or(0) + v);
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

    report.session_id = session_id;
    report.completion = completion;
    if input_tokens.is_some() || output_tokens.is_some() {
        report.usage = Some(Usage {
            input_tokens,
            output_tokens,
            provenance: "opencode_jsonl".to_string(),
        });
    }
    if !texts.is_empty() {
        report.stdout = texts.join("");
    }
}

#[async_trait]
impl Invoker for OpenCodeInvoker {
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
        if req.json_schema.is_some() {
            anyhow::bail!("OpenCode CLI does not support --json-schema");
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
        let command = self.resolve_command();
        let mut report = init_report(self.name(), command.clone(), req);
        report.capabilities.model_selection = Some(true);
        report.capabilities.effort_selection = Some(true);
        report.capabilities.usage_reporting = Some(true);
        report.capabilities.effective_model_reporting = Some(false);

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

        let model_spec = match Self::compose_model_spec(
            resolved.provider.as_deref(),
            resolved.model.as_deref(),
            resolved.effort,
        ) {
            Ok(spec) => spec,
            Err(error) => {
                report.outcome = InvocationOutcome::Rejected;
                report.diagnostic = Some(error.to_string());
                return report;
            }
        };

        report.requested_model = model_spec.clone();
        report.requested_effort = resolved.effort.map(|e| e.to_string());
        report.provider = resolved.provider;
        report.model_source = Some(resolved.model_source);
        report.effort_source = Some(resolved.effort_source);

        let (args, submitted_access) = self.build_args(req, model_spec.as_deref());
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
        parse_opencode_jsonl(&mut finished);
        finished
    }

    fn name(&self) -> &str {
        "opencode"
    }

    fn is_available(&self) -> bool {
        command_exists(&self.resolve_command())
    }
}

impl Default for OpenCodeInvoker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composes_provider_model_and_effort_variant() {
        assert_eq!(
            OpenCodeInvoker::compose_model_spec(
                Some("opencode-go"),
                Some("deepseek-v4.1-flash"),
                Some(EffortLevel::High)
            )
            .unwrap()
            .as_deref(),
            Some("opencode-go/deepseek-v4.1-flash#high")
        );
        assert_eq!(
            OpenCodeInvoker::compose_model_spec(
                Some("opencode-go"),
                Some("opencode-go/deepseek-v4.1-flash#medium"),
                Some(EffortLevel::High)
            )
            .unwrap()
            .as_deref(),
            Some("opencode-go/deepseek-v4.1-flash#medium")
        );
        assert!(OpenCodeInvoker::compose_model_spec(None, None, Some(EffortLevel::High)).is_err());
    }

    #[test]
    fn parses_opencode_jsonl_events() {
        let mut report = InvocationReport::unknown("opencode", None, AccessMode::ReadOnly);
        report.outcome = InvocationOutcome::Succeeded;
        report.stdout = concat!(
            r#"{"type":"step_start","sessionID":"ses_1","part":{"type":"step-start"}}"#, "\n",
            r#"{"type":"text","sessionID":"ses_1","part":{"type":"text","text":"OK"}}"#, "\n",
            r#"{"type":"step_finish","sessionID":"ses_1","part":{"type":"step-finish","reason":"stop","tokens":{"input":100,"output":2}}}"#, "\n"
        ).to_string();
        parse_opencode_jsonl(&mut report);
        assert_eq!(report.stdout, "OK");
        assert_eq!(report.session_id.as_deref(), Some("ses_1"));
        assert_eq!(report.completion.as_deref(), Some("stop"));
        assert!(report.effective_model.is_none());
        let usage = report.usage.unwrap();
        assert_eq!(usage.input_tokens, Some(100));
        assert_eq!(usage.output_tokens, Some(2));
        assert_eq!(usage.provenance, "opencode_jsonl");
    }
}
