pub mod automix;
pub mod catalog;
pub mod db;
pub mod vdj_import;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use directories::UserDirs;

const SUPPORTED_EXTENSIONS: &[&str] = &["mp3", "wav", "flac", "ogg", "aac", "m4a"];

/// Single directory or audio file entry displayed in the library browser.
#[derive(Clone, Debug)]
pub struct LibraryEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// OS-agnostic local folder browser with instant search and played-track tracking.
pub struct LibraryBrowser {
    pub current_dir: PathBuf,
    pub entries: Vec<LibraryEntry>,
    pub search_query: String,
    pub played_tracks: HashSet<PathBuf>,
    pub last_error: Option<String>,
}

impl LibraryBrowser {
    pub fn new() -> Self {
        let start_dir = UserDirs::new()
            .and_then(|u| {
                u.audio_dir()
                    .map(Path::to_path_buf)
                    .or_else(|| Some(u.home_dir().to_path_buf()))
            })
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));

        let mut browser = Self {
            current_dir: start_dir,
            entries: Vec::new(),
            search_query: String::new(),
            played_tracks: HashSet::new(),
            last_error: None,
        };
        browser.refresh();
        browser
    }

    pub fn set_dir(&mut self, dir: PathBuf) {
        self.current_dir = dir;
        self.refresh();
    }

    pub fn go_up(&mut self) {
        if let Some(parent) = self.current_dir.parent() {
            self.current_dir = parent.to_path_buf();
            self.refresh();
        }
    }

    pub fn refresh(&mut self) {
        self.entries.clear();
        self.last_error = None;

        let read_dir = match fs::read_dir(&self.current_dir) {
            Ok(rd) => rd,
            Err(err) => {
                self.last_error = Some(format!("No se pudo leer la carpeta: {err}"));
                return;
            }
        };

        let mut dirs = Vec::new();
        let mut files = Vec::new();

        for item in read_dir {
            let Ok(entry) = item else {
                continue;
            };
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                dirs.push(LibraryEntry {
                    name,
                    path,
                    is_dir: true,
                });
            } else if ft.is_file() && is_supported_audio_file(&path) {
                files.push(LibraryEntry {
                    name,
                    path,
                    is_dir: false,
                });
            }
        }

        dirs.sort_by_key(|a| a.name.to_lowercase());
        files.sort_by_key(|a| a.name.to_lowercase());

        self.entries.extend(dirs);
        self.entries.extend(files);
    }

    pub fn filtered_entries(&self) -> Vec<&LibraryEntry> {
        let q = self.search_query.trim().to_lowercase();
        if q.is_empty() {
            return self.entries.iter().collect();
        }
        self.entries
            .iter()
            .filter(|e| e.name.to_lowercase().contains(&q))
            .collect()
    }

    pub fn mark_played(&mut self, path: &Path) {
        self.played_tracks.insert(path.to_path_buf());
    }

    pub fn is_played(&self, path: &Path) -> bool {
        self.played_tracks.contains(path)
    }
}

impl Default for LibraryBrowser {
    fn default() -> Self {
        Self::new()
    }
}

pub fn is_supported_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|ext| {
            let lower = ext.to_ascii_lowercase();
            SUPPORTED_EXTENSIONS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}
