//! CLI argument parsing and command dispatching

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "gptengage")]
#[command(
    about = "Multi-AI CLI Orchestrator - Debate, Ideate & Invoke across Claude Code, Codex, agy, OpenCode, and Pi",
    long_about = "Multi-AI CLI Orchestrator - Debate, Ideate & Invoke across Claude Code, Codex, agy, OpenCode, and Pi

gptengage enables orchestration of multiple AI CLI tools (claude, codex, agy, opencode, pi)
for debates, ideation, code reviews, and bounded grilling. Per-backend sane defaults live in
~/.gptengage/config.toml (initialize with `gptengage config init`).

DEFAULT TIMEOUT:
    120 seconds per CLI invocation. Override with --timeout or config.toml [defaults].

QUICK START:
    gptengage status                    Check available CLIs and defaults
    gptengage config init               Write starter ~/.gptengage/config.toml
    gptengage invoke codex \"Hello\"      Simple invocation
    gptengage debate \"Topic\" --target codex --target opencode
    gptengage ideate \"Seed idea\" --sigma 1.5
    gptengage dream --dry-run           Preview a cited activity digest offline

For detailed help on any command, use: gptengage <command> --help"
)]
#[command(version)]
#[command(author)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Plan and manage a bounded fanout across CLI backends.
    Swarm(crate::commands::swarm::Args),
    /// Run a multi-AI debate (claude, codex, agy, opencode, pi, or plugins)
    ///
    /// Prefer repeatable --target (cli=...,model=...,effort=...,persona=...,access=...)
    /// or --spec-file for lossless model/effort/persona routing.
    #[command(verbatim_doc_comment)]
    Debate {
        /// The topic to debate (optional if using --prompt-file, --spec-file, or stdin)
        #[arg(default_value = "", verbatim_doc_comment)]
        topic: String,

        /// Read topic from a file instead of positional argv
        #[arg(long, verbatim_doc_comment)]
        prompt_file: Option<std::path::PathBuf>,

        /// File(s) to prepend as context (repeatable)
        #[arg(long, short = 'c', verbatim_doc_comment)]
        context_file: Vec<String>,

        /// Path to a version-1 JSON RunSpec file (or '-' for stdin)
        #[arg(long, verbatim_doc_comment)]
        spec_file: Option<String>,

        /// Select a single CLI to use for all participants (claude, codex, agy, opencode, pi)
        #[arg(long, conflicts_with_all = ["participants", "agent_file", "target"], verbatim_doc_comment)]
        agent: Option<String>,

        /// Number of instances to spawn when using --agent
        #[arg(long, requires = "agent", verbatim_doc_comment)]
        instances: Option<usize>,

        /// Model to use when --agent is specified
        #[arg(long, short = 'm', requires = "agent", verbatim_doc_comment)]
        model: Option<String>,

        /// Reasoning/thinking effort when --agent is specified
        #[arg(long, requires = "agent", verbatim_doc_comment)]
        effort: Option<String>,

        /// Repeatable participant spec: bare CLI or cli=...,model=...,effort=...,persona=...,access=...
        #[arg(long, conflicts_with_all = ["participants", "agent_file", "agent", "template"], verbatim_doc_comment)]
        target: Vec<String>,

        /// Legacy participant format: "cli:persona,cli:persona:model,..." (use --target for ':' model IDs)
        #[arg(long, short = 'p', conflicts_with_all = ["agent_file", "agent", "target"], verbatim_doc_comment)]
        participants: Option<String>,

        /// Path to agent definition file (JSON) with full agent specifications
        #[arg(long, conflicts_with_all = ["participants", "agent", "template", "target"], verbatim_doc_comment)]
        agent_file: Option<String>,

        /// Use a predefined debate template
        #[arg(long, conflicts_with_all = ["participants", "agent", "agent_file", "target"], verbatim_doc_comment)]
        template: Option<String>,

        /// Number of debate rounds (default: config.toml or 3)
        #[arg(long, short = 'r')]
        rounds: Option<usize>,

        /// Output format: text, json, markdown
        #[arg(long, short = 'o', default_value = "text")]
        output: String,

        /// Timeout per CLI invocation in seconds (default: config.toml or 120)
        #[arg(long, short = 't', verbatim_doc_comment)]
        timeout: Option<u64>,

        /// Allow write access within the current directory (default: read-only)
        #[arg(long, verbatim_doc_comment)]
        write: bool,

        /// How to interpret stdin when input is piped (auto | context | ignore)
        #[arg(long, value_enum, default_value = "auto", verbatim_doc_comment)]
        stdin_as: StdinMode,

        /// Generate a synthesis after the debate completes
        #[arg(long, verbatim_doc_comment)]
        synthesize: bool,

        /// CLI to use for synthesis generation (default: codex)
        #[arg(long, requires = "synthesize", verbatim_doc_comment)]
        synthesizer: Option<String>,

        /// Model override for the synthesizer
        #[arg(long, requires = "synthesize", verbatim_doc_comment)]
        synthesizer_model: Option<String>,

        /// Reasoning/thinking effort override for the synthesizer
        #[arg(long, requires = "synthesize", verbatim_doc_comment)]
        synthesizer_effort: Option<String>,

        /// Structured synthesizer target: cli=...,model=...,effort=...,provider=...,access=...
        #[arg(
            long,
            requires = "synthesize",
            conflicts_with_all = ["synthesizer", "synthesizer_model", "synthesizer_effort"],
            verbatim_doc_comment
        )]
        synthesizer_target: Option<String>,
    },

    /// Run bounded grilling with explicit roles and private checkpoints.
    ///
    /// Linear mode alternates griller and respondent. With --factory, one
    /// respondent answer may declare a bounded specialist wave: gptengage
    /// dispatches the declared tasks concurrently to the configured specialist
    /// backends under a wave deadline and returns the reports only to the
    /// respondent for one reconciliation answer. Backend access restrictions
    /// are requested, not independently verified.
    Grill {
        /// Topic text (optional when using --prompt-file/--topic-file, --spec-file, or stdin)
        #[arg(default_value = "")]
        topic: String,
        /// Read topic from a file instead of positional argv
        #[arg(long, alias = "topic-file")]
        prompt_file: Option<std::path::PathBuf>,
        /// File(s) to prepend as context (repeatable)
        #[arg(long, short = 'c')]
        context_file: Vec<String>,
        /// Path to a version-1 JSON RunSpec file (or '-' for stdin)
        #[arg(long)]
        spec_file: Option<String>,
        /// How to interpret stdin when input is piped (auto | context | ignore)
        #[arg(long, value_enum, default_value = "auto")]
        stdin_as: StdinMode,
        #[arg(long)]
        griller: String,
        #[arg(long)]
        respondent: String,
        #[arg(long)]
        griller_instructions: std::path::PathBuf,
        #[arg(long)]
        respondent_instructions: std::path::PathBuf,
        #[arg(long)]
        griller_model: Option<String>,
        #[arg(long)]
        respondent_model: Option<String>,
        #[arg(long)]
        griller_effort: Option<String>,
        #[arg(long)]
        respondent_effort: Option<String>,
        /// New private directory; existing paths are refused. No resume/replay.
        #[arg(long)]
        run_dir: std::path::PathBuf,
        #[arg(long)]
        exchanges: Option<u32>,
        /// Per direct invocation timeout in seconds; no hard token/spend cap (default: 120).
        #[arg(long)]
        timeout: Option<u64>,
        /// Include model-authored Q/A, which may echo supplied context.
        #[arg(long)]
        show_dialogue: bool,
        /// Enable respondent-owned specialist waves (factory topology).
        #[arg(long)]
        factory: bool,
        /// Specialist backend allowlist for factory waves; repeat or comma-separate.
        #[arg(long, value_delimiter = ',', requires = "factory")]
        specialist_backend: Vec<String>,
        /// Maximum specialist tasks accepted from one wave declaration (1-16).
        #[arg(long, default_value_t = 8, requires = "factory")]
        max_specialists: u32,
        /// Wall-clock deadline in seconds for one dispatched specialist wave.
        #[arg(long, default_value_t = 600, requires = "factory")]
        wave_deadline: u64,
    },

    /// Invoke one or more CLIs with a prompt (supports config.toml defaults, --target, --spec-file)
    #[command(verbatim_doc_comment)]
    Invoke {
        /// Which CLI to invoke: claude, codex, agy, opencode, pi, or a plugin name
        /// (optional when --target or --spec-file is provided)
        cli: Option<String>,

        /// The prompt to send (optional when using --prompt-file, --spec-file, or stdin)
        #[arg(default_value = "", verbatim_doc_comment)]
        prompt: String,

        /// Output text or a structured invocation report (JSON)
        #[arg(long, value_parser = ["text", "json"])]
        output: Option<String>,

        /// Model to use for the CLI (overrides ~/.gptengage/config.toml)
        #[arg(long, short = 'm', conflicts_with = "target", verbatim_doc_comment)]
        model: Option<String>,

        /// Reasoning/thinking effort: off|minimal|low|medium|high|xhigh|max
        #[arg(long, conflicts_with = "target", verbatim_doc_comment)]
        effort: Option<String>,

        /// Repeatable target spec for single or multi-backend fan-out:
        /// bare CLI name or cli=...,model=...,effort=...,provider=...,access=ro|rw
        #[arg(long, verbatim_doc_comment)]
        target: Vec<String>,

        /// Path to a version-1 JSON RunSpec file (or '-' for stdin)
        #[arg(long, verbatim_doc_comment)]
        spec_file: Option<String>,

        /// Read prompt from a file instead of positional argv
        #[arg(long, verbatim_doc_comment)]
        prompt_file: Option<std::path::PathBuf>,

        /// Execution mode: oneshot (default parallel fan-out) or session (persistent)
        #[arg(long, value_parser = ["oneshot", "session"], verbatim_doc_comment)]
        mode: Option<String>,

        /// Session name for persistent conversation
        #[arg(long, short = 's', verbatim_doc_comment)]
        session: Option<String>,

        /// Session topic description
        #[arg(long, verbatim_doc_comment)]
        topic: Option<String>,

        /// File(s) to include as context (repeatable)
        #[arg(long, short = 'c', verbatim_doc_comment)]
        context_file: Vec<String>,

        /// Image file(s) to attach for vision models (repeatable)
        #[arg(long, short = 'i', verbatim_doc_comment)]
        image: Vec<String>,

        /// Optional JSON schema file path to enforce structured output (codex, agy)
        #[arg(long, verbatim_doc_comment)]
        json_schema: Option<std::path::PathBuf>,

        /// Timeout in seconds (overrides config.toml default)
        #[arg(long, short = 't', verbatim_doc_comment)]
        timeout: Option<u64>,

        /// Allow write access within the current directory (default: read-only)
        #[arg(long, verbatim_doc_comment)]
        write: bool,

        /// How to interpret stdin when input is piped (auto | context | ignore)
        #[arg(long, value_enum, default_value = "auto", verbatim_doc_comment)]
        stdin_as: StdinMode,
    },

    /// Manage sessions
    #[command(subcommand)]
    Session(SessionCommands),

    /// Show status of detected CLIs and active sessions
    Status {
        /// Prove usability with one bounded invocation per detected backend
        /// (presence on PATH is not authentication or eligibility; f-2035)
        #[arg(long)]
        preflight: bool,
        /// Per-backend timeout for --preflight, in seconds
        #[arg(long, default_value_t = 60, requires = "preflight")]
        timeout: u64,
        /// With --preflight: probe only the listed backends (comma-separated
        /// built-ins or plugins) and exit non-zero unless all are usable
        #[arg(long, value_delimiter = ',', requires = "preflight")]
        require: Vec<String>,
    },

    /// Manage CLI plugins
    ///
    /// Plugins allow adding custom LLM CLIs without modifying GPT Engage source code.
    /// Plugin files are TOML configurations stored in ~/.gptengage/plugins/
    ///
    /// Examples:
    ///   # List installed plugins
    ///   gptengage plugin list
    ///
    ///   # Validate a plugin file
    ///   gptengage plugin validate ~/.gptengage/plugins/ollama.toml
    #[command(subcommand, verbatim_doc_comment)]
    Plugin(PluginCommands),

    /// Manage debate templates
    ///
    /// Templates provide pre-configured debate scenarios with defined participants,
    /// personas, and context settings for common use cases.
    ///
    /// Examples:
    ///   # List available templates
    ///   gptengage template list
    ///
    ///   # Show template details
    ///   gptengage template show code-review
    ///
    ///   # Use a template in a debate
    ///   gptengage debate "Review my auth code" --template code-review
    #[command(subcommand, verbatim_doc_comment)]
    Template(TemplateCommands),

    /// Manage configuration
    #[command(subcommand)]
    Config(ConfigCommands),

    /// Generate divergent ideas from a seed (evolutionary ideation)
    ///
    /// Uses sigma-based creativity levels to generate a tree of divergent ideas.
    /// Level 1 produces 3 orthogonal ideas; Level 2 expands each into 3 more.
    /// Use --select for human-in-the-loop selection of which L1 ideas to expand.
    ///
    /// Examples:
    ///   # Quick brainstorm (depth 1, 3 ideas)
    ///   gptengage ideate "Build a social app for pet owners" --sigma 1.0 --depth 1
    ///
    ///   # Full tree (depth 2, up to 12 ideas)
    ///   gptengage ideate "Build a social app for pet owners" --sigma 1.5
    ///
    ///   # Deep tree (depth 4, 120 ideas)
    ///   gptengage ideate "AI tutoring platform" --sigma 1.0 --depth 4
    ///
    ///   # Extreme creativity with custom sigma
    ///   gptengage ideate "Marketplace for freelancers" --sigma 2.7
    ///
    ///   # Beyond limits with --force
    ///   gptengage ideate "Space tourism" --sigma 5.0 --depth 7 --force
    ///
    ///   # Interactive selection of which L1 ideas to expand
    ///   gptengage ideate "AI tutoring platform" --sigma 2.0 --select
    ///
    ///   # JSON output for programmatic use
    ///   gptengage ideate "Marketplace for freelancers" --sigma 1.0 --output json
    ///
    ///   # Truecolor tree output
    ///   gptengage ideate "Build an app" --color truecolor
    #[command(verbatim_doc_comment)]
    Ideate {
        /// The seed idea to diverge from (optional when using --prompt-file, --spec-file, or stdin)
        #[arg(default_value = "", verbatim_doc_comment)]
        seed: String,

        /// Read seed from a file instead of positional argv
        #[arg(long, verbatim_doc_comment)]
        prompt_file: Option<std::path::PathBuf>,

        /// File(s) to prepend as context (repeatable)
        #[arg(long, short = 'c', verbatim_doc_comment)]
        context_file: Vec<String>,

        /// Path to a version-1 JSON RunSpec file (or '-' for stdin)
        #[arg(long, verbatim_doc_comment)]
        spec_file: Option<String>,

        /// Creativity level (0.0-3.0). Values above 3.0 require --force. (default: 1.0)
        #[arg(long, verbatim_doc_comment)]
        sigma: Option<f32>,

        /// Interactively select which L1 ideas to expand to L2
        #[arg(long, verbatim_doc_comment)]
        select: bool,

        /// Depth of idea tree (1-5). Values above 5 require --force. (default: 2)
        #[arg(long, verbatim_doc_comment)]
        depth: Option<u8>,

        /// Bypass sigma (>3.0) and depth (>5) safety limits
        #[arg(long, verbatim_doc_comment)]
        force: bool,

        /// Which CLI to use for generation (default: codex)
        #[arg(long, verbatim_doc_comment)]
        cli: Option<String>,

        /// Model override (defaults to config.toml `[backends.<cli>].model`)
        #[arg(long, short = 'm', verbatim_doc_comment)]
        model: Option<String>,

        /// Reasoning/thinking effort override
        #[arg(long, verbatim_doc_comment)]
        effort: Option<String>,

        /// Output format: text | json
        #[arg(long, short = 'o', default_value = "text", verbatim_doc_comment)]
        output: String,

        /// Timeout per CLI invocation in seconds (default: config.toml or 120)
        #[arg(long, short = 't', verbatim_doc_comment)]
        timeout: Option<u64>,

        /// Color mode: auto | truecolor | 256 | none
        #[arg(long, default_value = "auto", verbatim_doc_comment)]
        color: String,

        /// Display output in a scrollable pager (alternate screen)
        #[arg(long, verbatim_doc_comment)]
        pager: bool,

        /// How to interpret stdin when input is piped (auto | context | ignore)
        #[arg(long, value_enum, default_value = "auto", verbatim_doc_comment)]
        stdin_as: StdinMode,
    },

    /// Dream over recent activity: harvest a cited digest and ask one model for ideas
    ///
    /// Harvests recent git commits (no author data), a repo-root NEXT_SHELL_PROMPT.md
    /// handoff, an optional friction graph snapshot, an optional Haake memory export,
    /// context files and an optional focus prompt into a bounded, redacted digest in
    /// which every item has a citation id. A live run makes exactly one read-only call
    /// and validates the reply: ideas need known citations and verified verbatim
    /// evidence quotes, are deduplicated against existing proposals, families and
    /// archived dreams, and are scored. Nothing clearing the bar means abstention.
    ///
    /// Examples:
    ///   # Offline: show the sources, digest and prompt without calling a model
    ///   gptengage dream --dry-run --output json
    ///
    ///   # Live run over two repos plus a friction graph and Haake export
    ///   gptengage dream --repo . --repo ../other --since 3d \
    ///     --friction-graph graph.json --haake-file memories.json --out dream.json
    ///
    ///   # Keep an archive of dreams and write proposal drafts for review
    ///   gptengage dream --archive-dir dreams/ --drafts-dir drafts/ --out dreams/latest.json
    #[command(verbatim_doc_comment)]
    Dream {
        /// Harvest and render the prompt but never call a model (works offline)
        #[arg(long, verbatim_doc_comment)]
        dry_run: bool,

        /// Git repository to harvest (repeatable; default: the cwd if it is a git repo)
        #[arg(long, verbatim_doc_comment)]
        repo: Vec<std::path::PathBuf>,

        /// Window start: duration (90m, 24h, 7d, 2w), RFC3339, or YYYY-MM-DD
        #[arg(long, default_value = "7d", verbatim_doc_comment)]
        since: String,

        /// Read-only friction graph snapshot (JSON)
        #[arg(long, verbatim_doc_comment)]
        friction_graph: Option<std::path::PathBuf>,

        /// Haake memory export: JSON array, {memories}, {data:{memories}}, or JSONL
        #[arg(long, verbatim_doc_comment)]
        haake_file: Option<std::path::PathBuf>,

        /// Directory of earlier dream results (*.json) used for recurrence and dedup
        #[arg(long, verbatim_doc_comment)]
        archive_dir: Option<std::path::PathBuf>,

        /// Directory to write proposal drafts for ideas citing a friction (live runs only)
        #[arg(long, verbatim_doc_comment)]
        drafts_dir: Option<std::path::PathBuf>,

        /// File(s) to include verbatim (bounded) as cited context (repeatable)
        #[arg(long, short = 'c', verbatim_doc_comment)]
        context_file: Vec<String>,

        /// Read the operator focus prompt from a file
        #[arg(long, verbatim_doc_comment)]
        prompt_file: Option<std::path::PathBuf>,

        /// Path to a version-1 JSON RunSpec file (or '-' for stdin)
        #[arg(long, verbatim_doc_comment)]
        spec_file: Option<String>,

        /// Backend spec: bare CLI or cli=...,model=...,effort=... (at most one)
        #[arg(long, conflicts_with_all = ["model", "effort"], verbatim_doc_comment)]
        target: Vec<String>,

        /// Which CLI to call
        #[arg(
            long,
            default_value = "codex",
            conflicts_with = "target",
            verbatim_doc_comment
        )]
        cli: String,

        /// Model override (defaults to config.toml `[backends.<cli>].model`)
        #[arg(long, short = 'm', verbatim_doc_comment)]
        model: Option<String>,

        /// Reasoning/thinking effort override
        #[arg(long, verbatim_doc_comment)]
        effort: Option<String>,

        /// Timeout for the model call in seconds
        /// (default: config.toml `[backends.<cli>].timeout`, else 300)
        #[arg(long, short = 't', verbatim_doc_comment)]
        timeout: Option<u64>,

        /// Output format: text | json
        #[arg(long, short = 'o', default_value = "text", verbatim_doc_comment)]
        output: String,

        /// Maximum number of ideas to keep
        #[arg(long, default_value = "5", verbatim_doc_comment)]
        max_ideas: usize,

        /// Minimum effective novelty (0.0-1.0) an idea needs to survive
        #[arg(long, default_value = "0.35", verbatim_doc_comment)]
        novelty_floor: f32,

        /// Skip the model call when fewer activity items (excluding prompt/context) exist
        #[arg(long, default_value = "3", verbatim_doc_comment)]
        min_signal: usize,

        /// Write the DreamResult JSON here (rewritten stably when the digest is unchanged)
        #[arg(long, verbatim_doc_comment)]
        out: Option<std::path::PathBuf>,

        /// Stdin handling (default ignore: stdin is never read). Pass --stdin-as auto|context
        /// to read a piped focus prompt.
        #[arg(long, value_enum, default_value = "ignore", verbatim_doc_comment)]
        stdin_as: StdinMode,
    },

    /// Generate agent definitions for debate participants
    ///
    /// Uses AI to create detailed agent definitions with personas, instructions,
    /// expertise areas, and communication styles. Validates all fields before saving.
    ///
    /// Examples:
    ///   # Generate 3 agents for a microservices debate
    ///   gptengage generate-agents \
    ///     --topic "Should we migrate to microservices?" \
    ///     --roles "CEO,Principal Architect,Product Manager" \
    ///     --output agents.json
    ///
    ///   # Use Codex instead of Claude for generation
    ///   gptengage generate-agents \
    ///     --topic "API design strategy" \
    ///     --roles "Backend Lead,Frontend Lead,DBA" \
    ///     --output api-agents.json \
    ///     --use-cli codex
    ///
    ///   # Then use the generated file in a debate
    ///   gptengage debate "Should we migrate to microservices?" --agent-file agents.json
    ///
    /// Generated file format (schema version 1.0):
    ///   {
    ///     "schema_version": "1.0",
    ///     "generated_by": "gptengage-claude",
    ///     "participants": [
    ///       {
    ///         "cli": "claude",
    ///         "persona": "CEO",
    ///         "instructions": "Focus on business impact, ROI, and strategic alignment...",
    ///         "expertise": ["business strategy", "finance", "leadership"],
    ///         "communication_style": "Executive - concise and action-oriented"
    ///       }
    ///     ]
    ///   }
    #[command(verbatim_doc_comment)]
    GenerateAgents {
        /// The debate topic (used to generate relevant agent personas)
        ///
        /// This helps the AI create contextually appropriate agent definitions.
        /// Example: --topic "Should we adopt Kubernetes?"
        #[arg(long, verbatim_doc_comment)]
        topic: String,

        /// Comma-separated list of roles to generate
        ///
        /// Format: "Role1,Role2,Role3"
        /// Examples:
        ///   --roles "CEO,CTO,CFO"
        ///   --roles "Senior Engineer,Product Manager,Designer"
        ///   --roles "Security Expert,Compliance Officer,Legal Counsel"
        #[arg(long, verbatim_doc_comment)]
        roles: String,

        /// Output file path for generated agent definitions
        ///
        /// File will contain validated JSON with schema version 1.0
        /// Example: --output agents.json
        #[arg(long, short = 'o', verbatim_doc_comment)]
        output: String,

        /// CLI to use for generation (default: codex)
        ///
        /// Available: claude, codex, agy, opencode, pi, or an installed plugin
        /// Example: --use-cli codex
        #[arg(long, default_value = "codex", verbatim_doc_comment)]
        use_cli: String,

        /// Timeout in seconds
        ///
        /// The CLI process is terminated if it exceeds this duration.
        /// Default: 120 seconds (2 minutes)
        #[arg(long, short = 't', default_value = "120", verbatim_doc_comment)]
        timeout: u64,

        /// Allow write access within the current directory (default: read-only)
        #[arg(long, verbatim_doc_comment)]
        write: bool,
    },
}

/// How to interpret stdin input when piped
#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum StdinMode {
    /// Use stdin as the topic (debate) or prompt (invoke)
    #[default]
    Auto,
    /// Use stdin as additional context prepended to the topic/prompt
    Context,
    /// Ignore stdin input
    Ignore,
}

#[derive(Subcommand)]
pub enum SessionCommands {
    /// List all active sessions
    List,

    /// Show session details and history
    Show {
        /// Session name
        name: String,
    },

    /// End a session
    End {
        /// Session name (or --all for all sessions)
        name: Option<String>,

        /// End all sessions
        #[arg(long)]
        all: bool,
    },
}

/// Plugin management commands
#[derive(Subcommand)]
pub enum PluginCommands {
    /// List all installed plugins
    List,

    /// Validate a plugin file without installing
    Validate {
        /// Path to the plugin TOML file
        path: String,
    },
}

/// Template management commands
#[derive(Subcommand)]
pub enum TemplateCommands {
    /// List all available templates
    List,

    /// Show template details
    Show {
        /// Template name
        name: String,
    },
}

#[derive(Subcommand)]
pub enum ConfigCommands {
    /// Initialize starter ~/.gptengage/config.toml with per-backend defaults
    Init {
        /// Overwrite an existing config.toml
        #[arg(long)]
        force: bool,
    },

    /// Get a config value
    Get {
        /// Config key (e.g. default_timeout or backends.codex.model)
        key: String,
    },

    /// Set a legacy config value
    Set {
        /// Config key
        key: String,

        /// Config value
        value: String,
    },

    /// List all configuration
    List,
}

impl Cli {
    pub async fn execute(self) -> anyhow::Result<()> {
        use crate::commands::*;
        use crate::invokers::AccessMode;

        match self.command {
            Commands::Swarm(args) => swarm::run(args).await,
            Commands::Debate {
                topic,
                prompt_file,
                context_file,
                spec_file,
                agent,
                instances,
                model,
                effort,
                participants,
                target,
                agent_file,
                template,
                rounds,
                output,
                timeout,
                write,
                stdin_as,
                synthesize,
                synthesizer,
                synthesizer_model,
                synthesizer_effort,
                synthesizer_target,
            } => {
                debate::run_debate(debate::DebateOptions {
                    topic,
                    prompt_file,
                    context_files: context_file,
                    spec_file,
                    agent,
                    instances,
                    model,
                    effort,
                    participants,
                    targets: target,
                    agent_file,
                    template,
                    rounds,
                    output,
                    timeout,
                    access_mode: AccessMode::from_write_flag(write),
                    stdin_as,
                    synthesize,
                    synthesizer,
                    synthesizer_model,
                    synthesizer_effort,
                    synthesizer_target,
                })
                .await
            }

            Commands::Grill {
                topic,
                prompt_file,
                context_file,
                spec_file,
                stdin_as,
                griller,
                respondent,
                griller_instructions,
                respondent_instructions,
                griller_model,
                respondent_model,
                griller_effort,
                respondent_effort,
                run_dir,
                exchanges,
                timeout,
                show_dialogue,
                factory,
                specialist_backend,
                max_specialists,
                wave_deadline,
            } => {
                crate::commands::grill::run_grill(crate::commands::grill::GrillOptions {
                    topic,
                    prompt_file,
                    context_files: context_file,
                    spec_file,
                    stdin_as,
                    griller,
                    respondent,
                    griller_instructions,
                    respondent_instructions,
                    griller_model,
                    respondent_model,
                    griller_effort,
                    respondent_effort,
                    run_dir,
                    exchanges,
                    timeout,
                    show_dialogue,
                    factory,
                    specialist_backends: specialist_backend,
                    max_specialists,
                    wave_deadline,
                })
                .await
            }

            Commands::Invoke {
                cli,
                output,
                prompt,
                model,
                effort,
                target,
                spec_file,
                prompt_file,
                mode,
                session,
                topic,
                context_file,
                image,
                json_schema,
                timeout,
                write,
                stdin_as,
            } => {
                invoke::run_invoke(invoke::InvokeOptions {
                    cli,
                    model,
                    effort,
                    targets: target,
                    spec_file,
                    prompt,
                    prompt_file,
                    session_name: session,
                    topic,
                    context_files: context_file,
                    images: image,
                    json_schema,
                    mode,
                    timeout,
                    access_mode: AccessMode::from_write_flag(write),
                    stdin_as,
                    output,
                })
                .await
            }

            Commands::Session(session_cmd) => session::run_session(session_cmd).await,

            Commands::Status {
                preflight,
                timeout,
                require,
            } => status::run_status(preflight, timeout, &require).await,

            Commands::Plugin(plugin_cmd) => plugin::run_plugin(plugin_cmd).await,

            Commands::Template(template_cmd) => template::run_template(template_cmd).await,

            Commands::Config(config_cmd) => config::run_config(config_cmd),

            Commands::Ideate {
                seed,
                prompt_file,
                context_file,
                spec_file,
                sigma,
                select,
                depth,
                cli,
                model,
                effort,
                output,
                timeout,
                color,
                pager,
                force,
                stdin_as,
            } => {
                ideate::run_ideate(ideate::IdeateOptions {
                    seed,
                    prompt_file,
                    context_files: context_file,
                    spec_file,
                    sigma,
                    select,
                    depth,
                    cli,
                    model,
                    effort,
                    output,
                    timeout,
                    access_mode: AccessMode::ReadOnly,
                    color,
                    pager,
                    force,
                    stdin_as,
                })
                .await
            }

            Commands::Dream {
                dry_run,
                repo,
                since,
                friction_graph,
                haake_file,
                archive_dir,
                drafts_dir,
                context_file,
                prompt_file,
                spec_file,
                target,
                cli,
                model,
                effort,
                timeout,
                output,
                max_ideas,
                novelty_floor,
                min_signal,
                out,
                stdin_as,
            } => {
                crate::commands::dream::run_dream(crate::commands::dream::DreamOptions {
                    dry_run,
                    repos: repo,
                    since,
                    friction_graph,
                    haake_file,
                    archive_dir,
                    drafts_dir,
                    context_files: context_file,
                    prompt_file,
                    spec_file,
                    targets: target,
                    cli,
                    model,
                    effort,
                    timeout,
                    output,
                    max_ideas,
                    novelty_floor,
                    min_signal,
                    out,
                    stdin_as,
                })
                .await
            }

            Commands::GenerateAgents {
                topic,
                roles,
                output,
                use_cli,
                timeout,
                write,
            } => {
                generate_agents::run_generate_agents(
                    topic,
                    roles,
                    output,
                    use_cli,
                    timeout,
                    AccessMode::from_write_flag(write),
                )
                .await
            }
        }
    }
}
