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
    startFrameMonitor();
  } catch {
    // Older WebView2 has no LoAF. Fall back to long tasks, which lack script attribution
    // but still say whether the main thread was blocked and for how long.
    try {
      new PerformanceObserver((list) => {
        for (const e of list.getEntries()) console.log(`[longtask] ${e.duration.toFixed(0)}ms`);
      }).observe({ entryTypes: ["longtask"] });
      console.log("[probe] no long-animation-frame support; using longtask instead");
      startFrameMonitor();
    } catch {
      console.log("[probe] neither long-animation-frame nor longtask is available here");
      startFrameMonitor();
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
/** How far back before the click to report. A hitch that delays the click itself happens
 *  before any handler runs, so it can only be seen by having watched all along. */
const LOOKBACK_MS = 600;
/** Anything past this is a frame missed at 60Hz, with room for jitter. */
const GAP_MS = 25;

let marks: { label: string; at: number }[] = [];

/** Every frame since the app started, trimmed to what the lookback needs. Running the loop
 *  continuously is the only way to see the frames before a click — the cost is that the page
 *  never idles while the probe is in, which is one more reason this is temporary. */
const ring: number[] = [];
const RING_MAX = 300;

function startFrameMonitor(): void {
  const tick = (now: number) => {
    ring.push(now);
    if (ring.length > RING_MAX) ring.shift();
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}

/**
 * How long the click waited before its handler got to run.
 *
 * `timeStamp` is when the input actually happened, on the same clock as `performance.now()`,
 * so the difference is everything in between: the main thread finishing whatever it was
 * doing, then dispatch. Every other number this session was taken from inside the handler,
 * which is to say after this delay had already been spent.
 */
export function inputLatency(e: { timeStamp: number }, label: string): void {
  const waited = performance.now() - e.timeStamp;
  console.log(`[input] ${label}: handler started ${waited.toFixed(1)}ms after the click landed`);
}

/** Note something that happened during a watch — an IPC resolving, a state landing. */
export function mark(label: string): void {
  marks.push({ label, at: performance.now() });
}

export function watchFrames(label: string): void {
  const t0 = performance.now();
  marks = [];
  window.setTimeout(() => {
    const window_ = ring.filter((f) => f >= t0 - LOOKBACK_MS && f <= t0 + WATCH_MS);
    const gaps: string[] = [];
    for (let i = 1; i < window_.length; i++) {
      const d = window_[i] - window_[i - 1];
      if (d >= GAP_MS) {
        const at = window_[i] - t0;
        gaps.push(`${d.toFixed(0)}ms gap ${at < 0 ? `${at.toFixed(0)}ms BEFORE` : `at +${at.toFixed(0)}ms`}`);
      }
    }
    const deltas = window_.slice(1).map((f, i) => f - window_[i]);
    const median = deltas.length
      ? deltas.slice().sort((a, b) => a - b)[Math.floor(deltas.length / 2)].toFixed(1)
      : "?";
    console.log(
      `[frames] ${label} · ${window_.length} frames across ${LOOKBACK_MS}ms before + ${WATCH_MS}ms after · median ${median}ms` +
        (gaps.length ? `\n         GAPS: ${gaps.join(" | ")}` : `\n         no gaps over ${GAP_MS}ms either side`) +
        (marks.length
          ? `\n         marks: ${marks.map((m) => `${m.label} +${(m.at - t0).toFixed(0)}ms`).join(" | ")}`
          : "")
    );
  }, WATCH_MS + 50);
}

/**
 * Sample an element's geometry every frame across a switch and report the frames where it
 * differed from where it settled.
 *
 * The heading was seen to move during the switch, which no timing measure would show: the
 * frames are all on time, one of them just draws the page at a different width. This says
 * how far it moved, on which frame, and what the widths were while it did.
 */
export function trackRect(selector: string, label: string, ms = 400): void {
  const t0 = performance.now();
  const seen: {
    at: number;
    x: number;
    w: number;
    appW: number;
    appClient: number;
    chain?: string;
  }[] = [];
  /** Where the element sits and how wide everything above it is — the ancestor whose width
   *  is wrong is the one causing the move, and nothing else distinguishes the odd frame. */
  const chainOf = (el: Element): string => {
    const parts: string[] = [];
    let n: Element | null = el;
    while (n && n !== document.documentElement) {
      const h = n as HTMLElement;
      const cls = typeof n.className === "string" && n.className ? `.${n.className.trim().split(/\s+/).join(".")}` : "";
      const mw = getComputedStyle(h).maxWidth;
      parts.push(`${n.tagName.toLowerCase()}${cls}[${h.offsetWidth}px mw:${mw}]`);
      n = n.parentElement;
    }
    return parts.join(" < ");
  };
  let baseline = "";
  const sample = () => {
    const el = document.querySelector(selector);
    const app = document.querySelector(".app");
    if (el && app) {
      const r = el.getBoundingClientRect();
      const row = {
        at: performance.now() - t0,
        x: Math.round(r.x),
        w: Math.round(r.width),
        appW: (app as HTMLElement).offsetWidth,
        appClient: (app as HTMLElement).clientWidth,
        chain: undefined as string | undefined,
      };
      // Only the odd frames need the chain; building it forces style resolution.
      if (baseline === "") baseline = `${row.x}/${row.w}`;
      if (`${row.x}/${row.w}` !== baseline) row.chain = chainOf(el);
      seen.push(row);
    }
    if (performance.now() - t0 < ms) requestAnimationFrame(sample);
    else {
      if (seen.length === 0) return console.log(`[rect] ${label}: ${selector} never found`);
      const last = seen[seen.length - 1];
      const odd = seen.filter((f) => f.x !== last.x || f.w !== last.w || f.appClient !== last.appClient);
      console.log(
        `[rect] ${label} · ${selector} settled at x=${last.x} w=${last.w} (.app ${last.appClient}/${last.appW})` +
          (odd.length
            ? `\n       MOVED on ${odd.length}/${seen.length} frames: ` +
              odd.slice(0, 6).map((f) => `+${f.at.toFixed(0)}ms x=${f.x} w=${f.w} .app ${f.appClient}/${f.appW}`).join(" | ") +
              (odd.find((f) => f.chain) ? `\n       chain on that frame: ${odd.find((f) => f.chain)?.chain}` : "")
            : `\n       held still across all ${seen.length} frames`)
      );
    }
  };
  requestAnimationFrame(sample);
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
