//! Debate command - Multi-AI debate orchestration

use std::path::PathBuf;
use std::str::FromStr;

use crate::cli::StdinMode;
use crate::commands::spec::{
    load_spec_file, parse_target_kv, resolve_prompt_input, resolve_target_defaults_with_timeout,
    TargetSpec,
};
use crate::config::ConfigManager;
use crate::invokers::{is_valid_cli, AccessMode, EffortLevel};
use crate::orchestrator::{AgentFile, DebateOrchestrator, DebateResult, Participant};
use crate::templates::TemplateManager;

#[cfg(test)]
const DEFAULT_DEBATE_ROUNDS: usize = 3;

struct ResolvedDebate {
    topic: String,
    participants: Vec<Participant>,
    rounds: usize,
}

/// Debate configuration options
pub struct DebateOptions {
    pub topic: String,
    pub prompt_file: Option<PathBuf>,
    pub context_files: Vec<String>,
    pub spec_file: Option<String>,
    pub agent: Option<String>,
    pub instances: Option<usize>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub participants: Option<String>,
    pub targets: Vec<String>,
    pub agent_file: Option<String>,
    pub template: Option<String>,
    pub rounds: Option<usize>,
    pub output: String,
    pub timeout: Option<u64>,
    pub access_mode: AccessMode,
    pub stdin_as: StdinMode,
    pub synthesize: bool,
    pub synthesizer: Option<String>,
    pub synthesizer_model: Option<String>,
    pub synthesizer_effort: Option<String>,
    pub synthesizer_target: Option<String>,
}

/// Parse participants from legacy format "cli:persona,cli:persona" or "cli:persona:model"
fn parse_participants(participants_str: &str) -> anyhow::Result<Vec<Participant>> {
    let mut participants = Vec::new();

    for part in participants_str.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }

        let parts: Vec<&str> = part.split(':').collect();
        match parts.len() {
            1 => {
                participants.push(Participant::new(parts[0].to_string(), None));
            }
            2 => {
                participants.push(Participant::new(
                    parts[0].to_string(),
                    Some(parts[1].to_string()),
                ));
            }
            3 => {
                participants.push(Participant::with_model(
                    parts[0].to_string(),
                    Some(parts[2].to_string()),
                    Some(parts[1].to_string()),
                ));
            }
            _ => {
                return Err(anyhow::anyhow!(
                    "Invalid participant format '{}'. Expected 'cli', 'cli:persona', or 'cli:persona:model' (use --target for model IDs containing ':')",
                    part
                ));
            }
        }
    }

    if participants.is_empty() {
        return Err(anyhow::anyhow!("At least one participant is required"));
    }

    Ok(participants)
}

fn resolve_debate(
    options: &DebateOptions,
    spec_targets: &[TargetSpec],
    config: &ConfigManager,
) -> anyhow::Result<ResolvedDebate> {
    resolve_debate_with(options, spec_targets, config, is_valid_cli)
}

fn resolve_debate_with(
    options: &DebateOptions,
    spec_targets: &[TargetSpec],
    config: &ConfigManager,
    validate_cli: impl Fn(&str) -> bool,
) -> anyhow::Result<ResolvedDebate> {
    let has_explicit_selector = options.agent.is_some()
        || options.template.is_some()
        || options.agent_file.is_some()
        || options.participants.is_some();

    if !options.targets.is_empty() || (!spec_targets.is_empty() && !has_explicit_selector) {
        let parsed_targets: Vec<TargetSpec> = if !options.targets.is_empty() {
            options
                .targets
                .iter()
                .map(|raw| parse_target_kv(raw))
                .collect::<anyhow::Result<Vec<_>>>()?
        } else {
            spec_targets.to_vec()
        };
        let mut participants = Vec::with_capacity(parsed_targets.len());
        for parsed in &parsed_targets {
            if !validate_cli(&parsed.cli) {
                anyhow::bail!(
                    "Invalid CLI '{}'. Must be a built-in CLI (claude, codex, agy, opencode, pi) or an installed plugin.",
                    parsed.cli
                );
            }
            let resolved = resolve_target_defaults_with_timeout(
                parsed,
                config,
                options.timeout,
                config.defaults.timeout,
                options.access_mode,
            )?;
            participants.push(Participant {
                cli: resolved.cli,
                model: resolved.model,
                effort: resolved.effort,
                provider: resolved.provider,
                access_mode: Some(resolved.access),
                persona: resolved.persona,
                agent_definition: None,
                model_source: Some(resolved.model_source),
                effort_source: Some(resolved.effort_source),
                timeout: Some(resolved.timeout),
            });
        }
        let rounds = options.rounds.unwrap_or(config.defaults.debate_rounds);
        print_participants("Participants:", &participants);
        return Ok(ResolvedDebate {
            topic: options.topic.clone(),
            participants,
            rounds,
        });
    }

    if let Some(ref agent_cli) = options.agent {
        let num_instances = options.instances.unwrap_or(3);
        let rounds = options.rounds.unwrap_or(config.defaults.debate_rounds);
        if !validate_cli(agent_cli) {
            return Err(anyhow::anyhow!(
                "Invalid CLI '{}'. Must be a built-in CLI (claude, codex, agy, opencode, pi) or an installed plugin.",
                agent_cli
            ));
        }
        let effort = match options.effort.as_deref() {
            Some(e) => Some(EffortLevel::from_str(e)?),
            None => None,
        };
        let model_display = options
            .model
            .as_ref()
            .map(|m| format!(":{}", m))
            .unwrap_or_default();
        eprintln!(
            "Multi-instance mode: {} {}{} instance(s)",
            num_instances, agent_cli, model_display
        );
        eprintln!("(Leveraging LLM nondeterminism and debate dynamics)");
        eprintln!();
        let participants = (0..num_instances)
            .map(|_| Participant {
                cli: agent_cli.clone(),
                model: options.model.clone(),
                effort,
                provider: None,
                access_mode: None,
                persona: None,
                agent_definition: None,
                model_source: options.model.as_ref().map(|_| "explicit".to_string()),
                effort_source: effort.map(|_| "explicit".to_string()),
                timeout: None,
            })
            .collect();
        return Ok(ResolvedDebate {
            topic: options.topic.clone(),
            participants,
            rounds,
        });
    }

    if let Some(ref template_name) = options.template {
        let template_manager = TemplateManager::new()?;
        let template = template_manager.get_template(template_name).ok_or_else(|| {
            anyhow::anyhow!(
                "Template '{}' not found. Use 'gptengage template list' to see available templates.",
                template_name
            )
        })?;
        let rounds = options.rounds.unwrap_or(template.default_rounds);
        let topic = template.apply_context(&options.topic);
        let participants = template.to_participants();
        eprintln!(
            "Using template: {} ({})",
            template.name, template.description
        );
        print_participants("Participants:", &participants);
        return Ok(ResolvedDebate {
            topic,
            participants,
            rounds,
        });
    }

    if let Some(ref agent_file) = options.agent_file {
        let agent_file = AgentFile::load(agent_file)?;
        let participants = agent_file.to_participants();
        let rounds = options.rounds.unwrap_or(config.defaults.debate_rounds);
        print_participants(
            &format!("Loaded {} agent(s) from file:", participants.len()),
            &participants,
        );
        return Ok(ResolvedDebate {
            topic: options.topic.clone(),
            participants,
            rounds,
        });
    }

    if let Some(ref participants_str) = options.participants {
        let participants = parse_participants(participants_str)?;
        let rounds = options.rounds.unwrap_or(config.defaults.debate_rounds);
        print_participants("Participants:", &participants);
        return Ok(ResolvedDebate {
            topic: options.topic.clone(),
            participants,
            rounds,
        });
    }

    Err(anyhow::anyhow!(
        "No default participant set is active while headless Claude is disabled; specify --target, --participants, --agent, --agent-file, or --template"
    ))
}

fn print_participants(heading: &str, participants: &[Participant]) {
    eprintln!("{}", heading);
    for p in participants {
        eprintln!("  - {}", p.display_name());
    }
    eprintln!();
}

fn any_round_all_failed(result: &DebateResult) -> bool {
    result.rounds.iter().any(|round| {
        !round.is_empty()
            && round.iter().all(|response| {
                response
                    .invocation
                    .as_ref()
                    .is_some_and(|report| !report.is_success())
            })
    })
}

/// Run a debate between specified participants (all banners go to stderr so stdout stays pure JSON/markdown).
pub async fn run_debate(mut options: DebateOptions) -> anyhow::Result<()> {
    let config = ConfigManager::new()?;
    let mut spec_targets: Vec<TargetSpec> = Vec::new();
    let mut spec_synthesizer: Option<TargetSpec> = None;

    if let Some(ref spec_path) = options.spec_file {
        let spec = load_spec_file(spec_path)?;
        if options.topic.is_empty() && options.prompt_file.is_none() {
            if let Some(p) = spec.prompt.filter(|s| !s.is_empty()) {
                options.topic = p;
            } else if let Some(pf) = spec.prompt_file {
                options.prompt_file = Some(pf);
            }
        }
        if options.context_files.is_empty() && !spec.context_files.is_empty() {
            options.context_files = spec
                .context_files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
        }
        if options.rounds.is_none() {
            options.rounds = spec.rounds;
        }
        if options.timeout.is_none() {
            options.timeout = spec.timeout;
        }
        if let Some(out) = spec.output {
            if options.output == "text" {
                options.output = out;
            }
        }
        if spec.write == Some(true) {
            options.access_mode = AccessMode::WorkspaceWrite;
        }
        spec_targets = spec.targets;
        if let Some(mut synth) = spec.synthesizer {
            options.synthesize = true;
            if options.synthesizer_target.is_none() {
                if let Some(ref cli) = options.synthesizer {
                    synth.cli = cli.clone();
                }
                spec_synthesizer = Some(synth);
            }
        }
    }

    options.topic = resolve_prompt_input(
        &options.topic,
        options.prompt_file.as_deref(),
        &options.context_files,
        options.stdin_as,
        true,
    )
    .await?;
    if options.topic.is_empty() {
        return Err(anyhow::anyhow!(
            "Topic is required. Provide as argument, --prompt-file, --spec-file, or pipe via stdin."
        ));
    }

    eprintln!("GPT ENGAGE DEBATE");
    eprintln!("Topic: {}", options.topic);

    let debate_timeout = options.timeout.unwrap_or(config.defaults.timeout);
    let resolved = resolve_debate(&options, &spec_targets, &config)?;
    let mut result = DebateOrchestrator::run_debate_with_participants(
        &resolved.topic,
        resolved.participants,
        resolved.rounds,
        debate_timeout,
        options.access_mode,
    )
    .await?;

    let all_failed = any_round_all_failed(&result);
    if options.synthesize && !all_failed {
        let synth_spec = if let Some(ref raw_synth) = options.synthesizer_target {
            Some(parse_target_kv(raw_synth)?)
        } else {
            spec_synthesizer
        };
        let (synth_cli, synth_model, synth_effort, synth_provider, synth_timeout, synth_access) =
            if let Some(mut parsed) = synth_spec {
                if options.synthesizer_model.is_some() {
                    parsed.model = options.synthesizer_model.clone();
                }
                if let Some(e) = options.synthesizer_effort.as_deref() {
                    parsed.effort = Some(EffortLevel::from_str(e)?);
                }
                let resolved_s = resolve_target_defaults_with_timeout(
                    &parsed,
                    &config,
                    options.timeout,
                    config.defaults.timeout,
                    options.access_mode,
                )?;
                (
                    resolved_s.cli,
                    resolved_s.model,
                    resolved_s.effort,
                    resolved_s.provider,
                    resolved_s.timeout,
                    resolved_s.access,
                )
            } else {
                let effort = match options.synthesizer_effort.as_deref() {
                    Some(e) => Some(EffortLevel::from_str(e)?),
                    None => None,
                };
                (
                    options
                        .synthesizer
                        .clone()
                        .unwrap_or_else(|| "codex".to_string()),
                    options.synthesizer_model.clone(),
                    effort,
                    None,
                    debate_timeout,
                    options.access_mode,
                )
            };

        let synthesis = DebateOrchestrator::generate_synthesis_with_options(
            &result,
            &synth_cli,
            synth_model.as_deref(),
            synth_effort,
            synth_provider.as_deref(),
            synth_timeout,
            synth_access,
        )
        .await?;
        result.synthesis = Some(synthesis);
    }

    match options.output.as_str() {
        "json" => {
            let json = serde_json::to_string_pretty(&result)?;
            println!("{}", json);
        }
        "markdown" => {
            print_markdown(&result)?;
        }
        _ => {
            print_text(&result)?;
        }
    }

    if all_failed {
        anyhow::bail!("No participants completed the final round; invocation failures are included in the result");
    }
    Ok(())
}

fn print_text(result: &crate::orchestrator::DebateResult) -> anyhow::Result<()> {
    for (round_num, responses) in result.rounds.iter().enumerate() {
        println!("ROUND {}", round_num + 1);
        println!("────────────────────────────────────────");

        for response in responses {
            println!("{}:", response.display_name());
            println!("{}", response.response);
            println!();
        }
    }

    println!("DEBATE COMPLETE");
    println!();
    println!(
        "Summary: {} round(s), {} participant(s)",
        result.rounds.len(),
        result.rounds.first().map(|r| r.len()).unwrap_or(0)
    );

    if let Some(ref synthesis) = result.synthesis {
        println!();
        println!("────────────────────────────────────────");
        println!("SYNTHESIS");
        println!("────────────────────────────────────────");
        println!();
        println!("Summary:");
        println!("  {}", synthesis.summary);
        println!();

        if !synthesis.consensus_points.is_empty() {
            println!("Consensus:");
            for point in &synthesis.consensus_points {
                println!("  • {}", point);
            }
            println!();
        }

        if !synthesis.disagreement_points.is_empty() {
            println!("Disagreements:");
            for point in &synthesis.disagreement_points {
                println!("  • {}", point);
            }
            println!();
        }

        if !synthesis.key_insights.is_empty() {
            println!("Key Insights:");
            for insight in &synthesis.key_insights {
                println!("  • {}", insight);
            }
            println!();
        }

        if let Some(ref recommendation) = synthesis.recommendation {
            println!("Recommendation:");
            println!("  {}", recommendation);
            println!();
        }
    } else {
        println!("Tip: Use --output json for machine-readable output");
    }

    Ok(())
}

fn print_markdown(result: &crate::orchestrator::DebateResult) -> anyhow::Result<()> {
    println!("# {}", result.topic);
    println!();

    for (round_num, responses) in result.rounds.iter().enumerate() {
        println!("## Round {}", round_num + 1);
        println!();

        for response in responses {
            println!("### {}", response.display_name());
            println!();
            println!("{}", response.response);
            println!();
        }
    }

    if let Some(ref synthesis) = result.synthesis {
        println!("## Synthesis");
        println!();
        println!("### Summary");
        println!();
        println!("{}", synthesis.summary);
        println!();

        if !synthesis.consensus_points.is_empty() {
            println!("### Consensus");
            println!();
            for point in &synthesis.consensus_points {
                println!("- {}", point);
            }
            println!();
        }

        if !synthesis.disagreement_points.is_empty() {
            println!("### Disagreements");
            println!();
            for point in &synthesis.disagreement_points {
                println!("- {}", point);
            }
            println!();
        }

        if !synthesis.key_insights.is_empty() {
            println!("### Key Insights");
            println!();
            for insight in &synthesis.key_insights {
                println!("- {}", insight);
            }
            println!();
        }

        if let Some(ref recommendation) = synthesis.recommendation {
            println!("### Recommendation");
            println!();
            println!("{}", recommendation);
            println!();
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_options() -> DebateOptions {
        DebateOptions {
            topic: "Tabs vs spaces".into(),
            prompt_file: None,
            context_files: vec![],
            spec_file: None,
            agent: None,
            instances: None,
            model: None,
            effort: None,
            participants: None,
            targets: vec![],
            agent_file: None,
            template: None,
            rounds: None,
            output: "text".into(),
            timeout: Some(30),
            access_mode: AccessMode::ReadOnly,
            stdin_as: StdinMode::Ignore,
            synthesize: false,
            synthesizer: Some("codex".into()),
            synthesizer_model: None,
            synthesizer_effort: None,
            synthesizer_target: None,
        }
    }

    #[test]
    fn parse_participants_supports_one_two_and_three_parts() {
        let parsed =
            parse_participants("claude, codex:Architect, agy:PM:gemini-4-neon-medium").unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].cli, "claude");
        assert!(parsed[0].persona.is_none());
        assert!(parsed[0].model.is_none());
        assert_eq!(parsed[1].cli, "codex");
        assert_eq!(parsed[1].persona.as_deref(), Some("Architect"));
        assert!(parsed[1].model.is_none());
        assert_eq!(parsed[2].cli, "agy");
        assert_eq!(parsed[2].persona.as_deref(), Some("PM"));
        assert_eq!(parsed[2].model.as_deref(), Some("gemini-4-neon-medium"));
    }

    #[test]
    fn parse_participants_rejects_empty_and_extra_colons() {
        assert!(parse_participants(" , , ").is_err());
        let err = parse_participants("a:b:c:d").unwrap_err().to_string();
        assert!(err.contains("Invalid participant format 'a:b:c:d'"));
    }

    #[test]
    fn resolve_debate_handles_default_multi_instance_targets_and_invalid_cli() {
        let cfg = ConfigManager::default();
        let default_err = resolve_debate_with(&base_options(), &[], &cfg, |cli| cli == "codex")
            .err()
            .unwrap()
            .to_string();
        assert!(default_err.contains("No default participant set is active"));
        assert!(default_err.contains("headless Claude is disabled"));

        let mut multi = base_options();
        multi.agent = Some("codex".into());
        multi.effort = Some("low".into());
        let resolved = resolve_debate_with(&multi, &[], &cfg, |cli| cli == "codex").unwrap();
        assert_eq!(resolved.rounds, DEFAULT_DEBATE_ROUNDS);
        assert_eq!(resolved.participants.len(), 3);
        assert!(resolved
            .participants
            .iter()
            .all(|p| p.cli == "codex" && p.effort == Some(EffortLevel::Low)));

        let mut targeted = base_options();
        targeted.targets = vec![
            "cli=opencode,model=opencode-go/deepseek-v4.1-flash#high,effort=high,persona=Skeptic"
                .into(),
        ];
        let resolved = resolve_debate_with(&targeted, &[], &cfg, |cli| cli == "opencode").unwrap();
        assert_eq!(resolved.participants.len(), 1);
        assert_eq!(resolved.participants[0].persona.as_deref(), Some("Skeptic"));
        assert_eq!(resolved.participants[0].effort, Some(EffortLevel::High));

        let mut invalid = base_options();
        invalid.agent = Some("nonexistent-cli-fixture".into());
        let err = resolve_debate_with(&invalid, &[], &cfg, |cli| cli == "codex")
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("Invalid CLI 'nonexistent-cli-fixture'"));
    }

    #[test]
    fn any_round_all_failed_checks_non_empty_all_failed_rounds() {
        use crate::invokers::{InvocationOutcome, InvocationReport};
        use crate::orchestrator::RoundResponse;

        let report = |outcome| {
            Some(InvocationReport {
                outcome,
                ..InvocationReport::unknown("fixture", None, AccessMode::ReadOnly)
            })
        };
        let empty = DebateResult {
            gptengage_version: None,
            topic: "t".into(),
            rounds: vec![vec![]],
            synthesis: None,
        };
        assert!(!any_round_all_failed(&empty));

        let mixed = DebateResult {
            gptengage_version: None,
            topic: "t".into(),
            rounds: vec![vec![
                RoundResponse {
                    cli: "a".into(),
                    persona: None,
                    response: "ok".into(),
                    invocation: report(InvocationOutcome::Succeeded),
                },
                RoundResponse {
                    cli: "b".into(),
                    persona: None,
                    response: "err".into(),
                    invocation: report(InvocationOutcome::Failed),
                },
            ]],
            synthesis: None,
        };
        assert!(!any_round_all_failed(&mixed));

        let failed = DebateResult {
            gptengage_version: None,
            topic: "t".into(),
            rounds: vec![vec![RoundResponse {
                cli: "a".into(),
                persona: None,
                response: "err".into(),
                invocation: report(InvocationOutcome::TimedOut),
            }]],
            synthesis: None,
        };
        assert!(any_round_all_failed(&failed));
    }
}
