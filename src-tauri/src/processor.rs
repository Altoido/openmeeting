//! Record → Transcribe → Summarize pipeline, one meeting at a time, with progress events,
//! cancellation, and checkpoints (10-minute passes) so long meetings resume instead of restarting.
use crate::{ai, audio, db::Db, engines, settings};
use anyhow::{anyhow, Result};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

pub const PASS_SECONDS: f64 = 600.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind { Full, TranscribeOnly, Summarize(String), Speakers }

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Progress { pub meeting_id: Option<String>, pub stage: String, pub fraction: f64, pub queued: Vec<String>, pub eta_seconds: Option<f64>, pub started: f64,
    #[serde(skip)] pub phase: String, #[serde(skip)] pub after_phase: f64, #[serde(skip)] pub duration: f64 }

pub struct Processor {
    pub queue: Mutex<VecDeque<(String, Kind)>>,
    pub current: Mutex<Progress>,
    cancel: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
    running: Mutex<bool>,
}

impl Processor {
    pub fn new() -> Self { Self { queue: Mutex::new(VecDeque::new()), current: Mutex::new(Progress::default()), cancel: Mutex::new(None), running: Mutex::new(false) } }

    pub fn snapshot(&self) -> Progress {
        let mut p = self.current.lock().unwrap().clone();
        p.queued = self.queue.lock().unwrap().iter().map(|(id, _)| id.clone()).collect();
        p
    }
    pub fn is_queued(&self, id: &str) -> bool {
        self.current.lock().unwrap().meeting_id.as_deref() == Some(id) || self.queue.lock().unwrap().iter().any(|(m, _)| m == id)
    }
}

fn emit_changed(app: &AppHandle) { let _ = app.emit("meetings-changed", ()); }

pub fn enqueue(app: AppHandle, proc_: Arc<Processor>, db: Arc<Mutex<Db>>, id: String, kind: Kind) {
    if proc_.is_queued(&id) { return; }
    if !matches!(kind, Kind::Summarize(_)) { db.lock().unwrap().set_status(&id, "queued", "Waiting to start…", 0.0); }
    proc_.queue.lock().unwrap().push_back((id, kind));
    emit_changed(&app);
    pump(app, proc_, db);
}

pub fn cancel(app: &AppHandle, proc_: &Arc<Processor>, db: &Arc<Mutex<Db>>, id: &str) {
    let mut q = proc_.queue.lock().unwrap();
    if let Some(i) = q.iter().position(|(m, _)| m == id) { q.remove(i); restore(db, id, "Cancelled."); }
    drop(q);
    if proc_.current.lock().unwrap().meeting_id.as_deref() == Some(id) {
        if let Some(tx) = proc_.cancel.lock().unwrap().as_ref() { let _ = tx.send(true); }
    }
    emit_changed(app);
}

fn restore(db: &Arc<Mutex<Db>>, id: &str, note: &str) {
    let d = db.lock().unwrap();
    let status = if !d.summaries(id).is_empty() { "ready" } else if !d.segments(id).is_empty() { "transcribed" } else { "recorded" };
    d.set_status(id, status, note, 0.0);
}

fn pump(app: AppHandle, proc_: Arc<Processor>, db: Arc<Mutex<Db>>) {
    {
        let mut r = proc_.running.lock().unwrap();
        if *r { return; }
        *r = true;
    }
    tauri::async_runtime::spawn(async move {
        let _awake = crate::awake::hold("processing meetings");
        loop {
            let job = proc_.queue.lock().unwrap().pop_front();
            let Some((id, kind)) = job else { break };
            let (tx, rx) = tokio::sync::watch::channel(false);
            *proc_.cancel.lock().unwrap() = Some(tx);
            let dur = db.lock().unwrap().meeting(&id).map(|m| m.duration).unwrap_or(0.0);
            let identify_after = kind == Kind::Full && will_identify(&db, &id);
            // with speaker naming, the job pauses after identification; the summary comes once names are in
            let summarize_after = kind == Kind::Full && !identify_after && crate::settings::get().auto_summarize && crate::settings::llm_path().is_some();
            let after = if identify_after { crate::estimate::speakers_secs(dur) } else if summarize_after { crate::estimate::summary_secs(dur) } else { 0.0 };
            let est = match &kind {
                Kind::Summarize(_) => Some(crate::estimate::summary_secs(dur)),
                Kind::Speakers => Some(crate::estimate::speakers_secs(dur)),
                _ => db.lock().unwrap().meeting(&id).map(|m| crate::estimate::total_secs(m.duration, (m.duration - m.transcribed_until).max(0.0), false) + after),
            };
            *proc_.current.lock().unwrap() = Progress { meeting_id: Some(id.clone()), stage: "Starting…".into(), fraction: 0.0, queued: vec![], eta_seconds: est,
                started: crate::db::now(), phase: String::new(), after_phase: after, duration: dur };
            let res = run(&app, &proc_, &db, &id, kind, rx.clone()).await;
            let _ = std::fs::remove_file(crate::paths::meeting_folder(&id).join("transcribe-16k.wav"));
            let _ = std::fs::remove_file(crate::paths::meeting_folder(&id).join("enhanced-16k.wav"));
            if let Err(e) = res {
                if *rx.borrow() || e.to_string() == "cancelled" { restore(&db, &id, "Cancelled. Your recording is safe — you can resume any time."); }
                else { crate::paths::log(&format!("processing {id} failed: {e:#}")); db.lock().unwrap().set_status(&id, "failed", &e.to_string(), 0.0); }
            }
            *proc_.current.lock().unwrap() = Progress::default();
            let _ = app.emit("progress", proc_.snapshot());
            emit_changed(&app);
        }
        *proc_.running.lock().unwrap() = false;
    });
}

fn set(app: &AppHandle, proc_: &Arc<Processor>, db: &Arc<Mutex<Db>>, id: &str, status: &str, stage: &str, f: f64) {
    let mut c = proc_.current.lock().unwrap();
    let changed = c.stage != stage || (f - c.fraction).abs() >= 0.01;
    // Each stage has its own 0→1 progress, so time-remaining is estimated per stage.
    let phase = match status { "summarizing" => "summarizing", "identifying" => "identifying", _ => "transcribing" };
    if c.phase != phase {
        c.phase = phase.into(); c.started = crate::db::now();
        if phase == "summarizing" { c.after_phase = 0.0; c.eta_seconds = Some(crate::estimate::summary_secs(c.duration)); }
        if phase == "identifying" { c.after_phase = 0.0; c.eta_seconds = Some(crate::estimate::speakers_secs(c.duration)); }
    }
    c.stage = stage.into(); c.fraction = f;
    let elapsed = crate::db::now() - c.started;
    if f > 0.08 && elapsed > 20.0 { c.eta_seconds = Some(elapsed * (1.0 - f) / f + c.after_phase); }
    drop(c);
    if changed {
        db.lock().unwrap().set_status(id, status, stage, f);
        let _ = app.emit("progress", proc_.snapshot());
    }
}

async fn run(app: &AppHandle, p: &Arc<Processor>, db: &Arc<Mutex<Db>>, id: &str, kind: Kind, cancel: tokio::sync::watch::Receiver<bool>) -> Result<()> {
    let m = db.lock().unwrap().meeting(id).ok_or_else(|| anyhow!("meeting not found"))?;
    match kind {
        Kind::Full => {
            let complete = m.transcribed_until > 0.0 && m.duration > 0.0 && m.transcribed_until >= m.duration - 1.0 && !db.lock().unwrap().segments(id).is_empty();
            if !complete { transcribe(app, p, db, id, cancel.clone()).await?; }
            if needs_speakers(db, id) {
                match identify(app, p, db, id, cancel.clone()).await {
                    Ok(true) => return Ok(()), // paused: the app now asks for the speakers' names
                    Ok(false) => {}
                    Err(e) if e.to_string() == "cancelled" => return Err(e),
                    Err(e) => { crate::paths::log(&format!("speaker identification for {id} failed: {e:#}")); db.lock().unwrap().set_speakers_state(id, "off"); }
                }
            }
            if settings::get().auto_summarize && settings::llm_path().is_some() { summarize(app, p, db, id, &m.template_id).await?; }
            else { db.lock().unwrap().set_status(id, "transcribed", if settings::llm_path().is_none() { "Transcript ready. Install an AI language model to generate summaries." } else { "" }, 1.0); }
        }
        Kind::TranscribeOnly => { transcribe(app, p, db, id, cancel.clone()).await?; restore(db, id, ""); }
        Kind::Summarize(t) => summarize(app, p, db, id, &t).await?,
        Kind::Speakers => { if !identify(app, p, db, id, cancel.clone()).await? { restore(db, id, "No voices were found in this recording."); } }
    }
    Ok(())
}

fn will_identify(db: &Arc<Mutex<Db>>, id: &str) -> bool {
    let Some(m) = db.lock().unwrap().meeting(id) else { return false };
    m.speakers_state.is_empty() && !m.audio_file.is_empty() && crate::diarize::available()
}

/// Speaker identification applies once per transcript, when the app has the engine and the setting is on.
fn needs_speakers(db: &Arc<Mutex<Db>>, id: &str) -> bool {
    let d = db.lock().unwrap();
    let Some(m) = d.meeting(id) else { return false };
    m.speakers_state.is_empty() && !m.audio_file.is_empty()
        && crate::paths::meeting_folder(id).join(&m.audio_file).is_file() && !d.segments(id).is_empty() && crate::diarize::available()
}

/// Tells the voices apart, labels every transcript line, then waits for names (status "naming").
/// Returns false when no speech was found.
async fn identify(app: &AppHandle, p: &Arc<Processor>, db: &Arc<Mutex<Db>>, id: &str, cancel: tokio::sync::watch::Receiver<bool>) -> Result<bool> {
    let m = db.lock().unwrap().meeting(id).ok_or_else(|| anyhow!("meeting not found"))?;
    let audio_path = crate::paths::meeting_folder(id).join(&m.audio_file);
    if m.audio_file.is_empty() || !audio_path.is_file() { return Err(anyhow!("The audio file for this meeting is missing.")); }
    let wav = crate::paths::meeting_folder(id).join("transcribe-16k.wav");
    let label = "Telling voices apart…";
    if !wav.is_file() {
        let (a2, w2, c2) = (audio_path.clone(), wav.clone(), cancel.clone());
        let (app2, p2, db2, id2) = (app.clone(), p.clone(), db.clone(), id.to_string());
        tokio::task::spawn_blocking(move || audio::prepare(&a2, &w2, false, &|| *c2.borrow(),
            |f| set(&app2, &p2, &db2, &id2, "identifying", "Preparing audio…", f * 0.1))).await??;
    }
    set(app, p, db, id, "identifying", label, 0.1);
    let turns = crate::diarize::detect(&wav, m.num_speakers.max(0) as usize, &cancel, |f| set(app, p, db, id, "identifying", label, 0.1 + 0.8 * f)).await;
    let result = finish_identify(app, p, db, id, &wav, turns, m.num_speakers, &cancel).await;
    let _ = std::fs::remove_file(&wav);
    result
}

async fn finish_identify(app: &AppHandle, p: &Arc<Processor>, db: &Arc<Mutex<Db>>, id: &str, wav: &std::path::Path,
                         turns: Result<Vec<crate::diarize::Turn>>, people: i64, cancel: &tokio::sync::watch::Receiver<bool>) -> Result<bool> {
    let mut turns = turns?;
    if turns.is_empty() { db.lock().unwrap().set_speakers_state(id, "off"); return Ok(false); }
    // People the user named in earlier meetings are recognized by voice; all the voices that are one of
    // them are joined (one person often comes out as many fragments).
    let library = db.lock().unwrap().voices();
    if !library.is_empty() && crate::voiceprint::available() {
        set(app, p, db, id, "identifying", "Recognizing people you've named before…", 0.88);
        match crate::voiceprint::recognize(wav, turns.clone(), &library, cancel).await {
            Ok((joined, found)) => {
                let mut names: Vec<&str> = found.iter().map(|f| f.1.as_str()).collect(); names.sort(); names.dedup();
                crate::paths::log(&format!("speakers: recognized {} voice(s) as {} known people ({})", found.len(), names.len(), names.join(", ")));
                turns = joined;
            }
            Err(e) if e.to_string() == "cancelled" => return Err(e),
            Err(e) => crate::paths::log(&format!("voice library failed, keeping voices as found: {e:#}")),
        }
    }
    // With a head count: double-check every short window against the voices found and move turns the
    // clustering got wrong. (Without one the diarizer returns many fragment voices; re-checking among them
    // made results worse in testing, so the duplicate-voice join below handles that case.)
    if people > 0 && crate::voiceprint::available() {
        set(app, p, db, id, "identifying", "Double-checking who's talking…", 0.9);
        match crate::voiceprint::refine(wav, turns.clone(), cancel).await {
            Ok((fixed, moved)) => { crate::paths::log(&format!("speakers: re-check moved {moved:.0} s of talk")); turns = fixed; }
            Err(e) if e.to_string() == "cancelled" => return Err(e),
            Err(e) => crate::paths::log(&format!("speaker re-check failed, keeping voices as found: {e:#}")),
        }
    }
    // The same person often comes out as several voices. Compare voice prints from each voice's clean
    // moments and join the ones that are clearly one person (skipped when the user gave the head count).
    if people <= 0 && crate::voiceprint::available() {
        set(app, p, db, id, "identifying", "Checking for the same person counted twice…", 0.92);
        match crate::voiceprint::join_same_people(wav, turns.clone(), cancel).await {
            Ok((joined, n)) => { if n > 0 { crate::paths::log(&format!("speakers: joined {n} voice(s) that sound like the same person")); } turns = joined; }
            Err(e) if e.to_string() == "cancelled" => return Err(e),
            Err(e) => crate::paths::log(&format!("voice prints failed, keeping voices as found: {e:#}")),
        }
    }
    let (labeled, samples) = {
        let d = db.lock().unwrap();
        let lines: Vec<(f64, f64, String)> = d.segments(id).into_iter().map(|s| (s.start, s.end, s.text)).collect();
        let labeled = label_lines(&lines, &turns);
        let samples = crate::diarize::pick_samples(&turns, &labeled, 3);
        (labeled, samples)
    };
    // voice prints of the final voices (more clips than the naming step plays): for recognizing the
    // voices in the naming step, "sounds like…" hints, and the voice library once they are named
    let print_clips = { let d = db.lock().unwrap(); let lines: Vec<(f64, f64, String)> = d.segments(id).into_iter().map(|s| (s.start, s.end, s.text)).collect();
                        crate::diarize::pick_samples(&turns, &label_lines(&lines, &turns), 8) };
    // voices that still sound alike → shown as "sounds like…" in the naming step
    let key_prints = if crate::voiceprint::available() {
        set(app, p, db, id, "identifying", "Comparing voices…", 0.97);
        crate::voiceprint::key_prints(wav, &print_clips, cancel).await.unwrap_or_default()
    } else { vec![] };
    let similar = crate::voiceprint::pairs(&key_prints);
    let d = db.lock().unwrap();
    d.replace_segments(id, &labeled)?;
    d.set_speaker_samples(id, &samples);
    d.set_speaker_similar(id, &similar);
    d.set_speaker_prints(id, &key_prints);
    d.clear_speakers(id);
    d.reindex_segments(id);
    d.set_speakers_state(id, "naming");
    d.set_status(id, "naming", "Name the speakers to finish the notes.", 1.0);
    Ok(true)
}

/// Gives every transcript line a voice, then splits voices that introduced themselves as two people.
pub fn label_lines(lines: &[(f64, f64, String)], turns: &[crate::diarize::Turn]) -> Vec<(f64, f64, String, Option<String>)> {
    let mut labeled = crate::diarize::assign(lines, turns);
    // People who said their names: one voice with two different introductions is two people → split it.
    let (fixed, created) = crate::names::split_merged_voices(&labeled.iter().map(|x| (x.0, x.3.clone(), x.2.clone())).collect::<Vec<_>>());
    if !created.is_empty() {
        crate::paths::log(&format!("speakers: split {} merged voice(s) using introductions: {:?}", created.len(), created));
        for (x, k) in labeled.iter_mut().zip(fixed) { x.3 = k; }
        // renumber S1…Sn in order of first appearance again
        let mut order: Vec<String> = vec![];
        for x in &labeled { if let Some(k) = &x.3 { if !order.contains(k) { order.push(k.clone()); } } }
        for x in labeled.iter_mut() { if let Some(k) = &x.3 { x.3 = Some(format!("S{}", order.iter().position(|o| o == k).unwrap() + 1)); } }
    }
    labeled
}

async fn transcribe(app: &AppHandle, p: &Arc<Processor>, db: &Arc<Mutex<Db>>, id: &str, cancel: tokio::sync::watch::Receiver<bool>) -> Result<()> {
    let mut m = db.lock().unwrap().meeting(id).ok_or_else(|| anyhow!("meeting not found"))?;
    let audio_path = crate::paths::meeting_folder(id).join(&m.audio_file);
    if m.audio_file.is_empty() || !audio_path.is_file() { return Err(anyhow!("The audio file for this meeting is missing.")); }
    let model = settings::whisper_path().ok_or_else(|| anyhow!("No speech-to-text model is installed. Open Settings → AI Models."))?;
    set(app, p, db, id, "preparing", "Preparing audio…", 0.0);
    let wav = crate::paths::meeting_folder(id).join("transcribe-16k.wav");
    let (a2, w2, stereo, c2) = (audio_path.clone(), wav.clone(), m.stereo_sources, cancel.clone());
    let (app2, p2, db2, id2) = (app.clone(), p.clone(), db.clone(), id.to_string());
    let prepared = tokio::task::spawn_blocking(move || audio::prepare(&a2, &w2, stereo, &|| *c2.borrow(),
        |f| set(&app2, &p2, &db2, &id2, "preparing", "Preparing audio…", f * 0.05))).await??;
    if (m.duration - prepared.duration).abs() > 2.0 { m.duration = prepared.duration; db.lock().unwrap().save_meeting(&m)?; }
    // First step: clean up the audio (rumble filter, noise reduction, speech EQ, leveling) for the transcriber.
    // The original recording is untouched, and speaker identification uses the un-processed copy.
    let mut source = wav.clone();
    if settings::enhance_for(&m) {
        let clean = crate::paths::meeting_folder(id).join("enhanced-16k.wav");
        set(app, p, db, id, "preparing", "Cleaning up the audio…", 0.05);
        let (app2, p2, db2, id2) = (app.clone(), p.clone(), db.clone(), id.to_string());
        match crate::enhance::enhance(&wav, &clean, &cancel, move |f| set(&app2, &p2, &db2, &id2, "preparing", "Cleaning up the audio…", 0.05 + 0.1 * f)).await {
            Ok(()) => source = clean,
            Err(e) if e.to_string() == "cancelled" => return Err(e),
            Err(e) => crate::paths::log(&format!("audio clean-up for {id} failed, using the original: {e:#}")),
        }
    }
    let (samples, rate) = audio::read_wav_mono(&source)?;
    let dur = prepared.duration;
    let mut bounds = vec![0.0];
    bounds.extend(audio::split_points(&samples, rate, PASS_SECONDS));
    bounds.push(dur);
    let mut resume = m.transcribed_until;
    if resume >= dur - 0.5 || resume < 0.0 { resume = 0.0; }
    { let d = db.lock().unwrap(); d.clear_segments_from(id, resume); }
    // names and terms the user gave (and names from earlier meetings) help the recognizer spell them
    let vocab = crate::review::vocabulary(&crate::settings::get().team_context, &db.lock().unwrap().known_speaker_names());
    let mut prev: String = db.lock().unwrap().segments(id).iter().rev().take(3).rev().map(|s| s.text.clone()).collect::<Vec<_>>().join(" ");
    let lang = if m.language.is_empty() { settings::get().language } else { m.language.clone() };
    let vad = settings::vad_path();
    for i in 0..bounds.len() - 1 {
        let (start, end) = (bounds[i], bounds[i + 1]);
        if end <= resume + 0.01 { continue; }
        if *cancel.borrow() { return Err(anyhow!("cancelled")); }
        let label = if bounds.len() > 2 { format!("Transcribing (part {} of {})…", i + 1, bounds.len() - 1) } else { "Transcribing…".into() };
        let first = if source != wav { 0.15 } else { 0.05 };
        let base = first + (1.0 - first) * start / dur.max(1.0);
        let span = (1.0 - first) * (end - start) / dur.max(1.0);
        set(app, p, db, id, "transcribing", &label, base);
        // Each pass is its own file: whisper.cpp applies offsets after silence removal, so this keeps timestamps exact.
        let pass = crate::paths::meeting_folder(id).join(format!("pass-{i}.wav"));
        let a = (start * rate as f64) as usize; let b = ((end * rate as f64) as usize).min(samples.len());
        audio::write_wav(&pass, &samples[a..b], rate)?;
        let (app2, p2, db2, id2, l2) = (app.clone(), p.clone(), db.clone(), id.to_string(), label.clone());
        let pass_started = std::time::Instant::now();
        let tail: String = prev.chars().rev().take(170).collect::<Vec<_>>().into_iter().rev().collect();
        let hint = if vocab.is_empty() { prev.clone() } else { format!("{vocab}. {tail}") };
        let raw = engines::transcribe(&pass, &model, &lang, Some(&hint), vad.as_deref(), &cancel,
            move |f| set(&app2, &p2, &db2, &id2, "transcribing", &l2, base + span * f)).await;
        let _ = std::fs::remove_file(&pass);
        let raw = raw?;
        crate::estimate::record_transcribe(end - start, pass_started.elapsed().as_secs_f64());
        let segs: Vec<(f64, f64, String, Option<String>)> = raw.into_iter().filter_map(|r| {
            let s = (r.start + start).max(start);
            let e = (r.end + start).min(end + 2.0).max(s);
            if s >= end + 1.0 { return None; }
            let speaker = if m.stereo_sources { speaker_for(s, e, &prepared) } else { None };
            Some((s, e, r.text, speaker))
        }).collect();
        { let d = db.lock().unwrap(); d.append_segments(id, &segs)?; d.set_transcribed_until(id, end); }
        prev = segs.iter().rev().take(3).rev().map(|s| s.2.clone()).collect::<Vec<_>>().join(" ");
        emit_changed(app);
    }
    // the 16 kHz copy is kept for speaker identification and removed after the job
    let d = db.lock().unwrap();
    d.reindex_segments(id);
    if m.stereo_sources {
        let names = d.speakers(id);
        if !names.contains_key("ME") { d.set_speaker(id, "ME", "Me"); }
        if !names.contains_key("REMOTE") { d.set_speaker(id, "REMOTE", "Remote participants"); }
    }
    d.set_status(id, "transcribed", "", 1.0);
    Ok(())
}

/// Two-source recordings: microphone on the left, computer audio on the right → who was talking?
fn speaker_for(start: f64, end: f64, p: &audio::Prepared) -> Option<String> {
    let a = (start * 10.0) as usize; let b = ((end * 10.0) as usize + 1).min(p.left_energy.len()).min(p.right_energy.len());
    if a >= b { return None; }
    let l: f32 = p.left_energy[a..b].iter().sum(); let r: f32 = p.right_energy[a..b].iter().sum();
    if l < 0.0001 && r < 0.0001 { return None; }
    Some(if r > l * 1.2 { "REMOTE".into() } else { "ME".into() })
}

async fn summarize(app: &AppHandle, p: &Arc<Processor>, db: &Arc<Mutex<Db>>, id: &str, template_id: &str) -> Result<()> {
    let model = settings::llm_path().ok_or_else(|| anyhow!("No AI language model is installed. Open Settings → AI Models."))?;
    let (tpl, meeting) = { let d = db.lock().unwrap(); (ai::template(&d, template_id), d.meeting(id).ok_or_else(|| anyhow!("meeting not found"))?) };
    let want_title = settings::get().auto_title && !meeting.title_user_set;
    let (app2, p2, db2, id2) = (app.clone(), p.clone(), db.clone(), id.to_string());
    let r = ai::summarize(db.clone(), id, &tpl, want_title, &model, move |s, f| set(&app2, &p2, &db2, &id2, "summarizing", s, f)).await?;
    let d = db.lock().unwrap();
    d.add_summary(id, &r.summary);
    if let Some(t) = &r.tldr { if !t.trim().is_empty() { d.save_tldr(id, t, &r.summary.model_name); } }
    d.replace_generated_actions(id, &ai::action_items(&r.notes, id));
    if let Some(mut m) = d.meeting(id) {
        if let (Some(t), false) = (&r.title, m.title_user_set) {
            let date = chrono::DateTime::from_timestamp(m.created_at as i64, 0).map(|x| x.with_timezone(&chrono::Local).format("%B %-d").to_string()).unwrap_or_default();
            m.title = format!("{t} — {date}");
        }
        m.template_id = tpl.id.clone();
        d.save_meeting(&m)?;
    }
    d.set_status(id, "ready", if r.parts > 1 { "Summarized in several parts." } else { "" }, 1.0);
    Ok(())
}
