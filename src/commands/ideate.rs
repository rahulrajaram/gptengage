//! Ideate command - Generate divergent idea trees from a seed

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::str::FromStr;

use crate::cli::StdinMode;
use crate::commands::spec::{load_spec_file, resolve_prompt_input};
use crate::config::ConfigManager;
use crate::invokers::{AccessMode, EffortLevel};
use crate::orchestrator::ideation::{
    expand_leaves_with_options, generate_l1_with_options, generate_l2_with_options, validate_sigma,
    ExpandSpec, IdeationError, IdeationResult,
};
use crate::utils::colors::ColorMode;
use crate::utils::pager::run_pager;
use crate::utils::tree_renderer::render_idea_tree;

/// Options for the ideate command
pub struct IdeateOptions {
    pub seed: String,
    pub prompt_file: Option<PathBuf>,
    pub context_files: Vec<String>,
    pub spec_file: Option<String>,
    pub sigma: Option<f32>,
    pub select: bool,
    pub depth: Option<u8>,
    pub cli: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub output: String,
    pub timeout: Option<u64>,
    pub access_mode: AccessMode,
    pub color: String,
    pub pager: bool,
    pub force: bool,
    pub stdin_as: StdinMode,
}

fn validate_ideate_options(opts: &IdeateOptions) -> anyhow::Result<()> {
    let sigma = opts.sigma.unwrap_or(1.0);
    let depth = opts.depth.unwrap_or(2);
    validate_sigma(sigma, opts.force)?;

    if depth == 0 {
        return Err(anyhow::anyhow!("Invalid depth: 0. Must be at least 1."));
    }
    if depth > 5 && !opts.force {
        return Err(anyhow::anyhow!(
            "Depth {} exceeds the safety limit of 5 (3^{} = {} LLM invocations). \
             Pass --force to proceed anyway.",
            depth,
            depth,
            3u64.pow(depth as u32),
        ));
    }

    if opts.seed.trim().is_empty() {
        return Err(anyhow::anyhow!("Seed idea cannot be empty."));
    }

    Ok(())
}

fn render_ideate_output(result: &IdeationResult, opts: &IdeateOptions) -> anyhow::Result<()> {
    match opts.output.as_str() {
        "json" => {
            let json = serde_json::to_string_pretty(result)?;
            println!("{}", json);
        }
        _ => {
            let color_mode = ColorMode::from_flag(&opts.color);
            if opts.pager {
                let mut buf = Vec::new();
                render_idea_tree(result, color_mode, &mut buf)?;
                let content = String::from_utf8_lossy(&buf).into_owned();
                run_pager(&content)?;
            } else {
                let mut stderr = io::stderr().lock();
                eprintln!();
                render_idea_tree(result, color_mode, &mut stderr)?;
            }
        }
    }
    Ok(())
}

/// Run the ideate command
pub async fn run_ideate(mut opts: IdeateOptions) -> anyhow::Result<()> {
    if let Some(ref spec_path) = opts.spec_file {
        let spec = load_spec_file(spec_path)?;
        if opts.seed.is_empty() && opts.prompt_file.is_none() {
            if let Some(p) = spec.prompt {
                opts.seed = p;
            } else if let Some(pf) = spec.prompt_file {
                opts.prompt_file = Some(pf);
            }
        }
        if opts.context_files.is_empty() && !spec.context_files.is_empty() {
            opts.context_files = spec
                .context_files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
        }
        if opts.sigma.is_none() {
            opts.sigma = spec.sigma;
        }
        if opts.depth.is_none() {
            opts.depth = spec.depth;
        }
        if opts.timeout.is_none() {
            opts.timeout = spec.timeout;
        }
        if let Some(out) = spec.output {
            if opts.output == "text" {
                opts.output = out;
            }
        }
        if let Some(target) = spec.targets.first() {
            if opts.cli.is_none() {
                opts.cli = Some(target.cli.clone());
            }
            if opts.model.is_none() {
                opts.model = target.model.clone();
            }
            if opts.effort.is_none() {
                opts.effort = target.effort.map(|e| e.to_string());
            }
        }
    }
    let cli = opts.cli.clone().unwrap_or_else(|| "codex".to_string());

    let config = ConfigManager::new()?;
    opts.seed = resolve_prompt_input(
        &opts.seed,
        opts.prompt_file.as_deref(),
        &opts.context_files,
        opts.stdin_as,
        !opts.select,
    )
    .await?;

    validate_ideate_options(&opts)?;
    let sigma = opts.sigma.unwrap_or(1.0);
    let depth = opts.depth.unwrap_or(2);
    let timeout = opts.timeout.unwrap_or(config.defaults.timeout);
    let effort = match opts.effort.as_deref() {
        Some(e) => Some(EffortLevel::from_str(e)?),
        None => None,
    };

    let quiet = opts.pager;

    if !quiet {
        eprintln!("Generating ideas from seed...");
        eprintln!("  Seed: \"{}\"", opts.seed);
        eprintln!("  Sigma: {} | CLI: {} | Depth: {}", sigma, cli, depth);
        eprintln!();
        eprintln!("Level 1: Generating 3 divergent ideas...");
    }
    let mut l1_ideas = generate_l1_with_options(
        &opts.seed,
        sigma,
        &cli,
        opts.model.as_deref(),
        effort,
        timeout,
        opts.access_mode,
    )
    .await?;

    if !quiet {
        eprintln!("  Generated {} L1 ideas.", l1_ideas.len());
    }

    let mut errors: Vec<IdeationError> = Vec::new();
    let mut fatal_level_failure = false;
    let expand_spec = ExpandSpec {
        sigma,
        cli: &cli,
        model: opts.model.as_deref(),
        effort,
        timeout,
        access_mode: opts.access_mode,
    };

    if depth >= 2 {
        let selected = if opts.select {
            prompt_selection(l1_ideas.len())?
        } else {
            (0..l1_ideas.len()).collect()
        };

        if selected.is_empty() {
            if !quiet {
                eprintln!("No ideas selected for expansion.");
            }
        } else {
            if !quiet {
                let labels: Vec<String> =
                    selected.iter().map(|&i| l1_ideas[i].id.clone()).collect();
                eprintln!("Level 2: Expanding ideas {} ...", labels.join(", "));
            }
            let l2_errors = generate_l2_with_options(&mut l1_ideas, &selected, &expand_spec).await;
            if l2_errors.len() == selected.len() {
                fatal_level_failure = true;
            }
            errors.extend(l2_errors);
        }

        for level in 3..=depth {
            if fatal_level_failure {
                break;
            }
            if !quiet {
                eprintln!("Level {}: Expanding leaf nodes ...", level);
            }
            let leaf_count_before = count_leaves(&l1_ideas);
            let level_errors = expand_leaves_with_options(&mut l1_ideas, level, &expand_spec).await;
            if leaf_count_before > 0 && level_errors.len() >= leaf_count_before {
                fatal_level_failure = true;
            }
            errors.extend(level_errors);
        }
    }

    let result = IdeationResult {
        seed: opts.seed.clone(),
        sigma,
        ideas: l1_ideas,
        errors,
    };
    render_ideate_output(&result, &opts)?;
    if fatal_level_failure {
        anyhow::bail!("All branch expansions failed at a level; see errors in output");
    }
    Ok(())
}

fn count_leaves(ideas: &[crate::orchestrator::ideation::IdeaNode]) -> usize {
    ideas
        .iter()
        .map(|node| {
            if node.children.is_empty() {
                1
            } else {
                count_leaves(&node.children)
            }
        })
        .sum()
}

/// Prompt the user to select which L1 ideas to expand
fn prompt_selection(count: usize) -> anyhow::Result<Vec<usize>> {
    eprint!(
        "Which ideas should we expand to level 2? [1-{} or \"all\"]: ",
        count
    );
    io::stderr().flush()?;

    let stdin = io::stdin();
    let mut line = String::new();
    stdin.lock().read_line(&mut line)?;
    let input = line.trim();

    if input.eq_ignore_ascii_case("all") {
        return Ok((0..count).collect());
    }

    let mut selected = Vec::new();
    for part in input.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.parse::<usize>() {
            Ok(n) if n >= 1 && n <= count => {
                let idx = n - 1;
                if !selected.contains(&idx) {
                    selected.push(idx);
                }
            }
            _ => {
                return Err(anyhow::anyhow!(
                    "Invalid selection: '{}'. Use numbers 1-{} separated by commas, or \"all\".",
                    part,
                    count
                ));
            }
        }
    }

    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::ideation::IdeaNode;

    #[test]
    fn test_ideation_result_renders_in_none_mode() {
        let result = IdeationResult {
            seed: "Test seed".to_string(),
            sigma: 1.0,
            ideas: vec![
                IdeaNode {
                    id: "A".to_string(),
                    title: "Idea A".to_string(),
                    description: "Description A".to_string(),
                    axis: "audience".to_string(),
                    deviation_rationale: "Rationale A".to_string(),
                    children: vec![IdeaNode {
                        id: "A.1".to_string(),
                        title: "Idea A.1".to_string(),
                        description: "Description A.1".to_string(),
                        axis: "mechanism".to_string(),
                        deviation_rationale: "Rationale A.1".to_string(),
                        children: vec![],
                    }],
                },
                IdeaNode {
                    id: "B".to_string(),
                    title: "Idea B".to_string(),
                    description: "Description B".to_string(),
                    axis: "domain".to_string(),
                    deviation_rationale: "Rationale B".to_string(),
                    children: vec![],
                },
            ],
            errors: vec![],
        };
        let mut buf = Vec::new();
        render_idea_tree(&result, ColorMode::None, &mut buf).unwrap();
        let output = String::from_utf8(buf).unwrap();
        assert!(output.contains("seed:"));
        assert!(output.contains("Test seed"));
        assert!(output.contains("A  Idea A"));
        assert!(output.contains("B  Idea B"));
        assert!(output.contains("A.1  Idea A.1"));
    }

    fn base_opts() -> IdeateOptions {
        IdeateOptions {
            seed: "Build a tool".into(),
            prompt_file: None,
            context_files: vec![],
            spec_file: None,
            sigma: Some(1.0),
            select: false,
            depth: Some(2),
            cli: Some("codex".into()),
            model: None,
            effort: None,
            output: "text".into(),
            timeout: Some(30),
            access_mode: AccessMode::ReadOnly,
            color: "none".into(),
            pager: false,
            force: false,
            stdin_as: StdinMode::Ignore,
        }
    }

    #[test]
    fn validate_ideate_options_checks_depth_seed_sigma_and_force() {
        let mut zero_depth = base_opts();
        zero_depth.depth = Some(0);
        assert!(validate_ideate_options(&zero_depth)
            .unwrap_err()
            .to_string()
            .contains("Invalid depth: 0"));

        let mut deep = base_opts();
        deep.depth = Some(6);
        assert!(validate_ideate_options(&deep)
            .unwrap_err()
            .to_string()
            .contains("exceeds the safety limit of 5"));

        deep.force = true;
        assert!(validate_ideate_options(&deep).is_ok());

        let mut blank_seed = base_opts();
        blank_seed.seed = "   ".into();
        assert!(validate_ideate_options(&blank_seed)
            .unwrap_err()
            .to_string()
            .contains("Seed idea cannot be empty"));

        let mut zero_sigma = base_opts();
        zero_sigma.sigma = Some(0.0);
        assert!(validate_ideate_options(&zero_sigma).is_ok());

        let mut neg_sigma = base_opts();
        neg_sigma.sigma = Some(-0.5);
        assert!(validate_ideate_options(&neg_sigma).is_err());
    }
}
