import { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, RecStatus, clock, errText } from "../api";
import { Ctx } from "../App";

const SOURCES = [
  { id: "microphone", label: "Microphone only", help: "In-person meetings, voice memos, external microphones." },
  { id: "system", label: "Computer audio only", help: "Audio playing on this computer (Zoom, Meet, Teams, videos) — without your voice." },
  { id: "both", label: "Microphone + computer audio", help: "Online meetings: your voice and the other participants, labeled “Me” and “Remote participants”." },
];

export function RecordView({ ctx }: { ctx: Ctx }) {
  const [st, setSt] = useState<RecStatus>({ active: false, paused: false, elapsed: 0, micLevel: 0, systemLevel: 0 });
  const [devices, setDevices] = useState<string[]>([]);
  const [title, setTitle] = useState("");
  const [notes, setNotes] = useState("");
  const [label, setLabel] = useState("");
  const [hls, setHls] = useState<[number, string][]>([]);
  const [consent, setConsent] = useState(false);
  const [saving, setSaving] = useState(false);
  const [bars, setBars] = useState<number[]>(Array(48).fill(0));
  const [people, setPeople] = useState(0);
  const [ignore, setIgnore] = useState(!ctx.settings.identifySpeakers);
  const [enhance, setEnhance] = useState(ctx.settings.enhanceAudio);
  const s = ctx.settings;
  const timer = useRef<number>();

  useEffect(() => {
    api.devices().then(setDevices);
    const tick = () => api.recStatus().then(x => { setSt(x); setBars(b => [...b.slice(1), Math.max(x.micLevel, x.systemLevel)]); });
    tick(); timer.current = window.setInterval(tick, 150);
    return () => clearInterval(timer.current);
  }, []);

  const start = async () => {
    setConsent(false);
    try { await api.recStart(title.trim() || `Recording — ${new Date().toLocaleString()}`, s.recordingSource, s.inputDevice || null, people, ignore, enhance); setNotes(""); setHls([]); }
    catch (e) { ctx.toast(errText(e)); }
  };
  const stop = async () => {
    setSaving(true);
    try { const id = await api.recStop(notes, hls); setTitle(""); ctx.open(id); }
    catch (e) { ctx.toast(errText(e)); }
    setSaving(false);
  };
  const sysOk = ctx.sys?.systemAudio;

  if (saving) return <div className="page-pad"><h1>Saving the recording…</h1></div>;
  if (st.active) return <div className="page-pad narrow">
    <div className="card center">
      <div className={`recdot ${st.paused ? "paused" : ""}`}>{st.paused ? "PAUSED" : "● RECORDING"}</div>
      <div className="bigtime">{clock(st.elapsed)}</div>
      <div className="bars">{bars.map((b, i) => <div key={i} style={{ height: `${Math.max(4, b * 100)}%` }} />)}</div>
      {s.recordingSource !== "system" && <Meter label="Microphone" v={st.micLevel} />}
      {s.recordingSource !== "microphone" && <Meter label="Computer audio" v={st.systemLevel} />}
      <div className="row-center">
        <button className="big" onClick={() => api.recPause(!st.paused)}>{st.paused ? "▶ Resume" : "❚❚ Pause"}</button>
        <button className="big stop" onClick={stop}>■ Stop & Save</button>
      </div>
      {st.warning && <p className="warntext">{st.warning}</p>}
      <p className="muted small">The computer is kept awake while recording. On a laptop, keep the lid open and plug it in for long meetings.</p>
    </div>
    <div className="card">
      <div className="toolbar"><b>Notes</b><div className="grow" />
        <input placeholder="Highlight label (optional)" value={label} onChange={e => setLabel(e.target.value)} />
        <button disabled={st.paused} onClick={() => { setHls([...hls, [st.elapsed, label.trim() || "Highlight"]]); setLabel(""); }}>★ Highlight</button></div>
      <textarea className="editor" rows={8} value={notes} onChange={e => setNotes(e.target.value)} placeholder="Type notes during the meeting. They're saved with it and given to the AI for the summary." />
      {hls.map(([t, l], i) => <div key={i} className="small">★ {clock(t)} {l}</div>)}
    </div>
  </div>;

  return <div className="page-pad narrow">
    <h1>New Recording</h1>
    <div className="card">
      <input className="bigin" placeholder="Meeting title (optional — AI can suggest one)" value={title} onChange={e => setTitle(e.target.value)} />
      <h4>What do you want to record?</h4>
      {SOURCES.map(x => <label key={x.id} className={`choice ${x.id !== "microphone" && !sysOk ? "disabled" : ""}`}>
        <input type="radio" disabled={x.id !== "microphone" && !sysOk} checked={s.recordingSource === x.id} onChange={() => ctx.setSettings({ ...s, recordingSource: x.id })} />
        <div><b>{x.label}</b><div className="muted small">{x.id !== "microphone" && !sysOk ? "Not available on this system in this version yet." : x.help}</div></div></label>)}
      {s.recordingSource !== "system" && <label>Microphone <select value={s.inputDevice} onChange={e => ctx.setSettings({ ...s, inputDevice: e.target.value })}>
        <option value="">System default</option>{devices.map(d => <option key={d}>{d}</option>)}</select></label>}
      <AudioChoice on={enhance} setOn={setEnhance} />
      <SpeakerChoice ignore={ignore} setIgnore={setIgnore} people={people} setPeople={setPeople} />
    </div>
    <div className="center">
      <button className="recbtn" title="Start recording" onClick={() => s.consentDismissed ? start() : setConsent(true)}><span /></button>
      <div className="big">Record</div>
      <p className="muted small">A recording indicator stays visible while recording. Please make sure everyone knows they are being recorded.</p>
    </div>
    {consent && <div className="modalbg"><div className="modal">
      <h3>Recording consent</h3>
      <p>Many places require that everyone in a conversation agrees to be recorded. Please tell participants you are recording and follow the laws and policies that apply to you.</p>
      <p className="muted">OpenMeeting Notes never records secretly, and everything stays on this computer.</p>
      <label><input type="checkbox" onChange={e => ctx.setSettings({ ...s, consentDismissed: e.target.checked })} /> Don't show this again</label>
      <div className="row-end"><div className="grow" /><button onClick={() => setConsent(false)}>Cancel</button><button className="primary" onClick={start}>Start Recording</button></div>
    </div></div>}
  </div>;
}

function Meter({ label, v }: { label: string; v: number }) {
  return <div className="meter"><span>{label}</span><div><div style={{ width: `${v * 100}%` }} /></div></div>;
}

/** Per meeting: clean up the audio before transcribing (default from Settings). */
export function AudioChoice({ on, setOn }: { on: boolean; setOn: (v: boolean) => void }) {
  return <div className="speakerchoice">
    <h4>Audio clean-up</h4>
    <label className="choice"><input type="checkbox" checked={on} onChange={e => setOn(e.target.checked)} />
      <div><b>Clean up the audio first (noise reduction + speech EQ)</b><div className="muted small">Filters hum and rumble, reduces background noise, adds clarity and evens out quiet and loud voices before transcribing. Your original recording is kept. Adds a few minutes per hour of audio.</div></div></label>
  </div>;
}

/** Per meeting: name who said what, or ignore speakers and focus on the information. */
export function SpeakerChoice({ ignore, setIgnore, people, setPeople }: { ignore: boolean; setIgnore: (v: boolean) => void; people: number; setPeople: (n: number) => void }) {
  return <div className="speakerchoice">
    <h4>Who said what?</h4>
    <label className="choice"><input type="radio" checked={!ignore} onChange={() => setIgnore(false)} />
      <div><b>Name the speakers</b><div className="muted small">Voices are told apart, you type their names, and the notes say who said what.</div></div></label>
    {!ignore && <PeopleSelect value={people} onChange={setPeople} />}
    <label className="choice"><input type="radio" checked={ignore} onChange={() => setIgnore(true)} />
      <div><b>Ignore speakers — just the information</b><div className="muted small">No speaker step. The transcript and notes focus on what was said, not who said it.</div></div></label>
  </div>;
}

/** Optional head count — telling the speaker engine how many people talked makes it noticeably more accurate. */
export function PeopleSelect({ value, onChange }: { value: number; onChange: (n: number) => void }) {
  return <label className="people">People speaking <select value={value} onChange={e => onChange(Number(e.target.value))}>
    <option value={0}>Not sure — detect automatically</option>
    {Array.from({ length: 15 }, (_, i) => i + 1).map(n => <option key={n} value={n}>{n}</option>)}
  </select><span className="muted small"> Knowing the number makes telling voices apart more accurate.</span></label>;
}

export function ImportView({ ctx }: { ctx: Ctx }) {
  const { staged, setStaged } = ctx;
  const [busy, setBusy] = useState(false);
  const [people, setPeople] = useState(0);
  const [ignore, setIgnore] = useState(!ctx.settings.identifySpeakers);
  const [enhance, setEnhance] = useState(ctx.settings.enhanceAudio);
  const name = (p: string) => p.split(/[\\/]/).pop() ?? p;
  const pick = async (kind: "media" | "transcript") => {
    const r = await open({ multiple: true, filters: kind === "media"
      ? [{ name: "Audio or video", extensions: ["mp3", "wav", "m4a", "aac", "flac", "ogg", "mp4", "mov", "m4v", "webm"] }]
      : [{ name: "Transcript", extensions: ["txt", "srt", "vtt"] }] });
    const paths = (Array.isArray(r) ? r : r ? [r] : []) as string[];
    if (!paths.length) return;
    if (kind === "media") setStaged({ ...staged, media: [...staged.media, ...paths.filter(p => !staged.media.includes(p))] });
    else setStaged({ ...staged, texts: [...staged.texts, ...paths.filter(p => !staged.texts.includes(p))] });
  };
  const remove = (kind: "media" | "texts", p: string) => setStaged({ ...staged, [kind]: staged[kind].filter(x => x !== p) });
  const { media, texts } = staged;
  const paired = media.length === 1 && texts.length === 1;
  const total = media.length + texts.length;
  const plan = paired
    ? "The transcript and recording become one meeting. Transcription is skipped (faster) and the audio is kept for playback" + (!ignore ? " and used to tell the speakers apart." : ".")
    : total > 1 ? `Each file becomes its own meeting${media.length ? "; recordings are transcribed on this computer" : ""}${texts.length ? "; transcripts skip straight to the notes" : ""}. To combine a recording with its transcript, add one of each.`
    : media.length ? `The recording will be transcribed on this computer${enhance ? " after cleaning up the audio" : ""}${!ignore ? ", then you'll be asked to name the speakers" : ""}, then summarized. Add its transcript too to skip transcription.`
    : texts.length ? "The transcript will go straight to the notes. Add its recording too if you want playback."
    : "";
  const analyze = async () => {
    setBusy(true);
    try {
      let ids: string[] = [];
      if (paired) ids = await api.importTranscript(texts, media[0], people, ignore);
      else {
        if (media.length) ids = ids.concat(await api.importFiles(media, people, ignore, enhance));
        if (texts.length) ids = ids.concat(await api.importTranscript(texts, undefined, people, ignore));
      }
      setStaged({ media: [], texts: [] });
      if (ids[0]) ctx.open(ids[0]);
      ctx.reload();
    } catch (e) { ctx.toast(errText(e)); } finally { setBusy(false); }
  };
  const List = ({ kind, items }: { kind: "media" | "texts"; items: string[] }) => items.length ? <ul className="staged">
    {items.map(p => <li key={p}><span title={p}>{name(p)}</span><button className="link" onClick={() => remove(kind, p)} title="Remove">✕</button></li>)}
  </ul> : null;
  return <div className="page-pad narrow center">
    <h1>Import</h1>
    <p className="muted">Add a recording, its transcript, or both — then press Analyze.</p>
    <div className="card">
      <h3>Audio or video</h3>
      <p className="muted">MP3, WAV, M4A, AAC, FLAC, OGG, MP4 and MOV. Video is converted to audio on this computer.</p>
      <List kind="media" items={media} />
      <button className={media.length ? "big" : "primary big"} onClick={() => pick("media")}>{media.length ? "Add Another…" : "Choose Audio or Video…"}</button>
    </div>
    <div className="card">
      <h3>A finished transcript <span className="muted small">(optional)</span></h3>
      <p className="muted">A text file (.txt) or subtitles (.srt, .vtt). Timestamps and speaker names
        (like “[00:01:02] Sarah: …”, or Zoom, Teams and Otter exports) are kept. With a transcript, transcription is skipped.</p>
      <List kind="texts" items={texts} />
      <button className={texts.length ? "big" : "primary big"} onClick={() => pick("transcript")}>{texts.length ? "Add Another…" : "Choose Transcript…"}</button>
    </div>
    {total > 0 && <div className="card">
      <p>{plan}</p>
      {media.length > 0 && !paired && <AudioChoice on={enhance} setOn={setEnhance} />}
      {media.length > 0 && <SpeakerChoice ignore={ignore} setIgnore={setIgnore} people={people} setPeople={setPeople} />}
      <button className="primary big" disabled={busy} onClick={analyze}>{busy ? "Importing…" : "Analyze"}</button>
      <button className="link" disabled={busy} onClick={() => setStaged({ media: [], texts: [] })} style={{ marginLeft: 12 }}>Clear</button>
    </div>}
    <p className="muted small">Tip: you can also drag files anywhere onto this window.</p>
  </div>;
}
