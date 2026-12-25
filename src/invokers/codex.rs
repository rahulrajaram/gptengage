//! Codex CLI invoker with reasoning effort, image/schema flags, and JSONL parsing.

use super::base::{command_exists, execute_command_report_with_env};
use super::{
    apply_backend_defaults, env_pairs, init_report, resolve_binary, AccessMode, InvocationOutcome,
    InvocationReport, InvocationRequest, Invoker, Usage,
};
use crate::config::BackendDefaults;
use async_trait::async_trait;

#[derive(Clone)]
pub struct CodexInvoker {
    defaults: BackendDefaults,
}

impl CodexInvoker {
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
        let mut args = vec!["exec".to_string()];
        if let Some(m) = model {
            args.push("--model".to_string());
            args.push(m.to_string());
        }
        if let Some(e) = effort {
            args.push("-c".to_string());
            args.push(format!("model_reasoning_effort={}", e.as_codex_str()));
        }
        let access_args: Vec<String> = match req.access_mode {
            AccessMode::ReadOnly => self.defaults.readonly_args.clone().unwrap_or_else(|| {
                vec![
                    "--sandbox".into(),
                    "read-only".into(),
                    "--cd".into(),
                    ".".into(),
                ]
            }),
            AccessMode::WorkspaceWrite => self.defaults.write_args.clone().unwrap_or_else(|| {
                vec![
                    "--sandbox".into(),
                    "workspace-write".into(),
                    "--cd".into(),
                    ".".into(),
                ]
            }),
        };
        args.extend(access_args.iter().cloned());
        for img in req.images {
            args.push("-i".to_string());
            args.push(img.to_string_lossy().into_owned());
        }
        if let Some(schema) = req.json_schema {
            args.push("--output-schema".to_string());
            args.push(schema.to_string_lossy().into_owned());
        }
        args.push("--json".to_string());
        args.extend(self.defaults.extra_args.iter().cloned());
        (args, access_args)
    }
}

/// Parse Codex `exec --json` JSONL events into clean text and verified metadata.
///
/// Never fabricates `effective_model` if Codex does not emit it.
pub(crate) fn parse_codex_jsonl(report: &mut InvocationReport) {
    let mut texts = Vec::new();
    let mut saw_event = false;
    let mut input_tokens: Option<u64> = None;
    let mut output_tokens: Option<u64> = None;
    let mut session_id: Option<String> = None;
    let mut completed = false;
    let mut errors = Vec::new();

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
            "thread.started" => {
                if let Some(id) = value.get("thread_id").and_then(|v| v.as_str()) {
                    session_id = Some(id.to_string());
                }
            }
            "item.completed" => {
                let item = &value["item"];
                if item.get("type").and_then(|v| v.as_str()) == Some("agent_message") {
                    if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
                        texts.push(text.to_string());
                    }
                }
            }
            "turn.completed" => {
                completed = true;
                if let Some(u) = value.get("usage") {
                    input_tokens = u.get("input_tokens").and_then(|v| v.as_u64());
                    output_tokens = u.get("output_tokens").and_then(|v| v.as_u64());
                }
            }
            "turn.failed" => {
                if let Some(msg) = value
                    .get("error")
                    .and_then(|e| e.get("message").or(Some(e)))
                    .and_then(|m| m.as_str())
                {
                    errors.push(msg.to_string());
                }
            }
            _ => {}
        }
    }

    if !saw_event {
        if report.outcome == InvocationOutcome::Succeeded {
            report.outcome = InvocationOutcome::Failed;
            report.diagnostic = Some("Codex --json output contained no JSONL events".to_string());
        }
        return;
    }

    report.session_id = session_id;
    if completed {
        report.completion = Some("stop".to_string());
    }
    if input_tokens.is_some() || output_tokens.is_some() {
        report.usage = Some(Usage {
            input_tokens,
            output_tokens,
            provenance: "codex_jsonl".to_string(),
        });
    }
    if !texts.is_empty() {
        report.stdout = texts.join("\n");
    } else if errors.is_empty() && report.outcome == InvocationOutcome::Succeeded {
        report.stdout.clear();
        report.outcome = InvocationOutcome::Failed;
        report.diagnostic = Some("Codex --json output contained no agent_message text".to_string());
    }
    if !errors.is_empty() {
        report.outcome = InvocationOutcome::Failed;
        report.diagnostic = Some(errors.join("; "));
    }
}

#[async_trait]
impl Invoker for CodexInvoker {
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
        let command = resolve_binary(&self.defaults, "codex");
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

        report.requested_model = resolved.model.clone();
        report.requested_effort = resolved.effort.map(|e| e.to_string());
        report.model_source = Some(resolved.model_source);
        report.effort_source = Some(resolved.effort_source);
        // Codex CLI does not accept or report a provider flag.
        report.provider = None;

        let (args, submitted_access) =
            self.build_args(req, resolved.model.as_deref(), resolved.effort);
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
        parse_codex_jsonl(&mut finished);
        finished
    }

    fn name(&self) -> &str {
        "codex"
    }

    fn is_available(&self) -> bool {
        command_exists(&resolve_binary(&self.defaults, "codex"))
    }
}

impl Default for CodexInvoker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invokers::EffortLevel;

    #[test]
    fn builds_expected_args_for_access_modes_model_and_effort() {
        let invoker = CodexInvoker::new();
        let req_ro = InvocationRequest::simple("hi", 30, AccessMode::ReadOnly, None);
        let (args, submitted) = invoker.build_args(&req_ro, None, None);
        assert_eq!(
            args,
            vec!["exec", "--sandbox", "read-only", "--cd", ".", "--json"]
        );
        assert_eq!(submitted, vec!["--sandbox", "read-only", "--cd", "."]);

        let req_rw = InvocationRequest::simple("hi", 30, AccessMode::WorkspaceWrite, Some("m"));
        let (args, submitted) = invoker.build_args(&req_rw, Some("m"), Some(EffortLevel::High));
        assert_eq!(
            args,
            vec![
                "exec",
                "--model",
                "m",
                "-c",
                "model_reasoning_effort=high",
                "--sandbox",
                "workspace-write",
                "--cd",
                ".",
                "--json"
            ]
        );
        assert_eq!(submitted, vec!["--sandbox", "workspace-write", "--cd", "."]);
    }

    #[test]
    fn parses_codex_jsonl_without_fabricating_effective_model() {
        let mut report =
            InvocationReport::unknown("codex", Some("gpt-6.3-astra"), AccessMode::ReadOnly);
        report.outcome = InvocationOutcome::Succeeded;
        report.stdout = concat!(
            "Reading prompt from stdin...\n",
            r#"{"type":"thread.started","thread_id":"thr-123"}"#,
            "\n",
            r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"OK"}}"#,
            "\n",
            r#"{"type":"turn.completed","usage":{"input_tokens":100,"output_tokens":5}}"#,
            "\n"
        )
        .to_string();

        parse_codex_jsonl(&mut report);
        assert_eq!(report.stdout, "OK");
        assert_eq!(report.session_id.as_deref(), Some("thr-123"));
        assert_eq!(report.completion.as_deref(), Some("stop"));
        assert!(report.effective_model.is_none());
        let usage = report.usage.unwrap();
        assert_eq!(usage.input_tokens, Some(100));
        assert_eq!(usage.output_tokens, Some(5));
        assert_eq!(usage.provenance, "codex_jsonl");
    }
}
