//! Stdin handling utilities for Unix-style piping

use std::io::{self, IsTerminal, Read};

/// Read from stdin if input is piped (not an interactive terminal).
///
/// Returns `Some(content)` if stdin contains piped data, `None` if stdin
/// is a terminal or if the piped content is empty.
///
/// # Example
///
/// ```bash
/// echo "topic" | gptengage debate
/// cat code.rs | gptengage invoke claude "Review this"
/// ```
pub fn read_stdin_if_piped() -> Option<String> {
    let stdin = io::stdin();

    // Return None if stdin is an interactive terminal (not piped)
    if stdin.is_terminal() {
        return None;
    }

    let mut buffer = String::new();
    if stdin.lock().read_to_string(&mut buffer).is_err() {
        return None;
    }

    let trimmed = buffer.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Format piped content with context markers for injection into prompts.
///
/// Wraps the content in `[PIPED CONTEXT]` markers to clearly delineate
/// piped input from the main topic or prompt.
pub fn format_piped_context(content: &str) -> String {
    format!("[PIPED CONTEXT]\n{}\n[/PIPED CONTEXT]", content)
}

/// Apply optional stdin content to a primary prompt or topic string according to `StdinMode`.
pub fn apply_stdin_content(
    primary: String,
    stdin_content: Option<String>,
    mode: crate::cli::StdinMode,
) -> String {
    let Some(stdin_content) = stdin_content else {
        return primary;
    };
    match mode {
        crate::cli::StdinMode::Auto => {
            if primary.is_empty() {
                stdin_content
            } else {
                format!("{}\n\n{}", format_piped_context(&stdin_content), primary)
            }
        }
        crate::cli::StdinMode::Context => {
            format!("{}\n\n{}", format_piped_context(&stdin_content), primary)
        }
        crate::cli::StdinMode::Ignore => primary,
    }
}

/// Read stdin when piped and merge it into `primary` according to `mode`.
pub fn merge_piped_stdin(primary: String, mode: crate::cli::StdinMode) -> String {
    if matches!(mode, crate::cli::StdinMode::Ignore) {
        return primary;
    }
    apply_stdin_content(primary, read_stdin_if_piped(), mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::StdinMode;

    #[test]
    fn test_format_piped_context() {
        let content = "some code here";
        let formatted = format_piped_context(content);
        assert!(formatted.contains("[PIPED CONTEXT]"));
        assert!(formatted.contains("some code here"));
        assert!(formatted.contains("[/PIPED CONTEXT]"));
    }

    #[test]
    fn apply_stdin_content_handles_none() {
        for mode in [StdinMode::Auto, StdinMode::Context, StdinMode::Ignore] {
            assert_eq!(apply_stdin_content("primary".into(), None, mode), "primary");
            assert_eq!(apply_stdin_content(String::new(), None, mode), "");
        }
    }

    #[test]
    fn apply_stdin_content_handles_all_modes_and_empty_primary() {
        assert_eq!(
            apply_stdin_content(String::new(), Some("piped".into()), StdinMode::Auto),
            "piped"
        );
        assert_eq!(
            apply_stdin_content("ask".into(), Some("piped".into()), StdinMode::Auto),
            "[PIPED CONTEXT]\npiped\n[/PIPED CONTEXT]\n\nask"
        );
        assert_eq!(
            apply_stdin_content(String::new(), Some("piped".into()), StdinMode::Context),
            "[PIPED CONTEXT]\npiped\n[/PIPED CONTEXT]\n\n"
        );
        assert_eq!(
            apply_stdin_content("ask".into(), Some("piped".into()), StdinMode::Context),
            "[PIPED CONTEXT]\npiped\n[/PIPED CONTEXT]\n\nask"
        );
        assert_eq!(
            apply_stdin_content(String::new(), Some("piped".into()), StdinMode::Ignore),
            ""
        );
        assert_eq!(
            apply_stdin_content("ask".into(), Some("piped".into()), StdinMode::Ignore),
            "ask"
        );
    }
}
