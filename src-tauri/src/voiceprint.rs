//! Voice prints: one averaged speaker embedding per voice, from that voice's clean clips, via the
//! `voiceprint` helper (tools/voiceprint, sherpa-onnx's 3D-Speaker model — the same one the voice
//! clustering uses). Used to join voices that are really one person (the clustering often splits one
//! person into several "speakers" when they move, turn their head or get louder/quieter) and to point
//! out voices that sound alike in the naming step.
//!
//! Measured on test meetings where each turn was captured differently (distance, echo, tone):
//! same-person voice pairs scored 0.90 and 0.92, different people at most 0.79 → voices are joined
//! automatically at ≥ 0.85; 0.70–0.85 is only shown as "sounds similar".
use anyhow::{anyhow, bail, Result};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use tokio::process::Command;

pub const JOIN: f32 = 0.85;
#[allow(dead_code)] // the naming step uses the same value (Detail.tsx)
pub const SIMILAR: f32 = 0.70;

pub fn available() -> bool { crate::engines::engine_path("voiceprint").is_some() && crate::diarize::models_dir().join("embedding.onnx").is_file() }

/// clips: (voice, start, end). Returns one unit-length voice print per voice that had usable audio.
pub async fn prints(wav: &Path, clips: &[(String, f64, f64)], cancel: &tokio::sync::watch::Receiver<bool>) -> Result<HashMap<String, Vec<f32>>> {
    let exe = crate::engines::engine_path("voiceprint").ok_or_else(|| anyhow!("The voice-print helper is missing from the app."))?;
    let list = crate::paths::cache().join(format!("clips-{}.txt", uuid::Uuid::new_v4()));
    std::fs::write(&list, clips.iter().map(|(k, s, e)| format!("{k}\t{s:.3}\t{e:.3}\n")).collect::<String>())?;
    let mut cmd = Command::new(exe);
    cmd.arg(crate::diarize::models_dir().join("embedding.onnx")).arg(wav).arg(&list)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    crate::engines::no_window(&mut cmd);
    let child = cmd.spawn()?;
    let mut cancel = cancel.clone();
    let out = tokio::select! {
        o = child.wait_with_output() => o?,
        _ = cancel.changed() => { let _ = std::fs::remove_file(&list); bail!("cancelled") }
    };
    let _ = std::fs::remove_file(&list);
    if !out.status.success() { bail!("voice prints failed: {}", String::from_utf8_lossy(&out.stderr)); }
    Ok(parse(&String::from_utf8_lossy(&out.stdout)))
}

pub fn parse(out: &str) -> HashMap<String, Vec<f32>> {
    out.lines().filter_map(|l| {
        let (k, v) = l.split_once('\t')?;
        let v: Vec<f32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
        (!v.is_empty()).then(|| (k.to_string(), v))
    }).collect()
}

pub fn cos(a: &[f32], b: &[f32]) -> f32 { a.iter().zip(b).map(|(x, y)| x * y).sum() }

/// Average-linkage joining: repeatedly joins the two most alike groups while they score ≥ `threshold`.
/// Returns voice → the voice it joins (the one heard first/most of each group keeps its id).
pub fn join_groups(prints: &HashMap<String, Vec<f32>>, order: &[String], threshold: f32) -> HashMap<String, String> {
    let mut groups: Vec<Vec<String>> = order.iter().filter(|k| prints.contains_key(*k)).map(|k| vec![k.clone()]).collect();
    loop {
        let mut best: Option<(usize, usize, f32)> = None;
        for i in 0..groups.len() {
            for j in 0..i {
                let mut s = 0.0; let mut n = 0.0;
                for a in &groups[i] { for b in &groups[j] { s += cos(&prints[a], &prints[b]); n += 1.0; } }
                let avg = s / n;
                if avg >= threshold && best.map(|x| avg > x.2).unwrap_or(true) { best = Some((j, i, avg)); }
            }
        }
        let Some((keep, gone, _)) = best else { break };
        let g = groups.remove(gone);
        groups[keep].extend(g);
    }
    let mut map = HashMap::new();
    for g in groups { for k in &g[1..] { map.insert(k.clone(), g[0].clone()); } }
    map
}

/// Clips for each diarized voice: its solo moments (≤ 8 s each, longest first, up to 60 s); a voice
/// that never talks alone gets its longest turns instead (up to 30 s).
pub fn clips_for(turns: &[crate::diarize::Turn]) -> Vec<(String, f64, f64)> {
    let solo = crate::diarize::solo_windows(turns, 1.5, 0.25);
    let mut out = vec![];
    let mut speakers: Vec<usize> = turns.iter().map(|t| t.speaker).collect(); speakers.sort(); speakers.dedup();
    for sp in speakers {
        let key = format!("{sp}");
        // solo windows belonging to this speaker
        let mut mine: Vec<(f64, f64)> = solo.iter().filter(|(a, b)| turns.iter().any(|t| t.speaker == sp && t.start <= *a && t.end >= *b)).cloned().collect();
        let mut limit = 60.0;
        if mine.is_empty() { mine = turns.iter().filter(|t| t.speaker == sp && t.end - t.start >= 1.5).map(|t| (t.start, t.end)).collect(); limit = 30.0; }
        mine.sort_by(|x, y| (y.1 - y.0).partial_cmp(&(x.1 - x.0)).unwrap());
        let mut total = 0.0;
        for (a, b) in mine {
            if total >= limit { break; }
            let e = b.min(a + 8.0);
            out.push((key.clone(), a, e)); total += e - a;
        }
    }
    out
}

/// 1.5-s windows (0.75-s hop) over all speech the diarizer found.
pub fn windows(turns: &[crate::diarize::Turn]) -> Vec<(f64, f64)> {
    let mut iv: Vec<(f64, f64)> = turns.iter().filter(|t| t.end > t.start).map(|t| (t.start, t.end)).collect();
    iv.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let mut merged: Vec<(f64, f64)> = vec![];
    for (a, b) in iv {
        match merged.last_mut() { Some(m) if a <= m.1 => m.1 = m.1.max(b), _ => merged.push((a, b)) }
    }
    let (w, h) = (1.5, 0.75);
    let mut out: Vec<(f64, f64)> = vec![];
    for (a, b) in merged {
        let mut t = a;
        while t + w <= b + 0.01 { out.push((t, t + w)); t += h; }
        if b - a >= 0.8 && out.last().map(|l| l.1 < b - 0.3).unwrap_or(true) { out.push(((b - w).max(a), b)); }
    }
    out
}

/// Re-checks who is talking in every short window and fixes the voice clustering's mistakes: starting
/// from the diarizer's voices, each window moves to the voice it sounds most like (k-means on voice
/// prints, cosine), then every turn takes the voice most of its windows have. The diarizer's clustering
/// is fragile on room recordings (a 10 % volume change flipped one person into two halves on a user's
/// meeting); this step fixed that case and raised accuracy on the test meetings (see PROGRESS).
pub fn refine_turns(turns: &[crate::diarize::Turn], wins: &[(f64, f64)], embs: &[Option<Vec<f32>>]) -> Vec<crate::diarize::Turn> {
    let mut ks: Vec<usize> = turns.iter().map(|t| t.speaker).collect(); ks.sort(); ks.dedup();
    let k = ks.len();
    if k < 2 { return turns.to_vec(); }
    let idx: Vec<usize> = (0..wins.len()).filter(|&i| embs.get(i).map(|e| e.is_some()).unwrap_or(false)).collect();
    if idx.len() < 2 * k { return turns.to_vec(); }
    let dim = embs[idx[0]].as_ref().unwrap().len();
    // start: the voice that overlaps each window most
    let mut lab: Vec<usize> = idx.iter().map(|&i| {
        let (a, b) = wins[i];
        let mut ov = vec![0.0; k];
        for t in turns { let o = b.min(t.end) - a.max(t.start); if o > 0.0 { ov[ks.iter().position(|&s| s == t.speaker).unwrap()] += o; } }
        (0..k).max_by(|&x, &y| ov[x].partial_cmp(&ov[y]).unwrap()).unwrap()
    }).collect();
    for _ in 0..15 {
        let mut c = vec![vec![0f32; dim]; k];
        for (j, &i) in idx.iter().enumerate() { for (d, v) in embs[i].as_ref().unwrap().iter().enumerate() { c[lab[j]][d] += v; } }
        for v in c.iter_mut() { let n = v.iter().map(|x| x * x).sum::<f32>().sqrt(); if n > 1e-9 { v.iter_mut().for_each(|x| *x /= n); } }
        let new: Vec<usize> = idx.iter().map(|&i| {
            let e = embs[i].as_ref().unwrap();
            (0..k).max_by(|&x, &y| cos(e, &c[x]).partial_cmp(&cos(e, &c[y])).unwrap()).unwrap()
        }).collect();
        if new == lab { break; }
        lab = new;
    }
    turns.iter().map(|t| {
        let mut votes = vec![0.0; k];
        for (j, &i) in idx.iter().enumerate() { let (a, b) = wins[i]; let o = b.min(t.end) - a.max(t.start); if o > 0.0 { votes[lab[j]] += o; } }
        let best = (0..k).max_by(|&x, &y| votes[x].partial_cmp(&votes[y]).unwrap()).unwrap();
        let mut t = t.clone();
        if votes[best] > 0.0 { t.speaker = ks[best]; }
        t
    }).collect()
}

/// Runs `refine_turns` with voice prints from the helper. Returns the turns and how much talk time changed voice.
pub async fn refine(wav: &Path, turns: Vec<crate::diarize::Turn>, cancel: &tokio::sync::watch::Receiver<bool>) -> Result<(Vec<crate::diarize::Turn>, f64)> {
    let wins = windows(&turns);
    let clips: Vec<(String, f64, f64)> = wins.iter().enumerate().map(|(i, (a, b))| (format!("w{i}"), *a, *b)).collect();
    let p = prints(wav, &clips, cancel).await?;
    let embs: Vec<Option<Vec<f32>>> = (0..wins.len()).map(|i| p.get(&format!("w{i}")).cloned()).collect();
    let out = refine_turns(&turns, &wins, &embs);
    let moved = turns.iter().zip(&out).filter(|(a, b)| a.speaker != b.speaker).map(|(a, _)| a.end - a.start).sum();
    Ok((out, moved))
}

/// Joins diarized voices that are the same person. Returns the turns with speakers remapped, and how many joined.
pub async fn join_same_people(wav: &Path, turns: Vec<crate::diarize::Turn>, cancel: &tokio::sync::watch::Receiver<bool>) -> Result<(Vec<crate::diarize::Turn>, usize)> {
    let clips = clips_for(&turns);
    let p = prints(wav, &clips, cancel).await?;
    // order: most talk first, so the main voice of a group keeps its id
    let mut talk: HashMap<usize, f64> = HashMap::new();
    for t in &turns { *talk.entry(t.speaker).or_default() += t.end - t.start; }
    let mut order: Vec<usize> = talk.keys().cloned().collect();
    order.sort_by(|a, b| talk[b].partial_cmp(&talk[a]).unwrap());
    let order: Vec<String> = order.iter().map(|s| s.to_string()).collect();
    let map = join_groups(&p, &order, JOIN);
    let n = map.len();
    let turns = turns.into_iter().map(|mut t| {
        if let Some(to) = map.get(&t.speaker.to_string()) { t.speaker = to.parse().unwrap_or(t.speaker); }
        t
    }).collect();
    Ok((turns, n))
}

pub fn to_text(p: &[f32]) -> String { p.iter().map(|x| format!("{x:.5}")).collect::<Vec<_>>().join(",") }
pub fn from_text(s: &str) -> Vec<f32> { s.split(',').filter_map(|x| x.trim().parse().ok()).collect() }

/// A voice matches a library person when it is clearly closer to them than to anyone else: score ≥ MATCH and
/// at least MARGIN ahead of the next person (with one person in the library, ≥ MATCH_ALONE).
/// Measured on a user's 20-min room recording split into 22 voices: with these rules 21 of 22 voices were
/// matched to the right person and none to the wrong one (the 22nd, 4 s long, stayed separate).
pub const MATCH: f32 = 0.50;
pub const MARGIN: f32 = 0.12;
pub const MATCH_ALONE: f32 = 0.62;
pub fn match_library(p: &[f32], lib: &[crate::models::Voice]) -> Option<(String, f32)> {
    let mut s: Vec<(f32, &str)> = lib.iter().filter(|v| v.print.len() == p.len()).map(|v| (cos(p, &v.print), v.name.as_str())).collect();
    s.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let best = s.first()?;
    let ok = match s.get(1) { Some(second) => best.0 >= MATCH && best.0 - second.0 >= MARGIN, None => best.0 >= MATCH_ALONE };
    ok.then(|| (best.1.to_string(), best.0))
}

/// Recognizes people from the voice library among the diarized voices and joins every voice that is the
/// same known person (the clustering often splits one person into many fragments). Returns the turns
/// and (voice → name, score) for the voices that were recognized.
pub async fn recognize(wav: &Path, turns: Vec<crate::diarize::Turn>, lib: &[crate::models::Voice], cancel: &tokio::sync::watch::Receiver<bool>)
    -> Result<(Vec<crate::diarize::Turn>, Vec<(usize, String, f32)>)> {
    if lib.is_empty() { return Ok((turns, vec![])); }
    let clips = clips_for(&turns);
    let mut secs: HashMap<String, f64> = HashMap::new();
    for (k, a, b) in &clips { *secs.entry(k.clone()).or_default() += b - a; }
    let p = prints(wav, &clips, cancel).await?;
    let mut talk: HashMap<usize, f64> = HashMap::new();
    for t in &turns { *talk.entry(t.speaker).or_default() += t.end - t.start; }
    let mut found: Vec<(usize, String, f32)> = vec![];
    for (k, v) in &p {
        if secs.get(k).copied().unwrap_or(0.0) < 3.0 { continue; }   // too little clean audio to be sure
        if let (Ok(sp), Some((name, score))) = (k.parse::<usize>(), match_library(v, lib)) { found.push((sp, name, score)); }
    }
    // every voice of one person → the one with the most talk
    let mut into: HashMap<usize, usize> = HashMap::new();
    for (sp, name, _) in &found {
        let main = found.iter().filter(|x| &x.1 == name).max_by(|a, b| talk[&a.0].partial_cmp(&talk[&b.0]).unwrap()).map(|x| x.0).unwrap_or(*sp);
        if main != *sp { into.insert(*sp, main); }
    }
    let turns = turns.into_iter().map(|mut t| { if let Some(m) = into.get(&t.speaker) { t.speaker = *m; } t }).collect();
    Ok((turns, found))
}

/// Voice prints of the final voices (S1, S2…) from their clean clips, with seconds of audio used.
pub async fn key_prints(wav: &Path, samples: &[crate::diarize::Sample], cancel: &tokio::sync::watch::Receiver<bool>) -> Result<Vec<(String, Vec<f32>, f64)>> {
    let clips: Vec<(String, f64, f64)> = samples.iter().map(|s| (s.key.clone(), s.start, s.end)).collect();
    if clips.is_empty() { return Ok(vec![]); }
    let mut secs: HashMap<String, f64> = HashMap::new();
    for (k, a, b) in &clips { *secs.entry(k.clone()).or_default() += b - a; }
    let p = prints(wav, &clips, cancel).await?;
    let mut out: Vec<(String, Vec<f32>, f64)> = p.into_iter().map(|(k, v)| { let s = secs.get(&k).copied().unwrap_or(0.0); (k, v, s) }).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}
/// Similarity of every pair of voices (best first).
pub fn pairs(prints: &[(String, Vec<f32>, f64)]) -> Vec<(String, String, f32)> {
    let mut out = vec![];
    for i in 0..prints.len() { for j in 0..i { out.push((prints[i].0.clone(), prints[j].0.clone(), cos(&prints[i].1, &prints[j].1))); } }
    out.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap());
    out
}

/// The voice print of each named person in a meeting, combining the voices the user joined into them
/// ("Same person as…"), weighted by seconds of audio. Default names ("Speaker 2", "Me") are skipped.
pub fn named_prints(prints: &HashMap<String, (Vec<f32>, f64)>, names: &HashMap<String, String>, merges: &HashMap<String, String>) -> Vec<(String, Vec<f32>, f64)> {
    let root = |k: &String| { let mut r = k.clone(); for _ in 0..10 { match merges.get(&r) { Some(n) if n != &r => r = n.clone(), _ => break } } r };
    let mut acc: HashMap<String, (Vec<f32>, f64)> = HashMap::new();
    for (k, (p, s)) in prints {
        if *s <= 0.0 || p.is_empty() { continue; }
        let e = acc.entry(root(k)).or_insert_with(|| (vec![0.0; p.len()], 0.0));
        if e.0.len() != p.len() { continue; }
        for (a, b) in e.0.iter_mut().zip(p) { *a += b * *s as f32; }
        e.1 += s;
    }
    let generic = regex::Regex::new(r"(?i)^(speaker \d+|me|remote participants|unknown|\?+)$").unwrap();
    let mut out = vec![];
    for (k, (mut p, s)) in acc {
        let Some(name) = names.get(&k).map(|n| n.trim().to_string()).filter(|n| !n.is_empty() && !generic.is_match(n)) else { continue };
        let l = p.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9); p.iter_mut().for_each(|x| *x /= l);
        if s >= 6.0 { out.push((name, p, s)); }   // too little clean audio teaches the library nothing reliable
    }
    out
}

/// Recognized people for the naming step: (voice key, name, score), at most one voice per name (the best
/// match); other voices matching the same person come back with "=key" as their name ("same person as").
pub fn recognized(prints: &HashMap<String, (Vec<f32>, f64)>, lib: &[crate::models::Voice]) -> Vec<(String, String, f32)> {
    let mut m: Vec<(String, String, f32)> = prints.iter().filter(|(_, (_, s))| *s >= 3.0)
        .filter_map(|(k, (p, _))| match_library(p, lib).map(|(n, sc)| (k.clone(), n, sc))).collect();
    m.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap());
    let mut out: Vec<(String, String, f32)> = vec![];
    for (k, n, sc) in m {
        match out.iter().find(|o| o.1 == n) { Some(first) => { let f = first.0.clone(); out.push((k, format!("={f}"), sc)) } None => out.push((k, n, sc)) }
    }
    out
}

/// Similarity of every pair of final voices, from their naming-step clips (best first). The naming step
/// pre-joins pairs ≥ JOIN, hints "sounds similar" from SIMILAR, and offers brief voices their closest match.
pub async fn similar_pairs(wav: &Path, samples: &[crate::diarize::Sample], cancel: &tokio::sync::watch::Receiver<bool>) -> Result<Vec<(String, String, f32)>> {
    let clips: Vec<(String, f64, f64)> = samples.iter().map(|s| (s.key.clone(), s.start, s.end)).collect();
    if clips.is_empty() { return Ok(vec![]); }
    let p = prints(wav, &clips, cancel).await?;
    let mut keys: Vec<&String> = p.keys().collect(); keys.sort();
    let mut out = vec![];
    for i in 0..keys.len() { for j in 0..i {
        out.push((keys[i].clone(), keys[j].clone(), cos(&p[keys[i]], &p[keys[j]])));
    } }
    out.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn joins_only_alike_voices() {
        let mut p = HashMap::new();
        let n = |v: Vec<f32>| { let l = v.iter().map(|x| x * x).sum::<f32>().sqrt(); v.into_iter().map(|x| x / l).collect::<Vec<f32>>() };
        p.insert("0".to_string(), n(vec![1.0, 0.0, 0.0]));
        p.insert("1".to_string(), n(vec![0.0, 1.0, 0.0]));
        p.insert("2".to_string(), n(vec![0.95, 0.1, 0.05]));  // same person as 0 (cos ≈ 0.99)
        p.insert("3".to_string(), n(vec![0.6, 0.6, 0.5]));    // in between: cos ≈ 0.6 with both → stays separate
        let map = join_groups(&p, &["0".into(), "1".into(), "2".into(), "3".into()], JOIN);
        assert_eq!(map.len(), 1); assert_eq!(map["2"], "0");
        assert_eq!(parse("S1\t0.6,0.8\nS2\t1,0\n")["S1"], vec![0.6, 0.8]);
    }
    #[test]
    fn library_matching_needs_a_clear_winner() {
        let v = |name: &str, p: Vec<f32>| crate::models::Voice { name: name.into(), print: p, ..Default::default() };
        let lib = vec![v("Kyle", vec![1.0, 0.0, 0.0]), v("Kristin", vec![0.0, 1.0, 0.0])];
        let n = |p: Vec<f32>| { let l = p.iter().map(|x| x * x).sum::<f32>().sqrt(); p.into_iter().map(|x| x / l).collect::<Vec<f32>>() };
        assert_eq!(match_library(&n(vec![0.9, 0.2, 0.3]), &lib).map(|x| x.0), Some("Kyle".into()));
        assert_eq!(match_library(&n(vec![0.6, 0.55, 0.5]), &lib), None);           // too close to call
        assert_eq!(match_library(&n(vec![0.3, 0.1, 0.9]), &lib), None);            // nobody we know
        assert_eq!(match_library(&n(vec![0.9, 0.2, 0.3]), &lib[..1]).map(|x| x.0), Some("Kyle".into()));
        assert_eq!(from_text(&to_text(&[0.5, -0.25])), vec![0.5, -0.25]);
    }
    #[test]
    fn named_prints_join_merges_and_skip_default_names() {
        let mut prints = HashMap::new();
        prints.insert("S1".to_string(), (vec![1.0f32, 0.0], 10.0));
        prints.insert("S2".to_string(), (vec![0.0f32, 1.0], 10.0));
        prints.insert("S3".to_string(), (vec![1.0f32, 0.2], 10.0));
        prints.insert("S4".to_string(), (vec![0.5f32, 0.5], 10.0));
        let names: HashMap<String, String> = [("S1", "Kyle Gibson"), ("S2", "Speaker 2"), ("S4", "Kristin")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let merges: HashMap<String, String> = [("S3".to_string(), "S1".to_string())].into_iter().collect();
        let mut got = named_prints(&prints, &names, &merges);
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), vec!["Kristin", "Kyle Gibson"]);
        assert_eq!(got[1].2, 20.0);   // S3 was joined into Kyle
        let lib = vec![crate::models::Voice { name: "Kyle Gibson".into(), print: got[1].1.clone(), ..Default::default() },
                       crate::models::Voice { name: "Kristin".into(), print: got[0].1.clone(), ..Default::default() }];
        let r = recognized(&prints, &lib);
        assert!(r.iter().any(|x| x.0 == "S1" && x.1 == "Kyle Gibson") || r.iter().any(|x| x.0 == "S3" && x.1 == "Kyle Gibson"));
        assert!(r.iter().any(|x| x.1.starts_with('=')));   // the other Kyle voice → same person as
    }
    #[test]
    fn refine_moves_misplaced_turns() {
        use crate::diarize::Turn;
        // voice A = [1,0], voice B = [0,1]. The diarizer put A's turn at 10–14 s into voice 1 (with B).
        let turns = vec![Turn { start: 0.0, end: 4.0, speaker: 0 }, Turn { start: 5.0, end: 9.0, speaker: 1 },
                         Turn { start: 10.0, end: 14.0, speaker: 1 }, Turn { start: 15.0, end: 19.0, speaker: 0 },
                         Turn { start: 20.0, end: 24.0, speaker: 1 }];
        let wins = windows(&turns);
        let voice_a = |t: f64| (0.0..4.0).contains(&t) || (10.0..14.0).contains(&t) || (15.0..19.0).contains(&t);
        let embs: Vec<Option<Vec<f32>>> = wins.iter().map(|(a, _)| Some(if voice_a(*a + 0.1) { vec![1.0, 0.05] } else { vec![0.05, 1.0] })).collect();
        let out = refine_turns(&turns, &wins, &embs);
        assert_eq!(out.iter().map(|t| t.speaker).collect::<Vec<_>>(), vec![0, 1, 0, 0, 1]);
    }
}
