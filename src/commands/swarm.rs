//! Local, foreground swarm control. Only the runner writes the manifest.
use super::spec::parse_target_kv;
use crate::invokers::{
    get_invoker_with_config, AccessMode, InvocationOutcome, InvocationReport, InvocationRequest,
};
use crate::orchestrator::swarm::{Manifest, Plan, Spec, State, Target};
use crate::ConfigManager;
use anyhow::{ensure, Context, Result};
use futures::{stream, FutureExt, StreamExt};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Action,
    #[arg(long,global=true,default_value="text",value_parser=["text","json"])]
    output: String,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Print a graph without spawning workers or writing state.
    Plan(Input),
    /// Persist a simulation unless --execute is explicit.
    Run {
        #[command(flatten)]
        input: Input,
        /// New directory dedicated to this run.
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long, conflicts_with = "dry_run")]
        execute: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Read the last snapshot without inferring process liveness.
    Status {
        #[arg(long)]
        state_dir: PathBuf,
    },
    /// Request cooperative cancellation. Never signal a recorded PID.
    Stop {
        #[arg(long)]
        state_dir: PathBuf,
    },
}

#[derive(clap::Args)]
struct Input {
    #[arg(long,conflicts_with_all=["target","prompt","timeout","deadline","concurrency","persistent","topology"])]
    spec_file: Option<PathBuf>,
    /// Bare CLI or cli=...,model=...,effort=...,provider=...,access=ro|rw.
    #[arg(long)]
    target: Vec<String>,
    #[arg(long)]
    prompt: Option<String>,
    #[arg(long)]
    concurrency: Option<usize>,
    /// Per-worker seconds.
    #[arg(long)]
    timeout: Option<u64>,
    /// Global wall seconds.
    #[arg(long)]
    deadline: Option<u64>,
    #[arg(long)]
    topology: Option<String>,
    #[arg(long)]
    persistent: bool,
}

impl Input {
    fn load(self) -> Result<Spec> {
        let mut spec = if let Some(path) = self.spec_file {
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            let targets = self
                .target
                .iter()
                .map(|raw| {
                    let t = parse_target_kv(raw)?;
                    ensure!(
                        t.session.is_none() && t.persona.is_none(),
                        "sessions and personas are unsupported"
                    );
                    Ok(Target {
                        cli: t.cli,
                        model: t.model,
                        effort: t.effort,
                        provider: t.provider,
                        access: t.access,
                        worktree: None,
                    })
                })
                .collect::<Result<_>>()?;
            Spec {
                version: 1,
                topology: self.topology,
                targets,
                concurrency: self.concurrency,
                timeout: self.timeout,
                deadline: self.deadline,
                persistent: self.persistent,
                prompt: self.prompt.unwrap_or_default(),
            }
        };
        for target in &mut spec.targets {
            let access = *target.access.get_or_insert(AccessMode::ReadOnly);
            if target.worktree.is_some() || access == AccessMode::WorkspaceWrite {
                let path = target
                    .worktree
                    .as_deref()
                    .unwrap_or(Path::new("."))
                    .canonicalize()?;
                ensure!(path.is_dir(), "worktree must be a directory");
                let root = path
                    .ancestors()
                    .find(|p| p.join(".git").exists())
                    .context("worktree must belong to a checkout")?;
                target.worktree = Some(root.to_owned());
            }
        }
        Ok(spec)
    }
}

fn persist(dir: &Path, m: &Manifest) -> Result<()> {
    let tmp = dir.join("manifest.tmp");
    let mut file = fs::File::create_new(&tmp)?;
    serde_json::to_writer_pretty(&mut file, m)?;
    file.sync_all()?;
    fs::rename(tmp, dir.join("manifest.json"))?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn snapshot(dir: &Path, stop: bool) -> Result<Manifest> {
    let mut m: Manifest = serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
    ensure!(m.version == 1, "unknown manifest version");
    let marker = dir.join("stop");
    if stop && m.state == State::Running {
        match fs::File::create_new(&marker) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
    }
    m.stop_requested = marker.try_exists()?;
    Ok(m)
}

async fn execute(dir: &Path, m: &mut Manifest, prompt: &str, config: &ConfigManager) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(m.plan.deadline);
    let timeout = m.plan.timeout;
    let targets = m
        .plan
        .workers
        .iter()
        .map(|w| w.target.clone())
        .collect::<Vec<_>>();
    let tasks = stream::iter(targets.into_iter().enumerate())
        .map(|(index, target)| async move {
            let invoker =
                get_invoker_with_config(&target.cli, config).context("missing built-in adapter")?;
            let mut request = InvocationRequest::simple(
                prompt,
                timeout,
                AccessMode::ReadOnly,
                target.model.as_deref(),
            );
            request.effort = target.effort;
            request.provider = target.provider.as_deref();
            if dir.join("stop").try_exists()? || Instant::now() >= end {
                return Ok::<_, anyhow::Error>((index, None));
            }
            Ok((index, Some(invoker.invoke_request(&request).await)))
        })
        .buffer_unordered(m.plan.concurrency);
    collect_reports(dir, m, end, tasks).await
}

type WorkerResult = Result<(usize, Option<InvocationReport>)>;

async fn collect_reports(
    dir: &Path,
    m: &mut Manifest,
    end: Instant,
    mut tasks: impl futures::Stream<Item = WorkerResult> + Unpin,
) -> Result<()> {
    // The futures own their child guards. Dropping the stream cancels in-flight
    // calls without leaving detached Tokio tasks behind.
    let terminal = loop {
        if dir.join("stop").try_exists()? {
            break State::Stopped;
        }
        let item = tokio::select! {
            biased;
            _ = tokio::time::sleep_until(end) => break State::DeadlineExceeded,
            _ = tokio::time::sleep(Duration::from_millis(100)) => continue,
            result = tasks.next() => result,
        };
        let Some(item) = item else {
            let success = m
                .plan
                .workers
                .iter()
                .all(|w| w.outcome == Some(InvocationOutcome::Succeeded));
            break if success {
                State::Completed
            } else {
                State::Failed
            };
        };
        let (index, report) = item?;
        let Some(report) = report else {
            break if dir.join("stop").try_exists()? {
                State::Stopped
            } else {
                State::DeadlineExceeded
            };
        };
        record_report(dir, m, index, report)?;
    };

    // A cancellation signal or a skipped launch can win the race with a
    // completed call. Poll only immediately available results. The launch
    // guard above also applies when buffer_unordered refills during draining.
    if matches!(terminal, State::Stopped | State::DeadlineExceeded) {
        while let Some(Some(item)) = tasks.next().now_or_never() {
            if let (index, Some(report)) = item? {
                record_report(dir, m, index, report)?;
            }
        }
    }
    drop(tasks);
    m.state = terminal;
    m.stop_requested = dir.join("stop").try_exists()?;
    persist(dir, m)
}

fn record_report(
    dir: &Path,
    m: &mut Manifest,
    index: usize,
    report: InvocationReport,
) -> Result<()> {
    fs::write(dir.join(format!("worker-{index}.txt")), report.stdout)?;
    let worker = &mut m.plan.workers[index];
    worker.outcome = Some(report.outcome);
    worker.effective_model = report.effective_model;
    persist(dir, m)
}

pub async fn run(args: Args) -> Result<()> {
    let (manifest, check) = match args.action {
        Action::Status { state_dir } => (snapshot(&state_dir, false)?, false),
        Action::Stop { state_dir } => (snapshot(&state_dir, true)?, false),
        Action::Plan(input) => {
            let plan = input.load()?.plan("RUN")?;
            if args.output == "json" {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else {
                print_plan(&plan);
            }
            return Ok(());
        }
        Action::Run {
            input,
            state_dir,
            execute: live,
            ..
        } => {
            let mut spec = input.load()?;
            let prompt = std::mem::take(&mut spec.prompt);
            let run_id = format!(
                "{}-{}",
                std::process::id(),
                jiff::Timestamp::now().as_nanosecond()
            );
            let plan = spec.plan(&run_id)?;
            plan.admit(live)?;
            ensure!(
                !live || !prompt.trim().is_empty(),
                "execution requires a prompt"
            );
            let config = live.then(ConfigManager::new).transpose()?;
            let mut m = Manifest {
                version: 1,
                run_id,
                state: if live { State::Running } else { State::DryRun },
                stop_requested: false,
                plan,
            };
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder
                .create(&state_dir)
                .context("state-dir must be a new run directory")?;
            persist(&state_dir, &m)?;
            if let Some(config) = config {
                execute(&state_dir, &mut m, &prompt, &config).await?;
            }
            (m, live)
        }
    };
    if args.output == "json" {
        println!("{}", serde_json::to_string_pretty(&manifest)?);
    } else {
        println!(
            "Run {}  {:?}  stop requested = {}",
            manifest.run_id, manifest.state, manifest.stop_requested
        );
        print_plan(&manifest.plan);
    }
    ensure!(
        !check || manifest.state == State::Completed,
        "swarm did not complete successfully"
    );
    Ok(())
}

fn print_plan(plan: &Plan) {
    println!(
        "{}  up to {} calls, {} concurrent, {}s per worker, {}s total",
        plan.topology, plan.max_calls, plan.concurrency, plan.timeout, plan.deadline
    );
    println!(
        "Cost {}. Recommendation: {}.",
        plan.cost, plan.recommendation
    );
    println!("GPTQueue bindings are proposed only.");
    for worker in &plan.workers {
        let target = &worker.target;
        let model = target.model.as_deref().unwrap_or("default");
        let outcome = worker
            .outcome
            .map_or_else(|| "no result".into(), |value| format!("{value:?}"));
        println!(
            "controller -> {} ({}, {}) -> join  [{}]  {}",
            target.cli,
            model,
            worker.mailbox,
            outcome,
            target
                .worktree
                .as_deref()
                .unwrap_or(Path::new("."))
                .display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_drains_ready_reports_without_waiting_for_unfinished_workers() -> Result<()>
    {
        for terminal in [State::Stopped, State::DeadlineExceeded] {
            let tmp = tempfile::tempdir()?;
            let dir = tmp.path();
            let spec: Spec = serde_json::from_value(serde_json::json!({
                "version": 1,
                "targets": [{"cli":"codex"},{"cli":"codex"},{"cli":"codex"},{"cli":"codex"}]
            }))?;
            let mut manifest = Manifest {
                version: 1,
                run_id: "test".into(),
                state: State::Running,
                stop_requested: false,
                plan: spec.plan("test")?,
            };
            let end = if terminal == State::Stopped {
                fs::write(dir.join("stop"), "")?;
                Instant::now() + Duration::from_secs(60)
            } else {
                Instant::now() - Duration::from_secs(1)
            };

            let mut report = InvocationReport::unknown("codex", None, AccessMode::ReadOnly);
            report.outcome = InvocationOutcome::Succeeded;
            report.stdout = "finished".into();
            report.effective_model = Some("observed".into());
            let mut failure = report.clone();
            failure.outcome = InvocationOutcome::Failed;
            failure.stdout = "partial".into();

            // A skipped queued worker can be yielded between two ready reports.
            // The last worker never resolves and must not delay cancellation.
            let tasks =
                stream::iter([Ok((2, Some(report))), Ok((1, None)), Ok((0, Some(failure)))])
                    .chain(stream::pending());
            tokio::time::timeout(
                Duration::from_secs(2),
                collect_reports(dir, &mut manifest, end, tasks),
            )
            .await??;

            let saved = snapshot(dir, false)?;
            assert_eq!(saved.state, terminal);
            let workers = saved.plan.workers;
            assert_eq!(workers[2].outcome, Some(InvocationOutcome::Succeeded));
            assert_eq!(workers[2].effective_model.as_deref(), Some("observed"));
            assert_eq!(workers[0].outcome, Some(InvocationOutcome::Failed));
            assert_eq!(fs::read_to_string(dir.join("worker-2.txt"))?, "finished");
            assert_eq!(fs::read_to_string(dir.join("worker-0.txt"))?, "partial");
            for index in [1, 3] {
                assert_eq!(workers[index].outcome, None);
                assert!(!dir.join(format!("worker-{index}.txt")).exists());
            }
        }
        Ok(())
    }
}
