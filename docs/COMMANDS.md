# GPT Engage Commands Reference

Complete reference documentation for all GPT Engage commands.

## Table of Contents

- [gptengage grill](#gptengage-grill) - Bounded alternating roles with private checkpoints
- [gptengage invoke](#gptengage-invoke) - Invoke a specific LLM CLI
- [gptengage debate](#gptengage-debate) - Run multi-AI debates
- [gptengage generate-agents](#gptengage-generate-agents) - Generate agent definitions for debates
- [gptengage dream](#gptengage-dream) - Dream over recent activity with a cited, validated digest
- [Structured Output Specification](#structured-output-specification) - JSON and Markdown output schemas
- [gptengage session](#gptengage-session) - Manage conversation sessions
- [gptengage status](#gptengage-status) - Show available CLIs and sessions
- [gptengage config](#gptengage-config) - Manage configuration

---

## gptengage invoke

Invoke a specific LLM CLI (Claude, Codex, or Gemini) with optional session support for multi-turn conversations.

### Syntax

```bash
gptengage invoke <CLI> <PROMPT> [OPTIONS]
```

### Arguments

| Argument | Description |
|----------|-------------|
| `<CLI>` | The CLI to invoke: `claude`, `codex`, or `gemini` |
| `<PROMPT>` | The prompt/request to send to the CLI (quoted if contains spaces) |

### Options

| Option | Description | Default |
|--------|-------------|---------|
| `--output <FORMAT>` | Plain response (`text`) or structured invocation report (`json`) | text |
| `--session <NAME>` | Create or continue a named session | (none - one-shot) |
| `--topic <DESC>` | Set the session topic (auto-generated if omitted) | Auto-generated from prompt |
| `--context-file <PATH>` | Include file contents in the prompt | (none) |
| `--timeout <SECONDS>` | Command timeout in seconds | 120 |
| `--write` | Allow write access within the current directory | false |
| `--help` | Show help for this command | - |

### Examples

#### Basic Invocation

```bash
# Simple one-shot request
$ gptengage invoke claude "What is machine learning?"
Machine learning is...

# Invoke a different CLI
$ gptengage invoke codex "Optimize this algorithm"
$ gptengage invoke gemini "Explain this error"
```

#### With File Context

Include a file's contents in your prompt:

```bash
# Review a file
$ gptengage invoke claude "Review this code for security issues" --context-file src/auth.rs
[Claude reviews the file...]

# Include multiple concepts
$ gptengage invoke claude "Help me understand this file" --context-file README.md
```

#### With Sessions (Multi-turn Conversations)

Create and continue a persistent session:

```bash
# Start a new session
$ gptengage invoke claude "Explain closures in JavaScript" --session js-learning
Here's how closures work...
(Session 'js-learning' saved)

# Continue the same session later
$ gptengage invoke claude "Give me a practical example" --session js-learning
[Claude remembers the previous conversation and provides an example]
(Session 'js-learning' saved)

# Continue with a follow-up
$ gptengage invoke claude "How about with async/await?" --session js-learning
[Full context maintained across all three messages]
(Session 'js-learning' saved)
```

#### With Custom Topics

Set a specific topic for the session:

```bash
$ gptengage invoke claude "What's the difference between let and const?" \
  --session variables --topic "JavaScript variable declarations"
[Response saved with custom topic]

$ gptengage session show variables
# Shows: "JavaScript variable declarations"
```

#### Custom Timeouts

Increase timeout for slower CLIs (Gemini often needs 60+ seconds):

```bash
# Standard timeout
$ gptengage invoke claude "Quick question" --timeout 30

# Extended timeout for complex tasks
$ gptengage invoke gemini "Complex analysis" --timeout 120

# Very short timeout for testing
$ gptengage invoke codex "test" --timeout 5
```

#### Combined Options

```bash
# File context + session + custom timeout
$ gptengage invoke claude "Review this for security" \
  --context-file src/auth.rs \
  --session security-review \
  --timeout 60
```

### Exit Codes

| Code | Meaning |
|------|---------|
| 0 | Success |
| 1 | CLI not found or invocation failed |
| 2 | Session error |
| 3 | File not found (for --context-file) |
| 4 | Timeout exceeded |

### Notes

- **Sessions are persistent**: Once created, a session file lives in `~/.gptengage/sessions/` until deleted
- **Context injection**: Session history is automatically prepended to your prompt as `[CONVERSATION HISTORY]...[/CONVERSATION HISTORY]`
- **File context**: Content is prepended to the prompt as `File: <path>\n\n<content>\n\n<prompt>`
- **Prompt passing**: Prompts are sent via stdin, not as command-line arguments, for security and length

> **Warning**: Large context files may cause slower responses or timeouts. Consider splitting files over 100KB.

### Timeout Behavior

When the timeout is exceeded during an invoke:

1. **Process termination**: The CLI process receives SIGTERM immediately, followed by SIGKILL after 5 seconds
2. **Partial output**: Any output received before timeout is discarded; the command fails with exit code 4
3. **Error output**: Timeout error message is written to stderr, not stdout
4. **Session state**: If using `--session`, the session is NOT updated on timeout (preserves last successful state)

> **Important**: Unlike debates, a single invoke timeout results in command failure. There is no fallback.

> **Note**: Default timeout is 120 seconds. Gemini often requires 60+ seconds for complex prompts.

### See Also

- [gptengage debate](#gptengage-debate) - For multi-AI discussions on a topic
- [gptengage session](#gptengage-session) - To manage and view session history
- [gptengage config](#gptengage-config) - To set `defaultTimeout`

---

## gptengage debate

Run a structured debate between multiple AI systems on any topic.

### Syntax

```bash
gptengage debate <TOPIC> [OPTIONS]
```

### Arguments

| Argument | Description |
|----------|-------------|
| `<TOPIC>` | The debate topic (quoted if contains spaces) |

### Options

| Option | Description | Default |
|--------|-------------|---------|
| `--rounds <N>` | Number of debate rounds | 3 |
| `--output <FORMAT>` | Output format: `text`, `json`, or `markdown` | text |
| `--timeout <SECONDS>` | Timeout per CLI per round | 120 |
| `--write` | Allow write access within the current directory | false |
| `--help` | Show help for this command | - |

### Examples

#### Basic Debate

```bash
# 3-round debate with text output
$ gptengage debate "Should we use Rust instead of C?"
GPT ENGAGE DEBATE
Topic: Should we use Rust instead of C?

Running round 1 of 3...

ROUND 1
────────────────────────────────────────
CLAUDE:
Rust offers strong type safety and memory safety...

CODEX:
C provides low-level control and performance...

GEMINI:
It depends on your use case...

[Rounds 2 and 3 follow with each AI responding to prior arguments]

DEBATE COMPLETE
```

#### Multiple Rounds

```bash
# 5-round debate for deeper discussion
$ gptengage debate "Microservices vs Monolith" --rounds 5

# Single round for quick perspectives
$ gptengage debate "Tabs vs Spaces" --rounds 1
```

#### JSON Output

```bash
# Get structured JSON for programmatic processing
$ gptengage debate "AI Safety" --output json

# Save to file for further analysis
$ gptengage debate "AI Safety" --output json > debate.json

# Output can be parsed with jq
$ gptengage debate "AI Safety" --output json | jq '.rounds[0]'
```

JSON format:
```json
{
  "topic": "AI Safety",
  "rounds": [
    [
      {
        "cli": "Claude",
        "response": "AI safety is..."
      },
      {
        "cli": "Codex",
        "response": "From a development perspective..."
      }
    ]
  ]
}
```

#### Markdown Output

```bash
# Generate markdown for documentation
$ gptengage debate "REST vs GraphQL" --output markdown > debate.md

# Create a formatted document
$ gptengage debate "Team Retrospective" --output markdown > retro.md
# Then view with your favorite markdown viewer
```

Markdown output format:
```markdown
# REST vs GraphQL

## Round 1

### Claude

REST provides clear semantics...

### Codex

GraphQL offers flexible querying...

### Gemini

Both have merit depending on...
```

#### Extended Timeouts

```bash
# Standard timeout (one CLI might be slow)
$ gptengage debate "Complex topic" --timeout 120

# Very long timeout for deep analysis
$ gptengage debate "Philosophical question" --timeout 180

# Quick rounds with short timeout
$ gptengage debate "Simple topic" --timeout 30
```

#### Real-World Examples

```bash
# Team decision-making
$ gptengage debate "Should we migrate to microservices?" \
  --rounds 4 \
  --output markdown > migration-analysis.md

# Educational debate
$ gptengage debate "What is the future of AI?" --rounds 5

# Documentation generation
$ gptengage debate "Design patterns: Factory vs Builder" \
  --output markdown >> design-guide.md

# Quick perspective gathering
$ gptengage debate "New tool or existing tool?" --rounds 1
```

### Exit Codes

| Code | Meaning |
|------|---------|
| 0 | Success (at least one CLI responded) |
| 1 | No CLIs available or all failed |
| 2 | Invalid output format |
| 4 | Timeout exceeded |

### Notes

- **Parallel execution**: All available CLIs run simultaneously each round
- **Graceful degradation**: If a CLI is unavailable or times out, the debate continues with others
- **Round context**: Each round includes previous responses, so CLIs can respond to each other's points
- **Output format**: Default `text` is human-readable; use `json` for programmatic access or `markdown` for documentation

> **Note**: Timeout applies per-CLI per-round. A 3-round debate with 120s timeout could take up to 360 seconds total if CLIs respond slowly.

### Timeout Behavior

When a CLI exceeds its timeout:

1. **Process termination**: The CLI process is sent SIGTERM, followed by SIGKILL after 5 seconds if unresponsive
2. **Partial output handling**: Any output received before timeout is discarded
3. **Error reporting**: Timeout errors are written to stderr
4. **Continuation**: The debate continues with remaining CLIs and proceeds to the next round

> **Important**: Timeouts do not cause immediate command failure. The debate completes with available responses.

### See Also

- [gptengage invoke](#gptengage-invoke) - For single-CLI interactions
- [gptengage config](#gptengage-config) - To set `defaultDebateRounds` and `defaultTimeout`
- [gptengage status](#gptengage-status) - To verify which CLIs are available

---

## gptengage dream

Harvest recent activity into a bounded, redacted digest in which every item has
a citation id, then optionally ask one model for a few grounded improvement
ideas. The reply is validated mechanically. Ideas that fail validation are
listed as rejected with a reason. When nothing clears the bar, the result
abstains.

### Syntax

```text
gptengage dream [--dry-run] [--repo PATH]... [--since DUR|DATE]
  [--friction-graph PATH] [--haake-file PATH] [--context-file PATH]...
  [--prompt-file PATH] [--archive-dir DIR] [--drafts-dir DIR]
  [--target SPEC | --cli CLI [--model MODEL] [--effort LEVEL]] [--spec-file PATH]
  [--timeout SECONDS] [--output text|json] [--max-ideas N]
  [--novelty-floor F] [--min-signal N] [--out PATH] [--stdin-as MODE]
```

### Options

| Option | Description |
|--------|-------------|
| `--dry-run` | Harvest and render the prompt but never call a model. Works offline. The JSON result includes the full prompt. |
| `--repo <PATH>` | Git repository to harvest (repeatable). Default: the current directory if it is a git repository. |
| `--since <DUR\|DATE>` | Window start: `90m`, `24h`, `7d`, `2w`, an RFC3339 timestamp, or `YYYY-MM-DD` (UTC midnight). Default: `7d`. |
| `--friction-graph <PATH>` | Read-only friction graph snapshot (JSON). Opt-in; there is no default path. |
| `--haake-file <PATH>` | Haake memory export: a JSON array, `{"memories": [...]}`, `{"data": {"memories": [...]}}`, or JSONL. |
| `-c, --context-file <PATH>` | File included verbatim (up to 16 KiB) as a cited `ctx:` item (repeatable). |
| `--prompt-file <PATH>` | Operator focus prompt (read up to 256 KiB, flagged as truncated beyond that), cited as `prompt:<path>`. |
| `--stdin-as <MODE>` | Default `ignore`: stdin is never read, so an inherited open stdin cannot block the run. Pass `--stdin-as auto` or `--stdin-as context` to read a piped focus prompt (cited as `prompt:stdin`). |
| `--archive-dir <DIR>` | Directory of earlier dream results (`*.json`, newest 60). Used to mark recurring ideas and reject repeats. |
| `--drafts-dir <DIR>` | Live runs only: write one proposal draft per surviving idea that cites a friction. Nothing is submitted. |
| `--target <SPEC>` | One backend spec: bare CLI or `cli=...,model=...,effort=...`. `access=rw` is refused. |
| `--cli <CLI>` | Backend to call. Default: `codex`. |
| `-m, --model`, `--effort` | Model and reasoning effort overrides (default to `config.toml`). |
| `--spec-file <PATH>` | Version-1 JSON RunSpec. Supplies `prompt`/`prompt_file`, `context_files`, `timeout`, `output`, and the first target. |
| `-t, --timeout <SECONDS>` | Timeout for the model call. Precedence: this flag (or the spec's `timeout`), then `[backends.<cli>].timeout` in `config.toml`, then `300`. |
| `-o, --output <FORMAT>` | `text` (summary) or `json` (the full `DreamResult`). Default: `text`. |
| `--max-ideas <N>` | Maximum ideas kept. Default: `5`. |
| `--novelty-floor <F>` | Minimum effective novelty, 0.0 to 1.0. Default: `0.35`. |
| `--min-signal <N>` | A live run skips the model call when fewer than N activity items (excluding prompt and context) were harvested. Default: `3`. |
| `--out <PATH>` | Also write the `DreamResult` JSON here. A dry run over an unchanged digest rewrites the file byte for byte. |

### Sources and citation ids

| Source | Citation id | Notes |
|--------|-------------|-------|
| Git commits | `git:<repo-dir>@<sha12>` | `git log --since --no-merges`, at most 20 per repo. Only hash, date and subject are read; author names and e-mails are never read. |
| Repo handoff | `handoff:<path>` | `NEXT_SHELL_PROMPT.md` at the repository root, first 16 KiB. |
| Friction graph | `fg:f-NNNN`, `fg:ff-NNNN`, `fg:p-NNNN`, `fg:fq-NNNN` | See below. |
| Haake memories | `haake:<id>` | Ranked by recency and importance. |
| Context files | `ctx:<path>` | Verbatim, bounded. |
| Focus prompt | `prompt:<origin>` | `stdin`, `inline` (spec), or the prompt file path. |

Harvested ids are redacted too. Ordinary ids pass through unchanged; an id that
redaction would alter (for example an e-mail-shaped memory id) becomes the
masked form plus an 8-hex-digit FNV suffix of the original, such as
`haake:[email]-1a2b3c4d`, so it stays unique and citable.

An absent, unreadable, unparseable or empty source becomes a row in the
`sources` manifest with that status. It never fails the command. Every read is
bounded: context files and handoffs are read up to their budget (flagged as
truncated), git output is capped at 1 MiB (its stderr is drained concurrently), archive files at 1 MiB each, and a
friction graph over 64 MiB or a Haake export over 16 MiB is reported as
`unreadable` instead of being loaded. When the same citation id is harvested
twice (a context file given twice, or a repository passed again through a
subdirectory), the first copy is kept and the later source's row reports
`N duplicate item(s) dropped (citation id already harvested)`, separately from
any digest byte budget drops. Only a digest
with no items at all (and no prompt) leads to abstention.

The friction graph is a JSON object with four top-level collections. Each is a
map keyed by id or an array of records with an `id` field. Missing fields are
tolerated.

| Collection | Fields read | Included when |
|------------|-------------|---------------|
| `frictions` | `activity`, `friction`, `root_cause`, `sketch`, `project_slug`, `route_owner`, `recurrence`, `created_at`, `last_seen_at`, `status`, `ownership_class`, `duplicate_of` | Status is missing, `open` or `in_progress`; not `noise_duplicate`; no `duplicate_of`; and seen within the window or `recurrence` >= 2. |
| `friction_families` | `title`, `description`, `friction_ids`, `labels`, `status` | Status is `open`. |
| `proposals` | `name`, `rationale`, `remedy_type`, `linked_friction_ids`, `status` | Status is `open` or `accepted`. All proposals, closed ones included, are used for dedup. |
| `friction_promotion_queue` | `source_friction_id`, `candidate_friction_ids`, `rationale`, `status` | Status is `open`. |

Records are ranked by salience: a 7-day half-life recency decay times
`1 + ln(recurrence)`. The digest is capped at 48 KiB and split into per-kind
quotas (git 25%, friction graph 35%, Haake 20%, handoffs 15%, other 5%). Unused
share is redistributed. Dropped items are recorded as truncation in the
manifest. `digest_key` is an FNV-1a 64-bit hash of the canonical digest. The
friction graph manifest note records a hash of the snapshot bytes.

Every title, body, note and model-supplied string is redacted. Masked: e-mail
addresses, common token prefixes (`sk-`, `ghp_`, `gho_`, `github_pat_`,
`xoxb-`, `xoxp-`, `AKIA...`), `Bearer` credentials, values assigned to
password, token, secret or API-key names (a quoted value is masked through its
closing quote), long hex or mixed base64 runs (32 or
more characters, so a full 40-character commit hash in free text is masked
too), IPv4 addresses, and home-directory prefixes (replaced with `~`).

### Validation

A live run makes exactly one read-only call. Each proposed idea is checked in
this order:

1. Citations must be non-empty and present in the digest.
2. Evidence: at least one complete quote must appear verbatim in its cited
   item, ignoring case and whitespace (12 to 200 characters, or the whole
   item). The idea is rejected if more than half of its quotes fail. Only
   citations backed by a verified quote count towards cross-source grounding,
   archive-repeat checks and draft eligibility.
3. `next_step` must be non-empty, and novelty, feasibility and impact must be
   finite numbers (`NaN` or infinity is rejected as `non-finite score`).
4. Dedup against proposals and families by token-set Jaccard on title and
   summary. At 0.7 or more, the idea is rejected as a duplicate of an open
   anchor, `previously_rejected`, or `already_implemented`. Between 0.5 and
   0.7, it is kept as `likely_duplicate`.
5. Archive: an idea matching an earlier dream at 0.5 or more is `recurring`. It
   is rejected when its citations add nothing to that dream's citations.
6. Effective novelty is `min(model novelty, 1 - max anchor similarity)`. Ideas
   below `--novelty-floor` are rejected.

The score is `0.4*novelty + 0.35*feasibility + 0.25*impact`, plus 0.05 for
cross-source ideas (citing at least two source kinds), capped at 1.0. Ideas are
sorted by score and cut to `--max-ideas`. The result abstains when the model
abstains, when nothing survives, or when at least 3 ideas were proposed and
fewer than 34% passed the citation and evidence checks
(`calibration.grounding_pass_rate`).

### Examples

Preview the digest and prompt offline:

```bash
gptengage dream --dry-run --output json --since 3d
```

Dream over two repositories plus a friction graph snapshot and a Haake export:

```bash
haake query myagent "recent decisions" -o json -f -l 40 > memories.json
gptengage dream --repo . --repo ../service \
  --friction-graph graph.json --haake-file memories.json --out dream.json
```

Keep an archive and write proposal drafts for human review:

```bash
gptengage dream --archive-dir dreams/ --drafts-dir drafts/ \
  --out "dreams/$(date +%F).json"
```

### Output

`--output json` prints a `DreamResult` with `schema_version`
`gptengage.dream.v1`, `generated_at`, `mode` (`dry_run`, `live` or
`live_skipped`), `outcome` (`ideas`, `no_supported_ideas`,
`insufficient_evidence`, `invalid_output`, `model_error` or `dry_run`), `cli`,
`model`, `effort`, `window`, `digest_key` (evidence only), `run_key` (digest
key plus backend, model, effort, prompt template version and gates), `sources`,
`digest_stats`, `preflight`, `ideas`, `rejected`, `calibration`, `abstained`,
`abstain_reason`, `prompt` (dry run only) and `raw_response_excerpt` (live
only, redacted, bounded to 4 KiB). Each idea carries its citations, verified
`evidence` quotes, `novelty` with `novelty_model` and `novelty_observed`,
`feasibility`, `impact`, `score`, `dedup` and `grounding`. A proposal draft is
`{"kind": "proposal_draft", "args": {name, rationale, remedy_type,
linked_friction_ids, oss_candidates}, "dream": {draft_id, digest_key,
snapshot_hash, citations, status, generated_at}}`.

If the backend is unknown or unavailable, or the model call fails, a
`DreamResult` with outcome `model_error` (redacted reason, at most 600 bytes) is
still written to `--out` before the command exits non-zero, so a broken run
never leaves an earlier result in place. The prompt wraps the digest and
archived titles in `BEGIN UNTRUSTED` / `END UNTRUSTED` fences tagged with a
per-digest nonce (deterministic, so dry runs stay byte-stable) and tells the
model to treat their contents as data. Fence markers inside harvested text are
replaced with `[fence-marker removed]`, in any letter case.

---

## gptengage generate-agents

Generate structured agent definitions for debates. This uses an LLM CLI to produce a validated JSON file you can pass to `gptengage debate --agent-file`.

### Syntax

```bash
gptengage generate-agents --topic <TOPIC> --roles <ROLES> --output <FILE> [OPTIONS]
```

### Required Arguments

| Argument | Description |
|----------|-------------|
| `--topic <TOPIC>` | Debate topic to seed agent generation |
| `--roles <ROLES>` | Comma-separated list of roles (e.g., `CEO,Architect,PM`) |
| `--output <FILE>` | Output path for the JSON file |

### Options

| Option | Description | Default |
|--------|-------------|---------|
| `--use-cli <CLI>` | CLI to use: `claude`, `codex`, or `gemini` | claude |
| `--timeout <SECONDS>` | Timeout in seconds | 120 |
| `--write` | Allow write access within the current directory | false |
| `--help` | Show help for this command | - |

### Examples

```bash
# Generate 3 agents for a microservices debate
gptengage generate-agents \
  --topic "Should we migrate to microservices?" \
  --roles "CEO,Principal Architect,Product Manager" \
  --output agents.json

# Use Codex for generation
gptengage generate-agents \
  --topic "API design strategy" \
  --roles "Backend Lead,Frontend Lead,DBA" \
  --output api-agents.json \
  --use-cli codex
```

### Notes

- Output is a JSON file with schema version `1.0`.
- Each agent includes `cli`, `persona`, `instructions`, `expertise`, and `communication_style`.
- Validation enforces required fields and minimum instruction length.

---

## Structured Output Specification

This section documents the stable output formats for `--output json` and `--output markdown`. LLM agents and automation tools can rely on these schemas as stable contracts.

### JSON Output Schema (`--output json`)

The JSON output conforms to the following schema. All fields are guaranteed present unless marked optional.

```json
{
  "$schema": "http://json-schema.org/draft-07/schema#",
  "title": "GPT Engage Debate Output",
  "type": "object",
  "required": ["topic", "rounds"],
  "properties": {
    "gptengage_version": {
      "type": "string",
      "description": "Optional. Version string of gptengage"
    },
    "topic": {
      "type": "string",
      "description": "The debate topic as provided by the user"
    },
    "rounds": {
      "type": "array",
      "description": "Array of rounds, each containing CLI responses",
      "items": {
        "type": "array",
        "description": "Array of CLI responses for this round",
        "items": {
          "type": "object",
          "required": ["cli", "response", "persona"],
          "properties": {
            "cli": {
              "type": "string",
              "description": "CLI identifier (e.g., claude, codex, gemini)"
            },
            "response": {
              "type": "string",
              "description": "The CLI's response text"
            },
            "persona": {
              "type": ["string", "null"],
              "description": "Persona/role assigned to this CLI for the debate, or null if none"
            }
          }
        }
      }
    }
  }
}
```

#### Example: Successful Debate

```json
{
  "gptengage_version": "1.0.0",
  "topic": "Should we use Rust instead of C?",
  "rounds": [
    [
      {
        "cli": "claude",
        "persona": null,
        "response": "Rust offers memory safety guarantees through its ownership system..."
      },
      {
        "cli": "codex",
        "persona": null,
        "response": "C provides decades of optimization and universal platform support..."
      },
      {
        "cli": "gemini",
        "persona": null,
        "response": "The choice depends heavily on your project constraints..."
      }
    ],
    [
      {
        "cli": "claude",
        "persona": null,
        "response": "Responding to Codex's point about platform support..."
      },
      {
        "cli": "codex",
        "persona": null,
        "response": "While memory safety is valuable, C developers can use static analyzers..."
      },
      {
        "cli": "gemini",
        "persona": null,
        "response": "Both previous responses highlight valid tradeoffs..."
      }
    ]
  ]
}
```

#### Example: Debate with Timeouts (Missing Responses)

```json
{
  "topic": "AI Safety",
  "rounds": [
    [
      {
        "cli": "claude",
        "persona": null,
        "response": "AI safety encompasses several key concerns..."
      },
      {
        "cli": "gemini",
        "persona": null,
        "response": "From a technical perspective, AI alignment..."
      }
    ]
  ]
}
```

#### Example: Debate with Personas

```json
{
  "topic": "Microservices vs Monolith",
  "rounds": [
    [
      {
        "cli": "claude",
        "persona": "Senior Architect",
        "response": "As a senior architect, I recommend evaluating team size first..."
      },
      {
        "cli": "codex",
        "persona": "DevOps Engineer",
        "response": "From an operations standpoint, microservices require robust CI/CD..."
      }
    ]
  ]
}
```

### Markdown Output Schema (`--output markdown`)

The markdown output follows a consistent structure suitable for documentation and rendering.

```markdown
# {topic}

## Round {n}

### {CLI Name}

{response text}

### {CLI Name}

{response text}

## Round {n+1}

...
```

#### Structure Specification

| Element | Format | Description |
|---------|--------|-------------|
| Document title | `# {topic}` | H1 heading with the debate topic |
| Round headers | `## Round {n}` | H2 heading, 1-indexed round number |
| CLI headers | `### {CLI Name}` | H3 heading with CLI name or `cli (persona)` |
| Response body | Plain text | CLI response with original formatting preserved |

#### Complete Markdown Example

```markdown
# Should we use Rust instead of C?

## Round 1

### claude

Rust offers memory safety guarantees through its ownership system, preventing common bugs like null pointer dereferences and buffer overflows at compile time.

### codex

C provides decades of optimization and universal platform support. Its simplicity makes it ideal for embedded systems and OS kernels.

### gemini

The choice depends heavily on your project constraints. New projects may benefit from Rust's safety, while existing C codebases have maintenance considerations.

## Round 2

### claude

Responding to Codex's point about platform support: Rust now targets most platforms C does, including embedded systems via `no_std`.

### codex

While memory safety is valuable, C developers can use static analyzers and sanitizers to catch many of the same issues Rust prevents.

### gemini

Both previous responses highlight valid tradeoffs. Consider team expertise and long-term maintenance costs in your decision.
```

### Schema Stability Guarantee

> **Important**: These output formats are considered stable public APIs. Breaking changes will only occur in major version releases (e.g., v2.0.0) and will be documented in the changelog with migration guidance.

**Agents can rely on:**
- Field names and types remaining consistent
- Required fields always being present
- The structure of nested arrays (rounds containing CLI responses)

**May change without notice:**
- Addition of new optional fields
- The presence or absence of responses when a CLI times out or is unavailable
- Whitespace in markdown output

---

## gptengage session

Manage persistent conversation sessions.

### Syntax

```bash
gptengage session <SUBCOMMAND> [ARGS] [OPTIONS]
```

### Subcommands

#### session list

List all active sessions.

```bash
$ gptengage session list

┌──────────────┬────────┬─────────────────────────┬──────────────┐
│ Session      │ CLI    │ Topic                   │ Last Used    │
├──────────────┼────────┼─────────────────────────┼──────────────┤
│ auth-review  │ claude │ Review my authenticatio │ 5 mins ago   │
│ perf-check   │ codex  │ Optimize database query │ 2 hours ago  │
└──────────────┴────────┴─────────────────────────┴──────────────┘
```

**Output columns:**
- **Session**: Session name (use with `--session <name>` in invoke)
- **CLI**: Which LLM is being used (claude, codex, or gemini)
- **Topic**: Session topic (first 23 characters)
- **Last Used**: Human-readable time ago (5s ago, 2h ago, etc.)

#### session show

Display full session history with all turns.

```bash
$ gptengage session show auth-review

Session: auth-review
CLI: claude
Topic: Review my authentication code
Created: 2024-01-04 08:30:00 UTC
Last interaction: 2024-01-04 10:45:00 UTC
Turns: 4

┌─────────────────────────────────────────────────────────┐
│ 1: [You]                                                │
│                                                         │
│ Review my authentication code                           │
│                                                         │
├─────────────────────────────────────────────────────────┤
│ 2: [Claude]                                             │
│                                                         │
│ I found 3 potential security issues...                  │
│                                                         │
├─────────────────────────────────────────────────────────┤
│ 3: [You]                                                │
│                                                         │
│ Fix the JWT vulnerability                              │
│                                                         │
├─────────────────────────────────────────────────────────┤
│ 4: [Claude]                                             │
│                                                         │
│ For JWT, use RS256 instead of HS256...                 │
│                                                         │
└─────────────────────────────────────────────────────────┘

To continue this session, run:
  gptengage invoke claude "<your message>" --session auth-review
```

#### session end

End and delete a session.

```bash
# Delete a specific session
$ gptengage session end auth-review
✓ Session 'auth-review' deleted.

# Delete all sessions
$ gptengage session end --all
✓ Deleted session: auth-review
✓ Deleted session: perf-check
✓ Deleted session: learning

All sessions deleted.
```

**Options:**
- `<NAME>` - Session name to delete (required unless using --all)
- `--all` - Delete all sessions at once

### Example Workflow

```bash
# Create a session for learning
$ gptengage invoke claude "Explain callbacks in JavaScript" --session callbacks

# Continue later
$ gptengage invoke claude "What's the difference between callbacks and promises?" --session callbacks

# Check session list
$ gptengage session list

# View full conversation
$ gptengage session show callbacks

# When done, clean up
$ gptengage session end callbacks
```

### Notes

- **Session files**: Stored in `~/.gptengage/sessions/<name>.json`
- **Persistence**: Sessions survive across terminal sessions and even reboots
- **Privacy**: Sessions are stored locally—nothing is sent to external servers
- **No automatic cleanup**: Sessions persist until you explicitly delete them with `session end`

> **Note**: Session names must be alphanumeric with hyphens or underscores. Spaces and special characters are not allowed.

> **Warning**: Deleting a session with `session end` is permanent and cannot be undone.

### See Also

- [gptengage invoke](#gptengage-invoke) - To create and continue sessions
- [gptengage status](#gptengage-status) - Quick overview of active sessions

---

## gptengage status

Show available CLIs and active sessions.

### Syntax

```bash
gptengage status
gptengage status --preflight [--timeout SECONDS] [--require BACKEND[,BACKEND...]]
```

Detection is not usability: a binary can exist on PATH while its
credentials are expired, its client is deprecated by the vendor, or its
quota is exhausted. `--preflight` issues one bounded read-only invocation
per detected backend and reports a typed reason:

| Reason | Meaning |
| --- | --- |
| `not-found` | Binary not on PATH |
| `auth-expired` | Credentials missing/expired or login required |
| `client-deprecated` | Vendor no longer supports this client/account tier |
| `quota` | Usage/rate limit reached |
| `timeout` | No terminal result within `--timeout` |
| `policy-blocked` | Invocation rejected by local safety policy (for example prohibited headless `claude -p`) |
| `rejected` | Request rejected before spawn (for example unsupported flag/model) |
| `unknown-backend` | Listed `--require` name is not a built-in CLI or installed plugin |
| `invocation-failed` | Any other observed failure |

`--preflight --require codex,opencode` exits non-zero unless every listed backend is
usable — use it before dispatching multi-backend work.

### Example Output

```bash
$ gptengage status --preflight --timeout 60

Preflight: one bounded invocation per detected backend (timeout 60s)

  claude  UNUSABLE  auth-expired: Failed to authenticate: OAuth session expired and could not be refreshed
  codex   UNUSABLE  quota: ERROR: You've hit your usage limit. ...
  gemini  UNUSABLE  client-deprecated: Error authenticating: IneligibleTierError: This client is no longer supported ...
```

### Example Output

```bash
$ gptengage status

GPT Engage v1.0.0

Detected CLIs:
  ✓ claude (Claude Code)
  ✓ codex (Codex CLI)
  ✓ gemini (Gemini CLI)

Active Sessions: 2
  • auth-review (claude) - 5 mins ago
  • perf-check (codex) - 2 hours ago

Config: ~/.gptengage/config.json
Sessions: ~/.gptengage/sessions/
```

### Interpretation

- **✓ CLI Name**: CLI is available and can be invoked
- **✗ CLI Name**: CLI is not installed or not in PATH
- **Active Sessions**: Count and quick preview of sessions
- **Paths**: Where configuration and sessions are stored

### Notes

- **Quick check**: Plain `gptengage status` checks binary availability only; pass `--preflight` to probe auth/quota/eligibility with bounded invocations
- **Pre-dispatch gate**: `--require` requires `--preflight` and exits non-zero if any listed backend is unusable or unknown
- **Troubleshooting**: If a CLI shows ✗, check installation and PATH

> **Note**: Without `--preflight`, `status` does not invoke any CLIs. With `--preflight`, it runs one bounded read-only invocation per selected backend.

### See Also

- [gptengage config](#gptengage-config) - View and modify configuration
- [gptengage session list](#session-list) - Detailed session listing
- [gptengage invoke](#gptengage-invoke) - Start using a detected CLI

---

## gptengage config

Manage GPT Engage configuration settings from the command line.

### Syntax

```bash
gptengage config <SUBCOMMAND> [ARGS]
```

### Subcommands

#### config list

Display all configuration settings and their current values.

```bash
$ gptengage config list

Configuration (~/.gptengage/config.json):

  defaultTimeout      = 120
  defaultDebateRounds = 3

CLI Configuration:

  claude:
    command    = claude
    invokeArgs = ["-p", "--tools", "Read", "--allowed-tools", "Read"]
    detected   = true

  codex:
    command    = codex
    invokeArgs = ["exec", "--sandbox", "read-only", "--cd", "."]
    detected   = true

  gemini:
    command    = gemini
    invokeArgs = ["--sandbox", "--include-directories", "."]
    detected   = false
```

#### config get

Get the value of a specific configuration key.

```bash
# Get a simple value
$ gptengage config get defaultTimeout
120

# Get a nested value using dot notation
$ gptengage config get clis.claude.command
claude

$ gptengage config get clis.codex.invokeArgs
["exec", "--sandbox", "read-only", "--cd", "."]
```

**Syntax:**
```bash
gptengage config get <KEY>
```

**Supported keys:**
| Key | Type | Description |
|-----|------|-------------|
| `defaultTimeout` | integer | Default timeout in seconds for CLI invocations |
| `defaultDebateRounds` | integer | Default number of rounds for debates |
| `clis.<name>.command` | string | Executable name for the CLI |
| `clis.<name>.invokeArgs` | array | Arguments passed before the prompt |
| `clis.<name>.detected` | boolean | Whether CLI was found in PATH (read-only) |

#### config set

Set a configuration value.

```bash
# Set default timeout to 180 seconds
$ gptengage config set defaultTimeout 180
✓ defaultTimeout = 180

# Set default debate rounds
$ gptengage config set defaultDebateRounds 5
✓ defaultDebateRounds = 5

# Change a CLI's command
$ gptengage config set clis.claude.command /usr/local/bin/claude
✓ clis.claude.command = /usr/local/bin/claude

# Set invoke arguments (use JSON array syntax)
$ gptengage config set clis.codex.invokeArgs '["exec", "--quiet"]'
✓ clis.codex.invokeArgs = ["exec", "--quiet"]
```

**Syntax:**
```bash
gptengage config set <KEY> <VALUE>
```

> **Warning**: Invalid configuration values may cause commands to fail. Use `gptengage status` to verify CLI detection after changing CLI settings.

> **Note**: The `detected` field is read-only and computed automatically based on PATH availability.

### Available Configuration Keys

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `defaultTimeout` | integer | 120 | Timeout in seconds for CLI invocations. Applied when `--timeout` is not specified. |
| `defaultDebateRounds` | integer | 3 | Number of debate rounds. Applied when `--rounds` is not specified. |
| `clis.claude.command` | string | `"claude"` | Command to invoke Claude CLI |
| `clis.claude.invokeArgs` | array | `["-p", "--tools", "Read", "--allowed-tools", "Read"]` | Arguments for Claude (print mode + read-only tools) |
| `clis.codex.command` | string | `"codex"` | Command to invoke Codex CLI |
| `clis.codex.invokeArgs` | array | `["exec", "--sandbox", "read-only", "--cd", "."]` | Arguments for Codex |
| `clis.gemini.command` | string | `"gemini"` | Command to invoke Gemini CLI |
| `clis.gemini.invokeArgs` | array | `["--sandbox", "--include-directories", "."]` | Arguments for Gemini |

### Examples

#### View Current Configuration

```bash
# List everything
$ gptengage config list

# Check specific values
$ gptengage config get defaultTimeout
$ gptengage config get clis.claude.invokeArgs
```

#### Adjust Timeouts

```bash
# Increase default timeout for slow network
$ gptengage config set defaultTimeout 180

# Verify the change
$ gptengage config get defaultTimeout
180
```

#### Configure a Custom CLI Path

```bash
# Use a specific Claude binary
$ gptengage config set clis.claude.command /opt/anthropic/claude

# Verify
$ gptengage status
# Should show: ✓ claude (Claude Code)
```

#### Modify CLI Arguments

```bash
# Add verbose flag to Gemini
$ gptengage config set clis.gemini.invokeArgs '["--sandbox", "--include-directories", ".", "--verbose"]'

# Check the result
$ gptengage config get clis.gemini.invokeArgs
["--sandbox", "--include-directories", ".", "--verbose"]
```

### Exit Codes

| Code | Meaning |
|------|---------|
| 0 | Success |
| 1 | Invalid key or configuration error |
| 2 | Invalid value format (e.g., non-integer for timeout) |

### Notes

- **Config file location**: `~/.gptengage/config.json`
- **Auto-creation**: Config file is created with defaults on first run if it doesn't exist
- **JSON format**: The config file is standard JSON; you can also edit it directly
- **Validation**: Values are validated on set; invalid values are rejected with an error message

> **Important**: Changes take effect immediately for subsequent commands. No restart is required.

### See Also

- [gptengage status](#gptengage-status) - Verify CLI detection after config changes
- [Configuration Reference](#configuration-reference) - Full config file documentation

---

## Global Options

These options work with any command:

| Option | Description |
|--------|-------------|
| `--help` | Show help for the command |
| `--version` | Show GPT Engage version |

---

## Configuration Reference

Modify behavior by editing `~/.gptengage/config.json`:

```json
{
  "defaultTimeout": 120,
  "defaultDebateRounds": 3,
  "clis": {
    "claude": {
      "command": "claude",
      "invokeArgs": ["-p", "--tools", "Read", "--allowed-tools", "Read"],
      "detected": true
    },
    "codex": {
      "command": "codex",
      "invokeArgs": ["exec", "--sandbox", "read-only", "--cd", "."],
      "detected": true
    },
    "gemini": {
      "command": "gemini",
      "invokeArgs": ["--sandbox", "--include-directories", "."],
      "detected": false
    }
  }
}
```

**Configuration keys:**
- `defaultTimeout`: Default timeout in seconds (used if --timeout not specified)
- `defaultDebateRounds`: Default number of debate rounds (used if --rounds not specified)
- `clis[<name>].command`: The command to execute
- `clis[<name>].invokeArgs`: Arguments to pass before the prompt
- `clis[<name>].detected`: Whether this CLI was detected on your system

---

## Tips & Tricks

### Redirect Debate Output

```bash
# Save debate to file
$ gptengage debate "Topic" > debate.txt

# Append to existing document
$ gptengage debate "Topic 2" >> document.md

# Pipe to other tools
$ gptengage debate "Topic" | less
$ gptengage debate "Topic" --output json | jq '.rounds | length'
```

### Invoke with Large Files

```bash
# Include a file that's too large to review manually
$ gptengage invoke claude "Find bugs in this" --context-file huge_file.rs

# Multiple files (use cat to combine)
$ gptengage invoke claude "Compare these" --context-file <(cat file1.rs file2.rs)
```

### Session Management

```bash
# Quickly check session count
$ gptengage session list | wc -l

# Find sessions by CLI
$ gptengage session list | grep claude

# Delete all claude sessions
$ gptengage session list | grep claude | awk '{print $1}' | xargs -I {} gptengage session end {}
```

### Batch Debates

```bash
# Run multiple debates and save results
for topic in "Rust vs Go" "Monolith vs Microservices" "REST vs GraphQL"
do
  gptengage debate "$topic" --output markdown >> debates.md
  echo "---" >> debates.md
done
```

## gptengage grill

```text
gptengage grill TOPIC --griller BACKEND --respondent BACKEND
  --griller-instructions FILE --respondent-instructions FILE --run-dir NEW_DIR
  [--griller-model MODEL] [--respondent-model MODEL]
  [--exchanges N] [--timeout SECONDS] [--show-dialogue]
  [--factory --specialist-backend BACKEND[,BACKEND...]
   [--max-specialists N] [--wave-deadline SECONDS]]
```

Both backends and role instruction files are required. Defaults are 3 exchanges
and 120 seconds per direct invocation. Invalid bounds, empty role instructions,
unsupported explicit model forwarding and an existing run directory are rejected
before the first call. No write-access flag is offered in this initial mode;
requested restrictions do not establish actual enforcement.

With `--factory`, one respondent answer per exchange may declare a bounded
specialist wave in a fenced `gptengage-wave` JSON block. The runtime validates
the declaration against `--max-specialists` (1-16, default 8) and the
`--specialist-backend` allowlist, preflights task model selection, dispatches
all tasks concurrently under `--wave-deadline` (default 600 seconds, bounded
per call by `--timeout`), and hands the reports only to the respondent for a
single reconciliation answer. Task ids, backends, outcomes and elapsed times
are public; specialist output stays private unless `--show-dialogue` is passed
(declared task text and the draft answer always remain in the private
checkpoints). Absent declarations leave linear
behavior unchanged. Malformed, over-limit, out-of-allowlist or
unsupported-model declarations dispatch nothing and are reconciled with an
explicit refusal reason.

The command emits JSON status, counts and checkpoint location. Dialogue is opt-in;
its text is model-authored and may echo input. Private numbered checkpoints retain
ordered call slots and full reports, including failures and wave declarations.
Failure or persistence error stops further calls and exits nonzero. A pending slot
or undelivered wave is completion-unknown, not an automatically resumable call. No
resume/replay, gradient or hard token cap is offered. See the README for privacy
and platform limitations.

### Invocation report interpretation

`invoke --output json` keeps stdout machine-readable and sends progress notices to
stderr. Invocation failures produce a report and nonzero exit where the invocation
boundary was reached; argument/input errors may occur before a report exists.
`outcome` is process/adapter status; `completion` is a separate backend observation.
Unknown usage is not zero usage, a submitted model is not an observed effective
model, and submitted sandbox arguments do not prove restriction enforcement.
