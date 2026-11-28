import { describe, expect, it } from "vitest";
import type { Play } from "./api";
import {
  buildDays,
  heatStep,
  localDayIso,
  mondayOf,
  profile,
  selectedDays,
  timeline,
  topTracks,
} from "./historyStats";

/** A play at a local wall-clock time, written as the UTC instant the log would hold. The
 *  tests are about local bucketing, so they build the instant from local parts rather than
 *  hardcoding a Z timestamp that would mean a different hour on every machine. */
function play(y: number, mo: number, d: number, h: number, over: Partial<Play> = {}): Play {
  return {
    track_id: "spotify:track:aaaaaaaaaaaaaaaaaaaaaa",
    played_at: new Date(y, mo - 1, d, h, 30).toISOString(),
    title: "A song",
    artists: ["An artist"],
    in_library: true,
    ...over,
  };
}

describe("buildDays", () => {
  it("keeps the days nobody listened on", () => {
    const days = buildDays([play(2026, 9, 1, 9), play(2026, 9, 4, 9)]);
    expect(days.map((d) => d.iso)).toEqual([
      "2026-09-01",
      "2026-09-02",
      "2026-09-03",
      "2026-09-04",
    ]);
    expect(days.map((d) => d.total)).toEqual([1, 0, 0, 1]);
  });

  it("counts a play against the hour on the wall, not the hour in UTC", () => {
    const days = buildDays([play(2026, 9, 14, 23)]);
    expect(days).toHaveLength(1);
    expect(days[0].iso).toBe("2026-09-14");
    expect(days[0].hours[23]).toBe(1);
  });

  it("numbers Monday zero so the profile rows read Monday first", () => {
    // 14 Sept 2026 is a Monday.
    expect(buildDays([play(2026, 9, 14, 9)])[0].dow).toBe(0);
    expect(buildDays([play(2026, 9, 20, 9)])[0].dow).toBe(6);
  });

  it("drops a line whose timestamp is junk rather than failing the whole log", () => {
    const days = buildDays([play(2026, 9, 1, 9), play(2026, 9, 1, 10, { played_at: "not a date" })]);
    expect(days).toHaveLength(1);
    expect(days[0].total).toBe(1);
  });

  it("drops a timestamp outside the window the log could plausibly hold", () => {
    const now = new Date(2026, 8, 1).getTime();
    const plays = [
      play(2026, 9, 1, 9),
      play(1998, 1, 1, 9), // before Spotify existed
      play(2031, 1, 1, 9), // and after today
    ];
    expect(buildDays(plays, now)).toHaveLength(1);
  });

  it("has nothing to say about an empty log", () => {
    expect(buildDays([])).toEqual([]);
  });
});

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
  const days = buildDays([play(2026, 8, 30, 9), play(2026, 9, 14, 9), play(2026, 10, 10, 9)]);

  it("takes the whole log when nothing is selected", () => {
    expect(selectedDays(days, { level: "all" })).toHaveLength(days.length);
  });

  it("takes one calendar month", () => {
    const sept = selectedDays(days, { level: "month", key: "2026-09" });
    expect(sept).toHaveLength(30);
    expect(sept[0].iso).toBe("2026-09-01");
  });

  it("takes seven days from the Monday, even across a month boundary", () => {
    const week = selectedDays(days, { level: "week", key: "2026-09-28" });
    expect(week.map((d) => d.iso)).toEqual([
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
    expect(selectedDays(days, { level: "month", key: "2026-08" }).map((d) => d.iso)).toEqual([
      "2026-08-30",
      "2026-08-31",
    ]);
  });
});

describe("timeline", () => {
  const days = buildDays([
    play(2026, 9, 1, 9),
    play(2026, 9, 14, 9),
    play(2026, 9, 15, 9),
    play(2026, 9, 15, 10),
    play(2026, 9, 30, 9),
  ]);

  it("groups all time into weeks that drill into their month", () => {
    const tl = timeline(days, { level: "all" });
    expect(tl.grain).toBe("week");
    expect(tl.bars).toHaveLength(5);
    // The week of 14 September holds the 14th once and the 15th twice.
    expect(tl.bars[2].value).toBe(3);
    expect(tl.bars[2].into).toEqual({ level: "month", key: "2026-09" });
  });

  it("names each month once along the axis", () => {
    const long = buildDays([play(2026, 8, 3, 9), play(2026, 10, 31, 9)]);
    const ticks = timeline(long, { level: "all" }).bars.filter((b) => b.tick !== "");
    // 3 August is a Monday, so the first week opens August and nothing reaches back to July.
    expect(ticks.map((b) => b.tick)).toHaveLength(3);
  });

  it("gives a month one bar per day, drilling into that day's week", () => {
    const tl = timeline(days, { level: "month", key: "2026-09" });
    expect(tl.grain).toBe("day");
    expect(tl.bars).toHaveLength(30);
    expect(tl.bars[13].into).toEqual({ level: "week", key: "2026-09-14" });
    expect(tl.bars[13].value).toBe(1);
  });

  it("stops the ladder at a week", () => {
    const tl = timeline(days, { level: "week", key: "2026-09-14" });
    expect(tl.bars).toHaveLength(7);
    expect(tl.bars.every((b) => b.into === null)).toBe(true);
  });

  it("draws every day-grained chart against the busiest day in the whole log", () => {
    // Not against the busiest day in the selection: a dead week has to look dead next to
    // the month it came out of.
    const month = timeline(days, { level: "month", key: "2026-09" });
    const week = timeline(days, { level: "week", key: "2026-09-14" });
    expect(month.scale).toBe(2);
    expect(week.scale).toBe(2);
  });
});

describe("profile", () => {
  it("sums plays into the weekday-hour cell they happened in", () => {
    const days = buildDays([play(2026, 9, 14, 9), play(2026, 9, 21, 9), play(2026, 9, 15, 20)]);
    const p = profile(days, false);
    expect(p.grid[0][9]).toBe(2);
    expect(p.grid[1][20]).toBe(1);
    expect(p.max).toBe(2);
  });

  it("divides by how many of that weekday the range covered", () => {
    const days = buildDays([play(2026, 9, 14, 9), play(2026, 9, 21, 9)]);
    // Two Mondays in the range, one play each, so a typical Monday is one play at 9.
    expect(profile(days, true).grid[0][9]).toBe(1);
  });

  it("leaves a single week alone, where an average would be the count", () => {
    const days = buildDays([play(2026, 9, 14, 9), play(2026, 9, 14, 9)]);
    expect(profile(days, false).grid[0][9]).toBe(2);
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

describe("topTracks", () => {
  const within = new Set(["2026-09-14"]);

  it("counts a relinked uri and its catalog id as one song", () => {
    const plays = [
      play(2026, 9, 14, 9, { track_id: "spotify:track:aaaaaaaaaaaaaaaaaaaaaa" }),
      play(2026, 9, 14, 10, { track_id: "aaaaaaaaaaaaaaaaaaaaaa" }),
    ];
    const top = topTracks(plays, within, 5);
    expect(top).toHaveLength(1);
    expect(top[0].count).toBe(2);
  });

  it("keeps a playable uri for the play button", () => {
    const plays = [play(2026, 9, 14, 9)];
    expect(topTracks(plays, within, 5)[0].id).toBe("spotify:track:aaaaaaaaaaaaaaaaaaaaaa");
  });

  it("ignores plays outside the selected days", () => {
    const plays = [play(2026, 9, 14, 9), play(2026, 9, 15, 9)];
    expect(topTracks(plays, within, 5)[0].count).toBe(1);
  });

  it("marks a song as yours if any play of it was", () => {
    const plays = [
      play(2026, 9, 14, 9, { in_library: false }),
      play(2026, 9, 14, 10, { in_library: true }),
    ];
    expect(topTracks(plays, within, 5)[0].inLibrary).toBe(true);
  });

  it("orders by count and breaks a tie by title", () => {
    const plays = [
      play(2026, 9, 14, 9, { track_id: "b", title: "Beta" }),
      play(2026, 9, 14, 10, { track_id: "a", title: "Alpha" }),
      play(2026, 9, 14, 11, { track_id: "c", title: "Gamma" }),
      play(2026, 9, 14, 12, { track_id: "c", title: "Gamma" }),
    ];
    expect(topTracks(plays, within, 5).map((t) => t.title)).toEqual(["Gamma", "Alpha", "Beta"]);
  });
});

describe("localDayIso", () => {
  it("pads a single-digit month and day", () => {
    expect(localDayIso(new Date(2026, 0, 5))).toBe("2026-01-05");
  });
});
