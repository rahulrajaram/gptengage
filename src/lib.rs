//! GPT Engage - Multi-AI CLI Orchestrator
//!
//! A standalone CLI tool that orchestrates multiple LLM CLIs (Claude Code, Codex,
//! Antigravity `agy`, OpenCode, and Pi) without modifying their configuration directories.

pub mod cli;
pub mod commands;
pub mod config;
pub mod invokers;
pub mod orchestrator;
pub mod plugins;
pub mod session;
pub mod templates;
pub mod time;
pub mod utils;

pub use cli::Cli;
pub use config::*;
pub use session::*;

// Re-export key types explicitly to avoid ambiguous glob re-exports
pub use commands::{debate, generate_agents, ideate, invoke, status};
pub use invokers::{
    get_invoker, get_invoker_with_config, is_valid_cli, AccessMode, AgyInvoker, Backend,
    BuiltinCli, ClaudeInvoker, CodexInvoker, EffortLevel, InvocationRequest, Invoker,
    OpenCodeInvoker, PiInvoker,
};
