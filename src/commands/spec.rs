//! Shared `--target`, `--spec-file`, and prompt/context loading helpers.

use std::io::Read;
use std::path::PathBuf;
use std::str::FromStr;

use crate::cli::StdinMode;
use crate::config::ConfigManager;
use crate::invokers::{AccessMode, EffortLevel};
use crate::utils::stdin::merge_piped_stdin;
use serde::{Deserialize, Serialize};

/// Canonical per-target specification accepted via `--target` or `--spec-file`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetSpec {
    pub cli: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// Versioned JSON spec accepted by `--spec-file <path|->`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunSpec {
    pub version: u32,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub prompt_file: Option<PathBuf>,
    #[serde(default)]
    pub context_files: Vec<PathBuf>,
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub targets: Vec<TargetSpec>,
    #[serde(default)]
    pub synthesizer: Option<TargetSpec>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub timeout: Option<u64>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub json_schema: Option<PathBuf>,
    #[serde(default)]
    pub rounds: Option<usize>,
    #[serde(default)]
    pub sigma: Option<f32>,
    #[serde(default)]
    pub depth: Option<u8>,
    #[serde(default)]
    pub exchanges: Option<u32>,
    #[serde(default)]
    pub write: Option<bool>,
}

/// Resolved target parameters with provenance tagging for model and effort.
#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    pub cli: String,
    pub model: Option<String>,
    pub effort: Option<EffortLevel>,
    pub provider: Option<String>,
    pub persona: Option<String>,
    pub access: AccessMode,
    pub session: Option<String>,
    pub timeout: u64,
    pub model_source: String,
    pub effort_source: String,
}

fn parse_access_mode(raw: &str) -> anyhow::Result<AccessMode> {
    match raw.trim().to_lowercase().as_str() {
        "ro" | "read-only" | "read_only" | "readonly" => Ok(AccessMode::ReadOnly),
        "rw" | "write" | "workspace-write" | "workspace_write" => Ok(AccessMode::WorkspaceWrite),
        other => anyhow::bail!(
            "Invalid access mode '{}'. Expected ro/read-only or rw/workspace-write",
            other
        ),
    }
}

/// Parse a `--target` value: bare CLI name (e.g. `codex`) or comma-separated `key=value` pairs
/// (`cli=opencode,model=opencode-go/deepseek-v4.1-flash,effort=high,persona=Reviewer,access=ro`).
pub fn parse_target_kv(input: &str) -> anyhow::Result<TargetSpec> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        anyhow::bail!("--target value cannot be empty");
    }
    if !trimmed.contains('=') {
        return Ok(TargetSpec {
            cli: trimmed.to_string(),
            ..TargetSpec::default()
        });
    }

    let mut spec = TargetSpec::default();
    for entry in trimmed.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((key, val)) = entry.split_once('=') else {
            anyhow::bail!(
                "Invalid --target entry '{}' in '{}': expected key=value",
                entry,
                input
            );
        };
        let key = key.trim().to_lowercase();
        let val = val.trim();
        if val.is_empty() {
            anyhow::bail!("Empty value for key '{}' in --target '{}'", key, input);
        }
        match key.as_str() {
            "cli" | "backend" => spec.cli = val.to_string(),
            "model" => spec.model = Some(val.to_string()),
            "effort" | "thinking" => spec.effort = Some(EffortLevel::from_str(val)?),
            "provider" => spec.provider = Some(val.to_string()),
            "persona" | "role" => spec.persona = Some(val.to_string()),
            "access" => spec.access = Some(parse_access_mode(val)?),
            "session" => spec.session = Some(val.to_string()),
            other => anyhow::bail!(
                "Unknown --target key '{}' (supported: cli, model, effort, provider, persona, access, session)",
                other
            ),
        }
    }

    if spec.cli.trim().is_empty() {
        anyhow::bail!("--target '{}' is missing required key 'cli'", input);
    }
    Ok(spec)
}

/// Load a version-1 JSON `RunSpec` from a file path or stdin (`-`).
pub fn load_spec_file(path: &str) -> anyhow::Result<RunSpec> {
    let raw = if path == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf
    } else {
        std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("Failed to read spec file '{}': {}", path, e))?
    };
    let spec: RunSpec = serde_json::from_str(&raw)
        .map_err(|e| anyhow::anyhow!("Failed to parse spec file '{}': {}", path, e))?;
    if spec.version != 1 {
        anyhow::bail!(
            "Unsupported spec version {} in '{}'; expected version 1",
            spec.version,
            path
        );
    }
    Ok(spec)
}

/// Resolve a `TargetSpec` against `ConfigManager` backend defaults with explicit CLI timeout
/// precedence (`explicit_timeout > backend_cfg.timeout > default_timeout`).
pub fn resolve_target_defaults_with_timeout(
    target: &TargetSpec,
    config: &ConfigManager,
    explicit_timeout: Option<u64>,
    default_timeout: u64,
    default_access: AccessMode,
) -> anyhow::Result<ResolvedTarget> {
    let mut resolved = resolve_target_defaults(target, config, default_timeout, default_access)?;
    if let Some(t) = explicit_timeout {
        resolved.timeout = t;
    }
    Ok(resolved)
}

/// Resolve a `TargetSpec` against `ConfigManager` backend defaults.
pub fn resolve_target_defaults(
    target: &TargetSpec,
    config: &ConfigManager,
    fallback_timeout: u64,
    default_access: AccessMode,
) -> anyhow::Result<ResolvedTarget> {
    let backend_cfg = config.backend(&target.cli);

    let (model, model_source) = if let Some(ref m) = target.model {
        (Some(m.clone()), "explicit".to_string())
    } else if let Some(m) = backend_cfg.and_then(|b| b.model.clone()) {
        (Some(m), "config_default".to_string())
    } else {
        (None, "cli_default".to_string())
    };

    let (effort, effort_source) = if let Some(e) = target.effort {
        (Some(e), "explicit".to_string())
    } else if let Some(raw_e) = backend_cfg.and_then(|b| b.effort.as_deref()) {
        (
            Some(EffortLevel::from_str(raw_e)?),
            "config_default".to_string(),
        )
    } else {
        (None, "cli_default".to_string())
    };

    let provider = target
        .provider
        .clone()
        .or_else(|| backend_cfg.and_then(|b| b.provider.clone()));

    let timeout = backend_cfg
        .and_then(|b| b.timeout)
        .unwrap_or(fallback_timeout);

    Ok(ResolvedTarget {
        cli: target.cli.clone(),
        model,
        effort,
        provider,
        persona: target.persona.clone(),
        access: target.access.unwrap_or(default_access),
        session: target.session.clone(),
        timeout,
        model_source,
        effort_source,
    })
}

/// Load prompt/topic uniformly from inline text, `--prompt-file`, piped stdin, and repeatable `--context-file`.
pub async fn resolve_prompt_input(
    inline: &str,
    prompt_file: Option<&std::path::Path>,
    context_files: &[String],
    stdin_as: StdinMode,
    read_stdin: bool,
) -> anyhow::Result<String> {
    if !inline.is_empty() && prompt_file.is_some() {
        anyhow::bail!("Provide either an inline prompt or --prompt-file, not both");
    }
    let base = if let Some(path) = prompt_file {
        tokio::fs::read_to_string(path).await.map_err(|e| {
            anyhow::anyhow!("Failed to read prompt file '{}': {}", path.display(), e)
        })?
    } else {
        inline.to_string()
    };

    let mut prompt = if read_stdin {
        merge_piped_stdin(base, stdin_as)
    } else {
        base
    };

    if !context_files.is_empty() {
        let mut prefix = String::new();
        for file in context_files {
            let content = tokio::fs::read_to_string(file)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to read context file '{}': {}", file, e))?;
            prefix.push_str(&format!("File: {}\n\n{}\n\n", file, content));
        }
        prompt = format!("{}{}", prefix, prompt);
    }

    Ok(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bare_and_kv_targets_including_colons_and_hashes() {
        let bare = parse_target_kv("codex").unwrap();
        assert_eq!(bare.cli, "codex");
        assert!(bare.model.is_none());

        let kv = parse_target_kv(
            "cli=opencode,model=opencode-go/deepseek-v4.1-flash#high,effort=high,persona=Reviewer,access=rw",
        )
        .unwrap();
        assert_eq!(kv.cli, "opencode");
        assert_eq!(
            kv.model.as_deref(),
            Some("opencode-go/deepseek-v4.1-flash#high")
        );
        assert_eq!(kv.effort, Some(EffortLevel::High));
        assert_eq!(kv.persona.as_deref(), Some("Reviewer"));
        assert_eq!(kv.access, Some(AccessMode::WorkspaceWrite));

        assert!(parse_target_kv("model=foo").is_err());
        assert!(parse_target_kv("cli=codex,unknown=1").is_err());
        assert!(parse_target_kv("cli=codex,effort=turbo").is_err());
    }

    #[test]
    fn resolves_target_defaults_with_provenance() {
        let dir = tempfile::tempdir().unwrap();
        ConfigManager::init_toml_in(dir.path(), false).unwrap();
        let cfg = ConfigManager::load_from_dir(dir.path()).unwrap();

        let target = TargetSpec {
            cli: "codex".into(),
            ..TargetSpec::default()
        };
        let resolved = resolve_target_defaults(&target, &cfg, 120, AccessMode::ReadOnly).unwrap();
        assert_eq!(resolved.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(resolved.effort, Some(EffortLevel::Low));
        assert_eq!(resolved.model_source, "config_default");
        assert_eq!(resolved.effort_source, "config_default");

        let explicit = TargetSpec {
            cli: "codex".into(),
            model: Some("other".into()),
            effort: Some(EffortLevel::High),
            ..TargetSpec::default()
        };
        let resolved = resolve_target_defaults(&explicit, &cfg, 120, AccessMode::ReadOnly).unwrap();
        assert_eq!(resolved.model_source, "explicit");
        assert_eq!(resolved.effort_source, "explicit");
    }

    #[tokio::test]
    async fn resolve_prompt_input_handles_prompt_file_and_multiple_context_files() {
        let dir = tempfile::tempdir().unwrap();
        let pf = dir.path().join("prompt.txt");
        let c1 = dir.path().join("a.txt");
        let c2 = dir.path().join("b.txt");
        tokio::fs::write(&pf, "MAIN PROMPT").await.unwrap();
        tokio::fs::write(&c1, "CTX1").await.unwrap();
        tokio::fs::write(&c2, "CTX2").await.unwrap();

        let out = resolve_prompt_input(
            "",
            Some(&pf),
            &[
                c1.to_string_lossy().into_owned(),
                c2.to_string_lossy().into_owned(),
            ],
            StdinMode::Ignore,
            false,
        )
        .await
        .unwrap();
        assert!(out.contains("CTX1"));
        assert!(out.contains("CTX2"));
        assert!(out.ends_with("MAIN PROMPT"));
        assert!(out.find("CTX1").unwrap() < out.find("CTX2").unwrap());

        assert!(
            resolve_prompt_input("inline", Some(&pf), &[], StdinMode::Ignore, false)
                .await
                .is_err()
        );
    }
}
