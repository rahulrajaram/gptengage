//! Dream command - harvest recent activity into a cited digest and ask one model for ideas.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::time::now as utc_now;

use crate::cli::StdinMode;
use crate::commands::spec::{
    load_spec_file, parse_target_kv, resolve_target_defaults, ResolvedTarget, TargetSpec,
};
use crate::config::ConfigManager;
use crate::invokers::{get_invoker_with_config, AccessMode, EffortLevel, InvocationRequest};
use crate::orchestrator::dream::{
    assemble_result, build_digest, draft_for, dry_run_outcome, harvest, is_git_repo,
    model_error_outcome, parse_since, preflight, render_dream_prompt, render_text,
    response_excerpt, safe_file_component, skipped_outcome, stabilize_against,
    validate_dream_response, DreamMode, DreamParams, DreamResult, DreamWindow, HarvestConfig,
    HarvestLimits, PromptInput, RunMeta,
};
use crate::utils::stdin::merge_piped_stdin;

/// Options for the dream command
pub struct DreamOptions {
    pub dry_run: bool,
    pub repos: Vec<PathBuf>,
    pub since: String,
    pub friction_graph: Option<PathBuf>,
    pub haake_file: Option<PathBuf>,
    pub archive_dir: Option<PathBuf>,
    pub drafts_dir: Option<PathBuf>,
    pub context_files: Vec<String>,
    pub prompt_file: Option<PathBuf>,
    pub spec_file: Option<String>,
    pub targets: Vec<String>,
    pub cli: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Explicit `--timeout` (or spec `timeout`); `None` defers to config, then 300 s.
    pub timeout: Option<u64>,
    pub output: String,
    pub max_ideas: usize,
    pub novelty_floor: f32,
    pub min_signal: usize,
    pub out: Option<PathBuf>,
    pub stdin_as: StdinMode,
}

fn validate_dream_options(opts: &DreamOptions) -> anyhow::Result<()> {
    if !opts.novelty_floor.is_finite() || !(0.0..=1.0).contains(&opts.novelty_floor) {
        anyhow::bail!(
            "Invalid --novelty-floor {}: must be between 0.0 and 1.0",
            opts.novelty_floor
        );
    }
    if opts.max_ideas == 0 {
        anyhow::bail!("Invalid --max-ideas 0: must be at least 1");
    }
    if !matches!(opts.output.as_str(), "text" | "json") {
        anyhow::bail!("Invalid --output '{}': expected text or json", opts.output);
    }
    if opts.targets.len() > 1 {
        anyhow::bail!("dream calls exactly one backend; pass at most one --target");
    }
    Ok(())
}

/// Merge `--spec-file` values into options that were not set on the command line.
fn apply_spec(
    mut opts: DreamOptions,
) -> anyhow::Result<(DreamOptions, Option<TargetSpec>, Option<String>)> {
    let Some(ref path) = opts.spec_file else {
        return Ok((opts, None, None));
    };
    let spec = load_spec_file(path)?;
    let inline = if opts.prompt_file.is_none() {
        match (spec.prompt, spec.prompt_file) {
            (Some(p), _) => Some(p),
            (None, Some(pf)) => {
                opts.prompt_file = Some(pf);
                None
            }
            (None, None) => None,
        }
    } else {
        None
    };
    if opts.context_files.is_empty() {
        opts.context_files = spec
            .context_files
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
    }
    if opts.timeout.is_none() {
        opts.timeout = spec.timeout;
    }
    if let Some(out) = spec.output {
        if opts.output == "text" {
            opts.output = out;
        }
    }
    Ok((opts, spec.targets.into_iter().next(), inline))
}

fn select_target(
    opts: &DreamOptions,
    spec_target: Option<TargetSpec>,
) -> anyhow::Result<TargetSpec> {
    let effort = opts
        .effort
        .as_deref()
        .map(EffortLevel::from_str)
        .transpose()?;
    let target = match (opts.targets.first(), spec_target) {
        (Some(raw), _) => {
            let parsed = parse_target_kv(raw)?;
            TargetSpec {
                model: opts.model.clone().or(parsed.model),
                effort: effort.or(parsed.effort),
                ..parsed
            }
        }
        (None, Some(t)) => TargetSpec {
            model: opts.model.clone().or(t.model.clone()),
            effort: effort.or(t.effort),
            ..t
        },
        (None, None) => TargetSpec {
            cli: opts.cli.clone(),
            model: opts.model.clone(),
            effort,
            ..TargetSpec::default()
        },
    };
    if target.access == Some(AccessMode::WorkspaceWrite) {
        anyhow::bail!("dream runs read-only; access=rw is not allowed");
    }
    Ok(target)
}

fn default_repos(explicit: Vec<PathBuf>) -> Vec<PathBuf> {
    if !explicit.is_empty() {
        return explicit;
    }
    std::env::current_dir()
        .ok()
        .filter(|cwd| is_git_repo(cwd))
        .into_iter()
        .collect()
}

const PREVIOUS_RESULT_CAP: u64 = 16 * 1024 * 1024;

fn read_previous(path: &Path) -> Option<DreamResult> {
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(PREVIOUS_RESULT_CAP + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > PREVIOUS_RESULT_CAP {
        return None;
    }
    serde_json::from_slice(&buf).ok()
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const TEMP_ATTEMPTS: u32 = 8;

fn unique_temp_name(base: &str, _attempt: u32) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        ".{base}.{}.{nanos}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Write `contents` to `path` atomically. The temporary file is created exclusively
/// (`create_new`) in the destination directory under a unique name, so it never follows
/// or truncates an existing path, and is then renamed over the destination.
fn write_atomic(path: &Path, contents: &str) -> anyhow::Result<()> {
    write_atomic_with(path, contents, unique_temp_name)
}

/// [`write_atomic`] with an injectable temp-name function (for collision tests).
/// Only a temp file this call created is ever removed; a colliding existing path is left
/// alone and the next name is tried, up to [`TEMP_ATTEMPTS`] times.
fn write_atomic_with(
    path: &Path,
    contents: &str,
    temp_name: impl Fn(&str, u32) -> String,
) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let base = path
        .file_name()
        .map(|n| safe_file_component(&n.to_string_lossy()))
        .unwrap_or_else(|| "out".to_string());
    let fail = |e: std::io::Error| anyhow::anyhow!("Failed to write '{}': {}", path.display(), e);
    for attempt in 0..TEMP_ATTEMPTS {
        let tmp = parent.join(safe_file_component(&temp_name(&base, attempt)));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // Not created by us: never remove it.
            Err(e) => return Err(fail(e)),
        };
        // From here on the temp file is ours, so cleanup on failure is safe.
        let result = file
            .write_all(contents.as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| std::fs::rename(&tmp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        return result.map_err(fail);
    }
    anyhow::bail!(
        "Failed to write '{}': no unused temporary name after {TEMP_ATTEMPTS} attempts",
        path.display()
    )
}

/// Cap on an operator prompt file read by `dream`.
const PROMPT_FILE_CAP: usize = 256 * 1024;

/// Read at most `cap` bytes of a text file; returns the text and whether it was longer.
fn read_capped_text(path: &Path, cap: usize) -> anyhow::Result<(String, bool)> {
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(cap as u64 + 1).read_to_end(&mut buf))
        .map_err(|e| anyhow::anyhow!("Failed to read prompt file '{}': {}", path.display(), e))?;
    let truncated = buf.len() > cap;
    buf.truncate(cap);
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

/// Resolve the focus prompt from spec inline text or a capped `--prompt-file` read, then
/// merge piped stdin only when `--stdin-as` asks for it.
fn resolve_dream_prompt(
    inline: Option<&str>,
    prompt_file: Option<&Path>,
    stdin_as: StdinMode,
) -> anyhow::Result<Option<PromptInput>> {
    let (origin, base, truncated) = match (inline, prompt_file) {
        (Some(_), Some(_)) => {
            anyhow::bail!("Provide either an inline prompt or --prompt-file, not both")
        }
        (None, Some(path)) => {
            let (text, truncated) = read_capped_text(path, PROMPT_FILE_CAP)?;
            (path.display().to_string(), text, truncated)
        }
        (Some(text), None) => ("inline".to_string(), text.to_string(), false),
        (None, None) => ("stdin".to_string(), String::new(), false),
    };
    // Never touch stdin unless asked: an inherited, open, non-TTY stdin would block forever.
    let text = if matches!(stdin_as, StdinMode::Ignore) {
        base
    } else {
        merge_piped_stdin(base, stdin_as)
    };
    Ok((!text.trim().is_empty()).then_some(PromptInput {
        origin,
        text,
        truncated,
    }))
}

fn write_result(path: &Path, result: DreamResult) -> anyhow::Result<DreamResult> {
    let stable = stabilize_against(read_previous(path).as_ref(), result);
    write_atomic(
        path,
        &format!("{}\n", serde_json::to_string_pretty(&stable)?),
    )?;
    Ok(stable)
}

/// Default model-call timeout when neither `--timeout` nor `[backends.<cli>].timeout` is set.
const DEFAULT_DREAM_TIMEOUT: u64 = 300;

/// Timeout precedence: explicit `--timeout` (or spec `timeout`), then
/// `[backends.<cli>].timeout` from config.toml, then [`DEFAULT_DREAM_TIMEOUT`].
/// `resolved` must come from `resolve_target_defaults(.., DEFAULT_DREAM_TIMEOUT, ..)`.
fn effective_timeout(explicit: Option<u64>, resolved: &ResolvedTarget) -> u64 {
    explicit.unwrap_or(resolved.timeout)
}

/// Make the single read-only model call. A missing or unavailable backend is an error of
/// the same kind as a failed invocation, so the caller records it as `model_error`.
async fn call_backend(
    resolved: &ResolvedTarget,
    config: &ConfigManager,
    prompt: &str,
    timeout: u64,
) -> anyhow::Result<String> {
    let invoker = get_invoker_with_config(&resolved.cli, config)
        .ok_or_else(|| anyhow::anyhow!("backend '{}' not found", resolved.cli))?;
    if !invoker.is_available() {
        anyhow::bail!("backend '{}' is not available", resolved.cli);
    }
    let req = InvocationRequest {
        prompt,
        timeout,
        access_mode: AccessMode::ReadOnly,
        model: resolved.model.as_deref(),
        effort: resolved.effort,
        provider: resolved.provider.as_deref(),
        images: &[],
        json_schema: None,
        model_source: Some(&resolved.model_source),
        effort_source: Some(&resolved.effort_source),
    };
    invoker.invoke_request(&req).await.into_text()
}

/// Run the dream command
pub async fn run_dream(opts: DreamOptions) -> anyhow::Result<()> {
    validate_dream_options(&opts)?;
    let (opts, spec_target, spec_inline) = apply_spec(opts)?;
    validate_dream_options(&opts)?;
    let target = select_target(&opts, spec_target)?;
    let config = ConfigManager::new()?;
    let resolved = resolve_target_defaults(
        &target,
        &config,
        DEFAULT_DREAM_TIMEOUT,
        AccessMode::ReadOnly,
    )?;
    let timeout = effective_timeout(opts.timeout, &resolved);

    let now = utc_now();
    let since = parse_since(&opts.since, now).map_err(|e| anyhow::anyhow!(e))?;

    let prompt = resolve_dream_prompt(
        spec_inline.as_deref(),
        opts.prompt_file.as_deref(),
        opts.stdin_as,
    )?;

    let limits = HarvestLimits::default();
    let cfg = HarvestConfig {
        repos: default_repos(opts.repos.clone()),
        since,
        friction_graph: opts.friction_graph.clone(),
        haake_file: opts.haake_file.clone(),
        archive_dir: opts.archive_dir.clone(),
        context_files: opts.context_files.iter().map(PathBuf::from).collect(),
        prompt,
        limits,
    };
    let params = DreamParams {
        max_ideas: opts.max_ideas,
        novelty_floor: opts.novelty_floor,
        min_signal: opts.min_signal,
    };

    eprintln!("Harvesting since {} ...", crate::time::to_rfc3339(since));
    let digest = build_digest(harvest(&cfg, now), &limits);
    let pre = preflight(&digest, &params);
    let rendered = render_dream_prompt(&digest, &params);
    let window = DreamWindow { since, until: now };
    let meta = |mode| RunMeta {
        generated_at: now,
        mode,
        cli: resolved.cli.clone(),
        model: resolved.model.clone(),
        effort: resolved.effort.map(|e| e.to_string()),
        window,
    };

    let result = if opts.dry_run {
        eprintln!("Dry run: no model will be called.");
        assemble_result(
            meta(DreamMode::DryRun),
            &digest,
            &params,
            pre.clone(),
            dry_run_outcome(&digest),
            Some(rendered),
            None,
        )
    } else if !pre.sufficient {
        eprintln!(
            "Skipping the model call: {}",
            pre.reason.as_deref().unwrap_or("insufficient signal")
        );
        let outcome = skipped_outcome(&pre);
        assemble_result(
            meta(DreamMode::LiveSkipped),
            &digest,
            &params,
            pre,
            outcome,
            None,
            None,
        )
    } else {
        eprintln!(
            "Dreaming with {} over {} digest item(s) ...",
            resolved.cli,
            digest.items.len()
        );
        match call_backend(&resolved, &config, &rendered, timeout).await {
            Ok(raw) => {
                let outcome = validate_dream_response(&raw, &digest, &params);
                assemble_result(
                    meta(DreamMode::Live),
                    &digest,
                    &params,
                    pre,
                    outcome,
                    None,
                    Some(response_excerpt(&raw)),
                )
            }
            Err(e) => {
                let outcome = model_error_outcome(&e.to_string());
                let failed = assemble_result(
                    meta(DreamMode::Live),
                    &digest,
                    &params,
                    pre,
                    outcome,
                    None,
                    None,
                );
                if let Some(ref path) = opts.out {
                    write_result(path, failed)?;
                }
                return Err(e);
            }
        }
    };

    if let Some(ref dir) = opts.drafts_dir {
        if result.mode == DreamMode::Live {
            let drafts: Vec<_> = result
                .ideas
                .iter()
                .filter_map(|idea| draft_for(idea, &digest, result.generated_at))
                .collect();
            for draft in &drafts {
                let name = safe_file_component(&format!("{}.json", draft.dream.draft_id));
                write_atomic(&dir.join(name), &serde_json::to_string_pretty(draft)?)?;
            }
            eprintln!(
                "Wrote {} proposal draft(s) to {}",
                drafts.len(),
                dir.display()
            );
        }
    }

    let result = match opts.out {
        Some(ref path) => write_result(path, result)?,
        None => result,
    };

    match opts.output.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&result)?),
        _ => print!("{}", render_text(&result)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_opts() -> DreamOptions {
        DreamOptions {
            dry_run: true,
            repos: vec![],
            since: "7d".into(),
            friction_graph: None,
            haake_file: None,
            archive_dir: None,
            drafts_dir: None,
            context_files: vec![],
            prompt_file: None,
            spec_file: None,
            targets: vec![],
            cli: "codex".into(),
            model: None,
            effort: None,
            timeout: None,
            output: "text".into(),
            max_ideas: 5,
            novelty_floor: 0.35,
            min_signal: 3,
            out: None,
            stdin_as: StdinMode::Ignore,
        }
    }

    #[test]
    fn validates_floor_max_ideas_output_and_target_count() {
        assert!(validate_dream_options(&base_opts()).is_ok());
        for floor in [-0.1, 1.5, f32::NAN] {
            let o = DreamOptions {
                novelty_floor: floor,
                ..base_opts()
            };
            assert!(validate_dream_options(&o).is_err());
        }
        let o = DreamOptions {
            max_ideas: 0,
            ..base_opts()
        };
        assert!(validate_dream_options(&o).is_err());
        let o = DreamOptions {
            output: "yaml".into(),
            ..base_opts()
        };
        assert!(validate_dream_options(&o).is_err());
        let o = DreamOptions {
            targets: vec!["codex".into(), "pi".into()],
            ..base_opts()
        };
        assert!(validate_dream_options(&o).is_err());
    }

    #[test]
    fn target_selection_prefers_explicit_target_and_refuses_write_access() {
        let o = DreamOptions {
            targets: vec!["cli=pi,model=m1".into()],
            ..base_opts()
        };
        let t = select_target(&o, None).unwrap();
        assert_eq!((t.cli.as_str(), t.model.as_deref()), ("pi", Some("m1")));

        let o = DreamOptions {
            model: Some("override".into()),
            ..base_opts()
        };
        let spec_target = TargetSpec {
            cli: "opencode".into(),
            model: Some("from-spec".into()),
            ..TargetSpec::default()
        };
        let t = select_target(&o, Some(spec_target)).unwrap();
        assert_eq!(
            (t.cli.as_str(), t.model.as_deref()),
            ("opencode", Some("override"))
        );

        let t = select_target(&base_opts(), None).unwrap();
        assert_eq!(t.cli, "codex");

        let o = DreamOptions {
            targets: vec!["cli=codex,access=rw".into()],
            ..base_opts()
        };
        assert!(select_target(&o, None).is_err());
    }
}

#[cfg(test)]
mod write_tests {
    use super::*;

    #[test]
    fn write_atomic_replaces_target_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.json");
        write_atomic(&target, "one").unwrap();
        write_atomic(&target, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "two");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("out.json")]);
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_never_follows_a_planted_predictable_temp_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, "keep me").unwrap();
        // The old implementation wrote through `out.json.tmp`; plant a symlink there.
        std::os::unix::fs::symlink(&victim, dir.path().join("out.json.tmp")).unwrap();
        write_atomic(&dir.path().join("out.json"), "new").unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.json")).unwrap(),
            "new"
        );
    }
}

#[cfg(test)]
mod v5_tests {
    use super::*;

    #[test]
    fn colliding_temp_name_is_skipped_and_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let planted = dir.path().join("collide.tmp");
        std::fs::write(&planted, "someone else's file").unwrap();
        let target = dir.path().join("out.json");
        // First attempt collides with the planted file, second is free.
        let names = |_: &str, attempt: u32| {
            if attempt == 0 {
                "collide.tmp".to_string()
            } else {
                format!("free-{attempt}.tmp")
            }
        };
        write_atomic_with(&target, "data", names).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "data");
        assert_eq!(
            std::fs::read_to_string(&planted).unwrap(),
            "someone else's file"
        );

        // Every attempt collides: the write fails and the planted file still survives.
        let err = write_atomic_with(&target, "other", |_: &str, _| "collide.tmp".to_string())
            .unwrap_err();
        assert!(err.to_string().contains("no unused temporary name"));
        assert_eq!(
            std::fs::read_to_string(&planted).unwrap(),
            "someone else's file"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "data");
    }

    #[cfg(unix)]
    #[test]
    fn non_collision_create_errors_do_not_remove_the_path() {
        let dir = tempfile::tempdir().unwrap();
        // A dangling symlink at the temp name: create_new refuses it (AlreadyExists on
        // Linux), and it must not be unlinked.
        let link = dir.path().join("link.tmp");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &link).unwrap();
        let target = dir.path().join("out.json");
        let _ = write_atomic_with(&target, "x", |_: &str, _| "link.tmp".to_string());
        assert!(
            std::fs::symlink_metadata(&link).is_ok(),
            "planted link survives"
        );
        assert!(!dir.path().join("nowhere").exists(), "never followed");
    }

    #[test]
    fn prompt_file_read_is_capped_and_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("prompt.txt");
        std::fs::write(&f, "z".repeat(50)).unwrap();
        let (text, truncated) = read_capped_text(&f, 20).unwrap();
        assert_eq!((text.len(), truncated), (20, true));
        let (text, truncated) = read_capped_text(&f, 50).unwrap();
        assert_eq!((text.len(), truncated), (50, false));

        let p = resolve_dream_prompt(None, Some(&f), StdinMode::Ignore)
            .unwrap()
            .unwrap();
        assert!(!p.truncated);
        assert_eq!(p.origin, f.display().to_string());
        assert!(resolve_dream_prompt(Some("x"), Some(&f), StdinMode::Ignore).is_err());
        assert!(resolve_dream_prompt(None, None, StdinMode::Ignore)
            .unwrap()
            .is_none());
    }
}

#[cfg(test)]
mod v6_tests {
    use super::*;

    fn config_with(toml: &str) -> ConfigManager {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), toml).unwrap();
        ConfigManager::load_from_dir(dir.path()).unwrap()
    }

    fn resolved(cli: &str, config: &ConfigManager) -> ResolvedTarget {
        let target = TargetSpec {
            cli: cli.into(),
            ..TargetSpec::default()
        };
        resolve_target_defaults(&target, config, DEFAULT_DREAM_TIMEOUT, AccessMode::ReadOnly)
            .unwrap()
    }

    #[test]
    fn timeout_prefers_explicit_then_backend_config_then_default() {
        let cfg = config_with("[backends.codex]\ntimeout = 77\n");
        let codex = resolved("codex", &cfg);
        assert_eq!(
            effective_timeout(None, &codex),
            77,
            "config.toml backend timeout"
        );
        assert_eq!(effective_timeout(Some(5), &codex), 5, "explicit flag wins");
        let other = resolved("pi", &cfg);
        assert_eq!(effective_timeout(None, &other), DEFAULT_DREAM_TIMEOUT);
    }

    #[test]
    fn spec_timeout_only_fills_an_unset_flag() {
        let dir = tempfile::tempdir().unwrap();
        let spec = dir.path().join("spec.json");
        std::fs::write(&spec, r#"{"version": 1, "timeout": 42}"#).unwrap();
        let spec_path = spec.to_string_lossy().into_owned();
        let base = || DreamOptions {
            dry_run: true,
            repos: vec![],
            since: "7d".into(),
            friction_graph: None,
            haake_file: None,
            archive_dir: None,
            drafts_dir: None,
            context_files: vec![],
            prompt_file: None,
            spec_file: Some(spec_path.clone()),
            targets: vec![],
            cli: "codex".into(),
            model: None,
            effort: None,
            timeout: None,
            output: "text".into(),
            max_ideas: 5,
            novelty_floor: 0.35,
            min_signal: 3,
            out: None,
            stdin_as: StdinMode::Ignore,
        };
        let (from_spec, _, _) = apply_spec(base()).unwrap();
        assert_eq!(from_spec.timeout, Some(42));
        let (explicit, _, _) = apply_spec(DreamOptions {
            timeout: Some(9),
            ..base()
        })
        .unwrap();
        assert_eq!(explicit.timeout, Some(9));
    }
}
