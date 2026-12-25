//! Configuration management command handler.

use crate::cli::ConfigCommands;
use crate::config::ConfigManager;

/// Execute a `gptengage config` subcommand.
pub fn run_config(cmd: ConfigCommands) -> anyhow::Result<()> {
    match cmd {
        ConfigCommands::Init { force } => {
            let path = ConfigManager::init_toml(force)?;
            println!("Initialized {}", path.display());
            Ok(())
        }
        ConfigCommands::Get { key } => {
            let config = ConfigManager::new()?;
            match config.get(&key) {
                Some(value) => println!("{}: {}", key, value),
                None => println!("Config key '{}' not found", key),
            }
            Ok(())
        }
        ConfigCommands::Set { key, value } => {
            let mut config = ConfigManager::new()?;
            config.set(&key, &value)?;
            println!("Set {} = {}", key, value);
            Ok(())
        }
        ConfigCommands::List => {
            let config = ConfigManager::new()?;
            let dir = ConfigManager::get_config_dir()?;
            let source = if dir.join("config.toml").exists() {
                dir.join("config.toml")
            } else if dir.join("config.json").exists() {
                dir.join("config.json")
            } else {
                dir.join("config.toml (not initialized; run `gptengage config init`)")
            };
            println!("Source: {}", source.display());
            println!("[defaults]");
            println!("  timeout: {}", config.defaults.timeout);
            println!("  debate_rounds: {}", config.defaults.debate_rounds);
            println!("  invoke_mode: {}", config.defaults.invoke_mode);
            println!(
                "  invoke_targets: {}",
                config.defaults.invoke_targets.join(", ")
            );
            if !config.backends.is_empty() {
                println!();
                println!("[backends]");
                for (name, b) in &config.backends {
                    let mut fields = Vec::new();
                    if let Some(ref bin) = b.binary {
                        fields.push(format!("binary={bin}"));
                    }
                    if let Some(ref provider) = b.provider {
                        fields.push(format!("provider={provider}"));
                    }
                    if let Some(ref model) = b.model {
                        fields.push(format!("model={model}"));
                    }
                    if let Some(ref effort) = b.effort {
                        fields.push(format!("effort={effort}"));
                    }
                    if let Some(ref endpoint) = b.endpoint {
                        fields.push(format!("endpoint={endpoint}"));
                    }
                    if let Some(ref agent) = b.agent {
                        fields.push(format!("agent={agent}"));
                    }
                    if !b.env.is_empty() {
                        let keys: Vec<&str> = b.env.keys().map(String::as_str).collect();
                        fields.push(format!("env_keys=[{}]", keys.join(",")));
                    }
                    println!("  {}: {}", name, fields.join(" "));
                }
            }
            Ok(())
        }
    }
}
