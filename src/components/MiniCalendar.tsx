import { useMemo, useState } from "react";
import { Meeting } from "../api";

/** "2026-12-07" in local time. */
export const dayKey = (ts: number) => { const d = new Date(ts * 1000); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`; };
/** "2026-12" in local time. */
export const monthKey = (ts: number) => dayKey(ts).slice(0, 7);
export const monthLabel = (key: string) => { const [y, m] = key.split("-").map(Number); return new Date(y, m - 1, 1).toLocaleDateString(undefined, { month: "long", year: "numeric" }); };
export const dayLabel = (key: string) => { const [y, m, d] = key.split("-").map(Number); return new Date(y, m - 1, d).toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric", year: "numeric" }); };

/** A small month calendar; days with recordings get dots (one per meeting, up to three). */
export function MiniCalendar({ meetings, day, onPick }: { meetings: Meeting[]; day: string | null; onPick: (day: string | null) => void }) {
  const counts = useMemo(() => { const c: Record<string, number> = {}; for (const m of meetings) { const k = dayKey(m.createdAt); c[k] = (c[k] ?? 0) + 1; } return c; }, [meetings]);
  const today = dayKey(Date.now() / 1000);
  const [shown, setShown] = useState(() => { const d = day ? new Date(day + "T12:00") : new Date(); return { y: d.getFullYear(), m: d.getMonth() }; });
  // follow the picked day to its month
  const [lastDay, setLastDay] = useState(day);
  if (day !== lastDay) { setLastDay(day); if (day) { const [y, m] = day.split("-").map(Number); if (y !== shown.y || m - 1 !== shown.m) setShown({ y, m: m - 1 }); } }
  const first = new Date(shown.y, shown.m, 1);
  const startPad = first.getDay();
  const days = new Date(shown.y, shown.m + 1, 0).getDate();
  const cells: (number | null)[] = [...Array(startPad).fill(null), ...Array.from({ length: days }, (_, i) => i + 1)];
  while (cells.length % 7) cells.push(null);
  const key = (d: number) => `${shown.y}-${String(shown.m + 1).padStart(2, "0")}-${String(d).padStart(2, "0")}`;
  const monthTotal = Object.entries(counts).filter(([k]) => k.startsWith(key(1).slice(0, 7))).reduce((a, [, n]) => a + n, 0);
  const step = (n: number) => setShown(s => { const d = new Date(s.y, s.m + n, 1); return { y: d.getFullYear(), m: d.getMonth() }; });
  const weekdays = Array.from({ length: 7 }, (_, i) => new Date(2026, 1, 1 + i).toLocaleDateString(undefined, { weekday: "narrow" })); // Feb 1 2026 is a Sunday
  return <div className="minical">
    <div className="minical-head">
      <button className="link" title="Previous month" onClick={() => step(-1)}>‹</button>
      <span title={monthTotal ? `${monthTotal} meeting${monthTotal === 1 ? "" : "s"}` : "No meetings"}>{first.toLocaleDateString(undefined, { month: "short", year: "numeric" })}</span>
      <button className="link" title="Next month" onClick={() => step(1)}>›</button>
    </div>
    <div className="minical-grid">
      {weekdays.map((w, i) => <span key={`w${i}`} className="wd">{w}</span>)}
      {cells.map((d, i) => {
        if (!d) return <span key={i} />;
        const k = key(d), n = counts[k] ?? 0;
        return <button key={i} className={`d ${n ? "has" : ""} ${k === today ? "today" : ""} ${k === day ? "on" : ""}`} disabled={!n}
          title={n ? `${dayLabel(k)} — ${n} meeting${n === 1 ? "" : "s"}` : undefined} onClick={() => onPick(k === day ? null : k)}>
          {d}{n > 0 && <span className="dots">{"•".repeat(Math.min(3, n))}</span>}
        </button>;
      })}
    </div>
  </div>;
}
