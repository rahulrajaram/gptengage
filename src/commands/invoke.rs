//! Invoke command - Invoke one or more CLIs with optional session support

use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::cli::StdinMode;
use crate::commands::spec::{
    load_spec_file, parse_target_kv, resolve_prompt_input, resolve_target_defaults_with_timeout,
    TargetSpec,
};
use crate::config::ConfigManager;
use crate::invokers::{
    get_invoker_with_config, AccessMode, EffortLevel, InvocationOutcome, InvocationReport,
    InvocationRequest,
};
use crate::session::{Session, SessionManager};
use serde::Serialize;

/// File extensions recognized as images for vision-capable CLIs.
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// CLIs that currently accept native image flags (or Claude `@path` once tmux transport lands).
const IMAGE_CAPABLE_CLIS: &[&str] = &["claude", "codex", "opencode"];

/// Options for invoking one or more CLI backends.
pub struct InvokeOptions {
    pub cli: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub targets: Vec<String>,
    pub spec_file: Option<String>,
    pub prompt: String,
    pub prompt_file: Option<PathBuf>,
    pub session_name: Option<String>,
    pub topic: Option<String>,
    pub context_files: Vec<String>,
    pub images: Vec<String>,
    pub json_schema: Option<PathBuf>,
    pub mode: Option<String>,
    pub timeout: Option<u64>,
    pub access_mode: AccessMode,
    pub stdin_as: StdinMode,
    pub output: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MultiInvokeReport {
    pub schema_version: u32,
    pub mode: String,
    pub succeeded: usize,
    pub failed: usize,
    pub results: Vec<InvocationReport>,
}

/// Check whether a path has an image extension we know how to pass through.
fn is_image_path(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => IMAGE_EXTENSIONS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(ext)),
        None => false,
    }
}

/// Append `@<absolute-path>` references to a prompt so Claude Code treats them as vision inputs.
fn append_image_refs(mut prompt: String, image_paths: &[PathBuf]) -> String {
    for p in image_paths {
        prompt.push_str("\n\n@");
        prompt.push_str(&p.to_string_lossy());
    }
    prompt
}

fn validate_output_format(output: &str) -> anyhow::Result<()> {
    if output != "text" && output != "json" {
        anyhow::bail!(
            "Unsupported output format '{}': expected text or json",
            output
        );
    }
    Ok(())
}

async fn validate_images(cli: &str, images: &[String]) -> anyhow::Result<Vec<PathBuf>> {
    if images.is_empty() {
        return Ok(Vec::new());
    }
    let cli_lower = cli.to_lowercase();
    if !IMAGE_CAPABLE_CLIS.contains(&cli_lower.as_str()) {
        return Err(anyhow::anyhow!(
            "Image input is not yet supported for '{}'. Currently supported: {}",
            cli,
            IMAGE_CAPABLE_CLIS.join(", ")
        ));
    }

    let mut resolved: Vec<PathBuf> = Vec::with_capacity(images.len());
    for image in images {
        let path = PathBuf::from(image);
        if !is_image_path(&path) {
            return Err(anyhow::anyhow!(
                "Not a recognized image file (expected one of {}): {}",
                IMAGE_EXTENSIONS.join(", "),
                image
            ));
        }
        let abs = tokio::fs::canonicalize(&path)
            .await
            .map_err(|e| anyhow::anyhow!("Image not found or unreadable: {} ({})", image, e))?;
        resolved.push(abs);
    }

    Ok(resolved)
}

#[cfg(test)]
async fn attach_images(cli: &str, prompt: String, images: &[String]) -> anyhow::Result<String> {
    let resolved = validate_images(cli, images).await?;
    Ok(append_image_refs(prompt, &resolved))
}

async fn load_session_state(
    session_name: Option<&str>,
    topic: Option<&str>,
) -> anyhow::Result<(Option<SessionManager>, Option<Session>)> {
    if session_name.is_none() && topic.is_none() {
        return Ok((None, None));
    }
    let manager = SessionManager::new()?;
    let session = match session_name {
        Some(name) => manager.load_session(name).await.ok(),
        None => None,
    };
    Ok((Some(manager), session))
}

async fn save_session_turn(
    manager: &SessionManager,
    existing: Option<Session>,
    cli: &str,
    session_name: Option<&str>,
    topic: Option<&str>,
    prompt: String,
    report: InvocationReport,
) -> anyhow::Result<()> {
    let Some(name) = session_name else {
        return Ok(());
    };
    let mut session = match existing {
        Some(s) => s,
        None => {
            let topic_str = topic
                .map(str::to_owned)
                .unwrap_or_else(|| prompt.split('\n').next().unwrap_or("Chat").to_string());
            manager.create_session(name.to_string(), cli.to_string(), topic_str)?
        }
    };
    manager.add_turn(&mut session, "user".to_string(), prompt);
    manager.add_invocation_turn(&mut session, report);
    manager.save_session(&session).await?;
    eprintln!("\n(Session '{}' saved)", name);
    Ok(())
}

/// Invoke one or more CLIs with a prompt, config defaults, and optional session persistence.
pub async fn run_invoke(mut options: InvokeOptions) -> anyhow::Result<()> {
    let config = ConfigManager::new()?;
    let spec = match options.spec_file.as_deref() {
        Some(path) => Some(load_spec_file(path)?),
        None => None,
    };

    // When --target (or a spec with targets) is provided and only one positional
    // was passed, clap placed it in `cli`; rebind it as the prompt text.
    let has_spec_targets = spec.as_ref().is_some_and(|s| !s.targets.is_empty());
    if options.prompt.is_empty() && (!options.targets.is_empty() || has_spec_targets) {
        if let Some(positional) = options.cli.take() {
            options.prompt = positional;
        }
    }

    if let Some(ref s) = spec {
        if options.prompt.is_empty() && options.prompt_file.is_none() {
            if let Some(ref p) = s.prompt {
                options.prompt = p.clone();
            } else if let Some(ref pf) = s.prompt_file {
                options.prompt_file = Some(pf.clone());
            }
        }
        if options.context_files.is_empty() && !s.context_files.is_empty() {
            options.context_files = s
                .context_files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
        }
        if options.images.is_empty() && !s.images.is_empty() {
            options.images = s.images.clone();
        }
        if options.json_schema.is_none() {
            options.json_schema = s.json_schema.clone();
        }
        if options.output.is_none() {
            options.output = s.output.clone();
        }
        if options.mode.is_none() {
            options.mode = s.mode.clone();
        }
        if options.timeout.is_none() {
            options.timeout = s.timeout;
        }
        if let Some(w) = s.write {
            if w {
                options.access_mode = AccessMode::WorkspaceWrite;
            }
        }
    }
    let mode = options
        .mode
        .clone()
        .or_else(|| {
            let m = config.defaults.invoke_mode.trim();
            (!m.is_empty()).then(|| m.to_string())
        })
        .unwrap_or_else(|| "oneshot".to_string());

    let output_format = options.output.clone().unwrap_or_else(|| "text".to_string());
    validate_output_format(&output_format)?;
    if mode != "oneshot" && mode != "session" {
        anyhow::bail!("Invalid --mode '{}': expected oneshot or session", mode);
    }

    let mut raw_targets: Vec<TargetSpec> = Vec::new();
    for raw in &options.targets {
        raw_targets.push(parse_target_kv(raw)?);
    }
    if raw_targets.is_empty() {
        if let Some(ref s) = spec {
            raw_targets.extend(s.targets.clone());
        }
    }
    // Reject --model/--effort alongside --target or --spec-file targets so flags are never dropped.
    if !raw_targets.is_empty() && (options.model.is_some() || options.effort.is_some()) {
        anyhow::bail!(
            "--model and --effort cannot be combined with --target or --spec-file targets; set model/effort on each target"
        );
    }
    // When --target or --spec-file supplies the backend(s), a single positional argument
    // lands in `options.cli` because clap fills positionals left-to-right; treat it as the prompt.
    if !raw_targets.is_empty() {
        if options.prompt.is_empty() && options.prompt_file.is_none() {
            if let Some(pos) = options.cli.take() {
                options.prompt = pos;
            }
        } else if let Some(extra) = options.cli.take() {
            anyhow::bail!(
                "Unexpected positional argument '{}' alongside an existing prompt/prompt_file and --target/--spec-file",
                extra
            );
        }
    }
    if raw_targets.is_empty() {
        let Some(cli) = options.cli.clone() else {
            anyhow::bail!(
                "Specify a CLI positional argument, one or more --target flags, or --spec-file"
            );
        };
        let effort = match options.effort.as_deref() {
            Some(e) => Some(EffortLevel::from_str(e)?),
            None => None,
        };
        raw_targets.push(TargetSpec {
            cli,
            model: options.model.clone(),
            effort,
            provider: None,
            persona: None,
            access: Some(options.access_mode),
            session: options.session_name.clone(),
        });
    }

    if mode == "session"
        && options.session_name.is_none()
        && raw_targets.iter().all(|t| t.session.is_none())
    {
        anyhow::bail!("--mode session requires --session <name>");
    }
    if raw_targets.len() > 1
        && (mode == "session"
            || options.session_name.is_some()
            || raw_targets.iter().any(|t| t.session.is_some()))
    {
        anyhow::bail!(
            "Session mode (--mode session / --session / target session=) is only supported for a single target"
        );
    }

    let prompt = resolve_prompt_input(
        &options.prompt,
        options.prompt_file.as_deref(),
        &options.context_files,
        options.stdin_as,
        true,
    )
    .await?;
    if prompt.is_empty() {
        return Err(anyhow::anyhow!(
            "Prompt is required. Provide as argument, --prompt-file, --spec-file, or pipe via stdin."
        ));
    }

    // Single-target path preserves legacy InvocationReport JSON shape and session replay.
    if raw_targets.len() == 1 {
        let resolved = resolve_target_defaults_with_timeout(
            &raw_targets[0],
            &config,
            options.timeout,
            config.defaults.timeout,
            options.access_mode,
        )?;
        let session_name = resolved
            .session
            .as_deref()
            .or(options.session_name.as_deref());
        let (session_manager, session) =
            load_session_state(session_name, options.topic.as_deref()).await?;

        let image_paths = validate_images(&resolved.cli, &options.images).await?;
        let base_prompt = match resolved.persona.as_deref() {
            Some(p) if !p.trim().is_empty() => format!("You are acting as: {p}\n\n{prompt}"),
            _ => prompt.clone(),
        };
        let target_prompt =
            if resolved.cli.eq_ignore_ascii_case("claude") && !image_paths.is_empty() {
                append_image_refs(base_prompt, &image_paths)
            } else {
                base_prompt
            };
        let native_images: &[PathBuf] = if resolved.cli.eq_ignore_ascii_case("claude") {
            &[]
        } else {
            &image_paths
        };

        let full_prompt = match (&session_manager, &session) {
            (Some(manager), Some(s)) => manager.build_prompt_with_history(s, &target_prompt),
            _ => target_prompt.clone(),
        };

        let invoker = get_invoker_with_config(&resolved.cli, &config).ok_or_else(|| {
            anyhow::anyhow!(
                "Unknown CLI: '{}'. Use a built-in CLI (claude, codex, agy, opencode, pi) or an installed plugin.",
                resolved.cli
            )
        })?;

        let cli_display = match (&resolved.model, resolved.effort) {
            (Some(m), Some(e)) => format!("{}:{}@{}", resolved.cli, m, e),
            (Some(m), None) => format!("{}:{}", resolved.cli, m),
            (None, Some(e)) => format!("{}@{}", resolved.cli, e),
            (None, None) => resolved.cli.clone(),
        };
        eprintln!("Invoking {}...", cli_display);

        let req = InvocationRequest {
            prompt: &full_prompt,
            timeout: resolved.timeout,
            access_mode: resolved.access,
            model: resolved.model.as_deref(),
            effort: resolved.effort,
            provider: resolved.provider.as_deref(),
            images: native_images,
            json_schema: options.json_schema.as_deref(),
            model_source: Some(&resolved.model_source),
            effort_source: Some(&resolved.effort_source),
        };
        let report = invoker.invoke_request(&req).await;

        if output_format == "json" {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else if report.is_success() {
            println!("{}", report.stdout);
        }

        if let Some(ref manager) = session_manager {
            save_session_turn(
                manager,
                session,
                &resolved.cli,
                session_name,
                options.topic.as_deref(),
                prompt.clone(),
                report.clone(),
            )
            .await?;
        }

        return report.into_text().map(|_| ());
    }

    // Multi-target concurrent fan-out: always returns completed results even if one fails.
    let mut resolved_targets = Vec::with_capacity(raw_targets.len());
    for target in &raw_targets {
        resolved_targets.push(resolve_target_defaults_with_timeout(
            target,
            &config,
            options.timeout,
            config.defaults.timeout,
            options.access_mode,
        )?);
    }

    let images = options.images.clone();
    let json_schema = options.json_schema.clone();
    let tasks: Vec<_> = resolved_targets
        .into_iter()
        .map(|resolved| {
            let cfg = config.clone();
            let base_prompt = prompt.clone();
            let images = images.clone();
            let schema = json_schema.clone();
            tokio::spawn(async move {
                let image_paths = match validate_images(&resolved.cli, &images).await {
                    Ok(paths) => paths,
                    Err(err) => {
                        return InvocationReport {
                            outcome: InvocationOutcome::Rejected,
                            diagnostic: Some(err.to_string()),
                            ..InvocationReport::unknown(
                                &resolved.cli,
                                resolved.model.as_deref(),
                                resolved.access,
                            )
                        };
                    }
                };
                let base_prompt = match resolved.persona.as_deref() {
                    Some(p) if !p.trim().is_empty() => {
                        format!("You are acting as: {p}\n\n{base_prompt}")
                    }
                    _ => base_prompt,
                };
                let target_prompt =
                    if resolved.cli.eq_ignore_ascii_case("claude") && !image_paths.is_empty() {
                        append_image_refs(base_prompt, &image_paths)
                    } else {
                        base_prompt
                    };
                let native_images: &[PathBuf] = if resolved.cli.eq_ignore_ascii_case("claude") {
                    &[]
                } else {
                    &image_paths
                };
                let Some(invoker) = get_invoker_with_config(&resolved.cli, &cfg) else {
                    return InvocationReport {
                        outcome: InvocationOutcome::Rejected,
                        diagnostic: Some(format!(
                            "Unknown CLI '{}'. Use claude, codex, agy, opencode, pi, or an installed plugin.",
                            resolved.cli
                        )),
                        ..InvocationReport::unknown(
                            &resolved.cli,
                            resolved.model.as_deref(),
                            resolved.access,
                        )
                    };
                };
                let req = InvocationRequest {
                    prompt: &target_prompt,
                    timeout: resolved.timeout,
                    access_mode: resolved.access,
                    model: resolved.model.as_deref(),
                    effort: resolved.effort,
                    provider: resolved.provider.as_deref(),
                    images: native_images,
                    json_schema: schema.as_deref(),
                    model_source: Some(&resolved.model_source),
                    effort_source: Some(&resolved.effort_source),
                };
                invoker.invoke_request(&req).await
            })
        })
        .collect();

    let joined = futures::future::join_all(tasks).await;
    let mut results = Vec::with_capacity(joined.len());
    for (idx, item) in joined.into_iter().enumerate() {
        match item {
            Ok(report) => results.push(report),
            Err(err) => {
                let cli = raw_targets
                    .get(idx)
                    .map(|t| t.cli.as_str())
                    .unwrap_or("unknown");
                let target_access = raw_targets
                    .get(idx)
                    .and_then(|t| t.access)
                    .unwrap_or(options.access_mode);
                results.push(InvocationReport {
                    outcome: InvocationOutcome::Failed,
                    diagnostic: Some(format!("Invocation task panicked: {err}")),
                    ..InvocationReport::unknown(cli, None, target_access)
                });
            }
        }
    }

    let succeeded = results.iter().filter(|r| r.is_success()).count();
    let failed = results.len() - succeeded;

    if output_format == "json" {
        let multi = MultiInvokeReport {
            schema_version: 2,
            mode,
            succeeded,
            failed,
            results,
        };
        println!("{}", serde_json::to_string_pretty(&multi)?);
    } else {
        for r in &results {
            let model_label = r
                .effective_model
                .as_deref()
                .or(r.requested_model.as_deref())
                .unwrap_or("default");
            println!("=== {} ({}) [{:?}] ===", r.backend, model_label, r.outcome);
            if r.is_success() {
                println!("{}", r.stdout);
            } else {
                println!(
                    "ERROR: {}",
                    r.diagnostic.as_deref().unwrap_or("invocation failed")
                );
            }
            println!();
        }
    }

    if failed > 0 {
        anyhow::bail!("{failed} of {} target(s) failed", succeeded + failed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_image_path_accepts_common_extensions() {
        for ext in ["png", "PNG", "jpg", "Jpeg", "gif", "webp", "bmp"] {
            let p = PathBuf::from(format!("/tmp/x.{ext}"));
            assert!(is_image_path(&p), "should accept .{ext}");
        }
    }

    #[test]
    fn is_image_path_rejects_non_images() {
        for name in ["doc.pdf", "notes.txt", "code.rs", "no-extension", "dir/"] {
            let p = PathBuf::from(name);
            assert!(!is_image_path(&p), "should reject {name}");
        }
    }

    #[test]
    fn append_image_refs_noop_when_empty() {
        let out = append_image_refs("hello".into(), &[]);
        assert_eq!(out, "hello");
    }

    #[test]
    fn append_image_refs_appends_absolute_refs() {
        let paths = vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.jpg")];
        let out = append_image_refs("review:".into(), &paths);
        assert_eq!(out, "review:\n\n@/tmp/a.png\n\n@/tmp/b.jpg");
    }

    #[test]
    fn validate_output_format_accepts_text_and_json_only() {
        assert!(validate_output_format("text").is_ok());
        assert!(validate_output_format("json").is_ok());
        let err = validate_output_format("yaml").unwrap_err().to_string();
        assert!(err.contains("Unsupported output format 'yaml'"));
    }

    #[tokio::test]
    async fn attach_images_checks_cli_then_extension_before_canonicalize() {
        let cli_err = attach_images(
            "pi",
            "prompt".into(),
            &["/nonexistent/file.txt".to_string()],
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(cli_err.contains("not yet supported for 'pi'"));

        let ext_err = attach_images(
            "claude",
            "prompt".into(),
            &["/nonexistent/file.txt".to_string()],
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(ext_err.contains("Not a recognized image file"));

        let missing_err = attach_images(
            "claude",
            "prompt".into(),
            &["/nonexistent/file.png".to_string()],
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(missing_err.contains("Image not found or unreadable"));
    }

    #[tokio::test]
    async fn attach_images_canonicalizes_existing_image() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("shot.png");
        tokio::fs::write(&img, b"png").await.unwrap();
        let expected = tokio::fs::canonicalize(&img).await.unwrap();

        let out = attach_images("claude", "review:".into(), &[img.to_string_lossy().into()])
            .await
            .unwrap();
        assert_eq!(out, format!("review:\n\n@{}", expected.to_string_lossy()));
    }
}
