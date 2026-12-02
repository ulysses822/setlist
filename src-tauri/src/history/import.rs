//! Merge Spotify's extended streaming history export into history/plays.jsonl.
//!
//! The poller is not a complete record and cannot be made into one. `recently-played`
//! returns the last 50 tracks and nothing older, and GitHub's scheduler grants a fraction of
//! the runs the cron asks for — measured on one real data repo, 3.57 a day against 48
//! requested, with a median gap of 6.9 hours. Any stretch holding more than 50 plays loses
//! the excess at the moment it happens.
//!
//! Spotify keeps what the poller missed. "Extended streaming history", requested from
//! account privacy settings, reaches back to the day the account was created, which is
//! further than the poller could ever reach forward. So the log's completeness does not
//! depend on fixing the schedule: it depends on being able to merge an export in, which is
//! what this module is for.
//!
//! Two things make this the only writer in `history`, and both are handled here rather than
//! left to the caller. The log is kept in timestamp order, because `page` reads it backwards
//! instead of sorting and says in as many words that this only holds while nothing else
//! writes it. And it is the one file in the data folder that cannot be regenerated from
//! Spotify on demand, so existing lines are carried across byte-for-byte and the replacement
//! is swapped in by rename.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// One record of the export. The files carry a dozen more fields — platform, country, the
/// reasons a track started and stopped, shuffle and offline flags — and none of them belong
/// in a log whose readers want a song and a time.
#[derive(Deserialize)]
struct ExportRecord {
    /// When the stream *stopped*, per the export's own Read Me. `played_at` in the log means
    /// the same thing, which is why the two can be compared at all — but "the same thing"
    /// is a claim about two different Spotify surfaces, so `Report::near_duplicates` counts
    /// how often they disagree rather than this module assuming they don't.
    ts: String,
    ms_played: u64,
    /// Null for a podcast episode, and for a track Spotify no longer has metadata for.
    spotify_track_uri: Option<String>,
    master_metadata_track_name: Option<String>,
    master_metadata_album_artist_name: Option<String>,
}

/// A line of the log, in the field order the poller writes so a merged file stays uniform.
///
/// `isrc` is always null here: the export has no ISRC, which costs the in-library join its
/// middle test (the one that matches another release of the same recording) for imported
/// plays. Id and name still apply, and a later pass could fill the codes in from
/// `/v1/tracks` — but a wrong ISRC would be worse than none, so nothing is guessed.
#[derive(Serialize)]
struct LogOut {
    track_id: String,
    played_at: String,
    isrc: Option<String>,
    title: String,
    artists: Vec<String>,
}

/// Below this, Spotify does not count the stream as a play and `recently-played` will not
/// return it, so importing it would add plays the poller never could and inflate every count
/// in the History tab against its own past.
///
/// Thirty seconds is Spotify's documented threshold for a stream counting, and the endpoint
/// documents nothing at all — but it has now been measured against one real export and a
/// real log, and it holds. Don't lower it on the strength of `short_already_logged` alone.
///
/// That log held 155 streams shorter than this, which reads at first like the cut-off being
/// wrong. The breakdown by length says otherwise. Inside the span the poller covered, the
/// share of short streams it logged runs 2.8% at 0-5s, 4.9%, 4.0%, 6.9%, 11.8%, 7.8% at
/// 25-30s — a drift, not a cliff. The same poller logged 83% of the streams over thirty
/// seconds, so if the endpoint returned short ones at all, those buckets would read near 83%
/// too. They do not, which means short streams are being excluded before the endpoint sees
/// them and the 155 are leakage — most likely fragments, since pausing and resuming a track
/// writes several export records for one listen and only one of them need share the log's
/// timestamp.
///
/// What lowering it would cost: inside that span, 3,783 short streams for ~32 real plays the
/// poller missed. Under 1% signal. Across the whole export, ~57,000 junk rows to recover
/// perhaps 2,800 plays, against 86,550 genuine ones.
const MIN_MS_PLAYED: u64 = 30_000;

/// Sort key for a log line that carries no readable timestamp, chosen to sort after every
/// real one: RFC-3339 timestamps start with a digit, and `~` is above every digit in ASCII.
const UNDATED: &str = "~";

/// How far apart two timestamps for the same song can be and still be read as one stream,
/// when deciding whether the export is describing a play the log already holds.
///
/// Only used for *reporting* (`near_duplicates`), never to drop a record. The two surfaces
/// should agree to the second; this measures whether they do.
const NEAR_SECS: i64 = 120;

// Debug so a test can `unwrap_err` on a Result carrying one, which is how the "that folder
// holds no export" case is asserted.
#[derive(Debug, Serialize)]
pub struct Report {
    pub files: usize,
    pub records: usize,
    /// Podcast episodes, and anything the export no longer has a track uri for.
    pub skipped_not_track: usize,
    /// Streams under `MIN_MS_PLAYED`.
    pub skipped_short: usize,
    /// Short streams by five-second bucket (0-5s, 5-10s, ... 25-30s), counted twice: those
    /// the log holds, and those it does not but which fall inside the span it covers.
    ///
    /// Where the real floor is. Outside that span the poller did not exist, so a missing
    /// play says nothing; inside it, the poller caught most of what the endpoint returned.
    /// So a bucket above the floor should be mostly logged and one below it barely at all,
    /// and the length where that flips is the threshold. `short_already_logged` says the
    /// current one is wrong; this says what to replace it with.
    pub short_logged_by_5s: [usize; 6],
    pub short_unlogged_in_span_by_5s: [usize; 6],
    /// Of those, how many the log already holds.
    ///
    /// The test for `MIN_MS_PLAYED`, and the only one available: the threshold is a guess at
    /// what `recently-played` does, Spotify documents no such rule for that endpoint, and the
    /// poller's own log is the only record of what it actually returned. A short stream the
    /// log holds is one `recently-played` gave us, so the filter is throwing away plays the
    /// tab already counts and the imported years will read quieter than the polled ones.
    /// Zero means the threshold matches what the poller saw.
    pub short_already_logged: usize,
    /// Records whose timestamp will not parse, or falls outside the plausible window.
    pub skipped_unparsable: usize,
    /// Export records the log already holds, matched on song and exact timestamp.
    pub duplicates: usize,
    pub new_plays: usize,
    /// Of the new plays, how many fall inside the range the log already covers.
    ///
    /// The number to read before applying. The poller was running across that range, so a
    /// large count means the export and the log disagree about what a play is — most likely
    /// `MIN_MS_PLAYED` — rather than that the poller missed that many.
    pub new_inside_covered_range: usize,
    /// Of the new plays, how many land within `NEAR_SECS` of a logged play of the same song
    /// without matching it exactly. Large means the two surfaces timestamp the same stream
    /// differently and the match needs a tolerance; near zero means exact is right.
    pub near_duplicates: usize,
    pub earliest: Option<String>,
    pub latest: Option<String>,
    /// False for a dry run, which reads the export and the log and writes nothing.
    pub applied: bool,
}

/// `(bare track id, played_at)` — the identity of a play.
///
/// Bare id rather than the uri as written: a relinked play and the catalog release it points
/// at are the same listen, and the log holds whichever one the poller saw.
fn key(track_id: &str, played_at: &str) -> (String, String) {
    (
        crate::track_id::bare_track_id(track_id).to_string(),
        played_at.to_string(),
    )
}

/// Normalise the export's timestamp to the shape the log uses.
///
/// The export writes `2026-03-04T09:12:31Z`; `recently-played` writes milliseconds,
/// `2026-03-04T09:12:31.412Z`. Comparing those as strings would call every play new, so both
/// sides are parsed and re-rendered to the second. That loses sub-second precision, which no
/// reader uses and which cannot distinguish two plays of one song anyway.
fn to_second(ts: &str) -> Option<String> {
    let when = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    if !super::plausible(&when) {
        return None;
    }
    Some(when.to_utc().format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// Whether a timestamp falls between the log's first and last play.
///
/// Not the same as the poller having been watching then — it runs a few times a day — but
/// outside this span it was not running at all, so a play's absence from the log only means
/// anything inside it.
fn in_covered_span(existing: &Existing, at: &str) -> bool {
    match (existing.earliest.as_deref(), existing.latest.as_deref()) {
        (Some(lo), Some(hi)) => at >= lo && at <= hi,
        _ => false,
    }
}

/// Seconds between two already-normalised timestamps, or None if either will not parse.
fn secs_apart(a: &str, b: &str) -> Option<i64> {
    let a = chrono::DateTime::parse_from_rfc3339(a).ok()?;
    let b = chrono::DateTime::parse_from_rfc3339(b).ok()?;
    Some((a - b).num_seconds().abs())
}

/// What the log already holds: one identity per play, plus the covered range.
struct Existing {
    keys: HashSet<(String, String)>,
    /// Every logged play as `(bare id, second-resolution timestamp)`, for the near-miss count.
    by_song: std::collections::HashMap<String, Vec<String>>,
    earliest: Option<String>,
    latest: Option<String>,
    /// The log's lines, paired with a sort key, carried across verbatim on a rewrite.
    lines: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct ExistingLine {
    track_id: String,
    played_at: String,
}

fn read_existing(path: &Path) -> Result<Existing, String> {
    let mut e = Existing {
        keys: HashSet::new(),
        by_song: std::collections::HashMap::new(),
        earliest: None,
        latest: None,
        lines: Vec::new(),
    };
    let contents = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(e),
        Err(err) => return Err(format!("Couldn't read {}: {err}", path.display())),
    };
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // A line that will not parse is still a line of the user's history, so it is kept
        // and sorted to the end — this module's job is to add plays, never to tidy them.
        // UNDATED rather than an empty key because an empty one sorts before every
        // timestamp, which would quietly move the junk to the top of the file.
        let Ok(p) = serde_json::from_str::<ExistingLine>(line) else {
            e.lines.push((UNDATED.to_string(), line.to_string()));
            continue;
        };
        let Some(at) = to_second(&p.played_at) else {
            e.lines.push((UNDATED.to_string(), line.to_string()));
            continue;
        };
        e.lines.push((at.clone(), line.to_string()));
        let (bare, _) = key(&p.track_id, &at);
        e.by_song.entry(bare).or_default().push(at.clone());
        e.keys.insert(key(&p.track_id, &at));
        if e.earliest.as_deref().is_none_or(|x| at.as_str() < x) {
            e.earliest = Some(at.clone());
        }
        if e.latest.as_deref().is_none_or(|x| at.as_str() > x) {
            e.latest = Some(at);
        }
    }
    Ok(e)
}

/// The export's audio files, in the order Spotify numbers them.
///
/// Named `Streaming_History_Audio_<years>_<n>.json`. The video files alongside them are
/// Spotify's own video content and hold no track uris, so they are not read.
fn export_files(dir: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("Couldn't read {}: {e}", dir.display()))?;
    let mut files: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("Streaming_History_Audio_") && n.ends_with(".json"))
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!(
            "No Streaming_History_Audio_*.json in {}. Unzip the export Spotify emailed you \
             and choose the folder holding those files.",
            dir.display()
        ));
    }
    Ok(files)
}

/// Read an export folder, work out what it adds to the log, and write the merged log when
/// `apply` is set.
///
/// A dry run reads both sides and reports; it is the intended first step, because
/// `new_inside_covered_range` and `near_duplicates` are what say whether the rules above
/// match this export.
pub fn run(data_dir: &Path, export_dir: &Path, apply: bool) -> Result<Report, String> {
    let log_path = data_dir.join("history").join("plays.jsonl");
    let existing = read_existing(&log_path)?;
    let files = export_files(export_dir)?;

    let mut r = Report {
        files: files.len(),
        records: 0,
        skipped_not_track: 0,
        skipped_short: 0,
        short_logged_by_5s: [0; 6],
        short_unlogged_in_span_by_5s: [0; 6],
        short_already_logged: 0,
        skipped_unparsable: 0,
        duplicates: 0,
        new_plays: 0,
        new_inside_covered_range: 0,
        near_duplicates: 0,
        earliest: None,
        latest: None,
        applied: false,
    };

    // Keyed so one export listing a play twice cannot add it twice either.
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut fresh: Vec<(String, String)> = Vec::new();

    for file in &files {
        let text = std::fs::read_to_string(file)
            .map_err(|e| format!("Couldn't read {}: {e}", file.display()))?;
        let records: Vec<ExportRecord> = serde_json::from_str(&text)
            .map_err(|e| format!("{} is not a streaming history file: {e}", file.display()))?;
        for rec in records {
            r.records += 1;
            let Some(uri) = rec.spotify_track_uri.as_deref().filter(|u| !u.is_empty()) else {
                r.skipped_not_track += 1;
                continue;
            };
            if rec.ms_played < MIN_MS_PLAYED {
                r.skipped_short += 1;
                // Checked here rather than after the threshold, because the point is exactly
                // the records the threshold removes: if the poller logged this stream, the
                // endpoint returned it and the threshold is wrong about what counts.
                if let Some(at) = to_second(&rec.ts) {
                    let bucket = ((rec.ms_played / 5_000) as usize).min(5);
                    if existing.keys.contains(&key(uri, &at)) {
                        r.short_already_logged += 1;
                        r.short_logged_by_5s[bucket] += 1;
                    } else if in_covered_span(&existing, &at) {
                        r.short_unlogged_in_span_by_5s[bucket] += 1;
                    }
                }
                continue;
            }
            let Some(at) = to_second(&rec.ts) else {
                r.skipped_unparsable += 1;
                continue;
            };
            let k = key(uri, &at);
            if existing.keys.contains(&k) || !seen.insert(k.clone()) {
                r.duplicates += 1;
                continue;
            }

            r.new_plays += 1;
            if in_covered_span(&existing, &at) {
                r.new_inside_covered_range += 1;
            }
            if let Some(times) = existing.by_song.get(&k.0) {
                if times
                    .iter()
                    .any(|t| secs_apart(t, &at).is_some_and(|d| d > 0 && d <= NEAR_SECS))
                {
                    r.near_duplicates += 1;
                }
            }
            if r.earliest.as_deref().is_none_or(|x| at.as_str() < x) {
                r.earliest = Some(at.clone());
            }
            if r.latest.as_deref().is_none_or(|x| at.as_str() > x) {
                r.latest = Some(at.clone());
            }

            let line = serde_json::to_string(&LogOut {
                track_id: uri.to_string(),
                played_at: at.clone(),
                isrc: None,
                title: rec.master_metadata_track_name.unwrap_or_default(),
                artists: rec
                    .master_metadata_album_artist_name
                    .into_iter()
                    .filter(|a| !a.is_empty())
                    .collect(),
            })
            .map_err(|e| e.to_string())?;
            fresh.push((at, line));
        }
    }

    if apply && !fresh.is_empty() {
        write_merged(&log_path, existing.lines, fresh)?;
        r.applied = true;
    }
    Ok(r)
}

/// Replace the log with its lines and the new ones, ordered by timestamp.
///
/// A stable sort, so a play the log already held keeps its position relative to another with
/// the same timestamp, and the poller's own ordering survives the rewrite untouched.
///
/// Written beside the log and renamed over it. A log half-written by a crash would be worse
/// than no import, and rename is the one filesystem operation that cannot leave that state.
fn write_merged(
    path: &Path,
    existing: Vec<(String, String)>,
    fresh: Vec<(String, String)>,
) -> Result<(), String> {
    let mut all = existing;
    all.extend(fresh);
    all.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = String::new();
    for (_, line) in &all {
        out.push_str(line);
        out.push('\n');
    }

    let dir = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let tmp = path.with_extension("jsonl.importing");
    std::fs::write(&tmp, out).map_err(|e| format!("Couldn't write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Couldn't replace {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Same shape as the helper in the parent module: a real directory under the system temp
    /// folder, named uniquely so tests can run in parallel, removed at the end.
    fn unique_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("setlist-import-{tag}-{nanos}"));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn rec(uri: &str, ts: &str, ms: u64, title: &str) -> String {
        format!(
            r#"{{"ts":"{ts}","ms_played":{ms},"spotify_track_uri":"{uri}","master_metadata_track_name":"{title}","master_metadata_album_artist_name":"An Artist"}}"#
        )
    }

    /// An export folder holding one audio file, plus the log it is merged into.
    fn fixture(
        tag: &str,
        log: &str,
        records: &[String],
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = unique_dir(tag);
        let data = root.join("data");
        let export = root.join("export");
        std::fs::create_dir_all(data.join("history")).unwrap();
        std::fs::create_dir_all(&export).unwrap();
        if !log.is_empty() {
            std::fs::write(data.join("history").join("plays.jsonl"), log).unwrap();
        }
        std::fs::write(
            export.join("Streaming_History_Audio_2024-2025_0.json"),
            format!("[{}]", records.join(",")),
        )
        .unwrap();
        (data, export)
    }

    fn log_of(data: &std::path::Path) -> String {
        std::fs::read_to_string(data.join("history").join("plays.jsonl")).unwrap_or_default()
    }

    fn cleanup(data: &std::path::Path) {
        if let Some(root) = data.parent() {
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn a_dry_run_reports_what_it_would_add_and_writes_nothing() {
        let (d, e) = fixture(
            "dry",
            "",
            &[rec(
                "spotify:track:aaa",
                "2024-03-01T10:00:00Z",
                200_000,
                "One",
            )],
        );
        let r = run(&d, &e, false).unwrap();
        assert_eq!(r.new_plays, 1);
        assert!(!r.applied);
        assert_eq!(log_of(&d), "");
        cleanup(&d);
    }

    #[test]
    fn a_stream_the_log_already_holds_is_not_imported_twice() {
        // The poller writes milliseconds and the export does not, so matching the raw
        // strings would call every overlapping play new.
        let (d, e) = fixture(
            "dupe",
            "{\"track_id\":\"spotify:track:aaa\",\"played_at\":\"2024-03-01T10:00:00.412Z\",\"title\":\"One\",\"artists\":[]}\n",
            &[rec("spotify:track:aaa", "2024-03-01T10:00:00Z", 200_000, "One")],
        );
        let r = run(&d, &e, true).unwrap();
        assert_eq!(r.duplicates, 1);
        assert_eq!(r.new_plays, 0);
        assert!(!r.applied);
        cleanup(&d);
    }

    #[test]
    fn a_play_logged_under_a_relinked_uri_matches_the_catalog_one_the_export_names() {
        // The poller recorded whichever uri Spotify handed it; the export names the track by
        // another release. One listen, so it must not be added a second time.
        let (d, e) = fixture(
            "relink",
            "{\"track_id\":\"aaa\",\"played_at\":\"2024-03-01T10:00:00Z\",\"title\":\"One\",\"artists\":[]}\n",
            &[rec("spotify:track:aaa", "2024-03-01T10:00:00Z", 200_000, "One")],
        );
        let r = run(&d, &e, true).unwrap();
        assert_eq!(r.duplicates, 1);
        cleanup(&d);
    }

    #[test]
    fn a_skip_shorter_than_a_play_is_left_out() {
        // recently-played will not return a stream this short, so importing it would add
        // plays the poller never could and inflate every count against its own past.
        let (d, e) = fixture(
            "short",
            "",
            &[rec(
                "spotify:track:aaa",
                "2024-03-01T10:00:00Z",
                4_000,
                "One",
            )],
        );
        let r = run(&d, &e, true).unwrap();
        assert_eq!(r.skipped_short, 1);
        assert_eq!(r.new_plays, 0);
        cleanup(&d);
    }

    /// Whether `recently-played` returns a stream under the threshold is undocumented —
    /// Spotify's reference for that endpoint says nothing about a minimum, and the poller's
    /// own log is the only evidence of what it really returned. So the dry run counts the
    /// short records the log already holds: each one is a play the endpoint did return and
    /// the threshold is discarding.
    #[test]
    fn a_short_stream_the_log_already_holds_is_counted_against_the_threshold() {
        let (d, e) = fixture(
            "shortlogged",
            // The poller logged this one, so `recently-played` returned it despite the
            // stream being under MIN_MS_PLAYED.
            "{\"track_id\":\"spotify:track:aaa\",\"played_at\":\"2024-03-01T10:00:00Z\",\"title\":\"One\",\"artists\":[\"A\"]}\n",
            &[
                rec("spotify:track:aaa", "2024-03-01T10:00:00Z", 4_000, "One"),
                // A short one the log does not hold says nothing either way.
                rec("spotify:track:bbb", "2024-03-01T11:00:00Z", 4_000, "Two"),
            ],
        );
        let r = run(&d, &e, true).unwrap();
        assert_eq!(r.skipped_short, 2);
        assert_eq!(r.short_already_logged, 1);
        // Still skipped, either way: this measures the threshold, it does not override it.
        assert_eq!(r.new_plays, 0);
        cleanup(&d);
    }

    /// The buckets are what a threshold gets chosen from, so they have to split the two
    /// populations correctly: logged against not-logged-but-inside-the-span. A short stream
    /// from before the poller existed belongs in neither — its absence says nothing.
    #[test]
    fn short_streams_are_bucketed_by_length_and_only_judged_inside_the_logs_span() {
        let (d, e) = fixture(
            "buckets",
            // The span runs 10:00 to 12:00 on 2024-03-01.
            "{\"track_id\":\"spotify:track:aaa\",\"played_at\":\"2024-03-01T10:00:00Z\",\"title\":\"A\",\"artists\":[]}\n{\"track_id\":\"spotify:track:zzz\",\"played_at\":\"2024-03-01T12:00:00Z\",\"title\":\"Z\",\"artists\":[]}\n",
            &[
                // Logged, 22s -> the 20-25s bucket.
                rec("spotify:track:aaa", "2024-03-01T10:00:00Z", 22_000, "A"),
                // Inside the span, not logged, 2s -> the 0-5s bucket.
                rec("spotify:track:bbb", "2024-03-01T11:00:00Z", 2_000, "B"),
                // Before the poller existed: counted as short, but in neither distribution.
                rec("spotify:track:ccc", "2020-01-01T10:00:00Z", 2_000, "C"),
            ],
        );
        let r = run(&d, &e, true).unwrap();
        assert_eq!(r.skipped_short, 3);
        assert_eq!(r.short_already_logged, 1);
        assert_eq!(r.short_logged_by_5s, [0, 0, 0, 0, 1, 0]);
        assert_eq!(r.short_unlogged_in_span_by_5s, [1, 0, 0, 0, 0, 0]);
        cleanup(&d);
    }

    #[test]
    fn a_threshold_that_matches_the_poller_counts_nothing_against_itself() {
        let (d, e) = fixture(
            "shortclean",
            "{\"track_id\":\"spotify:track:aaa\",\"played_at\":\"2024-03-01T10:00:00Z\",\"title\":\"One\",\"artists\":[\"A\"]}\n",
            &[
                // The logged play, at full length: a duplicate, not evidence about the floor.
                rec("spotify:track:aaa", "2024-03-01T10:00:00Z", 200_000, "One"),
                rec("spotify:track:bbb", "2024-03-01T11:00:00Z", 4_000, "Two"),
            ],
        );
        let r = run(&d, &e, true).unwrap();
        assert_eq!(r.duplicates, 1);
        assert_eq!(r.skipped_short, 1);
        assert_eq!(r.short_already_logged, 0);
        cleanup(&d);
    }

    #[test]
    fn a_podcast_episode_is_left_out() {
        let (d, e) = fixture("pod", "", &[]);
        std::fs::write(
            e.join("Streaming_History_Audio_2024-2025_0.json"),
            r#"[{"ts":"2024-03-01T10:00:00Z","ms_played":900000,"spotify_track_uri":null,"spotify_episode_uri":"spotify:episode:zzz","master_metadata_track_name":null,"master_metadata_album_artist_name":null}]"#,
        )
        .unwrap();
        let r = run(&d, &e, true).unwrap();
        assert_eq!(r.skipped_not_track, 1);
        assert_eq!(r.new_plays, 0);
        cleanup(&d);
    }

    #[test]
    fn the_merged_log_stays_in_timestamp_order() {
        // page() reads the log backwards instead of sorting, so an import that appended
        // older plays to the end would silently reverse part of the History tab.
        let (d, e) = fixture(
            "order",
            "{\"track_id\":\"spotify:track:aaa\",\"played_at\":\"2024-03-01T10:00:00Z\",\"title\":\"Middle\",\"artists\":[]}\n",
            &[
                rec("spotify:track:bbb", "2023-01-01T10:00:00Z", 200_000, "Older"),
                rec("spotify:track:ccc", "2025-06-01T10:00:00Z", 200_000, "Newer"),
            ],
        );
        run(&d, &e, true).unwrap();
        let titles: Vec<String> = log_of(&d)
            .lines()
            .map(|l| {
                serde_json::from_str::<serde_json::Value>(l).unwrap()["title"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(titles, vec!["Older", "Middle", "Newer"]);
        cleanup(&d);
    }

    #[test]
    fn an_existing_line_is_carried_across_exactly_as_it_was() {
        // The log is the one file here that cannot be regenerated from Spotify, so a rewrite
        // must not reformat it or drop a field this version happens not to read.
        let original = r#"{"track_id":"spotify:track:aaa","played_at":"2024-03-01T10:00:00Z","isrc":"GBAAA0000001","title":"One","artists":["An Artist"],"future_field":7}"#;
        let (d, e) = fixture(
            "verbatim",
            &format!("{original}\n"),
            &[rec(
                "spotify:track:bbb",
                "2025-01-01T10:00:00Z",
                200_000,
                "Two",
            )],
        );
        run(&d, &e, true).unwrap();
        assert!(log_of(&d).lines().any(|l| l == original));
        cleanup(&d);
    }

    #[test]
    fn plays_inside_the_range_the_log_covers_are_counted_separately() {
        // The calibration number. The poller was running across this range, so anything the
        // export adds inside it is a disagreement about what counts as a play, not a gap.
        let (d, e) = fixture(
            "covered",
            "{\"track_id\":\"spotify:track:aaa\",\"played_at\":\"2024-03-01T10:00:00Z\",\"title\":\"A\",\"artists\":[]}\n{\"track_id\":\"spotify:track:zzz\",\"played_at\":\"2024-03-03T10:00:00Z\",\"title\":\"B\",\"artists\":[]}\n",
            &[
                rec("spotify:track:bbb", "2024-03-02T10:00:00Z", 200_000, "Inside"),
                rec("spotify:track:ccc", "2026-01-01T10:00:00Z", 200_000, "After"),
            ],
        );
        let r = run(&d, &e, false).unwrap();
        assert_eq!(r.new_plays, 2);
        assert_eq!(r.new_inside_covered_range, 1);
        cleanup(&d);
    }

    #[test]
    fn a_play_the_two_sources_timestamp_a_minute_apart_is_flagged_not_dropped() {
        // If this count comes back large on a real export, the two surfaces disagree about
        // when a stream ended and the match needs a tolerance. It must never silently drop.
        let (d, e) = fixture(
            "near",
            "{\"track_id\":\"spotify:track:aaa\",\"played_at\":\"2024-03-01T10:00:00Z\",\"title\":\"One\",\"artists\":[]}\n",
            &[rec("spotify:track:aaa", "2024-03-01T10:01:00Z", 200_000, "One")],
        );
        let r = run(&d, &e, false).unwrap();
        assert_eq!(r.near_duplicates, 1);
        assert_eq!(r.new_plays, 1);
        assert_eq!(r.duplicates, 0);
        cleanup(&d);
    }

    #[test]
    fn the_same_stream_listed_twice_in_one_export_is_added_once() {
        let (d, e) = fixture(
            "twice",
            "",
            &[
                rec("spotify:track:aaa", "2024-03-01T10:00:00Z", 200_000, "One"),
                rec("spotify:track:aaa", "2024-03-01T10:00:00Z", 200_000, "One"),
            ],
        );
        let r = run(&d, &e, true).unwrap();
        assert_eq!(r.new_plays, 1);
        assert_eq!(r.duplicates, 1);
        assert_eq!(log_of(&d).lines().count(), 1);
        cleanup(&d);
    }

    #[test]
    fn a_timestamp_outside_the_plausible_window_is_left_out() {
        let (d, e) = fixture(
            "implausible",
            "",
            &[rec(
                "spotify:track:aaa",
                "1999-01-01T10:00:00Z",
                200_000,
                "One",
            )],
        );
        let r = run(&d, &e, true).unwrap();
        assert_eq!(r.skipped_unparsable, 1);
        assert_eq!(r.new_plays, 0);
        cleanup(&d);
    }

    #[test]
    fn a_folder_with_no_export_in_it_says_so_rather_than_importing_nothing() {
        let (d, e) = fixture("noexport", "", &[]);
        std::fs::remove_file(e.join("Streaming_History_Audio_2024-2025_0.json")).unwrap();
        let err = run(&d, &e, true).unwrap_err();
        assert!(err.contains("Streaming_History_Audio"), "{err}");
        cleanup(&d);
    }

    #[test]
    fn importing_into_a_data_folder_with_no_log_yet_creates_one() {
        let (d, e) = fixture(
            "nolog",
            "",
            &[rec(
                "spotify:track:aaa",
                "2024-03-01T10:00:00Z",
                200_000,
                "One",
            )],
        );
        let r = run(&d, &e, true).unwrap();
        assert!(r.applied);
        assert_eq!(log_of(&d).lines().count(), 1);
        cleanup(&d);
    }

    #[test]
    fn a_log_line_that_will_not_parse_keeps_its_place_rather_than_being_dropped() {
        // Adding plays is this module's job; tidying them is not.
        let (d, e) = fixture(
            "junk",
            "not json at all\n{\"track_id\":\"spotify:track:aaa\",\"played_at\":\"2024-03-01T10:00:00Z\",\"title\":\"A\",\"artists\":[]}\n",
            &[rec("spotify:track:bbb", "2025-01-01T10:00:00Z", 200_000, "Two")],
        );
        run(&d, &e, true).unwrap();
        let log = log_of(&d);
        assert_eq!(log.lines().count(), 3);
        // Sorted to the end rather than the top: an empty sort key would rank it before
        // every real timestamp and shuffle unreadable lines to the front of the file.
        assert_eq!(log.lines().last().unwrap(), "not json at all");
        cleanup(&d);
    }
}
