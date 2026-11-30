import { describe, expect, it } from "vitest";
import type { DayBucket } from "./api";
import {
  heatStep,
  localDayIso,
  mondayOf,
  profile,
  selectedDays,
  timeline,
} from "./historyStats";

/**
 * The dense day list `history.rs` sends: every local day from the first play to the last,
 * with plays placed in the hours given.
 *
 * Built here rather than derived from timestamps, because bucketing is the backend's job
 * now and these tests are about what the charts make of the buckets once they arrive.
 */
function days(from: string, to: string, at: Record<string, number[]> = {}): DayBucket[] {
  const out: DayBucket[] = [];
  const end = new Date(`${to}T00:00:00`);
  for (const d = new Date(`${from}T00:00:00`); d <= end; d.setDate(d.getDate() + 1)) {
    const iso = localDayIso(d);
    const hours = new Array<number>(24).fill(0);
    for (const h of at[iso] ?? []) hours[h]++;
    out.push({ iso, dow: (d.getDay() + 6) % 7, hours, total: hours.reduce((a, b) => a + b, 0) });
  }
  return out;
}

describe("mondayOf", () => {
  it("walks back to Monday from anywhere in the week", () => {
    expect(mondayOf("2026-09-14")).toBe("2026-09-14");
    expect(mondayOf("2026-09-20")).toBe("2026-09-14");
    expect(mondayOf("2026-09-21")).toBe("2026-09-21");
  });

  it("crosses a month boundary backwards", () => {
    expect(mondayOf("2026-10-01")).toBe("2026-09-28");
  });
});

describe("selectedDays", () => {
  const log = days("2026-08-30", "2026-10-10");

  it("takes the whole log when nothing is selected", () => {
    expect(selectedDays(log, { level: "all" })).toHaveLength(log.length);
  });

  it("takes one calendar month", () => {
    const sept = selectedDays(log, { level: "month", key: "2026-09" });
    expect(sept).toHaveLength(30);
    expect(sept[0].iso).toBe("2026-09-01");
  });

  it("takes seven days from the Monday, even across a month boundary", () => {
    expect(selectedDays(log, { level: "week", key: "2026-09-28" }).map((d) => d.iso)).toEqual([
      "2026-09-28",
      "2026-09-29",
      "2026-09-30",
      "2026-10-01",
      "2026-10-02",
      "2026-10-03",
      "2026-10-04",
    ]);
  });

  it("stops at the edges of what the log covers", () => {
    // The log opens on 30 August, so August's chart is two days, not thirty-one. Padding it
    // out would draw a month of silence the logger was never running for.
    expect(selectedDays(log, { level: "month", key: "2026-08" }).map((d) => d.iso)).toEqual([
      "2026-08-30",
      "2026-08-31",
    ]);
  });
});

describe("timeline", () => {
  const sept = days("2026-09-01", "2026-09-30", {
    "2026-09-01": [9],
    "2026-09-14": [9],
    "2026-09-15": [9, 10],
    "2026-09-30": [9],
  });

  it("groups all time into weeks that drill into their month", () => {
    const tl = timeline(sept, { level: "all" });
    expect(tl.grain).toBe("week");
    expect(tl.bars).toHaveLength(5);
    // The week of 14 September holds the 14th once and the 15th twice.
    expect(tl.bars[2].value).toBe(3);
    expect(tl.bars[2].into).toEqual({ level: "month", key: "2026-09" });
  });

  it("names each month once along the axis", () => {
    // 3 August is a Monday, so the first week opens August and nothing reaches back to July.
    const ticks = timeline(days("2026-08-03", "2026-10-31"), { level: "all" }).bars.filter(
      (b) => b.tick !== ""
    );
    expect(ticks).toHaveLength(3);
  });

  it("gives a month one bar per day, drilling into that day's week", () => {
    const tl = timeline(sept, { level: "month", key: "2026-09" });
    expect(tl.grain).toBe("day");
    expect(tl.bars).toHaveLength(30);
    expect(tl.bars[13].into).toEqual({ level: "week", key: "2026-09-14" });
    expect(tl.bars[13].value).toBe(1);
  });

  it("stops the ladder at a week", () => {
    const tl = timeline(sept, { level: "week", key: "2026-09-14" });
    expect(tl.bars).toHaveLength(7);
    expect(tl.bars.every((b) => b.into === null)).toBe(true);
  });

  it("draws every day-grained chart against the busiest day in the whole log", () => {
    // Not against the busiest day in the selection: a dead week has to look dead next to
    // the month it came out of.
    expect(timeline(sept, { level: "month", key: "2026-09" }).scale).toBe(2);
    expect(timeline(sept, { level: "week", key: "2026-09-14" }).scale).toBe(2);
  });

  // A streaming-history import can land years of plays at once, which is what the year rung
  // is for: a week per bar is 523 columns on a decade, each under four pixels wide.
  it("switches all time from weeks to years once the weeks stop being legible", () => {
    const short = timeline(days("2024-01-01", "2025-06-30"), { level: "all" });
    expect(short.grain).toBe("week");

    const long = timeline(days("2017-01-01", "2026-12-31"), { level: "all" });
    expect(long.grain).toBe("year");
    expect(long.bars).toHaveLength(10);
    expect(long.bars.map((b) => b.tick)).toEqual([
      "2017", "2018", "2019", "2020", "2021", "2022", "2023", "2024", "2025", "2026",
    ]);
  });

  it("drills from a year into its months, and from a month on down as before", () => {
    const decade = days("2017-01-01", "2026-12-31", {
      "2019-04-02": [9, 10],
      "2019-11-20": [21],
    });
    const yr = timeline(decade, { level: "all" }).bars[2];
    expect(yr.into).toEqual({ level: "year", key: "2019" });

    const months = timeline(decade, { level: "year", key: "2019" });
    expect(months.grain).toBe("month");
    expect(months.bars).toHaveLength(12);
    expect(months.bars[3].value).toBe(2); // April
    expect(months.bars[3].into).toEqual({ level: "month", key: "2019-04" });

    // And the rungs below it are untouched by the new one above.
    expect(timeline(decade, { level: "month", key: "2019-04" }).grain).toBe("day");
  });

  it("gives every bar an identity its label can't supply", () => {
    // weekLabel renders "week of 2 Mar", which recurs every year. The labels were the React
    // keys, so two years of history reused one bar's DOM for another's data.
    const twoYears = days("2024-01-01", "2025-12-31");
    for (const sel of [
      { level: "all" } as const,
      { level: "year", key: "2024" } as const,
      { level: "month", key: "2024-03" } as const,
    ]) {
      const keys = timeline(twoYears, sel).bars.map((b) => b.key);
      expect(new Set(keys).size).toBe(keys.length);
    }
  });

  it("scales a coarse rung against its own bars, not against a day", () => {
    // A year's plays and a day's are different quantities; there is nothing to compare
    // across that zoom, and sharing the day ceiling would flatten every year to nothing.
    const decade = days("2017-01-01", "2026-12-31", { "2019-04-02": [9, 10] });
    expect(timeline(decade, { level: "all" }).scale).toBe(2);
  });
});

describe("selectedDays at year level", () => {
  const twoYears = days("2024-12-30", "2025-01-02");

  it("takes one calendar year, and not the neighbouring days either side", () => {
    expect(selectedDays(twoYears, { level: "year", key: "2024" }).map((d) => d.iso)).toEqual([
      "2024-12-30",
      "2024-12-31",
    ]);
    expect(selectedDays(twoYears, { level: "year", key: "2025" }).map((d) => d.iso)).toEqual([
      "2025-01-01",
      "2025-01-02",
    ]);
  });
});

describe("profile", () => {
  it("sums plays into the weekday-hour cell they happened in", () => {
    const p = profile(
      days("2026-09-14", "2026-09-21", {
        "2026-09-14": [9],
        "2026-09-21": [9],
        "2026-09-15": [20],
      }),
      false
    );
    expect(p.grid[0][9]).toBe(2);
    expect(p.grid[1][20]).toBe(1);
    expect(p.max).toBe(2);
  });

  it("divides by how many of that weekday the range covered", () => {
    // Two Mondays in the range, one play each, so a typical Monday is one play at 9.
    const p = profile(
      days("2026-09-14", "2026-09-21", { "2026-09-14": [9], "2026-09-21": [9] }),
      true
    );
    expect(p.grid[0][9]).toBe(1);
  });

  it("leaves a single week alone, where an average would be the count", () => {
    const p = profile(days("2026-09-14", "2026-09-20", { "2026-09-14": [9, 9] }), false);
    expect(p.grid[0][9]).toBe(2);
  });
});

describe("heatStep", () => {
  it("gives nothing its own step, so none never shades like barely any", () => {
    expect(heatStep(0, 10)).toBe(0);
    expect(heatStep(0.1, 10)).toBe(1);
  });

  it("tops out at the last step rather than running off the ramp", () => {
    expect(heatStep(10, 10)).toBe(5);
  });
});

describe("localDayIso", () => {
  it("pads a single-digit month and day", () => {
    expect(localDayIso(new Date(2026, 0, 5))).toBe("2026-01-05");
  });
});
