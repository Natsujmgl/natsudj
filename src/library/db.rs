use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use rusqlite::{params, Connection, OptionalExtension};

use crate::library::vdj_import::VdjTrackImport;

const DB_FILENAME: &str = "rustdj.sqlite";

/// Sample-rate-independent per-track metadata stored in SQLite.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackRecord {
    pub path: String,
    pub bpm: Option<f32>,
    pub cue_secs: Option<f64>,
    pub hot_cues_secs: [Option<f64>; 8],
    pub play_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedMidiBinding {
    pub action: String,
    pub channel: u8,
    pub is_cc: bool,
    pub number: u8,
}

/// Embedded SQLite library database (`rustdj.sqlite`).
pub struct LibraryDb {
    conn: Connection,
}

fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(".rustdj_db_probe");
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

/// Prefers portable `rustdj.sqlite` beside the executable when writable.
pub fn db_file_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join(DB_FILENAME);
            if portable.exists() || dir_is_writable(dir) {
                return portable;
            }
        }
    }
    if let Some(proj) = ProjectDirs::from("com", "rustdj", "RustDJ") {
        return proj.data_local_dir().join(DB_FILENAME);
    }
    PathBuf::from(DB_FILENAME)
}

impl LibraryDb {
    pub fn open_default() -> Result<Self, String> {
        Self::open_path(&db_file_path())
    }

    pub fn open_path(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create DB directory: {e}"))?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| format!("Failed to open SQLite DB {}: {e}", path.display()))?;
        let db = Self { conn };
        db.init_schema()?;
        Ok(db)
    }

    fn init_schema(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS tracks (
                    path TEXT PRIMARY KEY,
                    bpm REAL,
                    cue_secs REAL,
                    hc0 REAL, hc1 REAL, hc2 REAL, hc3 REAL,
                    hc4 REAL, hc5 REAL, hc6 REAL, hc7 REAL,
                    play_count INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE IF NOT EXISTS midi_bindings (
                    action TEXT PRIMARY KEY,
                    channel INTEGER NOT NULL,
                    is_cc INTEGER NOT NULL,
                    number INTEGER NOT NULL
                );",
            )
            .map_err(|e| format!("Failed to initialize SQLite schema: {e}"))
    }

    pub fn get_track(&self, path: &Path) -> Option<TrackRecord> {
        let key = path.to_string_lossy();
        self.conn
            .query_row(
                "SELECT path, bpm, cue_secs, hc0, hc1, hc2, hc3, hc4, hc5, hc6, hc7, play_count
                 FROM tracks WHERE path = ?1",
                params![key.as_ref()],
                |row| {
                    Ok(TrackRecord {
                        path: row.get(0)?,
                        bpm: row.get::<_, Option<f64>>(1)?.map(|v| v as f32),
                        cue_secs: row.get(2)?,
                        hot_cues_secs: [
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                            row.get(8)?,
                            row.get(9)?,
                            row.get(10)?,
                        ],
                        play_count: row.get::<_, i64>(11)?.max(0) as u32,
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn upsert_bpm(&self, path: &Path, bpm: f32) {
        let key = path.to_string_lossy();
        let _ = self.conn.execute(
            "INSERT INTO tracks (path, bpm) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET bpm = excluded.bpm",
            params![key.as_ref(), bpm as f64],
        );
    }

    pub fn save_cue_secs(&self, path: &Path, cue_secs: f64) {
        let key = path.to_string_lossy();
        let _ = self.conn.execute(
            "INSERT INTO tracks (path, cue_secs) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET cue_secs = excluded.cue_secs",
            params![key.as_ref(), cue_secs.max(0.0)],
        );
    }

    pub fn save_hot_cue_secs(&self, path: &Path, slot: usize, secs: Option<f64>) {
        if slot >= 8 {
            return;
        }
        let col = match slot {
            0 => "hc0",
            1 => "hc1",
            2 => "hc2",
            3 => "hc3",
            4 => "hc4",
            5 => "hc5",
            6 => "hc6",
            _ => "hc7",
        };
        let key = path.to_string_lossy();
        let sql = format!(
            "INSERT INTO tracks (path, {col}) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET {col} = excluded.{col}"
        );
        let _ = self.conn.execute(&sql, params![key.as_ref(), secs]);
    }

    pub fn increment_play_count(&self, path: &Path) {
        let key = path.to_string_lossy();
        let _ = self.conn.execute(
            "INSERT INTO tracks (path, play_count) VALUES (?1, 1)
             ON CONFLICT(path) DO UPDATE SET play_count = play_count + 1",
            params![key.as_ref()],
        );
    }

    pub fn import_vdj(&mut self, entries: &[VdjTrackImport]) -> Result<usize, String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("Failed to start import transaction: {e}"))?;
        let mut imported = 0usize;

        for e in entries {
            let hc = e.hot_cues_secs;
            tx.execute(
                "INSERT INTO tracks (path, bpm, cue_secs, hc0, hc1, hc2, hc3, hc4, hc5, hc6, hc7)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(path) DO UPDATE SET
                   bpm = COALESCE(excluded.bpm, tracks.bpm),
                   cue_secs = COALESCE(excluded.cue_secs, tracks.cue_secs),
                   hc0 = COALESCE(excluded.hc0, tracks.hc0),
                   hc1 = COALESCE(excluded.hc1, tracks.hc1),
                   hc2 = COALESCE(excluded.hc2, tracks.hc2),
                   hc3 = COALESCE(excluded.hc3, tracks.hc3),
                   hc4 = COALESCE(excluded.hc4, tracks.hc4),
                   hc5 = COALESCE(excluded.hc5, tracks.hc5),
                   hc6 = COALESCE(excluded.hc6, tracks.hc6),
                   hc7 = COALESCE(excluded.hc7, tracks.hc7)",
                params![
                    e.file_path,
                    e.bpm.map(|v| v as f64),
                    e.cue_secs,
                    hc[0],
                    hc[1],
                    hc[2],
                    hc[3],
                    hc[4],
                    hc[5],
                    hc[6],
                    hc[7],
                ],
            )
            .map_err(|err| format!("Failed to insert imported track: {err}"))?;
            imported += 1;
        }

        tx.commit()
            .map_err(|e| format!("Failed to commit VDJ import: {e}"))?;
        Ok(imported)
    }

    pub fn load_midi_bindings(&self) -> Vec<SavedMidiBinding> {
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT action, channel, is_cc, number FROM midi_bindings")
        else {
            return Vec::new();
        };
        let rows = stmt.query_map([], |row| {
            Ok(SavedMidiBinding {
                action: row.get(0)?,
                channel: row.get::<_, i64>(1)? as u8,
                is_cc: row.get::<_, i64>(2)? != 0,
                number: row.get::<_, i64>(3)? as u8,
            })
        });
        match rows {
            Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn save_midi_bindings(&mut self, bindings: &[SavedMidiBinding]) -> Result<(), String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("Failed to start MIDI save transaction: {e}"))?;
        tx.execute("DELETE FROM midi_bindings", [])
            .map_err(|e| format!("Failed to clear MIDI bindings: {e}"))?;
        for b in bindings {
            tx.execute(
                "INSERT INTO midi_bindings (action, channel, is_cc, number) VALUES (?1, ?2, ?3, ?4)",
                params![b.action, b.channel as i64, if b.is_cc { 1 } else { 0 }, b.number as i64],
            )
            .map_err(|e| format!("Failed to save MIDI binding: {e}"))?;
        }
        tx.commit()
            .map_err(|e| format!("Failed to commit MIDI bindings: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sqlite_db_roundtrip_and_vdj_import() {
        let db_path = std::env::temp_dir().join("rustdj_db_test.sqlite");
        let _ = fs::remove_file(&db_path);

        let mut db = LibraryDb::open_path(&db_path).expect("open temp sqlite db");
        let track_path = Path::new("/music/test_song.mp3");

        db.upsert_bpm(track_path, 126.5);
        db.save_cue_secs(track_path, 14.2);
        db.save_hot_cue_secs(track_path, 2, Some(45.0));
        db.increment_play_count(track_path);
        db.increment_play_count(track_path);

        let rec = db.get_track(track_path).expect("track record exists");
        assert_eq!(rec.bpm, Some(126.5));
        assert_eq!(rec.cue_secs, Some(14.2));
        assert_eq!(rec.hot_cues_secs[2], Some(45.0));
        assert_eq!(rec.play_count, 2);

        let imports = vec![VdjTrackImport {
            file_path: "/music/vdj_track.mp3".to_string(),
            bpm: Some(128.0),
            cue_secs: Some(8.0),
            hot_cues_secs: [Some(16.0), None, None, None, None, None, None, None],
        }];
        assert_eq!(db.import_vdj(&imports).expect("vdj import"), 1);
        let vdj_rec = db
            .get_track(Path::new("/music/vdj_track.mp3"))
            .expect("vdj record exists");
        assert_eq!(vdj_rec.bpm, Some(128.0));
        assert_eq!(vdj_rec.hot_cues_secs[0], Some(16.0));

        let midi = vec![SavedMidiBinding {
            action: "PlayA".to_string(),
            channel: 0,
            is_cc: false,
            number: 36,
        }];
        assert!(db.save_midi_bindings(&midi).is_ok());
        assert_eq!(db.load_midi_bindings(), midi);

        drop(db);
        let _ = fs::remove_file(&db_path);
    }
}
