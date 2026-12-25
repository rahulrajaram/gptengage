//! Pure fanout planning over normalized checkout roots.
use crate::invokers::{AccessMode, EffortLevel, InvocationOutcome};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub cli: String,
    pub model: Option<String>,
    pub effort: Option<EffortLevel>,
    pub provider: Option<String>,
    pub access: Option<AccessMode>,
    pub worktree: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub version: u32,
    pub topology: Option<String>,
    pub concurrency: Option<usize>,
    pub timeout: Option<u64>,
    pub deadline: Option<u64>,
    #[serde(default)]
    pub persistent: bool,
    #[serde(default)]
    pub prompt: String,
    pub targets: Vec<Target>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Plan {
    pub topology: String,
    pub concurrency: usize,
    pub timeout: u64,
    pub deadline: u64,
    pub persistent: bool,
    pub max_calls: usize,
    pub cost: String,
    pub recommendation: String,
    pub gptqueue_bound: bool,
    pub workers: Vec<Worker>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Worker {
    pub target: Target,
    pub mailbox: String,
    pub outcome: Option<InvocationOutcome>,
    pub effective_model: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    DryRun,
    Running,
    Completed,
    Failed,
    Stopped,
    DeadlineExceeded,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub run_id: String,
    pub state: State,
    pub stop_requested: bool,
    pub plan: Plan,
}

impl Spec {
    /// Callers resolve worktree paths before planning. Only the caller owns I/O.
    pub fn plan(self, run_id: &str) -> Result<Plan> {
        let topology = self.topology.unwrap_or_else(|| "fanout".into());
        ensure!(topology == "fanout", "only fanout is supported");
        let concurrency = self.concurrency.unwrap_or(2);
        let timeout = self.timeout.unwrap_or(120);
        let deadline = self.deadline.unwrap_or(300);
        ensure!(
            (1..=16).contains(&concurrency),
            "concurrency must be 1..=16"
        );
        ensure!(
            (1..=86400).contains(&timeout) && (1..=86400).contains(&deadline),
            "timeout and deadline must be 1..=86400 seconds"
        );
        ensure!(
            self.version == 1 && (1..=64).contains(&self.targets.len()),
            "expected swarm version 1 with 1..=64 targets"
        );
        let homogeneous = self.targets.iter().all(|t| t.cli == self.targets[0].cli);
        let mut writers: Vec<&PathBuf> = Vec::new();
        for target in &self.targets {
            ensure!(
                matches!(
                    target.cli.as_str(),
                    "codex" | "opencode" | "agy" | "pi" | "claude"
                ),
                "unsupported CLI {}",
                target.cli
            );
            if target.access == Some(AccessMode::WorkspaceWrite) {
                let root = target
                    .worktree
                    .as_ref()
                    .filter(|p| p.is_absolute())
                    .ok_or_else(|| anyhow::anyhow!("writer requires an absolute checkout root"))?;
                ensure!(
                    !writers
                        .iter()
                        .any(|p| root.starts_with(p) || p.starts_with(root)),
                    "overlapping writer checkouts: {}",
                    root.display()
                );
                writers.push(root);
            }
        }
        Ok(Plan {
            topology,
            concurrency,
            timeout,
            deadline,
            persistent: self.persistent,
            max_calls: self.targets.len(),
            cost: "unknown (top-level calls only)".into(),
            recommendation: if homogeneous {
                "prefer native subagents"
            } else {
                "use gptengage for mixed CLIs"
            }
            .into(),
            gptqueue_bound: false,
            workers: self
                .targets
                .into_iter()
                .enumerate()
                .map(|(i, target)| Worker {
                    target,
                    mailbox: format!("swarm-{run_id}-{i}-1"),
                    outcome: None,
                    effective_model: None,
                })
                .collect(),
        })
    }
}

impl Plan {
    pub fn admit(&self, execute: bool) -> Result<()> {
        if execute {
            ensure!(
                !self.persistent && self.workers.iter().all(|w| w.target.cli != "claude"),
                "Claude and persistent workers require GPTQueue transport"
            );
            for worker in &self.workers {
                let t = &worker.target;
                ensure!(
                    t.cli != "pi",
                    "Pi provider completion is unverified; plan only"
                );
                ensure!(
                    t.access == Some(AccessMode::ReadOnly) && t.worktree.is_none(),
                    "execution supports read-only targets in the current directory only"
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn spec(extra: serde_json::Value) -> Spec {
        let mut value = serde_json::json!({"version":1,"targets":[{"cli":"codex"}]});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }
    #[test]
    fn rejects_overlapping_writers_even_when_serial() {
        let s = spec(serde_json::json!({"concurrency":1,"targets":[
            {"cli":"codex","access":"workspace_write","worktree":"/repo"},
            {"cli":"agy","access":"workspace_write","worktree":"/repo/src"}]}));
        assert!(s
            .plan("test")
            .unwrap_err()
            .to_string()
            .contains("overlapping"));
    }
    #[test]
    fn rejects_invalid_bounds_and_topologies() {
        for extra in [
            r#"{"concurrency":0}"#,
            r#"{"concurrency":17}"#,
            r#"{"deadline":0}"#,
            r#"{"timeout":0}"#,
            r#"{"topology":"ring"}"#,
        ] {
            assert!(spec(serde_json::from_str(extra).unwrap())
                .plan("test")
                .is_err());
        }
    }
}
