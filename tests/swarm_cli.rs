//! Offline CLI checks with a synthetic backend and isolated state.
#![cfg(unix)]
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process::{Command, Output},
};

fn command(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_gptengage"));
    c.current_dir(dir)
        .env("HOME", dir)
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .args(["swarm", "--output", "json"]);
    c
}

fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn fake(dir: &Path, script: &str) {
    let path = dir.join("codex");
    fs::write(
        &path,
        format!("#!/bin/sh\nset -eu\ncat >/dev/null\n{script}\n"),
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn plan_and_default_run_do_not_spawn_or_overwrite() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fake(d, "touch spawned");
    let targets = ["--target", "codex", "--target", "agy"];
    let plan = success(command(d).arg("plan").args(targets).output().unwrap());
    assert_eq!(plan["max_calls"], 2);
    assert_eq!(plan["gptqueue_bound"], false);
    assert_ne!(plan["workers"][0]["mailbox"], plan["workers"][1]["mailbox"]);
    let run = || {
        command(d)
            .args(["run", "--state-dir", "run", "--prompt", "private"])
            .args(targets)
            .output()
            .unwrap()
    };
    let m = success(run());
    assert_eq!(m["state"], "dry_run");
    assert!(!m.to_string().contains("private"));
    assert!(!run().status.success());
    for action in ["status", "stop"] {
        assert_eq!(
            success(
                command(d)
                    .args([action, "--state-dir", "run"])
                    .output()
                    .unwrap()
            ),
            m
        );
    }
    assert!(!d.join("spawned").exists());
}

#[test]
fn refuses_unsupported_runs_before_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fake(d, "touch spawned");
    for extra in [
        vec!["--target", "claude"],
        vec!["--persistent"],
        vec!["--target", "pi"],
        vec!["--concurrency", "17"],
    ] {
        let output = command(d)
            .args([
                "run",
                "--execute",
                "--target",
                "codex",
                "--prompt",
                "test",
                "--state-dir",
                "run",
            ])
            .args(extra)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!d.join("run").exists());
        assert!(!d.join("spawned").exists());
    }
}

#[test]
fn resolves_checkout_aliases_before_checking_writers() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fs::create_dir(d.join(".git")).unwrap();
    fs::create_dir(d.join("src")).unwrap();
    symlink(d.join("src"), d.join("alias")).unwrap();
    let spec = json!({"version":1,"targets":[{"cli":"codex","access":"workspace_write","worktree":"alias"},{"cli":"agy","access":"workspace_write","worktree":"."}]});
    fs::write(d.join("spec.json"), spec.to_string()).unwrap();
    let out = command(d)
        .args(["plan", "--spec-file", "spec.json"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("overlapping writer"));
}

#[test]
fn bounded_fanout_preserves_results_and_enforces_one_slot() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fake(d, "mkdir slot\nsleep 0.1\nrmdir slot\necho '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"done\"}}'");
    let m = success(
        command(d)
            .args([
                "run",
                "--execute",
                "--state-dir",
                "run",
                "--target",
                "codex",
                "--target",
                "codex",
                "--concurrency",
                "1",
                "--prompt",
                "hello",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(m["state"], "completed");
    for i in 0..2 {
        assert_eq!(m["plan"]["workers"][i]["outcome"], "succeeded");
        assert_eq!(
            fs::read_to_string(d.join(format!("run/worker-{i}.txt")))
                .unwrap()
                .trim(),
            "done"
        );
    }
}

#[test]
fn wall_deadline_cancels_in_flight_and_queued_work() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fake(d, "echo started >>calls\nexec sleep 10");
    let out = command(d)
        .args([
            "run",
            "--execute",
            "--state-dir",
            "run",
            "--target",
            "codex",
            "--target",
            "codex",
            "--concurrency",
            "1",
            "--deadline",
            "1",
            "--prompt",
            "hello",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let m: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(m["state"], "deadline_exceeded");
    assert_eq!(fs::read_to_string(d.join("calls")).unwrap(), "started\n");
}

#[test]
fn stop_requests_are_observed_by_the_running_owner() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fake(
        d,
        r#""$SWARM_BIN" swarm stop --state-dir run --output json > stop.json
exec sleep 10"#,
    );
    let out = command(d)
        .env("SWARM_BIN", env!("CARGO_BIN_EXE_gptengage"))
        .args([
            "run",
            "--execute",
            "--state-dir",
            "run",
            "--target",
            "codex",
            "--deadline",
            "5",
            "--prompt",
            "hello",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let request: Value = serde_json::from_slice(&fs::read(d.join("stop.json")).unwrap()).unwrap();
    assert_eq!(request["stop_requested"], true);
    assert_eq!(request["state"], "running");
    let snapshot = success(
        command(d)
            .args(["status", "--state-dir", "run"])
            .output()
            .unwrap(),
    );
    assert_eq!(snapshot["state"], "stopped");
}
