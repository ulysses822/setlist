import { useState } from "react";
import { api, type ImportReport } from "./api";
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
export default function HistoryImport({ dataDir }: { dataDir: string }) {
  const git = useGit();
  const [dir, setDir] = useState("");
  const [busy, setBusy] = useState<null | "check" | "apply">(null);
  const [report, setReport] = useState<ImportReport | null>(null);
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
  // The two numbers that say whether the rules matched this export. Both should be small;
  // either being large means the import would add plays the poller already had under another
  // name or another second, so it's worth looking before writing.
  const suspect =
    report !== null &&
    report.new_plays > 0 &&
    (report.new_inside_covered_range > report.new_plays / 2 || report.near_duplicates > 0);

  return (
    <section className="card">
      <h2>6 · Backfill history from Spotify</h2>
      <p className="hint">
        The logger only sees the last 50 tracks each time it runs, and GitHub runs it less
        often than asked — so busy days lose plays. Spotify keeps your full history: request{" "}
        <strong>Extended streaming history</strong> in your account privacy settings (untick{" "}
        <em>Account data</em>, or you'll only get one year), unzip what they email you, and
        merge it in here. It reaches back to the day you created the account.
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
            {suspect && (
              <li className="secret-warn">
                Worth a look before applying:{" "}
                {report.new_inside_covered_range.toLocaleString()} of these fall inside dates
                your logger already covered
                {report.near_duplicates > 0 &&
                  `, and ${report.near_duplicates.toLocaleString()} land within two minutes of a play you already have`}
                . That usually means the two sources count plays differently rather than that
                the logger missed them, and importing would double-count.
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
                Rewrites <code>history/plays.jsonl</code> in date order, keeping every line
                it already has. Your data repo's history is the undo.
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
    </section>
  );
}
