//! Second look at decisions and action items. The first pass reads the whole transcript at once and
//! small models then mix things up: a date said about one task lands on another, the person asking is
//! made the owner, an idea becomes a "decision", a priority appears that nobody said. Here every item is
//! re-read next to the part of the transcript it came from (found by its quoted evidence), the model
//! corrects or drops it, and simple checks make sure a due date or priority was actually said there.
use crate::ai::{fill, schema, Line};
use crate::models::Notes;
use regex::Regex;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

/// What the user told the app about their team and this meeting, as a prompt block ("" when nothing).
pub fn background(team: &str, meeting: &str) -> String {
    let mut s = String::new();
    let team = team.trim();
    let meeting = meeting.trim();
    if !team.is_empty() { s += &format!("ABOUT THE TEAM (from the user — use it to understand names, roles and terms):\n{}\n", team.chars().take(2500).collect::<String>()); }
    if !meeting.is_empty() { s += &format!("ABOUT THIS MEETING (from the user):\n{}\n", meeting.chars().take(1200).collect::<String>()); }
    s
}

/// Names and terms for the speech recognizer's prompt (so "Velasic" or "YouVersion" come out spelled right).
pub fn vocabulary(team: &str, known_names: &[String]) -> String {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"\b(?:[A-Z][a-zA-Z'’]+(?:[ -][A-Z][a-zA-Z'’]+)*|[a-z]+[A-Z][A-Za-z]*|[A-Za-z]+-[A-Za-z]+(?:-[A-Za-z]+)*)\b").unwrap());
    let skip: HashSet<&str> = ["The", "A", "An", "And", "Or", "Our", "We", "He", "She", "They", "It", "Is", "In", "On", "For", "Of", "To", "With", "At", "This", "That", "I"].into_iter().collect();
    let mut seen: Vec<String> = vec![];
    for n in known_names.iter().map(|s| s.trim().to_string()).chain(rx.find_iter(team).map(|m| m.as_str().to_string())) {
        if n.len() < 3 || skip.contains(n.as_str()) || seen.iter().any(|s| s.eq_ignore_ascii_case(&n)) { continue; }
        seen.push(n);
    }
    let mut out = String::new();
    for n in seen { if out.len() + n.len() + 2 > 220 { break; } if !out.is_empty() { out += ", "; } out += &n; }
    out
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| w.len() > 1).map(String::from).collect()
}

fn parse_stamp(t: &str) -> Option<f64> {
    let p: Vec<f64> = t.trim_matches(|c| c == '[' || c == ']').split(':').filter_map(|x| x.trim().parse().ok()).collect();
    match p.len() { 3 => Some(p[0] * 3600.0 + p[1] * 60.0 + p[2]), 2 => Some(p[0] * 60.0 + p[1]), _ => None }
}

/// The transcript line where `evidence` was said (best word overlap over a 3-line window), else the
/// line at `timestamp`.
pub fn locate(lines: &[Line], evidence: &str, timestamp: Option<&str>) -> Option<usize> {
    let ev: HashSet<String> = words(evidence).into_iter().collect();
    if ev.len() >= 3 {
        let mut best = (0.0, 0usize);
        for i in 0..lines.len() {
            let lo = i.saturating_sub(1); let hi = (i + 2).min(lines.len());
            let w: HashSet<String> = lines[lo..hi].iter().flat_map(|l| words(&l.text)).collect();
            let own: HashSet<String> = words(&lines[i].text).into_iter().collect();
            // the window's match, ties going to the line that holds most of it
            let score = ev.intersection(&w).count() as f64 / ev.len() as f64 + 0.01 * ev.intersection(&own).count() as f64 / ev.len() as f64;
            if score > best.0 + 1e-9 { best = (score, i); }
        }
        if best.0 >= 0.6 { return Some(best.1); }
    }
    let t = parse_stamp(timestamp?)?;
    lines.iter().enumerate().min_by(|a, b| (a.1.start - t).abs().partial_cmp(&(b.1.start - t).abs()).unwrap()).map(|(i, _)| i)
}

/// Lines within `secs` seconds of line `i` (at least 3 before and after).
pub fn excerpt(lines: &[Line], i: usize, secs: f64) -> Vec<Line> {
    let t = lines[i].start;
    let mut lo = i; while lo > 0 && (t - lines[lo - 1].start <= secs || i - (lo - 1) <= 3) { lo -= 1; }
    let mut hi = i + 1; while hi < lines.len() && (lines[hi].start - t <= secs || hi - i <= 3) { hi += 1; }
    lines[lo..hi].to_vec()
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
/// The parts of a due date that must have been said: numbers, month and weekday names, relative words.
fn date_tokens(due: &str) -> Vec<String> {
    let mut out = vec![];
    for w in words(due) {
        let num: String = w.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !num.is_empty() { out.push(num.trim_start_matches('0').to_string()); continue; }
        if let Some(m) = MONTHS.iter().find(|m| w.starts_with(*m)) { out.push(m.to_string()); continue; }
        if let Some(d) = DAYS.iter().find(|d| w.starts_with(*d)) { out.push(d.to_string()); continue; }
        if ["tomorrow", "tonight", "today", "week", "month", "weekend", "christmas", "easter", "eod", "eow", "eom"].contains(&w.as_str()) { out.push(w); }
    }
    out
}
/// True when every date part of `due` appears in the excerpt (or `due` has none, e.g. "soon").
pub fn due_supported(due: &str, text: &str) -> bool {
    let need = date_tokens(due);
    if need.is_empty() { return true; }
    let have: HashSet<String> = date_tokens(text).into_iter().collect();
    need.iter().all(|t| have.contains(t))
}
/// Someone said it was urgent or important.
pub fn urgency_said(text: &str) -> bool {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| Regex::new(r"(?i)\b(urgent|asap|as soon as possible|right away|priority|important|critical|crucial|top of the list|first thing|can't wait|cannot wait|deadline|must|huge help)\b").unwrap()).is_match(text)
}
/// The owner is someone in the excerpt: they spoke there or were named there.
pub fn owner_present(owner: &str, ex: &[Line]) -> bool {
    let first = owner.split_whitespace().next().unwrap_or("").to_lowercase();
    if first.len() < 2 { return false; }
    ex.iter().any(|l| l.speaker.as_deref().map(|s| s.to_lowercase().split_whitespace().next() == Some(first.as_str())).unwrap_or(false)
        || words(&l.text).iter().any(|w| *w == first))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Verdict { id: String, keep: bool, text: String, owner: Option<String>, due: Option<String>, priority: Option<String> }
#[derive(Deserialize, Default)]
#[serde(default)]
struct Verdicts { items: Vec<Verdict> }

/// Re-checks decisions and action items against their part of the transcript. Never fails: if the model
/// can't be asked, only the simple checks run.
pub async fn review(model: &Path, notes: &mut Notes, lines: &[Line], background: &str, budget_tokens: usize) {
    if lines.is_empty() { return; }
    // (id, excerpt) for every item
    let mut items: Vec<(String, String, Vec<Line>)> = vec![];
    for (i, a) in notes.action_items.iter().enumerate() {
        if let Some(at) = locate(lines, if a.evidence.is_empty() { &a.task } else { &a.evidence }, a.timestamp.as_deref()) {
            let desc = format!("ACTION ITEM: {} | owner: {} | due: {} | priority: {}", a.task, a.owner.as_deref().unwrap_or("null"), a.due.as_deref().unwrap_or("null"), a.priority.as_deref().unwrap_or("null"));
            items.push((format!("A{i}"), desc, excerpt(lines, at, 60.0)));
        }
    }
    for (i, d) in notes.decisions.iter().enumerate() {
        if let Some(at) = locate(lines, if d.evidence.is_empty() { &d.decision } else { &d.evidence }, d.timestamp.as_deref()) {
            items.push((format!("D{i}"), format!("DECISION: {}", d.decision), excerpt(lines, at, 60.0)));
        }
    }
    // ask the model, a few items at a time
    let mut verdicts: Vec<Verdict> = vec![];
    let mut batch: Vec<&(String, String, Vec<Line>)> = vec![];
    let mut used = 0usize;
    let flush = |batch: &Vec<&(String, String, Vec<Line>)>| -> String {
        batch.iter().map(|(id, desc, ex)| format!("[id {id}] {desc}\nTRANSCRIPT EXCERPT:\n{}\n", crate::ai::render(ex))).collect::<Vec<_>>().join("\n")
    };
    let mut batches: Vec<String> = vec![];
    for it in &items {
        let t = crate::ai::est(&crate::ai::render(&it.2)) + 60;
        if !batch.is_empty() && (used + t > budget_tokens || batch.len() >= 6) { batches.push(flush(&batch)); batch.clear(); used = 0; }
        batch.push(it); used += t;
    }
    if !batch.is_empty() { batches.push(flush(&batch)); }
    for b in batches {
        let p = fill("review.txt", &[("CONTEXT", background), ("ITEMS", &b)]);
        match crate::engines::complete(model, &[("system".into(), crate::ai::system()), ("user".into(), p)], 1500, 0.1, schema("review").as_ref()).await {
            Ok(out) => match serde_json::from_str::<Verdicts>(&crate::ai::extract_json(&out)) {
                Ok(v) => verdicts.extend(v.items),
                Err(e) => crate::paths::log(&format!("review: unreadable answer ({e})")),
            },
            Err(e) => crate::paths::log(&format!("review: model call failed ({e:#})")),
        }
    }
    let clean = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && !["null", "none", "n/a", "not specified", "unknown"].contains(&s.to_lowercase().as_str()));
    let mut drop_a = HashSet::new();
    let mut drop_d = HashSet::new();
    for v in verdicts {
        let Some(kind) = v.id.chars().next() else { continue };
        let Ok(i) = v.id[1..].parse::<usize>() else { continue };
        match kind {
            'A' if i < notes.action_items.len() => {
                if !v.keep { drop_a.insert(i); continue; }
                let a = &mut notes.action_items[i];
                if !v.text.trim().is_empty() { a.task = v.text.trim().to_string(); }
                a.owner = clean(v.owner); a.due = clean(v.due); a.priority = clean(v.priority).filter(|p| ["high", "medium", "low"].contains(&p.as_str()));
            }
            'D' if i < notes.decisions.len() => {
                if !v.keep { drop_d.insert(i); continue; }
                if !v.text.trim().is_empty() { notes.decisions[i].decision = v.text.trim().to_string(); }
            }
            _ => {}
        }
    }
    // simple checks: a due date, priority or owner must be in the item's own part of the transcript
    for (id, _, ex) in &items {
        if !id.starts_with('A') { continue; }
        let Ok(i) = id[1..].parse::<usize>() else { continue };
        if drop_a.contains(&i) { continue; }
        let text = crate::ai::render(ex);
        let a = &mut notes.action_items[i];
        if a.due.as_deref().map(|d| !due_supported(d, &text)).unwrap_or(false) { a.due = None; }
        if a.priority.is_some() && !urgency_said(&text) { a.priority = None; }
        if a.owner.as_deref().map(|o| !owner_present(o, ex)).unwrap_or(false) { a.owner = None; }
    }
    let n = (drop_a.len(), drop_d.len());
    notes.action_items = notes.action_items.iter().enumerate().filter(|(i, _)| !drop_a.contains(i)).map(|(_, a)| a.clone()).collect();
    notes.decisions = notes.decisions.iter().enumerate().filter(|(i, _)| !drop_d.contains(i)).map(|(_, d)| d.clone()).collect();
    if n != (0, 0) { crate::paths::log(&format!("review: dropped {} task(s) and {} decision(s) not supported by the transcript", n.0, n.1)); }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn l(t: f64, who: &str, s: &str) -> Line { Line { start: t, end: t + 3.0, speaker: Some(who.into()), text: s.into() } }
    #[test]
    fn checks_dates_owners_and_priority() {
        assert!(due_supported("by December 21st", "if it could be done before the 21st of December"));
        assert!(!due_supported("by December 21st", "we'll collaborate on that next week"));
        assert!(due_supported("next week", "maybe next week"));
        assert!(due_supported("soon", "anything"));
        assert!(!urgency_said("I can work on the look of it if you want to work on the structure"));
        assert!(urgency_said("that would be a huge help"));
        let ex = vec![l(0.0, "Kyle Gibson", "Chris, could you make a production package?"), l(4.0, "Christopher Stephens", "Sure.")];
        assert!(owner_present("Christopher Stephens", &ex));
        assert!(owner_present("Chris", &ex));
        assert!(!owner_present("Allison Boyne", &ex));
    }
    #[test]
    fn finds_the_evidence_line() {
        let ls: Vec<Line> = (0..40).map(|i| l(i as f64 * 10.0, "A", &format!("filler words number {i}"))).chain([
            l(400.0, "Kyle Gibson", "and that won't have to be done until, if it could be done before the 21st, that would be awesome")]).collect();
        assert_eq!(locate(&ls, "if it could be done before the 21st", None), Some(40));
        assert_eq!(locate(&ls, "zzz", Some("00:01:40")), Some(10));
        let ex = excerpt(&ls, 40, 60.0);
        assert!(ex.len() >= 4 && ex.last().unwrap().start == 400.0);
    }
    #[test]
    fn vocabulary_from_team_text() {
        let v = vocabulary("Kyle Gibson – communications director. Chris Velasic is the worship pastor. We post on YouVersion; triple-wide = 3-screen video.", &["Kristin Kaylor".into()]);
        assert!(v.contains("Kristin Kaylor") && v.contains("Kyle Gibson") && v.contains("Chris Velasic") && v.contains("YouVersion") && v.contains("triple-wide"), "{v}");
        assert!(!v.contains("We,"));
    }
}
