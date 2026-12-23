use std::fs;
use std::path::{Path, PathBuf};

use directories::UserDirs;

/// Read-only metadata extracted from a VirtualDJ `database.xml` `<Song>` entry.
#[derive(Clone, Debug, PartialEq)]
pub struct VdjTrackImport {
    pub file_path: String,
    pub bpm: Option<f32>,
    pub cue_secs: Option<f64>,
    pub hot_cues_secs: [Option<f64>; 8],
}

/// Returns the default VirtualDJ `database.xml` location if present on the user's OS.
pub fn default_vdj_database_path() -> Option<PathBuf> {
    let user_dirs = UserDirs::new()?;
    let docs = user_dirs.document_dir()?;
    let path = docs.join("VirtualDJ").join("database.xml");
    path.is_file().then_some(path)
}

/// Reads and parses a VirtualDJ `database.xml` file in strictly read-only mode.
pub fn import_vdj_database_file(path: &Path) -> Result<Vec<VdjTrackImport>, String> {
    let xml = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read VirtualDJ database {}: {e}", path.display()))?;
    Ok(parse_vdj_database_xml(&xml))
}

fn unescape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..=semi];
            let decoded = match entity {
                "&amp;" => Some('&'),
                "&apos;" => Some('\''),
                "&quot;" => Some('"'),
                "&lt;" => Some('<'),
                "&gt;" => Some('>'),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[amp + 1..];
    }
    out.push_str(rest);
    out
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')? + start;
    Some(unescape_xml(&tag[start..end]))
}

/// Parses VirtualDJ `<Song>` entries including `FilePath`, `<Scan Bpm=.../>`, and `<Poi Type="cue"/>`.
pub fn parse_vdj_database_xml(xml: &str) -> Vec<VdjTrackImport> {
    let mut results = Vec::new();
    let mut cursor = xml;

    while let Some(song_start) = cursor.find("<Song ") {
        let from_song = &cursor[song_start..];
        let Some(open_end) = from_song.find('>') else {
            break;
        };
        let open_tag = &from_song[..open_end];
        let self_closing = open_tag.trim_end().ends_with('/');

        let (body, advance) = if self_closing {
            ("", open_end + 1)
        } else if let Some(close_pos) = from_song[open_end + 1..].find("</Song>") {
            let body_end = open_end + 1 + close_pos;
            (&from_song[open_end + 1..body_end], body_end + "</Song>".len())
        } else {
            break;
        };

        if let Some(file_path) = extract_attr(open_tag, "FilePath").filter(|p| !p.is_empty()) {
            let mut bpm = None;
            let mut cue_secs = None;
            let mut hot_cues_secs = [None; 8];

            let mut body_cursor = body;
            while let Some(scan_pos) = body_cursor.find("<Scan ") {
                let s = &body_cursor[scan_pos..];
                let Some(end) = s.find('>') else {
                    break;
                };
                if let Some(raw_bpm) = extract_attr(&s[..end], "Bpm") {
                    if let Ok(val) = raw_bpm.parse::<f64>() {
                        if (0.2..=2.0).contains(&val) {
                            bpm = Some(((60.0 / val) * 10.0).round() as f32 / 10.0);
                        } else if val > 20.0 && val <= 300.0 {
                            bpm = Some((val * 10.0).round() as f32 / 10.0);
                        }
                    }
                }
                body_cursor = &s[end + 1..];
            }

            let mut poi_cursor = body;
            while let Some(poi_pos) = poi_cursor.find("<Poi ") {
                let p = &poi_cursor[poi_pos..];
                let Some(end) = p.find('>') else {
                    break;
                };
                let tag = &p[..end];
                let poi_type = extract_attr(tag, "Type").unwrap_or_default();
                if poi_type.eq_ignore_ascii_case("cue") {
                    if let Some(pos_str) = extract_attr(tag, "Pos") {
                        if let Ok(secs) = pos_str.parse::<f64>() {
                            if secs.is_finite() && secs >= 0.0 {
                                if let Some(num_str) = extract_attr(tag, "Num") {
                                    if let Ok(num) = num_str.parse::<usize>() {
                                        if (1..=8).contains(&num) {
                                            hot_cues_secs[num - 1] = Some(secs);
                                        }
                                    }
                                } else if cue_secs.is_none() {
                                    cue_secs = Some(secs);
                                }
                            }
                        }
                    }
                }
                poi_cursor = &p[end + 1..];
            }

            results.push(VdjTrackImport {
                file_path,
                bpm,
                cue_secs,
                hot_cues_secs,
            });
        }

        cursor = &from_song[advance..];
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_vdj_database_xml() {
        let xml = r#"
<?xml version="1.0" encoding="UTF-8"?>
<VirtualDJ_Database Version="8.5">
  <Song FilePath="C:\Music\Rock &amp; Roll\Track&apos;s Best.mp3" FileSize="5123456">
    <Scan Version="801" Bpm="0.46875" />
    <Poi Type="cue" Pos="12.5" />
    <Poi Type="cue" Pos="30.25" Num="1" />
    <Poi Type="cue" Pos="60.0" Num="4" />
    <Poi Type="beatgrid" Pos="0.1" />
  </Song>
  <Song FilePath="/music/direct_bpm.wav">
    <Scan Bpm="124.0" />
  </Song>
</VirtualDJ_Database>
"#;
        let tracks = parse_vdj_database_xml(xml);
        assert_eq!(tracks.len(), 2);

        assert_eq!(
            tracks[0].file_path,
            r"C:\Music\Rock & Roll\Track's Best.mp3"
        );
        assert_eq!(tracks[0].bpm, Some(128.0));
        assert_eq!(tracks[0].cue_secs, Some(12.5));
        assert_eq!(tracks[0].hot_cues_secs[0], Some(30.25));
        assert_eq!(tracks[0].hot_cues_secs[3], Some(60.0));
        assert_eq!(tracks[0].hot_cues_secs[1], None);

        assert_eq!(tracks[1].file_path, "/music/direct_bpm.wav");
        assert_eq!(tracks[1].bpm, Some(124.0));
    }
}
