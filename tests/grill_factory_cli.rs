//! End-to-end factory grilling through the real CLI and a scripted fake backend.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn write_executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

const FIXTURE_SCRIPT: &str = r##"#!/bin/sh
prompt=$(cat)
case "$prompt" in
  *specialist_wave_protocol*)
    printf 'DRAFT ANSWER\n'
    printf '```gptengage-wave\n'
    printf '{"schema_version":1,"tasks":['
    printf '{"id":"R-001","specialty":"fixture stats","question":"Does the fixture exist?","evidence":"stat the fixture","stop":"one stat"},'
    printf '{"id":"R-002","specialty":"fixture reads","question":"Is the fixture readable?","evidence":"read the fixture","stop":"one read"}]}'
    printf '\n```\n'
    ;;
  *'"role":"specialist"'*)
    task_id=$(printf '%s' "$prompt" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p' | head -1)
    printf 'SPECIALIST-OUTPUT %s\n' "$task_id"
    ;;
  *specialist_wave*)
    printf 'FINAL: reconciled with specialist evidence.\n'
    ;;
  *'"role":"griller"'*)
    printf 'GR-QUESTION: what evidence supports the claim?\n'
    ;;
  *)
    printf 'UNMATCHED ROLE\n'
    ;;
esac
"##;

fn fixture_home(temp: &Path) -> std::path::PathBuf {
    let home = temp.join("home");
    let plugins = home.join(".gptengage/plugins");
    fs::create_dir_all(&plugins).unwrap();
    let fixture = temp.join("fixture.sh");
    write_executable(&fixture, FIXTURE_SCRIPT);
    fs::write(
        plugins.join("fixture.toml"),
        format!(
            r#"
[plugin]
name = "fixture"
description = "scripted backend for factory grilling tests"
command = "{}"

[invoke]
base_args = []
prompt_mode = "stdin"

[access]
readonly_args = []
write_args = []

[detection]
check_command = "sh"
check_args = []
"#,
            fixture.display()
        ),
    )
    .unwrap();
    fs::write(temp.join("griller.txt"), "ask for evidence").unwrap();
    fs::write(temp.join("respondent.txt"), "answer from evidence").unwrap();
    home
}

fn run_grill(home: &Path, temp: &Path, run_name: &str, extra: &[&str]) -> String {
    let griller = temp.join("griller.txt");
    let respondent = temp.join("respondent.txt");
    let run_dir = temp.join(run_name);
    let mut args = vec![
        "grill",
        "Fixture topic",
        "--griller",
        "fixture",
        "--respondent",
        "fixture",
        "--griller-instructions",
        griller.to_str().unwrap(),
        "--respondent-instructions",
        respondent.to_str().unwrap(),
        "--run-dir",
        run_dir.to_str().unwrap(),
        "--exchanges",
        "1",
        "--timeout",
        "30",
        "--factory",
        "--specialist-backend",
        "fixture",
        "--max-specialists",
        "4",
        "--wave-deadline",
        "60",
    ];
    args.extend_from_slice(extra);
    let output = Command::new(env!("CARGO_BIN_EXE_gptengage"))
        .env("HOME", home)
        .args(&args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "grill failed; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn factory_wave_dispatches_through_plugin_backend_and_reconciles() {
    let temp = tempfile::tempdir().unwrap();
    let home = fixture_home(temp.path());
    let stdout = run_grill(&home, temp.path(), "run", &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["result"]["phase"]["status"], "completed");
    assert_eq!(value["result"]["direct_calls_started"], 5);
    let wave = &value["result"]["waves"][0];
    assert_eq!(wave["dispatched"], true);
    assert!(wave["declaration_error"].is_null());
    let tasks = wave["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0]["id"], "R-001");
    assert_eq!(tasks[0]["backend"], "fixture");
    assert_eq!(tasks[0]["outcome"], "succeeded");
    assert_eq!(tasks[1]["id"], "R-002");
    assert!(tasks[0]["elapsed_ms"].is_number());
    assert!(!stdout.contains("SPECIALIST-OUTPUT"));
    assert!(!stdout.contains("DRAFT ANSWER"));
    assert!(!stdout.contains("FINAL: reconciled"));

    let dialogue = run_grill(&home, temp.path(), "run-dialogue", &["--show-dialogue"]);
    assert!(dialogue.contains("SPECIALIST-OUTPUT R-001"));
    assert!(dialogue.contains("SPECIALIST-OUTPUT R-002"));
    assert!(dialogue.contains("FINAL: reconciled with specialist evidence."));
    assert!(!dialogue.contains("DRAFT ANSWER"));
    let value: serde_json::Value = serde_json::from_str(&dialogue).unwrap();
    assert_eq!(value["result"]["phase"]["status"], "completed");
}

#[test]
fn factory_rejects_missing_specialist_backend_before_the_first_call() {
    let temp = tempfile::tempdir().unwrap();
    let home = fixture_home(temp.path());
    let output = Command::new(env!("CARGO_BIN_EXE_gptengage"))
        .env("HOME", &home)
        .args([
            "grill",
            "Fixture topic",
            "--griller",
            "fixture",
            "--respondent",
            "fixture",
            "--griller-instructions",
            temp.path().join("griller.txt").to_str().unwrap(),
            "--respondent-instructions",
            temp.path().join("respondent.txt").to_str().unwrap(),
            "--run-dir",
            temp.path().join("run").to_str().unwrap(),
            "--exchanges",
            "1",
            "--factory",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        !temp.path().join("run").exists(),
        "no run directory or call may exist after a refused configuration"
    );
}
