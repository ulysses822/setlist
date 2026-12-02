// The charts half of the History tab: one timeline and one weekday-by-hour profile, both
// following a single selection.
//
// Two charts rather than one per time frame. A timeline answers questions about absolute
// position — am I listening more than I was, when did I stop — so its grain follows the
// zoom. A profile answers questions about position within a cycle — when in the day, which
// days of the week — so it stays the same shape at every zoom and only changes what it is
// averaging over. The breadcrumb is the only visible state; there is no mode to switch.
//
// The timeline and the profile are derived from the day buckets the tab already holds, so
// drilling between them costs a re-render and no IPC. The top-tracks list is the exception:
// it needs the plays themselves, which only the backend has, so it is fetched per selection.
//
// Named Charts rather than Stats because the shaping lives in `historyStats.ts`, and two
// modules in one directory whose names differ only by a capital are a Windows-only build
// break: NTFS is case-insensitive, so TypeScript resolving `./HistoryStats` probes
// `HistoryStats.ts` first and lands on `historyStats.ts` instead of this file. Linux CI
// cannot see it — `fileNames.test.ts` is the guard that can.

import AddToPlaylist from "./AddToPlaylist";
import RowPlayButton from "./RowPlayButton";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { api, type TopTrack } from "./api";
import {
  type DayBucket,
  heatStep,
  monthLabel,
  profile,
  type Profile,
  type Selection,
  selectedDays,
  timeline,
  type Timeline,
  weekdayName,
  weekLabel,
} from "./historyStats";
import { bareId, isLocalTrack } from "./metricsCalc";
import { useNowPlaying } from "./player";

/** Rows shown before "Show more". */
const TOP_N = 25;
/** Rows the rollup is asked for, and the ceiling "Show more" opens to.
 *
 *  Always fetched in full rather than re-requesting on expand, for two reasons. The rollup
 *  walks every play in range whatever the limit — `limit` only truncates the sorted result —
 *  so asking for 100 costs the same as asking for 25, and 100 rows is about 20 KB over IPC.
 *  And it is what lets the button know whether there is anything more to show without the
 *  rollup having to report a total it otherwise has no reason to send. */
const TOP_MAX = 100;

interface Props {
  /** Every local day the log covers, newest last, as `history_summary` sent them. */
  days: DayBucket[];
  sel: Selection;
  onSelect: (sel: Selection) => void;
}

/** What the selection is called, for the breadcrumb and the chart notes. */
function title(sel: Selection): string {
  if (sel.level === "all") return "All time";
  if (sel.level === "year") return sel.key;
  if (sel.level === "month") return monthLabel(sel.key);
  return weekLabel(sel.key);
}

/** What the bars are and what clicking one does, said once per grain. */
function grainNote(grain: Timeline["grain"]): string {
  if (grain === "year") return "one bar per year · click a bar to open it";
  if (grain === "month") return "one bar per month · click a bar to open it";
  if (grain === "week") return "one bar per week · click a bar to open its month";
  return "one bar per day";
}

/**
 * The two charts, split out of the body and memoised on what they are drawn from.
 *
 * The top-tracks rollup is fetched per selection and lands well after the charts do — 16.6ms
 * in the app's own profiler on one real log. `setTop` re-renders this component, and without
 * the split that second pass re-reconciled every timeline column and all 168 profile cells to
 * fill in a list of eight rows, which is the gap you could see between clicking Charts and
 * the view settling. `tl` and `prof` come straight from the useMemos below, so their identity
 * only changes when the selection does and these skip the rollup's render entirely.
 *
 * This is the same separation the fetch already assumed: a failed rollup was always meant to
 * cost the list and not the charts above it.
 */
const TimelineBars = memo(function TimelineBars({
  tl,
  onSelect,
}: {
  tl: Timeline;
  onSelect: (sel: Selection) => void;
}) {
  return (
    <div className="tl">
      {tl.bars.map((b) => {
        const tip = `${b.label} · ${b.value === 0 ? "no plays" : `${b.value} plays`}`;
        // A zero column is drawn as a flat rule rather than a 2px bar, so a day off
        // reads as a gap instead of as "one or two".
        const style = { height: b.value === 0 ? "2px" : `${Math.max(3, (b.value / tl.scale) * 100)}%` };
        return (
          <div className="tl-col" key={b.key}>
            <div className="tl-track">
              {b.into ? (
                <button
                  className={`tl-bar ${b.value === 0 ? "zero" : ""}`}
                  style={style}
                  title={tip}
                  aria-label={tip}
                  onClick={() => onSelect(b.into as Selection)}
                />
              ) : (
                <div className={`tl-bar flat ${b.value === 0 ? "zero" : ""}`} style={style} title={tip} />
              )}
            </div>
            <span className="tl-tick">{b.tick}</span>
          </div>
        );
      })}
    </div>
  );
});

const ProfileGrid = memo(function ProfileGrid({
  prof,
  averaged,
}: {
  prof: Profile;
  averaged: boolean;
}) {
  return (
            <div className="hm">
              {prof.grid.map((row, dow) => (
                <div className="hm-row" key={dow}>
                  <span className="hm-day">{weekdayName(dow)}</span>
                  {row.map((v, h) => {
                    const step = heatStep(v, prof.max);
                    const shown =
                      v <= 0
                        ? "no plays"
                        : averaged
                          ? `${v.toFixed(1)} plays on average`
                          : `${v} ${v === 1 ? "play" : "plays"}`;
                    return (
                      <i
                        key={h}
                        className={`hm-cell ${step === 0 ? "zero" : ""}`}
                        style={step === 0 ? undefined : { background: `var(--heat-${step})` }}
                        title={`${weekdayName(dow)} ${String(h).padStart(2, "0")}:00 — ${shown}`}
                      />
                    );
                  })}
                </div>
              ))}
              <div className="hm-row hm-axis">
                <span />
                {Array.from({ length: 24 }, (_, h) => (
                  <span key={h}>{h % 6 === 0 ? String(h).padStart(2, "0") : ""}</span>
                ))}
              </div>
            </div>
  );
});

export default function HistoryCharts({ days, sel, onSelect }: Props) {
  const player = useNowPlaying();

  const picked = useMemo(() => selectedDays(days, sel), [days, sel]);
  const tl = useMemo(() => timeline(days, sel), [days, sel]);
  // Averaged at every rung but the week, where the selection already holds one of each
  // weekday and the mean would just be the count under a misleading label.
  const averaged = sel.level !== "week";
  const prof = useMemo(() => profile(picked, averaged), [picked, averaged]);
  // The range rather than the day list: the backend only needs the ends, and keying the
  // effect on two strings stops it re-running when the same selection is recomputed.
  const from = picked.length > 0 ? picked[0].iso : "";
  const to = picked.length > 0 ? picked[picked.length - 1].iso : "";
  /** null until the rollup answers. `[]` is a real answer — it means nothing ranked here —
   *  and the two were the same value before, so the empty-state copy was shown for the
   *  length of every fetch and then replaced by the rows. That flash is what reading the
   *  charts felt like stuttering: the frame was never slow, it just painted twice. */
  const [top, setTop] = useState<TopTrack[] | null>(null);
  /** Narrow the rollup to songs no playlist holds. The point of the list at that setting is
   *  the shortlist an imported log otherwise buries: a decade of unplaylisted plays is tens
   *  of thousands of rows in no useful order, and the one played forty times is the keeper. */
  const [outsideOnly, setOutsideOnly] = useState(false);
  /** Bare ids staged from this list, so a row stops offering what it just did. Mirrors the
   *  same optimism in HistoryView, and reset the same way — by the next read. */
  const [staged, setStaged] = useState<Set<string>>(new Set());
  const [note, setNote] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  /** Whether the list is showing past `TOP_N`. Reset whenever the rollup is re-run below:
   *  a new selection is a new ranking, and carrying the expansion across would leave the
   *  card tall for a week that has four rows in it. */
  const [expanded, setExpanded] = useState(false);
  /** How many rows the list held the last time it answered, which is what the placeholder
   *  reserves height for. A flat `TOP_N` was right while that was 8 and is wrong at 25: a
   *  quiet week ranking four songs would reserve 25 rows and then collapse the card by 600px,
   *  which is the same jolt the placeholder exists to prevent, pointing the other way. The
   *  previous answer is a good guess because drilling in narrows the range monotonically. */
  const lastCount = useRef(TOP_N);
  useEffect(() => {
    if (from === "") {
      setTop([]);
      return;
    }
    setTop(null);
    setExpanded(false);
    let dropped = false;
    api
      .historyTop(from, to, outsideOnly, TOP_MAX)
      .then((t) => {
        if (dropped) return;
        lastCount.current = Math.min(t.length, TOP_N);
        setTop(t);
      })
      // A failed rollup costs the list, not the charts above it, which are already drawn.
      .catch(() => {
        if (!dropped) setTop([]);
      });
    return () => {
      dropped = true;
    };
  }, [from, to, outsideOnly]);

  const plays = picked.reduce((a, d) => a + d.total, 0);
  const topMax = top && top.length > 0 ? top[0].count : 1;
  // Sliced here rather than at the request, so the bars keep one scale: every row is drawn
  // against the leader of the whole ranking, not against the leader of the part on screen.
  const shown = top === null ? [] : expanded ? top : top.slice(0, TOP_N);

  if (days.length === 0) {
    return (
      <p className="hint pad">
        Nothing to chart yet — the log has no plays with a timestamp these charts can read.
      </p>
    );
  }

  return (
    <>
      <div className="crumb">
        {sel.level !== "all" && (
          <>
            <button className="link" onClick={() => onSelect({ level: "all" })}>
              All time
            </button>
            <span className="sep">›</span>
          </>
        )}
        {(sel.level === "month" || sel.level === "week") && (
          <>
            <button
              className="link"
              onClick={() => onSelect({ level: "year", key: sel.key.slice(0, 4) })}
            >
              {sel.key.slice(0, 4)}
            </button>
            <span className="sep">›</span>
          </>
        )}
        {sel.level === "week" && (
          <>
            <button
              className="link"
              onClick={() => onSelect({ level: "month", key: sel.key.slice(0, 7) })}
            >
              {monthLabel(sel.key.slice(0, 7))}
            </button>
            <span className="sep">›</span>
          </>
        )}
        <span className="here">{title(sel)}</span>
        <span className="crumb-count">
          {plays.toLocaleString()} {plays === 1 ? "play" : "plays"} · {picked.length}{" "}
          {picked.length === 1 ? "day" : "days"}
        </span>
      </div>

      {picked.length === 0 ? (
        <p className="hint pad">
          The log doesn&apos;t cover {title(sel)} any more. Go back to all time to start again.
        </p>
      ) : (
        <>
          <div className="chart-head">
            <h3>Plays over time</h3>
            <span className="chart-note">
              {tl.grain === "day"
                ? sel.level === "month"
                  ? "one bar per day · click a bar to open its week"
                  : "one bar per day, on the same scale as the month it came from"
                : grainNote(tl.grain)}
            </span>
          </div>
          <TimelineBars tl={tl} onSelect={onSelect} />

          <div className="chart-head">
            <h3>{averaged ? "A typical week" : "That week, hour by hour"}</h3>
            <span className="chart-note">
              {averaged
                ? `average plays per hour across ${sel.level === "all" ? "the whole log" : title(sel)}`
                : "the plays themselves, not an average"}
            </span>
          </div>
          <ProfileGrid prof={prof} averaged={averaged} />
          <div className="heat-scale">
            <span>fewer</span>
            {[1, 2, 3, 4, 5].map((n) => (
              <i key={n} style={{ background: `var(--heat-${n})` }} />
            ))}
            <span>more</span>
          </div>

          <div className="chart-head">
            <h3>What you played</h3>
            <span className="chart-note">
              most played {sel.level === "all" ? "overall" : `in ${title(sel)}`}
            </span>
          </div>
          <div className="lib-sort">
            <button
              className={`seg ${outsideOnly ? "" : "active"}`}
              onClick={() => setOutsideOnly(false)}
            >
              Everything
            </button>
            <button
              className={`seg ${outsideOnly ? "active" : ""}`}
              onClick={() => setOutsideOnly(true)}
            >
              Not in a playlist
            </button>
          </div>

          {note && (
            <p className={`status ${note.kind}`}>
              {note.text}
              <button className="link" onClick={() => setNote(null)}>
                Dismiss
              </button>
            </p>
          )}

          {top === null ? (
            // Holds the list's own height, so the rows land in the space already reserved
            // for them rather than growing the card out from under the charts.
            <ol className="top-list" aria-busy="true">
              {Array.from({ length: lastCount.current }, (_, i) => (
                <li className="top-row top-row-pending" key={i} />
              ))}
            </ol>
          ) : top.length === 0 ? (
            <p className="hint pad">
              {outsideOnly
                ? `Everything you played in ${title(sel).toLowerCase()} is in a playlist.`
                : "No plays to rank here."}
            </p>
          ) : (
            <ol className="top-list">
              {shown.map((t, i) => {
                const marked = !t.in_library && !staged.has(bareId(t.id));
                return (
                  <li className="top-row" key={t.id}>
                    {/* Numbered explicitly rather than by the `ol` marker, which `list-style:
                        none` turns off and which cannot be placed inside the row's grid. */}
                    <span className="top-rank">{i + 1}</span>
                    <RowPlayButton
                      trackId={t.id}
                      title={isLocalTrack(t.id) ? "Local file" : "Play"}
                      disabled={isLocalTrack(t.id)}
                      onPlay={() => player?.play(null, null, [t.id])}
                    />
                    <span className="top-title">{t.title}</span>
                    <span className="top-artist">{t.artists.join(", ")}</span>
                    <span className="top-bar">
                      <i style={{ width: `${(t.count / topMax) * 100}%` }} />
                    </span>
                    <span className="top-n">{t.count}</span>
                    {/* Drawn whether marked or not, so the add button keeps its column when
                        a row loses the mark. Same reason as the log rows. */}
                    {marked ? (
                      <span className="play-outside" title="Not in any of your playlists">
                        not in a playlist
                      </span>
                    ) : (
                      <span />
                    )}
                    <AddToPlaylist
                      trackId={t.id}
                      disabled={isLocalTrack(t.id)}
                      onDone={(name, added) => {
                        setStaged((s) => new Set(s).add(bareId(t.id)));
                        setNote({
                          kind: "ok",
                          text: added
                            ? `Added ${t.title} to ${name}. Review and send it from Library.`
                            : `${name} already has ${t.title}.`,
                        });
                      }}
                      onError={(text) => setNote({ kind: "err", text })}
                    />
                  </li>
                );
              })}
            </ol>
          )}
          {top !== null && !expanded && top.length > TOP_N && (
            <button className="link top-more" onClick={() => setExpanded(true)}>
              Show all {top.length}
              {top.length === TOP_MAX ? "+" : ""}
            </button>
          )}
        </>
      )}
    </>
  );
}
