//! Built-in alternate-screen pager using crossterm

use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEvent, KeyModifiers},
    execute,
    terminal::{self, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::io::{self, Write};

/// RAII guard that restores terminal state on drop (handles panics/early returns)
struct RawModeGuard;

impl RawModeGuard {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

/// Apply a key event to the pager scroll offset. Returns `None` on quit keys.
fn apply_key_event(
    key: KeyEvent,
    offset: usize,
    line_count: usize,
    visible: usize,
) -> Option<usize> {
    let next = match key.code {
        KeyCode::Char('q') | KeyCode::Esc => return None,
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return None,
        KeyCode::Down | KeyCode::Char('j') => {
            if offset + visible < line_count {
                offset + 1
            } else {
                offset
            }
        }
        KeyCode::Up | KeyCode::Char('k') => offset.saturating_sub(1),
        KeyCode::PageDown | KeyCode::Char(' ') => offset
            .saturating_add(visible)
            .min(line_count.saturating_sub(visible)),
        KeyCode::PageUp => offset.saturating_sub(visible),
        KeyCode::Home | KeyCode::Char('g') => 0,
        KeyCode::End | KeyCode::Char('G') => line_count.saturating_sub(visible),
        _ => offset,
    };
    Some(next)
}

/// Run an interactive pager over the given content string.
///
/// Enters the alternate screen, displays the content with scroll support,
/// and returns when the user presses q, Esc, or Ctrl-C.
pub fn run_pager(content: &str) -> anyhow::Result<()> {
    let lines: Vec<&str> = content.lines().collect();
    let mut stdout = io::stdout();

    // Enter alternate screen + raw mode
    execute!(stdout, EnterAlternateScreen)?;
    let _guard = RawModeGuard::enter()?;
    execute!(stdout, cursor::Hide)?;

    let mut offset: usize = 0;
    let (mut cols, mut rows) = terminal::size()?;

    loop {
        draw_page(&mut stdout, &lines, offset, cols as usize, rows as usize)?;

        match event::read()? {
            Event::Key(key) => {
                let visible = visible_rows(rows as usize);
                match apply_key_event(key, offset, lines.len(), visible) {
                    Some(next) => offset = next,
                    None => break,
                }
            }
            Event::Resize(new_cols, new_rows) => {
                cols = new_cols;
                rows = new_rows;
                // Clamp offset after resize
                let visible = visible_rows(rows as usize);
                if offset + visible > lines.len() && lines.len() > visible {
                    offset = lines.len() - visible;
                }
            }
            _ => {}
        }
    }

    // Restore terminal
    execute!(stdout, cursor::Show, LeaveAlternateScreen)?;
    // _guard drops here, disabling raw mode

    Ok(())
}

/// Number of content rows (total rows minus 1 for the status bar)
fn visible_rows(total_rows: usize) -> usize {
    total_rows.saturating_sub(1)
}

/// Draw the visible page of content plus a status bar on the last row
fn draw_page(
    stdout: &mut io::Stdout,
    lines: &[&str],
    offset: usize,
    cols: usize,
    rows: usize,
) -> io::Result<()> {
    let visible = visible_rows(rows);
    let end = (offset + visible).min(lines.len());

    execute!(
        stdout,
        cursor::MoveTo(0, 0),
        terminal::Clear(ClearType::All)
    )?;

    // Draw content lines (char-safe truncation avoids panics on multi-byte UTF-8)
    for line in lines.iter().take(end).skip(offset) {
        let truncated: String = line.chars().take(cols).collect();
        write!(stdout, "{}\r\n", truncated)?;
    }

    // Fill remaining rows with blank lines
    for _ in end.saturating_sub(offset)..visible {
        write!(stdout, "\r\n")?;
    }

    // Status bar on the last row (dim text)
    let first = if lines.is_empty() { 0 } else { offset + 1 };
    let status = format!(
        " Lines {}-{} of {}  |  q quit  \u{2191}\u{2193} scroll",
        first,
        end,
        lines.len()
    );
    let status_truncated: String = status.chars().take(cols).collect();
    write!(stdout, "\x1b[2m{}\x1b[0m", status_truncated)?;

    stdout.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn quit_keys_return_none() {
        assert_eq!(apply_key_event(key(KeyCode::Char('q')), 0, 20, 5), None);
        assert_eq!(apply_key_event(key(KeyCode::Esc), 3, 20, 5), None);
        assert_eq!(
            apply_key_event(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                3,
                20,
                5
            ),
            None
        );
    }

    #[test]
    fn navigation_keys_respect_bounds_and_empty_content() {
        assert_eq!(apply_key_event(key(KeyCode::Down), 0, 10, 5), Some(1));
        assert_eq!(apply_key_event(key(KeyCode::Char('j')), 5, 10, 5), Some(5));
        assert_eq!(apply_key_event(key(KeyCode::Up), 0, 10, 5), Some(0));
        assert_eq!(apply_key_event(key(KeyCode::Char('k')), 3, 10, 5), Some(2));
        assert_eq!(apply_key_event(key(KeyCode::PageDown), 0, 10, 4), Some(4));
        assert_eq!(apply_key_event(key(KeyCode::Char(' ')), 4, 10, 4), Some(6));
        assert_eq!(apply_key_event(key(KeyCode::PageUp), 2, 10, 4), Some(0));
        assert_eq!(apply_key_event(key(KeyCode::Home), 5, 10, 4), Some(0));
        assert_eq!(apply_key_event(key(KeyCode::Char('g')), 5, 10, 4), Some(0));
        assert_eq!(apply_key_event(key(KeyCode::End), 0, 10, 4), Some(6));
        assert_eq!(apply_key_event(key(KeyCode::Char('G')), 0, 0, 4), Some(0));
        assert_eq!(apply_key_event(key(KeyCode::Down), 0, 0, 4), Some(0));
        assert_eq!(apply_key_event(key(KeyCode::Char('c')), 3, 10, 4), Some(3));
    }
}
