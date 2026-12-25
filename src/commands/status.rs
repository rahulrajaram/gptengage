//! Status command - Show detected CLIs and active sessions

use crate::config::ConfigManager;
use crate::invokers::{
    get_invoker_with_config, AccessMode, BuiltinCli, InvocationOutcome, InvocationReport,
    InvocationRequest,
};
use crate::plugins::PluginManager;
use crate::session::SessionManager;
use crate::utils::time::format_time_ago;

const PREFLIGHT_PROMPT: &str = "Reply with exactly: PREFLIGHT-OK";

/// Classify a preflight failure into a typed reason.
///
/// Detection presence is not usability (f-2035): a binary can exist while
/// its credentials, client eligibility, or quota make it unusable. The
/// classifier maps the observed invocation evidence to a stable reason so
/// callers can act without parsing backend prose.
fn classify_failure(report: &InvocationReport) -> &'static str {
    let haystack = format!(
        "{}\n{}\n{}",
        report.stdout,
        report.stderr,
        report.diagnostic.clone().unwrap_or_default()
    )
    .to_lowercase();
    if report.outcome == InvocationOutcome::TimedOut || haystack.contains("timed out") {
        "timeout"
    } else if report.outcome == InvocationOutcome::Rejected {
        if haystack.contains("prohibited") || haystack.contains("disabled") {
            "policy-blocked"
        } else {
            "rejected"
        }
    } else if haystack.contains("no longer supported")
        || haystack.contains("migrate to")
        || haystack.contains("ineligible")
    {
        "client-deprecated"
    } else if haystack.contains("oauth")
        || haystack.contains("authenticat")
        || haystack.contains("not logged in")
    {
        "auth-expired"
    } else if haystack.contains("usage limit")
        || haystack.contains("rate limit")
        || haystack.contains("quota")
    {
        "quota"
    } else if report.outcome == InvocationOutcome::SpawnFailed {
        "not-found"
    } else {
        "invocation-failed"
    }
}

fn first_reason_line(report: &InvocationReport) -> String {
    const ERROR_MARKERS: [&str; 12] = [
        "error",
        "failed",
        "expired",
        "not supported",
        "no longer",
        "limit",
        "quota",
        "timed out",
        "cannot",
        "unable",
        "rejected",
        "refused",
    ];
    let candidates: Vec<&str> = report
        .stderr
        .lines()
        .chain(report.stdout.lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let is_errorish = |line: &str| {
        let lower = line.to_lowercase();
        ERROR_MARKERS.iter().any(|marker| lower.contains(marker))
    };
    if let Some(line) = candidates.iter().copied().find(|line| is_errorish(line)) {
        return line.chars().take(140).collect();
    }
    if let Some(line) = candidates.first() {
        return line.chars().take(140).collect();
    }
    report
        .diagnostic
        .clone()
        .unwrap_or_default()
        .chars()
        .take(140)
        .collect()
}

/// Execute `gptengage status`, optionally running backend preflight probes.
pub async fn run_status(preflight: bool, timeout: u64, require: &[String]) -> anyhow::Result<()> {
    if preflight {
        let usable = run_preflight(timeout, require).await?;
        if !usable {
            anyhow::bail!("preflight: required backend(s) unusable");
        }
        Ok(())
    } else {
        show_status().await
    }
}

fn select_preflight_targets(require: &[String], installed_plugins: &[String]) -> Vec<String> {
    if !require.is_empty() {
        let mut selected: Vec<String> = Vec::new();
        for entry in require {
            let name = entry.trim();
            if !name.is_empty()
                && !selected
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(name))
            {
                selected.push(name.to_string());
            }
        }
        return selected;
    }

    let mut targets: Vec<String> = BuiltinCli::ALL
        .iter()
        .map(|cli| cli.as_str().to_owned())
        .collect();
    let mut plugins = installed_plugins.to_vec();
    plugins.sort();
    for plugin in plugins {
        if !targets
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&plugin))
        {
            targets.push(plugin);
        }
    }
    targets
}

/// Run one bounded read-only invocation per selected backend and report
/// whether each is actually usable. When `require` is non-empty, only those
/// backends are probed; otherwise all built-in CLIs and installed plugins are
/// probed. Returns `false` when any backend named by `require` is unusable
/// (or unknown); otherwise `true`.
pub async fn run_preflight(timeout_secs: u64, require: &[String]) -> anyhow::Result<bool> {
    println!(
        "Preflight: one bounded invocation per selected backend (timeout {}s)",
        timeout_secs
    );
    println!();

    let plugin_names: Vec<String> = PluginManager::new()
        .map(|pm| {
            pm.list_plugins()
                .into_iter()
                .map(|p| p.plugin.name.clone())
                .collect()
        })
        .unwrap_or_default();
    let targets = select_preflight_targets(require, &plugin_names);

    let config = ConfigManager::new().unwrap_or_else(|e| {
        eprintln!("Warning: failed to load config.toml: {e}");
        ConfigManager::default()
    });
    let mut usability: Vec<(String, bool)> = Vec::new();
    for name in targets {
        let Some(invoker) = get_invoker_with_config(&name, &config) else {
            println!(
                "  {:<16} UNUSABLE  unknown-backend: not a built-in CLI or installed plugin",
                name
            );
            continue;
        };
        if !invoker.is_available() {
            println!("  {:<16} UNUSABLE  not-found: binary not found", name);
            usability.push((name, false));
            continue;
        }
        let req =
            InvocationRequest::simple(PREFLIGHT_PROMPT, timeout_secs, AccessMode::ReadOnly, None);
        let report = invoker.invoke_request(&req).await;
        let ok = report.outcome == InvocationOutcome::Succeeded
            && report.stdout.contains("PREFLIGHT-OK");
        if ok {
            println!(
                "  {:<16} USABLE    ({:.1}s)",
                name,
                report.elapsed_ms as f64 / 1000.0
            );
        } else {
            println!(
                "  {:<16} UNUSABLE  {}: {}",
                name,
                classify_failure(&report),
                first_reason_line(&report)
            );
        }
        usability.push((name, ok));
    }

    let mut all_required_usable = true;
    if !require.is_empty() {
        println!();
        for required in require {
            let trimmed = required.trim();
            match usability
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(trimmed))
            {
                Some((_, true)) => println!("  required {}: OK", trimmed),
                Some((_, false)) => {
                    println!("  required {}: UNUSABLE", trimmed);
                    all_required_usable = false;
                }
                None => {
                    println!("  required {}: UNKNOWN BACKEND", trimmed);
                    all_required_usable = false;
                }
            }
        }
    }

    Ok(all_required_usable)
}

/// Show status of detected CLIs and active sessions
pub async fn show_status() -> anyhow::Result<()> {
    println!("GPT Engage v{}", env!("CARGO_PKG_VERSION"));
    println!();

    let config = ConfigManager::new()?;
    println!("Detected LLM CLIs:");
    for cli in BuiltinCli::ALL {
        let invoker = get_invoker_with_config(cli.as_str(), &config);
        let available = invoker.as_ref().is_some_and(|i| i.is_available());
        let defaults_summary = config
            .backend(cli.as_str())
            .map(|b| {
                let mut parts = Vec::new();
                if let Some(ref m) = b.model {
                    parts.push(format!("model={m}"));
                }
                if let Some(ref e) = b.effort {
                    parts.push(format!("effort={e}"));
                }
                if let Some(ref p) = b.provider {
                    parts.push(format!("provider={p}"));
                }
                if parts.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", parts.join(", "))
                }
            })
            .unwrap_or_default();
        if available {
            println!(
                "  ✓ {} ({}){}",
                cli.as_str(),
                cli.display_name(),
                defaults_summary
            );
        } else {
            println!("  ✗ {} (not found){}", cli.as_str(), defaults_summary);
        }
    }
    println!();

    // Show installed plugins
    if let Ok(plugin_manager) = PluginManager::new() {
        let plugins = plugin_manager.list_plugins();
        if !plugins.is_empty() {
            println!("Installed Plugins:");
            for plugin in plugins {
                let available =
                    crate::invokers::base::command_exists(&plugin.detection.check_command);
                let status = if available { "✓" } else { "✗" };
                println!(
                    "  {} {} ({})",
                    status, plugin.plugin.name, plugin.plugin.description
                );
            }
            println!();
        }
    }

    // Show configuration
    println!("Configuration:");
    println!("  Default timeout: {}s", config.default_timeout);
    println!("  Default debate rounds: {}", config.default_debate_rounds);
    println!("  Config directory: {:?}", ConfigManager::get_config_dir()?);
    println!();

    // Show active sessions
    let session_manager = SessionManager::new()?;
    let sessions = session_manager.list_sessions().await?;

    println!("Active Sessions: {}", sessions.len());
    if sessions.is_empty() {
        println!("  (None)");
    } else {
        for session in sessions {
            let time_ago = format_time_ago(session.last_interaction, false);
            println!("  • {} ({}): {}", session.name, session.cli, time_ago);
            println!("    Topic: {}", session.topic);
        }
    }

    println!();
    println!("Quick start:");
    println!("  gptengage invoke claude \"Hello\"     # Single invocation");
    println!("  gptengage debate \"Topic\"            # Multi-AI debate");
    println!("  gptengage --help                    # Full help");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report_with(
        outcome: InvocationOutcome,
        stdout: &str,
        stderr: &str,
        diagnostic: Option<&str>,
    ) -> InvocationReport {
        InvocationReport {
            outcome,
            stdout: stdout.into(),
            stderr: stderr.into(),
            diagnostic: diagnostic.map(str::to_owned),
            ..InvocationReport::unknown("fixture", None, AccessMode::ReadOnly)
        }
    }

    #[tokio::test]
    async fn claude_print_rejection_is_policy_blocked() {
        use crate::config::BackendDefaults;
        use crate::invokers::{ClaudeInvoker, Invoker};

        let invoker = ClaudeInvoker::with_defaults(BackendDefaults {
            binary: Some("nonexistent-test-claude".into()),
            extra_args: vec!["--print".into()],
            ..Default::default()
        });
        let report = invoker
            .invoke_report("test", 1, AccessMode::ReadOnly, None)
            .await;
        assert_eq!(report.outcome, InvocationOutcome::Rejected);
        assert_eq!(classify_failure(&report), "policy-blocked");
    }

    #[test]
    fn classify_failure_covers_all_typed_reasons() {
        assert_eq!(
            classify_failure(&report_with(InvocationOutcome::TimedOut, "", "", None)),
            "timeout"
        );
        assert_eq!(
            classify_failure(&report_with(
                InvocationOutcome::Failed,
                "",
                "This client is no longer supported",
                None
            )),
            "client-deprecated"
        );
        assert_eq!(
            classify_failure(&report_with(
                InvocationOutcome::Failed,
                "",
                "OAuth token expired",
                None
            )),
            "auth-expired"
        );
        assert_eq!(
            classify_failure(&report_with(
                InvocationOutcome::Failed,
                "",
                "Rate limit exceeded",
                None
            )),
            "quota"
        );
        assert_eq!(
            classify_failure(&report_with(InvocationOutcome::SpawnFailed, "", "", None)),
            "not-found"
        );
        assert_eq!(
            classify_failure(&report_with(
                InvocationOutcome::Rejected,
                "",
                "",
                Some("Headless claude -p is prohibited")
            )),
            "policy-blocked"
        );
        assert_eq!(
            classify_failure(&report_with(
                InvocationOutcome::Rejected,
                "",
                "",
                Some("Explicit model must not be empty")
            )),
            "rejected"
        );
        assert_eq!(
            classify_failure(&report_with(InvocationOutcome::Failed, "", "boom", None)),
            "invocation-failed"
        );
    }

    #[test]
    fn select_preflight_targets_scopes_to_require_or_includes_plugins() {
        let plugins = vec!["zeta".to_string(), "agy".to_string()];
        assert_eq!(
            select_preflight_targets(&["codex".into()], &plugins),
            vec!["codex"]
        );
        assert_eq!(
            select_preflight_targets(&["agy".into(), "AGY".into()], &plugins),
            vec!["agy"]
        );
        assert_eq!(
            select_preflight_targets(&[], &plugins),
            vec!["claude", "codex", "agy", "opencode", "pi", "zeta"]
        );
    }

    #[test]
    fn first_reason_line_prefers_error_marker_and_truncates() {
        let with_marker = report_with(
            InvocationOutcome::Failed,
            "stdout line",
            "info banner\nError: invalid credentials\n",
            Some("fallback"),
        );
        assert_eq!(
            first_reason_line(&with_marker),
            "Error: invalid credentials"
        );

        let no_marker = report_with(
            InvocationOutcome::Failed,
            "first stdout line",
            "",
            Some("fallback"),
        );
        assert_eq!(first_reason_line(&no_marker), "first stdout line");

        let diag_only = report_with(InvocationOutcome::Failed, "", "", Some(&"x".repeat(200)));
        assert_eq!(first_reason_line(&diag_only).chars().count(), 140);
    }
}
