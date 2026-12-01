//! Status command - Show detected CLIs and active sessions

use crate::config::ConfigManager;
use crate::invokers::{ClaudeInvoker, CodexInvoker, GeminiInvoker, Invoker};
use crate::plugins::PluginManager;
use crate::session::SessionManager;

/// Show status of detected CLIs and active sessions
pub async fn show_status() -> anyhow::Result<()> {
    println!("GPT Engage v{}", env!("CARGO_PKG_VERSION"));
    println!();

    // Detect available CLIs
    let claude = ClaudeInvoker::new();
    let codex = CodexInvoker::new();
    let gemini = GeminiInvoker::new();

    println!("Detected LLM CLIs:");
    if claude.is_available() {
        println!("  ✓ {} (Claude Code)", claude.name());
    } else {
        println!("  ✗ claude (not found in PATH)");
    }
    if codex.is_available() {
        println!("  ✓ {} (Codex CLI)", codex.name());
    } else {
        println!("  ✗ codex (not found in PATH)");
    }
    if gemini.is_available() {
        println!("  ✓ {} (Gemini CLI)", gemini.name());
    } else {
        println!("  ✗ gemini (not found in PATH)");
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
    let config = ConfigManager::new()?;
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
            let time_ago = format_time_ago(session.last_interaction);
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

fn format_time_ago(time: jiff::Timestamp) -> String {
    let seconds = crate::time::seconds_since(time);

    if seconds < 60 {
        format!("{} seconds ago", seconds)
    } else if seconds / 60 < 60 {
        format!("{} minutes ago", seconds / 60)
    } else if seconds / 3_600 < 24 {
        format!("{} hours ago", seconds / 3_600)
    } else {
        format!("{} days ago", seconds / 86_400)
    }
}
