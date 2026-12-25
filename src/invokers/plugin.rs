//! Plugin-based CLI invoker
//!
//! Allows invoking custom CLIs defined via TOML plugin files.

use super::base::{command_exists, execute_command_report};
use super::{AccessMode, InvocationOutcome, InvocationReport, InvocationRequest, Invoker};
use crate::plugins::{PluginConfig, PromptMode};
use async_trait::async_trait;

/// Invoker for plugin-defined CLIs
#[derive(Clone)]
pub struct PluginInvoker {
    config: PluginConfig,
}

impl PluginInvoker {
    /// Create a new PluginInvoker from a plugin configuration
    pub fn new(config: PluginConfig) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Invoker for PluginInvoker {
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

    fn validate_request(&self, req: &InvocationRequest<'_>) -> anyhow::Result<()> {
        self.validate_model(req.model)?;
        if req.json_schema.is_some() {
            anyhow::bail!("Plugin '{}' does not support --json-schema", self.name());
        }
        if req.effort.is_some()
            && !self
                .config
                .invoke
                .effort_arg
                .as_ref()
                .is_some_and(|arg| !arg.trim().is_empty())
        {
            anyhow::bail!(
                "Plugin '{}' does not support --effort: configure invoke.effort_arg",
                self.name()
            );
        }
        Ok(())
    }

    async fn invoke_request(&self, req: &InvocationRequest<'_>) -> InvocationReport {
        let mut report = InvocationReport::unknown(self.name(), req.model, req.access_mode);
        report.command = Some(self.config.plugin.command.clone());
        report.requested_effort = req.effort.map(|e| e.to_string());
        report.provider = req.provider.map(str::to_owned);
        report.model_source = req.model_source.map(str::to_owned);
        report.effort_source = req.effort_source.map(str::to_owned);
        report.capabilities.model_selection = Some(
            self.config
                .invoke
                .model_arg
                .as_ref()
                .is_some_and(|arg| !arg.trim().is_empty()),
        );
        report.capabilities.effort_selection = Some(
            self.config
                .invoke
                .effort_arg
                .as_ref()
                .is_some_and(|arg| !arg.trim().is_empty()),
        );
        report.capabilities.provenance = "plugin_configuration".into();
        report.access.provenance = "plugin_configuration".into();
        if let Err(error) = self.validate_request(req) {
            return InvocationReport {
                outcome: InvocationOutcome::Rejected,
                diagnostic: Some(error.to_string()),
                ..report
            };
        }

        // Build argument list
        let mut args: Vec<String> = self.config.invoke.base_args.clone();

        // Add model if specified and plugin supports it
        if let Some(m) = req.model {
            if let Some(ref model_arg) = self.config.invoke.model_arg {
                args.push(model_arg.clone());
                args.push(m.to_string());
            }
        }

        // Add effort if specified and plugin supports it
        if let Some(e) = req.effort {
            if let Some(ref effort_arg) = self.config.invoke.effort_arg {
                args.push(effort_arg.clone());
                args.push(e.as_str().to_string());
            }
        }

        report.access.submitted_args = match req.access_mode {
            AccessMode::ReadOnly => self.config.access.readonly_args.clone(),
            AccessMode::WorkspaceWrite => self.config.access.write_args.clone(),
        };
        match req.access_mode {
            AccessMode::ReadOnly => {
                args.extend(self.config.access.readonly_args.clone());
            }
            AccessMode::WorkspaceWrite => {
                args.extend(self.config.access.write_args.clone());
            }
        }

        // Handle prompt based on mode
        let input = match self.config.invoke.prompt_mode {
            PromptMode::Stdin => req.prompt.to_string(),
            PromptMode::Arg => {
                if let Some(ref arg) = self.config.invoke.prompt_arg {
                    args.push(arg.clone());
                }
                args.push(req.prompt.to_string());
                String::new()
            }
            PromptMode::ArgLast => {
                args.push(req.prompt.to_string());
                String::new()
            }
        };

        let args_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();

        execute_command_report(
            &self.config.plugin.command,
            &args_ref,
            &input,
            req.timeout,
            report,
        )
        .await
    }

    fn validate_model(&self, model: Option<&str>) -> anyhow::Result<()> {
        if model.is_some_and(|model| model.trim().is_empty()) {
            anyhow::bail!("Explicit model must not be empty");
        }
        if model.is_some()
            && !self
                .config
                .invoke
                .model_arg
                .as_ref()
                .is_some_and(|arg| !arg.trim().is_empty())
        {
            anyhow::bail!(
                "Plugin '{}' does not support explicit model selection: configure invoke.model_arg",
                self.name()
            );
        }
        Ok(())
    }

    fn name(&self) -> &str {
        &self.config.plugin.name
    }

    fn is_available(&self) -> bool {
        command_exists(&self.config.detection.check_command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invokers::EffortLevel;
    use crate::plugins::{AccessConfig, DetectionConfig, InvokeConfig, PluginMeta};

    fn create_test_config() -> PluginConfig {
        PluginConfig {
            plugin: PluginMeta {
                name: "test-plugin".to_string(),
                description: "A test plugin".to_string(),
                command: "echo".to_string(),
            },
            invoke: InvokeConfig {
                base_args: vec![],
                prompt_mode: PromptMode::ArgLast,
                prompt_arg: None,
                model_arg: None,
                effort_arg: None,
            },
            access: AccessConfig {
                readonly_args: vec![],
                write_args: vec![],
            },
            detection: DetectionConfig {
                check_command: "echo".to_string(),
                check_args: vec![],
            },
        }
    }

    #[test]
    fn test_plugin_invoker_name() {
        let config = create_test_config();
        let invoker = PluginInvoker::new(config);
        assert_eq!(invoker.name(), "test-plugin");
    }

    #[test]
    fn test_plugin_invoker_is_available() {
        let config = create_test_config();
        let invoker = PluginInvoker::new(config);
        assert!(invoker.is_available());
    }

    #[tokio::test]
    async fn test_plugin_invoker_invoke() {
        let config = create_test_config();
        let invoker = PluginInvoker::new(config);

        let result = invoker
            .invoke("hello world", 30, AccessMode::ReadOnly, None)
            .await;

        assert!(result.is_ok());
        assert!(result.unwrap().contains("hello world"));
    }

    #[tokio::test]
    async fn test_stdin_mode_round_trips_prompt_larger_than_argv_string_limit() {
        let config = PluginConfig {
            plugin: PluginMeta {
                name: "stdin-test".to_string(),
                description: "large stdin transport check".to_string(),
                command: "cat".to_string(),
            },
            invoke: InvokeConfig {
                base_args: vec![],
                prompt_mode: PromptMode::Stdin,
                prompt_arg: None,
                model_arg: None,
                effort_arg: None,
            },
            access: AccessConfig {
                readonly_args: vec![],
                write_args: vec![],
            },
            detection: DetectionConfig {
                check_command: "cat".to_string(),
                check_args: vec![],
            },
        };
        let invoker = PluginInvoker::new(config);
        let prompt = format!("BEGIN\n{}\nEND", "x".repeat(256 * 1024));

        let result = invoker
            .invoke(&prompt, 30, AccessMode::ReadOnly, None)
            .await
            .expect("large stdin prompt failed");

        assert_eq!(result, prompt);
    }

    #[tokio::test]
    async fn test_invoker_access_args_after_model_and_prompt_last() {
        let config = PluginConfig {
            plugin: PluginMeta {
                name: "echo".to_string(),
                description: "arg order check".to_string(),
                command: "echo".to_string(),
            },
            invoke: InvokeConfig {
                base_args: vec!["BASE".to_string()],
                prompt_mode: PromptMode::ArgLast,
                prompt_arg: None,
                model_arg: Some("--model".to_string()),
                effort_arg: Some("--effort".to_string()),
            },
            access: AccessConfig {
                readonly_args: vec!["--tools".to_string(), "ro-set".to_string()],
                write_args: vec!["--tools".to_string(), "w-set".to_string()],
            },
            detection: DetectionConfig {
                check_command: "echo".to_string(),
                check_args: vec![],
            },
        };
        let invoker = PluginInvoker::new(config);

        let req = InvocationRequest {
            prompt: "PROMPT",
            timeout: 30,
            access_mode: AccessMode::ReadOnly,
            model: Some("m"),
            effort: Some(EffortLevel::High),
            provider: None,
            images: &[],
            json_schema: None,
            model_source: Some("explicit"),
            effort_source: Some("explicit"),
        };
        let ro = invoker.invoke_request(&req).await;
        assert_eq!(
            ro.stdout.trim(),
            "BASE --model m --effort high --tools ro-set PROMPT"
        );
    }

    #[tokio::test]
    async fn rejects_unsupported_effort_before_launch() {
        let mut config = create_test_config();
        config.plugin.command = "/nonexistent/would-fail-if-launched".into();
        let mut req = InvocationRequest::simple("prompt", 5, AccessMode::ReadOnly, None);
        req.effort = Some(EffortLevel::High);
        let report = PluginInvoker::new(config).invoke_request(&req).await;
        assert_eq!(report.outcome, InvocationOutcome::Rejected);
        assert!(report.diagnostic.unwrap().contains("effort_arg"));
    }

    #[tokio::test]
    async fn rejects_unsupported_model_before_launch() {
        let mut config = create_test_config();
        config.plugin.command = "/nonexistent/would-fail-if-launched".into();
        let report = PluginInvoker::new(config)
            .invoke_report("prompt", 5, AccessMode::ReadOnly, Some("chosen"))
            .await;
        assert_eq!(report.outcome, InvocationOutcome::Rejected);
        assert_eq!(report.requested_model.as_deref(), Some("chosen"));
        assert!(report.diagnostic.unwrap().contains("model_arg"));
    }

    #[tokio::test]
    async fn forwarding_is_not_observed_identity_or_enforcement() {
        let mut config = create_test_config();
        config.invoke.model_arg = Some("--model".into());
        let report = PluginInvoker::new(config)
            .invoke_report("prompt", 5, AccessMode::ReadOnly, Some("chosen"))
            .await;
        assert!(report.is_success());
        assert!(report.stdout.contains("--model chosen"));
        assert_eq!(report.capabilities.model_selection, Some(true));
        assert_eq!(report.capabilities.provenance, "plugin_configuration");
        assert!(report.effective_model.is_none());
        assert!(report.provider.is_none());
        assert!(report.usage.is_none());
        assert!(report.access.enforced.is_none());
    }

    #[tokio::test]
    async fn rejects_blank_model_and_blank_model_flag() {
        let mut config = create_test_config();
        config.invoke.model_arg = Some("--model".into());
        let report = PluginInvoker::new(config.clone())
            .invoke_report("prompt", 5, AccessMode::ReadOnly, Some(" "))
            .await;
        assert_eq!(report.outcome, InvocationOutcome::Rejected);
        config.invoke.model_arg = Some(" ".into());
        let report = PluginInvoker::new(config)
            .invoke_report("prompt", 5, AccessMode::ReadOnly, Some("chosen"))
            .await;
        assert_eq!(report.outcome, InvocationOutcome::Rejected);
    }

    #[test]
    fn preflight_rejects_unsupported_model_without_process() {
        let mut config = create_test_config();
        config.plugin.command = "/nonexistent/no-launch".into();
        let invoker = PluginInvoker::new(config);
        assert!(invoker.validate_model(None).is_ok());
        assert!(invoker.validate_model(Some("chosen")).is_err());
        assert!(invoker.validate_model(Some(" ")).is_err());
    }

    #[tokio::test]
    async fn rejects_claude_print_plugin_without_spawn() {
        let mut config = create_test_config();
        config.plugin.name = "claude-opus-high".into();
        config.plugin.command = "claude".into();
        config.invoke.base_args = vec!["-p".into(), "--model".into(), "claude-opus-5-5".into()];
        config.invoke.prompt_mode = PromptMode::Stdin;
        let report = PluginInvoker::new(config)
            .invoke_report("hello", 5, AccessMode::ReadOnly, None)
            .await;
        assert_eq!(report.outcome, InvocationOutcome::Rejected);
        let diag = report.diagnostic.as_deref().unwrap_or_default();
        assert!(diag.contains("prohibited"));
        assert!(diag.contains("tmux"));
    }
}
