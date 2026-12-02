// The listening log as its own tab: every play the GitHub Actions poller recorded, newest
// first.
//
// A tab rather than a view inside Library because the two don't hold the same set. The log
// records what Spotify says you played, so it keeps songs you have since removed from every
// playlist, songs you heard from someone else's playlist or a radio session, and songs that
// were never yours. Hanging it off Library would promise a join that doesn't exist.
//
// Nothing here holds the whole log. `history_summary` sends the counts and the per-day
// buckets the charts are drawn from, and `history_page` sends one window of rows, filtered
// and counted in the backend. The log only grows, so the alternative — ship every play to
// the webview and let it filter — is a tab that gets slower every year it runs.

import { useCallback, useEffect, useRef, useState } from "react";
import AddToPlaylist from "./AddToPlaylist";
import { api, type HistoryPage, type HistorySummary } from "./api";
import HistoryCharts from "./HistoryCharts";
import type { Selection } from "./historyStats";
import { bareId, isLocalTrack } from "./metricsCalc";
import { geometry, inputLatency, pageSize, trackRect, watchFrames } from "./perfProbe"; // TEMPORARY
import { useNowPlaying } from "./player";
import RowPlayButton from "./RowPlayButton";

/** One window of the log.
 *
 * 150 and not 500, because the window is 750px tall and a row is 31px: you can see about
 * twenty at a time, and the other 480 were built only to be torn down again on the next
 * switch. Leaving Log for Charts unmounts the lot, and measured against this stylesheet in
 * Chromium that switch costs 10.3ms at 500 rows and 3.6ms at 150 — the difference between
 * dropping a frame on the way out and not.
 *
 * Still about six screens of scrolling per page. The date range above the list is the way
 * back through a long log; Newer/Older alone was never meant to carry years of it. */
const PAGE = pageSize(150); // TEMPORARY override — see perfProbe.ts

/** Long enough that typing a word is one query rather than five, short enough that the
 *  count under the box still feels like it is tracking the keys. */
const FILTER_DEBOUNCE_MS = 200;

// Built once and reused. Each row formats its timestamp twice, and a full window is 500 rows,
// so `toLocaleString(undefined, {...})` — which builds a fresh Intl.DateTimeFormat per call,
// the options literal being a new object every time — cost 27ms of every render of the list
// against 1ms through these. That is not only the switch into the tab: the rows re-render on
// every playback poll, because each one asks the player whether it is the playing track.
//
// Locale and zone are read at module load; see the same note in `historyStats.ts`.
// Spelled out rather than left to `dateStyle`/`timeStyle`, because these are the options a
// bare `toLocaleString()` defaults to and the tooltip should read exactly as it did.
const fmtExact = new Intl.DateTimeFormat(undefined, {
  year: "numeric",
  month: "numeric",
  day: "numeric",
  hour: "numeric",
  minute: "numeric",
  second: "numeric",
});
const fmtRow = new Intl.DateTimeFormat(undefined, {
  year: "2-digit",
  month: "short",
  day: "numeric",
  hour: "2-digit",
  minute: "2-digit",
});

type Scope = "all" | "outside";
type View = "log" | "charts";

/** Survives the tab switch. Changing tabs unmounts this view entirely — App renders a
 *  different tree per tab — so component state goes with it and everything would have to be
 *  read again every time you came back. Module scope rather than a provider because nothing
 *  outside this view wants any of it, and rather than loading on mount because the read
 *  walks the whole log and every playlist. `prefs.ts` keeps its cache the same way. */
const remembered: {
  summary: HistorySummary | null;
  filter: string;
  scope: Scope;
  view: View;
  /** Where the charts were drilled to, so coming back lands on the week you were reading. */
  sel: Selection;
  /** Inclusive local-day bounds on the log list, "" for unbounded. */
  dateFrom: string;
  dateTo: string;
  offset: number;
} = {
  summary: null,
  filter: "",
  scope: "all",
  view: "log",
  sel: { level: "all" },
  dateFrom: "",
  dateTo: "",
  offset: 0,
};

export default function HistoryView() {
  const [summary, setSummaryState] = useState<HistorySummary | null>(remembered.summary);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [filter, setFilterState] = useState(remembered.filter);
  const [scope, setScopeState] = useState<Scope>(remembered.scope);
  const [view, setViewState] = useState<View>(remembered.view);
  const [sel, setSelState] = useState<Selection>(remembered.sel);
  const [dateFrom, setDateFromState] = useState(remembered.dateFrom);
  const [dateTo, setDateToState] = useState(remembered.dateTo);
  const [offset, setOffsetState] = useState(remembered.offset);
  const [page, setPage] = useState<HistoryPage | null>(null);
  /** Bare ids staged into a playlist during this visit. The backend will agree on the next
   *  read — `read_all_local` prefers `staged/` over the mirror, so the join already counts a
   *  staged add as in-library — but the row should stop saying otherwise now rather than
   *  after a reload. Dropped on reload, which is also how it self-corrects if the staged
   *  edit is later discarded. */
  const [staged, setStaged] = useState<Set<string>>(new Set());
  const [note, setNote] = useState<{ kind: "ok" | "err"; text: string } | null>(null);

  // Written through on every change, so what comes back is what you left.
  const setSummary = (v: HistorySummary | null) => {
    remembered.summary = v;
    setSummaryState(v);
  };
  const setScope = (v: Scope) => {
    remembered.scope = v;
    remembered.offset = 0;
    setScopeState(v);
    setOffsetState(0);
  };
  const setFilter = (v: string) => {
    // A narrower search has nothing to do with where you had scrolled to in the old one.
    remembered.filter = v;
    remembered.offset = 0;
    setFilterState(v);
    setOffsetState(0);
  };
  const setView = (v: View, e?: { timeStamp: number }) => {
    // TEMPORARY
    if (e) inputLatency(e, `${view} -> ${v}`);
    geometry(`before ${view} -> ${v}`);
    watchFrames(`${view} -> ${v}, PAGE=${PAGE}, rows=${page?.rows.length ?? 0}`);
    trackRect(".history-head h1", `${view} -> ${v}`);
    requestAnimationFrame(() => requestAnimationFrame(() => geometry(`after -> ${v}`)));
    remembered.view = v;
    setViewState(v);
  };
  const setSel = (v: Selection) => {
    remembered.sel = v;
    setSelState(v);
  };
  const setOffset = (v: number) => {
    remembered.offset = v;
    setOffsetState(v);
  };
  // A new date range is a different set of plays, so the window into it starts again — the
  // same reason changing the filter resets it.
  const setDateFrom = (v: string) => {
    remembered.dateFrom = v;
    remembered.offset = 0;
    setDateFromState(v);
    setOffsetState(0);
  };
  const setDateTo = (v: string) => {
    remembered.dateTo = v;
    remembered.offset = 0;
    setDateToState(v);
    setOffsetState(0);
  };

  const player = useNowPlaying();

  const load = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      setSummary(await api.historySummary());
      setStaged(new Set());
      setNote(null);
    } catch (e) {
      setSummary(null);
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, []);

  // Not loaded on mount: the log is the largest read in the app and most sessions never
  // open this tab. One button beats paying for it on every launch.
  const loaded = summary !== null && summary.has_file;
  const showLog = loaded && view === "log";

  // One query per settled keystroke. The ref holds the timer so a second key cancels the
  // first query rather than racing it.
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => {
    if (!showLog) return;
    let dropped = false;
    const run = () => {
      api
        .historyPage(filter, scope === "outside", dateFrom, dateTo, offset, PAGE)
        .then((p) => {
          if (!dropped) setPage(p);
        })
        .catch((e) => {
          if (!dropped) setError(String(e));
        });
    };
    // Paging and scope changes are deliberate clicks; only typing needs the wait.
    timer.current = window.setTimeout(run, filter === "" ? 0 : FILTER_DEBOUNCE_MS);
    return () => {
      dropped = true;
      window.clearTimeout(timer.current);
    };
  }, [showLog, filter, scope, dateFrom, dateTo, offset]);

  const rows = page?.rows ?? [];
  const matches = page?.total_matches ?? 0;
  const from = matches === 0 ? 0 : offset + 1;
  const to = Math.min(offset + rows.length, matches);

  return (
    <main className="app history-app">
      <header className="history-head">
        <h1>Listening history</h1>
        <p className="hint">
          Every play the logger has recorded, newest first — including songs that aren&apos;t
          in any of your playlists.
        </p>
      </header>

      {!summary && (
        <section className="card">
          <p className="hint">
            Read <code>history/plays.jsonl</code> from your data folder. The logger that
            writes it is set up in <strong>Setup</strong>, step 5.
          </p>
          <button className="btn" onClick={load} disabled={busy}>
            {busy ? "Reading…" : "Load history"}
          </button>
          {error && <p className="status err">{error}</p>}
        </section>
      )}

      {summary && !summary.has_file && (
        <section className="card">
          <p className="hint">
            No log yet. The listening-history logger runs in GitHub Actions and appends to{" "}
            <code>history/plays.jsonl</code> — set it up in <strong>Setup</strong>, step 5,
            then come back once it has run.
          </p>
        </section>
      )}

      {loaded && (
        <section className="card">
          <p className="hint history-summary">
            {summary.total_plays.toLocaleString()} plays
            {summary.tracked_since &&
              ` since ${new Date(summary.tracked_since).toLocaleDateString()}`}
            {summary.outside_count > 0 &&
              ` · ${summary.outside_count.toLocaleString()} of them not in any playlist`}
            <button className="link" onClick={load} disabled={busy}>
              {busy ? "Reading…" : "Reload"}
            </button>
          </p>

          <div className="lib-sort history-views">
            <button
              className={`seg ${view === "log" ? "active" : ""}`}
              onClick={(e) => setView("log", e)}
            >
              Log
            </button>
            <button
              className={`seg ${view === "charts" ? "active" : ""}`}
              onClick={(e) => setView("charts", e)}
            >
              Charts
            </button>
          </div>

          {view === "charts" && (
            <HistoryCharts days={summary.days} sel={sel} onSelect={setSel} />
          )}

          {view === "log" && (
            <>
              <div className="lib-controls">
                <input
                  className="filter"
                  name="history-filter"
                  aria-label="Filter by title or artist"
                  placeholder="Filter by title or artist…"
                  value={filter}
                  onChange={(e) => setFilter(e.target.value)}
                />
                <div className="lib-sort">
                  <button
                    className={`seg ${scope === "all" ? "active" : ""}`}
                    onClick={() => setScope("all")}
                  >
                    All plays
                  </button>
                  <button
                    className={`seg ${scope === "outside" ? "active" : ""}`}
                    onClick={() => setScope("outside")}
                  >
                    Not in a playlist
                  </button>
                </div>
              </div>

              {/* The way back into a long log. Newer/Older alone is one page a click, which
                  is weeks of listening — fine for the log the poller built and hopeless once
                  an import has filled in years of it. */}
              <div className="lib-controls date-range">
                <label>
                  <span>From</span>
                  <input
                    type="date"
                    name="history-from"
                    value={dateFrom}
                    max={dateTo || undefined}
                    onChange={(e) => setDateFrom(e.target.value)}
                  />
                </label>
                <label>
                  <span>To</span>
                  <input
                    type="date"
                    name="history-to"
                    value={dateTo}
                    min={dateFrom || undefined}
                    onChange={(e) => setDateTo(e.target.value)}
                  />
                </label>
                {(dateFrom !== "" || dateTo !== "") && (
                  <button
                    className="link"
                    onClick={() => {
                      setDateFrom("");
                      setDateTo("");
                    }}
                  >
                    Clear dates
                  </button>
                )}
              </div>

              {/* The count is of every match, not of this window — the filter searches the
                  whole log, so a song from two years ago is found even though only the
                  newest few hundred are ever drawn. */}
              <p className="hint page-line">
                {matches.toLocaleString()}
                {matches === 1 ? " play" : " plays"}
                {matches > rows.length && ` · showing ${from.toLocaleString()}–${to.toLocaleString()}`}
                {matches > PAGE && (
                  <span className="pager">
                    <button
                      className="link"
                      onClick={() => setOffset(Math.max(0, offset - PAGE))}
                      disabled={offset === 0}
                    >
                      ← Newer
                    </button>
                    <button
                      className="link"
                      onClick={() => setOffset(offset + PAGE)}
                      disabled={to >= matches}
                    >
                      Older →
                    </button>
                  </span>
                )}
              </p>

              {note && (
                <p className={`status ${note.kind}`}>
                  {note.text}
                  <button className="link" onClick={() => setNote(null)}>
                    Dismiss
                  </button>
                </p>
              )}

              <ol className="play-log">
                {rows.map((p) => (
                  // played_at is unique per track from Spotify's own history, so the pair is
                  // a stable key even though the same song appears many times.
                  <li
                    key={`${p.track_id}|${p.played_at}`}
                    className={`play-row ${player?.isPlaying(p.track_id) ? "playing" : ""}`}
                  >
                    {/* The year is in there because an imported log runs to years, and
                        "3 Mar 10:30" names ten different plays once it does. */}
                    <span className="play-when" title={fmtExact.format(new Date(p.played_at))}>
                      {fmtRow.format(new Date(p.played_at))}
                    </span>
                    <RowPlayButton
                      trackId={p.track_id}
                      title={isLocalTrack(p.track_id) ? "Local file" : "Play"}
                      disabled={isLocalTrack(p.track_id)}
                      onPlay={() => player?.play(null, null, [p.track_id])}
                    />
                    <span className="play-title">{p.title || p.track_id}</span>
                    <span className="play-artist">{p.artists.join(", ")}</span>
                    {/* The slot is always drawn, empty or not, so the add button to its
                        right keeps its column when a row loses the mark. */}
                    {!p.in_library && !staged.has(bareId(p.track_id)) ? (
                      <span className="play-outside" title="Not in any of your playlists">
                        not in a playlist
                      </span>
                    ) : (
                      <span />
                    )}
                    <AddToPlaylist
                      trackId={p.track_id}
                      disabled={isLocalTrack(p.track_id)}
                      onDone={(name, added) => {
                        setStaged((s) => new Set(s).add(bareId(p.track_id)));
                        setNote({
                          kind: "ok",
                          text: added
                            ? `Added ${p.title || "that song"} to ${name}. Review and send it from Library.`
                            : `${name} already has ${p.title || "that song"}.`,
                        });
                      }}
                      onError={(text) => setNote({ kind: "err", text })}
                    />
                  </li>
                ))}
              </ol>

              {matches === 0 && (
                <p className="hint pad">
                  {scope === "outside"
                    ? "Every play is a song you still have in a playlist."
                    : "No plays match that filter."}
                </p>
              )}
            </>
          )}
        </section>
      )}
    </main>
  );
}
