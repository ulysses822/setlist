import { describe, expect, it } from "vitest";
import { LIFETIME_DAYS, expiryNote, tokenLife } from "./tokenExpiry";

const DAY_MS = 86_400_000;
/** A login that happened `days` ago, as the unix seconds the backend stores. */
const authorizedDaysAgo = (now: number, days: number) => Math.floor((now - days * DAY_MS) / 1000);

describe("tokenLife", () => {
  const now = Date.UTC(2026, 11, 12);

  it("says nothing is known about a login made before Setlist recorded the date", () => {
    expect(tokenLife(null, now)).toEqual({ kind: "unknown" });
  });

  it("leaves a fresh login alone", () => {
    const life = tokenLife(authorizedDaysAgo(now, 1), now);
    expect(life).toEqual({ kind: "ok", daysLeft: LIFETIME_DAYS - 1 });
  });

  it("starts warning three weeks out and not before", () => {
    expect(tokenLife(authorizedDaysAgo(now, LIFETIME_DAYS - 22), now).kind).toBe("ok");
    expect(tokenLife(authorizedDaysAgo(now, LIFETIME_DAYS - 21), now).kind).toBe("soon");
  });

  it("counts down through the warning window", () => {
    expect(tokenLife(authorizedDaysAgo(now, LIFETIME_DAYS - 5), now)).toEqual({
      kind: "soon",
      daysLeft: 5,
    });
  });

  it("calls a login past six months due rather than expired", () => {
    // Only Spotify can say a token is dead, by refusing it. The estimate may be a day out,
    // and telling someone their working login has expired is worse than saying nothing.
    expect(tokenLife(authorizedDaysAgo(now, LIFETIME_DAYS + 1), now)).toEqual({ kind: "due" });
    expect(tokenLife(authorizedDaysAgo(now, 900), now)).toEqual({ kind: "due" });
  });

  it("does not extend the deadline for a login that has been used since", () => {
    // The whole trap this guards: refreshing an access token does not reset the six months,
    // so there is deliberately no "last used" input for it to read.
    const authorized = authorizedDaysAgo(now, LIFETIME_DAYS - 3);
    expect(tokenLife(authorized, now)).toEqual({ kind: "soon", daysLeft: 3 });
    expect(tokenLife(authorized, now + 2 * DAY_MS)).toEqual({ kind: "soon", daysLeft: 1 });
  });
});

describe("expiryNote", () => {
  it("stays quiet about a login with months left", () => {
    expect(expiryNote({ kind: "ok", daysLeft: 100 })).toBeNull();
  });

  it("stays quiet about a login whose date was never recorded", () => {
    expect(expiryNote({ kind: "unknown" })).toBeNull();
  });

  it("counts the days once it is close", () => {
    expect(expiryNote({ kind: "soon", daysLeft: 9 })).toContain("about 9 days");
  });

  it("does not say one days", () => {
    expect(expiryNote({ kind: "soon", daysLeft: 1 })).toContain("about 1 day.");
  });

  it("hedges once the estimate has run out", () => {
    const note = expiryNote({ kind: "due" }) ?? "";
    expect(note).toContain("may ask you to reconnect");
    expect(note).not.toContain("expired");
  });
});
