// Shapes the play log into the two charts the History tab draws: a timeline whose grain
// follows what is selected, and a weekday-by-hour profile of that same selection.
//
// Everything here buckets by *local* time. `played_at` is UTC, which is the right thing to
// store and the wrong thing to chart — "what time do I listen" is a question about the clock
// on the wall, and a UTC hour column would smear every answer by the offset, then smear it
// differently either side of a daylight-saving boundary. So the hour and the calendar day
// both come from the local getters on `Date`, and the dense day list walks local midnights
// rather than adding 86,400,000 ms at a time.
//
// The ladder is: all time (one bar per week) -> a month (one bar per day) -> a week (one bar
// per day). There is deliberately no hour-grained timeline: the profile already carries the
// hour dimension at every rung, and a bar per hour would be mostly ones and zeroes.

import type { Play } from "./api";
import { bareId } from "./metricsCalc";

/** One local calendar day. Days with no plays are still present — a day off is signal, and
 *  dropping it would silently compress the timeline. */
export interface DayBucket {
  /** Local calendar day as YYYY-MM-DD, which sorts and range-compares as a string. */
  iso: string;
  /** 0 = Monday, matching the profile's row order. */
  dow: number;
  /** 24 counts by local hour. */
  hours: number[];
  total: number;
}

export type Selection =
  | { level: "all" }
  | { level: "month"; key: string } // YYYY-MM
  | { level: "week"; key: string }; // YYYY-MM-DD of the Monday

export interface Bar {
  /** What clicking this bar selects, or null at the bottom of the ladder. */
  into: Selection | null;
  /** Human name for the bucket, used in the tooltip. */
  label: string;
  /** Axis label, or "" for a column that gets none. */
  tick: string;
  value: number;
}

export interface Timeline {
  grain: "week" | "day";
  bars: Bar[];
  /** The ceiling the bars are drawn against. */
  scale: number;
}

export interface Profile {
  /** [dow][hour]: plays, or mean plays per occurrence of that weekday when averaged. */
  grid: number[][];
  max: number;
}

export interface TopTrack {
  /** A raw uri as the log recorded it, so it can go straight to the player. */
  id: string;
  title: string;
  artists: string[];
  count: number;
  inLibrary: boolean;
}

const pad = (n: number) => String(n).padStart(2, "0");

export function localDayIso(d: Date): string {
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** YYYY-MM-DD back to a local midnight. `new Date(iso)` reads a bare date as UTC and lands
 *  on the previous day for anyone west of Greenwich, which would shift every bucket. */
export function fromDayIso(iso: string): Date {
  const [y, m, d] = iso.split("-").map(Number);
  return new Date(y, m - 1, d);
}

export function mondayOf(iso: string): string {
  const d = fromDayIso(iso);
  d.setDate(d.getDate() - ((d.getDay() + 6) % 7));
  return localDayIso(d);
}

function addDays(iso: string, n: number): string {
  const d = fromDayIso(iso);
  d.setDate(d.getDate() + n);
  return localDayIso(d);
}

function blank(iso: string): DayBucket {
  return { iso, dow: (fromDayIso(iso).getDay() + 6) % 7, hours: new Array<number>(24).fill(0), total: 0 };
}

/** Spotify did not exist in 2005 and a play cannot be tomorrow. The log is untrusted — it
 *  can be hand-edited or cloned from anywhere — and the dense day list below is sized from
 *  the first and last timestamp, so without this one stray year would allocate for ever. */
function plausible(t: number, now: number): boolean {
  return t >= Date.UTC(2006, 0, 1) && t <= now + 86_400_000;
}

/**
 * Every local day from the first play to the last, in order, with no gaps.
 *
 * Plays whose timestamp won't parse, or falls outside the plausible window, are left out
 * rather than thrown on: one bad line in a log of thousands should cost that line, not the
 * whole tab. The caller can spot it by comparing the bucket totals against `plays.length`.
 */
export function buildDays(plays: Play[], now = Date.now()): DayBucket[] {
  const byIso = new Map<string, DayBucket>();
  let lo = "";
  let hi = "";
  for (const p of plays) {
    const d = new Date(p.played_at);
    const t = d.getTime();
    if (Number.isNaN(t) || !plausible(t, now)) continue;
    const iso = localDayIso(d);
    let b = byIso.get(iso);
    if (!b) {
      b = blank(iso);
      byIso.set(iso, b);
    }
    b.hours[d.getHours()]++;
    b.total++;
    if (lo === "" || iso < lo) lo = iso;
    if (hi === "" || iso > hi) hi = iso;
  }
  if (lo === "") return [];
  const out: DayBucket[] = [];
  for (let iso = lo; iso <= hi; iso = addDays(iso, 1)) out.push(byIso.get(iso) ?? blank(iso));
  return out;
}

export function selectedDays(days: DayBucket[], sel: Selection): DayBucket[] {
  if (sel.level === "all") return days;
  if (sel.level === "month") return days.filter((d) => d.iso.startsWith(`${sel.key}-`));
  const end = addDays(sel.key, 7);
  return days.filter((d) => d.iso >= sel.key && d.iso < end);
}

const dayLabel = (iso: string) =>
  fromDayIso(iso).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });

export const monthLabel = (key: string) =>
  fromDayIso(`${key}-01`).toLocaleDateString(undefined, { month: "long", year: "numeric" });

export const weekLabel = (key: string) =>
  `week of ${fromDayIso(key).toLocaleDateString(undefined, { day: "numeric", month: "short" })}`;

export const weekdayName = (dow: number) =>
  // 2024-01-01 was a Monday, so dow maps straight onto the month's first seven days.
  new Date(2024, 0, 1 + dow).toLocaleDateString(undefined, { weekday: "short" });

function weekBars(days: DayBucket[]): Bar[] {
  const out: Bar[] = [];
  let cur = "";
  let ticked = "";
  for (const d of days) {
    const key = mondayOf(d.iso);
    if (key !== cur) {
      cur = key;
      // A week straddling two months belongs to its Monday's month, so the ladder stays
      // predictable: the bar you clicked is always inside the month you land on.
      const month = key.slice(0, 7);
      out.push({
        into: { level: "month", key: month },
        label: weekLabel(key),
        tick: month === ticked ? "" : fromDayIso(key).toLocaleDateString(undefined, { month: "short" }),
        value: 0,
      });
      ticked = month;
    }
    out[out.length - 1].value += d.total;
  }
  return out;
}

function dayBars(days: DayBucket[], level: "month" | "week"): Bar[] {
  return days.map((d) => {
    const n = Number(d.iso.slice(8));
    return {
      into: level === "month" ? { level: "week" as const, key: mondayOf(d.iso) } : null,
      label: dayLabel(d.iso),
      tick: level === "week" ? weekdayName(d.dow) : n === 1 || n % 7 === 0 ? String(n) : "",
      value: d.total,
    };
  });
}

/**
 * The bars for a selection, and the ceiling to draw them against.
 *
 * Day-grained charts share one ceiling — the busiest day in the whole log — at every rung.
 * Renormalising per selection is the obvious thing and it is wrong: it makes a dead week
 * look exactly as busy as a heavy one, which throws away most of the point of drilling in.
 */
export function timeline(days: DayBucket[], sel: Selection): Timeline {
  if (sel.level === "all") {
    const bars = weekBars(days);
    return { grain: "week", bars, scale: Math.max(1, ...bars.map((b) => b.value)) };
  }
  return {
    grain: "day",
    bars: dayBars(selectedDays(days, sel), sel.level),
    scale: Math.max(1, ...days.map((d) => d.total)),
  };
}

/**
 * Plays by weekday and hour.
 *
 * `averaged` divides each row by how many of that weekday the selection covered, which is
 * what turns a six-month range into "a typical week" instead of a sum nobody can read. At
 * week level it is off: the selection holds one of each weekday, so the average is the
 * count, and saying "average" about a single week would be a lie about the same numbers.
 */
export function profile(days: DayBucket[], averaged: boolean): Profile {
  const grid = Array.from({ length: 7 }, () => new Array<number>(24).fill(0));
  const seen = new Array<number>(7).fill(0);
  for (const d of days) {
    seen[d.dow]++;
    for (let h = 0; h < 24; h++) grid[d.dow][h] += d.hours[h];
  }
  if (averaged) {
    for (let i = 0; i < 7; i++) {
      if (seen[i] === 0) continue;
      for (let h = 0; h < 24; h++) grid[i][h] /= seen[i];
    }
  }
  return { grid, max: Math.max(0.01, ...grid.flat()) };
}

/** 0 for an empty cell, else 1-5 into the colour ramp. Zero gets its own step so "none" and
 *  "barely any" never share a shade. */
export function heatStep(v: number, max: number): number {
  if (v <= 0) return 0;
  return Math.min(5, Math.floor((v / max) * 5) + 1);
}

/**
 * The most played tracks within a set of days, keyed by bare id so a relinked uri and the
 * catalog one it points at count as the same song rather than splitting the total.
 */
export function topTracks(plays: Play[], within: Set<string>, limit: number): TopTrack[] {
  const byId = new Map<string, TopTrack>();
  for (const p of plays) {
    const d = new Date(p.played_at);
    if (Number.isNaN(d.getTime()) || !within.has(localDayIso(d))) continue;
    const key = bareId(p.track_id);
    const seen = byId.get(key);
    if (seen) {
      seen.count++;
      seen.inLibrary = seen.inLibrary || p.in_library;
      continue;
    }
    byId.set(key, {
      id: p.track_id,
      title: p.title || p.track_id,
      artists: p.artists,
      count: 1,
      inLibrary: p.in_library,
    });
  }
  return [...byId.values()]
    .sort((a, b) => b.count - a.count || a.title.localeCompare(b.title))
    .slice(0, limit);
}
