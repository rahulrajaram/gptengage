//! Configuration management
//!
//! Primary configuration lives at `~/.gptengage/config.toml` with `[defaults]`
//! and per-backend `[backends.<name>]` sections (claude, codex, opencode, agy, pi).
//! Legacy `~/.gptengage/config.json` is still read as a fallback when `config.toml`
//! is absent.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Global default settings under `[defaults]` in `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DefaultsConfig {
    #[serde(default = "default_timeout")]
    pub timeout: u64,
    #[serde(default = "default_debate_rounds")]
    pub debate_rounds: usize,
    #[serde(default = "default_invoke_mode")]
    pub invoke_mode: String,
    #[serde(default = "default_invoke_targets")]
    pub invoke_targets: Vec<String>,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            timeout: default_timeout(),
            debate_rounds: default_debate_rounds(),
            invoke_mode: default_invoke_mode(),
            invoke_targets: default_invoke_targets(),
        }
    }
}

/// Per-backend default settings under `[backends.<name>]` in `config.toml`.
///
/// Never store secrets or API keys in this file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackendDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gptqueue_binary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readonly_args: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_args: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// Non-secret environment variables applied to child processes for this backend.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
struct TomlConfigFile {
    #[serde(default)]
    defaults: DefaultsConfig,
    #[serde(default)]
    backends: BTreeMap<String, BackendDefaults>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigManager {
    #[serde(default = "default_timeout")]
    pub default_timeout: u64,
    #[serde(default = "default_debate_rounds")]
    pub default_debate_rounds: usize,
    #[serde(default)]
    pub clis: HashMap<String, CliConfig>,
    #[serde(skip)]
    pub defaults: DefaultsConfig,
    #[serde(skip)]
    pub backends: BTreeMap<String, BackendDefaults>,
}

fn default_timeout() -> u64 {
    120
}

fn default_debate_rounds() -> usize {
    3
}

fn default_invoke_mode() -> String {
    "oneshot".to_string()
}

fn default_invoke_targets() -> Vec<String> {
    vec!["agy".to_string(), "claude".to_string(), "codex".to_string()]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliConfig {
    pub command: String,
    pub invoke_args: Vec<String>,
    pub detected: bool,
}

/// Expand a leading `~` or `~/` using `HOME` (falling back to `USERPROFILE`).
pub fn expand_tilde(path: &str) -> String {
    if path == "~" || path.starts_with("~/") {
        let home = std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .or_else(|| std::env::var("USERPROFILE").ok().filter(|h| !h.is_empty()));
        if let Some(home) = home {
            if path == "~" {
                return home;
            }
            return format!("{}{}", home.trim_end_matches('/'), &path[1..]);
        }
    }
    path.to_string()
}

impl Default for ConfigManager {
    fn default() -> Self {
        let defaults = DefaultsConfig::default();
        Self {
            default_timeout: defaults.timeout,
            default_debate_rounds: defaults.debate_rounds,
            clis: HashMap::new(),
            defaults,
            backends: BTreeMap::new(),
        }
    }
}

impl ConfigManager {
    pub fn new() -> Result<Self> {
        let config_dir = Self::get_config_dir()?;
        Self::load_from_dir(&config_dir)
    }

    /// Load configuration from an explicit directory (`config.toml`, else `config.json`, else defaults).
    pub fn load_from_dir(config_dir: &Path) -> Result<Self> {
        let toml_path = config_dir.join("config.toml");
        if toml_path.exists() {
            let content = std::fs::read_to_string(&toml_path)
                .with_context(|| format!("Failed to read {}", toml_path.display()))?;
            let parsed: TomlConfigFile = toml::from_str(&content)
                .with_context(|| format!("Failed to parse {}", toml_path.display()))?;
            let backends = parsed
                .backends
                .into_iter()
                .map(|(k, v)| (k.to_lowercase(), v))
                .collect();
            return Ok(Self {
                default_timeout: parsed.defaults.timeout,
                default_debate_rounds: parsed.defaults.debate_rounds,
                clis: HashMap::new(),
                defaults: parsed.defaults,
                backends,
            });
        }

        let json_path = config_dir.join("config.json");
        if json_path.exists() {
            let content = std::fs::read_to_string(&json_path)
                .with_context(|| format!("Failed to read {}", json_path.display()))?;
            let mut config: ConfigManager = serde_json::from_str(&content)
                .with_context(|| format!("Failed to parse {}", json_path.display()))?;
            config.defaults = DefaultsConfig {
                timeout: config.default_timeout,
                debate_rounds: config.default_debate_rounds,
                ..DefaultsConfig::default()
            };
            return Ok(config);
        }

        Ok(Self::default())
    }

    /// Return configured defaults for a backend (case-insensitive).
    pub fn backend(&self, name: &str) -> Option<&BackendDefaults> {
        self.backends.get(&name.to_lowercase())
    }

    /// Starter `config.toml` template with verified guest defaults and no secrets.
    pub fn starter_toml() -> String {
        r#"# gptengage configuration — per-backend sane defaults.
# Do NOT put secrets or API keys in this file.
# Precedence: explicit CLI flags / --target / --spec-file
#           > [backends.<name>] in this file
#           > [defaults] in this file (fallback: legacy config.json)
#           > child CLI default.

[defaults]
timeout = 120
debate_rounds = 3
invoke_mode = "oneshot" # oneshot | session
invoke_targets = ["agy", "claude", "codex"]

[backends.claude]
# gptqueue_binary = "/path/to/gptqueue"
model = "claude-opus-5-5"
effort = "high"

[backends.codex]
model = "gpt-6.3-astra"
effort = "low"

[backends.opencode]
binary = "~/.opencode/bin/opencode"
provider = "opencode-go"
model = "opencode-go/deepseek-v4.1-flash"
effort = "high"
agent = "plan"
extra_args = ["--archived"]

[backends.agy]
model = "gemini-4-neon-medium"
effort = "medium"

[backends.pi]
provider = "opencode-go"
model = "deepseek-v4.1-flash"
effort = "low"
extra_args = ["--no-extensions", "--no-session"]
"#
        .to_string()
    }

    /// Write starter `config.toml` to `~/.gptengage/config.toml` without overwriting unless `force`.
    pub fn init_toml(force: bool) -> Result<PathBuf> {
        let config_dir = Self::get_config_dir()?;
        Self::init_toml_in(&config_dir, force)
    }

    /// Write starter `config.toml` inside `config_dir` without overwriting unless `force`.
    pub fn init_toml_in(config_dir: &Path, force: bool) -> Result<PathBuf> {
        let toml_path = config_dir.join("config.toml");
        if toml_path.exists() && !force {
            anyhow::bail!(
                "{} already exists; pass --force to overwrite",
                toml_path.display()
            );
        }
        std::fs::create_dir_all(config_dir)?;
        std::fs::write(&toml_path, Self::starter_toml())?;
        Ok(toml_path)
    }

    pub fn get_config_dir() -> Result<PathBuf> {
        let home = std::env::var("HOME")
            .ok()
            .and_then(|h| {
                if h.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(h))
                }
            })
            .or_else(|| {
                // Fallback for Windows
                std::env::var("USERPROFILE").ok().and_then(|h| {
                    if h.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(h))
                    }
                })
            })
            .ok_or_else(|| anyhow::anyhow!("Could not find home directory"))?;
        Ok(home.join(".gptengage"))
    }

    pub fn get(&self, key: &str) -> Option<String> {
        match key {
            "default_timeout" => Some(self.default_timeout.to_string()),
            "default_debate_rounds" => Some(self.default_debate_rounds.to_string()),
            "invoke_mode" => Some(self.defaults.invoke_mode.clone()),
            "invoke_targets" => Some(self.defaults.invoke_targets.join(",")),
            _ => {
                let mut parts = key.split('.');
                if parts.next() == Some("backends") {
                    let backend = parts.next()?;
                    let field = parts.next()?;
                    let cfg = self.backend(backend)?;
                    return match field {
                        "binary" => cfg.binary.clone(),
                        "gptqueue_binary" => cfg.gptqueue_binary.clone(),
                        "provider" => cfg.provider.clone(),
                        "model" => cfg.model.clone(),
                        "effort" => cfg.effort.clone(),
                        "endpoint" => cfg.endpoint.clone(),
                        "agent" => cfg.agent.clone(),
                        "timeout" => cfg.timeout.map(|t| t.to_string()),
                        _ => None,
                    };
                }
                None
            }
        }
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        let config_dir = Self::get_config_dir()?;
        if config_dir.join("config.toml").exists() {
            return Err(anyhow::anyhow!(
                "config.toml is active at {}; edit it directly instead of using `config set` (which only writes legacy config.json)",
                config_dir.join("config.toml").display()
            ));
        }
        match key {
            "default_timeout" => {
                let v: u64 = value.parse()?;
                self.default_timeout = v;
                self.defaults.timeout = v;
            }
            "default_debate_rounds" => {
                let v: usize = value.parse()?;
                self.default_debate_rounds = v;
                self.defaults.debate_rounds = v;
            }
            _ => {
                return Err(anyhow::anyhow!(
                "Unknown config key: {} (edit ~/.gptengage/config.toml for per-backend defaults)",
                key
            ))
            }
        }
        // Save legacy JSON config to disk after updating
        self.save()?;
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        let config_dir = Self::get_config_dir()?;
        let config_path = config_dir.join("config.json");

        if !config_dir.exists() {
            std::fs::create_dir_all(&config_dir)?;
        }

        let content = serde_json::to_string_pretty(&self)?;
        std::fs::write(&config_path, content)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_reads_claude_gptqueue_binary_from_toml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[backends.claude]\ngptqueue_binary = '/tools/gptqueue'\n",
        )
        .unwrap();
        let cfg = ConfigManager::load_from_dir(dir.path()).unwrap();
        assert_eq!(
            cfg.get("backends.claude.gptqueue_binary").as_deref(),
            Some("/tools/gptqueue")
        );
    }

    #[test]
    fn starter_toml_parses_all_five_backends() {
        let dir = tempfile::tempdir().unwrap();
        let path = ConfigManager::init_toml_in(dir.path(), false).unwrap();
        assert!(path.exists());

        // Overwrite guard refuses without force
        assert!(ConfigManager::init_toml_in(dir.path(), false).is_err());
        assert!(ConfigManager::init_toml_in(dir.path(), true).is_ok());

        let cfg = ConfigManager::load_from_dir(dir.path()).unwrap();
        assert_eq!(cfg.default_timeout, 120);
        assert_eq!(cfg.default_debate_rounds, 3);
        assert_eq!(cfg.defaults.invoke_mode, "oneshot");
        for name in ["claude", "codex", "opencode", "agy", "pi"] {
            assert!(cfg.backend(name).is_some(), "missing backend {name}");
        }
        assert_eq!(
            cfg.backend("opencode").unwrap().model.as_deref(),
            Some("opencode-go/deepseek-v4.1-flash")
        );
        assert_eq!(
            cfg.backend("pi").unwrap().provider.as_deref(),
            Some("opencode-go")
        );
        assert_eq!(
            cfg.get("backends.codex.model").as_deref(),
            Some("gpt-6.3-astra")
        );
    }

    #[test]
    fn falls_back_to_legacy_config_json_and_defaults() {
        let empty = tempfile::tempdir().unwrap();
        let cfg = ConfigManager::load_from_dir(empty.path()).unwrap();
        assert_eq!(cfg.default_timeout, 120);
        assert!(cfg.backends.is_empty());
        assert!(!empty.path().join("config.json").exists());

        std::fs::write(
            empty.path().join("config.json"),
            r#"{"default_timeout": 90, "default_debate_rounds": 4, "clis": {}}"#,
        )
        .unwrap();
        let cfg = ConfigManager::load_from_dir(empty.path()).unwrap();
        assert_eq!(cfg.default_timeout, 90);
        assert_eq!(cfg.default_debate_rounds, 4);
        assert_eq!(cfg.defaults.timeout, 90);
        assert_eq!(cfg.defaults.debate_rounds, 4);
    }

    #[test]
    fn expand_tilde_handles_home_prefix() {
        let home = std::env::var("HOME").unwrap_or_default();
        if !home.is_empty() {
            assert_eq!(expand_tilde("~"), home);
            assert_eq!(
                expand_tilde("~/.opencode/bin/opencode"),
                format!("{}/.opencode/bin/opencode", home.trim_end_matches('/'))
            );
        }
        assert_eq!(expand_tilde("/usr/bin/env"), "/usr/bin/env");
        assert_eq!(expand_tilde("opencode"), "opencode");
    }
}
