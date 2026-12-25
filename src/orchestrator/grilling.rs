//! Sequential grilling with private, immutable checkpoints. No resume or replay.
//!
//! Linear mode alternates griller and respondent. Factory mode additionally
//! lets one respondent answer declare a bounded specialist wave; gptengage
//! dispatches the declared tasks to caller-allowlisted backends, returns the
//! reports only to the respondent, and requires one reconciliation answer.
#[cfg(unix)]
use std::fs::{self, File, OpenOptions};
#[cfg(unix)]
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context};
use serde::{Deserialize, Serialize};

use crate::invokers::{
    AccessMode, EffortLevel, InvocationOutcome, InvocationReport, InvocationRequest, Invoker,
};
use crate::orchestrator::wave::{
    parse_declaration, protocol_instructions, Declaration, WaveLimits, WaveTask,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Griller,
    Respondent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleParticipant {
    pub backend: String,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortLevel>,
    pub instructions: String,
}

/// Caller-selected envelope for respondent-declared specialist waves.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FactoryConfig {
    pub specialist_backends: Vec<String>,
    pub max_specialists: u32,
    pub wave_deadline: u64,
}

impl FactoryConfig {
    fn limits(&self) -> WaveLimits {
        WaveLimits {
            max_tasks: self.max_specialists as usize,
            allowed_backends: self.specialist_backends.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrillConfig {
    pub topic: String,
    pub griller: RoleParticipant,
    pub respondent: RoleParticipant,
    pub exchanges: u32,
    pub timeout: u64,
    #[serde(default)]
    pub factory: Option<FactoryConfig>,
}

impl GrillConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        ensure!(!self.topic.trim().is_empty(), "Topic must not be empty");
        ensure!(
            self.exchanges > 0 && self.exchanges.checked_mul(2).is_some(),
            "Exchange count must be positive and fit the direct-call counter"
        );
        ensure!(self.timeout > 0, "Timeout must be positive");
        for participant in [&self.griller, &self.respondent] {
            ensure!(
                !participant.backend.trim().is_empty(),
                "Backend must not be empty"
            );
            ensure!(
                !participant.instructions.trim().is_empty(),
                "Role instructions must not be empty"
            );
            ensure!(
                participant
                    .model
                    .as_ref()
                    .is_none_or(|model| !model.trim().is_empty()),
                "Requested model must not be empty"
            );
        }
        if let Some(factory) = &self.factory {
            ensure!(
                !factory.specialist_backends.is_empty(),
                "Factory mode needs at least one specialist backend"
            );
            ensure!(
                factory.specialist_backends.len() <= 16,
                "At most 16 specialist backends can be configured"
            );
            ensure!(
                factory
                    .specialist_backends
                    .iter()
                    .all(|backend| !backend.trim().is_empty()),
                "Specialist backends must not be empty"
            );
            ensure!(
                (1..=16).contains(&factory.max_specialists),
                "Max specialists must be between 1 and 16"
            );
            ensure!(factory.wave_deadline > 0, "Wave deadline must be positive");
            let per_exchange = 3u32
                .checked_add(factory.max_specialists)
                .context("Specialist bound is out of range")?;
            ensure!(
                self.exchanges.checked_mul(per_exchange).is_some(),
                "Exchange count must fit the factory direct-call bound"
            );
        }
        Ok(())
    }

    fn participant(&self, role: Role) -> &RoleParticipant {
        match role {
            Role::Griller => &self.griller,
            Role::Respondent => &self.respondent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Phase {
    Ready { exchange: u32, role: Role },
    Invoking { exchange: u32, role: Role },
    WaveReady { exchange: u32 },
    WaveInvoking { exchange: u32 },
    ReconcileReady { exchange: u32 },
    ReconcileInvoking { exchange: u32 },
    Completed,
    Failed { exchange: u32, role: Role },
}

impl Phase {
    fn is_in_flight(self) -> bool {
        matches!(
            self,
            Phase::Invoking { .. } | Phase::WaveInvoking { .. } | Phase::ReconcileInvoking { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    GrillerQuestion,
    RespondentAnswer,
    /// Factory draft superseded by a specialist wave; never public dialogue.
    RespondentDraft,
    RespondentReconciliation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrivateTurn {
    pub exchange: u32,
    pub role: Role,
    pub stage: Stage,
    pub prompt: String,
    pub report: Option<InvocationReport>,
}

/// One respondent-declared specialist wave. Reports align with tasks by index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveRecord {
    pub exchange: u32,
    pub dispatched: bool,
    pub declaration_error: Option<String>,
    pub tasks: Vec<WaveTask>,
    pub reports: Vec<Option<InvocationReport>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrillState {
    pub schema_version: u32,
    pub config: GrillConfig,
    pub phase: Phase,
    pub turns: Vec<PrivateTurn>,
    pub waves: Vec<WaveRecord>,
}

pub enum Event {
    Begin,
    Finish(Box<InvocationReport>),
    /// Refuse a declared wave before dispatch; tasks stay recorded, outcomes unknown.
    Refuse(String),
    /// One report per declared task, in declaration order.
    WaveComplete(Vec<InvocationReport>),
}

impl Event {
    fn finish(report: InvocationReport) -> Self {
        Self::Finish(Box::new(report))
    }
}

fn after_respondent(exchange: u32, exchanges: u32) -> Phase {
    if exchange == exchanges {
        Phase::Completed
    } else {
        Phase::Ready {
            exchange: exchange + 1,
            role: Role::Griller,
        }
    }
}

impl GrillState {
    pub fn new(config: GrillConfig) -> anyhow::Result<Self> {
        config.validate()?;
        Ok(Self {
            schema_version: 2,
            config,
            phase: Phase::Ready {
                exchange: 1,
                role: Role::Griller,
            },
            turns: Vec::new(),
            waves: Vec::new(),
        })
    }

    fn prompt(&self, exchange: u32, role: Role) -> String {
        // Role policy comes from the caller. Only dialogue, never another
        // participant's instructions or process diagnostics, enters history.
        let mut value = serde_json::json!({
            "role": role,
            "instructions": self.config.participant(role).instructions,
            "topic": self.config.topic,
            "exchange": exchange,
            "dialogue": self.dialogue(),
        });
        if role == Role::Respondent {
            if let Some(factory) = &self.config.factory {
                value["specialist_wave_protocol"] =
                    serde_json::Value::String(protocol_instructions(&factory.limits()));
            }
        }
        value.to_string()
    }

    /// Final, griller-visible dialogue only. Drafts and specialist control
    /// deltas never enter another participant's prompt or the dialogue list.
    fn dialogue(&self) -> Vec<serde_json::Value> {
        self.turns
            .iter()
            .filter(|turn| {
                matches!(
                    turn.stage,
                    Stage::GrillerQuestion
                        | Stage::RespondentAnswer
                        | Stage::RespondentReconciliation
                )
            })
            .filter_map(|turn| {
                turn.report
                    .as_ref()
                    .filter(|report| report.is_success())
                    .map(|report| {
                        serde_json::json!({
                            "exchange": turn.exchange,
                            "role": turn.role,
                            "text": report.stdout,
                        })
                    })
            })
            .collect()
    }

    fn reconciliation_prompt(&self, exchange: u32) -> anyhow::Result<String> {
        let wave = self
            .waves
            .iter()
            .find(|wave| wave.exchange == exchange)
            .with_context(|| format!("No wave is recorded for exchange {exchange}"))?;
        let results: Vec<serde_json::Value> = wave
            .tasks
            .iter()
            .zip(wave.reports.iter())
            .map(|(task, report)| match report {
                Some(report) if report.is_success() => serde_json::json!({
                    "id": task.id,
                    "outcome": report.outcome,
                    "text": report.stdout,
                }),
                Some(report) => serde_json::json!({
                    "id": task.id,
                    "outcome": report.outcome,
                    "text": null,
                }),
                None => serde_json::json!({
                    "id": task.id,
                    "outcome": "not_dispatched",
                    "text": null,
                }),
            })
            .collect();
        let instruction = match &wave.declaration_error {
            Some(reason) => format!(
                "No specialists ran: the wave declaration was refused before dispatch \
                 ({reason}). State the limitation explicitly in your final answer for this \
                 exchange; do not invent specialist results and do not declare another wave."
            ),
            None => "Reconcile the specialist results into your final answer for this \
                     exchange. Cite task ids next to the claims they support, state which \
                     declared questions remain unresolved and why, and do not declare another \
                     wave in this response."
                .to_owned(),
        };
        let draft = self
            .turns
            .iter()
            .rev()
            .find(|turn| turn.exchange == exchange && turn.stage == Stage::RespondentDraft)
            .and_then(|turn| turn.report.as_ref())
            .map(|report| report.stdout.clone());
        Ok(serde_json::json!({
            "role": Role::Respondent,
            "instructions": self.config.respondent.instructions,
            "topic": self.config.topic,
            "exchange": exchange,
            "dialogue": self.dialogue(),
            "your_draft_answer": draft,
            "specialist_wave": {
                "declaration_error": wave.declaration_error,
                "results": results,
            },
            "instruction": instruction,
        })
        .to_string())
    }

    /// Structural projection only: model text can repeat private input.
    pub fn public_projection(&self, show_dialogue: bool) -> PublicRun {
        PublicRun {
            schema_version: 2,
            phase: self.phase,
            requested_exchanges: self.config.exchanges,
            direct_calls_started: self.turns.len()
                + self
                    .waves
                    .iter()
                    .filter(|wave| wave.dispatched)
                    .map(|wave| wave.tasks.len())
                    .sum::<usize>(),
            turns: self
                .turns
                .iter()
                .map(|turn| PublicTurn {
                    exchange: turn.exchange,
                    role: turn.role,
                    stage: turn.stage,
                    outcome: turn.report.as_ref().map(|report| report.outcome),
                    text: turn
                        .report
                        .as_ref()
                        .filter(|report| {
                            show_dialogue
                                && report.is_success()
                                && turn.stage != Stage::RespondentDraft
                        })
                        .map(|report| report.stdout.clone()),
                })
                .collect(),
            waves: self
                .waves
                .iter()
                .map(|wave| PublicWave {
                    exchange: wave.exchange,
                    dispatched: wave.dispatched,
                    declaration_error: wave.declaration_error.clone(),
                    tasks: wave
                        .tasks
                        .iter()
                        .zip(wave.reports.iter())
                        .map(|(task, report)| PublicTask {
                            id: task.id.clone(),
                            backend: task.backend.clone(),
                            outcome: report.as_ref().map(|report| report.outcome),
                            elapsed_ms: report.as_ref().map(|report| report.elapsed_ms),
                            text: report
                                .as_ref()
                                .filter(|report| show_dialogue && report.is_success())
                                .map(|report| report.stdout.clone()),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

fn with_turn(turns: &[PrivateTurn], turn: PrivateTurn) -> Vec<PrivateTurn> {
    turns.iter().cloned().chain(std::iter::once(turn)).collect()
}

fn replace_last_turn(previous: &[PrivateTurn], turn: PrivateTurn) -> Vec<PrivateTurn> {
    with_turn(previous, turn)
}

fn transition_begin_turn(state: &GrillState, exchange: u32, role: Role) -> GrillState {
    let stage = match role {
        Role::Griller => Stage::GrillerQuestion,
        Role::Respondent => Stage::RespondentAnswer,
    };
    let turn = PrivateTurn {
        exchange,
        role,
        stage,
        prompt: state.prompt(exchange, role),
        report: None,
    };
    GrillState {
        phase: Phase::Invoking { exchange, role },
        turns: with_turn(&state.turns, turn),
        ..state.clone()
    }
}

fn classify_respondent_turn(
    state: &GrillState,
    exchange: u32,
    stdout: &str,
) -> (Phase, Stage, Option<WaveRecord>) {
    let Some(factory) = &state.config.factory else {
        return (
            after_respondent(exchange, state.config.exchanges),
            Stage::RespondentAnswer,
            None,
        );
    };
    match parse_declaration(stdout, &factory.limits()) {
        Declaration::Absent => (
            after_respondent(exchange, state.config.exchanges),
            Stage::RespondentAnswer,
            None,
        ),
        Declaration::Present(tasks) => (
            Phase::WaveReady { exchange },
            Stage::RespondentDraft,
            Some(WaveRecord {
                exchange,
                dispatched: false,
                declaration_error: None,
                reports: vec![None; tasks.len()],
                tasks,
            }),
        ),
        Declaration::Invalid(reason) => (
            Phase::ReconcileReady { exchange },
            Stage::RespondentDraft,
            Some(WaveRecord {
                exchange,
                dispatched: false,
                declaration_error: Some(reason),
                tasks: Vec::new(),
                reports: Vec::new(),
            }),
        ),
    }
}

fn transition_finish_turn(
    state: &GrillState,
    exchange: u32,
    role: Role,
    report: InvocationReport,
) -> anyhow::Result<GrillState> {
    let (last, previous) = state
        .turns
        .split_last()
        .context("Missing invocation slot")?;
    ensure!(
        last.exchange == exchange && last.role == role && last.report.is_none(),
        "Invocation slot does not match state"
    );
    if !report.is_success() {
        let turn = PrivateTurn {
            report: Some(report),
            ..last.clone()
        };
        return Ok(GrillState {
            phase: Phase::Failed { exchange, role },
            turns: replace_last_turn(previous, turn),
            ..state.clone()
        });
    }
    match role {
        Role::Griller => {
            let turn = PrivateTurn {
                report: Some(report),
                ..last.clone()
            };
            Ok(GrillState {
                phase: Phase::Ready {
                    exchange,
                    role: Role::Respondent,
                },
                turns: replace_last_turn(previous, turn),
                ..state.clone()
            })
        }
        Role::Respondent => {
            let (phase, stage, wave) = classify_respondent_turn(state, exchange, &report.stdout);
            let turn = PrivateTurn {
                stage,
                report: Some(report),
                ..last.clone()
            };
            Ok(GrillState {
                phase,
                turns: replace_last_turn(previous, turn),
                waves: state.waves.iter().cloned().chain(wave).collect(),
                ..state.clone()
            })
        }
    }
}

fn transition_begin_wave(state: &GrillState, exchange: u32) -> anyhow::Result<GrillState> {
    let index = state
        .waves
        .iter()
        .position(|wave| {
            wave.exchange == exchange && !wave.dispatched && wave.declaration_error.is_none()
        })
        .context("Wave declaration does not match state")?;
    ensure!(
        !state.waves[index].tasks.is_empty(),
        "A wave without declared tasks cannot be dispatched"
    );
    let mut waves = state.waves.clone();
    waves[index].dispatched = true;
    Ok(GrillState {
        phase: Phase::WaveInvoking { exchange },
        waves,
        ..state.clone()
    })
}

fn transition_refuse_wave(
    state: &GrillState,
    exchange: u32,
    reason: String,
) -> anyhow::Result<GrillState> {
    let index = state
        .waves
        .iter()
        .position(|wave| {
            wave.exchange == exchange && !wave.dispatched && wave.declaration_error.is_none()
        })
        .context("Wave declaration does not match state")?;
    let mut waves = state.waves.clone();
    let task_count = waves[index].tasks.len();
    waves[index].declaration_error = Some(reason);
    waves[index].reports = vec![None; task_count];
    Ok(GrillState {
        phase: Phase::ReconcileReady { exchange },
        waves,
        ..state.clone()
    })
}

fn transition_wave_complete(
    state: &GrillState,
    exchange: u32,
    reports: Vec<InvocationReport>,
) -> anyhow::Result<GrillState> {
    let index = state
        .waves
        .iter()
        .position(|wave| wave.exchange == exchange && wave.dispatched)
        .context("Wave declaration does not match state")?;
    ensure!(
        reports.len() == state.waves[index].tasks.len(),
        "Specialist report count does not match the declared tasks"
    );
    let mut waves = state.waves.clone();
    waves[index].reports = reports.into_iter().map(Some).collect();
    Ok(GrillState {
        phase: Phase::ReconcileReady { exchange },
        waves,
        ..state.clone()
    })
}

fn transition_begin_reconcile(state: &GrillState, exchange: u32) -> anyhow::Result<GrillState> {
    let turn = PrivateTurn {
        exchange,
        role: Role::Respondent,
        stage: Stage::RespondentReconciliation,
        prompt: state.reconciliation_prompt(exchange)?,
        report: None,
    };
    Ok(GrillState {
        phase: Phase::ReconcileInvoking { exchange },
        turns: with_turn(&state.turns, turn),
        ..state.clone()
    })
}

fn transition_finish_reconcile(
    state: &GrillState,
    exchange: u32,
    report: InvocationReport,
) -> anyhow::Result<GrillState> {
    let (last, previous) = state
        .turns
        .split_last()
        .context("Missing invocation slot")?;
    ensure!(
        last.exchange == exchange
            && last.role == Role::Respondent
            && last.stage == Stage::RespondentReconciliation
            && last.report.is_none(),
        "Invocation slot does not match state"
    );
    let phase = if report.is_success() {
        after_respondent(exchange, state.config.exchanges)
    } else {
        Phase::Failed {
            exchange,
            role: Role::Respondent,
        }
    };
    let turn = PrivateTurn {
        report: Some(report),
        ..last.clone()
    };
    Ok(GrillState {
        phase,
        turns: replace_last_turn(previous, turn),
        ..state.clone()
    })
}

/// Pure state change; callers persist its result before executing another call.
pub fn transition(state: &GrillState, event: Event) -> anyhow::Result<GrillState> {
    match (state.phase, event) {
        (Phase::Ready { exchange, role }, Event::Begin) => {
            Ok(transition_begin_turn(state, exchange, role))
        }
        (Phase::Invoking { exchange, role }, Event::Finish(report)) => {
            transition_finish_turn(state, exchange, role, *report)
        }
        (Phase::WaveReady { exchange }, Event::Begin) => transition_begin_wave(state, exchange),
        (Phase::WaveReady { exchange }, Event::Refuse(reason)) => {
            transition_refuse_wave(state, exchange, reason)
        }
        (Phase::WaveInvoking { exchange }, Event::WaveComplete(reports)) => {
            transition_wave_complete(state, exchange, reports)
        }
        (Phase::ReconcileReady { exchange }, Event::Begin) => {
            transition_begin_reconcile(state, exchange)
        }
        (Phase::ReconcileInvoking { exchange }, Event::Finish(report)) => {
            transition_finish_reconcile(state, exchange, *report)
        }
        _ => bail!("Event is not valid in the current grilling phase"),
    }
}

#[derive(Debug, Serialize)]
pub struct PublicTurn {
    pub exchange: u32,
    pub role: Role,
    pub stage: Stage,
    pub outcome: Option<InvocationOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PublicTask {
    pub id: String,
    pub backend: String,
    pub outcome: Option<InvocationOutcome>,
    pub elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PublicWave {
    pub exchange: u32,
    pub dispatched: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declaration_error: Option<String>,
    pub tasks: Vec<PublicTask>,
}

#[derive(Debug, Serialize)]
pub struct PublicRun {
    pub schema_version: u32,
    pub phase: Phase,
    pub requested_exchanges: u32,
    pub direct_calls_started: usize,
    pub turns: Vec<PublicTurn>,
    pub waves: Vec<PublicWave>,
}

/// Exclusive directory creation prevents overwriting a prior run, including
/// symlink destinations. Files are private from creation, independent of umask.
#[cfg(unix)]
struct Checkpoints {
    directory: PathBuf,
    sequence: u64,
}

#[cfg(not(unix))]
struct Checkpoints;

impl Checkpoints {
    #[cfg(unix)]
    fn create(directory: &Path) -> anyhow::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(directory)
            .context("Cannot create a new private run directory; its parent must exist")?;
        Ok(Self {
            directory: directory.to_path_buf(),
            sequence: 0,
        })
    }

    #[cfg(not(unix))]
    fn create(_directory: &Path) -> anyhow::Result<Self> {
        bail!("Private checkpoint permissions are supported only on Unix")
    }

    #[cfg(unix)]
    fn save(&mut self, state: &GrillState) -> anyhow::Result<PathBuf> {
        use std::os::unix::fs::OpenOptionsExt;
        let staging = self
            .directory
            .join(format!(".checkpoint-{:06}.pending", self.sequence));
        let destination = self
            .directory
            .join(format!("checkpoint-{:06}.json", self.sequence));
        let bytes = serde_json::to_vec_pretty(state)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staging)
            .context("Cannot create private checkpoint staging file")?;
        file.write_all(&bytes)
            .context("Cannot write private checkpoint")?;
        file.sync_all().context("Cannot flush private checkpoint")?;
        // Same-directory hard-link publication is atomic and refuses an existing
        // destination, unlike rename. Incomplete staging files are never loaded.
        fs::hard_link(&staging, &destination).context("Cannot publish private checkpoint")?;
        fs::remove_file(&staging).context("Cannot finish private checkpoint publication")?;
        File::open(&self.directory)?
            .sync_all()
            .context("Cannot flush checkpoint directory")?;
        self.sequence += 1;
        Ok(destination)
    }

    #[cfg(not(unix))]
    fn save(&mut self, _state: &GrillState) -> anyhow::Result<PathBuf> {
        bail!("Private checkpoint permissions are supported only on Unix")
    }
}

/// Caller-resolved invokers for the factory backend allowlist. Names are
/// matched case-insensitively against declared task backends.
#[derive(Default)]
pub struct SpecialistInvokers {
    entries: Vec<(String, Box<dyn Invoker>)>,
}

impl SpecialistInvokers {
    pub fn new(entries: Vec<(String, Box<dyn Invoker>)>) -> Self {
        Self { entries }
    }

    pub fn get(&self, backend: &str) -> Option<&dyn Invoker> {
        self.entries
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(backend))
            .map(|(_, invoker)| invoker.as_ref())
    }
}

pub struct GrillRun {
    pub state: GrillState,
    pub last_checkpoint: PathBuf,
}

const SPECIALIST_POLICY: &str = "Answer only this task using evidence you can actually \
     observe. Do not claim verification you did not perform. Keep the report concise and \
     state unknowns explicitly.";

fn specialist_prompt(topic: &str, task: &WaveTask) -> String {
    serde_json::json!({
        "role": "specialist",
        "topic": topic,
        "specialty": task.specialty,
        "task": {
            "id": task.id,
            "question": task.question,
            "evidence": task.evidence,
            "stop": task.stop,
        },
        "policy": SPECIALIST_POLICY,
    })
    .to_string()
}

/// Dispatch every declared task concurrently under the wave deadline. A task
/// that outlives the deadline is reported as timed out; peers keep their results.
async fn dispatch_wave(
    call_timeout: u64,
    wave_deadline: u64,
    topic: &str,
    tasks: &[WaveTask],
    specialists: &SpecialistInvokers,
) -> anyhow::Result<Vec<InvocationReport>> {
    let deadline = tokio::time::Instant::now()
        .checked_add(std::time::Duration::from_secs(wave_deadline))
        .context("wave_deadline overflows monotonic clock Instant")?;
    let futures = tasks.iter().map(|task| {
        let prompt = specialist_prompt(topic, task);
        async move {
            let started = std::time::Instant::now();
            let invoker = match specialists.get(&task.backend) {
                Some(invoker) => invoker,
                None => {
                    return InvocationReport {
                        outcome: InvocationOutcome::Rejected,
                        diagnostic: Some(format!(
                            "Specialist backend '{}' is not registered",
                            task.backend
                        )),
                        ..InvocationReport::unknown(
                            &task.backend,
                            task.model.as_deref(),
                            AccessMode::ReadOnly,
                        )
                    }
                }
            };
            match tokio::time::timeout_at(
                deadline,
                invoker.invoke_report(
                    &prompt,
                    call_timeout,
                    AccessMode::ReadOnly,
                    task.model.as_deref(),
                ),
            )
            .await
            {
                Ok(report) => report,
                Err(_) => InvocationReport {
                    outcome: InvocationOutcome::TimedOut,
                    elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                    diagnostic: Some("Specialist wave deadline exceeded".into()),
                    ..InvocationReport::unknown(
                        &task.backend,
                        task.model.as_deref(),
                        AccessMode::ReadOnly,
                    )
                },
            }
        }
    });
    Ok(futures::future::join_all(futures).await)
}

async fn invoke_role_turn(
    state: &GrillState,
    role: Role,
    invoker: &dyn Invoker,
    checkpoints: &mut Checkpoints,
) -> anyhow::Result<(GrillState, PathBuf)> {
    let running = transition(state, Event::Begin)?;
    checkpoints.save(&running)?;
    let participant = running.config.participant(role);
    let prompt = running
        .turns
        .last()
        .context("Missing invocation prompt")?
        .prompt
        .clone();
    let report = invoker
        .invoke_request(&InvocationRequest {
            prompt: &prompt,
            timeout: running.config.timeout,
            access_mode: AccessMode::ReadOnly,
            model: participant.model.as_deref(),
            effort: participant.effort,
            provider: None,
            images: &[],
            json_schema: None,
            model_source: participant.model.as_deref().map(|_| "explicit"),
            effort_source: participant.effort.map(|_| "explicit"),
        })
        .await;
    let finished = transition(&running, Event::finish(report))?;
    let checkpoint = checkpoints.save(&finished)?;
    Ok((finished, checkpoint))
}

/// Linear grilling: no specialist wave is possible without a factory config.
pub async fn run_grilling(
    config: GrillConfig,
    griller: &dyn Invoker,
    respondent: &dyn Invoker,
    directory: &Path,
) -> anyhow::Result<GrillRun> {
    ensure!(
        config.factory.is_none(),
        "Factory grilling requires run_grilling_with_specialists"
    );
    run_grilling_with_specialists(
        config,
        griller,
        respondent,
        &SpecialistInvokers::default(),
        directory,
    )
    .await
}

fn validate_run_invokers(
    config: &GrillConfig,
    griller: &dyn Invoker,
    respondent: &dyn Invoker,
    specialists: &SpecialistInvokers,
) -> anyhow::Result<()> {
    griller
        .validate_request(&InvocationRequest {
            prompt: "",
            timeout: config.timeout,
            access_mode: AccessMode::ReadOnly,
            model: config.griller.model.as_deref(),
            effort: config.griller.effort,
            provider: None,
            images: &[],
            json_schema: None,
            model_source: None,
            effort_source: None,
        })
        .context("Griller model/effort selection is unsupported")?;
    respondent
        .validate_request(&InvocationRequest {
            prompt: "",
            timeout: config.timeout,
            access_mode: AccessMode::ReadOnly,
            model: config.respondent.model.as_deref(),
            effort: config.respondent.effort,
            provider: None,
            images: &[],
            json_schema: None,
            model_source: None,
            effort_source: None,
        })
        .context("Respondent model/effort selection is unsupported")?;
    ensure!(griller.is_available(), "Griller backend is unavailable");
    ensure!(
        respondent.is_available(),
        "Respondent backend is unavailable"
    );
    if let Some(factory) = &config.factory {
        for backend in &factory.specialist_backends {
            let invoker = specialists
                .get(backend)
                .with_context(|| format!("Specialist backend '{backend}' has no invoker"))?;
            ensure!(
                invoker.is_available(),
                "Specialist backend '{backend}' is unavailable"
            );
        }
    }
    Ok(())
}

async fn execute_wave_phase(
    state: &GrillState,
    specialists: &SpecialistInvokers,
    checkpoints: &mut Checkpoints,
) -> anyhow::Result<(GrillState, PathBuf)> {
    let tasks = state
        .waves
        .last()
        .context("Missing wave declaration")?
        .tasks
        .clone();
    // Validate every task model before spending any dispatch.
    let preflight = tasks.iter().try_for_each(|task| {
        let invoker = specialists
            .get(&task.backend)
            .with_context(|| format!("Specialist backend '{}' has no invoker", task.backend))?;
        invoker
            .validate_model(task.model.as_deref())
            .with_context(|| format!("Specialist task {} model selection is unsupported", task.id))
    });
    let next = match preflight {
        Err(error) => transition(state, Event::Refuse(error.to_string()))?,
        Ok(()) => {
            let running = transition(state, Event::Begin)?;
            // A crash during dispatch leaves an explicit in-flight wave
            // checkpoint; automatic resume is unsupported.
            checkpoints.save(&running)?;
            let factory = running
                .config
                .factory
                .as_ref()
                .context("Missing factory configuration")?;
            let reports = dispatch_wave(
                running.config.timeout,
                factory.wave_deadline,
                &running.config.topic,
                &tasks,
                specialists,
            )
            .await?;
            transition(&running, Event::WaveComplete(reports))?
        }
    };
    let checkpoint = checkpoints.save(&next)?;
    Ok((next, checkpoint))
}

/// At most config.exchanges * (3 + factory.max_specialists) direct calls in
/// factory mode; each role call uses the selected invoker timeout and the wave
/// shares one deadline. Provider-internal calls/tokens are not guaranteed.
pub async fn run_grilling_with_specialists(
    config: GrillConfig,
    griller: &dyn Invoker,
    respondent: &dyn Invoker,
    specialists: &SpecialistInvokers,
    directory: &Path,
) -> anyhow::Result<GrillRun> {
    let mut state = GrillState::new(config)?;
    validate_run_invokers(&state.config, griller, respondent, specialists)?;
    let mut checkpoints = Checkpoints::create(directory)?;
    let mut last_checkpoint = checkpoints.save(&state)?;
    loop {
        let (next, checkpoint) = match state.phase {
            Phase::Completed | Phase::Failed { .. } => {
                return Ok(GrillRun {
                    state,
                    last_checkpoint,
                })
            }
            Phase::Ready { role, .. } => {
                let invoker: &dyn Invoker = match role {
                    Role::Griller => griller,
                    Role::Respondent => respondent,
                };
                invoke_role_turn(&state, role, invoker, &mut checkpoints).await?
            }
            Phase::ReconcileReady { .. } => {
                invoke_role_turn(&state, Role::Respondent, respondent, &mut checkpoints).await?
            }
            Phase::WaveReady { .. } => {
                execute_wave_phase(&state, specialists, &mut checkpoints).await?
            }
            phase if phase.is_in_flight() => {
                bail!("Unexpected in-flight state; automatic resume is unsupported")
            }
            _ => unreachable!("All phases are covered above"),
        };
        state = next;
        last_checkpoint = checkpoint;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Clone)]
    struct Call {
        role: String,
        prompt: String,
        timeout: u64,
        access: AccessMode,
        model: Option<String>,
    }

    type Script = Arc<dyn Fn(&str) -> String + Send + Sync>;

    #[derive(Clone)]
    struct FakeInvoker {
        name: &'static str,
        calls: Arc<Mutex<Vec<Call>>>,
        outcome: InvocationOutcome,
        script: Option<Script>,
        delay_ms: Option<u64>,
        sabotage: Option<PathBuf>,
        checkpoint_directory: Option<PathBuf>,
    }

    #[async_trait]
    impl Invoker for FakeInvoker {
        async fn invoke(
            &self,
            _prompt: &str,
            _timeout: u64,
            _access: AccessMode,
            _model: Option<&str>,
        ) -> anyhow::Result<String> {
            bail!("The orchestrator must consume typed reports")
        }

        async fn invoke_report(
            &self,
            prompt: &str,
            timeout: u64,
            access: AccessMode,
            model: Option<&str>,
        ) -> InvocationReport {
            if let Some(directory) = &self.checkpoint_directory {
                let calls_before = self.calls.lock().unwrap().len();
                let path = directory.join(format!("checkpoint-{:06}.json", 1 + 2 * calls_before));
                let saved: GrillState = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                assert!(matches!(
                    saved.phase,
                    Phase::Invoking { .. } | Phase::ReconcileInvoking { .. }
                ));
                assert_eq!(saved.turns.last().unwrap().prompt, prompt);
                assert!(saved.turns.last().unwrap().report.is_none());
            }
            self.calls.lock().unwrap().push(Call {
                role: self.name.into(),
                prompt: prompt.into(),
                timeout,
                access,
                model: model.map(str::to_owned),
            });
            if let Some(path) = &self.sabotage {
                fs::write(path, "EXISTING CHECKPOINT").unwrap();
            }
            if let Some(delay) = self.delay_ms {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            let stdout = self
                .script
                .as_ref()
                .map(|script| script(prompt))
                .unwrap_or_else(|| format!("DIALOGUE from {}", self.name));
            InvocationReport {
                outcome: self.outcome,
                stdout,
                stderr: "PRIVATE STDERR".into(),
                diagnostic: Some("PRIVATE DIAGNOSTIC".into()),
                ..InvocationReport::unknown(self.name, model, access)
            }
        }

        fn name(&self) -> &str {
            self.name
        }
        fn is_available(&self) -> bool {
            true
        }
        fn validate_model(&self, model: Option<&str>) -> anyhow::Result<()> {
            ensure!(model != Some("unsupported"), "Unsupported fake model");
            Ok(())
        }
    }

    fn config() -> GrillConfig {
        GrillConfig {
            topic: "PRIVATE TOPIC".into(),
            griller: RoleParticipant {
                backend: "griller".into(),
                model: Some("chosen-g".into()),
                effort: None,
                instructions: "GRILLER SECRET INSTRUCTIONS".into(),
            },
            respondent: RoleParticipant {
                backend: "respondent".into(),
                model: Some("chosen-r".into()),
                effort: None,
                instructions: "RESPONDENT SECRET INSTRUCTIONS".into(),
            },
            exchanges: 2,
            timeout: 7,
            factory: None,
        }
    }

    fn factory(backends: &[&str], max_specialists: u32, wave_deadline: u64) -> FactoryConfig {
        FactoryConfig {
            specialist_backends: backends.iter().map(|backend| (*backend).into()).collect(),
            max_specialists,
            wave_deadline,
        }
    }

    fn fakes(directory: &Path) -> (FakeInvoker, FakeInvoker, Arc<Mutex<Vec<Call>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let make = |name| FakeInvoker {
            name,
            calls: calls.clone(),
            outcome: InvocationOutcome::Succeeded,
            script: None,
            delay_ms: None,
            sabotage: None,
            checkpoint_directory: Some(directory.to_path_buf()),
        };
        (make("griller"), make("respondent"), calls)
    }

    fn specialist(name: &'static str, calls: &Arc<Mutex<Vec<Call>>>) -> FakeInvoker {
        FakeInvoker {
            name,
            calls: calls.clone(),
            outcome: InvocationOutcome::Succeeded,
            script: None,
            delay_ms: None,
            sabotage: None,
            checkpoint_directory: None,
        }
    }

    fn declaration(tasks: serde_json::Value) -> String {
        format!(
            "DRAFT ANSWER\n```{fence}\n{body}\n```\n",
            fence = crate::orchestrator::wave::WAVE_FENCE_INFO,
            body = serde_json::json!({"schema_version": 1, "tasks": tasks})
        )
    }

    fn two_backends(calls: &Arc<Mutex<Vec<Call>>>) -> SpecialistInvokers {
        SpecialistInvokers::new(vec![
            (
                "specialist-a".into(),
                Box::new(specialist("specialist-a", calls)),
            ),
            (
                "specialist-b".into(),
                Box::new(specialist("specialist-b", calls)),
            ),
        ])
    }

    #[tokio::test]
    async fn sequential_calls_have_limits_models_and_private_checkpoints() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (griller, respondent, calls) = fakes(&directory);
        let run = run_grilling(config(), &griller, &respondent, &directory)
            .await
            .unwrap();
        assert_eq!(run.state.phase, Phase::Completed);
        let calls = calls.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.role.as_str())
                .collect::<Vec<_>>(),
            ["griller", "respondent", "griller", "respondent"]
        );
        assert!(calls
            .iter()
            .all(|call| call.timeout == 7 && call.access == AccessMode::ReadOnly));
        assert_eq!(calls[0].model.as_deref(), Some("chosen-g"));
        assert_eq!(calls[1].model.as_deref(), Some("chosen-r"));
        assert!(!calls[1].prompt.contains("GRILLER SECRET INSTRUCTIONS"));
        assert!(!calls[2].prompt.contains("RESPONDENT SECRET INSTRUCTIONS"));
        assert!(!calls[1].prompt.contains("PRIVATE STDERR"));
        assert!(calls[1].prompt.contains("DIALOGUE from griller"));
        assert_eq!(
            fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 9);
        for entry in fs::read_dir(&directory).unwrap() {
            assert_eq!(
                entry.unwrap().metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let saved: GrillState =
            serde_json::from_slice(&fs::read(run.last_checkpoint).unwrap()).unwrap();
        assert_eq!(saved.phase, Phase::Completed);
        assert_eq!(saved.turns.len(), 4);
        assert_eq!(saved.schema_version, 2);
    }

    #[tokio::test]
    async fn invalid_respondent_model_is_rejected_before_griller_spend() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (griller, respondent, calls) = fakes(&directory);
        let config = GrillConfig {
            respondent: RoleParticipant {
                model: Some("unsupported".into()),
                ..config().respondent
            },
            ..config()
        };
        assert!(run_grilling(config, &griller, &respondent, &directory)
            .await
            .is_err());
        assert!(calls.lock().unwrap().is_empty());
        assert!(!directory.exists());
    }

    #[tokio::test]
    async fn failures_stop_and_preserve_failed_slots() {
        for (role, outcome, count) in [
            (Role::Griller, InvocationOutcome::TimedOut, 1),
            (Role::Griller, InvocationOutcome::Rejected, 1),
            (Role::Respondent, InvocationOutcome::Failed, 2),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let directory = temp.path().join("run");
            let (mut griller, mut respondent, calls) = fakes(&directory);
            match role {
                Role::Griller => griller.outcome = outcome,
                Role::Respondent => respondent.outcome = outcome,
            }
            let run = run_grilling(config(), &griller, &respondent, &directory)
                .await
                .unwrap();
            assert_eq!(run.state.phase, Phase::Failed { exchange: 1, role });
            assert_eq!(calls.lock().unwrap().len(), count);
            let saved: GrillState =
                serde_json::from_slice(&fs::read(run.last_checkpoint).unwrap()).unwrap();
            assert_eq!(
                saved.turns.last().unwrap().report.as_ref().unwrap().outcome,
                outcome
            );
            assert_eq!(
                saved.turns.last().unwrap().report.as_ref().unwrap().stderr,
                "PRIVATE STDERR"
            );
        }
    }

    #[tokio::test]
    async fn persistence_failure_stops_and_never_clobbers() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (mut griller, respondent, calls) = fakes(&directory);
        let collision = directory.join("checkpoint-000002.json");
        griller.sabotage = Some(collision.clone());
        assert!(run_grilling(config(), &griller, &respondent, &directory)
            .await
            .is_err());
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(
            fs::read_to_string(collision).unwrap(),
            "EXISTING CHECKPOINT"
        );
        let saved: GrillState =
            serde_json::from_slice(&fs::read(directory.join("checkpoint-000001.json")).unwrap())
                .unwrap();
        assert!(matches!(
            saved.phase,
            Phase::Invoking {
                role: Role::Griller,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn existing_run_symlink_and_missing_parent_make_no_calls() {
        let temp = tempfile::tempdir().unwrap();
        let existing = temp.path().join("existing");
        fs::create_dir(&existing).unwrap();
        fs::write(existing.join("sentinel"), "KEEP").unwrap();
        let link = temp.path().join("link");
        symlink(&existing, &link).unwrap();
        for directory in [existing.clone(), link, temp.path().join("absent/run")] {
            let (griller, respondent, calls) = fakes(&directory);
            assert!(run_grilling(config(), &griller, &respondent, &directory)
                .await
                .is_err());
            assert!(calls.lock().unwrap().is_empty());
        }
        assert_eq!(
            fs::read_to_string(existing.join("sentinel")).unwrap(),
            "KEEP"
        );
    }

    #[test]
    fn bounds_and_transition_order_are_checked_without_mutating_input() {
        for config in [
            GrillConfig {
                exchanges: 0,
                ..config()
            },
            GrillConfig {
                exchanges: u32::MAX,
                ..config()
            },
            GrillConfig {
                timeout: 0,
                ..config()
            },
            GrillConfig {
                factory: Some(factory(&[], 8, 600)),
                ..config()
            },
            GrillConfig {
                factory: Some(factory(&["specialist-a"], 0, 600)),
                ..config()
            },
            GrillConfig {
                factory: Some(factory(&["specialist-a"], 17, 600)),
                ..config()
            },
            GrillConfig {
                factory: Some(factory(&["specialist-a"], 8, 0)),
                ..config()
            },
            GrillConfig {
                exchanges: u32::MAX,
                factory: Some(factory(&["specialist-a"], 16, 600)),
                ..config()
            },
        ] {
            assert!(GrillState::new(config).is_err());
        }
        let state = GrillState::new(config()).unwrap();
        assert!(transition(
            &state,
            Event::finish(InvocationReport::unknown(
                "griller",
                None,
                AccessMode::ReadOnly
            ))
        )
        .is_err());
        assert!(transition(&state, Event::WaveComplete(Vec::new())).is_err());
        assert!(transition(&state, Event::Refuse("no wave".into())).is_err());
        let running = transition(&state, Event::Begin).unwrap();
        assert!(state.turns.is_empty());
        assert!(transition(&running, Event::Begin).is_err());
        let failed = transition(
            &running,
            Event::finish(InvocationReport::unknown(
                "griller",
                None,
                AccessMode::ReadOnly,
            )),
        )
        .unwrap();
        assert!(transition(&failed, Event::Begin).is_err());
    }

    #[tokio::test]
    async fn public_projection_separates_dialogue_from_private_control_and_diagnostics() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (griller, respondent, _) = fakes(&directory);
        let run = run_grilling(config(), &griller, &respondent, &directory)
            .await
            .unwrap();
        let status = serde_json::to_string(&run.state.public_projection(false)).unwrap();
        assert!(!status.contains("DIALOGUE"));
        let dialogue = serde_json::to_string(&run.state.public_projection(true)).unwrap();
        assert!(dialogue.contains("DIALOGUE from griller"));
        assert!(dialogue.contains("DIALOGUE from respondent"));
        for private in [
            "PRIVATE TOPIC",
            "SECRET INSTRUCTIONS",
            "PRIVATE STDERR",
            "PRIVATE DIAGNOSTIC",
            "chosen-g",
        ] {
            assert!(!status.contains(private));
            assert!(!dialogue.contains(private));
        }
    }

    #[tokio::test]
    async fn factory_wave_dispatches_round_robin_and_reconciles_without_draft_leakage() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (mut griller, mut respondent, calls) = fakes(&directory);
        griller.checkpoint_directory = None;
        respondent.checkpoint_directory = None;
        respondent.script = Some(Arc::new(|prompt: &str| {
            if prompt.contains("specialist_wave_protocol") && !prompt.contains("\"exchange\":2") {
                declaration(serde_json::json!([
                    {"id": "R-001", "specialty": "explicit route", "question": "Q1", "evidence": "E1", "backend": "specialist-b"},
                    {"id": "R-002", "specialty": "assigned route", "question": "Q2", "evidence": "E2"},
                    {"id": "R-003", "specialty": "assigned route", "question": "Q3", "evidence": "E3"}
                ]))
            } else if prompt.contains("\"specialist_wave\"") {
                "FINAL ANSWER: reconciled R-001 R-002 R-003".into()
            } else {
                "PLAIN ANSWER from respondent".into()
            }
        }));
        let specialists = two_backends(&calls);
        let config = GrillConfig {
            exchanges: 2,
            factory: Some(factory(&["specialist-a", "specialist-b"], 4, 30)),
            ..config()
        };
        let run =
            run_grilling_with_specialists(config, &griller, &respondent, &specialists, &directory)
                .await
                .unwrap();
        assert_eq!(run.state.phase, Phase::Completed);
        assert_eq!(run.state.waves.len(), 1);
        let wave = &run.state.waves[0];
        assert!(wave.dispatched);
        assert!(wave.declaration_error.is_none());
        assert_eq!(
            wave.tasks
                .iter()
                .map(|task| task.backend.as_str())
                .collect::<Vec<_>>(),
            ["specialist-b", "specialist-b", "specialist-a"]
        );
        assert!(wave.reports.iter().all(|report| report.is_some()));
        assert_eq!(
            fs::read_dir(&directory).unwrap().count(),
            13,
            "one initial, five begin/finish pairs, one declare/dispatch pair"
        );
        let declaring: GrillState =
            serde_json::from_slice(&fs::read(directory.join("checkpoint-000005.json")).unwrap())
                .unwrap();
        assert!(matches!(
            declaring.phase,
            Phase::WaveInvoking { exchange: 1 }
        ));
        assert_eq!(declaring.waves[0].tasks.len(), 3);
        assert!(declaring.waves[0].reports.iter().all(Option::is_none));
        let calls = calls.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.role.as_str())
                .collect::<Vec<_>>(),
            [
                "griller",
                "respondent",
                "specialist-b",
                "specialist-b",
                "specialist-a",
                "respondent",
                "griller",
                "respondent"
            ]
        );
        for call in calls
            .iter()
            .filter(|call| call.role.starts_with("specialist"))
        {
            assert!(call.prompt.contains("\"role\":\"specialist\""));
            assert!(!call.prompt.contains("DRAFT ANSWER"));
            assert!(call.prompt.contains("PRIVATE TOPIC"));
        }
        let second_griller = calls
            .iter()
            .find(|call| call.role == "griller" && call.prompt.contains("\"exchange\":2"))
            .unwrap();
        assert!(second_griller.prompt.contains("FINAL ANSWER"));
        assert!(!second_griller.prompt.contains("DRAFT ANSWER"));
        let reconciliation = calls
            .iter()
            .find(|call| call.role == "respondent" && call.prompt.contains("\"specialist_wave\""))
            .unwrap();
        assert!(reconciliation.prompt.contains("DIALOGUE from specialist-a"));
        assert!(reconciliation.prompt.contains("\"outcome\":\"succeeded\""));
        let public = serde_json::to_string(&run.state.public_projection(false)).unwrap();
        assert!(!public.contains("DRAFT ANSWER"));
        assert!(!public.contains("FINAL ANSWER"));
        assert!(!public.contains("DIALOGUE from specialist"));
        assert!(public.contains("\"id\":\"R-001\""));
        assert!(public.contains("\"dispatched\":true"));
        let dialogue = serde_json::to_string(&run.state.public_projection(true)).unwrap();
        assert!(dialogue.contains("FINAL ANSWER"));
        assert!(dialogue.contains("DIALOGUE from specialist-a"));
        assert!(!dialogue.contains("DRAFT ANSWER"));
    }

    #[tokio::test]
    async fn malformed_declaration_is_refused_and_reconciled_without_dispatch() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (mut griller, mut respondent, calls) = fakes(&directory);
        griller.checkpoint_directory = None;
        respondent.checkpoint_directory = None;
        respondent.script = Some(Arc::new(|prompt: &str| {
            if prompt.contains("specialist_wave_protocol") {
                "DRAFT ANSWER\n```gptengage-wave\n{not json}\n```\n".into()
            } else {
                "FINAL: declaration was refused".into()
            }
        }));
        let specialists = two_backends(&calls);
        let config = GrillConfig {
            exchanges: 1,
            factory: Some(factory(&["specialist-a"], 4, 30)),
            ..config()
        };
        let run =
            run_grilling_with_specialists(config, &griller, &respondent, &specialists, &directory)
                .await
                .unwrap();
        assert_eq!(run.state.phase, Phase::Completed);
        let wave = &run.state.waves[0];
        assert!(!wave.dispatched);
        assert!(wave
            .declaration_error
            .as_deref()
            .unwrap()
            .contains("not valid JSON"));
        assert!(wave.tasks.is_empty());
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert!(calls
            .iter()
            .all(|call| !call.role.starts_with("specialist")));
        let reconciliation = calls
            .iter()
            .find(|call| call.role == "respondent" && call.prompt.contains("\"specialist_wave\""))
            .unwrap();
        assert!(reconciliation.prompt.contains("refused before dispatch"));
    }

    #[tokio::test]
    async fn out_of_allowlist_backend_is_refused_before_dispatch() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (mut griller, mut respondent, calls) = fakes(&directory);
        griller.checkpoint_directory = None;
        respondent.checkpoint_directory = None;
        respondent.script = Some(Arc::new(|prompt: &str| {
            if prompt.contains("specialist_wave_protocol") {
                declaration(serde_json::json!([
                    {"id": "R-001", "specialty": "s", "question": "q", "evidence": "e", "backend": "codex"}
                ]))
            } else {
                "FINAL: refused".into()
            }
        }));
        let specialists = two_backends(&calls);
        let config = GrillConfig {
            exchanges: 1,
            factory: Some(factory(&["specialist-a", "specialist-b"], 4, 30)),
            ..config()
        };
        let run =
            run_grilling_with_specialists(config, &griller, &respondent, &specialists, &directory)
                .await
                .unwrap();
        assert_eq!(run.state.phase, Phase::Completed);
        let wave = &run.state.waves[0];
        assert!(!wave.dispatched);
        assert!(wave
            .declaration_error
            .as_deref()
            .unwrap()
            .contains("outside the configured allowlist"));
        assert!(calls
            .lock()
            .unwrap()
            .iter()
            .all(|call| !call.role.starts_with("specialist")));
    }

    #[tokio::test]
    async fn unsupported_task_model_is_refused_before_any_dispatch() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (mut griller, mut respondent, calls) = fakes(&directory);
        griller.checkpoint_directory = None;
        respondent.checkpoint_directory = None;
        respondent.script = Some(Arc::new(|prompt: &str| {
            if prompt.contains("specialist_wave_protocol") {
                declaration(serde_json::json!([
                    {"id": "R-001", "specialty": "s", "question": "q", "evidence": "e", "model": "unsupported"}
                ]))
            } else {
                "FINAL: refused".into()
            }
        }));
        let specialists = two_backends(&calls);
        let config = GrillConfig {
            exchanges: 1,
            factory: Some(factory(&["specialist-a"], 4, 30)),
            ..config()
        };
        let run =
            run_grilling_with_specialists(config, &griller, &respondent, &specialists, &directory)
                .await
                .unwrap();
        assert_eq!(run.state.phase, Phase::Completed);
        let wave = &run.state.waves[0];
        assert!(!wave.dispatched);
        assert_eq!(
            wave.tasks.len(),
            1,
            "the refused declaration stays auditable"
        );
        assert!(wave.reports.iter().all(Option::is_none));
        assert!(wave
            .declaration_error
            .as_deref()
            .unwrap()
            .contains("model selection is unsupported"));
        assert!(calls
            .lock()
            .unwrap()
            .iter()
            .all(|call| !call.role.starts_with("specialist")));
    }

    #[tokio::test]
    async fn wave_deadline_marks_unfinished_specialists_timed_out_and_reconciles() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (mut griller, mut respondent, calls) = fakes(&directory);
        griller.checkpoint_directory = None;
        respondent.checkpoint_directory = None;
        respondent.script = Some(Arc::new(|prompt: &str| {
            if prompt.contains("specialist_wave_protocol") {
                declaration(serde_json::json!([
                    {"id": "R-001", "specialty": "slow", "question": "q", "evidence": "e"}
                ]))
            } else {
                "FINAL: one task timed out".into()
            }
        }));
        let mut slow = specialist("specialist-a", &calls);
        slow.delay_ms = Some(2000);
        let specialists = SpecialistInvokers::new(vec![("specialist-a".into(), Box::new(slow))]);
        let config = GrillConfig {
            exchanges: 1,
            factory: Some(factory(&["specialist-a"], 4, 1)),
            ..config()
        };
        let run =
            run_grilling_with_specialists(config, &griller, &respondent, &specialists, &directory)
                .await
                .unwrap();
        assert_eq!(run.state.phase, Phase::Completed);
        let report = run.state.waves[0].reports[0].as_ref().unwrap();
        assert_eq!(report.outcome, InvocationOutcome::TimedOut);
        assert!(report
            .diagnostic
            .as_deref()
            .unwrap()
            .contains("wave deadline"));
    }

    #[tokio::test]
    async fn failed_specialist_is_reconciled_without_leaking_private_diagnostics() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (mut griller, mut respondent, calls) = fakes(&directory);
        griller.checkpoint_directory = None;
        respondent.checkpoint_directory = None;
        respondent.script = Some(Arc::new(|prompt: &str| {
            if prompt.contains("specialist_wave_protocol") {
                declaration(serde_json::json!([
                    {"id": "R-001", "specialty": "a", "question": "q1", "evidence": "e1"},
                    {"id": "R-002", "specialty": "b", "question": "q2", "evidence": "e2"}
                ]))
            } else {
                "FINAL: partial evidence".into()
            }
        }));
        let mut failing = specialist("specialist-b", &calls);
        failing.outcome = InvocationOutcome::Failed;
        let specialists = SpecialistInvokers::new(vec![
            (
                "specialist-a".into(),
                Box::new(specialist("specialist-a", &calls)),
            ),
            ("specialist-b".into(), Box::new(failing)),
        ]);
        let config = GrillConfig {
            exchanges: 1,
            factory: Some(factory(&["specialist-a", "specialist-b"], 4, 30)),
            ..config()
        };
        let run =
            run_grilling_with_specialists(config, &griller, &respondent, &specialists, &directory)
                .await
                .unwrap();
        assert_eq!(run.state.phase, Phase::Completed);
        assert_eq!(
            run.state.waves[0].reports[1].as_ref().unwrap().outcome,
            InvocationOutcome::Failed
        );
        let calls = calls.lock().unwrap();
        let reconciliation = calls
            .iter()
            .find(|call| call.role == "respondent" && call.prompt.contains("\"specialist_wave\""))
            .unwrap();
        assert!(reconciliation.prompt.contains("\"outcome\":\"failed\""));
        assert!(!reconciliation.prompt.contains("DIALOGUE from specialist-b"));
        assert!(!reconciliation.prompt.contains("PRIVATE STDERR"));
        assert!(!reconciliation.prompt.contains("PRIVATE DIAGNOSTIC"));
    }

    #[tokio::test]
    async fn factory_mode_keeps_linear_answers_when_no_wave_is_declared() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("run");
        let (griller, respondent, calls) = fakes(&directory);
        let specialists = two_backends(&calls);
        let config = GrillConfig {
            exchanges: 1,
            factory: Some(factory(&["specialist-a"], 4, 30)),
            ..config()
        };
        let run =
            run_grilling_with_specialists(config, &griller, &respondent, &specialists, &directory)
                .await
                .unwrap();
        assert_eq!(run.state.phase, Phase::Completed);
        assert!(run.state.waves.is_empty());
        let calls = calls.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.role.as_str())
                .collect::<Vec<_>>(),
            ["griller", "respondent"]
        );
    }
}
