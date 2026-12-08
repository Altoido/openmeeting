import { useCallback, useEffect, useMemo, useState } from "react";
import { MiniCalendar, dayKey, monthKey, monthLabel, dayLabel } from "./components/MiniCalendar";
import { api, listen, Update, Meeting, Collection, Progress, Settings, SysInfo, duration, dateText, errText } from "./api";
import { MeetingDetail } from "./views/Detail";
import { RecordView, ImportView } from "./views/Record";
import { ActionsView, AskView } from "./views/Ask";
import { SettingsView, SetupWizard } from "./views/Settings";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { confirm } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";

export type Page = "record" | "import" | "all" | "favorites" | "actions" | "ask" | "archive" | "settings" | `col:${string}`;

export interface Ctx {
  meetings: Meeting[]; collections: Collection[]; progress: Progress; settings: Settings; sys: SysInfo | null;
  reload: () => Promise<void>; setSettings: (s: Settings) => void; open: (id: string) => void; go: (p: Page) => void;
  toast: (msg: string) => void; showSetup: () => void;
  staged: Staged; setStaged: (s: Staged) => void;
}
export interface Staged { media: string[]; texts: string[] }
export const MEDIA_RE = /\.(mp3|wav|m4a|aac|flac|ogg|mp4|mov|m4v|webm)$/i;
export const TEXT_RE = /\.(txt|srt|vtt)$/i;

const STATUS: Record<string, string> = { recording: "Recording", recorded: "Not processed", queued: "Queued", preparing: "Preparing audio", transcribing: "Transcribing",
  summarizing: "Summarizing", identifying: "Finding speakers", naming: "Name speakers", ready: "Ready", transcribed: "Transcribed", failed: "Failed", interrupted: "Interrupted" };
export const statusLabel = (s: string) => STATUS[s] ?? s;

export default function App() {
  const [meetings, setMeetings] = useState<Meeting[]>([]);
  const [collections, setCollections] = useState<Collection[]>([]);
  const [openActions, setOpenActions] = useState(0);
  const [progress, setProgress] = useState<Progress>({ stage: "", fraction: 0, queued: [] });
  const [settings, setSettingsState] = useState<Settings | null>(null);
  const [sys, setSys] = useState<SysInfo | null>(null);
  const [page, setPage] = useState<Page>("all");
  const [selected, setSelected] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<Record<string, string>>({});
  const [sort, setSort] = useState("newest");
  const [day, setDay] = useState<string | null>(null);          // calendar filter "2026-12-07"
  const [openMonths, setOpenMonths] = useState<Record<string, boolean>>({});
  const [toastMsg, setToast] = useState<string | null>(null);
  const [setup, setSetup] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [newCol, setNewCol] = useState<string | null>(null);
  const [update, setUpdate] = useState<Update | null>(null);
  const [staged, setStaged] = useState<Staged>({ media: [], texts: [] });

  const reload = useCallback(async () => {
    const r = await api.list(); setMeetings(r.meetings); setCollections(r.collections); setOpenActions(r.openActions);
  }, []);
  const toast = useCallback((m: string) => { setToast(m); setTimeout(() => setToast(null), 6000); }, []);

  useEffect(() => {
    reload(); api.progress().then(setProgress); api.systemInfo().then(setSys);
    setTimeout(() => api.checkUpdate(false).then(setUpdate).catch(() => {}), 4000);
    api.settings().then(s => { setSettingsState(s); api.models().then(m => { if (!s.setupCompleted || !m.activeWhisper) setSetup(true); }); });
    const un = [listen("meetings-changed", () => reload()), listen<Progress>("progress", e => setProgress(e.payload))];
    const dd = getCurrentWebview().onDragDropEvent(e => {
      if (e.payload.type === "enter" || e.payload.type === "over") setDragging(true);
      else if (e.payload.type === "leave") setDragging(false);
      else if (e.payload.type === "drop") {
        setDragging(false);
        const media = e.payload.paths.filter(p => MEDIA_RE.test(p));
        const texts = e.payload.paths.filter(p => TEXT_RE.test(p));
        // Dropped files are staged on the Import page; nothing starts until "Analyze".
        if (media.length || texts.length) {
          setStaged(st => ({ media: [...st.media, ...media.filter(p => !st.media.includes(p))], texts: [...st.texts, ...texts.filter(p => !st.texts.includes(p))] }));
          setPage("import");
        }
        if (!media.length && !texts.length) toast("Drop audio (MP3, WAV, M4A, AAC, FLAC), video (MP4, MOV) or transcript (TXT, SRT, VTT) files.");
      }
    });
    return () => { un.forEach(p => p.then(f => f())); dd.then(f => f()); };
  }, [reload, toast]);

  useEffect(() => {
    if (!query.trim()) { setHits({}); return; }
    const t = setTimeout(() => api.search(query).then(r => { const h: Record<string, string> = {}; r.forEach(x => { if (!h[x.meetingId] || x.kind !== "title") h[x.meetingId] = x.snippet; }); setHits(h); }), 200);
    return () => clearTimeout(t);
  }, [query]);

  const setSettings = (s: Settings) => { setSettingsState(s); api.saveSettings(s); };
  const ctx: Ctx | null = settings ? { meetings, collections, progress, settings, sys, reload, setSettings, open: id => { setPage("all"); setSelected(id); },
    go: setPage, toast, showSetup: () => setSetup(true), staged, setStaged } : null;

  const visible = useMemo(() => {
    let l = meetings.filter(m => page === "archive" ? m.isArchived : !m.isArchived);
    if (page === "favorites") l = l.filter(m => m.isFavorite);
    if (page.startsWith("col:")) l = l.filter(m => m.collectionId === page.slice(4));
    const q = query.trim().toLowerCase();
    if (day) l = l.filter(m => dayKey(m.createdAt) === day);
    if (q) l = l.filter(m => hits[m.id] !== undefined || m.title.toLowerCase().includes(q) || m.tags.some(t => t.toLowerCase().includes(q)) || dateText(m.createdAt).toLowerCase().includes(q));
    const s = [...l];
    if (sort === "oldest") s.sort((a, b) => a.createdAt - b.createdAt); else if (sort === "title") s.sort((a, b) => a.title.localeCompare(b.title));
    else if (sort === "longest") s.sort((a, b) => b.duration - a.duration); else s.sort((a, b) => b.createdAt - a.createdAt);
    return s;
  }, [meetings, page, query, hits, sort, day]);
  // monthly groups (date sorts only); the newest month starts open, and so does the selected meeting's
  const groups = useMemo(() => {
    if (sort !== "newest" && sort !== "oldest") return null;
    const g: { key: string; items: Meeting[] }[] = [];
    for (const m of visible) { const k = monthKey(m.createdAt); if (g.length && g[g.length - 1].key === k) g[g.length - 1].items.push(m); else g.push({ key: k, items: [m] }); }
    return g;
  }, [visible, sort]);
  const newestMonth = useMemo(() => meetings.filter(m => !m.isArchived).reduce((a, m) => Math.max(a, m.createdAt), 0), [meetings]);
  const isOpen = (k: string) => !!query.trim() || !!day || (openMonths[k] ?? (k === monthKey(newestMonth) || meetings.some(m => m.id === selected && monthKey(m.createdAt) === k)));
  const pickDay = (k: string | null) => {
    setDay(k);
    if (!k) return;
    if (!(["all", "favorites", "archive"].includes(page) || page.startsWith("col:"))) setPage("all");
    const hit = meetings.filter(m => !m.isArchived && dayKey(m.createdAt) === k);
    if (hit.length === 1) setSelected(hit[0].id);
  };

  if (!ctx) return <div className="center muted">Loading…</div>;
  const isList = ["all", "favorites", "archive"].includes(page) || page.startsWith("col:");
  const nav = (p: Page, label: string, icon: string, badge?: number) =>
    <button className={`nav ${page === p ? "active" : ""}`} onClick={() => setPage(p)}><span className="ico">{icon}</span>{label}{badge ? <span className="badge">{badge}</span> : null}</button>;

  return (
    <div className="app">
      <aside className="sidebar">
        <div className="brand">OpenMeeting Notes</div>
        {nav("record", "New Recording", "●")}
        {nav("import", "Import Audio", "⤓")}
        <div className="section">Library</div>
        {nav("all", "All Meetings", "▤", meetings.filter(m => !m.isArchived).length)}
        {nav("favorites", "Favorites", "★")}
        {nav("actions", "Action Items", "☑", openActions)}
        {nav("ask", "Ask AI (All Meetings)", "✦")}
        {nav("archive", "Archive", "⌂")}
        <div className="section">Collections <button className="link" onClick={() => setNewCol("")}>＋</button></div>
        {newCol !== null && <input className="colin" autoFocus placeholder="Collection name" value={newCol} onChange={e => setNewCol(e.target.value)}
          onBlur={() => setNewCol(null)} onKeyDown={e => { if (e.key === "Enter" && newCol.trim()) { api.saveCollection({ id: crypto.randomUUID(), name: newCol.trim() }).then(reload); setNewCol(null); } if (e.key === "Escape") setNewCol(null); }} />}
        {collections.map(c => <div key={c.id} className="navrow">{nav(`col:${c.id}`, c.name, "▢")}
          <button className="link small" title="Delete collection" onClick={async () => { if (await confirm(`Delete collection “${c.name}”? Meetings are kept.`)) api.deleteCollection(c.id).then(reload); }}>×</button></div>)}
        <div className="section">Calendar {day && <button className="link small" onClick={() => setDay(null)}>Show all</button>}</div>
        <MiniCalendar meetings={meetings.filter(m => !m.isArchived)} day={day} onPick={pickDay} />
        <div className="grow" />
        {nav("settings", "Settings", "⚙")}
        <div className="local" title="Recording, transcription and AI all run on this computer. Nothing is uploaded.">🔒 On-device AI</div>
      </aside>
      <main className="main">
        {update && <div className="updatebar">
          <b>OpenMeeting Notes {update.version} is available</b><span className="muted small">You have {update.current}. Your meetings and models are kept when you update.</span>
          <div className="grow" />
          <button className="primary" onClick={() => openUrl(update.url)}>Download</button>
          <button onClick={() => setUpdate(null)}>Later</button>
          <button className="link" onClick={() => { setSettings({ ...settings!, skippedVersion: update.version }); setUpdate(null); }}>Skip this version</button>
        </div>}
        {(() => { const waiting = meetings.filter(m => m.status === "naming" && m.id !== selected);
          return waiting.length > 0 && <div className="updatebar namebar">
            <b>🗣 {waiting.length === 1 ? `“${waiting[0].title}” is` : `${waiting.length} meetings are`} waiting for speaker names</b>
            <span className="muted small">The notes are written once you name who's talking.</span>
            <div className="grow" />
            <button className="primary" onClick={() => { setPage("all"); setSelected(waiting[0].id); }}>Name Speakers</button>
          </div>; })()}
        {page === "record" && <RecordView ctx={ctx} />}
        {page === "import" && <ImportView ctx={ctx} />}
        {page === "actions" && <ActionsView ctx={ctx} />}
        {page === "ask" && <AskView ctx={ctx} meetingId={null} />}
        {page === "settings" && <SettingsView ctx={ctx} />}
        {isList && <div className="split">
          <div className="list">
            <div className="listhead">
              <input className="search" placeholder="Search titles, dates, words spoken, notes…" value={query} onChange={e => setQuery(e.target.value)} />
              <select value={sort} onChange={e => setSort(e.target.value)}><option value="newest">Newest</option><option value="oldest">Oldest</option><option value="title">Title</option><option value="longest">Longest</option></select>
            </div>
            {visible.length === 0 && <div className="empty small">{query ? "No matches. Search covers titles, dates, tags, transcripts, summaries, notes and action items." : "Recordings and imported files appear here."}</div>}
            {day && <div className="dayfilter small">Recorded {dayLabel(day)} <button className="link small" onClick={() => setDay(null)}>✕ Show all</button></div>}
            {(() => {
              const row = (m: Meeting) => <div key={m.id} className={`row ${selected === m.id ? "sel" : ""}`} onClick={() => setSelected(m.id)}>
                <div className="rowtitle">{m.isFavorite && <span className="star">★</span>}{m.title}</div>
                <div className="muted small">{dateText(m.createdAt)} · {duration(m.duration)}{m.source === "imported" ? " · imported" : ""}</div>
                <div className="rowmeta"><span className={`status s-${m.status}`}>{statusLabel(m.status)}</span>{m.tags.slice(0, 3).map(t => <span key={t} className="tag">#{t}</span>)}</div>
                {progress.meetingId === m.id && <div className="bar"><div style={{ width: `${progress.fraction * 100}%` }} /></div>}
                {hits[m.id] && <div className="snippet">{hits[m.id].replace(/[«»]/g, "")}</div>}
              </div>;
              if (!groups) return visible.map(row);
              return groups.map(g => { const open = isOpen(g.key); return <div key={g.key} className="month">
                <button className="monthhead" aria-expanded={open} onClick={() => setOpenMonths(o => ({ ...o, [g.key]: !open }))}>
                  <span className="chev">{open ? "▾" : "▸"}</span>{monthLabel(g.key)}<span className="muted small">{g.items.length}</span>
                </button>
                {open && g.items.map(row)}
              </div>; });
            })()}
          </div>
          <div className="detail">
            {selected && meetings.some(m => m.id === selected)
              ? <MeetingDetail key={selected} id={selected} ctx={ctx} onDeleted={() => setSelected(null)} />
              : <div className="empty">
                  <h2>{meetings.length ? "Select a meeting" : "Record your first meeting"}</h2>
                  <p className="muted">{meetings.length ? "Choose a meeting to see its TL;DR, summary, transcript, action items and more." : "Click New Recording, hold your meeting, then Stop. Everything is transcribed and summarized on this computer."}</p>
                  {!meetings.length && <button className="primary big" onClick={() => setPage("record")}>New Recording</button>}
                </div>}
          </div>
        </div>}
      </main>
      {setup && <SetupWizard ctx={ctx} onClose={() => setSetup(false)} />}
      {dragging && <div className="dropzone">Drop audio, video or transcript files</div>}
      {toastMsg && <div className="toast" onClick={() => setToast(null)}>{toastMsg}</div>}
    </div>
  );
}
