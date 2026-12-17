use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::audio::sampler::NUM_SAMPLER_PADS;

const CONFIG_FILENAME: &str = "rustdj.cfg";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedMidiBinding {
    pub action: String,
    pub channel: u8,
    pub is_cc: bool,
    pub number: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppConfig {
    pub last_dir: Option<PathBuf>,
    pub sampler_paths: [Option<PathBuf>; NUM_SAMPLER_PADS],
    pub midi_bindings: Vec<SavedMidiBinding>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            last_dir: None,
            sampler_paths: std::array::from_fn(|_| None),
            midi_bindings: Vec::new(),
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
        for (idx, pad) in self.sampler_paths.iter().enumerate() {
            if let Some(path) = pad {
                let s = path.to_string_lossy();
                if !s.contains('\n') && !s.contains('\r') {
                    out.push_str(&format!("pad_{idx}={s}\n"));
                }
            }
        }
        for b in &self.midi_bindings {
            let kind = if b.is_cc { "cc" } else { "note" };
            out.push_str(&format!(
                "midi={}|{}|{}|{}\n",
                b.action, b.channel, kind, b.number
            ));
        }
        out
    }

    pub fn parse_str(text: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            if key == "last_dir" && !val.is_empty() {
                cfg.last_dir = Some(PathBuf::from(val));
            } else if let Some(idx_str) = key.strip_prefix("pad_") {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    if idx < NUM_SAMPLER_PADS && !val.is_empty() {
                        cfg.sampler_paths[idx] = Some(PathBuf::from(val));
                    }
                }
            } else if key == "midi" {
                let parts: Vec<&str> = val.split('|').collect();
                if parts.len() == 4 {
                    let Ok(channel) = parts[1].parse::<u8>() else {
                        continue;
                    };
                    let is_cc = match parts[2] {
                        "cc" => true,
                        "note" => false,
                        _ => continue,
                    };
                    let Ok(number) = parts[3].parse::<u8>() else {
                        continue;
                    };
                    cfg.midi_bindings.push(SavedMidiBinding {
                        action: parts[0].to_string(),
                        channel,
                        is_cc,
                        number,
                    });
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
            ..Default::default()
        };
        cfg.sampler_paths[0] = Some(PathBuf::from("/sfx/airhorn.wav"));
        cfg.sampler_paths[5] = Some(PathBuf::from("/sfx/jingle.mp3"));
        cfg.midi_bindings.push(SavedMidiBinding {
            action: "Crossfader".to_string(),
            channel: 0,
            is_cc: true,
            number: 8,
        });
        cfg.midi_bindings.push(SavedMidiBinding {
            action: "PlayA".to_string(),
            channel: 1,
            is_cc: false,
            number: 36,
        });

        let text = cfg.serialize();
        let parsed = AppConfig::parse_str(&text);
        assert_eq!(parsed, cfg);
    }
}
