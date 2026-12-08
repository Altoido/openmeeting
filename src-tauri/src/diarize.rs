//! Who spoke when. Runs sherpa-onnx's offline speaker diarization (pyannote segmentation 3.0 finds
//! speaker changes, 3D-Speaker ERes2Net voice prints are clustered into people) as a helper process,
//! then gives every transcript line a speaker — splitting a line where the voice changes mid-line.
//!
//! Settings chosen from tests on synthetic long meetings and real AMI meeting clips (see PROGRESS):
//! window shift 0.5 (5× faster than the default, same accuracy), clustering threshold 0.6, and when
//! the number of people isn't given, a second pass with the count of "significant" voices (≥3 % of
//! talk time) because one pass over-splits real room audio badly (a 1-hour meeting gave 35 "speakers").
use anyhow::{anyhow, bail, Result};
use once_cell::sync::OnceCell;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

pub static MODELS_DIR: OnceCell<PathBuf> = OnceCell::new();
pub const THRESHOLD: f64 = 0.6;
pub const WINDOW_SHIFT: f64 = 0.5;

#[derive(Clone, Debug, PartialEq)]
pub struct Turn { pub start: f64, pub end: f64, pub speaker: usize }

pub fn models_dir() -> PathBuf {
    MODELS_DIR.get().cloned().unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/speaker-models"))
}

/// Engine and models present?
pub fn available() -> bool {
    let d = models_dir();
    crate::engines::engine_path("sherpa-diarize").is_some() && d.join("segmentation.onnx").is_file() && d.join("embedding.onnx").is_file()
}

/// Parses "12.345 -- 17.890 speaker_03" lines.
pub fn parse_output(out: &str) -> Vec<Turn> {
    out.lines().filter_map(|l| {
        let p: Vec<&str> = l.split_whitespace().collect();
        if p.len() != 4 || p[1] != "--" { return None; }
        Some(Turn { start: p[0].parse().ok()?, end: p[2].parse().ok()?, speaker: p[3].trim_start_matches("speaker_").parse().ok()? })
    }).collect()
}

/// Number of voices with a real share of the talking (filters out the fragments one pass leaves behind).
pub fn significant(turns: &[Turn]) -> (usize, usize) {
    let mut d: std::collections::HashMap<usize, f64> = Default::default();
    for t in turns { *d.entry(t.speaker).or_default() += t.end - t.start; }
    let total: f64 = d.values().sum();
    (d.values().filter(|&&v| v >= (0.03 * total).max(8.0)).count(), d.len())
}

async fn run_once(wav: &Path, clusters: Option<usize>, cancel: &tokio::sync::watch::Receiver<bool>, mut progress: impl FnMut(f64)) -> Result<Vec<Turn>> {
    let exe = crate::engines::engine_path("sherpa-diarize").ok_or_else(|| anyhow!("The speaker engine is missing from the app."))?;
    let d = models_dir();
    let t = crate::engines::threads().to_string();
    let mut args = vec![
        format!("--segmentation.pyannote-model={}", d.join("segmentation.onnx").display()),
        format!("--embedding.model={}", d.join("embedding.onnx").display()),
        format!("--segmentation.num-threads={t}"), format!("--embedding.num-threads={t}"),
        format!("--segmentation.pyannote-window-shift-ratio={WINDOW_SHIFT}"),
    ];
    match clusters { Some(n) if n > 0 => args.push(format!("--clustering.num-clusters={n}")), _ => args.push(format!("--clustering.cluster-threshold={THRESHOLD}")) }
    args.push(wav.display().to_string());
    let mut cmd = Command::new(exe);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    crate::engines::no_window(&mut cmd);
    let mut child = cmd.spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let out_task = tokio::spawn(async move { let mut s = String::new(); let _ = tokio::io::AsyncReadExt::read_to_string(&mut stdout, &mut s).await; s });
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut tail: Vec<String> = vec![];
    let mut cancel = cancel.clone();
    loop {
        tokio::select! {
            line = lines.next_line() => match line? {
                Some(l) => {
                    if let Some(v) = l.strip_prefix("progress ").and_then(|v| v.trim().trim_end_matches('%').parse::<f64>().ok()) { progress((v / 100.0).min(1.0)); }
                    else { tail.push(l); if tail.len() > 20 { tail.remove(0); } }
                }
                None => break,
            },
            _ = cancel.changed() => { if *cancel.borrow() { let _ = child.kill().await; bail!("cancelled"); } }
        }
    }
    let status = child.wait().await?;
    let out = out_task.await.unwrap_or_default();
    if !status.success() { bail!("Speaker identification failed: {}", tail.iter().rev().take(4).rev().cloned().collect::<Vec<_>>().join("\n")); }
    Ok(parse_output(&out))
}

/// Finds the speakers in a 16 kHz mono WAV. `people` = how many were there, if the user said (0 = unknown).
pub async fn detect(wav: &Path, people: usize, cancel: &tokio::sync::watch::Receiver<bool>, mut progress: impl FnMut(f64)) -> Result<Vec<Turn>> {
    if people > 0 { return run_once(wav, Some(people), cancel, progress).await; }
    let first = run_once(wav, None, cancel, |f| progress(f * 0.5)).await?;
    let (k, found) = significant(&first);
    if k >= 1 && k < found {
        crate::paths::log(&format!("speakers: first pass found {found} voices, {k} significant — re-clustering"));
        return run_once(wav, Some(k), cancel, |f| progress(0.5 + f * 0.5)).await;
    }
    progress(1.0);
    Ok(first)
}

/// Speaker turns covering [s, e]: merged by speaker, gaps given to the nearer neighbour, tiny pieces folded in.
fn pieces(s: f64, e: f64, turns: &[Turn]) -> Vec<(f64, f64, usize)> {
    let mut p: Vec<(f64, f64, usize)> = turns.iter().filter(|t| t.end > s && t.start < e)
        .map(|t| (t.start.max(s), t.end.min(e), t.speaker)).collect();
    p.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    // overlapping speech: keep the turn that started first until the next one takes over
    let mut out: Vec<(f64, f64, usize)> = vec![];
    for x in p {
        if let Some(last) = out.last_mut() {
            if last.2 == x.2 { last.1 = last.1.max(x.1); continue; }
            if x.0 < last.1 { if x.1 <= last.1 { continue; } let st = last.1; out.push((st, x.1, x.2)); continue; }
        }
        out.push(x);
    }
    // fold short pieces (crosstalk, "mm-hm", boundary jitter) into the longer neighbour: a line is only
    // split when each side has at least 2 s and a quarter of the line
    let min_piece = 2.0f64.max(0.25 * (e - s));
    loop {
        let Some(i) = out.iter().position(|x| x.1 - x.0 < min_piece) else { break };
        if out.len() == 1 { break; }
        let j = if i == 0 { 1 } else if i + 1 == out.len() { i - 1 } else if out[i - 1].1 - out[i - 1].0 >= out[i + 1].1 - out[i + 1].0 { i - 1 } else { i + 1 };
        let (a, b) = (out[i].0.min(out[j].0), out[i].1.max(out[j].1));
        out[j].0 = a; out[j].1 = b; out.remove(i);
        let mut k = 1;
        while k < out.len() { if out[k].2 == out[k - 1].2 { out[k - 1].1 = out[k].1; out.remove(k); } else { k += 1; } }
    }
    // stretch to cover the whole line
    if let Some(f) = out.first_mut() { f.0 = s; }
    if let Some(l) = out.last_mut() { l.1 = e; }
    for k in 1..out.len() { let m = (out[k - 1].1 + out[k].0) / 2.0; out[k - 1].1 = m; out[k].0 = m; }
    out
}

/// Splits text into parts at the given time fractions, at word boundaries (preferring sentence ends).
pub fn split_text(text: &str, cuts: &[f64]) -> Vec<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() < 2 || cuts.is_empty() { return vec![text.trim().to_string()]; }
    let total: usize = words.iter().map(|w| w.chars().count() + 1).sum();
    let mut idx = vec![]; // split before words[i]
    let mut lo = 1;
    for &c in cuts {
        let target = c * total as f64;
        let mut best = (f64::MAX, lo);
        let mut pos = 0usize;
        for (i, w) in words.iter().enumerate() {
            if i >= lo && i < words.len() {
                let prev = words[i - 1];
                let bonus = if prev.ends_with(['.', '?', '!']) { 0.18 } else if prev.ends_with([',', ';', ':']) { 0.06 } else { 0.0 };
                let score = (pos as f64 - target).abs() / total as f64 - bonus;
                if score < best.0 { best = (score, i); }
            }
            pos += w.chars().count() + 1;
        }
        if best.1 >= words.len() || best.1 < lo { break; }
        idx.push(best.1); lo = best.1 + 1;
        if lo >= words.len() { break; }
    }
    let mut parts = vec![]; let mut a = 0;
    for &i in &idx { parts.push(words[a..i].join(" ")); a = i; }
    parts.push(words[a..].join(" "));
    parts
}

/// Gives each transcript line (start, end, text) a speaker key "S1".."Sn" (numbered by first appearance);
/// a line spanning a change of voice is split into one line per speaker.
pub fn assign(lines: &[(f64, f64, String)], turns: &[Turn]) -> Vec<(f64, f64, String, Option<String>)> {
    let mut out: Vec<(f64, f64, String, Option<usize>)> = vec![];
    for (s, e, text) in lines {
        let (s, e) = (*s, e.max(*s + 0.01));
        let p = pieces(s, e, turns);
        if p.is_empty() {
            // no voice found here (laughter, very quiet): nearest turn within 3 s, else previous speaker
            let near = turns.iter().map(|t| (if t.end < s { s - t.end } else if t.start > e { t.start - e } else { 0.0 }, t.speaker))
                .filter(|x| x.0 <= 3.0).min_by(|a, b| a.0.partial_cmp(&b.0).unwrap()).map(|x| x.1);
            out.push((s, e, text.clone(), near.or_else(|| out.last().and_then(|x| x.3))));
            continue;
        }
        if p.len() == 1 { out.push((s, e, text.clone(), Some(p[0].2))); continue; }
        let cuts: Vec<f64> = p[1..].iter().map(|x| (x.0 - s) / (e - s)).collect();
        let parts = split_text(text, &cuts);
        if parts.len() != p.len() {
            // too few words to split: whoever spoke most of it
            let who = p.iter().max_by(|a, b| (a.1 - a.0).partial_cmp(&(b.1 - b.0)).unwrap()).unwrap().2;
            out.push((s, e, text.clone(), Some(who))); continue;
        }
        for (x, t) in p.iter().zip(parts) { out.push((x.0, x.1, t, Some(x.2))); }
    }
    let mut order: Vec<usize> = vec![];
    for x in &out { if let Some(sp) = x.3 { if !order.contains(&sp) { order.push(sp); } } }
    out.into_iter().map(|(s, e, t, sp)| (s, e, t, sp.map(|k| format!("S{}", order.iter().position(|&o| o == k).unwrap() + 1)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(s: f64, e: f64, sp: usize) -> Turn { Turn { start: s, end: e, speaker: sp } }

    #[test]
    fn parse_and_count() {
        let out = "Started\n0.318 -- 6.865 speaker_00\n7.017 -- 10.747 speaker_01\n11.0 -- 200.0 speaker_00\n200.5 -- 201.0 speaker_02\n";
        let turns = parse_output(out);
        assert_eq!(turns.len(), 4); assert_eq!(turns[1], t(7.017, 10.747, 1));
        assert_eq!(significant(&turns), (1, 3)); // the 3.7 s and 0.5 s voices are below the 8 s floor
    }

    #[test]
    fn whole_lines_and_numbering() {
        let turns = vec![t(0.0, 5.0, 3), t(5.2, 9.0, 1), t(9.1, 12.0, 3)];
        let lines = vec![(0.2, 4.8, "Welcome everyone.".to_string()), (5.3, 8.9, "Thanks for having me.".into()), (9.2, 11.5, "Let's begin.".into())];
        let r = assign(&lines, &turns);
        assert_eq!(r.iter().map(|x| x.3.clone().unwrap()).collect::<Vec<_>>(), vec!["S1", "S2", "S1"]);
        assert_eq!(r[1].2, "Thanks for having me.");
    }

    #[test]
    fn splits_line_at_voice_change() {
        let turns = vec![t(0.0, 4.0, 0), t(4.1, 8.0, 1)];
        let lines = vec![(0.0, 8.0, "So that is the plan for Sunday. Sounds good to me, I can help.".to_string())];
        let r = assign(&lines, &turns);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].2, "So that is the plan for Sunday.");
        assert_eq!(r[1].2, "Sounds good to me, I can help.");
        assert_eq!((r[0].3.as_deref(), r[1].3.as_deref()), (Some("S1"), Some("S2")));
        assert!((r[0].1 - r[1].0).abs() < 1e-9 && r[0].0 == 0.0 && r[1].1 == 8.0);
    }

    #[test]
    fn ignores_crosstalk_and_fills_gaps() {
        // a 0.5 s "mm-hm" from someone else inside a long line stays with the main speaker
        let turns = vec![t(0.0, 6.0, 0), t(3.0, 3.5, 1), t(6.0, 10.0, 0)];
        let r = assign(&[(0.0, 10.0, "One long thought about the budget and the retreat.".to_string())], &turns);
        assert_eq!(r.len(), 1); assert_eq!(r[0].3.as_deref(), Some("S1"));
        // a line in silence takes the nearby speaker
        let r = assign(&[(0.0, 2.0, "Hi.".to_string()), (12.0, 13.0, "Okay.".to_string())], &[t(0.0, 2.0, 5), t(13.5, 20.0, 2)]);
        assert_eq!(r[1].3.as_deref(), Some("S2"));
    }

    #[test]
    fn short_line_not_split() {
        let r = assign(&[(0.0, 4.0, "Yes.".to_string())], &[t(0.0, 2.0, 0), t(2.0, 4.0, 1)]);
        assert_eq!(r.len(), 1);
    }
}

/// End-to-end check with the real engine: OMN_TEST_DIAR=<wav> (and <wav minus .wav>.json with
/// [[start, end, "speaker"], …] ground truth). Each true turn is used as a transcript line.
#[cfg(test)]
mod live {
    #[tokio::test]
    #[ignore]
    async fn live_detect() {
        let Ok(wav) = std::env::var("OMN_TEST_DIAR") else { return };
        let people: usize = std::env::var("OMN_TEST_PEOPLE").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let truth: Vec<(f64, f64, String)> = serde_json::from_str(&std::fs::read_to_string(wav.replace(".wav", ".json")).unwrap()).unwrap();
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let t0 = std::time::Instant::now();
        let mut turns = super::detect(std::path::Path::new(&wav), people, &rx, |_| {}).await.unwrap();
        let order = std::env::var("OMN_TEST_ORDER").unwrap_or_else(|_| "refine,join".into());
        let library: Vec<crate::models::Voice> = match std::env::var("OMN_TEST_LIBRARY") {
            Ok(f) => {
                let spec: std::collections::HashMap<String, Vec<(f64, f64)>> = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
                let clips: Vec<(String, f64, f64)> = spec.iter().flat_map(|(n, v)| v.iter().map(move |(a, b)| (n.clone(), *a, *b))).collect();
                let p = crate::voiceprint::prints(std::path::Path::new(&wav), &clips, &rx).await.unwrap();
                p.into_iter().map(|(name, print)| crate::models::Voice { name, print, ..Default::default() }).collect()
            }
            Err(_) => vec![],
        };
        for step in order.split(',') {
            if step == "recognize" && !library.is_empty() {
                let (t, found) = crate::voiceprint::recognize(std::path::Path::new(&wav), turns, &library, &rx).await.unwrap();
                eprintln!("recognized {} voice(s): {:?}", found.len(), found.iter().map(|f| format!("{}={}:{:.2}", f.0, f.1, f.2)).collect::<Vec<_>>());
                turns = t;
            }
            if step == "refine-any" && crate::voiceprint::available() {
                let (r, moved) = crate::voiceprint::refine(std::path::Path::new(&wav), turns, &rx).await.unwrap();
                eprintln!("re-check moved {moved:.0} s"); turns = r;
            }
            if step == "refine" && people > 0 && crate::voiceprint::available() {
                let (r, moved) = crate::voiceprint::refine(std::path::Path::new(&wav), turns, &rx).await.unwrap();
                eprintln!("re-check moved {moved:.0} s"); turns = r;
            }
            if step == "join" && people == 0 && crate::voiceprint::available() {
                let (j, n) = crate::voiceprint::join_same_people(std::path::Path::new(&wav), turns, &rx).await.unwrap();
                eprintln!("joined {n} voice(s) by voice print"); turns = j;
            }
        }
        { let mut v: Vec<usize> = turns.iter().map(|t| t.speaker).collect(); v.sort(); v.dedup();
          let mut talk: Vec<f64> = v.iter().map(|s| turns.iter().filter(|t| t.speaker == *s).map(|t| t.end - t.start).sum()).collect(); talk.sort_by(|a, b| b.partial_cmp(a).unwrap());
          eprintln!("voices in the whole meeting: {} (talk s: {:?})", v.len(), talk.iter().map(|x| x.round() as i64).collect::<Vec<_>>()); }
        let lines: Vec<(f64, f64, String)> = truth.iter().map(|(s, e, _)| (*s, *e, "one two three four five six seven eight".to_string())).collect();
        let got = super::assign(&lines, &turns);
        // best one-to-one mapping by greedy majority over line durations
        let mut m: std::collections::HashMap<(String, String), f64> = Default::default();
        for (s, e, sp) in &truth {
            for g in got.iter().filter(|g| g.0 < *e && g.1 > *s) { *m.entry((sp.clone(), g.3.clone().unwrap_or_default())).or_default() += g.1.min(*e) - g.0.max(*s); }
        }
        let mut pairs: Vec<_> = m.into_iter().collect(); pairs.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        let (mut used_t, mut used_h, mut ok) = (vec![], vec![], 0.0);
        for ((t, h), v) in pairs { if !used_t.contains(&t) && !used_h.contains(&h) { ok += v; used_t.push(t); used_h.push(h); } }
        let total: f64 = truth.iter().map(|x| x.1 - x.0).sum();
        let found: std::collections::HashSet<_> = got.iter().filter_map(|g| g.3.clone()).collect();
        let real: std::collections::HashSet<_> = truth.iter().map(|x| x.2.clone()).collect();
        eprintln!("{wav}: {} speakers found ({} real), {:.1}% of talk time on the right person, {:.0}s", found.len(), real.len(), 100.0 * ok / total, t0.elapsed().as_secs_f64());
    }
}

/// A stretch where only one voice is talking — what the naming step plays, so the user hears one person,
/// not crosstalk.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Sample { pub key: String, pub start: f64, pub end: f64, pub text: String }

/// Stretches of at least `min_len` seconds where exactly one diarized voice is active, trimmed by
/// `margin` on both sides so the edges of the neighbouring voices aren't heard.
pub fn solo_windows(turns: &[Turn], min_len: f64, margin: f64) -> Vec<(f64, f64)> {
    let mut ev: Vec<(f64, i32)> = vec![];
    for t in turns { if t.end > t.start { ev.push((t.start, 1)); ev.push((t.end, -1)); } }
    ev.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
    let mut out = vec![];
    let (mut active, mut since) = (0, 0.0);
    for (t, d) in ev {
        if active == 1 && t > since { let (a, b) = (since + margin, t - margin); if b - a >= min_len { out.push((a, b)); } }
        active += d; since = t;
    }
    out
}

/// Up to `per_voice` clean samples per transcript voice: solo stretches whose transcript lines all belong
/// to that voice, preferring 3–8 s and spread across the meeting. Words are the lines inside the stretch.
pub fn pick_samples(turns: &[Turn], lines: &[(f64, f64, String, Option<String>)], per_voice: usize) -> Vec<Sample> {
    let mut cands: Vec<(String, f64, f64, String, f64)> = vec![];
    for (a, b) in solo_windows(turns, 1.5, 0.25) {
        // the lines mostly inside this stretch
        let inside: Vec<&(f64, f64, String, Option<String>)> = lines.iter()
            .filter(|l| { let o = (l.1.min(b) - l.0.max(a)).max(0.0); o > 0.5 * (l.1 - l.0).max(0.1) }).collect();
        let Some(key) = inside.first().and_then(|l| l.3.clone()) else { continue };
        if inside.iter().any(|l| l.3.as_deref() != Some(key.as_str())) { continue; }
        // play up to 8 s, starting at the first line inside
        let s = inside[0].0.max(a);
        let e = (s + 8.0).min(b);
        // the words heard in the clip: whole lines, and the first part of a line that runs past the end
        let text: Vec<String> = inside.iter().filter(|l| l.0 < e).map(|l| {
            if l.1 <= e + 0.3 { return l.2.clone(); }
            let words: Vec<&str> = l.2.split_whitespace().collect();
            let n = ((e - l.0) / (l.1 - l.0) * words.len() as f64).round().max(1.0) as usize;
            format!("{}…", words[..n.min(words.len())].join(" "))
        }).collect();
        let len = e - s;
        if len < 1.5 || text.is_empty() { continue; }
        let score = if len >= 3.0 { 10.0 + len.min(8.0) } else { len };
        cands.push((key, s, e, text.join(" "), score));
    }
    cands.sort_by(|x, y| y.4.partial_cmp(&x.4).unwrap().then(x.1.partial_cmp(&y.1).unwrap()));
    let mut out: Vec<Sample> = vec![];
    for pass in 0..2 {
        for c in &cands {
            let mine: Vec<&Sample> = out.iter().filter(|s| s.key == c.0).collect();
            if mine.len() >= per_voice || mine.iter().any(|s| s.start == c.1) { continue; }
            // first pass: keep samples at least 30 s apart so they come from different moments
            if pass == 0 && mine.iter().any(|s| (s.start - c.1).abs() < 30.0) { continue; }
            out.push(Sample { key: c.0.clone(), start: c.1, end: c.2, text: c.3.clone() });
        }
    }
    out
}

#[cfg(test)]
mod sample_tests {
    use super::*;
    fn t(s: f64, e: f64, k: usize) -> Turn { Turn { start: s, end: e, speaker: k } }

    #[test]
    fn solo_skips_overlap() {
        // 0–10 A, 6–14 B (overlap 6–10), 20–25 A
        let w = solo_windows(&[t(0.0, 10.0, 0), t(6.0, 14.0, 1), t(20.0, 25.0, 0)], 1.5, 0.25);
        assert_eq!(w, vec![(0.25, 5.75), (10.25, 13.75), (20.25, 24.75)]);
    }

    #[test]
    fn samples_are_single_voice() {
        let turns = [t(0.0, 10.0, 0), t(6.0, 14.0, 1), t(40.0, 46.0, 0), t(50.0, 52.0, 1)];
        let lines = vec![
            (0.3, 5.5, "Welcome, let's start with prayer requests.".to_string(), Some("S1".to_string())),
            (6.0, 10.0, "Can I add one? Sorry, go ahead.".to_string(), Some("S2".to_string())), // crosstalk
            (10.3, 13.7, "My mom is in the hospital this week.".to_string(), Some("S2".to_string())),
            (40.2, 45.8, "Let's pray for her and the whole family.".to_string(), Some("S1".to_string())),
            (50.3, 51.7, "Amen.".to_string(), Some("S2".to_string())),
        ];
        let s = pick_samples(&turns, &lines, 3);
        let s1: Vec<&Sample> = s.iter().filter(|x| x.key == "S1").collect();
        let s2: Vec<&Sample> = s.iter().filter(|x| x.key == "S2").collect();
        assert_eq!(s1.len(), 2);
        assert_eq!(s2.len(), 1, "{s2:?}");                    // the crosstalk line is never a sample
        assert_eq!(s2[0].text, "My mom is in the hospital this week.");
        assert!(s.iter().all(|x| x.end - x.start <= 8.0 && x.end - x.start >= 1.5));
    }
}
