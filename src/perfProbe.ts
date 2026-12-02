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

/**
 * Record the frame cadence across a switch.
 *
 * A stutter IS a gap between frames. Time-to-first-paint said 11ms while the switch still
 * looked wrong, and no frame crossed the 50ms long-frame threshold, so whatever is being
 * seen is not the main thread being busy — it is one or more frames never arriving. This
 * watches every frame for a second after the click and reports the gaps, with how long
 * after the click each one landed, so a hitch can be placed against what else happened.
 */
const WATCH_MS = 1000;
/** Anything past this is a frame missed at 60Hz, with room for jitter. */
const GAP_MS = 25;

let marks: { label: string; at: number }[] = [];

/** Note something that happened during a watch — an IPC resolving, a state landing. */
export function mark(label: string): void {
  marks.push({ label, at: performance.now() });
}

export function watchFrames(label: string): void {
  const t0 = performance.now();
  marks = [];
  const frames: number[] = [];
  const tick = (now: number) => {
    frames.push(now);
    if (now - t0 < WATCH_MS) requestAnimationFrame(tick);
    else report();
  };
  const report = () => {
    const gaps: string[] = [];
    for (let i = 1; i < frames.length; i++) {
      const d = frames[i] - frames[i - 1];
      if (d >= GAP_MS) gaps.push(`${d.toFixed(0)}ms gap at +${(frames[i] - t0).toFixed(0)}ms`);
    }
    const deltas = frames.slice(1).map((f, i) => f - frames[i]);
    const median = deltas.length
      ? deltas.slice().sort((a, b) => a - b)[Math.floor(deltas.length / 2)].toFixed(1)
      : "?";
    console.log(
      `[frames] ${label} · ${frames.length} frames in ${WATCH_MS}ms · median ${median}ms` +
        ` · first frame +${(frames[0] - t0).toFixed(1)}ms` +
        (gaps.length ? `\n         GAPS: ${gaps.join(" | ")}` : "\n         no gaps over " + GAP_MS + "ms") +
        (marks.length
          ? `\n         marks: ${marks.map((m) => `${m.label} +${(m.at - t0).toFixed(0)}ms`).join(" | ")}`
          : "")
    );
  };
  requestAnimationFrame(tick);
}

/** Page geometry, to catch a scrollbar appearing or vanishing across the switch. */
export function geometry(label: string): void {
  const d = document.documentElement;
  console.log(
    `[geom] ${label}: scrollHeight ${d.scrollHeight}px · clientWidth ${d.clientWidth}px` +
      ` · scrollbar ${window.innerWidth - d.clientWidth}px`
  );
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
