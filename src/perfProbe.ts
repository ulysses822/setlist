// TEMPORARY. Measurement for the Log/Charts stutter — revert once it is answered.
//
// Two things this session could not get at from a Linux harness: what a switch actually
// costs in WebView2, and whether that cost tracks the number of log rows. Both have to be
// measured where the stutter is.

/** A long animation frame, as the spec names it. Not in TypeScript's DOM lib yet. */
interface LoAFScript {
  name?: string;
  sourceURL?: string;
  sourceFunctionName?: string;
  duration: number;
}
interface LoAFEntry extends PerformanceEntry {
  blockingDuration: number;
  renderStart: number;
  styleAndLayoutStart: number;
  scripts?: LoAFScript[];
}

/** Frames slower than this are worth a line; 50ms is the spec's own threshold. */
const LOAF_MIN_MS = 50;

export function startPerfProbe(): void {
  try {
    new PerformanceObserver((list) => {
      for (const e of list.getEntries() as LoAFEntry[]) {
        const render = e.renderStart > 0 ? e.startTime + e.duration - e.renderStart : 0;
        const worst = (e.scripts ?? []).slice().sort((a, b) => b.duration - a.duration)[0];
        console.log(
          `[loaf] ${e.duration.toFixed(0)}ms frame · blocking ${e.blockingDuration.toFixed(0)}ms` +
            ` · style+layout ${render.toFixed(0)}ms` +
            (worst
              ? ` · worst script ${worst.duration.toFixed(0)}ms ${worst.sourceFunctionName || worst.name || "?"} ${worst.sourceURL || ""}`
              : " · no script attribution")
        );
      }
    }).observe({ type: "long-animation-frame", buffered: true });
    console.log(`[probe] long-animation-frame observer on, reporting frames over ${LOAF_MIN_MS}ms`);
  } catch {
    // Older WebView2 has no LoAF. Fall back to long tasks, which lack script attribution
    // but still say whether the main thread was blocked and for how long.
    try {
      new PerformanceObserver((list) => {
        for (const e of list.getEntries()) console.log(`[longtask] ${e.duration.toFixed(0)}ms`);
      }).observe({ entryTypes: ["longtask"] });
      console.log("[probe] no long-animation-frame support; using longtask instead");
    } catch {
      console.log("[probe] neither long-animation-frame nor longtask is available here");
    }
  }
}

/** Time from a click to the frame after the one it produced — what the eye actually waits for. */
export function timeToPaint(label: string): void {
  const t0 = performance.now();
  requestAnimationFrame(() => {
    requestAnimationFrame(() => {
      console.log(`[switch] ${label}: ${(performance.now() - t0).toFixed(1)}ms to painted frame`);
    });
  });
}

/**
 * Rows per page, overridable so several sizes can be tried against one build.
 *
 * In devtools: localStorage.setItem("setlist.page", "25") then reload.
 */
export function pageSize(fallback: number): number {
  const raw = Number(localStorage.getItem("setlist.page"));
  return Number.isFinite(raw) && raw > 0 ? Math.floor(raw) : fallback;
}
