# Choosing a swarm coordinator

Prototype and proposed transport, 2026-12-20. Start with the smallest controller that can own the whole job.

| Job | Recommended controller | Reason |
| --- | --- | --- |
| Several reviewers in one CLI | Native agents | Preserve shared context, native permissions and the existing session UI. |
| Workers collaborating on one board within Agy | Native swarm | The CLI already coordinates mentions and idle workers. |
| One prompt sent to independent CLIs | Existing invoke fanout | No durable lifecycle required. |
| Mixed tools with a deadline, separate checkouts and restart inspection | Swarm planner | Validate the entire job before admission and persist what happened. |
| Persistent Claude, Codex, Agy, OpenCode and Pi team | Future GPTQueue transport | Requires verified owners, correlated replies and explicit shutdown. Refuse execution until those checks exist. |

## Evidence and limits

The middle column records local version and help probes. A listed flag establishes syntax only. The right column describes documentation, untested here. No live nesting or team launch was attempted.

| CLI | Installed help | Documented behavior and limits |
| --- | --- | --- |
| Claude Code 2.1.353 | --agent, --agents, --bg, agents, --fork-session, --forward-subagent-text | [Agent teams](https://code.claude.com/docs/en/agent-teams) coordinate peers. The [changelog](https://code.claude.com/docs/en/changelog) records default subagent depth three, configurable via CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH. Local Agent tool permissions and /swarm remain unverified. |
| Codex 0.179.0 | agents browses sessions, queue messages an existing session, fork and resume reuse history. The TUI connects with --remote while app-server exposes --listen. | [Subagents](https://developers.openai.com/codex/subagents/) delegate work. A session browser or queue alone proves no team readiness. |
| Agy 1.6.1 | agents, agentview, --remote-agent and --server | [CLI docs](https://antigravity.google/docs/subagents/?app=cli) describe /swarm and a shared board. [SDK](https://antigravity.google/docs/sdk/tools/) lists invoke_subagent and run_workflow. Verify tool exposure in each CLI session separately. |
| OpenCode 2.4.2 | run --agent, --worktree, --fork and --server. service manages the background server, --standalone uses a private one. | [Subagent tool](https://opencode.ai/docs/tools) starts background children. A fork alone does not isolate files. |
| Pi 1.6.0 | --mode rpc, --fork, --session-dir and extension flag --subagents-workflow-file. Help warned about duplicate dependency risk. | Installed pi-subagents README describes Agent and [SubagentWorkflow](https://github.com/tintinweb/pi-subagents/blob/master/docs/workflows.md) with parallel and pipeline operations. Extension availability varies by session. |

## Prototype

Use a dry run to check the plan and create a snapshot. The state directory must be new and its parent must exist.

```sh
gptengage swarm plan --target codex --target agy --output json
gptengage swarm run --target codex --target agy --state-dir review-1
gptengage swarm status --state-dir review-1
gptengage swarm stop --state-dir review-1
```

Alternatively save this as review.json and run `gptengage swarm plan --spec-file review.json`. Use `gptengage swarm run --spec-file review.json --state-dir review-2 --execute` only when authorized to send the prompt to both providers.

```json
{
  "version": 1,
  "topology": "fanout",
  "concurrency": 2,
  "timeout": 60,
  "deadline": 90,
  "prompt": "Review the supplied design for cancellation races.",
  "targets": [
    {"cli": "codex", "access": "read_only"},
    {"cli": "agy", "access": "read_only"}
  ]
}
```

Supply 1–64 targets. The concurrency range is 1–16 (default 2). Per-worker timeout and total deadline each accept 1–86400 seconds (defaults 120 and 300). File and inline options are exclusive. Inline targets accept a CLI name or comma-separated cli, model, effort, provider and access (ro or rw). JSON uses read_only or workspace_write, plus optional worktree. Paths resolve from the current directory. Writer checks normalize symlinks and walk up to a .git marker. This assumes ordinary Git checkouts and does not lock other processes.

The plan represents one controller with one outgoing edge per worker and a final join. Each mailbox uses a RUN placeholder until run assigns an ID. No registration takes place. The foreground runner accepts Codex, Agy and OpenCode in the current directory with read-only access requested. Backend configuration and native permissions still apply. Pi remains plan or simulation only until provider failure events reliably override a successful process exit. Explicit worktrees and writes are simulation only. Claude and persistent mode are plan only.

The owner writes manifest.json and worker-N.txt under the private run directory. Worker output can contain sensitive material. Keep the directory outside version control. The manifest omits the prompt and output text. Preserve your spec and backend configuration separately to repeat a job. A null outcome means no terminal report was observed. Status reports the last snapshot, which can remain running after a crash. Stop places an idempotent marker for a running owner. It can race with completion. The owner checks before dispatch and roughly every 100 ms during long calls, drops outstanding invocation futures and records stopped. The Unix adapter attempts process-group cleanup. Neither stopped nor deadline_exceeded certifies that detached descendants exited. Inspect unresolved work before retrying.

## Design constraints

Support fanout only. A controller issues one independent request per target and joins the results. Coordinator delegation, sharding and rings need explicit data dependencies, retry ownership and termination rules. Reject these topologies until implemented.

Plan from a versioned JSON file or repeated targets. Reject ambiguous inputs, unknown fields, empty jobs and nonpositive limits. Assign each target a distinct index even when the same CLI appears twice. Resolve checkout roots including symlinks and nested directories before admitting writers. Reject two writers to the same checkout even at concurrency one. Record requested access separately from enforcement. Never infer sandboxing from a CLI flag.

Show the graph, the maximum number of top-level invocations, concurrency, per-agent timeout, wall deadline and mailbox bindings. Model turns and prices can be unknown. Report unknown cost explicitly and refuse a hard spend ceiling without enforcement. Default run to simulation. Refuse Claude and persistent execution before dispatch. Use synthetic workers to exercise scheduling without credentials.

Create an exclusive run directory and atomically persist a versioned manifest before launch and after each state transition. Include normalized targets, run identity, ownership, deadlines, attempts and terminal outcomes. Keep prompt text and secrets out of public diagnostics. Emit one JSON document on stdout in JSON mode. Status must distinguish completed, timed out and unresolved ownership. Stop cancels queued work and requests shutdown only for verified owned workers. Record acknowledgements separately. A stale PID, elapsed deadline or absent heartbeat cannot prove teardown.

## GPTQueue binding for Milestone 3

Use a unique mailbox per run, role and generation. Resolve the exact registered identity and expected runtime owner, check activation readiness, then require a correlated challenge before admission. A successful send alone proves queue acceptance. Fail closed on ambiguity or a missing receiver.

Use request send --json and persist the returned request ID before request wait --json. Reuse an idempotency key on transport retries. A new logical attempt increments the generation and gets a new key. Match sender, recipient, run, role, generation and in-reply-to against the outstanding request. Reject duplicates, expired replies and cross-run traffic. Bound waits by the smaller remaining timeout. Persist the outcome before acknowledging a claim. Test by delivering the previous attempt's success after a retry and verifying the new attempt remains pending.

Use GPTQueue for mailboxes, board and request lifecycle. Do not rebuild Redis, duplicate native schedulers, start shared services, or run headless Claude. Interactive Claude remains owned by its supervisor.

## Companion skill

The gptengage-swarm skill extracts roles, inputs, requested model families, writable roots, deadlines and budget from plain English. Prefer the native path for one CLI. For mixed jobs, emit the versioned spec and show the resulting plan. Default to read-only and dry-run. Ask for missing authority before writes, spend or persistent sessions. Surface requested and observed models separately. Finish with the manifest path, unresolved workers and teardown evidence.
