//! voiceprint <embedding.onnx> <audio-16k.wav> <clips.txt>
//! clips.txt: one clip per line, "<voice>\t<start s>\t<end s>". Prints one line per voice:
//! "<voice>\t<v1>,<v2>,…" — the length-weighted average voice print (unit length) of that voice's clips.
use sherpa_onnx::{SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig};
use std::collections::BTreeMap;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 { eprintln!("usage: voiceprint <embedding.onnx> <audio-16k.wav> <clips.txt>"); std::process::exit(2); }
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 4) as i32;
    let cfg = SpeakerEmbeddingExtractorConfig { model: Some(args[1].clone()), num_threads: threads, debug: false, provider: Some("cpu".into()) };
    let Some(ext) = SpeakerEmbeddingExtractor::create(&cfg) else { eprintln!("could not load the voice model"); std::process::exit(1) };
    let mut r = match hound::WavReader::open(&args[2]) { Ok(r) => r, Err(e) => { eprintln!("could not read audio: {e}"); std::process::exit(1) } };
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let all: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => r.samples::<i16>().map(|s| s.unwrap_or(0) as f32 / 32768.0).collect(),
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
    };
    let x: Vec<f32> = all.chunks(ch).map(|c| c.iter().sum::<f32>() / ch as f32).collect();
    let sr = spec.sample_rate as f64;
    let clips = std::fs::read_to_string(&args[3]).unwrap_or_default();
    let mut sums: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for line in clips.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() != 3 { continue; }
        let (Ok(s), Ok(e)) = (p[1].parse::<f64>(), p[2].parse::<f64>()) else { continue };
        let (a, b) = (((s * sr) as usize).min(x.len()), ((e * sr) as usize).min(x.len()));
        if b <= a + (0.5 * sr) as usize { continue; }
        let Some(st) = ext.create_stream() else { continue };
        st.accept_waveform(spec.sample_rate as i32, &x[a..b]);
        st.input_finished();
        if !ext.is_ready(&st) { continue; }
        let Some(v) = ext.compute(&st) else { continue };
        let n = v.iter().map(|f| (*f as f64).powi(2)).sum::<f64>().sqrt().max(1e-9);
        let w = e - s;
        let acc = sums.entry(p[0].to_string()).or_insert_with(|| vec![0.0; v.len()]);
        for (i, f) in v.iter().enumerate() { acc[i] += *f as f64 / n * w; }
    }
    for (k, v) in sums {
        let n = v.iter().map(|f| f * f).sum::<f64>().sqrt().max(1e-9);
        println!("{k}\t{}", v.iter().map(|f| format!("{:.5}", f / n)).collect::<Vec<_>>().join(","));
    }
}
