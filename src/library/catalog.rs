//! A read-only index of the folder the DJ chose, independent of the folder browser.
use std::fs::{self, File, FileType};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;

use symphonia::core::{
    formats::FormatOptions,
    io::MediaSourceStream,
    meta::{MetadataOptions, StandardTagKey, Tag},
    probe::Hint,
};

use super::is_supported_audio_file;

pub struct CatalogTrack {
    pub path: PathBuf,
    pub label: String,
    search_key: String,
}

impl CatalogTrack {
    fn new(path: PathBuf, root: &Path, title: Option<String>, artist: Option<String>) -> Self {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let title = title.as_deref().unwrap_or(&stem);
        let label = match artist.as_deref() {
            Some(artist) => format!("{artist} · {title}"),
            None => title.to_owned(),
        };
        let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
        let search_key = format!("{label} {relative}").to_lowercase();
        Self {
            path,
            label,
            search_key,
        }
    }
}

#[derive(Default)]
struct ScanResult {
    tracks: Vec<CatalogTrack>,
    unreadable: usize,
}

struct ScanJob {
    cancel: Arc<AtomicBool>,
    results: mpsc::Receiver<Result<ScanResult, String>>,
}

impl Drop for ScanJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Catalog {
    pub root: Option<PathBuf>,
    pub tracks: Vec<CatalogTrack>,
    pub unreadable: usize,
    pub error: Option<String>,
    job: Option<ScanJob>,
    query: Option<String>,
    matching: Vec<usize>,
}

impl Catalog {
    pub fn set_root(&mut self, root: PathBuf) {
        self.root = Some(root);
        self.refresh();
    }

    pub fn refresh(&mut self) {
        self.job = None;
        self.tracks.clear();
        self.matching.clear();
        self.query = None;
        self.unreadable = 0;
        self.error = None;

        let Some(root) = self.root.clone() else {
            return;
        };
        let (tx, results) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        match thread::Builder::new()
            .name("music-library".into())
            .spawn(move || {
                let result = scan(&root, &worker_cancel);
                if !worker_cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(result);
                }
            }) {
            Ok(_) => self.job = Some(ScanJob { cancel, results }),
            Err(err) => self.error = Some(format!("No se pudo empezar a buscar canciones: {err}")),
        }
    }

    pub fn is_scanning(&self) -> bool {
        self.job.is_some()
    }

    pub fn poll(&mut self) {
        let Some(job) = &self.job else { return };
        match job.results.try_recv() {
            Ok(Ok(result)) => {
                self.tracks = result.tracks;
                self.unreadable = result.unreadable;
                self.query = None;
            }
            Ok(Err(err)) => self.error = Some(err),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("Se interrumpió la búsqueda de canciones".into())
            }
        }
        self.job = None;
    }

    pub fn matching(&mut self, query: &str) -> &[usize] {
        if self.query.as_deref() != Some(query) {
            let query_normalized = query.to_lowercase();
            let terms: Vec<_> = query_normalized.split_whitespace().collect();
            self.matching.clear();
            self.matching
                .extend(self.tracks.iter().enumerate().filter_map(|(idx, track)| {
                    terms
                        .iter()
                        .all(|term| track.search_key.contains(term))
                        .then_some(idx)
                }));
            self.query = Some(query.to_owned());
        }
        &self.matching
    }

    pub fn results(&self) -> &[usize] {
        &self.matching
    }
}

fn scan(root: &Path, cancel: &AtomicBool) -> Result<ScanResult, String> {
    let mut pending = vec![root.to_owned()];
    let mut result = ScanResult::default();

    while let Some(dir) = pending.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if dir == root => return Err(format!("No se pudo abrir la carpeta de música: {err}")),
            Err(_) => {
                result.unreadable += 1;
                continue;
            }
        };
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                return Ok(result);
            }
            let Ok(entry) = entry else {
                result.unreadable += 1;
                continue;
            };
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                result.unreadable += 1;
                continue;
            };
            if is_indirect(kind, &entry) {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && is_supported_audio_file(&path) {
                let (title, artist) = read_tags(&path);
                result
                    .tracks
                    .push(CatalogTrack::new(path, root, title, artist));
            }
        }
    }
    // Use the existing folded search key to avoid expensive allocations in the sort.
    result
        .tracks
        .sort_unstable_by(|a, b| a.search_key.cmp(&b.search_key).then(a.path.cmp(&b.path)));
    Ok(result)
}

fn is_indirect(kind: FileType, _entry: &fs::DirEntry) -> bool {
    if kind.is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        // Directory junctions and other reparse points can lead outside the chosen folder.
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if kind.is_dir() {
            return _entry
                .metadata()
                .map_or(true, |m| m.file_attributes() & REPARSE_POINT != 0);
        }
    }
    false
}

fn read_tags(path: &Path) -> (Option<String>, Option<String>) {
    let mut tags = (None, None);
    let Ok(file) = File::open(path) else {
        return tags;
    };
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
        hint.with_extension(&ext.to_ascii_lowercase());
    }
    let Ok(mut probed) = symphonia::default::get_probe().format(
        &hint,
        MediaSourceStream::new(Box::new(file), Default::default()),
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) else {
        return tags;
    };
    if let Some(metadata) = probed.metadata.get() {
        if let Some(revision) = metadata.current() {
            collect_tags(revision.tags(), &mut tags);
        }
    }
    if let Some(revision) = probed.format.metadata().current() {
        collect_tags(revision.tags(), &mut tags);
    }
    tags
}

fn collect_tags(source: &[Tag], (title, artist): &mut (Option<String>, Option<String>)) {
    for tag in source {
        let field = match tag.std_key {
            Some(StandardTagKey::TrackTitle) => &mut *title,
            Some(StandardTagKey::Artist) => &mut *artist,
            _ => continue,
        };
        if field.is_none() {
            let value = tag.value.to_string();
            let value = value.trim_matches(|c: char| c.is_whitespace() || c == '\0');
            if !value.is_empty() {
                *field = Some(value.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("natsudj-lib-{}-{nonce}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn indexes_nested_tracks_and_ignores_unsupported_and_hidden_files() {
        let root = TestDir::new();
        let nested = root.0.join("Warm Up");
        fs::create_dir(&nested).unwrap();
        fs::create_dir(root.0.join(".hidden")).unwrap();
        let song = nested.join("PRUEBA.MP3");
        for p in [
            &song,
            &root.0.join("notes.txt"),
            &root.0.join(".hidden/song.mp3"),
        ] {
            fs::write(p, []).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root.0, nested.join("loop")).unwrap();

        let result = scan(&root.0, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.tracks[0].path, song);
        assert_eq!(result.tracks[0].label, "PRUEBA");
        let mut catalog = Catalog {
            tracks: result.tracks,
            ..Default::default()
        };
        assert_eq!(catalog.matching("prueba WARM"), [0]);
        assert!(catalog.matching("prueba missing").is_empty());
        assert_eq!(catalog.matching(" "), [0]);
    }

    #[test]
    fn searches_title_artist_and_path_without_needing_a_filename_match() {
        let root = Path::new("Music");
        let row = CatalogTrack::new(
            root.join("set/001.flac"),
            root,
            Some("Éxito".into()),
            Some("Ana".into()),
        );
        assert_eq!(row.label, "Ana · Éxito");
        let mut catalog = Catalog {
            tracks: vec![row],
            ..Default::default()
        };
        assert_eq!(catalog.matching("éXITO ANA"), [0]);
        assert_eq!(catalog.matching("001 set"), [0]);
    }

    #[test]
    fn parses_tags_from_a_silent_wav_without_decoding_it() {
        // RIFF/WAVE with an INFO list, one silent PCM sample, and no music.
        let mut body =
            b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0".to_vec();
        body.extend_from_slice(b"LIST\x1c\0\0\0INFOINAM\x04\0\0\0Cue\0IART\x04\0\0\0Ana\0");
        body.extend_from_slice(b"data\x02\0\0\0\0\0");
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&(body.len() as u32).to_le_bytes());
        wav.extend(body);
        let root = TestDir::new();
        let path = root.0.join("001.WAV");
        fs::write(&path, wav).unwrap();
        assert_eq!(read_tags(&path), (Some("Cue".into()), Some("Ana".into())));
    }

    #[test]
    fn refresh_discards_previous_folder_and_reports_missing_root() {
        let root = TestDir::new();
        fs::write(root.0.join("old.mp3"), []).unwrap();
        let mut catalog = Catalog::default();
        catalog.set_root(root.0.clone());
        finish_scan(&mut catalog);
        assert_eq!(catalog.matching("old"), [0]);
        catalog.set_root(root.0.join("gone"));
        assert!(catalog.matching("old").is_empty());
        finish_scan(&mut catalog);
        assert!(catalog
            .error
            .as_deref()
            .unwrap()
            .contains("No se pudo abrir la carpeta de música"));
    }

    fn finish_scan(catalog: &mut Catalog) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while catalog.is_scanning() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
            catalog.poll();
        }
        assert!(!catalog.is_scanning());
    }
}
