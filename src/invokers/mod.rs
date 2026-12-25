//! CLI Invokers - Execute external LLM CLIs

pub mod result;
pub use result::*;
pub mod agy;
pub mod base;
pub mod claude;
pub mod codex;
pub mod opencode;
pub mod pi;
pub mod plugin;

pub use agy::*;
pub use base::*;
pub use claude::*;
pub use codex::*;
pub use opencode::*;
pub use pi::*;
pub use plugin::*;

use crate::config::{expand_tilde, BackendDefaults, ConfigManager};
use crate::plugins::PluginManager;
use async_trait::async_trait;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Closed enum of first-class built-in CLIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuiltinCli {
    Claude,
    Codex,
    Agy,
    OpenCode,
    Pi,
}

impl BuiltinCli {
    pub const ALL: [BuiltinCli; 5] = [
        BuiltinCli::Claude,
        BuiltinCli::Codex,
        BuiltinCli::Agy,
        BuiltinCli::OpenCode,
        BuiltinCli::Pi,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            BuiltinCli::Claude => "claude",
            BuiltinCli::Codex => "codex",
            BuiltinCli::Agy => "agy",
            BuiltinCli::OpenCode => "opencode",
            BuiltinCli::Pi => "pi",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            BuiltinCli::Claude => "Claude Code (tmux + GPTQueue)",
            BuiltinCli::Codex => "Codex CLI",
            BuiltinCli::Agy => "Antigravity CLI (agy)",
            BuiltinCli::OpenCode => "OpenCode CLI",
            BuiltinCli::Pi => "Pi CLI",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_lowercase().as_str() {
            "claude" => Some(BuiltinCli::Claude),
            "codex" => Some(BuiltinCli::Codex),
            "agy" => Some(BuiltinCli::Agy),
            "opencode" => Some(BuiltinCli::OpenCode),
            "pi" => Some(BuiltinCli::Pi),
            _ => None,
        }
    }
}

/// Either a first-class built-in CLI or a TOML plugin name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    Builtin(BuiltinCli),
    Plugin(String),
}

impl Backend {
    pub fn from_name(name: &str) -> Self {
        match BuiltinCli::from_name(name) {
            Some(b) => Backend::Builtin(b),
            None => Backend::Plugin(name.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Backend::Builtin(b) => b.as_str(),
            Backend::Plugin(name) => name.as_str(),
        }
    }
}

/// Normalized reasoning/thinking effort levels across all 5 CLIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffortLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl EffortLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            EffortLevel::Off => "off",
            EffortLevel::Minimal => "minimal",
            EffortLevel::Low => "low",
            EffortLevel::Medium => "medium",
            EffortLevel::High => "high",
            EffortLevel::XHigh => "xhigh",
            EffortLevel::Max => "max",
        }
    }

    /// Map to `agy --effort` (accepts `none` rather than `off`).
    pub fn as_agy_str(self) -> &'static str {
        match self {
            EffortLevel::Off => "none",
            other => other.as_str(),
        }
    }

    /// Map to Codex `model_reasoning_effort` (`none` for off, `xhigh` for max).
    pub fn as_codex_str(self) -> &'static str {
        match self {
            EffortLevel::Off => "none",
            EffortLevel::Max => "xhigh",
            other => other.as_str(),
        }
    }
}

impl fmt::Display for EffortLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EffortLevel {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "off" | "none" => Ok(EffortLevel::Off),
            "minimal" => Ok(EffortLevel::Minimal),
            "low" => Ok(EffortLevel::Low),
            "medium" | "med" => Ok(EffortLevel::Medium),
            "high" => Ok(EffortLevel::High),
            "xhigh" => Ok(EffortLevel::XHigh),
            "max" => Ok(EffortLevel::Max),
            other => anyhow::bail!(
                "Invalid effort level '{}'. Expected one of: off, minimal, low, medium, high, xhigh, max",
                other
            ),
        }
    }
}

/// Access mode for invoked CLIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    /// Read-only access within the current directory.
    ReadOnly,
    /// Write access within the current directory.
    WorkspaceWrite,
}

impl AccessMode {
    pub fn from_write_flag(write: bool) -> Self {
        if write {
            AccessMode::WorkspaceWrite
        } else {
            AccessMode::ReadOnly
        }
    }
}

/// Structured invocation request carrying explicit and resolved defaults.
#[derive(Debug, Clone)]
pub struct InvocationRequest<'a> {
    pub prompt: &'a str,
    pub timeout: u64,
    pub access_mode: AccessMode,
    pub model: Option<&'a str>,
    pub effort: Option<EffortLevel>,
    pub provider: Option<&'a str>,
    pub images: &'a [PathBuf],
    pub json_schema: Option<&'a Path>,
    pub model_source: Option<&'a str>,
    pub effort_source: Option<&'a str>,
}

impl<'a> InvocationRequest<'a> {
    pub fn simple(
        prompt: &'a str,
        timeout: u64,
        access_mode: AccessMode,
        model: Option<&'a str>,
    ) -> Self {
        Self {
            prompt,
            timeout,
            access_mode,
            model,
            effort: None,
            provider: None,
            images: &[],
            json_schema: None,
            model_source: model.map(|_| "explicit"),
            effort_source: None,
        }
    }
}

/// Helper: expand config `env` map into a `Vec<(String, String)>`.
pub(crate) fn env_pairs(defaults: &BackendDefaults) -> Vec<(String, String)> {
    defaults
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Helper: resolve binary name or tilde-expanded path from backend defaults.
pub(crate) fn resolve_binary(defaults: &BackendDefaults, fallback: &str) -> String {
    defaults
        .binary
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(expand_tilde)
        .unwrap_or_else(|| fallback.to_string())
}

/// Populate common requested/provenance fields on a new `InvocationReport`.
pub(crate) fn init_report(
    backend: &str,
    command: String,
    req: &InvocationRequest<'_>,
) -> InvocationReport {
    let mut report = InvocationReport::unknown(backend, req.model, req.access_mode);
    report.command = Some(command);
    report.requested_effort = req.effort.map(|e| e.to_string());
    report.model_source = req.model_source.map(str::to_owned);
    report.effort_source = req.effort_source.map(str::to_owned);
    report.provider = req.provider.map(str::to_owned);
    report.capabilities.provenance = "builtin_adapter".into();
    report.access.provenance = "builtin_adapter".into();
    report
}

/// Resolved model, effort, provider, and provenance flags after applying backend defaults.
pub(crate) struct ResolvedDefaults {
    pub model: Option<String>,
    pub effort: Option<EffortLevel>,
    pub provider: Option<String>,
    pub model_source: String,
    pub effort_source: String,
}

/// Resolve an `InvocationRequest` model/effort/provider against backend defaults
/// when the caller did not specify them directly.
pub(crate) fn apply_backend_defaults(
    defaults: &BackendDefaults,
    explicit_model: Option<&str>,
    explicit_effort: Option<EffortLevel>,
    explicit_provider: Option<&str>,
    explicit_model_source: Option<&str>,
    explicit_effort_source: Option<&str>,
) -> anyhow::Result<ResolvedDefaults> {
    let (model, model_source) = if let Some(m) = explicit_model.filter(|s| !s.trim().is_empty()) {
        (
            Some(m.to_string()),
            explicit_model_source.unwrap_or("explicit").to_string(),
        )
    } else if let Some(m) = defaults.model.as_deref().filter(|s| !s.trim().is_empty()) {
        (Some(m.to_string()), "config_default".to_string())
    } else {
        (None, "cli_default".to_string())
    };

    let (effort, effort_source) = if let Some(e) = explicit_effort {
        (
            Some(e),
            explicit_effort_source.unwrap_or("explicit").to_string(),
        )
    } else if let Some(e) = defaults.effort.as_deref().filter(|s| !s.trim().is_empty()) {
        let parsed = EffortLevel::from_str(e)?;
        (Some(parsed), "config_default".to_string())
    } else {
        (None, "cli_default".to_string())
    };

    let provider = explicit_provider
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            defaults
                .provider
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        });

    Ok(ResolvedDefaults {
        model,
        effort,
        provider,
        model_source,
        effort_source,
    })
}

/// Trait for CLI invokers
#[async_trait]
pub trait Invoker: Send + Sync {
    /// Invoke the CLI with the given prompt
    async fn invoke(
        &self,
        prompt: &str,
        timeout: u64,
        access_mode: AccessMode,
        model: Option<&str>,
    ) -> anyhow::Result<String>;

    /// Validate locally known model-selection constraints without launching a process.
    /// Passing validation proves forwarding support, not provider acceptance or identity.
    fn validate_model(&self, model: Option<&str>) -> anyhow::Result<()> {
        if model.is_some_and(|model| model.trim().is_empty()) {
            anyhow::bail!("Explicit model must not be empty");
        }
        Ok(())
    }

    /// Validate a structured invocation request without launching a process.
    fn validate_request(&self, req: &InvocationRequest<'_>) -> anyhow::Result<()> {
        self.validate_model(req.model)
    }

    /// Observable report; legacy implementors expose only text success/failure.
    async fn invoke_report(
        &self,
        prompt: &str,
        timeout: u64,
        access_mode: AccessMode,
        model: Option<&str>,
    ) -> InvocationReport {
        let report = InvocationReport::unknown(self.name(), model, access_mode);
        if let Err(error) = self.validate_model(model) {
            return InvocationReport {
                outcome: InvocationOutcome::Rejected,
                diagnostic: Some(error.to_string()),
                ..report
            };
        }
        match self.invoke(prompt, timeout, access_mode, model).await {
            Ok(stdout) => InvocationReport {
                outcome: InvocationOutcome::Succeeded,
                stdout,
                ..report
            },
            Err(error) => InvocationReport {
                outcome: InvocationOutcome::Failed,
                diagnostic: Some(error.to_string()),
                ..report
            },
        }
    }

    /// Execute a structured invocation request with normalized metadata reporting.
    async fn invoke_request(&self, req: &InvocationRequest<'_>) -> InvocationReport {
        if req.effort.is_some() || !req.images.is_empty() || req.json_schema.is_some() {
            let mut report = InvocationReport::unknown(self.name(), req.model, req.access_mode);
            report.requested_effort = req.effort.map(|e| e.to_string());
            report.provider = req.provider.map(str::to_owned);
            report.outcome = InvocationOutcome::Rejected;
            let unsupported = if req.effort.is_some() {
                "--effort"
            } else if !req.images.is_empty() {
                "--image"
            } else {
                "--json-schema"
            };
            report.diagnostic = Some(format!(
                "Backend '{}' does not support {}",
                self.name(),
                unsupported
            ));
            return report;
        }
        let mut report = self
            .invoke_report(req.prompt, req.timeout, req.access_mode, req.model)
            .await;
        if report.provider.is_none() {
            report.provider = req.provider.map(str::to_owned);
        }
        report
    }

    /// Get the CLI name
    fn name(&self) -> &str;

    /// Check if the CLI is available
    fn is_available(&self) -> bool;
}

/// Get an invoker by name using the default loaded `ConfigManager`.
pub fn get_invoker(name: &str) -> Option<Box<dyn Invoker>> {
    let config = ConfigManager::new().unwrap_or_else(|e| {
        eprintln!("Warning: failed to load config.toml: {e}");
        ConfigManager::default()
    });
    get_invoker_with_config(name, &config)
}

/// Get an invoker by name configured with per-backend defaults from `config`.
pub fn get_invoker_with_config(name: &str, config: &ConfigManager) -> Option<Box<dyn Invoker>> {
    match BuiltinCli::from_name(name) {
        Some(BuiltinCli::Claude) => {
            let d = config.backend("claude").cloned().unwrap_or_default();
            Some(Box::new(ClaudeInvoker::with_defaults(d)))
        }
        Some(BuiltinCli::Codex) => {
            let d = config.backend("codex").cloned().unwrap_or_default();
            Some(Box::new(CodexInvoker::with_defaults(d)))
        }
        Some(BuiltinCli::Agy) => {
            let d = config.backend("agy").cloned().unwrap_or_default();
            Some(Box::new(AgyInvoker::with_defaults(d)))
        }
        Some(BuiltinCli::OpenCode) => {
            let d = config.backend("opencode").cloned().unwrap_or_default();
            Some(Box::new(OpenCodeInvoker::with_defaults(d)))
        }
        Some(BuiltinCli::Pi) => {
            let d = config.backend("pi").cloned().unwrap_or_default();
            Some(Box::new(PiInvoker::with_defaults(d)))
        }
        None => {
            let plugin_manager = PluginManager::new().ok()?;
            let plugin_cfg = plugin_manager.get_plugin(name)?.clone();
            Some(Box::new(PluginInvoker::new(plugin_cfg)))
        }
    }
}

/// Check if a CLI name is valid (built-in or plugin).
pub fn is_valid_cli(name: &str) -> bool {
    if BuiltinCli::from_name(name).is_some() {
        return true;
    }

    if let Ok(plugin_manager) = PluginManager::new() {
        return plugin_manager.has_plugin(name);
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_level_parses_case_insensitively_and_maps_agy() {
        assert_eq!(EffortLevel::from_str("HIGH").unwrap(), EffortLevel::High);
        assert_eq!(EffortLevel::from_str("none").unwrap(), EffortLevel::Off);
        assert_eq!(EffortLevel::from_str("off").unwrap(), EffortLevel::Off);
        assert_eq!(EffortLevel::Off.as_agy_str(), "none");
        assert_eq!(EffortLevel::XHigh.as_agy_str(), "xhigh");
        assert!(EffortLevel::from_str("turbo").is_err());
    }

    #[test]
    fn builtin_cli_covers_all_five_targets() {
        for name in ["claude", "codex", "agy", "opencode", "pi"] {
            let cli = BuiltinCli::from_name(name).unwrap();
            assert_eq!(cli.as_str(), name);
        }
        assert!(BuiltinCli::from_name("gemini").is_none());
    }
}
