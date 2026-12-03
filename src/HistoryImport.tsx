import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type CodeProgress, type CodeReport, type ImportReport } from "./api";
import { useGit } from "./git";

/**
 * Backfill the listening log from Spotify's extended streaming history export.
 *
 * The poller cannot be made complete. `recently-played` reaches back 50 tracks and no
 * further, and GitHub's scheduler grants a fraction of the runs the cron asks for, so a busy
 * stretch loses whatever didn't fit in the buffer. Spotify keeps all of it and will hand it
 * over on request, back to the day the account was created — further back than the poller
 * could ever reach forward.
 *
 * Two buttons rather than one on purpose. The import's rules about what counts as a play
 * (and about whether two timestamps describe the same stream) are assumptions about two
 * different Spotify surfaces, and the dry run is what tests them before anything is written
 * to the one file in the data folder that can't be regenerated.
 */
/** How much longer the fill has to run, from the rate it has managed so far. */
function timeLeft(p: CodeProgress): string {
  if (p.done === 0) return "estimating…";
  const secs = Math.round(((p.elapsed_ms / p.done) * (p.total - p.done)) / 1000);
  if (secs < 90) return "under a minute left";
  const mins = Math.round(secs / 60);
  if (mins < 60) return `about ${mins} minutes left`;
  const hours = Math.floor(mins / 60);
  const rest = mins % 60;
  return rest === 0 ? `about ${hours}h left` : `about ${hours}h ${rest}m left`;
}

export default function HistoryImport({ dataDir }: { dataDir: string }) {
  const git = useGit();
  const [dir, setDir] = useState("");
  const [busy, setBusy] = useState<null | "check" | "apply" | "codes">(null);
  const [report, setReport] = useState<ImportReport | null>(null);
  const [codes, setCodes] = useState<CodeReport | null>(null);
  const [progress, setProgress] = useState<CodeProgress | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function browse() {
    try {
      const chosen = await api.pickFolder("Choose the unzipped Spotify export folder");
      if (chosen) {
        setDir(chosen);
        // The old report described a different folder; keeping it on screen next to a new
        // path would invite applying one folder's numbers to another's contents.
        setReport(null);
        setError(null);
      }
    } catch (e) {
      setError(String(e));
    }
  }

  async function run(apply: boolean) {
    setBusy(apply ? "apply" : "check");
    setError(null);
    try {
      const r = await api.historyImport(dir, apply);
      setReport(r);
      if (r.applied) git?.refresh(); // the log is a tracked file, so the repo just moved
    } catch (e) {
      setError(String(e));
      setReport(null);
    } finally {
      setBusy(null);
    }
  }

  const checked = report !== null && !report.applied;
  const nothingToDo = report !== null && report.new_plays === 0;
  // Whether the import's two assumptions held, judged against this export.
  //
  // The first version of this warned on `new_inside_covered_range` being large or any
  // near-miss at all, and both were wrong. That range is the span between the log's first
  // and last play, not the hours the poller sampled — GitHub grants it a few runs a day, so
  // plays in the gaps are genuinely missing and a big number there is what a working import
  // looks like. And a single near-miss means nothing: on one real export, 11 of them sat
  // beside 3,725 exact matches. Judged that way the warning fired hardest on a healthy
  // import, which is the one moment it should have stayed quiet.
  //
  // What actually tests the timestamps is whether overlapping plays match to the second.
  const overlap = report ? report.duplicates + report.near_duplicates : 0;
  // Nothing matched exactly although the export covers ground the log holds: the key is
  // matching nothing, and every overlapping play is about to be added a second time.
  const noExactMatches =
    report !== null && report.duplicates === 0 && report.new_inside_covered_range > 0;
  // Enough near-misses relative to exact ones to read as a drift rather than coincidence.
  const timestampsDrift = report !== null && overlap > 0 && report.near_duplicates > overlap / 10;
  // Whether the thirty-second floor is wrong, which is not the same as a few short streams
  // being in the log.
  //
  // Measured against one real export: 155 of them were, which read like the floor being too
  // high until the lengths were split out. The share the poller logged ran 2.8% at 0-5s up
  // to 11.8% at 20-25s, while it logged 83% of everything over thirty seconds. A real floor
  // would show a bucket jumping to around that 83%, because above it the endpoint returns
  // plays and the poller catches most of them. A drift across every bucket instead means
  // short streams are excluded before the endpoint sees them, and the few in the log are
  // leakage — pausing and resuming writes several export records for one listen, and only
  // one of them need share the log's timestamp.
  //
  // So the test is a bucket reading like the poller's own catch rate, not a count above
  // zero. Half of it is the bar: well past the 11.8% that turned out to be noise, and well
  // under the 83% a real one would show.
  const shortCatchRate = (i: number) => {
    if (report === null) return 0;
    const logged = report.short_logged_by_5s[i] ?? 0;
    const missed = report.short_unlogged_in_span_by_5s[i] ?? 0;
    return logged + missed < 20 ? 0 : logged / (logged + missed);
  };
  const thresholdTooHigh =
    report !== null && report.short_logged_by_5s.some((_, i) => shortCatchRate(i) > 0.5);
  const suspect = report !== null && report.new_plays > 0 && (noExactMatches || timestampsDrift);

  // The second listener in the app, after rateLimit's. A fill is thousands of requests over
  // tens of minutes, and a button that says "Asking Spotify…" for that long is
  // indistinguishable from one that has hung.
  useEffect(() => {
    const unlisten = listen<CodeProgress>("history-codes-progress", (e) =>
      setProgress(e.payload)
    );
    return () => void unlisten.then((off) => off());
  }, []);

  async function fillCodes() {
    setBusy("codes");
    setError(null);
    setCodes(null);
    setProgress(null);
    try {
      const r = await api.historyFillCodes();
      setCodes(r);
      if (r.plays_updated > 0) git?.refresh(); // the log is tracked, so the repo just moved
    } catch (e) {
      setError(String(e));
      setCodes(null);
    } finally {
      setBusy(null);
      setProgress(null);
    }
  }

  return (
    <section className="card">
      <h2>6 · Backfill history from Spotify</h2>
      <p className="hint">
        Your logger misses plays on busy days. Spotify&apos;s own export has all of them, back
        to the day you created the account.
      </p>
      <p className="hint">
        Request <strong>Extended streaming history</strong> in your Spotify account privacy
        settings — untick <em>Account data</em>, or you will only get one year. Unzip what they
        email you, then point this at the folder.
      </p>

      <div className="field">
        <span>Unzipped export folder — the one holding the Streaming_History_Audio files</span>
        <div className="dir-row">
          <input
            className="mono"
            name="export-dir"
            aria-label="Spotify export folder"
            value={dir}
            onChange={(e) => {
              setDir(e.target.value);
              setReport(null);
            }}
            placeholder="C:\Users\you\Downloads\my_spotify_data"
            spellCheck={false}
          />
          <button className="btn ghost" onClick={browse} disabled={busy !== null}>
            Browse…
          </button>
        </div>
      </div>

      <div className="secret-step">
        <code className="secret-name">Check the export</code>
        <span className="secret-help">
          Reads the export and your log and reports what it would add. Writes nothing.
        </span>
        <button
          className="btn ghost small"
          onClick={() => run(false)}
          disabled={busy !== null || dir.trim() === "" || dataDir.trim() === ""}
        >
          {busy === "check" ? "Reading…" : "Check"}
        </button>
      </div>

      {error && <p className="status err">{error}</p>}

      {report && (
        <>
          <ul className="import-report">
            <li>
              <strong>{report.new_plays.toLocaleString()}</strong> plays to add, from{" "}
              {report.records.toLocaleString()} records across {report.files}{" "}
              {report.files === 1 ? "file" : "files"}
            </li>
            {report.new_plays > 0 && report.earliest && report.latest && (
              <li>
                Covering {report.earliest.slice(0, 10)} to {report.latest.slice(0, 10)}
              </li>
            )}
            <li className="hint">
              Already in your log: {report.duplicates.toLocaleString()}. Skipped:{" "}
              {report.skipped_short.toLocaleString()} too short to count as a play,{" "}
              {report.skipped_not_track.toLocaleString()} podcast or non-track
              {report.skipped_unparsable > 0 &&
                `, ${report.skipped_unparsable.toLocaleString()} undated`}
              .
            </li>
            {report.new_inside_covered_range > 0 && !suspect && (
              <li className="hint">
                {report.new_inside_covered_range.toLocaleString()} fall inside dates your log
                already covers. Normal — these are the gaps between logger runs, not copies.
              </li>
            )}
            {thresholdTooHigh && (
              <li className="secret-warn">
                The 30-second cut-off looks wrong for your account: your log holds short
                streams at nearly the rate it holds full plays. By length, how many your log
                has against how many it missed:
                <br />
                {report.short_logged_by_5s.map((logged, i) => {
                  const missed = report.short_unlogged_in_span_by_5s[i] ?? 0;
                  if (logged + missed === 0) return null;
                  return (
                    <span key={i} className="short-bucket">
                      {i * 5}–{i * 5 + 5}s: {logged.toLocaleString()} / {missed.toLocaleString()}
                    </span>
                  );
                })}
                <br />
                Please open an issue with these numbers. Re-importing later costs nothing —
                plays already in your log are skipped.
              </li>
            )}
            {!thresholdTooHigh && report.short_already_logged > 0 && (
              <li className="hint">
                {report.short_already_logged.toLocaleString()} of the streams skipped as too
                short are already in your log. Expected — pausing and resuming a track writes
                several records for one listen.
              </li>
            )}
            {noExactMatches && (
              <li className="secret-warn">
                None of these matched a logged play exactly, though{" "}
                {report.new_inside_covered_range.toLocaleString()} fall inside dates your log
                covers. Merging would duplicate everything the two sources share.{" "}
                <strong>Don&apos;t merge</strong> — please open an issue with these numbers.
              </li>
            )}
            {timestampsDrift && !noExactMatches && (
              <li className="secret-warn">
                {report.near_duplicates.toLocaleString()} land within two minutes of a play you
                already have, against only {report.duplicates.toLocaleString()} exact matches.
                Some may be duplicates. Commit your data repo first, then check the History tab
                against a week you remember.
              </li>
            )}
          </ul>

          {report.applied ? (
            <p className="status ok">
              Merged {report.new_plays.toLocaleString()} plays into{" "}
              <code>history/plays.jsonl</code> — commit &amp; push your data repo to keep
              them.
            </p>
          ) : nothingToDo ? (
            <p className="status ok">Nothing to add — your log already has all of it.</p>
          ) : (
            <div className="secret-step">
              <code className="secret-name">Merge into the log</code>
              <span className="secret-help">
                Adds these to <code>history/plays.jsonl</code> in date order, skipping the{" "}
                {report.duplicates.toLocaleString()} it already holds. Existing lines are kept
                exactly as they are. Commit your data repo first — that commit is the undo.
              </span>
              <button
                className="btn ghost small"
                onClick={() => run(true)}
                disabled={busy !== null || !checked}
              >
                {busy === "apply" ? "Merging…" : `Merge ${report.new_plays.toLocaleString()}`}
              </button>
            </div>
          )}
        </>
      )}

      {/* Separate from the merge, and runnable without one. The import deliberately needs no
          network, so the details it cannot copy are filled in here instead — and the same
          pass fixes the poller's own early lines, written before it recorded a code or a
          length. */}
      <div className="secret-step">
        <code className="secret-name">Fill in missing track details</code>
        <span className="secret-help">
          Spotify&apos;s export leaves out the code that identifies a recording, the track
          length, and all but one artist name. Without the code the History tab can&apos;t
          tell which plays are already in your playlists, and counts some songs twice.
          Without the length, a song you add from here has none until that playlist is next
          sent. The artists only affect what the rows show. Commit your data repo first.
          <details className="more">
            <summary>How it works</summary>
            A code names a recording; a track id only names one release of it. Without the
            code, an imported play matches your playlists only on the exact release you
            happened to play — so a song you filed years ago reads as{" "}
            <em>not in a playlist</em>, and one song splits into two rows in the charts.
            Artists are nearly cosmetic by comparison: a play is matched on its code first, so
            the fuller list only decides for a playlist track that has no code of its own. The
            length matters only to the playlist, and only because adding a song from here
            writes the entry straight out of the row rather than asking Spotify.
            <br />
            The details come from your playlists and your log where they can, and from
            Spotify for the rest, which briefly creates a private playlist called{" "}
            <em>Setlist — temporary, safe to delete</em> to look them up in bulk.
            Spotify&apos;s daily limit may stop it part way; it saves as it goes and the next
            run carries on from there, so stopping costs nothing.
          </details>
        </span>
        <button
          className="btn ghost small"
          onClick={fillCodes}
          disabled={busy !== null || dataDir.trim() === ""}
        >
          {busy === "codes" ? "Asking Spotify…" : "Fill in details"}
        </button>
      </div>

      {busy === "codes" && (
        <div className="fill-progress">
          <div className="fill-bar">
            <i style={{ width: `${progress === null ? 0 : (progress.done / Math.max(progress.total, 1)) * 100}%` }} />
          </div>
          <span className="hint">
            {progress === null
              ? "Reading your log…"
              : `${progress.done.toLocaleString()} of ${progress.total.toLocaleString()} · ${progress.resolved.toLocaleString()} filled in · ${timeLeft(progress)}`}
          </span>
        </div>
      )}

      {codes && busy === null && (
        <p className={codes.stopped ? "status warn" : "status ok"}>
          {codes.plays_updated === 0 && codes.stopped === null ? (
            "Nothing to fill in — every play already carries what it can."
          ) : (
            <>
              Filled in {codes.plays_updated.toLocaleString()} plays across{" "}
              {(codes.from_log + codes.from_library + codes.resolved).toLocaleString()} releases
              {codes.from_log + codes.from_library > 0 &&
                `, ${(codes.from_log + codes.from_library).toLocaleString()} of them without asking Spotify`}
              .{" "}
              {codes.unresolved > 0 &&
                `${codes.unresolved.toLocaleString()} had nothing to give. `}
              {codes.stopped === null
                ? "That is all of them. "
                : `Stopped with ${codes.remaining.toLocaleString()} to go — run it again to carry on from here. `}
              Commit &amp; push your data repo to keep this.
              {/* On its own line, and said once. Spliced mid-sentence it doubled the advice
                  up — "try again in a few minutes" followed by "run it again when you can",
                  and for a rate limit "try again in about 24 hours" followed by the same. */}
              {codes.stopped !== null && (
                <span className="status-reason">{codes.stopped}</span>
              )}
            </>
          )}
        </p>
      )}
    </section>
  );
}
