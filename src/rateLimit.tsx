import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";

// Global Spotify rate-limit cooldown, mirrored from the backend (which is the source of
// truth — it paces requests and records the Retry-After on a 429). Components read this to
// disable actions that would 429 and to show a countdown.
//
// The backend pushes a "rate-limit-cooldown" event whenever a cooldown is recorded (or a
// call is refused during one), so the UI only reads the backend once on startup and then
// counts down locally — no steady-state polling over IPC.
/**
 * Why a control is dead, for its tooltip. One wording for every one of them: a disabled
 * button with no explanation reads as a bug, and this app disables a lot of them at once.
 *
 * Deliberately carries no countdown. The countdown lives on the chip in the top bar, and a
 * tooltip that ticked would make this string change every second — which, through the
 * context below, is every consumer re-rendering every second for as long as the cooldown
 * lasts. One real cooldown was just under 24 hours.
 */
export const RATE_LIMITED =
  "Paused while Spotify's rate limit clears — see the countdown in the top bar. Asking again now would only extend it.";

interface RateLimitApi {
  blocked: boolean;
  /** Re-read the cooldown from the backend immediately (e.g. right after a failed call). */
  refresh: () => void;
}

// Two contexts rather than one, and the split is load-bearing. The seconds change every
// second while blocked; `blocked` changes twice a cooldown. Everything that only wants to
// know whether to grey a control out — which, with a play button and an add button on every
// row, is most of the tree — reads the second one and re-renders twice, not 86,000 times.
const Ctx = createContext<RateLimitApi>({ blocked: false, refresh: () => {} });
const SecondsCtx = createContext(0);

export const useRateLimit = () => useContext(Ctx);
/** The live countdown. Only the top bar's chip should want this. */
export const useRateLimitSeconds = () => useContext(SecondsCtx);

export function RateLimitProvider({ children }: { children: ReactNode }) {
  const [secondsLeft, setSecondsLeft] = useState(0);

  const refresh = useCallback(() => {
    api
      .rateLimitStatus()
      .then(setSecondsLeft)
      .catch(() => {});
  }, []);

  useEffect(() => {
    refresh(); // pick up a cooldown that predates this window (e.g. after a reload)
    const unlisten = listen<number>("rate-limit-cooldown", (e) => setSecondsLeft(e.payload));
    return () => {
      void unlisten.then((f) => f());
    };
    // `refresh` is a stable callback, so this still runs exactly once — listing it is
    // honest rather than suppressing the question with an empty array.
  }, [refresh]);

  // Local 1s countdown while blocked — pure JS, no IPC. A new 429 (or a refused call)
  // re-emits the event and resets the clock.
  const blocked = secondsLeft > 0;
  useEffect(() => {
    if (!blocked) return;
    const t = window.setInterval(
      () => setSecondsLeft((s) => Math.max(0, s - 1)),
      1000
    );
    return () => window.clearInterval(t);
  }, [blocked]);

  // Identity matters here: an object literal would be new on every tick of the countdown
  // below, which is the whole thing the split is meant to avoid.
  const flag = useMemo(() => ({ blocked, refresh }), [blocked, refresh]);

  return (
    <Ctx.Provider value={flag}>
      <SecondsCtx.Provider value={secondsLeft}>{children}</SecondsCtx.Provider>
    </Ctx.Provider>
  );
}
