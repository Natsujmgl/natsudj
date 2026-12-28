use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::audio::sampler::NUM_SAMPLER_PADS;

const CONFIG_FILENAME: &str = "rustdj.cfg";
pub const DEFAULT_EXTERNAL_PORT: u16 = 9000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppConfig {
    pub last_dir: Option<PathBuf>,
    pub library_root: Option<PathBuf>,
    pub sampler_paths: [Option<PathBuf>; NUM_SAMPLER_PADS],
    pub external_port: u16,
    pub key_bindings: BTreeMap<String, String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            last_dir: None,
            library_root: None,
            sampler_paths: std::array::from_fn(|_| None),
            external_port: DEFAULT_EXTERNAL_PORT,
            key_bindings: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_file_path();
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse_str(&text),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = config_file_path();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create config directory: {e}"))?;
            }
        }
        fs::write(&path, self.serialize())
            .map_err(|e| format!("Failed to write {}: {e}", path.display()))
    }

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        if let Some(dir) = &self.last_dir {
            let s = dir.to_string_lossy();
            if !s.contains('\n') && !s.contains('\r') {
                out.push_str("last_dir=");
                out.push_str(&s);
                out.push('\n');
            }
        }
        if let Some(dir) = &self.library_root {
            let path = dir.to_string_lossy();
            if !path.contains(['\n', '\r']) {
                out.push_str(&format!("library_root={path}\n"));
            }
        }
        for (idx, pad) in self.sampler_paths.iter().enumerate() {
            if let Some(path) = pad {
                let s = path.to_string_lossy();
                if !s.contains('\n') && !s.contains('\r') {
                    out.push_str(&format!("pad_{idx}={s}\n"));
                }
            }
        }
        out.push_str(&format!("external_port={}\n", self.external_port));
        for (action, key_name) in &self.key_bindings {
            if !action.contains('\n')
                && !action.contains('\r')
                && !key_name.contains('\n')
                && !key_name.contains('\r')
            {
                out.push_str(&format!("key_{action}={key_name}\n"));
            }
        }
        out
    }

    pub fn parse_str(text: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in text.lines() {
            let line = raw_line.trim_start();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            if key == "last_dir" && !val.is_empty() {
                cfg.last_dir = Some(PathBuf::from(val));
            } else if key == "library_root" && !val.is_empty() {
                cfg.library_root = Some(PathBuf::from(val));
            } else if let Some(idx_str) = key.strip_prefix("pad_") {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    if idx < NUM_SAMPLER_PADS && !val.is_empty() {
                        cfg.sampler_paths[idx] = Some(PathBuf::from(val));
                    }
                }
            } else if key == "external_port" {
                if let Ok(port) = val.trim().parse::<u16>() {
                    if port > 0 {
                        cfg.external_port = port;
                    }
                }
            } else if let Some(action) = key.strip_prefix("key_") {
                if !action.is_empty() && !val.is_empty() {
                    cfg.key_bindings
                        .insert(action.to_string(), val.trim_end().to_string());
                }
            }
        }
        cfg
    }
}

fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(".rustdj_write_test");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Resolves config path: prefers portable `rustdj.cfg` beside the executable if writable,
/// otherwise falls back to the OS-standard project config directory.
pub fn config_file_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join(CONFIG_FILENAME);
            if portable.exists() || dir_is_writable(dir) {
                return portable;
            }
        }
    }
    if let Some(proj) = ProjectDirs::from("com", "rustdj", "RustDJ") {
        return proj.config_dir().join(CONFIG_FILENAME);
    }
    PathBuf::from(CONFIG_FILENAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_roundtrip() {
        let mut cfg = AppConfig {
            last_dir: Some(PathBuf::from("/music/sets")),
            library_root: Some(PathBuf::from("/music/Música = Sets ")),
            external_port: 9123,
            ..Default::default()
        };
        cfg.sampler_paths[0] = Some(PathBuf::from("/sfx/airhorn.wav"));
        cfg.sampler_paths[5] = Some(PathBuf::from("/sfx/jingle.mp3"));
        cfg.key_bindings
            .insert("play_a".to_string(), "Space".to_string());
        cfg.key_bindings
            .insert("pad_1".to_string(), "F9".to_string());

        let text = cfg.serialize();
        let parsed = AppConfig::parse_str(&text);
        assert_eq!(parsed, cfg);
    }
}
