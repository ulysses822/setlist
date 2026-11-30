// Shapes the History tab's day buckets into the two charts it draws: a timeline whose grain
// follows what is selected, and a weekday-by-hour profile of that same selection.
//
// The bucketing itself is not here. `history.rs` reads the log, buckets it by local day and
// hour, and sends the counts — a few numbers per day, whatever the volume — because the
// alternative was shipping every play across the IPC bridge so this file could count them,
// which is megabytes of JSON per tab open once a log is a few years old. Picking the top
// tracks moved for the same reason: it needs every play, and only the backend has them.
//
// What stays is everything that works on the buckets once they arrive, which is all of the
// chart logic and none of the parsing.
//
// The ladder is: all time -> a year (one bar per month) -> a month (one bar per day) -> a
// week (one bar per day). There is deliberately no hour-grained timeline: the profile already
// carries the hour dimension at every rung, and a bar per hour would be mostly ones and
// zeroes.
//
// All time is the one rung whose grain depends on how much log there is, because it is the
// only one covering an open-ended span. A week per bar is the right read for a few months and
// falls apart on a decade — 523 bars, each under four pixels — which is not hypothetical now
// that a streaming-history import can land years of plays in one go. So it shows weeks while
// that stays legible and years beyond it, and the year rung exists to climb back down.

import type { DayBucket } from "./api";

export type { DayBucket };

export type Selection =
  | { level: "all" }
  | { level: "year"; key: string } // YYYY
  | { level: "month"; key: string } // YYYY-MM
  | { level: "week"; key: string }; // YYYY-MM-DD of the Monday

/**
 * How many week bars all-time will draw before it switches to years.
 *
 * About two years of weeks. Past that the bars are thinner than the gaps between them, and
 * the chart stops answering the question it is there for.
 */
const MAX_WEEK_BARS = 110;

export interface Bar {
  /**
   * Identity for this bar, unique within the timeline.
   *
   * Separate from `label` because the labels are not unique once the log runs to years:
   * `weekLabel` renders "week of 2 Mar", which recurs annually, and using it as a React key
   * silently reuses one bar's DOM for another's data.
   */
  key: string;
  /** What clicking this bar selects, or null at the bottom of the ladder. */
  into: Selection | null;
  /** Human name for the bucket, used in the tooltip. */
  label: string;
  /** Axis label, or "" for a column that gets none. */
  tick: string;
  value: number;
}

export interface Timeline {
  grain: "year" | "month" | "week" | "day";
  bars: Bar[];
  /** The ceiling the bars are drawn against. */
  scale: number;
}

export interface Profile {
  /** [dow][hour]: plays, or mean plays per occurrence of that weekday when averaged. */
  grid: number[][];
  max: number;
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

export function selectedDays(days: DayBucket[], sel: Selection): DayBucket[] {
  if (sel.level === "all") return days;
  // Both are prefix matches on the ISO day, which is why the keys are ISO prefixes: "2026"
  // and "2026-03" each select exactly the days whose iso starts with them.
  if (sel.level === "year" || sel.level === "month") {
    return days.filter((d) => d.iso.startsWith(`${sel.key}-`));
  }
  const end = addDays(sel.key, 7);
  return days.filter((d) => d.iso >= sel.key && d.iso < end);
}

// Built once and reused. `toLocaleDateString(undefined, {...})` constructs a fresh
// Intl.DateTimeFormat on every call, because the options literal is a new object each time,
// and these run per bar: the all-time chart labels 523 of them once an import has landed a
// decade. Measured at 48ms for that many against 2ms through cached formatters, which is
// three frames of the switch into Charts spent formatting dates.
//
// The locale and zone are read at module load, so a machine that changes either wants a
// restart before the labels agree with it — the same restart `history.rs` already needs for
// its local-day bucketing, and the same answer: this is not a setting that moves mid-session.
const fmtDayLabel = new Intl.DateTimeFormat(undefined, {
  weekday: "short",
  day: "numeric",
  month: "short",
});
const fmtMonthYear = new Intl.DateTimeFormat(undefined, { month: "long", year: "numeric" });
const fmtMonthShort = new Intl.DateTimeFormat(undefined, { month: "short" });
const fmtDayMonth = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" });
const fmtWeekday = new Intl.DateTimeFormat(undefined, { weekday: "short" });

const dayLabel = (iso: string) => fmtDayLabel.format(fromDayIso(iso));

export const monthLabel = (key: string) => fmtMonthYear.format(fromDayIso(`${key}-01`));

/** The month a `YYYY-MM` key names, without the year — the year is the rung above it. */
const shortMonth = (key: string) => fmtMonthShort.format(fromDayIso(`${key}-01`));

export const weekLabel = (key: string) => `week of ${fmtDayMonth.format(fromDayIso(key))}`;

export const weekdayName = (dow: number) =>
  // 2024-01-01 was a Monday, so dow maps straight onto the month's first seven days.
  fmtWeekday.format(new Date(2024, 0, 1 + dow));

/**
 * Sum consecutive days into one total per bucket, oldest first.
 *
 * The three coarse grains differ only in how they key a day and what they write on the axis,
 * so the grouping is shared. A running key is enough because the buckets arrive in order and
 * a group's days are contiguous — no sort, and no map to collapse afterwards.
 */
function groupTotals(days: DayBucket[], keyOf: (iso: string) => string): [string, number][] {
  const out: [string, number][] = [];
  for (const d of days) {
    const key = keyOf(d.iso);
    if (out.length === 0 || out[out.length - 1][0] !== key) out.push([key, 0]);
    out[out.length - 1][1] += d.total;
  }
  return out;
}

function weekBars(weeks: [string, number][]): Bar[] {
  let ticked = "";
  return weeks.map(([key, value]) => {
    // A week straddling two months belongs to its Monday's month, so the ladder stays
    // predictable: the bar you clicked is always inside the month you land on.
    const month = key.slice(0, 7);
    const tick = month === ticked ? "" : shortMonth(month);
    ticked = month;
    return { key, into: { level: "month", key: month }, label: weekLabel(key), tick, value };
  });
}

function monthBars(days: DayBucket[]): Bar[] {
  return groupTotals(days, (iso) => iso.slice(0, 7)).map(([key, value]) => ({
    key,
    into: { level: "month", key },
    label: monthLabel(key),
    tick: shortMonth(key),
    value,
  }));
}

function yearBars(days: DayBucket[]): Bar[] {
  return groupTotals(days, (iso) => iso.slice(0, 4)).map(([key, value]) => ({
    key,
    into: { level: "year", key },
    label: key,
    tick: key,
    value,
  }));
}

function dayBars(days: DayBucket[], level: "month" | "week"): Bar[] {
  return days.map((d) => {
    const n = Number(d.iso.slice(8));
    return {
      key: d.iso,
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
  // The coarse rungs set their own ceiling from their own bars. A year's worth of plays and a
  // day's are different quantities, so there is no shared scale to be had between them — and
  // unlike the day rungs, nothing is being compared across a zoom.
  const coarse = (grain: "year" | "month" | "week", bars: Bar[]): Timeline => ({
    grain,
    bars,
    scale: Math.max(1, ...bars.map((b) => b.value)),
  });

  if (sel.level === "all") {
    // Weeks while they are still legible, years past that. See MAX_WEEK_BARS.
    //
    // Grouped before the grain is chosen and labelled only after, because choosing needs the
    // number of weeks and not the bars. Building the bars to count them meant a decade of log
    // labelled 523 week bars and then threw every one away to draw ten year bars instead.
    const weeks = groupTotals(days, mondayOf);
    return weeks.length <= MAX_WEEK_BARS
      ? coarse("week", weekBars(weeks))
      : coarse("year", yearBars(days));
  }
  if (sel.level === "year") {
    return coarse("month", monthBars(selectedDays(days, sel)));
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

