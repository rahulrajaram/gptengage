//! End-to-end `gptengage dream` runs over synthetic sources in a tempdir.
//! A scripted plugin backend stands in for the model; nothing touches the network.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const AUTHOR_NAME: &str = "Dream Tester";
const AUTHOR_EMAIL: &str = "dream.tester@example.com";

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    graph: PathBuf,
    haake: PathBuf,
    marker: PathBuf,
}

fn git(repo: &Path, home: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("HOME", home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn commit(repo: &Path, home: &Path, message: &str) {
    let name = format!("user.name={AUTHOR_NAME}");
    let email = format!("user.email={AUTHOR_EMAIL}");
    git(
        repo,
        home,
        &[
            "-c",
            &name,
            "-c",
            &email,
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            message,
        ],
    );
}

/// Install a plugin backend that records that it ran and prints `reply`.
fn install_backend(root: &Path, home: &Path, marker: &Path, reply: &str) {
    let plugins = home.join(".gptengage/plugins");
    fs::create_dir_all(&plugins).unwrap();
    let reply_path = root.join("reply.json");
    fs::write(&reply_path, reply).unwrap();
    let script = root.join("backend.sh");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\ncat > /dev/null\necho \"$*\" >> '{}'\ntouch '{}'\ncat '{}'\n",
            calls_path(root).display(),
            marker.display(),
            reply_path.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        plugins.join("fixture.toml"),
        format!(
            r#"
[plugin]
name = "fixture"
description = "scripted backend for dream tests"
command = "{}"

[invoke]
base_args = []
prompt_mode = "stdin"

[access]
readonly_args = ["--fixture-read-only"]
write_args = ["--fixture-write"]

[detection]
check_command = "sh"
check_args = []
"#,
            script.display()
        ),
    )
    .unwrap();
}

/// One line per backend invocation, holding the arguments it received.
fn calls_path(root: &Path) -> PathBuf {
    root.join("backend-calls.log")
}

fn fixture(reply: &str) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();

    let repo = root.join("proj");
    fs::create_dir_all(&repo).unwrap();
    git(
        &repo,
        &home,
        &["-c", "init.defaultBranch=main", "init", "-q"],
    );
    commit(&repo, &home, "add build cache layer");
    commit(&repo, &home, "notify ops@example.org on cache miss");
    commit(&repo, &home, "speed up CI pipeline");

    let now = gptengage::time::to_rfc3339(jiff::Timestamp::now());
    let graph = root.join("graph.json");
    fs::write(
        &graph,
        serde_json::json!({
            "frictions": {
                "f-0001": {"activity": "build cache misses on CI", "friction": "cache keys include timestamps",
                           "root_cause": "non-deterministic key", "recurrence": 2, "created_at": now},
                "f-0002": {"activity": "closed friction", "status": "resolved", "created_at": now}
            },
            "friction_families": {"ff-0001": {"title": "cache family", "status": "open", "friction_ids": ["f-0001"]}},
            "proposals": {"p-0001": {"name": "shared artifact cache service", "rationale": "deploy a remote cache", "status": "open"}},
            "friction_promotion_queue": {}
        })
        .to_string(),
    )
    .unwrap();
    let haake = root.join("haake.json");
    fs::write(
        &haake,
        serde_json::json!({"memories": [
            {"id": "m-1", "content": "CI runners are ephemeral", "created_at": now,
             "metadata": {"tags": "ci,cache", "importance": "0.700"}}
        ]})
        .to_string(),
    )
    .unwrap();

    let marker = root.join("backend-was-called");
    install_backend(&root, &home, &marker, reply);
    Fixture {
        _temp: temp,
        root,
        home,
        repo,
        graph,
        haake,
        marker,
    }
}

fn dream(fx: &Fixture, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gptengage"))
        .current_dir(&fx.root)
        .env("HOME", &fx.home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .arg("dream")
        .args(["--cli", "fixture", "--output", "json", "--since", "30d"])
        .arg("--repo")
        .arg(&fx.repo)
        .args(extra)
        .output()
        .unwrap()
}

fn json_of(out: &Output) -> serde_json::Value {
    assert!(
        out.status.success(),
        "dream failed; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn status_of(v: &serde_json::Value, kind: &str) -> String {
    v["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} source"))["status"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn dry_run_harvests_cites_redacts_and_never_calls_a_model() {
    let fx = fixture("{}");
    let ctx = fx.root.join("notes.md");
    fs::write(&ctx, "deploy note: token=supersecretvalue123 for the cache").unwrap();
    let out = dream(
        &fx,
        &[
            "--dry-run",
            "--friction-graph",
            fx.graph.to_str().unwrap(),
            "--haake-file",
            fx.haake.to_str().unwrap(),
            "--context-file",
            ctx.to_str().unwrap(),
        ],
    );
    let v = json_of(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert_eq!(v["schema_version"], "gptengage.dream.v1");
    assert_eq!(v["mode"], "dry_run");
    assert_eq!(v["outcome"], "dry_run");
    assert_eq!(v["run_key"].as_str().unwrap().len(), 16);
    for kind in ["git", "friction_graph", "haake", "context"] {
        assert_eq!(status_of(&v, kind), "ok", "{kind}");
    }
    assert_eq!(v["digest_stats"]["items_by_kind"]["git"], 3);
    assert_eq!(v["preflight"]["sufficient"], true);
    assert!(v["ideas"].as_array().unwrap().is_empty());
    assert_eq!(v["abstained"], false);
    assert_eq!(v["digest_key"].as_str().unwrap().len(), 16);

    let prompt = v["prompt"].as_str().unwrap();
    for id in [
        "[fg:f-0001]",
        "[fg:ff-0001]",
        "[fg:p-0001]",
        "[haake:m-1]",
        "[git:proj@",
    ] {
        assert!(prompt.contains(id), "prompt lacks {id}");
    }
    assert!(
        !prompt.contains("fg:f-0002"),
        "resolved friction must be filtered"
    );
    assert!(prompt.contains("notify [email] on cache miss"));
    assert!(prompt.contains("token=[redacted]"));

    for leaked in [
        AUTHOR_EMAIL,
        AUTHOR_NAME,
        "ops@example.org",
        "supersecretvalue123",
    ] {
        assert!(!stdout.contains(leaked), "output leaks {leaked}");
    }
    assert!(!fx.marker.exists(), "dry run must not call the backend");
}

#[test]
fn missing_friction_graph_is_reported_absent_not_fatal() {
    let fx = fixture("{}");
    let missing = fx.root.join("does-not-exist.json");
    let out = dream(
        &fx,
        &["--dry-run", "--friction-graph", missing.to_str().unwrap()],
    );
    let v = json_of(&out);
    assert_eq!(status_of(&v, "friction_graph"), "absent");
    assert_eq!(status_of(&v, "git"), "ok");
    assert!(!fx.marker.exists());
}

#[test]
fn dry_run_out_file_is_rewritten_byte_identically() {
    let fx = fixture("{}");
    let out_path = fx.root.join("dream.json");
    let args = ["--dry-run", "--out", out_path.to_str().unwrap()];
    json_of(&dream(&fx, &args));
    let first = fs::read(&out_path).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    json_of(&dream(&fx, &args));
    assert_eq!(first, fs::read(&out_path).unwrap());
}

#[test]
fn live_run_validates_reply_and_writes_drafts() {
    let reply = serde_json::json!({
        "ideas": [
            {"title": "deterministic cache keys",
             "summary": "strip timestamps from cache keys on ephemeral runners",
             "rationale": "friction and memory agree", "next_step": "hash only inputs",
             "citations": ["fg:f-0001", "haake:m-1"],
             "evidence": [{"id": "fg:f-0001", "quote": "cache keys include timestamps"},
                          {"id": "haake:m-1", "quote": "CI runners are ephemeral"}],
             "novelty": 0.8, "feasibility": 0.7, "impact": 0.6, "remedy_type": "patch",
             "suggested_owner": "build"},
            {"title": "invented", "summary": "s", "next_step": "x", "novelty": 0.9,
             "citations": ["fg:f-9999"], "evidence": [{"id": "fg:f-9999", "quote": "nothing like this"}]}
        ],
        "abstain": false, "abstain_reason": null
    })
    .to_string();
    let fx = fixture(&format!("Here you go:\n{reply}\n"));
    let drafts = fx.root.join("drafts");
    let out = dream(
        &fx,
        &[
            "--friction-graph",
            fx.graph.to_str().unwrap(),
            "--haake-file",
            fx.haake.to_str().unwrap(),
            "--drafts-dir",
            drafts.to_str().unwrap(),
        ],
    );
    let v = json_of(&out);
    let calls = fs::read_to_string(calls_path(&fx.root)).unwrap();
    assert_eq!(calls.lines().count(), 1, "exactly one backend invocation");
    assert!(
        calls.contains("--fixture-read-only"),
        "read-only args: {calls}"
    );
    assert!(!calls.contains("--fixture-write"), "write args: {calls}");
    assert_eq!(v["outcome"], "ideas");
    assert_eq!(v["mode"], "live");
    assert!(v.get("prompt").is_none());
    assert!(v["raw_response_excerpt"]
        .as_str()
        .unwrap()
        .contains("deterministic cache keys"));
    let ideas = v["ideas"].as_array().unwrap();
    assert_eq!(ideas.len(), 1);
    assert_eq!(ideas[0]["id"], "d-1");
    assert_eq!(ideas[0]["grounding"]["cross_source"], true);
    assert_eq!(v["rejected"][0]["reason"], "unknown citation(s): fg:f-9999");

    let files: Vec<_> = fs::read_dir(&drafts)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let draft: serde_json::Value = serde_json::from_slice(&fs::read(&files[0]).unwrap()).unwrap();
    assert_eq!(draft["kind"], "proposal_draft");
    assert_eq!(draft["args"]["name"], "deterministic-cache-keys");
    assert_eq!(draft["args"]["linked_friction_ids"][0], "f-0001");
    assert_eq!(draft["dream"]["status"], "draft");
}

#[test]
fn live_run_with_too_little_signal_skips_the_model() {
    let fx = fixture("{}");
    let out = dream(&fx, &["--min-signal", "100"]);
    let v = json_of(&out);
    assert_eq!(v["mode"], "live_skipped");
    assert_eq!(v["outcome"], "insufficient_evidence");
    assert_eq!(v["abstained"], true);
    assert!(v["abstain_reason"]
        .as_str()
        .unwrap()
        .starts_with("insufficient signal: 3 items < 100"));
    assert!(!fx.marker.exists(), "skipped run must not call the backend");
}

#[test]
fn open_non_tty_stdin_does_not_block_by_default() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let fx = fixture("{}");
    let stdout_path = fx.root.join("stdout.json");
    let mut child = Command::new(env!("CARGO_BIN_EXE_gptengage"))
        .current_dir(&fx.root)
        .env("HOME", &fx.home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(["dream", "--dry-run", "--output", "json", "--cli", "fixture"])
        .arg("--repo")
        .arg(&fx.repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(fs::File::create(&stdout_path).unwrap()))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Keep the write end open for the whole run: a reader would block forever.
    let _stdin_held_open = child.stdin.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("dream blocked on an open stdin for 20 s");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success());
    let v: serde_json::Value = serde_json::from_slice(&fs::read(&stdout_path).unwrap()).unwrap();
    assert_eq!(v["mode"], "dry_run");
    assert!(!fx.marker.exists());
}

#[test]
fn model_error_still_writes_out_file_then_fails() {
    let fx = fixture("{}");
    // Replace the backend with one that fails.
    let script = fx.root.join("backend.sh");
    fs::write(
        &script,
        "#!/bin/sh\ncat > /dev/null\necho boom >&2\nexit 3\n",
    )
    .unwrap();
    let out_path = fx.root.join("failed.json");
    let out = dream(&fx, &["--out", out_path.to_str().unwrap()]);
    assert!(!out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&fs::read(&out_path).unwrap()).unwrap();
    assert_eq!(v["outcome"], "model_error");
    assert_eq!(v["abstained"], true);
    assert!(v["abstain_reason"]
        .as_str()
        .unwrap()
        .starts_with("model invocation failed"));
}

#[test]
fn missing_backend_writes_model_error_out_file_and_fails() {
    let fx = fixture("{}");
    let out_path = fx.root.join("dream.json");
    // Seed a previous quiet-night result that must be replaced, not left behind.
    fs::write(&out_path, "{\"outcome\": \"dry_run\"}").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_gptengage"))
        .current_dir(&fx.root)
        .env("HOME", &fx.home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(["dream", "--output", "json", "--since", "30d"])
        .args(["--cli", "no-such-backend-xyz"])
        .arg("--repo")
        .arg(&fx.repo)
        .arg("--out")
        .arg(&out_path)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&fs::read(&out_path).unwrap()).unwrap();
    assert_eq!(v["outcome"], "model_error");
    assert_eq!(v["mode"], "live");
    assert_eq!(
        v["abstain_reason"],
        "model invocation failed: backend 'no-such-backend-xyz' not found"
    );
    assert!(!fx.marker.exists());
}

#[test]
fn same_repo_twice_reports_duplicates_on_the_second_entry() {
    let fx = fixture("{}");
    let sub = fx.repo.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let v = json_of(&dream(&fx, &["--dry-run", "--repo", sub.to_str().unwrap()]));
    let git: Vec<&serde_json::Value> = v["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["kind"] == "git")
        .collect();
    assert_eq!(git.len(), 2);
    assert_eq!(git[0]["items"], 3);
    assert_eq!(git[1]["items"], 0);
    assert_eq!(git[1]["truncated"], true);
    assert!(git[1]["note"]
        .as_str()
        .unwrap()
        .contains("3 duplicate item(s) dropped (citation id already harvested)"));
    assert_eq!(v["digest_stats"]["items_by_kind"]["git"], 3);
}
