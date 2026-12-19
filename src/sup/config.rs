use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::domain::policy::Policy;

pub const SYSTEM_CONFIG_PATH: &str = "/etc/jle-oom/config.toml";

/// Resolve the default config path: `/etc/jle-oom/config.toml` if present,
/// otherwise `~/.config/jle-oom/config.toml`.
pub fn default_config_path() -> PathBuf {
    let sys = PathBuf::from(SYSTEM_CONFIG_PATH);
    if sys.exists() {
        return sys;
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".config/jle-oom/config.toml");
    }
    sys
}

pub fn load_policy(path: Option<&Path>) -> Result<Policy> {
    let target = path
        .map(PathBuf::from)
        .unwrap_or_else(default_config_path);
    if !target.exists() {
        return Ok(Policy::default());
    }
    let content = fs::read_to_string(&target)
        .with_context(|| format!("Failed to read config {}", target.display()))?;
    let policy: Policy = toml::from_str(&content)
        .with_context(|| format!("Failed to parse TOML in {}", target.display()))?;
    Ok(policy)
}

pub fn save_default_policy(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }
    let content = toml::to_string_pretty(&Policy::default())
        .context("Failed to serialize default policy")?;
    fs::write(path, content)
        .with_context(|| format!("Failed to write {}", path.display()))?;
    Ok(())
}
