//! Audio clean-up before transcription: rumble filter → neural noise reduction → speech EQ → leveling.
//! Works on the 16 kHz mono copy made for the transcriber; the original recording is never changed.
//!
//! Chosen by measuring Whisper's word error rate on test meetings (see PROGRESS): DPDFNet-4 noise
//! reduction with a 12 dB attenuation limit (removes noise without the "underwater" artifacts that make
//! Whisper worse) gave 29.4 → 24.5 % on hum + hiss, 34.2 → 32.4 % on a reverberant room with fan noise,
//! and no measurable change on clean speech. EQ and leveling alone did not change accuracy but make
//! quiet, far-away voices easier to hear and keep the chain safe on clean audio.
use anyhow::{anyhow, bail, Result};
use once_cell::sync::OnceCell;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

pub static MODELS_DIR: OnceCell<PathBuf> = OnceCell::new();
const SR: f64 = 16_000.0;
/// Processed in 5-minute pieces (bounded memory, steady progress), cross-faded over 1 s.
const CHUNK_S: f64 = 300.0;
const OVERLAP_S: f64 = 1.0;
pub const ATTENUATION_DB: u32 = 12;

fn model() -> PathBuf {
    MODELS_DIR.get().cloned().unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/audio-models")).join("denoiser.onnx")
}

pub fn available() -> bool { crate::engines::engine_path("sherpa-denoise").is_some() && model().is_file() }

// ---------------------------------------------------------------- DSP
#[derive(Clone, Copy)]
struct Biquad { b0: f64, b1: f64, b2: f64, a1: f64, a2: f64, z1: f64, z2: f64 }
impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3]) -> Self { Self { b0: b[0] / a[0], b1: b[1] / a[0], b2: b[2] / a[0], a1: a[1] / a[0], a2: a[2] / a[0], z1: 0.0, z2: 0.0 } }
    /// 2nd-order Butterworth high-pass (RBJ cookbook, Q = 1/√2).
    fn highpass(f0: f64) -> Self {
        let w = 2.0 * std::f64::consts::PI * f0 / SR; let (c, al) = (w.cos(), w.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2));
        Self::new([(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0], [1.0 + al, -2.0 * c, 1.0 - al])
    }
    /// Peaking EQ (RBJ cookbook).
    fn peaking(f0: f64, gain_db: f64, q: f64) -> Self {
        let a = 10f64.powf(gain_db / 40.0); let w = 2.0 * std::f64::consts::PI * f0 / SR; let al = w.sin() / (2.0 * q); let c = w.cos();
        Self::new([1.0 + al * a, -2.0 * c, 1.0 - al * a], [1.0 + al / a, -2.0 * c, 1.0 - al / a])
    }
    fn run(&mut self, x: &mut [f32]) {
        for v in x.iter_mut() {
            let i = *v as f64;
            let o = self.b0 * i + self.z1;
            self.z1 = self.b1 * i - self.a1 * o + self.z2;
            self.z2 = self.b2 * i - self.a2 * o;
            *v = o as f32;
        }
    }
}

/// Removes rumble, handling noise and mains hum below 80 Hz.
pub fn highpass(x: &mut [f32]) { Biquad::highpass(80.0).run(x) }

/// Speech EQ: a little less boxy low-mid (250 Hz −2 dB), a little more presence (3 kHz +3 dB).
pub fn speech_eq(x: &mut [f32]) {
    Biquad::peaking(250.0, -2.0, 0.9).run(x);
    Biquad::peaking(3000.0, 3.0, 0.8).run(x);
}

/// Slow automatic gain: brings quiet (far) voices toward the level of near ones (up to +18 dB),
/// leaves pauses and background alone, then normalizes the peak.
pub fn level(x: &mut [f32]) {
    let n = (0.4 * SR) as usize; let hop = n / 2;
    if x.len() < n { return; }
    let mut db = vec![];
    let mut i = 0;
    while i + n <= x.len() { let e: f64 = x[i..i + n].iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / n as f64; db.push(10.0 * (e + 1e-12).log10()); i += hop; }
    let mut sorted = db.clone(); sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let floor = sorted[sorted.len() / 10];
    let target = -20.0;
    let g: Vec<f64> = db.iter().map(|&d| if d > floor + 6.0 { (target - d).clamp(-12.0, 18.0).min((-45.0 - floor).max(0.0) + 6.0) } else { 0.0 }).collect();
    let mut sm = vec![0.0; g.len()]; let mut cur = 0.0;
    for (k, &v) in g.iter().enumerate() { cur += if v < cur { 0.5 } else { 0.15 } * (v - cur); sm[k] = cur; }
    // interpolate the per-frame gain to every sample
    let centre = |k: usize| (k * hop + n / 2) as f64;
    let mut k = 0;
    for (j, v) in x.iter_mut().enumerate() {
        let t = j as f64;
        while k + 1 < sm.len() && centre(k + 1) <= t { k += 1; }
        let gdb = if k + 1 < sm.len() && t > centre(k) { let f = (t - centre(k)) / (centre(k + 1) - centre(k)); sm[k] + f * (sm[k + 1] - sm[k]) } else { sm[k] };
        *v *= 10f32.powf(gdb as f32 / 20.0);
    }
    normalize(x);
}

fn normalize(x: &mut [f32]) {
    let pk = x.iter().fold(0f32, |m, v| m.max(v.abs()));
    if pk > 0.0 { let k = 0.9 / pk; for v in x.iter_mut() { *v *= k; } }
}

// ---------------------------------------------------------------- noise reduction (helper process)
async fn denoise_file(input: &Path, output: &Path, cancel: &tokio::sync::watch::Receiver<bool>) -> Result<()> {
    let exe = crate::engines::engine_path("sherpa-denoise").ok_or_else(|| anyhow!("The noise-reduction engine is missing from the app."))?;
    let mut cmd = Command::new(exe);
    cmd.args([format!("--speech-denoiser-dpdfnet-model={}", model().display()),
              format!("--speech-denoiser-dpdfnet-attenuation-limit-db={ATTENUATION_DB}"),
              format!("--num-threads={}", crate::engines::threads()),
              format!("--input-wav={}", input.display()), format!("--output-wav={}", output.display())])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    crate::engines::no_window(&mut cmd);
    let mut child = cmd.spawn()?;
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut tail: Vec<String> = vec![];
    let mut cancel = cancel.clone();
    loop {
        tokio::select! {
            l = lines.next_line() => match l? { Some(l) => { tail.push(l); if tail.len() > 12 { tail.remove(0); } } None => break },
            _ = cancel.changed() => { if *cancel.borrow() { let _ = child.kill().await; bail!("cancelled"); } }
        }
    }
    if !child.wait().await?.success() { bail!("Noise reduction failed: {}", tail.join("\n")); }
    Ok(())
}

/// Cleans up a 16 kHz mono WAV into `output`. Noise reduction is skipped (DSP only) if its engine is missing.
pub async fn enhance(input: &Path, output: &Path, cancel: &tokio::sync::watch::Receiver<bool>, mut progress: impl FnMut(f64)) -> Result<()> {
    let (mut x, rate) = crate::audio::read_wav_mono(input)?;
    if rate != 16_000 { bail!("expected 16 kHz audio"); }
    highpass(&mut x);
    if available() && !x.is_empty() {
        let work = crate::paths::cache().join(format!("enhance-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&work)?;
        let res = denoise_chunks(&x, &work, cancel, &mut progress).await;
        let _ = std::fs::remove_dir_all(&work);
        x = res?;
    }
    progress(0.95);
    speech_eq(&mut x);
    level(&mut x);
    crate::audio::write_wav(output, &x, 16_000)?;
    progress(1.0);
    Ok(())
}

async fn denoise_chunks(x: &[f32], work: &Path, cancel: &tokio::sync::watch::Receiver<bool>, progress: &mut impl FnMut(f64)) -> Result<Vec<f32>> {
    let (chunk, ov) = ((CHUNK_S * SR) as usize, (OVERLAP_S * SR) as usize);
    let mut out = vec![0f32; x.len()];
    let mut start = 0usize;
    while start < x.len() {
        if *cancel.borrow() { bail!("cancelled"); }
        let a = start.saturating_sub(if start > 0 { ov } else { 0 });
        let b = (start + chunk).min(x.len());
        let (inp, outp) = (work.join("in.wav"), work.join("out.wav"));
        crate::audio::write_wav(&inp, &x[a..b], 16_000)?;
        denoise_file(&inp, &outp, cancel).await?;
        let (mut y, _) = crate::audio::read_wav_mono(&outp)?;
        y.resize(b - a, 0.0);
        for (k, v) in y.iter().enumerate() {
            let j = a + k;
            if j < start {
                // cross-fade with the end of the previous piece
                let f = (j - a) as f32 / ov as f32;
                out[j] = out[j] * (1.0 - f) + v * f;
            } else { out[j] = *v; }
        }
        start = b;
        progress(0.9 * start as f64 / x.len() as f64);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tone(f: f64, secs: f64, amp: f32) -> Vec<f32> { (0..(secs * SR) as usize).map(|i| amp * (2.0 * std::f64::consts::PI * f * i as f64 / SR).sin() as f32).collect() }
    fn rms(x: &[f32]) -> f32 { (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt() }

    #[test]
    fn highpass_removes_hum_keeps_voice() {
        let mut hum = tone(60.0, 1.0, 0.5); highpass(&mut hum);
        let mut voice = tone(1000.0, 1.0, 0.5); highpass(&mut voice);
        assert!(rms(&hum[4000..]) < 0.5 * 0.707 * 0.6, "60 Hz should drop by > 4 dB: {}", rms(&hum[4000..]));
        assert!((rms(&voice[4000..]) - 0.5 * 0.707).abs() < 0.02);
    }

    #[test]
    fn eq_adds_presence() {
        let mut p = tone(3000.0, 1.0, 0.1); speech_eq(&mut p);
        let gain = 20.0 * (rms(&p[4000..]) / (0.1 * 0.707)).log10();
        assert!((gain - 3.0).abs() < 0.6, "presence gain {gain}");
    }

    #[test]
    fn leveling_lifts_quiet_voice() {
        // a loud talker, a pause, then a quiet (far) talker over a little hiss
        let mut x: Vec<f32> = tone(300.0, 3.0, 0.5);
        x.extend(vec![0.0; 16_000]);
        x.extend(tone(300.0, 3.0, 0.06));
        let mut s = 1u32; for v in x.iter_mut() { s = s.wrapping_mul(1664525).wrapping_add(1013904223); *v += ((s >> 9) as f32 / 8388608.0 - 1.0) * 0.002; }
        let before = rms(&x[16000 * 5..16000 * 7]) / rms(&x[8000..40000]);
        level(&mut x);
        let after = rms(&x[16000 * 5..16000 * 7]) / rms(&x[8000..40000]);
        assert!(after > before * 3.0, "quiet voice should come up: {before:.3} → {after:.3}");
        assert!(x.iter().all(|v| v.abs() <= 0.9001));
    }
}

/// Real-engine check: OMN_ENGINES_DIR=… OMN_TEST_ENHANCE=noisy.wav cargo test live_enhance -- --ignored --nocapture
#[cfg(test)]
mod live {
    #[tokio::test]
    #[ignore]
    async fn live_enhance() {
        let Ok(p) = std::env::var("OMN_TEST_ENHANCE") else { return };
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let out = std::path::PathBuf::from(format!("{p}.enhanced.wav"));
        let t = std::time::Instant::now();
        super::enhance(std::path::Path::new(&p), &out, &rx, |f| eprint!("\r{:.0}%", f * 100.0)).await.unwrap();
        eprintln!("\nenhanced in {:.0}s → {}", t.elapsed().as_secs_f64(), out.display());
    }
}
