//! Bounded parsing for respondent-declared specialist waves.
//!
//! Wave declarations are model-authored text. Parsing is strict and bounded,
//! and a declared backend outside the caller's allowlist is a refusal, never a
//! dispatch decision.

use serde::Deserialize;

pub const WAVE_FENCE_INFO: &str = "gptengage-wave";
const WAVE_SCHEMA_VERSION: u32 = 1;
const MAX_BLOCK_BYTES: usize = 64 * 1024;
const MAX_ID_CHARS: usize = 32;
const MAX_SPECIALTY_CHARS: usize = 256;
const MAX_QUESTION_CHARS: usize = 4096;
const MAX_EVIDENCE_CHARS: usize = 4096;
const MAX_STOP_CHARS: usize = 2048;
const MAX_MODEL_CHARS: usize = 256;

/// Caller-configured bounds for one wave declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveLimits {
    pub max_tasks: usize,
    pub allowed_backends: Vec<String>,
}

/// A validated specialist task with a caller-allowlisted backend.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WaveTask {
    pub id: String,
    pub specialty: String,
    pub question: String,
    pub evidence: String,
    #[serde(default)]
    pub stop: Option<String>,
    pub backend: String,
    #[serde(default)]
    pub model: Option<String>,
}

/// Result of scanning one respondent answer for a wave declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Declaration {
    /// No declaration block is present; the answer stands as written.
    Absent,
    /// A bounded, validated declaration; every task has an allowed backend.
    Present(Vec<WaveTask>),
    /// A declaration was present but unusable; nothing may be dispatched.
    Invalid(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclaredTask {
    id: String,
    specialty: String,
    question: String,
    evidence: String,
    #[serde(default)]
    stop: Option<String>,
    #[serde(default)]
    backend: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclaredWave {
    schema_version: u32,
    tasks: Vec<DeclaredTask>,
}

/// Parse the last fenced `gptengage-wave` block, if any. Pure and bounded; the
/// caller supplies the task and backend limits.
pub fn parse_declaration(text: &str, limits: &WaveLimits) -> Declaration {
    let block = match last_block(text) {
        Ok(Some(block)) => block,
        Ok(None) => return Declaration::Absent,
        Err(reason) => return Declaration::Invalid(reason),
    };
    if block.len() > MAX_BLOCK_BYTES {
        return Declaration::Invalid(format!(
            "wave declaration block exceeds {MAX_BLOCK_BYTES} bytes"
        ));
    }
    let declared: DeclaredWave = match serde_json::from_str(block.trim()) {
        Ok(declared) => declared,
        Err(error) => {
            return Declaration::Invalid(format!("wave declaration is not valid JSON: {error}"))
        }
    };
    if declared.schema_version != WAVE_SCHEMA_VERSION {
        return Declaration::Invalid(format!(
            "wave declaration schema_version must be {WAVE_SCHEMA_VERSION}"
        ));
    }
    if declared.tasks.is_empty() {
        return Declaration::Absent;
    }
    if limits.allowed_backends.is_empty() {
        return Declaration::Invalid("no specialist backends are configured".into());
    }
    if declared.tasks.len() > limits.max_tasks {
        return Declaration::Invalid(format!(
            "wave declares {} tasks; the configured maximum is {}",
            declared.tasks.len(),
            limits.max_tasks
        ));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut tasks = Vec::with_capacity(declared.tasks.len());
    for (index, task) in declared.tasks.iter().enumerate() {
        match resolve_task(task, index, &mut seen, limits) {
            Ok(task) => tasks.push(task),
            Err(reason) => return Declaration::Invalid(reason),
        }
    }
    Declaration::Present(tasks)
}

/// gptengage-authored protocol text embedded in respondent prompts.
pub fn protocol_instructions(limits: &WaveLimits) -> String {
    let example = serde_json::json!({
        "schema_version": WAVE_SCHEMA_VERSION,
        "tasks": [{
            "id": "R-001",
            "specialty": "...",
            "question": "...",
            "evidence": "...",
            "stop": "..."
        }]
    });
    format!(
        "specialist_wave_protocol: you may declare bounded specialist tasks by emitting exactly \
         one fenced block whose info string is '{WAVE_FENCE_INFO}'. The block body is JSON of the \
         form {example}. Rules: at most {max} tasks; unique ids starting with a letter; \
         'specialty', 'question' and 'evidence' must be non-empty; 'stop' is optional; an \
         optional 'backend' must be one of [{backends}] and an optional 'model' selects that \
         backend's model. Tasks without 'backend' are assigned round-robin across that list by \
         declaration order. Only the last '{WAVE_FENCE_INFO}' block is read. An absent or empty \
         declaration is ignored. A malformed, over-limit, or out-of-allowlist declaration \
         dispatches nothing; you will then be asked to reconcile and must state the limitation \
         instead of inventing results.",
        max = limits.max_tasks,
        backends = limits.allowed_backends.join(", ")
    )
}

fn last_block(text: &str) -> Result<Option<&str>, String> {
    let opener = format!("```{WAVE_FENCE_INFO}");
    let mut offset = 0usize;
    let mut opening: Option<usize> = None;
    let mut block: Option<&str> = None;
    for line in text.split_inclusive('\n') {
        let line_start = offset;
        offset += line.len();
        let trimmed = line.trim();
        match opening {
            None => {
                if trimmed == opener {
                    opening = Some(offset);
                }
            }
            Some(_) => {
                if trimmed.starts_with("```") {
                    // Later blocks replace earlier ones; only the last is read.
                    block = Some(&text[opening.take().unwrap()..line_start]);
                }
            }
        }
    }
    if opening.is_some() {
        return Err("wave declaration block is not terminated".into());
    }
    Ok(block)
}

fn resolve_task(
    task: &DeclaredTask,
    index: usize,
    seen: &mut Vec<String>,
    limits: &WaveLimits,
) -> Result<WaveTask, String> {
    validate_task(task, seen)?;
    let backend = match task
        .backend
        .as_deref()
        .map(str::trim)
        .filter(|backend| !backend.is_empty())
    {
        Some(requested) => limits
            .allowed_backends
            .iter()
            .find(|allowed| allowed.eq_ignore_ascii_case(requested))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "task '{}' requests backend '{requested}' outside the configured allowlist",
                    task.id.trim()
                )
            })?,
        None => limits.allowed_backends[index % limits.allowed_backends.len()].clone(),
    };
    Ok(WaveTask {
        id: task.id.trim().to_owned(),
        specialty: task.specialty.trim().to_owned(),
        question: task.question.trim().to_owned(),
        evidence: task.evidence.trim().to_owned(),
        stop: optional_text(&task.stop),
        backend,
        model: optional_text(&task.model),
    })
}

fn validate_task_id(id: &str, seen: &mut Vec<String>) -> Result<(), String> {
    if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
        return Err(format!("task ids must be 1..={MAX_ID_CHARS} characters"));
    }
    let mut chars = id.chars();
    let starts_with_letter = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic());
    let remainder_ok = chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !starts_with_letter || !remainder_ok {
        return Err(format!(
            "task id '{id}' must start with an ASCII letter and contain only letters, digits, '-' or '_'"
        ));
    }
    if seen.iter().any(|seen_id| seen_id == id) {
        return Err(format!("task id '{id}' is declared more than once"));
    }
    seen.push(id.to_owned());
    Ok(())
}

fn validate_optional_len(
    id: &str,
    label: &str,
    value: &Option<String>,
    limit: usize,
) -> Result<(), String> {
    let Some(text) = value.as_deref().map(str::trim) else {
        return Ok(());
    };
    if !text.is_empty() && text.chars().count() > limit {
        let phrasing = if label == "stop" {
            format!("task '{id}' {label} exceeds {limit} characters")
        } else {
            format!("task '{id}' {label} must be at most {limit} characters")
        };
        return Err(phrasing);
    }
    Ok(())
}

fn validate_task(task: &DeclaredTask, seen: &mut Vec<String>) -> Result<(), String> {
    let id = task.id.trim();
    validate_task_id(id, seen)?;
    for (value, label, limit) in [
        (&task.specialty, "specialty", MAX_SPECIALTY_CHARS),
        (&task.question, "question", MAX_QUESTION_CHARS),
        (&task.evidence, "evidence", MAX_EVIDENCE_CHARS),
    ] {
        let value = value.trim();
        if value.is_empty() {
            return Err(format!("task '{id}' has an empty {label}"));
        }
        if value.chars().count() > limit {
            return Err(format!("task '{id}' {label} exceeds {limit} characters"));
        }
    }
    validate_optional_len(id, "stop", &task.stop, MAX_STOP_CHARS)?;
    validate_optional_len(id, "backend", &task.backend, MAX_MODEL_CHARS)?;
    validate_optional_len(id, "model", &task.model, MAX_MODEL_CHARS)?;
    Ok(())
}

fn optional_text(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(max_tasks: usize, backends: &[&str]) -> WaveLimits {
        WaveLimits {
            max_tasks,
            allowed_backends: backends.iter().map(|backend| (*backend).into()).collect(),
        }
    }

    fn block(json: serde_json::Value) -> String {
        format!("leading text\n```{WAVE_FENCE_INFO}\n{json}\n```\ntrailing text")
    }

    fn task(id: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "specialty": "local evidence",
            "question": "Does it hold?",
            "evidence": "stat the artifact",
            "stop": "one stat"
        })
    }

    #[test]
    fn absent_without_a_fence_and_with_empty_tasks() {
        assert_eq!(
            parse_declaration("plain answer", &limits(4, &["a"])),
            Declaration::Absent
        );
        let empty = block(serde_json::json!({"schema_version": 1, "tasks": []}));
        assert_eq!(
            parse_declaration(&empty, &limits(4, &["a"])),
            Declaration::Absent
        );
    }

    #[test]
    fn present_assigns_backends_round_robin_and_honors_allowlisted_requests() {
        let declaration = block(serde_json::json!({
            "schema_version": 1,
            "tasks": [
                task("R-001"),
                {"id": "R-002", "specialty": "s", "question": "q", "evidence": "e", "backend": "B"},
                task("R-003")
            ]
        }));
        let tasks = match parse_declaration(&declaration, &limits(4, &["a", "b"])) {
            Declaration::Present(tasks) => tasks,
            other => panic!("expected a declaration, got {other:?}"),
        };
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.backend.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "a"]
        );
        assert_eq!(tasks[0].stop.as_deref(), Some("one stat"));
    }

    #[test]
    fn last_block_wins_and_optional_empty_fields_become_none() {
        let text = format!(
            "{}\nand another\n{}",
            block(serde_json::json!({"schema_version": 1, "tasks": [task("R-001")]})),
            block(serde_json::json!({
                "schema_version": 1,
                "tasks": [{"id": "R-009", "specialty": "s", "question": "q", "evidence": "e", "stop": " ", "model": ""}]
            }))
        );
        let tasks = match parse_declaration(&text, &limits(4, &["a"])) {
            Declaration::Present(tasks) => tasks,
            other => panic!("expected a declaration, got {other:?}"),
        };
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, "R-009");
        assert!(tasks[0].stop.is_none());
        assert!(tasks[0].model.is_none());
    }

    #[test]
    fn malformed_variants_are_invalid_not_dispatched() {
        let good = serde_json::json!({"schema_version": 1, "tasks": [task("R-001")]});
        for (case, text, limits) in [
            (
                "unterminated",
                format!("```{WAVE_FENCE_INFO}\n{good}"),
                limits(4, &["a"]),
            ),
            (
                "bad json",
                format!("```{WAVE_FENCE_INFO}\n{{not json}}\n```"),
                limits(4, &["a"]),
            ),
            (
                "wrong schema",
                block(serde_json::json!({"schema_version": 2, "tasks": [task("R-001")]})),
                limits(4, &["a"]),
            ),
            (
                "unknown field",
                block(serde_json::json!({
                    "schema_version": 1,
                    "tasks": [{"id": "R-001", "specialty": "s", "question": "q", "evidence": "e", "extra": 1}]
                })),
                limits(4, &["a"]),
            ),
            (
                "over limit",
                block(
                    serde_json::json!({"schema_version": 1, "tasks": [task("R-001"), task("R-002")]}),
                ),
                limits(1, &["a"]),
            ),
            (
                "duplicate ids",
                block(
                    serde_json::json!({"schema_version": 1, "tasks": [task("R-001"), task("R-001")]}),
                ),
                limits(4, &["a"]),
            ),
            (
                "bad id",
                block(serde_json::json!({"schema_version": 1, "tasks": [task("1-bad")]})),
                limits(4, &["a"]),
            ),
            (
                "empty question",
                block(serde_json::json!({
                    "schema_version": 1,
                    "tasks": [{"id": "R-001", "specialty": "s", "question": " ", "evidence": "e"}]
                })),
                limits(4, &["a"]),
            ),
            (
                "out of allowlist",
                block(serde_json::json!({
                    "schema_version": 1,
                    "tasks": [{"id": "R-001", "specialty": "s", "question": "q", "evidence": "e", "backend": "codex"}]
                })),
                limits(4, &["a"]),
            ),
        ] {
            match parse_declaration(&text, &limits) {
                Declaration::Invalid(reason) => assert!(!reason.is_empty(), "{case}"),
                other => panic!("{case}: expected invalid, got {other:?}"),
            }
        }
    }

    #[test]
    fn oversized_block_is_invalid() {
        let huge = "x".repeat(MAX_BLOCK_BYTES + 1);
        let text = format!("```{WAVE_FENCE_INFO}\n{huge}\n```");
        assert!(matches!(
            parse_declaration(&text, &limits(4, &["a"])),
            Declaration::Invalid(_)
        ));
    }

    #[test]
    fn protocol_text_states_limits_and_allowlist() {
        let text = protocol_instructions(&limits(3, &["claude", "codex"]));
        assert!(text.contains("at most 3 tasks"));
        assert!(text.contains("[claude, codex]"));
        assert!(text.contains(WAVE_FENCE_INFO));
    }

    #[test]
    fn validate_optional_len_preserves_per_field_error_messages() {
        let stop_err = validate_optional_len(
            "R-1",
            "stop",
            &Some("x".repeat(MAX_STOP_CHARS + 1)),
            MAX_STOP_CHARS,
        )
        .unwrap_err();
        assert!(stop_err.contains("stop exceeds"));

        let backend_err = validate_optional_len(
            "R-1",
            "backend",
            &Some("x".repeat(MAX_ID_CHARS + 1)),
            MAX_ID_CHARS,
        )
        .unwrap_err();
        assert!(backend_err.contains("backend must be at most"));

        let model_err = validate_optional_len(
            "R-1",
            "model",
            &Some("x".repeat(MAX_MODEL_CHARS + 1)),
            MAX_MODEL_CHARS,
        )
        .unwrap_err();
        assert!(model_err.contains("model must be at most"));

        assert!(validate_optional_len("R-1", "stop", &Some("   ".into()), MAX_STOP_CHARS).is_ok());
    }
}
