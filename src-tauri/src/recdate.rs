//! When was a recording made? Imported files get the date they were recorded, not the date they were
//! added to the app. In order of trust:
//!   1. the date written inside the file — MP4/M4A/MOV/3GP header (phones, Voice Memos, Zoom), WAV
//!      `bext` (field recorders) or LIST/ICRD, MP3 ID3 recording time;
//!   2. a date in the file name ("2026-12-07 14_30", "REC_20261207_143000",
//!      "Meeting-Nov 30, 2026 at 9-58 AM", "12-07-2026");
//!   3. the file's own times: modified time minus the length (recorders save when they stop) or the
//!      created time, whichever is earlier;
//!   4. otherwise the import time.
use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// (unix time, where it came from: "file" | "name" | "file-time" | "import")
pub fn detect(path: &Path, name: &str, duration: f64, now: f64) -> (f64, &'static str) {
    let ok = |t: f64| t > 946_684_800.0 && t < now + 86_400.0; // after 2000, not in the future
    if let Some(t) = embedded(path).filter(|t| ok(*t)) { return (t, "file"); }
    if let Some(t) = from_name(name).filter(|t| ok(*t)) { return (t, "name"); }
    if let Some(t) = from_file_times(path, duration, None).filter(|t| ok(*t)) { return (t, "file-time"); }
    (now, "import")
}

/// File times of a file. With `copied_at` (the app's own copy of an older import), the modified time only
/// counts if the copy kept the original's time (clearly earlier than the copy was made); its created time
/// is the copy's, so it is ignored.
pub fn from_file_times(path: &Path, duration: f64, copied_at: Option<f64>) -> Option<f64> {
    let md = std::fs::metadata(path).ok()?;
    let secs = |t: std::time::SystemTime| t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs_f64());
    let modified = md.modified().ok().and_then(secs).map(|t| t - duration.max(0.0));
    match copied_at {
        Some(c) => modified.filter(|t| *t + duration.max(0.0) < c - 60.0),
        None => {
            let created = md.created().ok().and_then(secs);
            match (modified, created) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) }
        }
    }
}

fn local(dt: NaiveDateTime) -> Option<f64> { Local.from_local_datetime(&dt).earliest().map(|d| d.timestamp() as f64) }

pub fn embedded(path: &Path) -> Option<f64> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 12];
    f.read_exact(&mut head).ok()?;
    if &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" { return wav_date(&mut f); }
    if &head[4..8] == b"ftyp" || &head[4..8] == b"moov" || &head[4..8] == b"mdat" || &head[4..8] == b"wide" || &head[4..8] == b"free" {
        f.seek(SeekFrom::Start(0)).ok()?;
        return mp4_date(&mut f);
    }
    if &head[0..3] == b"ID3" { f.seek(SeekFrom::Start(0)).ok()?; return id3_date(&mut f); }
    None
}

/// MP4 family: moov/mvhd creation time (seconds since 1904, UTC).
fn mp4_date(f: &mut std::fs::File) -> Option<f64> {
    let len = f.metadata().ok()?.len();
    fn walk(f: &mut std::fs::File, start: u64, end: u64, depth: u32) -> Option<f64> {
        let mut pos = start;
        while pos + 8 <= end {
            f.seek(SeekFrom::Start(pos)).ok()?;
            let mut h = [0u8; 8];
            f.read_exact(&mut h).ok()?;
            let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
            let kind = &h[4..8];
            let mut hdr = 8;
            if size == 1 { let mut b = [0u8; 8]; f.read_exact(&mut b).ok()?; size = u64::from_be_bytes(b); hdr = 16; }
            if size == 0 { size = end - pos; }
            if size < hdr { return None; }
            if kind == b"moov" && depth == 0 { return walk(f, pos + hdr, pos + size, 1); }
            if kind == b"mvhd" && depth == 1 {
                let mut b = [0u8; 12];
                f.read_exact(&mut b).ok()?;
                let t = if b[0] == 1 { u64::from_be_bytes(b[4..12].try_into().ok()?) } else { u32::from_be_bytes(b[4..8].try_into().ok()?) as u64 };
                return (t > 0).then(|| t as f64 - 2_082_844_800.0);
            }
            pos += size;
        }
        None
    }
    walk(f, 0, len, 0)
}

/// WAV: bext origination date/time (local) or LIST/INFO ICRD.
fn wav_date(f: &mut std::fs::File) -> Option<f64> {
    let mut found: Option<f64> = None;
    loop {
        let mut h = [0u8; 8];
        if f.read_exact(&mut h).is_err() { break; }
        let size = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as u64;
        match &h[0..4] {
            b"bext" if size >= 338 => {
                let mut b = vec![0u8; 338];
                f.read_exact(&mut b).ok()?;
                let d = String::from_utf8_lossy(&b[320..330]).replace([':', '/', '_', '.', ' '], "-");
                let t = String::from_utf8_lossy(&b[330..338]).replace(['-', '_', '.', ' '], ":");
                if let Ok(dt) = NaiveDateTime::parse_from_str(&format!("{d} {t}"), "%Y-%m-%d %H:%M:%S") { return local(dt); }
                f.seek(SeekFrom::Current(size as i64 - 338 + (size & 1) as i64)).ok()?;
            }
            b"LIST" if size >= 4 => {
                let mut b = vec![0u8; size.min(64 * 1024) as usize];
                f.read_exact(&mut b).ok()?;
                if &b[0..4] == b"INFO" {
                    let mut i = 4;
                    while i + 8 <= b.len() {
                        let n = u32::from_le_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]) as usize;
                        if &b[i..i + 4] == b"ICRD" && i + 8 + n <= b.len() {
                            let s = String::from_utf8_lossy(&b[i + 8..i + 8 + n]).trim_matches(char::from(0)).trim().to_string();
                            found = found.or_else(|| parse_text_date(&s));
                        }
                        i += 8 + n + (n & 1);
                    }
                }
                f.seek(SeekFrom::Current(size as i64 - b.len() as i64 + (size & 1) as i64)).ok()?;
            }
            b"data" => { f.seek(SeekFrom::Current(size as i64 + (size & 1) as i64)).ok()?; }
            _ => { f.seek(SeekFrom::Current(size as i64 + (size & 1) as i64)).ok()?; }
        }
    }
    found
}

/// MP3: ID3v2.4 TDRC / v2.3 TYER+TDAT+TIME (only when it has at least a full date).
fn id3_date(f: &mut std::fs::File) -> Option<f64> {
    let mut h = [0u8; 10];
    f.read_exact(&mut h).ok()?;
    let ver = h[3];
    let size = ((h[6] as usize & 0x7f) << 21) | ((h[7] as usize & 0x7f) << 14) | ((h[8] as usize & 0x7f) << 7) | (h[9] as usize & 0x7f);
    let mut b = vec![0u8; size.min(1 << 20)];
    f.read_exact(&mut b).ok()?;
    let (mut i, mut tyer, mut tdat, mut time) = (0, String::new(), String::new(), String::new());
    while i + 10 <= b.len() && b[i] != 0 {
        let id = &b[i..i + 4];
        let n = if ver >= 4 { ((b[i + 4] as usize & 0x7f) << 21) | ((b[i + 5] as usize & 0x7f) << 14) | ((b[i + 6] as usize & 0x7f) << 7) | (b[i + 7] as usize & 0x7f) }
                else { u32::from_be_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]) as usize };
        if i + 10 + n > b.len() || n == 0 { break; }
        let text = || { let v = &b[i + 11..i + 10 + n]; if b[i + 10] == 1 || b[i + 10] == 2 {
            let u: Vec<u16> = v.chunks(2).filter(|c| c.len() == 2).map(|c| if b[i + 10] == 2 { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect();
            String::from_utf16_lossy(&u).trim_start_matches('\u{feff}').trim_matches(char::from(0)).to_string()
        } else { String::from_utf8_lossy(v).trim_matches(char::from(0)).to_string() } };
        match id { b"TDRC" => { if let Some(t) = parse_text_date(&text()) { return Some(t); } }, b"TYER" => tyer = text(), b"TDAT" => tdat = text(), b"TIME" => time = text(), _ => {} }
        i += 10 + n;
    }
    if tyer.len() == 4 && tdat.len() == 4 {
        let hm = if time.len() == 4 { format!("{}:{}:00", &time[0..2], &time[2..4]) } else { "12:00:00".into() };
        return parse_text_date(&format!("{tyer}-{}-{} {hm}", &tdat[2..4], &tdat[0..2]));
    }
    None
}

/// "2026-12-07", "2026-12-07 14:30[:00]", "2026-12-07T14:30:00[Z]" → local time (Z = UTC).
pub fn parse_text_date(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(s) { return Some(d.timestamp() as f64); }
    let s2 = s.replace('T', " ").trim_end_matches('Z').to_string();
    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y:%m:%d %H:%M:%S"] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(&s2, fmt) { return if s.ends_with('Z') { Some(dt.and_utc().timestamp() as f64) } else { local(dt) }; }
    }
    // a bare date: noon, so time zones can't move it to another day
    NaiveDate::parse_from_str(s2.get(..10)?, "%Y-%m-%d").ok().and_then(|d| local(d.and_hms_opt(12, 0, 0)?))
}

/// A date in a file name. Without a time, noon is used.
pub fn from_name(name: &str) -> Option<f64> {
    use regex::Regex;
    use std::sync::OnceLock;
    static RX: OnceLock<[Regex; 3]> = OnceLock::new();
    let rx = RX.get_or_init(|| [
        Regex::new(r"(?:^|\D)(20\d\d)[-_. ]?(0[1-9]|1[0-2])[-_. ]?(0[1-9]|[12]\d|3[01])(?:[ _T-]{1,3}([01]\d|2[0-3])[-_.:h]?([0-5]\d)(?:[-_.:m]?([0-5]\d))?)?(?:\D|$)").unwrap(),
        Regex::new(r"(?i)\b(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.? (\d{1,2})(?:st|nd|rd|th)?,? (20\d\d)(?:,? (?:at )?(\d{1,2})[-:.](\d\d)(?:[-:.](\d\d))? ?([ap]\.?m\.?)?)?").unwrap(),
        Regex::new(r"(?:^|\D)(0?[1-9]|1[0-2])[-_.](0?[1-9]|[12]\d|3[01])[-_.](20\d\d)(?:\D|$)").unwrap(),
    ]);
    let mk = |y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32| NaiveDate::from_ymd_opt(y, mo, d).and_then(|x| x.and_hms_opt(h, mi, s)).and_then(local);
    let n = |c: Option<regex::Match>| c.and_then(|m| m.as_str().parse::<u32>().ok());
    if let Some(c) = rx[0].captures(name) {
        let (h, mi) = (n(c.get(4)), n(c.get(5)));
        return mk(c[1].parse().ok()?, n(c.get(2))?, n(c.get(3))?, h.unwrap_or(12), if h.is_some() { mi.unwrap_or(0) } else { 0 }, n(c.get(6)).unwrap_or(0));
    }
    if let Some(c) = rx[1].captures(name) {
        let mo = ["jan","feb","mar","apr","may","jun","jul","aug","sep","oct","nov","dec"].iter().position(|m| c[1].eq_ignore_ascii_case(m))? as u32 + 1;
        let mut h = n(c.get(4)).unwrap_or(12);
        if let Some(ap) = c.get(7) { let pm = ap.as_str().to_lowercase().starts_with('p'); if h == 12 { h = 0; } if pm { h += 12; } }
        if h > 23 { return None; }
        return mk(c[3].parse().ok()?, mo, n(c.get(2))?, h, n(c.get(5)).unwrap_or(0), n(c.get(6)).unwrap_or(0));
    }
    if let Some(c) = rx[2].captures(name) { return mk(c[3].parse().ok()?, n(c.get(1))?, n(c.get(2))?, 12, 0, 0); }
    None
}

/// One-time check of meetings added before dates came from the recording: the app's copy of the file
/// (its header still has the date for phone/M4A recordings), the original file name, and the copy's
/// modified time when the copy kept the original's.
pub fn fix_older(d: &crate::db::Db) -> usize {
    let now = crate::db::now();
    let ok = |t: f64| t > 946_684_800.0 && t < now + 86_400.0;
    let mut changed = 0;
    for m in d.undated_meetings() {
        let copy = (!m.audio_file.is_empty()).then(|| crate::paths::meeting_folder(&m.id).join(&m.audio_file)).filter(|p| p.is_file());
        let found = copy.as_deref().and_then(embedded).filter(|t| ok(*t)).map(|t| (t, "file"))
            .or_else(|| m.original_file_name.as_deref().and_then(from_name).filter(|t| ok(*t)).map(|t| (t, "name")))
            .or_else(|| copy.as_deref().and_then(|p| from_file_times(p, m.duration, Some(m.created_at))).filter(|t| ok(*t)).map(|t| (t, "file-time")));
        match found {
            Some((t, src)) => { if (t - m.created_at).abs() >= 60.0 { changed += 1; } d.set_meeting_date(&m.id, t, src); }
            None => d.set_meeting_date(&m.id, m.created_at, "import"),
        }
    }
    changed
}

/// "Christmas Planning — December 7" → the same title with the new date, when the app wrote the date.
pub fn retitle(title: &str, old: f64, new: f64) -> Option<String> {
    let f = |t: f64| chrono::DateTime::from_timestamp(t as i64, 0).map(|x| x.with_timezone(&Local).format("%B %-d").to_string());
    let (o, n) = (f(old)?, f(new)?);
    if o == n { return None; }
    title.strip_suffix(&o).filter(|rest| rest.ends_with("— ") || rest.ends_with("- ")).map(|rest| format!("{rest}{n}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ymdhm(t: f64) -> String { chrono::DateTime::from_timestamp(t as i64, 0).unwrap().with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string() }
    #[test]
    fn names() {
        assert_eq!(ymdhm(from_name("Worship Arts Team Meeting-Nov 30, 2026 at 9-58 AM").unwrap()), "2026-11-30 09:58");
        assert_eq!(ymdhm(from_name("REC_20261207_143005.wav").unwrap()), "2026-12-07 14:30");
        assert_eq!(ymdhm(from_name("2026-12-07 14_30_00").unwrap()), "2026-12-07 14:30");
        assert_eq!(ymdhm(from_name("Staff 2026-12-01").unwrap()), "2026-12-01 12:00");
        assert_eq!(ymdhm(from_name("Board 12-07-2026.m4a").unwrap()), "2026-12-07 12:00");
        assert_eq!(ymdhm(from_name("Recording December 3rd, 2026 at 3:15 PM").unwrap()), "2026-12-03 15:15");
        assert!(from_name("Socials").is_none());
        assert!(from_name("1").is_none());
        assert!(from_name("Track 20991").is_none());
    }
    #[test]
    fn mp4_and_wav_headers() {
        let dir = std::env::temp_dir().join(format!("recdate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // minimal MP4: ftyp + moov/mvhd v0 with creation time 2026-12-07 15:00:00 UTC
        let t = 1_796_655_600u64 + 2_082_844_800;
        let mut mvhd = vec![0u8; 8 + 100];
        mvhd[0..4].copy_from_slice(&(108u32).to_be_bytes()); mvhd[4..8].copy_from_slice(b"mvhd");
        mvhd[12..16].copy_from_slice(&(t as u32).to_be_bytes());
        let mut moov = (8 + mvhd.len() as u32).to_be_bytes().to_vec(); moov.extend_from_slice(b"moov"); moov.extend_from_slice(&mvhd);
        let mut mp4 = vec![0, 0, 0, 16]; mp4.extend_from_slice(b"ftypM4A \0\0\0\0"); mp4.extend_from_slice(&moov);
        let p = dir.join("a.m4a"); std::fs::write(&p, &mp4).unwrap();
        assert_eq!(embedded(&p), Some(1_796_655_600.0));
        // WAV with bext origination 2026-11-30 09:58:00 (local)
        let mut bext = vec![0u8; 602];
        bext[320..330].copy_from_slice(b"2026-11-30"); bext[330..338].copy_from_slice(b"09:58:00");
        let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
        wav.extend_from_slice(b"bext"); wav.extend_from_slice(&(bext.len() as u32).to_le_bytes()); wav.extend_from_slice(&bext);
        wav.extend_from_slice(b"data\x04\0\0\0\0\0\0\0");
        let p = dir.join("b.wav"); std::fs::write(&p, &wav).unwrap();
        assert_eq!(ymdhm(embedded(&p).unwrap()), "2026-11-30 09:58");
        // plain WAV without a date: nothing embedded → file time
        let p = dir.join("c.wav"); std::fs::write(&p, b"RIFF\0\0\0\0WAVEdata\x04\0\0\0\0\0\0\0").unwrap();
        assert_eq!(embedded(&p), None);
        let (_, src) = detect(&p, "c.wav", 10.0, crate::db::now());
        assert_eq!(src, "file-time");
        std::fs::remove_dir_all(&dir).ok();
    }
    #[test]
    fn retitles_only_app_dates() {
        let d = |s: &str| from_name(s).unwrap();
        assert_eq!(retitle("Christmas Planning — December 7", d("2026-12-07"), d("2026-12-01")).as_deref(), Some("Christmas Planning — December 1"));
        assert_eq!(retitle("My December 7 notes", d("2026-12-07"), d("2026-12-01")), None);
    }
}
