//! Speaker names from self-introductions. When people say who they are ("Hi, I'm Sarah",
//! "My name is Pastor Dave", "Mike here", "This is Ola speaking"), the voice that said it gets
//! that name as a suggestion in the naming step — with the quote, so the user can check it.
//! Only statements about the speaker themself count: "this is Sarah" said in the middle of a
//! turn usually introduces someone else, so it is only trusted at the very start of a turn.
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion { pub key: String, pub name: String, pub quote: String, pub time: f64, pub score: f64 }

#[derive(Serialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Suggestions {
    /// best name per voice
    pub names: Vec<Suggestion>,
    /// (from, into): two voices that introduced themselves with the same name — probably one person
    pub same_person: Vec<(String, String)>,
}

const TITLES: &[&str] = &["Pastor", "Dr", "Dr.", "Doctor", "Mr", "Mr.", "Mrs", "Mrs.", "Ms", "Ms.", "Miss", "Brother", "Sister", "Elder",
    "Deacon", "Rev", "Rev.", "Reverend", "Father", "Professor", "Coach", "Bishop", "Minister", "Officer", "Captain"];
/// Capitalized words that follow "I'm" without being names.
const NOT_NAMES: &[&str] = &["I", "Not", "So", "Just", "Here", "There", "Glad", "Sorry", "Really", "Very", "Pretty", "Going", "Gonna", "Good",
    "Fine", "Sure", "Okay", "OK", "Ok", "Happy", "Thankful", "Grateful", "Ready", "Done", "Back", "Still", "Also", "Actually", "Kind", "Curious",
    "Wondering", "Thinking", "Looking", "Trying", "In", "On", "At", "The", "A", "An", "With", "From", "Always", "Never", "Excited", "Tired",
    "Late", "Speaking", "Sure", "Excited", "Blessed", "Honored", "Honestly", "Like", "Well", "Yes", "Yeah", "No", "And", "But", "Oh", "Um",
    "Uh", "Hello", "Hi", "Hey", "Thanks", "Thank", "God", "Lord", "Jesus", "Christ", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday",
    "Saturday", "Sunday", "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December", "English", "American", "Christian", "Speaker", "Everyone", "Everybody", "Today", "Tonight", "Now", "Then", "This", "That",
    "It", "We", "You", "He", "She", "They", "Our", "My", "Your", "One", "Two", "Three", "Leading", "Sharing", "Calling", "Joining", "New",
    "Old", "Responsible", "Available", "Able", "Interested", "Worried", "Concerned", "Afraid", "Confident", "Certain", "Convinced"];

static NAME: &str = r"((?:(?:Pastor|Dr\.?|Doctor|Mr\.?|Mrs\.?|Ms\.?|Miss|Brother|Sister|Elder|Deacon|Rev\.?|Reverend|Father|Professor|Coach|Bishop|Minister|Officer|Captain)\s+)?[A-Z][a-zA-Z'’\-]+(?:\s+[A-Z][a-zA-Z'’\-]+)?)";
/// (pattern, weight, only at the start of a turn)
static PATTERNS: Lazy<Vec<(Regex, f64, bool)>> = Lazy::new(|| vec![
    (Regex::new(&format!(r"\b[Mm]y name(?:'s| is)\s+{NAME}")).unwrap(), 3.0, false),
    (Regex::new(&format!(r"\b(?:[Yy]ou can )?[Cc]all me\s+{NAME}")).unwrap(), 3.0, false),
    (Regex::new(&format!(r"\bI(?:'m|’m| am)\s+{NAME}")).unwrap(), 2.0, false),
    (Regex::new(&format!(r"\b[Tt]his is\s+{NAME}\s+(?:speaking|here|talking|again)\b")).unwrap(), 2.5, false),
    (Regex::new(&format!(r"^(?:(?:Hi|Hello|Hey|Yeah|Yes|Okay|OK|So|Well|Good morning|Good evening|Good afternoon)[,.!]?\s+)*{NAME},?\s+here\b")).unwrap(), 2.0, true),
    (Regex::new(&format!(r"^(?:(?:Hi|Hello|Hey|Yeah|Yes|Okay|OK|So|Well|Good morning|Good evening|Good afternoon)[,.!]?\s+)*(?:[Tt]his is|[Ii]t's|[Ii]t’s)\s+{NAME}\b")).unwrap(), 1.0, true),
]);

fn clean_name(raw: &str) -> Option<String> {
    let words: Vec<&str> = raw.split_whitespace().collect();
    let (title, rest): (Vec<&str>, Vec<&str>) = words.iter().partition(|w| TITLES.contains(w));
    let first = *rest.first()?;
    // "I'm Sarah's husband" is about someone else
    if first.ends_with("'s") || first.ends_with("’s") || first.ends_with("s'") { return None; }
    if NOT_NAMES.contains(&first) || first.len() < 2 || first.chars().all(|c| c.is_uppercase()) && first.len() > 3 { return None; }
    // keep a second word only if it also looks like a name (not "Sarah And", "Dave So")
    let mut keep = vec![first];
    if let Some(second) = rest.get(1) { if !NOT_NAMES.contains(second) { keep.push(second); } }
    let name = title.iter().chain(keep.iter()).cloned().collect::<Vec<_>>().join(" ");
    Some(name.trim_end_matches(|c: char| c == '\'' || c == '’' || c == '-').to_string())
}

/// Self-introductions found in each line: (line index, name, weight).
fn intros(segs: &[(f64, Option<String>, String)]) -> Vec<(usize, String, f64)> {
    let mut out = vec![];
    let mut prev: Option<&str> = None;
    for (i, (_, sp, text)) in segs.iter().enumerate() {
        let Some(key) = sp.as_deref() else { prev = None; continue };
        let turn_start = prev != Some(key);
        prev = Some(key);
        // only the first two sentences of a line: introductions come first, later mentions are usually about others
        let head: String = text.split_inclusive(['.', '?', '!']).take(2).collect();
        for (re, w, start_only) in PATTERNS.iter() {
            if *start_only && !turn_start { continue; }
            for c in re.captures_iter(&head) {
                if let Some(name) = c.get(1).and_then(|m| clean_name(m.as_str())) { out.push((i, name, *w)); }
            }
        }
    }
    out
}

/// One voice that introduced itself with two different names is almost certainly two people the voice
/// clustering merged (common in a quick round of introductions). Gives each extra name's turn — the
/// introduction line plus that person's neighbouring lines, up to the next change of voice or the next
/// introduction — its own new voice. Returns the new label per line and the voices created.
pub fn split_merged_voices(segs: &[(f64, Option<String>, String)]) -> (Vec<Option<String>>, Vec<(String, String)>) {
    let mut labels: Vec<Option<String>> = segs.iter().map(|s| s.1.clone()).collect();
    let found = intros(segs);
    let mut by_voice: HashMap<String, HashMap<String, f64>> = HashMap::new();
    for (i, n, w) in &found { if let Some(k) = &segs[*i].1 { *by_voice.entry(k.clone()).or_default().entry(n.clone()).or_default() += w; } }
    let mut next = segs.iter().filter_map(|s| s.1.as_deref()?.strip_prefix('S')?.parse::<usize>().ok()).max().unwrap_or(0) + 1;
    let mut created = vec![];
    let mut keys: Vec<&String> = by_voice.keys().collect(); keys.sort();
    for key in keys {
        let names = &by_voice[key];
        let mut strong: Vec<(&String, f64)> = names.iter().filter(|(_, s)| **s >= 2.0).map(|(n, s)| (n, *s)).collect();
        if strong.len() < 2 { continue; }
        // the voice keeps its strongest name (ties: the one heard first)
        let first_at = |n: &String| found.iter().find(|(i, m, _)| m == n && segs[*i].1.as_ref() == Some(key)).map(|x| x.0).unwrap_or(usize::MAX);
        strong.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap().then(first_at(a.0).cmp(&first_at(b.0))));
        for (name, _) in strong.iter().skip(1) {
            let new_key = format!("S{next}"); next += 1;
            let intro_line = |i: usize| found.iter().any(|(j, m, _)| *j == i && m != *name);
            for (i, _, _) in found.iter().filter(|(i, m, _)| m == *name && segs[*i].1.as_ref() == Some(key)) {
                // lines before the introduction belong to this person only if nobody else introduced themselves
                // earlier in the same stretch ("Mike here. I'm on the tech team. And I'm Ola." → the middle line is Mike's)
                let mut bs = *i;
                while bs > 0 && segs[bs - 1].1.as_ref() == Some(key) && segs[bs].0 - segs[bs - 1].0 < 8.0 { bs -= 1; }
                let a = if (bs..*i).any(intro_line) { *i } else { bs };
                let mut b = *i;
                while b + 1 < segs.len() && segs[b + 1].1.as_ref() == Some(key) && !intro_line(b + 1) && segs[b + 1].0 - segs[b].0 < 8.0 { b += 1; }
                for l in a..=b { labels[l] = Some(new_key.clone()); }
            }
            created.push((new_key, (*name).clone()));
        }
    }
    (labels, created)
}

/// `segs`: (start, speaker key, text) in transcript order.
pub fn suggest(segs: &[(f64, Option<String>, String)]) -> Suggestions {
    // score per (voice, name)
    let mut score: HashMap<(String, String), (f64, String, f64)> = HashMap::new();
    for (i, name, w) in intros(segs) {
        let (t, sp, text) = &segs[i];
        let Some(key) = sp else { continue };
        let head: String = text.split_inclusive(['.', '?', '!']).take(2).collect();
        let e = score.entry((key.clone(), name)).or_insert((0.0, head.trim().to_string(), *t));
        e.0 += w;
    }
    // best name for each voice
    let mut best: HashMap<String, Suggestion> = HashMap::new();
    for ((key, name), (s, quote, t)) in &score {
        let cand = Suggestion { key: key.clone(), name: name.clone(), quote: quote.clone(), time: *t, score: *s };
        match best.get(key) { Some(b) if b.score > *s || (b.score == *s && b.time <= *t) => {}, _ => { best.insert(key.clone(), cand); } }
    }
    // a lone, weak "this is X" / "it's X" isn't enough
    let mut names: Vec<Suggestion> = best.into_values().filter(|s| s.score >= 2.0).collect();
    names.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
    // same name on two voices → probably one person split in two; fold the later one into the first
    let mut same_person = vec![];
    for i in 0..names.len() {
        for j in 0..i {
            if names[i].name.eq_ignore_ascii_case(&names[j].name) && !same_person.iter().any(|(f, _): &(String, String)| f == &names[i].key) {
                same_person.push((names[i].key.clone(), names[j].key.clone()));
            }
        }
    }
    Suggestions { names, same_person }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splits_a_quick_intro_round() {
        // what the voice clustering produced on a test meeting: Dave+Sarah merged, Mike+Ola merged
        let segs = vec![
            s(0.4, "S1", "Okay, let's get started."), s(1.7, "S1", "I'm Pastor Dave, and I'll lead us tonight."),
            s(4.4, "S1", "Hi everyone, my name is Sarah."), s(6.5, "S1", "I run the food pantry."),
            s(8.7, "S2", "Mike here."), s(9.2, "S2", "I'm on the tech team."), s(10.5, "S2", "And I'm Ola."), s(11.1, "S2", "I'm helping with the retreat."),
            s(13.0, "S1", "Okay."), s(14.4, "S2", "Can we talk about the food pantry drive."),
        ];
        let (labels, created) = split_merged_voices(&segs);
        let l: Vec<&str> = labels.iter().map(|x| x.as_deref().unwrap()).collect();
        // S1 keeps Sarah (stronger: "my name is"); Dave's turn becomes S3. S2: Mike and Ola tie → Mike (first) keeps S2, Ola → S4
        assert_eq!(l, vec!["S3", "S3", "S1", "S1", "S2", "S2", "S4", "S4", "S1", "S2"]);
        assert_eq!(created, vec![("S3".to_string(), "Pastor Dave".to_string()), ("S4".to_string(), "Ola".to_string())]);
        let relabeled: Vec<(f64, Option<String>, String)> = segs.iter().zip(&labels).map(|(x, k)| (x.0, k.clone(), x.2.clone())).collect();
        let r = suggest(&relabeled);
        assert_eq!(name_of(&r, "S1"), Some("Sarah")); assert_eq!(name_of(&r, "S3"), Some("Pastor Dave"));
        assert_eq!(name_of(&r, "S2"), Some("Mike")); assert_eq!(name_of(&r, "S4"), Some("Ola"));
    }
    fn s(t: f64, k: &str, x: &str) -> (f64, Option<String>, String) { (t, Some(k.into()), x.into()) }
    fn name_of<'a>(r: &'a Suggestions, k: &str) -> Option<&'a str> { r.names.iter().find(|n| n.key == k).map(|n| n.name.as_str()) }

    #[test]
    fn round_of_introductions() {
        let r = suggest(&[
            s(0.0, "S1", "Okay, let's get started. I'm Pastor Dave, and I'll lead us tonight."),
            s(6.0, "S2", "Hi everyone, my name is Sarah. I run the food pantry."),
            s(11.0, "S3", "Mike here. I'm on the tech team."),
            s(15.0, "S4", "And I'm Ola."),
            s(18.0, "S1", "Thanks. So this is Sarah's first time with us."),
        ]);
        assert_eq!(name_of(&r, "S1"), Some("Pastor Dave"));
        assert_eq!(name_of(&r, "S2"), Some("Sarah"));
        assert_eq!(name_of(&r, "S3"), Some("Mike"));
        assert_eq!(name_of(&r, "S4"), Some("Ola"));
        assert!(r.same_person.is_empty());
        assert!(r.names[1].quote.contains("my name is Sarah"));
    }

    #[test]
    fn ignores_non_names_and_others() {
        let r = suggest(&[
            s(0.0, "S1", "I'm glad we're here. I'm Not sure about Monday."),
            s(5.0, "S2", "I'm Going to need help. I am Excited."),
            s(9.0, "S1", "We talked to Dave. And this is Sarah, she's new."), // introduces someone else, mid-turn
            s(12.0, "S3", "This is great."),
            s(14.0, "S2", "I'm Sarah's husband, by the way."),
        ]);
        assert!(r.names.is_empty(), "{:?}", r.names);
    }

    #[test]
    fn phone_style_and_split_voice() {
        let r = suggest(&[
            s(0.0, "S1", "Hey, this is Ola speaking."),
            s(4.0, "S2", "Hello, it's Mike."),          // weak alone (1.0) → not suggested
            s(8.0, "S3", "Yeah, Ola here again, my name is Ola."), // the diarizer split Ola into two voices
        ]);
        assert_eq!(name_of(&r, "S1"), Some("Ola"));
        assert_eq!(name_of(&r, "S2"), None);
        assert_eq!(name_of(&r, "S3"), Some("Ola"));
        assert_eq!(r.same_person, vec![("S3".to_string(), "S1".to_string())]);
    }
}
