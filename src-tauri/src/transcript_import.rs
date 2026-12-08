//! Imports an existing transcript (.txt, .srt, .vtt) instead of audio.
//! Understands, in order of preference:
//!   • SRT / WebVTT subtitles ("00:01:02,000 --> 00:01:05,000"), with "Name: text" or "<v Name>" speakers
//!   • timestamped lines: "[00:01:02] Name: text", "00:01:02 Name: text", "(1:02) Name: text"
//!   • Zoom/Otter/Teams style blocks: a "Name  00:01:02" (or "Name 1:02") line followed by the text
//!   • plain text, with optional "Name:" speaker prefixes — times are then estimated from speaking pace
use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone, PartialEq)]
pub struct Seg { pub start: f64, pub end: f64, pub speaker: Option<String>, pub text: String }

#[derive(Debug)]
pub struct Parsed { pub segments: Vec<Seg>, pub timed: bool }

const WPM: f64 = 150.0;   // typical speaking pace, used only when the file has no timestamps

static CUE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s*(\d{1,2}:)?\d{1,2}:\d{2}([.,]\d{1,3})?\s*-->\s*(\d{1,2}:)?\d{1,2}:\d{2}([.,]\d{1,3})?").unwrap());
static STAMP_LINE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s*[\[(]?((?:\d{1,2}:)?\d{1,2}:\d{2})(?:[.,]\d{1,3})?[\])]?\s*[-–—:]?\s*(.*)$").unwrap());
static NAME_STAMP: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s*([A-Za-z][\w .'’-]{0,40}?)\s{1,}[\[(]?((?:\d{1,2}:)?\d{1,2}:\d{2})[\])]?\s*$").unwrap());
static SPEAKER: Lazy<Regex> = Lazy::new(|| Regex::new(r"^([A-Z][\w.'’-]*(?: [\w.'’-]+){0,3}|Speaker \d+|SPEAKER_\d+)\s*:\s+(.+)$").unwrap());
static VOICE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^<v(?:\.[^ >]*)?\s+([^>]+)>(.*?)(?:</v>)?$").unwrap());
static TAGS: Lazy<Regex> = Lazy::new(|| Regex::new(r"<[^>]+>").unwrap());

pub fn secs(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let parts: Vec<&str> = s.split(':').collect();
    let n: Vec<f64> = parts.iter().map(|p| p.parse::<f64>()).collect::<Result<_, _>>().ok()?;
    match n.len() { 3 => Some(n[0] * 3600.0 + n[1] * 60.0 + n[2]), 2 => Some(n[0] * 60.0 + n[1]), _ => None }
}

fn split_speaker(text: &str) -> (Option<String>, String) {
    if let Some(c) = VOICE.captures(text) { return (Some(c[1].trim().to_string()), TAGS.replace_all(&c[2], "").trim().to_string()); }
    if let Some(c) = SPEAKER.captures(text) {
        let name = c[1].trim();
        // avoid treating "Note: …" / "Agenda: …" style headings as speakers when the name is a single common word
        if !["Note", "Notes", "Agenda", "Action", "Decision", "Summary", "Question", "Answer", "Q", "A", "http", "https"].contains(&name) {
            return (Some(name.to_string()), c[2].trim().to_string());
        }
    }
    (None, text.trim().to_string())
}

fn words(t: &str) -> f64 { t.split_whitespace().count() as f64 }

/// Fills missing end times and makes the timeline monotonic.
fn finish(mut segs: Vec<Seg>) -> Vec<Seg> {
    segs.retain(|s| !s.text.trim().is_empty());
    for i in 0..segs.len() {
        let next = segs.get(i + 1).map(|n| n.start);
        let est = segs[i].start + (words(&segs[i].text) / WPM * 60.0).max(1.0);
        if segs[i].end <= segs[i].start { segs[i].end = next.filter(|n| *n > segs[i].start).map(|n| n.min(est.max(segs[i].start + 1.0))).unwrap_or(est); }
    }
    segs
}

fn parse_subtitles(text: &str) -> Option<Vec<Seg>> {
    let lines: Vec<&str> = text.lines().collect();
    if !lines.iter().any(|l| CUE.is_match(l)) { return None; }
    let mut segs = vec![];
    let mut i = 0;
    while i < lines.len() {
        if CUE.is_match(lines[i]) {
            let (a, b) = lines[i].split_once("-->").unwrap();
            let start = secs(a.trim()).unwrap_or(0.0);
            let end = secs(b.trim().split_whitespace().next().unwrap_or("")).unwrap_or(start);
            i += 1;
            let mut body = vec![];
            while i < lines.len() && !lines[i].trim().is_empty() && !CUE.is_match(lines[i]) { body.push(lines[i].trim()); i += 1; }
            // a bare cue number right before the next cue is not text
            if body.last().map(|l| l.chars().all(|c| c.is_ascii_digit())).unwrap_or(false) { body.pop(); }
            let (speaker, t) = split_speaker(&body.join(" "));
            let t = TAGS.replace_all(&t, "").to_string();
            if !t.trim().is_empty() { segs.push(Seg { start, end, speaker, text: t.trim().to_string() }); }
        } else { i += 1; }
    }
    Some(finish(segs))
}

fn parse_timestamped(text: &str) -> Option<Vec<Seg>> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end()).collect();
    let stamped = lines.iter().filter(|l| STAMP_LINE.is_match(l) || NAME_STAMP.is_match(l)).count();
    let nonempty = lines.iter().filter(|l| !l.trim().is_empty()).count().max(1);
    if stamped < 2 || (stamped as f64) < nonempty as f64 * 0.15 { return None; }
    let mut segs: Vec<Seg> = vec![];
    let mut pending: Option<(f64, Option<String>)> = None;   // header line (name + time) waiting for text
    let mut buf: Vec<String> = vec![];
    let flush = |segs: &mut Vec<Seg>, pending: &mut Option<(f64, Option<String>)>, buf: &mut Vec<String>| {
        if let Some((start, sp)) = pending.take() {
            let joined = buf.join(" ");
            let (s2, t) = if sp.is_none() { split_speaker(&joined) } else { (sp, joined) };
            if !t.trim().is_empty() { segs.push(Seg { start, end: 0.0, speaker: s2, text: t.trim().to_string() }); }
        } else if !buf.is_empty() {
            // text before any timestamp: attach to the previous segment
            if let Some(last) = segs.last_mut() { last.text.push(' '); last.text.push_str(&buf.join(" ")); }
        }
        buf.clear();
    };
    for l in &lines {
        if l.trim().is_empty() { continue; }
        if let Some(c) = NAME_STAMP.captures(l) {
            flush(&mut segs, &mut pending, &mut buf);
            pending = Some((secs(&c[2]).unwrap_or(0.0), Some(c[1].trim().to_string())));
        } else if let Some(c) = STAMP_LINE.captures(l) {
            flush(&mut segs, &mut pending, &mut buf);
            pending = Some((secs(&c[1]).unwrap_or(0.0), None));
            if !c[2].trim().is_empty() { buf.push(c[2].trim().to_string()); }
        } else {
            buf.push(l.trim().to_string());
        }
    }
    flush(&mut segs, &mut pending, &mut buf);
    Some(finish(segs))
}

fn parse_plain(text: &str) -> Vec<Seg> {
    // one segment per non-empty line (paragraphs of continuous text are split into ~40-word pieces)
    let mut segs = vec![];
    let mut t = 0.0;
    for line in text.lines().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        let (speaker, body) = split_speaker(line);
        let ws: Vec<&str> = body.split_whitespace().collect();
        for piece in ws.chunks(40) {
            let txt = piece.join(" ");
            let dur = (piece.len() as f64 / WPM * 60.0).max(1.0);
            segs.push(Seg { start: t, end: t + dur, speaker: speaker.clone(), text: txt });
            t += dur;
        }
    }
    segs
}

pub fn parse(text: &str) -> Parsed {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    if let Some(s) = parse_subtitles(&text).filter(|s| !s.is_empty()) { return Parsed { segments: s, timed: true }; }
    if let Some(s) = parse_timestamped(&text).filter(|s| !s.is_empty()) { return Parsed { segments: s, timed: true }; }
    Parsed { segments: parse_plain(&text), timed: false }
}

/// Reads a text file as UTF-8, falling back to Windows-1252/Latin-1 (common for Word/Notepad exports).
pub fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    let b = std::fs::read(path)?;
    if b.starts_with(&[0xFF, 0xFE]) {   // UTF-16 LE (Windows Notepad "Unicode")
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Ok(String::from_utf16_lossy(&u));
    }
    Ok(match String::from_utf8(b.clone()) { Ok(s) => s, Err(_) => b.iter().map(|&c| c as char).collect() })
}

/// Creates a meeting (no audio) from a transcript file. Returns the new meeting id.
/// Imports a transcript as a new meeting. With `audio`, the recording is attached too (for playback
/// and clickable timestamps) and no transcription is needed; an untimed transcript is then spread
/// over the recording's real length instead of an estimated speaking pace.
pub fn import_into(d: &crate::db::Db, src: &std::path::Path, audio: Option<&std::path::Path>) -> anyhow::Result<String> {
    let name = src.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
    let text = read_text(src).map_err(|x| anyhow::anyhow!("{name}: {x}"))?;
    let mut parsed = parse(&text);
    if parsed.segments.is_empty() { anyhow::bail!("{name}: no transcript text was found in this file."); }
    let id = uuid::Uuid::new_v4().to_string();
    let mut audio_file = String::new();
    let mut audio_len = None;
    if let Some(a) = audio {
        let ext = a.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_else(|| "audio".into());
        let dest = crate::paths::meeting_folder(&id).join(format!("original.{ext}"));
        std::fs::copy(a, &dest).map_err(|x| anyhow::anyhow!("{}: {x}", a.display()))?;
        audio_file = dest.file_name().unwrap().to_string_lossy().into();
        audio_len = crate::audio::probe_duration(&dest);
        if let (false, Some(len)) = (parsed.timed, audio_len) { rescale(&mut parsed.segments, len); }
    }
    // speaker names → stable keys S1, S2… in order of first appearance
    let mut keys: Vec<String> = vec![];
    for s in &parsed.segments { if let Some(n) = &s.speaker { if !keys.contains(n) { keys.push(n.clone()); } } }
    let key_of = |n: &Option<String>| n.as_ref().and_then(|n| keys.iter().position(|k| k == n)).map(|i| format!("S{}", i + 1));
    let duration = parsed.segments.iter().map(|s| s.end).fold(audio_len.unwrap_or(0.0), f64::max);
    // the date it was recorded: from the recording when there is one, else the transcript's name or file times
    let src_name = src.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
    let (created, date_source) = match audio {
        Some(a) => {
            let an = a.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
            let (t, s) = crate::recdate::detect(a, &an, audio_len.unwrap_or(duration), crate::db::now());
            if s == "import" { crate::recdate::detect(src, &src_name, duration, crate::db::now()) } else { (t, s) }
        }
        None => crate::recdate::detect(src, &src_name, duration, crate::db::now()),
    };
    let s = crate::settings::get();
    let m = crate::models::Meeting { id: id.clone(), title: src.file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_else(|| "Imported transcript".into()),
        created_at: created, duration, original_file_name: Some(name),
        source: if parsed.timed { "transcript".into() } else { "transcript-estimated".into() }, status: "transcribed".into(),
        status_detail: match (parsed.timed, audio_len.is_some()) {
            (true, _) => String::new(),
            (false, true) => "Times are approximate — the transcript had no timestamps, so it was spread over the recording's length.".into(),
            (false, false) => "Times are estimated — the file had no timestamps.".into() },
        // speakers: names came with the file → done; a timed transcript with its recording → identify from the audio
        speakers_state: if !keys.is_empty() { "named".into() } else if !audio_file.is_empty() && parsed.timed { String::new() } else { "off".into() },
        audio_file,
        language: s.language.clone(), template_id: s.default_template.clone(), transcribed_until: duration, ..Default::default() };
    d.save_meeting(&m)?;
    d.set_meeting_date(&id, created, date_source);
    let segs: Vec<(f64, f64, String, Option<String>)> = parsed.segments.iter().map(|x| (x.start, x.end, x.text.clone(), key_of(&x.speaker))).collect();
    d.append_segments(&id, &segs)?;
    for (i, n) in keys.iter().enumerate() { d.set_speaker(&id, &format!("S{}", i + 1), n); }
    d.reindex_segments(&id);
    Ok(id)
}

/// Stretches estimated times so the transcript spans `len` seconds.
pub fn rescale(segs: &mut [Seg], len: f64) {
    let end = segs.iter().map(|s| s.end).fold(0.0, f64::max);
    if end <= 0.0 || len <= 0.0 { return; }
    let k = len / end;
    for s in segs { s.start *= k; s.end *= k; }
}

#[cfg(test)]
mod tests {
    #[test]
    fn import_creates_searchable_meeting() {
        let dir = std::env::temp_dir().join(format!("omn-ti-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("OMN_DATA_DIR", &dir);
        let db = crate::db::Db::open(&dir.join("t.sqlite")).unwrap();
        let f = dir.join("Staff meeting.txt");
        // Windows Notepad "Unicode" (UTF-16 LE with BOM)
        let txt = "Pastor Dave  0:03\r\nOkay, let's plan the outreach weekend.\r\n\r\nSarah  1:15\r\nWe have eighteen volunteers.\r\n";
        let mut bytes = vec![0xFF, 0xFE]; for u in txt.encode_utf16() { bytes.extend_from_slice(&u.to_le_bytes()); }
        std::fs::write(&f, bytes).unwrap();
        let id = super::import_into(&db, &f, None).unwrap();
        let m = db.meeting(&id).unwrap();
        assert_eq!(m.title, "Staff meeting"); assert_eq!(m.status, "transcribed"); assert_eq!(m.source, "transcript"); assert!(m.audio_file.is_empty());
        let segs = db.segments(&id);
        assert_eq!(segs.len(), 2); assert_eq!(segs[1].speaker.as_deref(), Some("S2"));
        assert_eq!(db.speakers(&id).get("S2").map(String::as_str), Some("Sarah"));
        assert!(db.search("volunteers", None, None, 10, false).iter().any(|h| h.meeting_id == id && h.kind == "segment"));
    }

    #[test]
    fn transcript_with_audio() {
        let dir = std::env::temp_dir().join(format!("omn-ta-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("OMN_DATA_DIR", &dir);
        let db = crate::db::Db::open(&dir.join("t.sqlite")).unwrap();
        let wav = dir.join("rec.wav");
        crate::audio::write_wav(&wav, &vec![0.0f32; 16_000 * 120], 16_000).unwrap(); // 2 minutes
        let f = dir.join("notes.txt");
        std::fs::write(&f, "Dave: Welcome everyone.\nSarah: Thanks for coming.\n").unwrap();
        let id = super::import_into(&db, &f, Some(&wav)).unwrap();
        let m = db.meeting(&id).unwrap();
        assert_eq!(m.audio_file, "original.wav");
        assert!(crate::paths::meeting_folder(&id).join("original.wav").is_file());
        assert!((m.duration - 120.0).abs() < 0.5, "duration {}", m.duration);
        let segs = db.segments(&id);
        assert!((segs.last().unwrap().end - 120.0).abs() < 0.5, "untimed text spread over the recording");
        assert!(m.transcribed_until >= m.duration - 1.0);
    }

    use super::*;
    #[test]
    fn srt() {
        let p = parse("1\n00:00:01,000 --> 00:00:04,000\nPastor Dave: Welcome everyone.\n\n2\n00:00:04,500 --> 00:00:07,000\nThanks for coming.\n");
        assert!(p.timed);
        assert_eq!(p.segments.len(), 2);
        assert_eq!(p.segments[0].speaker.as_deref(), Some("Pastor Dave"));
        assert_eq!(p.segments[1].start, 4.5);
    }
    #[test]
    fn vtt_voice() {
        let p = parse("WEBVTT\n\n00:01.000 --> 00:03.000\n<v Sarah>We have eighteen volunteers.</v>\n");
        assert_eq!(p.segments[0].speaker.as_deref(), Some("Sarah"));
        assert_eq!(p.segments[0].text, "We have eighteen volunteers.");
    }
    #[test]
    fn bracket_lines() {
        let p = parse("[00:00:05] Mark: The camp quoted $4,200.\n[00:00:12] Jen: Our budget has $3,800 left.\nThat's for this quarter.\n[00:01:02] Mark: Okay.");
        assert!(p.timed);
        assert_eq!(p.segments.len(), 3);
        assert_eq!(p.segments[1].text, "Our budget has $3,800 left. That's for this quarter.");
        assert_eq!(p.segments[2].start, 62.0);
    }
    #[test]
    fn zoom_otter_blocks() {
        let p = parse("Pastor Dave  0:03\nOkay, let's get started.\n\nSarah Jones  1:15\nWe need thirty volunteers.\nMaybe more.\n");
        assert!(p.timed);
        assert_eq!(p.segments[1].speaker.as_deref(), Some("Sarah Jones"));
        assert_eq!(p.segments[1].start, 75.0);
        assert_eq!(p.segments[1].text, "We need thirty volunteers. Maybe more.");
    }
    #[test]
    fn plain_with_speakers() {
        let p = parse("Dave: Let's start.\nNote: this is not a speaker.\nSarah: Sounds good to me.");
        assert!(!p.timed);
        assert_eq!(p.segments[0].speaker.as_deref(), Some("Dave"));
        assert_eq!(p.segments[1].speaker, None);
        assert!(p.segments[2].start > p.segments[1].start);
    }
}

/// Dev helper: OMN_DATA_DIR=… OMN_SEED_TRANSCRIPT=file.srt OMN_SEED_AUDIO=file.wav cargo test seed_demo -- --ignored
#[cfg(test)]
#[test]
#[ignore]
fn seed_demo() {
    let (Ok(t), Ok(a)) = (std::env::var("OMN_SEED_TRANSCRIPT"), std::env::var("OMN_SEED_AUDIO")) else { return };
    let db = crate::db::Db::open(&crate::paths::database()).unwrap();
    let id = import_into(&db, std::path::Path::new(&t), Some(std::path::Path::new(&a))).unwrap();
    eprintln!("seeded {id} state={:?}", db.meeting(&id).unwrap().speakers_state);
}
