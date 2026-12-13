use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub server_url: Option<String>,
    pub idle_timeout_secs: u64,
    /// 0..1
    #[serde(serialize_with = "two_decimals")]
    pub ringtone_volume: f32,
    pub device_name: String,
}

/// TOML kennt nur f64: aus `0.8f32` würde `0.800000011920929`. Zwei Nachkommastellen reichen.
fn two_decimals<S: serde::Serializer>(v: &f32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64((f64::from(*v) * 100.0).round() / 100.0)
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server_url: None,
            idle_timeout_secs: 120,
            ringtone_volume: 0.8,
            device_name: default_device_name(),
        }
    }
}

fn default_device_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Desktop".to_string())
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "Konfiguration: {e}"),
            Self::Parse(e) => write!(f, "Konfiguration ungültig: {e}"),
            Self::Serialize(e) => write!(f, "Konfiguration nicht speicherbar: {e}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Fehlt die Datei, gelten die Standardwerte.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut c: Config = toml::from_str(&text).map_err(ConfigError::Parse)?;
                c.ringtone_volume = c.ringtone_volume.clamp(0.0, 1.0);
                Ok(c)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(ConfigError::Io(e)),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string_pretty(self).map_err(ConfigError::Serialize)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(ConfigError::Io)?;
        }
        std::fs::write(path, text).map_err(ConfigError::Io)
    }
}

/// `$XDG_CONFIG_HOME/claude-call/config.toml`, sonst `~/.config/claude-call/config.toml`.
pub fn default_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// `$XDG_CONFIG_HOME/claude-call`, sonst `~/.config/claude-call`.
pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("claude-call")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let c = Config::default();
        assert_eq!(c.server_url, None);
        assert_eq!(c.idle_timeout_secs, 120);
        assert_eq!(c.ringtone_volume, 0.8);
        assert!(!c.device_name.is_empty());
    }

    #[test]
    fn toml_round_trip() {
        let dir = std::env::temp_dir().join(format!("cc-core-config-{}", std::process::id()));
        let path = dir.join("sub").join("config.toml");
        let c = Config {
            server_url: Some("https://call.example.org".into()),
            idle_timeout_secs: 300,
            ringtone_volume: 0.25,
            device_name: "Laptop".into(),
        };
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_writes_volume_with_two_decimals() {
        let dir = std::env::temp_dir().join(format!("cc-core-config-v-{}", std::process::id()));
        let path = dir.join("config.toml");
        for (v, want) in [
            (0.8f32, "ringtone_volume = 0.8\n"),
            (0.333, "ringtone_volume = 0.33\n"),
        ] {
            let c = Config {
                ringtone_volume: v,
                ..Config::default()
            };
            c.save(&path).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains(want), "{text}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_file_gives_defaults_and_partial_file_fills_in() {
        let dir = std::env::temp_dir().join(format!("cc-core-config-p-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        std::fs::write(&path, "idle_timeout_secs = 30\n").unwrap();
        let c = Config::load(&path).unwrap();
        assert_eq!(c.idle_timeout_secs, 30);
        assert_eq!(c.ringtone_volume, 0.8);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
