# RFC: `gptengage dream`: grounded wake-sleep synthesis over real system state

| Field | Value |
|---|---|
| Status | Draft; v1 implemented |
| Date | 2026-12-20 |
| Command | `gptengage dream` |
| Output schema | `gptengage.dream.v1` |
| Related | `gptengage ideate`, friction-graph JSON input, Haake memory exports |

## 1. Summary

`gptengage dream` is a periodic, seedless synthesis pass over what actually
happened in a workspace. It runs in three phases:

1. **Wake: harvest.** It deterministically harvests recent activity:
   - git history of the selected repositories;
   - repository-root handoff notes (`NEXT_SHELL_PROMPT.md`);
   - a read-only snapshot of a *friction graph* (§6);
   - an exported set of Haake memories;
   - optional context files.

   The result is a bounded, redacted digest in which every item has a stable
   citation ID.
2. **Sleep: synthesis.** One LLM call, through the existing invoker layer and
   in read-only access mode, recombines the digest into at most N improvement
   ideas. Each idea must cite digest IDs.
3. **Gates: convergence.** Pure Rust code then:
   - rejects ideas that are uncited or cite unknown sources;
   - rejects duplicates of open proposals and families;
   - marks ideas that recur from earlier dreams;
   - applies a novelty floor and a cap;
   - abstains explicitly ("nothing worth dreaming today") when the signal is
     weak.

The output is a versioned JSON `DreamResult` with a source manifest.
Optionally, `dream` also writes proposal *draft* files that a human reviews
and submits. **`dream` never mutates its inputs**: it doesn't change the
friction graph, the memory store, or any repository.

## 2. Motivation and non-goals

Engineering workspaces that run many agents accumulate a lot of signal:
- recurring friction reports;
- handoff notes describing unfinished work;
- commit streams across many repositories;
- agent memories of decisions and failures.

Each source is curated on its own, but nothing periodically *reads across*
them to propose consolidated improvements. Promoting a friction is usually a
manual step, done one record at a time.

**Goals:**
- Grounded ideas, never free-floating ones.
- Cross-source recombination.
- Abstention by default when the evidence is thin.
- Deterministic, offline-testable harvesting and gating.
- Safe to run unattended on a timer.

**Non-goals for v1:**
- Writing to any input store. Drafts are files, and a human promotes them.
- Learning model weights (compare L12). The only "learning" is the archive
  of past dreams and the outcome feedback in §13.
- Embeddings, network retrieval, and multi-model sampling. These are on the
  roadmap (§13).

## 3. `ideate` vs `dream`

| | `gptengage ideate` | `gptengage dream` |
|---|---|---|
| Trigger | Human, on demand | Timer or on demand; designed to run unattended |
| Input | Explicit seed idea (+ optional context) | Harvested system state; no seed (an optional prompt only narrows focus) |
| Shape | Divergent tree: L1 → L2 → leaves, sigma-controlled spread, up to 3^depth calls | One bounded synthesis call plus deterministic gates; 0..N ideas |
| Grounding | Not required | **Required**: every idea cites digest IDs present in the source manifest |
| Dedup | Within the tree | Against open proposals and families, plus the archive of past dreams |
| Empty result | Never: always produces a tree | Normal: explicit abstention with a reason |
| Output | `IdeationResult` tree | `DreamResult` (`gptengage.dream.v1`) + optional proposal drafts |
| Side effects | None | Only the files named by `--out` and `--drafts-dir` |

In the terms of the literature, `ideate` is divergence from a stated seed.
`dream` is the wake-sleep loop: observe real data deterministically (wake),
generate from a model of it (sleep), and let the observed data judge the
generation (L1, L2).

## 4. Research grounding

The design choices below map to the sources listed under References. Each
source was fetched and read while this RFC was written.

| Mechanism | Design choice in `dream` | Sources |
|---|---|---|
| Wake/sleep separation | The harvest is deterministic, with no LLM. Synthesis is generative. The harvested data judges the synthesis through citation gates. | L1 wake-sleep; L2 DreamCoder |
| Fast vs slow stores | The raw digest is the fast store, rebuilt each run. The dream archive and accepted proposals are the slow store, fed back as "already dreamed". | L3, L4 complementary learning systems; L8 MemGPT; L11 Auto-Dreamer |
| Salience-weighted replay | Items are ranked by recency decay × (1 + ln recurrence), not "newest N". The ranking is deterministic, with ties broken by ID. | L5 prioritized replay; L6 Generative Agents (recency × importance × relevance) |
| Offline/idle compute | Runs on a timer while operators are away. Output is reusable precomputed context (digest + manifest), not only ideas. | L9 Sleep-time Compute |
| Recombination | The prompt prefers ideas citing ≥2 distinct source kinds, and cross-source ideas get a small deterministic score bonus. | L16 AI Scientist (LLM as mutation operator over an archive) |
| Grounding gate | Uncited ideas, or ideas citing IDs absent from the manifest, are rejected deterministically. | L19 ALCE (even the best models lacked full citation support ~50% of the time); L6 (reflections cite records) |
| Dedup vs archive | Ideas are compared against open proposals and families (reject at ≥0.7 similarity) and past dreams (marked `recurring` and upvoted, not re-emitted as new). | L15 (only ~200 of 4,000 LLM ideas per topic were non-duplicates); L10 ExpeL (ADD/EDIT/UPVOTE/DOWNVOTE); L13 novelty vs an archive |
| Novelty and feasibility | Model scores are combined with deterministic signals. Feasibility is weighted explicitly, because LLM ideas skew novel but less feasible. | L15; L13 |
| Abstention | A calibrator independent of the generator: pre-LLM signal count, grounding pass rate, and novelty floor. The model may also abstain. | L20 selective QA (separate calibrator); L21 self-evaluation is miscalibrated off-distribution |
| Feedback | Outcomes (accepted, rejected, implemented) are fed into later dreams (roadmap). | L7 Reflexion; L10 ExpeL |
| Multi-sample agreement | Roadmap: independent samples across model families; promote ideas that recur across samples. | L17 Self-Consistency; L18 SelfCheckGPT |

Five findings shaped the gates most directly:
- Si et al. (L15) found that LLM-generated ideas collapse into near-duplicates
  at scale: about 200 unique ideas out of 4,000 per topic. They also found
  that LLM judges agreed with human reviewers only 45–53% of the time.
- ALCE (L19) found that strong models frequently fail to support their own
  citations.
- Kamath et al. (L20) showed that a separate calibrator abstains better than
  the generator's own confidence.
- Generative Agents (L6) supplies the recency × importance retrieval and the
  "cite the records that served as evidence" reflection pattern.
- Sleep-time Compute (L9) frames `dream` as idle-time precomputation whose
  value grows with how predictable future needs are.

## 5. Architecture

```
            ┌──────────── WAKE (deterministic, offline) ─────────────┐
 --repo     │ git log (sha, ISO date, subject; no author identity)   │ git:<repo>@<sha12>
            │ repo-root NEXT_SHELL_PROMPT.md                          │ handoff:<path>
 --friction-graph   open frictions / families / proposals / queue    │ fg:<id>
 --haake-file       `haake query -o json` export                     │ haake:<id>
 --context-file / --prompt-file / stdin                               │ ctx:<path>, prompt:*
 --archive-dir      prior DreamResult JSON ("already dreamed")       │ dream:<key>/<id>
            └──────────────┬─────────────────────────────────────────┘
                           ▼ redact → rank (salience) → budget → digest_key (FNV-1a 64)
                    Digest + SourceManifest
                           │ preflight: items < --min-signal ⇒ abstain, no LLM call
                           ▼
            ┌──────────── SLEEP (one invoker call, read-only) ───────┐
            │ grounded prompt: digest with IDs + already-dreamed     │
            │ → strict JSON {ideas[], abstain, abstain_reason}        │
            └──────────────┬─────────────────────────────────────────┘
                           ▼
            ┌──────────── GATES (pure Rust) ─────────────────────────┐
            │ parse → citation existence → proposal/family dedup      │
            │ → archive recurrence → clamp + score → novelty floor    │
            │ → grounding pass-rate calibrator → cap → abstain?       │
            └──────────────┬─────────────────────────────────────────┘
                           ▼
              DreamResult JSON (--out) + text summary
              optional proposal drafts (--drafts-dir), human-gated
```

The code is split into two layers:
- `src/orchestrator/dream.rs` holds pure harvest transforms, ranking,
  redaction, prompt rendering and response validation. File and process I/O
  sits only at thin reader edges.
- `src/commands/dream.rs` handles CLI option validation, invocation and
  rendering.

## 6. Friction-graph integration contract (read-only)

`--friction-graph <PATH>` names a JSON document that holds a friction graph.
The document is a single object with four maps keyed by record ID:

| Map | Record fields `dream` reads | Treated as open when | Citation |
|---|---|---|---|
| `frictions` | `id`, `activity`, `friction`, `root_cause`, `sketch`, `remedy_type`, `project_slug`, `route_owner`, `ownership_class`, `recurrence`, `created_at`, `last_seen_at`, `status`, `duplicate_of`, `evidence` | `status` is missing, `open` or `in_progress`; `duplicate_of` is unset; `ownership_class` isn't `noise_duplicate` | `fg:<id>` (for example `fg:f-0042`) |
| `friction_families` | `id`, `title`, `description`, `friction_ids`, `labels`, `status` | `status == open` | `fg:<id>` |
| `proposals` | `id`, `name`, `rationale`, `remedy_type`, `status`, `linked_friction_ids` | `status` is `open` or `accepted` | `fg:<id>` |
| `friction_promotion_queue` | `id`, `rationale`, `candidate_friction_ids`, `status` | `status == open` | `fg:<id>` |

Parsing is lenient: unknown fields are ignored, a missing field is treated
as empty, and a null `recurrence` counts as 1. Frictions are kept if they
fall inside the `--since` window (preferring `last_seen_at` to `created_at`)
or have `recurrence ≥ 2`. The top K of each map is taken by salience.

**Safe read.** `dream` reads the file once and parses it in memory. It never
takes, creates or writes a lock, and it never calls the producing tool.
Producers should replace the file atomically (write a temporary file, then
rename it), so that a lock-free read always sees a complete snapshot. A
content hash of the bytes is recorded in the manifest, which ties every
`fg:` citation to an exact snapshot.

**Output: human-gated promotion.** `dream` writes no records into the graph.
With `--drafts-dir <DIR>`, each surviving idea that cites at least one
friction becomes a draft file:

```json
{
  "kind": "proposal_draft",
  "args": {
    "name": "kebab-case-title",
    "rationale": "summary + rationale [fg:f-0123][fg:ff-0004]",
    "remedy_type": "patch",
    "linked_friction_ids": ["f-0123"],
    "oss_candidates": []
  },
  "dream": {
    "draft_id": "…", "digest_key": "…", "snapshot_hash": "…",
    "citations": ["fg:f-0123", "git:repo@abc123def456"],
    "status": "draft", "generated_at": "…"
  }
}
```

A human reviews the draft and submits `args` through whatever proposal
interface the graph's owner provides. Rejected drafts are deleted. The
`dream` block keeps the provenance, so an accepted proposal can be traced
back to its snapshot and evidence.

## 7. Other sources

- **Git.** The harvester runs `git -C <repo> log --since=<iso> --no-merges -n <max>`
  and records the SHA, ISO date and subject only. Author names and emails
  are never harvested, and diffs are never read. A path that isn't a git
  repository yields a manifest entry with status `unreadable`, never an
  error.
- **Handoffs.** `NEXT_SHELL_PROMPT.md` at each repository root is read up to
  a byte cap and cited as `handoff:<path>`. Unresolved handoffs are a strong
  "open loop" signal.
- **Haake.** `--haake-file` takes the JSON output of
  `haake query <agent> "<query>" -o json -f -l <N>`. Records have `id`,
  `content` and `created_at`, plus `metadata` holding `tags` (a
  comma-joined string) and `importance` (a numeric string). The parser is
  lenient: it accepts a top-level array, `{memories: [...]}`,
  `{data: {memories: [...]}}`, or JSONL, and it reads tags and importance
  as either a string or a typed value.
- **Context, prompt and stdin.** These are included verbatim within byte
  caps, cited as `ctx:<path>` and `prompt:*`. A prompt narrows the dream's
  focus. It is not a seed for a tree.
- **Archive.** `--archive-dir` reads prior `DreamResult` files, newest
  first and bounded. Their idea titles are rendered as "already dreamed",
  and they drive recurrence detection.

Every source yields exactly one manifest entry with
`status ∈ {ok, absent, unreadable, parse_error, empty}`. **A missing or
broken optional source never fails the command.**

## 8. Redaction

Every harvested string is redacted before it reaches a model or an output
file. The redactor is a pure, hand-rolled scanner with no regex dependency.
It masks:
- email addresses;
- common token shapes (`sk-`, `ghp_`, `gho_`, `github_pat_`, `xoxb-`/`xoxp-`, `AKIA…`, `Bearer …`);
- long hex or base64-like runs;
- values in `password=` / `token:` / `api_key=` style assignments;
- IPv4 addresses.

It also rewrites `/home/<user>` prefixes to `~`.

Harvested citation IDs are redacted too. A masked ID gets a short stable
suffix derived from the original, for example `haake:[email]-1a2b3c4d`, so
citations stay unique and still resolve. Ordinary IDs pass through
unchanged: UUIDs, `f-0042`, and directory names. Friction records and
handoff notes written by agents routinely contain home paths, host
addresses and occasionally credential assignments. That is why redaction is
on by default and not configurable in v1.

## 9. Quality gates: anti-noise and anti-hallucination

The gates are applied in order and are all deterministic:

0. **Score sanity.** An idea with a non-finite novelty, feasibility or
   impact (NaN or ±inf, including string forms) is rejected before
   clamping.
1. **Preflight signal gate.** If the digest has fewer than `--min-signal`
   harvested items (default 3, excluding prompt and context), the live run
   skips the LLM entirely and abstains. This saves spend on quiet days.
2. **Parse gate.** The model's reply must contain a JSON object. If it
   doesn't, the run abstains with reason `unparseable response`, and an
   excerpt of the raw reply is kept.
3. **Citation existence.** Every idea needs ≥1 citation, and every citation
   must exist in the digest manifest.
4. **Verbatim evidence quotes.** Each idea carries
   `evidence: [{id, quote}]`. A quote must be a substring of the cited
   item's redacted text, compared case- and whitespace-insensitively.
   - An idea needs at least one verified quote.
   - An idea is rejected if more than half of its quotes fail verification.

   Quotes must be 12–200 characters long. Shorter quotes are trivially
   matchable, and longer ones are rejected rather than truncated, so a
   genuine prefix cannot carry a fabricated tail.

   Only citations backed by a verified quote count toward:
   - cross-source credit;
   - archive-repeat checks;
   - draft eligibility.

   This turns "the cited ID exists" into "the cited record says this".
   Existence alone does not establish grounding: ALCE (L19) found that even
   strong models often cite passages that don't support the claim.
5. **Actionability.** An idea without a concrete `next_step` is rejected.
6. **Duplicate gate.** Token-set Jaccard similarity over title + summary is
   computed against **all** proposals and against open families.
   - At ≥0.5 against an open proposal or family, the idea is flagged
     `likely_duplicate`. At ≥0.7 it is rejected.
   - At ≥0.7 against a closed proposal, the idea is rejected as
     `previously_rejected` or `already_implemented`.
7. **Archive gate (cross-night memory).** At ≥0.5 similarity to an idea
   from a past dream, the idea is a candidate repeat.
   - If its citations are a subset of the prior idea's citations, it is
     rejected as `repeat without new evidence`.
   - If it cites new evidence, it is kept as `recurring` with a recurrence
     count. Recurrence backed by new evidence is a signal, so it is upvoted
     as in ExpeL (L10), not suppressed.
8. **Deterministic novelty cap.** The gate computes
   `novelty_observed = 1 − max similarity` to proposals, families and
   archived ideas. The effective novelty is
   `min(model novelty, novelty_observed)`, and both values are reported. A
   self-reported novelty score therefore can't exceed what the archive
   allows (L13, L15).
9. **Scoring and floor.** Scores are clamped to [0, 1], and
   `score = 0.4·novelty + 0.35·feasibility + 0.25·impact`, using the
   effective novelty. A cross-source idea (≥2 distinct source kinds cited)
   gets +0.05. Ideas below `--novelty-floor` (default 0.35) are rejected.
10. **Grounding calibrator.** If the model proposed ≥3 ideas and fewer than
    34% of them passed the citation and evidence gates (3–4), the run
    abstains with reason `low grounding pass rate`. A
    generator that grounds poorly in this batch is not trusted for the rest
    (L20).
11. **Cap and abstention.** Ideas are sorted by score and truncated to
    `--max-ideas`. The run abstains, always with an `abstain_reason`, if no
    idea survives or the model abstains.

Every rejected idea is listed in `rejected[]` with its reason, so you can
check why a run abstained without re-running it.

**Budget quotas.** One large source must not crowd out the rest: a friction
graph with thousands of records would otherwise fill the whole digest. The
digest byte budget is therefore split per source kind:

| Kind | Share |
|---|---|
| git | 25% |
| friction graph | 35% |
| Haake | 20% |
| handoffs | 15% |
| other | 5% |

Items are ranked within each kind, and any unused share is redistributed to
the other kinds.

**Model self-scores are inputs, not ground truth.** L15 found LLM judges
agreed with human reviewers only 45–53% of the time, and L21 found
self-evaluation miscalibrated off-distribution. So the model's novelty is
capped by observed novelty (gate 8), and feasibility and impact only order
ideas that already passed the evidence gates.

## 10. CLI contract

```
gptengage dream [OPTIONS]

Sources (all optional; absent sources are recorded, never fatal):
  --repo <PATH>                Repeatable. Default: current dir if it is a git repo
  --since <DUR|DATE>           24h | 90m | 7d | 2w | YYYY-MM-DD | RFC3339 (default 7d)
  --friction-graph <PATH>      Read-only friction-graph JSON snapshot (§6)
  --haake-file <PATH>          JSON/JSONL export from `haake query -o json`
  --context-file <PATH>        Repeatable
  --prompt-file <PATH>         Optional focus prompt
  --stdin-as ignore|auto|context  Default ignore: stdin is never read unless asked
                               (an unattended command must not block on an open pipe)
  --archive-dir <DIR>          Prior DreamResult JSON files (recurrence / already-dreamed)

Backend (same semantics as ideate):
  --cli <NAME> | --target <SPEC> | --spec-file <PATH>
  --model <M>  --effort <E>  --timeout <SECS>
                               Precedence: explicit flag (or spec timeout) >
                               [backends.<cli>].timeout in config.toml > 300

Gates and output:
  --dry-run                    Harvest + render prompt + manifest; never calls an LLM
  --max-ideas <N>              Default 5
  --novelty-floor <F>          0.0–1.0, default 0.35
  --min-signal <N>             Preflight abstention threshold, default 3
  --output text|json
  --out <PATH>                 Write DreamResult JSON (deterministic overwrite)
  --drafts-dir <DIR>           Write proposal drafts (live runs only)
```

**Exit codes.** `0` covers success, including abstention, which is a valid
result. Invalid options exit non-zero. A failed or timed-out live invocation
also exits non-zero. If `--out` was given, the command still writes a
`DreamResult` with `outcome: model_error`, so a broken nightly run never
looks like a quiet night.

An unknown or unavailable backend is treated the same way as a failed
invocation. It also writes `outcome: model_error` and exits non-zero.

Every model-echoed string is redacted before it reaches the output. The
same applies to error reasons, which are redacted before they're truncated. This
covers titles, summaries, rationale, quotes, rejection reasons and the raw
excerpt. File reads, git output and archive rendering are each
byte-bounded.

Output files are written through a uniquely named temporary file, created
with `create_new` so it never follows an existing path, then atomically
renamed into place.

## 11. JSON contract: `gptengage.dream.v1`

```jsonc
{
  "schema_version": "gptengage.dream.v1",
  "generated_at": "2026-12-20T08:00:00Z",
  "mode": "dry_run | live | live_skipped",
  "outcome": "ideas | no_supported_ideas | insufficient_evidence | invalid_output | model_error | dry_run",
  "cli": "codex", "model": "…", "effort": "low",
  "window": { "since": "…", "until": "…" },
  "digest_key": "FNV-1a 64 over the canonical evidence digest",
  "run_key": "FNV-1a 64 over digest_key + backend + prompt version + gate config",
  "snapshot_hash": "FNV-1a 64 of the friction-graph bytes",
  "sources": [ { "kind": "git|friction_graph|haake|context|prompt|handoff|archive",
                 "path": "…", "status": "ok|absent|unreadable|parse_error|empty",
                 "items": 12, "truncated": false, "note": "caps, drops, …" } ],
  "digest_stats": { "items_by_kind": { "git": 12, "friction_graph": 45 }, "bytes": 48869 },
  "preflight": { "signal_items": 65, "min_signal": 3, "sufficient": true, "reason": null },
  "ideas": [ {
      "id": "d-1", "title": "…", "summary": "…", "rationale": "…",
      "citations": ["fg:f-0042", "git:repo@0b9b0f8a1b2c"],
      "evidence": [ { "id": "fg:f-0042", "quote": "verbatim excerpt of the cited record" } ],
      "novelty": 0.55, "novelty_model": 0.8, "novelty_observed": 0.55,
      "feasibility": 0.8, "impact": 0.6, "score": 0.65,
      "grounding": { "cited": 2, "distinct_kinds": 2, "cross_source": true, "verified_quotes": 2 },
      "dedup": { "verdict": "novel|likely_duplicate|recurring|previously_rejected|already_implemented",
                 "nearest_id": "fg:p-0006", "similarity": 0.12, "recurrence": 1 },
      "next_step": "…", "suggested_owner": "…", "remedy_type": "patch" } ],
  "rejected": [ { "title": "…", "reason": "no verified evidence quote", "verdict": null } ],
  "calibration": { "proposed": 4, "grounding_pass_rate": 0.75 },
  "abstained": false, "abstain_reason": null,
  "prompt": "… (dry-run only)",
  "raw_response_excerpt": "… (live only, bounded, redacted)"
}
```

The implementation's serde types (`src/orchestrator/dream.rs`) are the
source of truth. Additive fields keep `v1`. Renaming or removing a field
bumps the schema version.

## 12. Periodic scheduling

`dream` is designed to run on a timer.
- Each run is bounded by `--timeout` and by at most one LLM call, or none
  when the preflight gate abstains.
- Output is idempotent per `digest_key`: an unchanged world yields the same
  key, and rewriting the archive file is deterministic.

**Recommended archive layout.** Write each run to
`$STATE/dream/YYYY-MM-DD/dream.json`, under a per-user state directory on
persistent disk, and pass `$STATE/dream` as `--archive-dir` on the next run.
Don't use RAM-backed `/tmp`.

**Wrapper script.** The script is invoked by the scheduler and is the same
for every scheduler:

```bash
#!/usr/bin/env bash
set -euo pipefail
STATE=${DREAM_STATE:-$HOME/.local/state/gptengage}
DAY=$(date -u +%F); mkdir -p "$STATE/dream/$DAY" "$STATE/dream-drafts"
haake query claude "decision OR failure OR handoff" -o json -f -l 40 \
  > "$STATE/dream/$DAY/haake.json" || true
exec timeout 900 gptengage dream \
  --repo "$HOME/src/project-a" --repo "$HOME/src/project-b" \
  --since 24h --friction-graph "$FRICTION_GRAPH" \
  --haake-file "$STATE/dream/$DAY/haake.json" --archive-dir "$STATE/dream" \
  --cli codex --effort low --timeout 600 --max-ideas 3 \
  --output json --out "$STATE/dream/$DAY/dream.json" --drafts-dir "$STATE/dream-drafts"
```

**Scheduler options.**
- **systemd user timer.** Use `OnCalendar=*-*-* 03:30:00 UTC`,
  `RandomizedDelaySec=15m`, `Persistent=true`, and a `Type=oneshot` service
  with `TimeoutStartSec=20m` and no restart policy. The health surface is
  the latest `dream.json` mtime plus its `abstained` / `abstain_reason`.
  The only egress is the configured LLM CLI.
- **cron.** Use `30 3 * * * /path/to/dream-nightly.sh >> "$STATE/dream/cron.log" 2>&1`.
- **Hosted schedulers** (for example Claude Code's `/schedule`). Run the same
  script. Drafts still need human submission.

**Spend.** A run makes at most one LLM call, with a prompt of about 48 KiB.
Use the cheapest adequate tier at low reasoning effort. The preflight gate
skips the call entirely on quiet days. `dream` reads git metadata, not diffs,
so its I/O footprint is small.

## 13. Roadmap

1. **Cross-family sampling (self-consistency).** Fan out the sleep phase
   over 2–3 model families with repeated `--target`. Promote ideas that
   recur across samples (L17), and treat premises that diverge across
   samples as suspected hallucinations (L18).
2. **Outcome feedback.** On the next run, read status changes of
   previously drafted proposals (accepted, implemented or rejected) from the
   friction graph, and render a short reflection into the prompt (L7, L10).
   Track the acceptance rate as `dream`'s real quality metric (L11).
3. **Event-triggered dreams.** Trigger a dream when accumulated salience
   since the last dream crosses a threshold, in addition to the nightly
   clock (L6).
4. **Consolidation library.** Run a first sleep step that names recurring
   abstractions, with citations, and persist them as a slow store. Then
   dream against abstractions plus high-surprise items (L2, L3, L11, L14).
5. **Semantic dedup.** Replace token Jaccard with embedding similarity, at a
   threshold of about 0.8 (L15), once a local embedding route is available.
6. **Re-validating promotion (`gptengage dream promote <draft>`).** A
   separate, human-invoked step that re-resolves every citation and quote
   against the *live* sources. It fails if a source changed or disappeared,
   and records the approver and reason before handing `args` to the
   proposal interface. A draft is never trusted as authoritative.
7. **Upstream export surfaces.** Ask producers to offer side-effect-free,
   bounded export commands (an open-items snapshot plus a hash, and a typed
   memory export), so `dream` doesn't need to parse full stores.

## 14. Cross-family deliberation

The design was reviewed through `gptengage invoke` by two model families
other than the author's: Codex `gpt-6.3-astra` (GPT family) and OpenCode
`deepseek-v4.1-flash` (DeepSeek family). The author was Claude Opus 5.5.

The deliberation ran in two rounds.
- **Round 1.** The DeepSeek reviewer critiqued the proposal independently.
- **Round 2.** The GPT reviewer was shown that critique and asked to mark
  each point AGREE, PARTIAL or DISAGREE, then add what it missed.

The author adjudicated the result as follows.

| # | Point (raised by) | GPT verdict | Adjudication in v1 |
|---|---|---|---|
| 1 | A valid citation ID ≠ grounding; require verbatim evidence quotes (DeepSeek) | PARTIAL: quotes establish provenance, not entailment; don't force cross-source diversity | **Adopted.** Gate 4 verifies quotes. Cross-source stays a small bonus, not a requirement, so strong single-source ideas survive. Entailment is out of reach of a deterministic verifier and is documented as a known limit. |
| 2 | The friction graph will swamp other sources; rank within a source and use quotas (DeepSeek) | AGREE: also reserve exploration budget for low-recurrence items | **Adopted** as per-kind budget quotas (§9). The exploration reserve is on the roadmap. |
| 3 | Jaccard is shallow; dedup against rejected and prior dreams too (DeepSeek) | PARTIAL: high textual similarity should flag, since distinct remedies can share a problem | **Adopted.** Dedup covers all proposals, including closed ones, plus the archive. Thresholds flag at 0.5 and reject only at 0.7. Semantic dedup is roadmap item 5. |
| 4 | Self-scores are Goodhart bait; don't gate on them (DeepSeek) | PARTIAL: remove self-scores from gates; blind pairwise ranking costs more than it proves | **Adopted in part.** Observed novelty caps model novelty, actionability is a deterministic gate, and feasibility and impact only order ideas that already passed the evidence gates. |
| 5 | A dream ledger to stop nightly repetition (DeepSeek) | AGREE: rejected ideas need evidence that addresses the rejection | **Adopted.** A repeat without new evidence is rejected, and a repeat with new evidence is kept as `recurring`. Per-status cooldowns are on the roadmap. |
| 6 | Promotion must re-validate against live state (DeepSeek) | PARTIAL: show drift rather than fail outright; require explicit acceptance plus an idempotency key | **Roadmap item 6** (`dream promote`), using the GPT reviewer's drift-display semantics. |
| 7 | Cut numeric self-score gates, add a planted-hallucination eval (DeepSeek) | AGREE: also document what the verifier can't catch, such as a real quote supporting a wrong conclusion | **Adopted.** A planted-hallucination fixture test covers a fabricated quote, a fabricated ID and a paraphrased proposal. The real-quote, wrong-conclusion case is documented below as a known limit. |
| 8 | Harvested text is untrusted input; fence it as data (GPT) | n/a | **Adopted.** The prompt marks the digest as data, not instructions. The fences carry a nonce derived from `digest_key`, so dry runs stay byte-stable. Literal fence markers inside harvested text or archive titles are neutralized, so that text cannot break out of the fence. The invocation is read-only, and redaction runs before the prompt is built. |
| 9 | Separate run identity from idea identity (GPT) | n/a | **Adopted in part.** `digest_key` hashes the canonical evidence. The run key also covers prompt version and gate configuration. A cryptographic digest was not adopted: FNV-1a is used for idempotency only, not integrity, to avoid a new dependency. |
| 10 | Distinguish abstention from degraded operation (GPT) | n/a | **Adopted.** An explicit `outcome` (`ideas`, `no_supported_ideas`, `insufficient_evidence`, `invalid_output`, `model_error`) separates a quiet night from a broken pipeline. |

**Known limits of the deterministic gates.** Quote verification proves that
an excerpt exists in the cited record. It does not prove that the excerpt
supports the idea's conclusion. A real quote attached to a wrong inference
passes gate 4. Two defenses address this case: human review at promotion,
and cross-family sampling (roadmap item 1). Neither is fully automated in v1.


## 15. Open questions

1. Which repositories should a default nightly configuration include, and
   should `dream` discover repositories under a root (bounded) instead of
   requiring `--repo`?
2. Should proposal drafts be submitted only by humans, or by a designated
   reviewing agent?
3. Should cross-family sampling (roadmap item 1) become the default once it
   ships, despite the 2–3× spend?

## References

Each source was fetched and read during this RFC's research, on 2026-12-20.
L1, L3, L4 and L13 were read from their PubMed abstracts only.

- L1. Hinton, Dayan, Frey, Neal. *The "wake-sleep" algorithm for unsupervised neural networks.* Science 268:1158, 1995. PMID 7761831, doi:10.1126/science.7761831.
- L2. Ellis et al. *DreamCoder: Growing generalizable, interpretable knowledge with wake-sleep Bayesian program learning.* 2020. https://arxiv.org/abs/2006.08381
- L3. McClelland, McNaughton, O'Reilly. *Why there are complementary learning systems in the hippocampus and neocortex.* Psychol Rev 102:419, 1995. PMID 7624455.
- L4. Kumaran, Hassabis, McClelland. *What Learning Systems do Intelligent Agents Need? Complementary Learning Systems Theory Updated.* Trends Cogn Sci 20:512, 2016. PMID 27315762.
- L5. Schaul, Quan, Antonoglou, Silver. *Prioritized Experience Replay.* 2015. https://arxiv.org/abs/1511.05952
- L6. Park et al. *Generative Agents: Interactive Simulacra of Human Behavior.* 2023. https://arxiv.org/abs/2304.03442
- L7. Shinn et al. *Reflexion: Language Agents with Verbal Reinforcement Learning.* 2023. https://arxiv.org/abs/2303.11366
- L8. Packer et al. *MemGPT: Towards LLMs as Operating Systems.* 2023. https://arxiv.org/abs/2310.08560
- L9. Lin et al. *Sleep-time Compute: Beyond Inference Scaling at Test-time.* 2025. https://arxiv.org/abs/2504.13171
- L10. Zhao et al. *ExpeL: LLM Agents Are Experiential Learners.* 2023. https://arxiv.org/abs/2308.10144
- L11. Ye et al. *Auto-Dreamer: Learning Offline Memory Consolidation for Language Agents.* 2026. https://arxiv.org/abs/2605.20616
- L12. Behrouz, Hashemi, Javanmard, Mirrokni. *Language Models Need Sleep: Learning to Self-Modify and Consolidate Memories.* 2026. https://arxiv.org/abs/2606.03979
- L13. Lehman, Stanley. *Abandoning objectives: evolution through the search for novelty alone.* Evol Comput 19:189, 2011. PMID 20868264.
- L14. Pathak, Agrawal, Efros, Darrell. *Curiosity-driven Exploration by Self-supervised Prediction.* 2017. https://arxiv.org/abs/1705.05363
- L15. Si, Yang, Hashimoto. *Can LLMs Generate Novel Research Ideas? A Large-Scale Human Study with 100+ NLP Researchers.* 2024. https://arxiv.org/abs/2409.04109
- L16. Lu et al. *The AI Scientist: Towards Fully Automated Open-Ended Scientific Discovery.* 2024. https://arxiv.org/abs/2408.06292
- L17. Wang et al. *Self-Consistency Improves Chain of Thought Reasoning in Language Models.* 2022. https://arxiv.org/abs/2203.11171
- L18. Manakul, Liusie, Gales. *SelfCheckGPT: Zero-Resource Black-Box Hallucination Detection for Generative LLMs.* 2023. https://arxiv.org/abs/2303.08896
- L19. Gao, Yen, Yu, Chen. *Enabling Large Language Models to Generate Text with Citations.* 2023. https://arxiv.org/abs/2305.14627
- L20. Kamath, Jia, Liang. *Selective Question Answering under Domain Shift.* 2020. https://arxiv.org/abs/2006.09462
- L21. Kadavath et al. *Language Models (Mostly) Know What They Know.* 2022. https://arxiv.org/abs/2207.05221

Supplementary (fetched, not load-bearing): Hafner et al., *Dream to Control*
(https://arxiv.org/abs/1912.01603); Wang et al., *Voyager*
(https://arxiv.org/abs/2305.16291); Xu et al., *A-MEM*
(https://arxiv.org/abs/2502.12110).
