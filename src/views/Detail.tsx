import { useEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { save, confirm } from "@tauri-apps/plugin-dialog";
import { api, Meeting, NameSuggestions, SpeakerSample, ActionItem, Detail, Template, clock, duration, dateText, speakerName, errText, approx } from "../api";
import { Markdown, wordCount } from "../components/Markdown";
import { MindMap } from "../components/MindMap";
import { AskView } from "./Ask";
import { Ctx, statusLabel } from "../App";
import { PeopleSelect } from "./Record";

const SPK_COLORS = ["#2f6fde", "#d9480f", "#2b8a3e", "#ae3ec9", "#0c8599", "#c2255c", "#e67700", "#5c940d", "#364fc7", "#a61e4d", "#087f5b", "#862e9c", "#1864ab", "#bf5b04", "#495057"];
export const spkColor = (key?: string | null) => {
  if (!key) return "var(--muted)";
  if (key === "ME") return SPK_COLORS[0]; if (key === "REMOTE") return SPK_COLORS[1];
  const n = Number(key.replace(/\D/g, "")) || 1; return SPK_COLORS[(n - 1) % SPK_COLORS.length];
};
const keyOrder = (a: string, b: string) => (Number(a.replace(/\D/g, "")) || 0) - (Number(b.replace(/\D/g, "")) || 0) || a.localeCompare(b);
/** Consecutive lines by the same person, joined — how the final transcript is copied and exported. */
export const turnsText = (d: Detail) => {
  const out: string[] = []; let last: string | null | undefined = undefined;
  for (const s of d.segments) {
    const sp = d.meeting.speakersState === "ignored" ? null : s.speaker;
    if (sp !== last || !out.length) { out.push(`[${clock(s.start)}] ${speakerName(sp, d.speakers) ? speakerName(sp, d.speakers) + ": " : ""}${s.text}`); last = sp; }
    else out[out.length - 1] += " " + s.text;
  }
  return out.join("\n\n");
};

const TABS = ["TL;DR", "Summary", "Transcript", "Action Items", "Ask AI", "Mind Map", "Notes"] as const;
type Tab = typeof TABS[number];

/** Renders Markdown into the print area and opens the system print dialog (→ Save as PDF). */
export async function printDoc(title: string, subtitle: string, md: string) {
  const { createRoot } = await import("react-dom/client");
  const el = document.getElementById("print-root")!;
  const root = createRoot(el);
  root.render(<div className="printdoc"><h1>{title}</h1><div className="sub">{subtitle}</div><Markdown md={md} /></div>);
  await new Promise(r => setTimeout(r, 150));
  try { await invoke("print_page"); } catch { window.print(); }
  setTimeout(() => root.unmount(), 1000);
}

export function MeetingDetail({ id, ctx, onDeleted }: { id: string; ctx: Ctx; onDeleted: () => void }) {
  const [d, setD] = useState<Detail | null>(null);
  const [tab, setTab] = useState<Tab>("TL;DR");
  const [title, setTitle] = useState("");
  const [showExport, setShowExport] = useState(false);
  const audio = useRef<HTMLAudioElement>(null);
  const [time, setTime] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [rate, setRate] = useState(1);
  const [peaks, setPeaks] = useState<number[]>([]);
  const [est, setEst] = useState<number | null>(null);
  const stopAt = useRef<number | null>(null);

  const load = () => api.detail(id).then(x => { setD(x); setTitle(x.meeting.title); });
  useEffect(() => { load(); api.peaks(id).then(setPeaks).catch(() => {}); }, [id]);
  useEffect(() => { load(); }, [ctx.meetings]);
  useEffect(() => { if (d && ["recorded", "interrupted", "queued", "failed"].includes(d.meeting.status)) api.estimate(id).then(e => setEst(e.seconds)).catch(() => {}); }, [d?.meeting.status, d?.meeting.duration]);
  useEffect(() => { if (audio.current) audio.current.playbackRate = rate; }, [rate]);
  if (!d) return <div className="center muted">Loading…</div>;
  const m = d.meeting;
  const busy = ctx.progress.meetingId === id;
  const queued = ctx.progress.queued.includes(id);
  const hasLlm = !!ctx.sys && true;
  const seek = (t: number) => { if (audio.current) { stopAt.current = null; audio.current.currentTime = t; audio.current.play(); } };
  /** Plays one stretch (a speaker sample) and stops by itself. */
  const playClip = (a: number, b: number) => { if (audio.current) { audio.current.currentTime = a; stopAt.current = Math.min(b, a + 15); audio.current.play(); } };
  const save_ = async (patch: Partial<typeof m>) => { await api.save({ ...m, ...patch }); await ctx.reload(); };
  const dur = audio.current?.duration && isFinite(audio.current.duration) ? audio.current.duration : m.duration;

  return <div className="detailwrap">
    <div className="dhead">
      <div className="titlerow">
        <input className="title" value={title} onChange={e => setTitle(e.target.value)} onBlur={() => title.trim() && title !== m.title && save_({ title: title.trim(), titleUserSet: true })} />
        <button className="icon" title="Favorite" onClick={() => save_({ isFavorite: !m.isFavorite })}>{m.isFavorite ? "★" : "☆"}</button>
        <button onClick={() => setShowExport(true)}>Export…</button>
        <MoreMenu d={d} ctx={ctx} onDeleted={onDeleted} save_={save_} />
      </div>
      <div className="muted small"><DateEdit m={m} ctx={ctx} /> · {duration(m.duration)} · {m.source === "imported" ? m.originalFileName : m.source.startsWith("transcript") ? `Transcript: ${m.originalFileName ?? "imported"}` : "Recorded"}{m.stereoSources ? " · Me + remote" : ""}</div>
      <TagEditor tags={m.tags} onChange={tags => save_({ tags })} />
      <MeetingContext m={m} hasNotes={d.summaries.length > 0} onSave={context => save_({ context })} onRewrite={() => api.process(m.id, "summarize", m.templateId)} />
      {(busy || queued || m.status === "recorded") && ((busy ? ctx.progress.etaSeconds : est) ?? 0) > 1800 &&
        <div className="tip">⏾ This will take about {approx((busy ? ctx.progress.etaSeconds : est) ?? 0)} — fine to leave running overnight. Keep the computer plugged in; it stays awake while processing (closing a laptop lid may still put it to sleep).</div>}
      {busy ? <div className="notice"><div className="bar wide"><div style={{ width: `${ctx.progress.fraction * 100}%` }} /></div><span>{ctx.progress.stage}</span>{ctx.progress.etaSeconds ? <span className="muted small">about {approx(ctx.progress.etaSeconds)} left</span> : null}<span className="local" title="The computer is kept awake until processing finishes.">🔒 on this computer · staying awake</span><button onClick={() => api.cancel(id)}>Cancel</button></div>
        : queued ? <div className="notice">Queued — another meeting is being processed. <button onClick={() => api.cancel(id)}>Cancel</button></div>
        : m.status === "recorded" ? <div className="notice">This recording hasn't been transcribed yet.{est ? ` Estimated time on this computer: about ${approx(est)}.` : ""} <button className="primary" onClick={() => api.process(id, "full")}>Transcribe & Summarize</button></div>
        : m.status === "interrupted" ? <div className="notice warn">{m.statusDetail || "Processing was interrupted."} <button className="primary" onClick={() => api.process(id, "full")}>Resume</button></div>
        : m.status === "failed" ? <div className="notice err">{m.statusDetail} <button className="primary" onClick={() => api.process(id, "full")}>Retry</button>{d.segments.length > 0 && <button onClick={() => api.process(id, "summarize", m.templateId)}>Retry Summary Only</button>}</div>
        : m.status === "transcribed" ? <div className="notice">{m.statusDetail || "Transcript ready — no AI summary yet."} <button className="primary" onClick={() => api.process(id, "summarize", m.templateId)}>Summarize</button></div>
        : null}
    </div>
    {d.audioPath && <div className="player">
      <audio ref={audio} src={convertFileSrc(d.audioPath)} onTimeUpdate={e => { const t = e.currentTarget.currentTime; setTime(t); if (stopAt.current !== null && t >= stopAt.current) { stopAt.current = null; e.currentTarget.pause(); } }} onPlay={() => setPlaying(true)} onPause={() => setPlaying(false)} preload="metadata" />
      <button className="icon" onClick={() => audio.current && (audio.current.currentTime -= 10)}>↺10</button>
      <button className="play" onClick={() => audio.current && (playing ? audio.current.pause() : audio.current.play())}>{playing ? "❚❚" : "▶"}</button>
      <button className="icon" onClick={() => audio.current && (audio.current.currentTime += 10)}>10↻</button>
      <span className="mono">{clock(time)}</span>
      <Waveform peaks={peaks} progress={dur ? time / dur : 0} marks={dur ? d.highlights.map(h => h.time / dur) : []} onSeek={f => seek(f * dur)} />
      <span className="mono muted">{clock(dur)}</span>
      <select value={rate} onChange={e => setRate(Number(e.target.value))}>{[0.75, 1, 1.25, 1.5, 1.75, 2].map(r => <option key={r} value={r}>{r}×</option>)}</select>
    </div>}
    {m.status === "naming" && !busy && !queued ? <div className="tabbody"><NameSpeakers key={d.segments.length} d={d} ctx={ctx} playClip={playClip} playing={playing} /></div> : <>
    <div className="tabs">{TABS.map(t => <button key={t} className={tab === t ? "active" : ""} onClick={() => setTab(t)}>{t}</button>)}</div>
    <div className="tabbody">
      {tab === "TL;DR" && <TldrTab d={d} ctx={ctx} reload={load} />}
      {tab === "Summary" && <SummaryTab d={d} ctx={ctx} reload={load} seek={seek} />}
      {tab === "Transcript" && <TranscriptTab d={d} reload={load} seek={seek} time={time} busy={busy} />}
      {tab === "Action Items" && <ActionsTab d={d} reload={load} seek={seek} />}
      {tab === "Ask AI" && <AskView ctx={ctx} meetingId={id} onSeek={seek} />}
      {tab === "Mind Map" && <MindMapTab d={d} ctx={ctx} reload={load} />}
      {tab === "Notes" && <NotesTab d={d} reload={load} seek={seek} />}
    </div></>}
    {showExport && <ExportModal d={d} onClose={() => setShowExport(false)} ctx={ctx} />}
  </div>;
}

function MoreMenu({ d, ctx, onDeleted, save_ }: { d: Detail; ctx: Ctx; onDeleted: () => void; save_: (p: any) => Promise<void> }) {
  const [open, setOpen] = useState(false);
  const m = d.meeting;
  return <div className="menuwrap"><button onClick={() => setOpen(!open)}>⋯</button>{open && <div className="menu" onMouseLeave={() => setOpen(false)}>
    <button onClick={() => { api.process(m.id, d.audioPath ? "full" : "summarize", m.templateId); setOpen(false); }}>{d.audioPath ? "Transcribe & Summarize" : "Summarize"}</button>
    {d.audioPath && <button onClick={async () => { setOpen(false);
      if (!await confirm("Re-transcribe this meeting from the beginning and rebuild its summary and TL;DR? Edits to the transcript will be replaced.")) return;
      const clean = await confirm("Clean up the audio first (noise reduction + speech EQ)?", { okLabel: "Clean Up Audio", cancelLabel: "Use Audio As Is" });
      await api.save({ ...m, enhanceAudio: clean ? 1 : 2 }); api.process(m.id, "transcribe"); }}>Re-transcribe from Beginning…</button>}
    {m.speakersState === "ignored"
      ? <button onClick={async () => { setOpen(false); await api.speakersMode(m.id, false, false); ctx.reload(); }}>Show Speakers</button>
      : <button onClick={async () => { setOpen(false); const rewrite = d.summaries.length > 0 && await confirm("Ignore speakers for this meeting? The transcript and notes will focus on the information, not who said it.\n\nRewrite the summary and TL;DR without speaker names now?", { okLabel: "Rewrite Notes", cancelLabel: "Just Hide Names" }); await api.speakersMode(m.id, true, rewrite); ctx.reload(); }}>Ignore Speakers (Just the Information)</button>}
    <div className="menulabel">Move to collection</div>
    <button onClick={() => save_({ collectionId: null })}>None</button>
    {ctx.collections.map(c => <button key={c.id} onClick={() => save_({ collectionId: c.id })}>{c.name}{m.collectionId === c.id ? " ✓" : ""}</button>)}
    <hr />
    <button onClick={() => save_({ isArchived: !m.isArchived })}>{m.isArchived ? "Unarchive" : "Archive"}</button>
    {d.audioPath && <button onClick={() => invoke("plugin:opener|reveal_item_in_dir", { path: d.audioPath })}>Show Audio File</button>}
    <button className="danger" onClick={async () => { if (await confirm(`Delete “${m.title}” permanently? The audio and everything generated from it will be removed.`, { kind: "warning" })) { await api.remove(m.id); onDeleted(); ctx.reload(); } }}>Delete…</button>
  </div>}</div>;
}

function TagEditor({ tags, onChange }: { tags: string[]; onChange: (t: string[]) => void }) {
  const [v, setV] = useState("");
  return <div className="tags">{tags.map(t => <span key={t} className="tag">#{t} <a onClick={() => onChange(tags.filter(x => x !== t))}>×</a></span>)}
    <input placeholder="Add tag" value={v} onChange={e => setV(e.target.value)} onKeyDown={e => { if (e.key === "Enter" && v.trim()) { onChange([...new Set([...tags, v.trim().replace(/^#/, "")])]); setV(""); } }} /></div>;
}

function Waveform({ peaks, progress, marks, onSeek }: { peaks: number[]; progress: number; marks: number[]; onSeek: (f: number) => void }) {
  return <div className="wave" onClick={e => { const r = e.currentTarget.getBoundingClientRect(); onSeek((e.clientX - r.left) / r.width); }}>
    {peaks.length ? peaks.map((p, i) => <div key={i} className={i / peaks.length <= progress ? "on" : ""} style={{ height: `${Math.max(4, p * 100)}%` }} />)
      : <div className="track"><div style={{ width: `${progress * 100}%` }} /></div>}
    {marks.map((m, i) => <span key={`m${i}`} className="mark" style={{ left: `${m * 100}%` }} />)}
  </div>;
}

function TldrTab({ d, ctx, reload }: { d: Detail; ctx: Ctx; reload: () => void }) {
  const [busy, setBusy] = useState(false); const [err, setErr] = useState(""); const [edit, setEdit] = useState<string | null>(null);
  const md = d.tldr?.markdown;
  const gen = async () => { setBusy(true); setErr(""); try { await api.tldr(d.meeting.id); reload(); } catch (e) { setErr(errText(e)); } setBusy(false); };
  if (!md) return <div className="empty">
    <h3>No TL;DR yet</h3>
    <p className="muted">{d.summaries.length ? "Create a one-page TL;DR from this meeting's notes. It takes a few seconds and runs on this computer." : d.segments.length ? "The TL;DR is written automatically together with the full summary." : "The TL;DR is written automatically with the summary once the meeting is transcribed."}</p>
    {d.summaries.length > 0 ? <button className="primary" disabled={busy} onClick={gen}>{busy ? "Writing…" : "Create TL;DR"}</button>
      : d.segments.length > 0 && <button className="primary" onClick={() => api.process(d.meeting.id, "summarize", d.meeting.templateId)}>Generate Summary & TL;DR</button>}
    {err && <p className="errtext">{err}</p>}
  </div>;
  const words = wordCount(edit ?? md);
  return <div>
    <div className="toolbar">
      <b>TL;DR</b><span className={words <= 300 ? "muted small" : "warntext small"}>{words} words · {words <= 300 ? "fits on one page" : "longer than one page"}</span>
      {busy && <span className="muted small">Writing on this computer…</span>}{err && <span className="errtext small">{err}</span>}
      <div className="grow" />
      {edit === null ? <>
        <button disabled={busy || !d.summaries.length} onClick={gen}>Regenerate</button>
        <button onClick={() => setEdit(md)}>Edit</button>
        <button onClick={() => navigator.clipboard.writeText(md)}>Copy</button>
        <button className="primary" onClick={() => printDoc(d.meeting.title, `${dateText(d.meeting.createdAt)} · ${duration(d.meeting.duration)}`, md)}>One-Page PDF</button>
      </> : <><button onClick={() => setEdit(null)}>Cancel</button><button className="primary" onClick={async () => { await api.saveTldr(d.meeting.id, edit, d.tldr?.model ?? ""); setEdit(null); reload(); }}>Save</button></>}
    </div>
    <div className="page">
      <h2 className="pagetitle">{d.meeting.title}</h2><div className="muted small">{dateText(d.meeting.createdAt)} · {duration(d.meeting.duration)}</div><hr />
      {edit === null ? <Markdown md={md} /> : <textarea className="editor" value={edit} onChange={e => setEdit(e.target.value)} />}
    </div>
    <p className="muted small center">Generated on this computer by {d.tldr?.model}. See the Summary tab for full details.</p>
  </div>;
}

function SummaryTab({ d, ctx, reload, seek }: { d: Detail; ctx: Ctx; reload: () => void; seek: (t: number) => void }) {
  const [templates, setTemplates] = useState<Template[]>([]);
  const [tpl, setTpl] = useState(d.meeting.templateId);
  const [shown, setShown] = useState(0);
  const [edit, setEdit] = useState<string | null>(null);
  useEffect(() => { api.templates().then(setTemplates); }, []);
  const s = d.summaries[shown] ?? d.summaries[0];
  const queued = ctx.progress.meetingId === d.meeting.id || ctx.progress.queued.includes(d.meeting.id);
  return <div>
    <div className="toolbar">
      <select value={tpl} onChange={e => setTpl(e.target.value)}>{templates.map(t => <option key={t.id} value={t.id}>{t.name}</option>)}</select>
      <button className="primary" disabled={!d.segments.length || queued} onClick={() => api.process(d.meeting.id, "summarize", tpl)}>{d.summaries.length ? "Regenerate" : "Generate Summary"}</button>
      <div className="grow" />
      {d.summaries.length > 1 && <select value={shown} onChange={e => setShown(Number(e.target.value))}>{d.summaries.map((x, i) => <option key={x.id} value={i}>{x.templateName} — {dateText(x.createdAt)}</option>)}</select>}
      {s && (edit === null ? <><button onClick={() => setEdit(s.markdown)}>Edit</button><button onClick={() => navigator.clipboard.writeText(s.markdown)}>Copy</button>
        <button onClick={() => printDoc(d.meeting.title, `${dateText(d.meeting.createdAt)} · ${duration(d.meeting.duration)}`, s.markdown)}>PDF</button></>
        : <><button onClick={() => setEdit(null)}>Cancel</button><button className="primary" onClick={async () => { await api.updateSummary(d.meeting.id, s.id, edit); setEdit(null); reload(); }}>Save</button></>)}
    </div>
    {s ? <div className="doc">{edit === null ? <Markdown md={s.markdown} onSeek={seek} /> : <textarea className="editor tall" value={edit} onChange={e => setEdit(e.target.value)} />}
      <p className="muted small">Generated on this computer by {s.modelName} · {s.templateName}. AI notes can contain mistakes — check important details against the transcript.</p></div>
      : <div className="empty"><h3>No summary yet</h3><p className="muted">{d.segments.length ? "Choose a template and click Generate Summary." : "Transcribe the meeting first; the summary is created automatically afterwards."}</p></div>}
  </div>;
}

function TranscriptTab({ d, reload, seek, time, busy }: { d: Detail; reload: () => void; seek: (t: number) => void; time: number; busy: boolean }) {
  const [q, setQ] = useState(""); const [editing, setEditing] = useState<number | null>(null); const [draft, setDraft] = useState("");
  const [follow, setFollow] = useState(true); const [names, setNames] = useState(d.speakers); const [showSp, setShowSp] = useState(false);
  const keys = useMemo(() => { const k = new Set([...d.segments.map(s => s.speaker).filter(Boolean) as string[], ...Object.keys(d.speakers)]); return k.size ? [...k].sort(keyOrder) : ["S1", "S2"]; }, [d]);
  const [people, setPeople] = useState(d.meeting.numSpeakers || 0);
  const [heardNote, setHeardNote] = useState("");
  const [canDetect, setCanDetect] = useState(false);
  useEffect(() => { api.speakersAvailable().then(setCanDetect).catch(() => {}); }, []);
  const current = useMemo(() => { let c = -1; d.segments.forEach(s => { if (s.start <= time + 0.05) c = s.id; }); return c; }, [d.segments, time]);
  useEffect(() => { if (follow && editing === null && !q && current >= 0) document.getElementById(`seg-${current}`)?.scrollIntoView({ block: "center", behavior: "smooth" }); }, [current]);
  const list = q ? d.segments.filter(s => s.text.toLowerCase().includes(q.toLowerCase())) : d.segments;
  const setSpeaker = async (segId: number, key: string | null) => { await api.segment(d.meeting.id, segId, { speaker: key, setSpeaker: true }); reload(); };
  if (!d.segments.length) return <div className="empty"><h3>{busy ? "Transcribing…" : "No transcript yet"}</h3><p className="muted">{busy ? "Text appears when the first part is finished. Long meetings are processed in 10-minute parts." : "Transcription runs on this computer with the local Whisper model."}</p></div>;
  return <div>
    {d.meeting.source === "transcript-estimated" && <div className="tip">Times are estimated from speaking pace — the imported file had no timestamps.</div>}
    <div className="toolbar">
      <input className="search" placeholder="Find in transcript" value={q} onChange={e => setQ(e.target.value)} />{q && <span className="muted small">{list.length} found</span>}
      <label className="small"><input type="checkbox" checked={follow} onChange={e => setFollow(e.target.checked)} /> Follow playback</label>
      <div className="grow" />
      {d.meeting.speakersState === "ignored" ? <span className="muted small" title="Change in the ⋯ menu">Speakers ignored — just the information</span>
        : <button onClick={() => setShowSp(!showSp)}>Speakers</button>}
      <button onClick={() => navigator.clipboard.writeText(turnsText(d))}>Copy</button>
    </div>
    {showSp && <div className="panel">
      <p className="muted small">Rename speakers here. To fix a single line, pick the right person in the menu at the start of that line.</p>
      {keys.map(k => <div key={k} className="spk"><span className="dot" style={{ background: spkColor(k) }} /><input placeholder={speakerName(k, {}) ?? k} value={names[k] ?? ""} onChange={e => setNames({ ...names, [k]: e.target.value })} />
        <span className="muted small">{d.segments.filter(s => s.speaker === k).length} lines</span></div>)}
      <button onClick={async () => { const h = await api.speakerSuggestions(d.meeting.id); if (!h.names.length) { setHeardNote("Nobody in this transcript says their name (like “I'm Sarah” or “my name is…”)."); return; }
        setNames(n => { const out = { ...n }; for (const x of h.names) out[x.key] = x.name; return out; }); setHeardNote(`Filled in ${h.names.length} name${h.names.length > 1 ? "s" : ""} people said about themselves — check, then Save Names.`); }}>Use Names People Said</button>
      {heardNote && <p className="muted small">{heardNote}</p>}
      <button className="primary" onClick={async () => { for (const k of keys) await api.speaker(d.meeting.id, k, names[k]?.trim() || (speakerName(k, {}) ?? k)); setShowSp(false); reload(); }}>Save Names</button>
      {canDetect && d.audioPath && <div className="redetect">
        <b>Tell the voices apart automatically</b>
        <p className="muted small">Listens to the recording again and labels every line with who said it, then asks you for names. Replaces the speaker labels on all lines (your text edits are kept).</p>
        <PeopleSelect value={people} onChange={setPeople} />
        <button disabled={busy} onClick={async () => { await api.speakersRedetect(d.meeting.id, people); setShowSp(false); }}>Find Speakers</button>
      </div>}
    </div>}
    <div className="segs">{list.map((s, i) => <div key={s.id} id={`seg-${s.id}`} className={`seg ${s.id === current ? "cur" : ""} ${!q && i > 0 && list[i - 1].speaker === s.speaker ? "cont" : "turn"}`}>
      <a className="stamp" onClick={() => seek(s.start)}>{clock(s.start)}</a>
      {d.meeting.speakersState !== "ignored" && <select className="who" style={{ color: spkColor(s.speaker), borderColor: s.speaker ? spkColor(s.speaker) : undefined }} value={s.speaker ?? ""} onChange={e => e.target.value === "__new" ? setSpeaker(s.id, `S${Math.max(0, ...keys.filter(k => /^S\d+$/.test(k)).map(k => Number(k.slice(1)))) + 1}`) : setSpeaker(s.id, e.target.value || null)}>
        <option value="">Speaker?</option>{keys.map(k => <option key={k} value={k}>{speakerName(k, d.speakers)}</option>)}<option value="__new">New speaker…</option>
      </select>}
      {editing === s.id ? <div className="grow"><textarea className="editor" value={draft} onChange={e => setDraft(e.target.value)} />
          <button onClick={() => setEditing(null)}>Cancel</button><button className="primary" onClick={async () => { if (draft.trim()) await api.segment(d.meeting.id, s.id, { text: draft.trim() }); setEditing(null); reload(); }}>Save</button></div>
        : <div className="segtext" onDoubleClick={() => { setEditing(s.id); setDraft(s.text); }} title="Double-click to edit">{s.text}
          {s.text !== s.originalText && <a className="small muted" title={`Original: ${s.originalText}`} onClick={async () => { await api.segment(d.meeting.id, s.id, { revert: true }); reload(); }}> (edited — revert)</a>}</div>}
    </div>)}</div>
  </div>;
}

function ActionsTab({ d, reload, seek }: { d: Detail; reload: () => void; seek: (t: number) => void }) {
  const [task, setTask] = useState("");
  const add = async () => { if (!task.trim()) return; await api.saveAction({ id: crypto.randomUUID(), meetingId: d.meeting.id, task: task.trim(), owner: "", due: "", priority: "", done: false, notes: "" }); setTask(""); reload(); };
  return <div>
    <div className="toolbar"><input className="search" placeholder="Add an action item…" value={task} onChange={e => setTask(e.target.value)} onKeyDown={e => e.key === "Enter" && add()} /><button onClick={add}>Add</button></div>
    {d.actions.length === 0 ? <div className="empty"><h3>No action items</h3><p className="muted">Tasks mentioned in the meeting are extracted automatically with the AI summary. Owners and due dates appear only when they were actually stated.</p></div>
      : d.actions.map(a => <ActionRow key={a.id + a.done} a={a} onChange={reload} onSeek={seek} />)}
  </div>;
}

export function ActionRow({ a, onChange, onSeek, meetingTitle, onOpen }: { a: ActionItem; onChange: () => void; onSeek?: (t: number) => void; meetingTitle?: string; onOpen?: () => void }) {
  const [x, setX] = useState(a); const [open, setOpen] = useState(false);
  const save = async (v: ActionItem) => { setX(v); await api.saveAction(v); onChange(); };
  return <div className="action">
    <div className="arow"><input type="checkbox" checked={x.done} onChange={e => save({ ...x, done: e.target.checked })} />
      <div className="grow"><div className={x.done ? "done" : ""}>{x.task}</div>
        <div className="muted small">👤 {x.owner || "No owner"} · 📅 {x.due || "No due date"}{x.priority && ` · ⚑ ${x.priority}`}
          {x.sourceTime != null && onSeek && <> · <a className="stamp" onClick={() => onSeek(x.sourceTime!)}>{clock(x.sourceTime)}</a></>}
          {meetingTitle && <> · <a onClick={onOpen}>{meetingTitle}</a></>}</div></div>
      <button className="icon" onClick={() => setOpen(!open)}>{open ? "▴" : "✎"}</button></div>
    {open && <div className="aedit">
      <input value={x.task} onChange={e => setX({ ...x, task: e.target.value })} placeholder="Task" />
      <input value={x.owner} onChange={e => setX({ ...x, owner: e.target.value })} placeholder="Owner (not specified)" />
      <input value={x.due} onChange={e => setX({ ...x, due: e.target.value })} placeholder="Due (not specified)" />
      <select value={x.priority} onChange={e => setX({ ...x, priority: e.target.value })}><option value="">No priority</option><option value="high">High</option><option value="medium">Medium</option><option value="low">Low</option></select>
      <input value={x.notes} onChange={e => setX({ ...x, notes: e.target.value })} placeholder="Notes" />
      <div><button className="danger" onClick={async () => { await api.deleteAction(x.id, x.meetingId); onChange(); }}>Delete</button><button className="primary" onClick={() => { save(x); setOpen(false); }}>Save</button></div>
    </div>}
  </div>;
}

function MindMapTab({ d, ctx, reload }: { d: Detail; ctx: Ctx; reload: () => void }) {
  const [busy, setBusy] = useState(false); const [err, setErr] = useState("");
  const gen = async () => { setBusy(true); setErr(""); try { await api.mindmap(d.meeting.id); reload(); } catch (e) { setErr(errText(e)); } setBusy(false); };
  return <div>
    <div className="toolbar"><button className="primary" disabled={busy || !d.segments.length} onClick={gen}>{d.mindmap ? "Regenerate" : "Generate Mind Map"}</button>
      {busy && <span className="muted small">Building on this computer…</span>}{err && <span className="errtext small">{err}</span>}</div>
    {d.mindmap ? <MindMap root={d.mindmap} name={d.meeting.title} /> : <div className="empty"><h3>Mind map</h3><p className="muted">Turn this meeting's notes into a visual map of topics, decisions and tasks. Click a branch to expand or collapse it; drag to pan; scroll to zoom.</p></div>}
  </div>;
}

function NotesTab({ d, reload, seek }: { d: Detail; reload: () => void; seek: (t: number) => void }) {
  const [notes, setNotes] = useState(d.meeting.userNotes);
  const dirty = notes !== d.meeting.userNotes;
  return <div className="notesgrid">
    <div><div className="toolbar"><b>My Notes</b><div className="grow" />{dirty && <button className="primary" onClick={async () => { await api.save({ ...d.meeting, userNotes: notes }); reload(); }}>Save</button>}</div>
      <p className="muted small">Notes typed during the recording, or add more now. They are given to the AI when it writes the summary.</p>
      <textarea className="editor tall" value={notes} onChange={e => setNotes(e.target.value)} /></div>
    <div><b>Highlights</b>
      {d.highlights.length === 0 && <p className="muted small">Use the Highlight button while recording to mark important moments.</p>}
      {d.highlights.map(h => <div key={h.id} className="hl"><a className="stamp" onClick={() => seek(h.time)}>{clock(h.time)}</a> {h.label}
        <a className="muted" onClick={async () => { await api.deleteHighlight(h.id); reload(); }}> ×</a></div>)}</div>
  </div>;
}

function ExportModal({ d, onClose, ctx }: { d: Detail; onClose: () => void; ctx: Ctx }) {
  const [content, setContent] = useState("summary"); const [format, setFormat] = useState("pdf");
  const m = d.meeting;
  const names: Record<string, string> = { tldr: "TLDR", summary: "Notes", transcript: "Transcript", actions: "Action Items", everything: "Notes and Transcript" };
  const go = async () => {
    try {
      if (format === "pdf") { const md = await api.exportMarkdown(m.id, content); const body = md.split("\n").slice(4).join("\n"); await printDoc(m.title, `${dateText(m.createdAt)} · ${duration(m.duration)}`, body); onClose(); return; }
      if (format === "audio") { const ext = m.audioFile.split(".").pop(); const p = await save({ defaultPath: `${m.title}.${ext}` }); if (p) { await api.exportAudio(m.id, p); onClose(); } return; }
      const p = await save({ defaultPath: `${m.title.replace(/[\\/:*?"<>|]/g, "-")} - ${names[content]}.${format}`, filters: [{ name: format.toUpperCase(), extensions: [format] }] });
      if (p) { await api.exportFile(m.id, content, format, p); ctx.toast("Exported."); onClose(); }
    } catch (e) { ctx.toast(errText(e)); }
  };
  return <div className="modalbg" onClick={onClose}><div className="modal" onClick={e => e.stopPropagation()}>
    <h3>Export “{m.title}”</h3>
    <label>Content <select value={content} onChange={e => setContent(e.target.value)}>
      <option value="tldr">TL;DR (one page)</option><option value="summary">AI Summary</option><option value="transcript">Full Transcript</option><option value="actions">Action Items</option><option value="everything">Summary + Transcript</option></select></label>
    <label>Format <select value={format} onChange={e => setFormat(e.target.value)}>
      <option value="pdf">PDF (print → Save as PDF)</option><option value="docx">Word (.docx)</option><option value="md">Markdown (.md)</option><option value="txt">Plain text (.txt)</option>
      <option value="srt">Subtitles (.srt)</option><option value="vtt">WebVTT (.vtt)</option>{d.audioPath && <option value="audio">Original audio</option>}</select></label>
    {(format === "srt" || format === "vtt") && <p className="muted small">Subtitle files always contain the timed transcript.</p>}
    <div className="row-end"><button onClick={async () => { navigator.clipboard.writeText(await api.exportMarkdown(m.id, content)); ctx.toast("Copied."); }}>Copy to Clipboard</button><div className="grow" />
      <button onClick={onClose}>Cancel</button><button className="primary" onClick={go}>Export…</button></div>
  </div></div>;
}

/** The naming step: shown after the voices are told apart, before the notes are written. */
type Clip = { start: number; end: number; text: string };
function NameSpeakers({ d, ctx, playClip, playing }: { d: Detail; ctx: Ctx; playClip: (a: number, b: number) => void; playing: boolean }) {
  // Samples are moments when only this voice is talking (found while telling the voices apart), so you hear
  // one person, not crosstalk. Voices that only ever talk over others get the longest line instead, marked unclear.
  const [solo, setSolo] = useState<SpeakerSample[] | null>(null);
  useEffect(() => { api.speakerSamples(d.meeting.id).then(setSolo).catch(() => setSolo([])); }, [d.meeting.id, d.segments.length]);
  const stats = useMemo(() => {
    const by: Record<string, { key: string; total: number; first: number; samples: Clip[]; clear: boolean }> = {};
    for (const s of d.segments) {
      if (!s.speaker) continue;
      const b = by[s.speaker] ??= { key: s.speaker, total: 0, first: s.start, samples: [], clear: false };
      b.total += s.end - s.start; b.samples.push(s);
    }
    for (const b of Object.values(by)) {
      const clean = (solo ?? []).filter(x => x.key === b.key);
      if (clean.length) { b.samples = clean; b.clear = true; }
      else b.samples = [...b.samples].filter(x => x.text.split(" ").length >= 4).sort((x, y) => (y.end - y.start) - (x.end - x.start)).slice(0, 3)
        .map(x => ({ start: x.start, end: Math.min(x.end, x.start + 8), text: x.text }));
    }
    // clear voices first, in the order they were heard; voices only heard in crosstalk last
    return Object.values(by).sort((a, b) => Number(b.clear || !solo?.length) - Number(a.clear || !solo?.length) || a.first - b.first);
  }, [d.segments, solo]);
  const hasSolo = !!solo?.length;
  // Voice-print similarity between voices (0–1): ≥ 0.85 almost certainly one person, ≥ 0.70 sounds similar.
  const [sim, setSim] = useState<[string, string, number][]>([]);
  useEffect(() => { api.speakerSimilar(d.meeting.id).then(setSim).catch(() => {}); }, [d.meeting.id, d.segments.length]);
  const closest = (k: string) => sim.filter(([a, b]) => a === k || b === k).map(([a, b, s]) => ({ other: a === k ? b : a, score: s }))
    .sort((x, y) => y.score - x.score)[0];
  const [now, setNow] = useState<string | null>(null);
  const talk = stats.reduce((a, b) => a + b.total, 0) || 1;
  const [names, setNames] = useState<Record<string, string>>(d.speakers);
  const [same, setSame] = useState<Record<string, string>>({});
  const [known, setKnown] = useState<string[]>([]);
  const [people, setPeople] = useState(d.meeting.numSpeakers || 0);
  const [sample, setSample] = useState<Record<string, number>>({});
  const [busy, setBusy] = useState(false);
  const [heard, setHeard] = useState<NameSuggestions>({ names: [], samePerson: [] });
  useEffect(() => { api.knownSpeakerNames().then(setKnown).catch(() => {}); }, []);
  // People from the voice library: their names fill the boxes; other voices that are the same person are joined.
  const [recog, setRecog] = useState<[string, string, number][]>([]);
  const [remember, setRemember] = useState(true);
  useEffect(() => {
    api.speakerRecognized(d.meeting.id).then(r => {
      setRecog(r);
      setNames(n => { const out = { ...n }; for (const [k, name] of r) if (!name.startsWith("=") && !out[k]?.trim()) out[k] = name; return out; });
      setSame(m => { const out = { ...m }; for (const [k, name] of r) if (name.startsWith("=") && !out[k]) out[k] = name.slice(1); return out; });
    }).catch(() => {});
  }, [d.meeting.id]);
  // Names people said about themselves ("I'm Sarah") fill the boxes; they stay editable.
  useEffect(() => {
    api.speakerSuggestions(d.meeting.id).then(h => {
      setHeard(h);
      setNames(n => { const out = { ...n }; for (const s of h.names) if (!out[s.key]?.trim()) out[s.key] = s.name; return out; });
      setSame(m => { const out = { ...m }; for (const [from, into] of h.samePerson) if (!out[from]) out[from] = into; return out; });
    }).catch(() => {});
  }, [d.meeting.id]);
  useEffect(() => {
    if (!sim.length) return;
    setSame(m => {
      const out = { ...m };
      for (const [a, b, s] of sim) {
        if (s < 0.85 || out[a] || out[b]) continue;
        const na = (names[a] ?? "").trim().toLowerCase(), nb = (names[b] ?? "").trim().toLowerCase();
        if (na && nb && na !== nb) continue;              // they introduced themselves as different people
        const [from, into] = (stats.find(x => x.key === a)?.first ?? 0) > (stats.find(x => x.key === b)?.first ?? 0) ? [a, b] : [b, a];
        out[from] = into;
      }
      return out;
    });
  }, [sim]);
  const root = (k: string) => { let r = k; const seen = new Set<string>(); while (same[r] && !seen.has(r)) { seen.add(r); r = same[r]; } return r; };
  const finish = async (skipped: boolean) => {
    setBusy(true);
    try {
      const merges: Record<string, string> = {}; const out: Record<string, string> = {};
      for (const b of stats) { const r = root(b.key); if (r !== b.key) merges[b.key] = r; }
      for (const b of stats) { const n = names[b.key]?.trim(); if (!n) continue; const r = root(b.key); if (!out[r] || r === b.key) out[r] = n; }
      await api.speakersConfirm(d.meeting.id, skipped ? {} : out, skipped ? {} : merges, skipped, remember);
      ctx.reload();
    } catch (e) { ctx.toast(errText(e)); setBusy(false); }
  };
  const playing_ = (k: string, i: number) => { const x = stats.find(b => b.key === k)!.samples[i]; if (x) { setSample({ ...sample, [k]: i }); setNow(k); playClip(x.start, x.end); } };
  return <div className="namecard">
    <h2>Who's talking?</h2>
    <p className="muted">{stats.length === 1 ? "One voice was found." : `${stats.length} different voices were found.`} Press ▶ to hear a short clip, type that person's name, and the notes will say who said what.
      {hasSolo ? " Each clip is a moment when only that voice is talking." : ""} If two entries are the same person, choose them under “Same person as”.</p>
    {recog.some(r => !r[1].startsWith("=")) && <div className="tip">🎙 Recognized from your voice library: {recog.filter(r => !r[1].startsWith("=")).map(r => r[1]).join(", ")}{recog.some(r => r[1].startsWith("=")) ? " — and other voices that are the same people are joined to them" : ""}. Check with ▶, then save.</div>}
    {heard.names.length > 0 && <div className="tip">🗣 {heard.names.length === 1 ? "One person" : `${heard.names.length} people`} said their name — {heard.names.length === 1 ? "it's" : "they're"} filled in below{heard.samePerson.length ? ", and voices that gave the same name are marked as the same person" : ""}. Check {heard.names.length === 1 ? "it" : "them"}, then save.</div>}
    {(() => { const n = new Set(heard.names.map(h => h.name.toLowerCase())).size;
      return n >= 2 && n < stats.length && <div className="tip">{n} people introduced themselves and {stats.length} voices were found. If everyone introduced themselves, some people were split in two — join them with “Same person as…”, or
        <button className="link" disabled={busy} onClick={async () => { setBusy(true); await api.speakersRedetect(d.meeting.id, n).catch(e => ctx.toast(errText(e))); }}>find speakers again for {n} people</button>.</div>; })()}
    {(() => {
      const brief = stats.filter(b => b.total < Math.max(30, 0.03 * talk) && !same[b.key] && closest(b.key));
      return stats.length > 2 && brief.length > 0 && <div className="tip">{brief.length === 1 ? "One voice talks" : `${brief.length} voices talk`} only briefly — usually someone already listed, caught at an odd moment.
        <button className="link" onClick={() => setSame(m => { const out = { ...m }; for (const b of brief) { const c = closest(b.key); if (c) out[b.key] = c.other; } return out; })}>Join {brief.length === 1 ? "it" : "each"} to the voice {brief.length === 1 ? "it sounds" : "they sound"} most like</button> (you can still change it below).</div>;
    })()}
    <datalist id="known-names">{known.map(n => <option key={n} value={n} />)}</datalist>
    <div className="namegrid">{stats.map((b, idx) => {
      const merged = !!same[b.key];
      const i = sample[b.key] ?? 0; const x = b.samples[i];
      const firstUnclear = hasSolo && !b.clear && (idx === 0 || stats[idx - 1].clear);
      return <div key={b.key} className={`nameitem ${merged ? "merged" : ""} ${hasSolo && !b.clear ? "unclear" : ""} ${now === b.key && playing ? "nowplaying" : ""}`}>
        {firstUnclear && <div className="unclearhead">Only heard while others were talking — often not a separate person. Join it with “Same person as…” if you recognise it, or leave it blank.</div>}
        <div className="namehead"><span className="dot" style={{ background: spkColor(b.key) }} /><b>{speakerName(b.key, {})}</b>
          <span className="muted small">{approx(b.total)} · {Math.round(100 * b.total / talk)}% of the talking · first at {clock(b.first)}</span></div>
        {x ? <div className="sample"><button className="icon" title={b.clear ? "Play a moment when only this voice is talking" : "Play (other voices may be talking too)"} onClick={() => playing_(b.key, i)}>{now === b.key && playing ? "🔊" : "▶"}</button>
          <span>“{x.text.length > 180 ? x.text.slice(0, 180) + "…" : x.text}” <span className="muted small not-italic">{clock(x.start)} · {Math.round(x.end - x.start)} s</span></span>
          {b.samples.length > 1 && <button className="link small" onClick={() => playing_(b.key, (i + 1) % b.samples.length)}>another clip</button>}</div>
          : <div className="muted small">Only very short phrases.</div>}
        <div className="namerow">
          <input list="known-names" autoFocus={idx === 0} disabled={merged} placeholder={merged ? "" : "Name (e.g. Pastor Dave)"} value={merged ? "" : names[b.key] ?? ""}
            onChange={e => setNames({ ...names, [b.key]: e.target.value })} onKeyDown={e => { if (e.key === "Enter") { const n = e.currentTarget.closest(".nameitem")?.nextElementSibling?.querySelector("input"); n ? (n as HTMLInputElement).focus() : finish(false); } }} />
          {stats.length > 1 && <select value={same[b.key] ?? ""} onChange={e => setSame({ ...same, [b.key]: e.target.value })}>
            <option value="">Same person as…</option>
            {stats.filter(o => o.key !== b.key && root(o.key) !== b.key).map(o => <option key={o.key} value={o.key}>{names[o.key]?.trim() || speakerName(o.key, {})}</option>)}
          </select>}
        </div>
        {(() => { const c = closest(b.key); if (!c || merged || same[c.other] === b.key) return null;
          const label = names[c.other]?.trim() || speakerName(c.other, {});
          if (c.score >= 0.70) return <div className="heard small">Sounds {c.score >= 0.85 ? "like the same person as" : "similar to"} {label} ({Math.round(c.score * 100)}% alike) <button className="link small" onClick={() => setSame({ ...same, [b.key]: c.other })}>Same person</button></div>;
          if (b.total < Math.max(30, 0.03 * talk)) return <div className="heard small">Brief voice — closest match: {label} ({Math.round(c.score * 100)}% alike) <button className="link small" onClick={() => setSame({ ...same, [b.key]: c.other })}>Same person</button></div>;
          return null; })()}
        {(() => { const r = recog.find(x => x[0] === b.key); if (!r || merged) return null;
          return <div className="heard small">🎙 Sounds like {r[1].startsWith("=") ? (names[r[1].slice(1)]?.trim() || speakerName(r[1].slice(1), {})) : r[1]} from your voice library ({Math.round(r[2] * 100)}% match)</div>; })()}
        {(() => { const h = heard.names.find(n => n.key === b.key); return h && <div className="heard small"><button className="icon" title="Play where they said it" onClick={() => playClip(Math.max(0, h.time - 0.3), h.time + 6)}>▶</button>
          Heard at {clock(h.time)}: “{h.quote.length > 120 ? h.quote.slice(0, 120) + "…" : h.quote}”</div>; })()}
      </div>;
    })}</div>
    <div className="namefoot">
      <button className="primary big" disabled={busy} onClick={() => finish(false)}>Save Names &amp; Write Notes</button>
      <button disabled={busy} onClick={() => finish(true)}>Skip — keep “Speaker 1, 2…”</button>
      <label className="small remember" title="The app learns what each named person sounds like and recognizes them in later meetings. Stays on this computer."><input type="checkbox" checked={remember} onChange={e => setRemember(e.target.checked)} /> Remember these voices</label>
      <button disabled={busy} onClick={async () => { setBusy(true); await api.speakersMode(d.meeting.id, true, false).catch(e => ctx.toast(errText(e))); ctx.reload(); }}>Ignore Speakers — Just the Information</button>
      <div className="grow" />
      <details><summary className="small">Wrong number of people?</summary>
        <PeopleSelect value={people} onChange={setPeople} />
        <button disabled={busy} onClick={async () => { setBusy(true); await api.speakersRedetect(d.meeting.id, people).catch(e => ctx.toast(errText(e))); }}>Find Speakers Again</button>
      </details>
    </div>
    {playing && <p className="muted small">Playing a sample — it stops by itself.</p>}
  </div>;
}

/** The meeting's date — when it was recorded. Click to correct it. */
function DateEdit({ m, ctx }: { m: Meeting; ctx: Ctx }) {
  const [edit, setEdit] = useState<string | null>(null);
  const local = (ts: number) => { const d = new Date(ts * 1000); const p = (n: number) => String(n).padStart(2, "0"); return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}T${p(d.getHours())}:${p(d.getMinutes())}`; };
  const why: Record<string, string> = { file: "Date saved inside the recording", name: "Date taken from the file name", "file-time": "Date from the file (when it was saved)",
    import: "No recording date found — this is when it was added", manual: "Date you set", recorded: "Recorded in this app" };
  const save = async () => { if (edit) { const t = new Date(edit).getTime() / 1000; if (isFinite(t)) { await api.setMeetingDate(m.id, t); ctx.reload(); } } setEdit(null); };
  if (edit !== null) return <input type="datetime-local" className="dateedit" autoFocus value={edit} onChange={e => setEdit(e.target.value)} onBlur={save}
    onKeyDown={e => { if (e.key === "Enter") save(); if (e.key === "Escape") setEdit(null); }} />;
  return <button className="link datebtn" title={`${why[m.dateSource] ?? "Meeting date"} — click to change`} onClick={() => setEdit(local(m.createdAt))}>{dateText(m.createdAt)}{m.dateSource === "import" ? " (added)" : ""}</button>;
}

/** "What was this meeting for?" — the user's words, given to the AI with the transcript. */
function MeetingContext({ m, hasNotes, onSave, onRewrite }: { m: Meeting; hasNotes: boolean; onSave: (c: string) => void; onRewrite: () => void }) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState(m.context ?? "");
  const [offer, setOffer] = useState(false);
  if (open) return <div className="ctxedit">
    <textarea rows={3} autoFocus value={text} onChange={e => setText(e.target.value)}
      placeholder="e.g. Weekly creative team meeting: planning Christmas program social posts and next year's generic sermon series. “Chris” means Chris Stephens unless it's Chris Velasic." />
    <div className="toolbar">
      <button className="primary" onClick={() => { const t = text.trim(); onSave(t); setOffer(hasNotes && t !== (m.context ?? "").trim()); setOpen(false); }}>Save</button>
      <button onClick={() => { setText(m.context ?? ""); setOpen(false); }}>Cancel</button>
    </div>
  </div>;
  if (!m.context) return <button className="link small ctxbtn" onClick={() => setOpen(true)}>＋ What was this meeting for? <span className="muted">(helps the AI read it)</span></button>;
  return <div className="small ctxline"><span className="muted">About this meeting:</span> {m.context} <button className="link small" onClick={() => setOpen(true)}>Edit</button>
    {offer && <button className="small" onClick={() => { setOffer(false); onRewrite(); }}>Rewrite the notes with this</button>}</div>;
}
