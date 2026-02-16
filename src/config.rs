// User configuration (global + local)
//
// Global: ~/.config/lf/config.toml
// Local:  .lf/config.toml (in project root)
//
// Local values override global. Both are simple TOML files.

use crate::error::{Error, Result};
use facet::Facet;
use std::path::{Path, PathBuf};

/// User configuration (merged from global + local).
#[derive(Debug, Default, Clone, Facet)]
pub struct Config {
    pub default: ConfigDefault,
}

/// Default values used when CLI flags are omitted.
#[derive(Debug, Default, Clone, Facet)]
pub struct ConfigDefault {
    pub device: Option<String>,
}

/// Return the global config path ($XDG_CONFIG_HOME/lf/config.toml,
/// falling back to ~/.config/lf/config.toml).
pub fn global_path() -> Option<PathBuf> {
    std::env::var("XDG_CONFIG_HOME")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".config"))
        })
        .map(|base| base.join("lf/config.toml"))
}

/// Return the local config path (.lf/config.toml in the project root).
pub fn local_path() -> Option<PathBuf> {
    crate::project::find_project_root().map(|r| r.join(".lf/config.toml"))
}

/// Load and merge config: global defaults, then local overrides.
pub fn load() -> Config {
    let mut cfg = Config::default();

    if let Some(p) = global_path()
        && let Ok(c) = load_file(&p)
    {
        cfg = c;
    }

    if let Some(p) = local_path()
        && let Ok(c) = load_file(&p)
        && c.default.device.is_some()
    {
        cfg.default.device = c.default.device;
    }

    cfg
}

/// Load config from a single file.
fn load_file(path: &Path) -> Result<Config> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| Error::Config(format!("Failed to read {}: {e}", path.display())))?;
    facet_toml::from_str(&content)
        .map_err(|e| Error::Config(format!("Failed to parse {}: {e}", path.display())))
}

/// Get a config value by dotted key (e.g. "default.device").
pub fn get(key: &str) -> Option<String> {
    let cfg = load();
    match key {
        "default.device" => cfg.default.device,
        _ => None,
    }
}

/// Set a config value by dotted key. Writes to the appropriate file.
pub fn set(key: &str, value: &str, global: bool) -> Result<()> {
    let path = if global {
        global_path().ok_or_else(|| Error::Config("Cannot determine home directory".to_string()))?
    } else {
        local_path()
            .ok_or_else(|| Error::Config("Not in an lf project (no lf.toml found)".to_string()))?
    };

    // Load existing config or start fresh
    let mut cfg = load_file(&path).unwrap_or_default();

    match key {
        "default.device" => cfg.default.device = Some(value.to_string()),
        _ => return Err(Error::Config(format!("Unknown config key: {key}"))),
    }

    write_config(&path, &cfg)
}

/// Unset a config value by dotted key.
pub fn unset(key: &str, global: bool) -> Result<()> {
    let path = if global {
        global_path().ok_or_else(|| Error::Config("Cannot determine home directory".to_string()))?
    } else {
        local_path()
            .ok_or_else(|| Error::Config("Not in an lf project (no lf.toml found)".to_string()))?
    };

    let Ok(mut cfg) = load_file(&path) else {
        return Ok(()); // nothing to unset
    };

    match key {
        "default.device" => cfg.default.device = None,
        _ => return Err(Error::Config(format!("Unknown config key: {key}"))),
    }

    write_config(&path, &cfg)
}

/// List all set config values, showing source (global/local).
pub fn list() -> Vec<(String, String, &'static str)> {
    let mut entries = Vec::new();

    if let Some(p) = global_path()
        && let Ok(c) = load_file(&p)
        && let Some(ref v) = c.default.device
    {
        entries.push(("default.device".to_string(), v.clone(), "global"));
    }

    if let Some(p) = local_path()
        && let Ok(c) = load_file(&p)
        && let Some(ref v) = c.default.device
    {
        // Replace any global entry with the local override
        entries.retain(|(k, _, _)| k != "default.device");
        entries.push(("default.device".to_string(), v.clone(), "local"));
    }

    entries
}

/// Serialize config to TOML and write to file.
fn write_config(path: &Path, cfg: &Config) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Config(format!("Failed to create {}: {e}", parent.display())))?;
    }

    let mut out = String::new();

    if let Some(ref v) = cfg.default.device {
        use std::fmt::Write;
        out.push_str("[default]\n");
        // Escape backslashes and double-quotes for valid TOML string values
        let escaped = v.replace('\\', "\\\\").replace('"', "\\\"");
        let _ = writeln!(out, "device = \"{escaped}\"");
    }

    std::fs::write(path, &out)
        .map_err(|e| Error::Config(format!("Failed to write {}: {e}", path.display())))?;

    Ok(())
}

/// All known config keys with descriptions.
pub const KNOWN_KEYS: &[(&str, &str)] = &[
    ("default.device", "Default device profile for lf init"),
    ("project.hostname", "Device hostname (default: project name)"),
    ("project.ip", "USB network IP address (default: 172.16.42.1)"),
];

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_config() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let path = tmp.path().join("config.toml");

        let cfg = Config {
            default: ConfigDefault {
                device: Some("pico-pro-max".to_string()),
            },
        };
        write_config(&path, &cfg).expect("write");

        let loaded = load_file(&path).expect("load");
        assert_eq!(loaded.default.device.as_deref(), Some("pico-pro-max"));
    }

    #[test]
    fn empty_config_roundtrip() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let path = tmp.path().join("config.toml");

        let cfg = Config::default();
        write_config(&path, &cfg).expect("write");

        let content = std::fs::read_to_string(&path).expect("read");
        assert!(content.is_empty() || content.trim().is_empty());
    }
}
