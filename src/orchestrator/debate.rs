//! Debate orchestration - Run multi-round debates

use crate::config::ConfigManager;
use crate::invokers::{
    get_invoker_with_config, AccessMode, EffortLevel, InvocationOutcome, InvocationReport,
    InvocationRequest,
};
use serde::{Deserialize, Serialize};
use tokio::task;

pub struct DebateOrchestrator;

/// Full agent definition with persona, instructions, and metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDefinition {
    pub cli: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub persona: String,
    pub instructions: String,
    #[serde(default)]
    pub expertise: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub communication_style: Option<String>,
}

impl AgentDefinition {
    /// Validate that required fields are non-empty
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.cli.trim().is_empty() {
            return Err(anyhow::anyhow!("Agent 'cli' field cannot be empty"));
        }
        if self.persona.trim().is_empty() {
            return Err(anyhow::anyhow!(
                "Agent 'persona' field cannot be empty (required for agent definitions)"
            ));
        }
        if self.instructions.trim().is_empty() {
            return Err(anyhow::anyhow!(
                "Agent 'instructions' field cannot be empty (required for agent definitions)"
            ));
        }
        if self.instructions.len() < 10 {
            return Err(anyhow::anyhow!(
                "Agent 'instructions' must be at least 10 characters (got {})",
                self.instructions.len()
            ));
        }
        Ok(())
    }

    /// Convert to a Participant with enriched prompt building
    pub fn to_participant(&self) -> Participant {
        Participant {
            cli: self.cli.clone(),
            model: self.model.clone(),
            effort: None,
            provider: None,
            access_mode: None,
            persona: Some(self.persona.clone()),
            agent_definition: Some(self.clone()),
            model_source: None,
            effort_source: None,
            timeout: None,
        }
    }
}

/// Agent file schema
#[derive(Debug, Serialize, Deserialize)]
pub struct AgentFile {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generated_by: Option<String>,
    pub participants: Vec<AgentDefinition>,
}

fn default_schema_version() -> String {
    "1.0".to_string()
}

impl AgentFile {
    /// Load and validate an agent file
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("Failed to read agent file '{}': {}", path, e))?;

        let agent_file: AgentFile = serde_json::from_str(&content)
            .map_err(|e| anyhow::anyhow!("Failed to parse agent file '{}': {}", path, e))?;

        // Validate schema version
        if agent_file.schema_version != "1.0" {
            return Err(anyhow::anyhow!(
                "Unsupported schema version '{}'. Expected '1.0'",
                agent_file.schema_version
            ));
        }

        // Validate all participants
        if agent_file.participants.is_empty() {
            return Err(anyhow::anyhow!(
                "Agent file must contain at least one participant"
            ));
        }

        for (idx, agent) in agent_file.participants.iter().enumerate() {
            agent.validate().map_err(|e| {
                anyhow::anyhow!("Validation failed for participant {}: {}", idx + 1, e)
            })?;
        }

        Ok(agent_file)
    }

    /// Convert to a list of Participants
    pub fn to_participants(&self) -> Vec<Participant> {
        self.participants
            .iter()
            .map(|agent| agent.to_participant())
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Participant {
    pub cli: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<EffortLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_mode: Option<AccessMode>,
    pub persona: Option<String>,
    #[serde(skip)]
    pub agent_definition: Option<AgentDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
}

impl Participant {
    pub fn new(cli: String, persona: Option<String>) -> Self {
        Self {
            cli,
            model: None,
            effort: None,
            provider: None,
            access_mode: None,
            persona,
            agent_definition: None,
            model_source: None,
            effort_source: None,
            timeout: None,
        }
    }

    pub fn with_model(cli: String, model: Option<String>, persona: Option<String>) -> Self {
        Self {
            cli,
            model,
            effort: None,
            provider: None,
            access_mode: None,
            persona,
            agent_definition: None,
            model_source: None,
            effort_source: None,
            timeout: None,
        }
    }

    pub fn display_name(&self) -> String {
        let mut label = match &self.model {
            Some(m) => format!("{}:{}", self.cli, m),
            None => self.cli.clone(),
        };
        if let Some(e) = self.effort {
            label.push('@');
            label.push_str(e.as_str());
        }
        match &self.persona {
            Some(p) => format!("{} ({})", label, p),
            None => label,
        }
    }

    pub fn build_prompt_with_persona(&self, base_prompt: &str) -> String {
        // If we have a full agent definition, use rich context
        if let Some(agent_def) = &self.agent_definition {
            let mut context = String::from("[AGENT CONTEXT]\n");
            context.push_str(&format!("Role: {}\n", agent_def.persona));
            context.push_str(&format!("Instructions: {}\n", agent_def.instructions));

            if !agent_def.expertise.is_empty() {
                context.push_str(&format!("Expertise: {}\n", agent_def.expertise.join(", ")));
            }

            if let Some(style) = &agent_def.communication_style {
                context.push_str(&format!("Communication Style: {}\n", style));
            }

            context.push_str("[/AGENT CONTEXT]\n\n");
            context.push_str(base_prompt);
            return context;
        }

        // Fall back to simple persona context
        match &self.persona {
            Some(persona) => {
                format!(
                    "[ROLE CONTEXT]\nYou are participating in this debate as a {}. Respond from that perspective, drawing on the expertise, priorities, and viewpoints typical of this role.\n[/ROLE CONTEXT]\n\n{}",
                    persona, base_prompt
                )
            }
            None => base_prompt.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundResponse {
    pub cli: String,
    pub persona: Option<String>,
    pub response: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation: Option<InvocationReport>,
}

impl RoundResponse {
    pub fn display_name(&self) -> String {
        match &self.persona {
            Some(p) => format!("{} ({})", self.cli, p),
            None => self.cli.clone(),
        }
    }
}

/// Synthesis of a debate
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Synthesis {
    /// Brief summary of the debate
    pub summary: String,
    /// Points where participants agreed
    #[serde(default)]
    pub consensus_points: Vec<String>,
    /// Points where participants disagreed
    #[serde(default)]
    pub disagreement_points: Vec<String>,
    /// Key insights that emerged
    #[serde(default)]
    pub key_insights: Vec<String>,
    /// Final recommendation (if applicable)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DebateResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gptengage_version: Option<String>,
    pub topic: String,
    pub rounds: Vec<Vec<RoundResponse>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synthesis: Option<Synthesis>,
}

fn round_response(participant: &Participant, report: InvocationReport) -> RoundResponse {
    RoundResponse {
        cli: participant.cli.clone(),
        persona: participant.persona.clone(),
        response: if report.is_success() {
            report.stdout.clone()
        } else {
            format!(
                "Invocation {:?}: {}",
                report.outcome,
                report.diagnostic.as_deref().unwrap_or("unknown failure")
            )
        },
        invocation: Some(report),
    }
}

fn build_round_context(
    topic: &str,
    round: usize,
    previous_round: Option<&[RoundResponse]>,
) -> String {
    let mut base_context = format!("Topic: {}\n\nRound {}\n\n", topic, round);
    if let Some(prev_round) = previous_round {
        base_context.push_str("Previous responses:\n");
        for response in prev_round.iter().filter(|response| {
            response
                .invocation
                .as_ref()
                .is_none_or(InvocationReport::is_success)
        }) {
            base_context.push_str(&format!(
                "{}: {}\n\n",
                response.display_name(),
                response.response
            ));
        }
    }
    base_context.push_str("Please provide your perspective on this topic.");
    base_context
}

async fn run_round(
    participants: &[Participant],
    base_context: &str,
    timeout: u64,
    access_mode: AccessMode,
) -> Vec<RoundResponse> {
    let config = ConfigManager::new().unwrap_or_else(|e| {
        eprintln!("Warning: failed to load config.toml: {e}");
        ConfigManager::default()
    });
    let tasks: Vec<_> = participants
        .iter()
        .map(|participant| {
            let participant_clone = participant.clone();
            let ctx = participant_clone.build_prompt_with_persona(base_context);
            let cfg = config.clone();
            task::spawn(async move {
                let effective_access = participant_clone.access_mode.unwrap_or(access_mode);
                let report = match get_invoker_with_config(&participant_clone.cli, &cfg) {
                    Some(invoker) => {
                        let req = InvocationRequest {
                            prompt: &ctx,
                            timeout: participant_clone.timeout.unwrap_or(timeout),
                            access_mode: effective_access,
                            model: participant_clone.model.as_deref(),
                            effort: participant_clone.effort,
                            provider: participant_clone.provider.as_deref(),
                            images: &[],
                            json_schema: None,
                            model_source: participant_clone
                                .model_source
                                .as_deref()
                                .or_else(|| participant_clone.model.as_deref().map(|_| "explicit")),
                            effort_source: participant_clone
                                .effort_source
                                .as_deref()
                                .or_else(|| participant_clone.effort.map(|_| "explicit")),
                        };
                        invoker.invoke_request(&req).await
                    }
                    None => InvocationReport {
                        outcome: InvocationOutcome::Rejected,
                        diagnostic: Some(format!("Unknown CLI '{}'", participant_clone.cli)),
                        ..InvocationReport::unknown(
                            &participant_clone.cli,
                            participant_clone.model.as_deref(),
                            effective_access,
                        )
                    },
                };
                round_response(&participant_clone, report)
            })
        })
        .collect();

    futures::future::join_all(tasks)
        .await
        .into_iter()
        .zip(participants)
        .map(|(result, participant)| match result {
            Ok(response) => response,
            Err(error) => round_response(
                participant,
                InvocationReport {
                    outcome: InvocationOutcome::Failed,
                    diagnostic: Some(format!("Invocation task failed: {error}")),
                    ..InvocationReport::unknown(
                        &participant.cli,
                        participant.model.as_deref(),
                        participant.access_mode.unwrap_or(access_mode),
                    )
                },
            ),
        })
        .collect()
}

fn round_all_failed(responses: &[RoundResponse]) -> bool {
    responses.iter().all(|response| {
        response
            .invocation
            .as_ref()
            .is_some_and(|report| !report.is_success())
    })
}

impl DebateOrchestrator {
    /// Run a debate with specific participants
    pub async fn run_debate_with_participants(
        topic: &str,
        participants: Vec<Participant>,
        num_rounds: usize,
        timeout: u64,
        access_mode: AccessMode,
    ) -> anyhow::Result<DebateResult> {
        if participants.is_empty() {
            return Err(anyhow::anyhow!("At least one participant is required"));
        }

        let mut rounds: Vec<Vec<RoundResponse>> = Vec::new();
        for round in 1..=num_rounds {
            eprintln!("Running round {} of {}...", round, num_rounds);
            let previous = if round > 1 {
                rounds.last().map(Vec::as_slice)
            } else {
                None
            };
            let base_context = build_round_context(topic, round, previous);
            let round_responses =
                run_round(&participants, &base_context, timeout, access_mode).await;
            let all_failed = round_all_failed(&round_responses);
            rounds.push(round_responses);
            if all_failed {
                break;
            }
        }

        Ok(DebateResult {
            gptengage_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            topic: topic.to_string(),
            rounds,
            synthesis: None,
        })
    }

    /// Generate a synthesis of a debate result
    pub async fn generate_synthesis(
        result: &DebateResult,
        synthesizer_cli: &str,
        timeout: u64,
        access_mode: AccessMode,
    ) -> anyhow::Result<Synthesis> {
        Self::generate_synthesis_with_options(
            result,
            synthesizer_cli,
            None,
            None,
            None,
            timeout,
            access_mode,
        )
        .await
    }

    /// Generate a synthesis with optional model, effort, and provider overrides.
    pub async fn generate_synthesis_with_options(
        result: &DebateResult,
        synthesizer_cli: &str,
        model: Option<&str>,
        effort: Option<EffortLevel>,
        provider: Option<&str>,
        timeout: u64,
        access_mode: AccessMode,
    ) -> anyhow::Result<Synthesis> {
        // Build debate transcript for synthesis
        let mut transcript = String::new();
        for (round_num, round_responses) in result.rounds.iter().enumerate() {
            transcript.push_str(&format!("ROUND {}:\n", round_num + 1));
            for response in round_responses.iter().filter(|response| {
                response
                    .invocation
                    .as_ref()
                    .is_none_or(InvocationReport::is_success)
            }) {
                transcript.push_str(&format!(
                    "{}:\n{}\n\n",
                    response.display_name(),
                    response.response
                ));
            }
            transcript.push('\n');
        }

        let synthesis_prompt = format!(
            r#"[SYNTHESIS REQUEST]
You are synthesizing a multi-participant debate.

TOPIC: {}

DEBATE TRANSCRIPT:
{}

Generate a structured synthesis with:
1. A 2-3 sentence summary of the debate
2. Points where participants reached consensus
3. Points where participants disagreed
4. Key insights that emerged
5. A recommendation (if applicable)

Respond with JSON in this exact format:
{{
  "summary": "...",
  "consensus_points": ["...", "..."],
  "disagreement_points": ["...", "..."],
  "key_insights": ["...", "..."],
  "recommendation": "..." or null
}}
[/SYNTHESIS REQUEST]"#,
            result.topic, transcript
        );

        // Get the synthesizer invoker
        let config = ConfigManager::new().unwrap_or_else(|e| {
            eprintln!("Warning: failed to load config.toml: {e}");
            ConfigManager::default()
        });
        let invoker = get_invoker_with_config(synthesizer_cli, &config).ok_or_else(|| {
            anyhow::anyhow!(
                "Synthesizer CLI '{}' not found. Use claude, codex, agy, opencode, pi, or an installed plugin.",
                synthesizer_cli
            )
        })?;

        if !invoker.is_available() {
            return Err(anyhow::anyhow!(
                "Synthesizer CLI '{}' is not available.",
                synthesizer_cli
            ));
        }

        eprintln!("Generating synthesis with {}...", synthesizer_cli);
        let req = InvocationRequest {
            prompt: &synthesis_prompt,
            timeout,
            access_mode,
            model,
            effort,
            provider,
            images: &[],
            json_schema: None,
            model_source: model.map(|_| "explicit"),
            effort_source: effort.map(|_| "explicit"),
        };
        let response = invoker.invoke_request(&req).await.into_text()?;

        // Parse the JSON from the response
        Self::parse_synthesis_response(&response)
    }

    /// Parse synthesis JSON from LLM response
    fn parse_synthesis_response(response: &str) -> anyhow::Result<Synthesis> {
        // Try to extract JSON from the response (it may be wrapped in markdown or text)
        let json_start = response.find('{');
        let json_end = response.rfind('}');

        if let (Some(start), Some(end)) = (json_start, json_end) {
            if start < end {
                let json_str = &response[start..=end];
                if let Ok(synthesis) = serde_json::from_str::<Synthesis>(json_str) {
                    return Ok(synthesis);
                }
            }
        }

        // If JSON parsing fails, create a basic synthesis from the text
        Ok(Synthesis {
            summary: response.trim().to_string(),
            consensus_points: vec![],
            disagreement_points: vec![],
            key_insights: vec![],
            recommendation: None,
        })
    }

    /// Run a debate with default participants (Claude, Codex, agy without personas)
    pub async fn run_debate(
        topic: &str,
        num_rounds: usize,
        timeout: u64,
        access_mode: AccessMode,
    ) -> anyhow::Result<DebateResult> {
        let participants = vec![
            Participant::new("claude".to_string(), None),
            Participant::new("codex".to_string(), None),
            Participant::new("agy".to_string(), None),
        ];

        Self::run_debate_with_participants(topic, participants, num_rounds, timeout, access_mode)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_round_response_creation() {
        let response = RoundResponse {
            invocation: None,
            cli: "Claude".to_string(),
            persona: None,
            response: "This is Claude's perspective".to_string(),
        };

        assert_eq!(response.cli, "Claude");
        assert_eq!(response.persona, None);
        assert_eq!(response.response, "This is Claude's perspective");
        assert_eq!(response.display_name(), "Claude");
    }

    #[test]
    fn test_round_response_with_persona() {
        let response = RoundResponse {
            invocation: None,
            cli: "Claude".to_string(),
            persona: Some("CEO".to_string()),
            response: "From a CEO perspective...".to_string(),
        };

        assert_eq!(response.cli, "Claude");
        assert_eq!(response.persona, Some("CEO".to_string()));
        assert_eq!(response.display_name(), "Claude (CEO)");
    }

    #[test]
    fn test_round_response_serialization() {
        let response = RoundResponse {
            invocation: None,
            cli: "Codex".to_string(),
            persona: Some("Architect".to_string()),
            response: "This is Codex's perspective".to_string(),
        };

        let json = serde_json::to_string(&response).unwrap();
        let deserialized: RoundResponse = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.cli, "Codex");
        assert_eq!(deserialized.persona, Some("Architect".to_string()));
        assert_eq!(deserialized.response, "This is Codex's perspective");
    }

    #[test]
    fn test_debate_result_creation() {
        let result = DebateResult {
            gptengage_version: Some("0.1.0".to_string()),
            topic: "Should we use Rust?".to_string(),
            rounds: vec![vec![
                RoundResponse {
                    invocation: None,
                    cli: "Claude".to_string(),
                    persona: None,
                    response: "Yes, Rust is great".to_string(),
                },
                RoundResponse {
                    invocation: None,
                    cli: "Gemini".to_string(),
                    persona: None,
                    response: "Go is simpler".to_string(),
                },
            ]],
            synthesis: None,
        };

        assert_eq!(result.topic, "Should we use Rust?");
        assert_eq!(result.rounds.len(), 1);
        assert_eq!(result.rounds[0].len(), 2);
        assert_eq!(result.rounds[0][0].cli, "Claude");
    }

    #[test]
    fn test_debate_result_multiple_rounds() {
        // Round 1
        let rounds = vec![
            vec![
                RoundResponse {
                    invocation: None,
                    cli: "Claude".to_string(),
                    persona: None,
                    response: "Round 1: Claude's view".to_string(),
                },
                RoundResponse {
                    invocation: None,
                    cli: "Codex".to_string(),
                    persona: None,
                    response: "Round 1: Codex's view".to_string(),
                },
            ],
            // Round 2
            vec![
                RoundResponse {
                    invocation: None,
                    cli: "Claude".to_string(),
                    persona: None,
                    response: "Round 2: Claude's refined view".to_string(),
                },
                RoundResponse {
                    invocation: None,
                    cli: "Codex".to_string(),
                    persona: None,
                    response: "Round 2: Codex's refined view".to_string(),
                },
            ],
        ];

        let result = DebateResult {
            gptengage_version: None,
            topic: "Test Topic".to_string(),
            rounds,
            synthesis: None,
        };

        assert_eq!(result.rounds.len(), 2);
        assert_eq!(result.rounds[0].len(), 2);
        assert_eq!(result.rounds[1].len(), 2);
        assert!(result.rounds[1][0].response.contains("Round 2"));
    }

    #[test]
    fn test_debate_result_serialization() {
        let result = DebateResult {
            gptengage_version: Some("0.1.0".to_string()),
            topic: "Tabs vs Spaces".to_string(),
            rounds: vec![vec![
                RoundResponse {
                    invocation: None,
                    cli: "Claude".to_string(),
                    persona: None,
                    response: "Tabs are consistent".to_string(),
                },
                RoundResponse {
                    invocation: None,
                    cli: "Gemini".to_string(),
                    persona: None,
                    response: "Spaces are standard".to_string(),
                },
            ]],
            synthesis: None,
        };

        let json = serde_json::to_string(&result).unwrap();
        let deserialized: DebateResult = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.topic, "Tabs vs Spaces");
        assert_eq!(deserialized.rounds.len(), 1);
        assert_eq!(deserialized.rounds[0].len(), 2);
    }

    #[test]
    fn test_debate_result_empty_rounds() {
        let result = DebateResult {
            gptengage_version: None,
            topic: "Empty debate".to_string(),
            rounds: vec![],
            synthesis: None,
        };

        assert_eq!(result.rounds.len(), 0);
        assert_eq!(result.topic, "Empty debate");
    }

    #[test]
    fn test_round_response_clone() {
        let response1 = RoundResponse {
            invocation: None,
            cli: "Claude".to_string(),
            persona: Some("CEO".to_string()),
            response: "Test response".to_string(),
        };

        let response2 = response1.clone();

        assert_eq!(response1.cli, response2.cli);
        assert_eq!(response1.persona, response2.persona);
        assert_eq!(response1.response, response2.response);
    }

    #[test]
    fn test_round_response_with_long_content() {
        let long_response = "a".repeat(10000);
        let response = RoundResponse {
            invocation: None,
            cli: "Claude".to_string(),
            persona: None,
            response: long_response.clone(),
        };

        assert_eq!(response.response.len(), 10000);

        // Verify serialization works with large content
        let json = serde_json::to_string(&response).unwrap();
        let deserialized: RoundResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.response.len(), 10000);
    }

    #[test]
    fn test_debate_result_with_special_chars() {
        let result = DebateResult {
            gptengage_version: Some("0.1.0".to_string()),
            topic: "Test with 特殊 characters & symbols! 🚀".to_string(),
            rounds: vec![vec![RoundResponse {
                invocation: None,
                cli: "Claude".to_string(),
                persona: None,
                response: "Response with unicode: émojis: 🎉".to_string(),
            }]],
            synthesis: None,
        };

        let json = serde_json::to_string(&result).unwrap();
        let deserialized: DebateResult = serde_json::from_str(&json).unwrap();

        assert!(deserialized.topic.contains("特殊"));
        assert!(deserialized.rounds[0][0].response.contains("🎉"));
    }

    #[test]
    fn test_participant_creation() {
        let p1 = Participant::new("claude".to_string(), None);
        assert_eq!(p1.cli, "claude");
        assert_eq!(p1.persona, None);
        assert_eq!(p1.display_name(), "claude");

        let p2 = Participant::new("claude".to_string(), Some("CEO".to_string()));
        assert_eq!(p2.cli, "claude");
        assert_eq!(p2.persona, Some("CEO".to_string()));
        assert_eq!(p2.display_name(), "claude (CEO)");
    }

    #[test]
    fn test_participant_prompt_building() {
        let base = "Discuss the topic";

        let p1 = Participant::new("claude".to_string(), None);
        let prompt1 = p1.build_prompt_with_persona(base);
        assert_eq!(prompt1, base);

        let p2 = Participant::new("claude".to_string(), Some("CEO".to_string()));
        let prompt2 = p2.build_prompt_with_persona(base);
        assert!(prompt2.contains("ROLE CONTEXT"));
        assert!(prompt2.contains("CEO"));
        assert!(prompt2.contains(base));
    }
    #[tokio::test]
    async fn unknown_participant_failure_is_preserved_and_stops_empty_rounds() {
        let participant = Participant::with_model(
            "gptengage-nonexistent-fixture".into(),
            Some("requested".into()),
            None,
        );
        let result = DebateOrchestrator::run_debate_with_participants(
            "topic",
            vec![participant],
            3,
            1,
            AccessMode::ReadOnly,
        )
        .await
        .unwrap();
        assert_eq!(result.rounds.len(), 1);
        let report = result.rounds[0][0].invocation.as_ref().unwrap();
        assert_eq!(report.outcome, InvocationOutcome::Rejected);
        assert_eq!(report.requested_model.as_deref(), Some("requested"));
    }

    #[test]
    fn failed_response_has_explicit_diagnostic_and_report() {
        let participant = Participant::new("fixture".into(), None);
        let report = InvocationReport {
            outcome: InvocationOutcome::TimedOut,
            diagnostic: Some("timeout".into()),
            ..InvocationReport::unknown("fixture", None, AccessMode::ReadOnly)
        };
        let response = round_response(&participant, report);
        assert!(response.response.contains("TimedOut"));
        assert!(!response.invocation.unwrap().is_success());
    }

    #[test]
    fn build_round_context_excludes_failed_invocations_and_keeps_legacy() {
        let prev = vec![
            RoundResponse {
                cli: "legacy".into(),
                persona: None,
                response: "LEGACY VIEW".into(),
                invocation: None,
            },
            RoundResponse {
                cli: "ok-cli".into(),
                persona: None,
                response: "SUCCEEDED VIEW".into(),
                invocation: Some(InvocationReport {
                    outcome: InvocationOutcome::Succeeded,
                    ..InvocationReport::unknown("ok-cli", None, AccessMode::ReadOnly)
                }),
            },
            RoundResponse {
                cli: "bad-cli".into(),
                persona: None,
                response: "FAILED VIEW".into(),
                invocation: Some(InvocationReport {
                    outcome: InvocationOutcome::Failed,
                    ..InvocationReport::unknown("bad-cli", None, AccessMode::ReadOnly)
                }),
            },
        ];
        let ctx = build_round_context("topic", 2, Some(&prev));
        assert!(ctx.contains("LEGACY VIEW"));
        assert!(ctx.contains("SUCCEEDED VIEW"));
        assert!(!ctx.contains("FAILED VIEW"));
    }

    #[test]
    fn round_all_failed_distinguishes_mixed_and_all_failed() {
        let ok = RoundResponse {
            cli: "ok".into(),
            persona: None,
            response: "ok".into(),
            invocation: Some(InvocationReport {
                outcome: InvocationOutcome::Succeeded,
                ..InvocationReport::unknown("ok", None, AccessMode::ReadOnly)
            }),
        };
        let bad = RoundResponse {
            cli: "bad".into(),
            persona: None,
            response: "bad".into(),
            invocation: Some(InvocationReport {
                outcome: InvocationOutcome::Failed,
                ..InvocationReport::unknown("bad", None, AccessMode::ReadOnly)
            }),
        };
        assert!(!round_all_failed(&[ok, bad.clone()]));
        assert!(round_all_failed(&[bad]));
    }
}
