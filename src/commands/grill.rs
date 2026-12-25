//! Bounded grilling command. Private artifacts are explicit and never resumed.
use std::path::PathBuf;
use std::str::FromStr;

use anyhow::{bail, Context};

use crate::cli::StdinMode;
use crate::commands::spec::{load_spec_file, resolve_prompt_input};
use crate::config::ConfigManager;
use crate::invokers::{get_invoker_with_config, EffortLevel};
use crate::orchestrator::grilling::{
    run_grilling_with_specialists, FactoryConfig, GrillConfig, Phase, RoleParticipant,
    SpecialistInvokers,
};

pub struct GrillOptions {
    pub topic: String,
    pub prompt_file: Option<PathBuf>,
    pub context_files: Vec<String>,
    pub spec_file: Option<String>,
    pub stdin_as: StdinMode,
    pub griller: String,
    pub respondent: String,
    pub griller_instructions: PathBuf,
    pub respondent_instructions: PathBuf,
    pub griller_model: Option<String>,
    pub respondent_model: Option<String>,
    pub griller_effort: Option<String>,
    pub respondent_effort: Option<String>,
    pub run_dir: PathBuf,
    pub exchanges: Option<u32>,
    pub timeout: Option<u64>,
    pub show_dialogue: bool,
    pub factory: bool,
    pub specialist_backends: Vec<String>,
    pub max_specialists: u32,
    pub wave_deadline: u64,
}

pub async fn run_grill(mut options: GrillOptions) -> anyhow::Result<()> {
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
        if options.exchanges.is_none() {
            options.exchanges = spec.exchanges;
        }
        if options.timeout.is_none() {
            options.timeout = spec.timeout;
        }
    }
    let exchanges = options.exchanges.unwrap_or(3);
    let timeout = options.timeout.unwrap_or(120);

    options.topic = resolve_prompt_input(
        &options.topic,
        options.prompt_file.as_deref(),
        &options.context_files,
        options.stdin_as,
        true,
    )
    .await?;

    let griller_effort = match options.griller_effort.as_deref() {
        Some(e) => Some(EffortLevel::from_str(e)?),
        None => None,
    };
    let respondent_effort = match options.respondent_effort.as_deref() {
        Some(e) => Some(EffortLevel::from_str(e)?),
        None => None,
    };

    let factory = options.factory.then_some(FactoryConfig {
        specialist_backends: options.specialist_backends,
        max_specialists: options.max_specialists,
        wave_deadline: options.wave_deadline,
    });
    let config = GrillConfig {
        topic: options.topic,
        griller: RoleParticipant {
            backend: options.griller,
            model: options.griller_model,
            effort: griller_effort,
            instructions: std::fs::read_to_string(&options.griller_instructions)
                .context("Cannot read griller instructions")?,
        },
        respondent: RoleParticipant {
            backend: options.respondent,
            model: options.respondent_model,
            effort: respondent_effort,
            instructions: std::fs::read_to_string(&options.respondent_instructions)
                .context("Cannot read respondent instructions")?,
        },
        exchanges,
        timeout,
        factory,
    };
    config.validate()?;
    let app_config = ConfigManager::new().unwrap_or_default();
    let griller = get_invoker_with_config(&config.griller.backend, &app_config)
        .context("Unknown griller backend")?;
    let respondent = get_invoker_with_config(&config.respondent.backend, &app_config)
        .context("Unknown respondent backend")?;
    let mut specialist_entries = Vec::new();
    if let Some(factory) = &config.factory {
        for backend in &factory.specialist_backends {
            let invoker = get_invoker_with_config(backend, &app_config)
                .with_context(|| format!("Unknown specialist backend '{backend}'"))?;
            specialist_entries.push((backend.clone(), invoker));
        }
    }
    let specialists = SpecialistInvokers::new(specialist_entries);
    let result = run_grilling_with_specialists(
        config,
        griller.as_ref(),
        respondent.as_ref(),
        &specialists,
        &options.run_dir,
    )
    .await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "run_directory": options.run_dir,
            "last_checkpoint": result.last_checkpoint,
            "result": result.state.public_projection(options.show_dialogue),
        }))?
    );
    match result.state.phase {
        Phase::Completed => Ok(()),
        Phase::Failed { .. } => {
            bail!("Grilling stopped after an invocation failure; inspect the private checkpoint")
        }
        Phase::Ready { .. }
        | Phase::Invoking { .. }
        | Phase::WaveReady { .. }
        | Phase::WaveInvoking { .. }
        | Phase::ReconcileReady { .. }
        | Phase::ReconcileInvoking { .. } => bail!("Grilling did not complete"),
    }
}
