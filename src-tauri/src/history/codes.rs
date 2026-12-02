//! Fill in the ISRCs the log is missing, by asking Spotify for them.
//!
//! The in-library join has three tests and the ISRC is the one that settles it: an id names a
//! *release* and the same recording sits in the catalogue under several, so two sides can hold
//! the same song under different ids. `import.rs` writes a null code for every play it merges,
//! because the export has no ISRC field to copy — which left imported plays matching on id
//! alone, and the id is exactly the test that fails when the export hands over a different
//! release from the one a playlist holds. The visible symptom was a song the user had filed
//! years ago sitting at the top of "not in a playlist".
//!
//! The name pair was meant to catch that and cannot here, for a reason specific to the export:
//! it carries one *album* artist where a playlist entry carries the full *track* artist list,
//! so anything with a guest on it compares unequal. That is also why this fixes the artists
//! while it is here. Titles are left alone — they are what you recognise a row by, and the
//! code makes the name test moot anyway.
//!
//! This is the second writer of history/plays.jsonl and inherits every rule the first one
//! documents. Order is kept trivially, because lines are rewritten where they sit; a line this
//! pass does not resolve is copied byte for byte; a line it does resolve keeps its unknown
//! fields through `extra` and its field order through the struct; and the replacement is
//! swapped in by rename.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// What Spotify knows about a recording that the log should be carrying.
struct Code {
    isrc: String,
    artists: Vec<String>,
}

#[derive(Serialize, Default)]
pub struct Report {
    pub plays: usize,
    /// Plays that already had a code, so were never in question.
    pub already_coded: usize,
    /// Plays whose uri Spotify cannot be asked about at all — local files, and anything
    /// malformed enough to have no id in it.
    pub unaskable: usize,
    /// Distinct releases the log could code from itself: the poller logged one with a code
    /// and the import logged another play of the very same release without one. Free, and
    /// taken first — they are the same release, so they are the same recording.
    pub from_log: usize,
    /// Distinct releases left for Spotify to answer, one request per fifty.
    pub looked_up: usize,
    pub resolved: usize,
    /// Asked about, and no code came back: a 404 for a release pulled from the catalogue, or
    /// a track Spotify holds no ISRC for. These are asked about again on the next run, since
    /// the log is the only record of what has been done and it has nowhere to write "asked,
    /// nothing there". The number should be small; if it isn't, that is worth knowing.
    pub unresolved: usize,
    /// Still to ask about when the pass stopped.
    pub remaining: usize,
    pub plays_updated: usize,
    /// Why it stopped early, or `None` if it got through the list.
    ///
    /// Not an error. A pass over a decade of listening is thousands of requests and Spotify's
    /// quota will end some of them part-way; every code resolved before that point is already
    /// written to the log, and the next run starts from what is left.
    pub stopped: Option<String>,
}

/// How many new codes to collect before writing them into the log.
///
/// The log is the only record of progress — a code in it is a code not asked for again — so
/// this is how much work a quota stop can cost. At 150ms a request, 200 of them is half a
/// minute, against a rewrite of a file that is 19MB after a decade of plays and takes a
/// fraction of that. Small enough to lose little, large enough that the rewrites stay noise.
const FLUSH_EVERY: usize = 200;

/// How often to tell the UI where it is. Every request would be thousands of events for a
/// number that changes too fast to read; every tenth is one about every second and a half.
const PROGRESS_EVERY: usize = 10;

#[derive(Clone, serde::Serialize)]
struct Progress {
    done: usize,
    total: usize,
    resolved: usize,
    /// Since the first request. The UI divides by `done` for a rate and estimates from
    /// there, rather than assuming `MIN_REQUEST_INTERVAL` — the pacing is a floor, and a
    /// cooldown or a slow round trip puts the real figure well above it.
    elapsed_ms: u64,
}

/// One line of the log.
///
/// `extra` is the reason this is a struct rather than a `serde_json::Value`: the named fields
/// keep the order the poller writes them in, and anything a future version adds still survives
/// a rewrite by this one. A `Value` would preserve the fields and sort them, which would churn
/// every line this pass touches for no reason.
#[derive(Deserialize, Serialize)]
struct LogLine {
    track_id: String,
    played_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    isrc: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artists: Vec<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

impl LogLine {
    fn coded(&self) -> bool {
        self.isrc.as_deref().is_some_and(|c| !c.trim().is_empty())
    }
}

/// The bare id to ask Spotify about, for a uri that has one.
///
/// `None` for a local file, which has no catalog id, and for anything whose id isn't a plain
/// Spotify id — the log is untrusted, and an unchecked `&` in a query string rewrites the
/// request's parameters. Episodes are refused by uri rather than by shape, since their ids
/// look exactly like a track's and `/v1/tracks` would answer a null for every one of them.
fn askable(uri: &str) -> Option<&str> {
    if uri.contains(':') && !uri.starts_with("spotify:track:") {
        return None;
    }
    let id = crate::track_id::bare_track_id(uri);
    crate::spotify::is_spotify_id(id).then_some(id)
}

/// What the log can answer for itself, and what is left to ask Spotify.
struct Plan {
    /// Codes already in hand, keyed by bare id.
    known: HashMap<String, Code>,
    /// Ids no line in the log carries a code for.
    lookup: Vec<String>,
    report: Report,
}

/// Read the log once and work out which codes it already holds.
///
/// A bare id names one release, so a release the poller logged with a code is that same code
/// on every other line holding that id — including the lines the import wrote without one.
/// Taking those first is free and cuts the request count by however much the two sources
/// overlap, which on a log the poller has been filling for a year is a large share of it.
///
/// Two passes over the parsed lines rather than one, because a coded line can sit anywhere
/// relative to the uncoded lines it answers for.
fn plan(log: &str) -> Plan {
    let mut r = Report::default();
    let mut known: HashMap<String, Code> = HashMap::new();
    let mut uncoded: Vec<String> = Vec::new();
    for line in log.lines() {
        let Ok(LogLine {
            track_id,
            isrc,
            artists,
            ..
        }) = serde_json::from_str::<LogLine>(line.trim())
        else {
            continue;
        };
        r.plays += 1;
        let code = isrc.as_deref().and_then(crate::history::isrc_key);
        let Some(id) = askable(&track_id) else {
            // A coded local file is no use to anything else, so it isn't counted either way.
            if code.is_some() {
                r.already_coded += 1;
            } else {
                r.unaskable += 1;
            }
            continue;
        };
        match code {
            Some(isrc) => {
                r.already_coded += 1;
                known
                    .entry(id.to_string())
                    .or_insert(Code { isrc, artists });
            }
            None => uncoded.push(id.to_string()),
        }
    }

    let mut seen = HashSet::new();
    let lookup: Vec<String> = uncoded
        .into_iter()
        .filter(|id| !known.contains_key(id) && seen.insert(id.clone()))
        .collect();
    r.from_log = known.len();
    r.looked_up = lookup.len();
    Plan {
        known,
        lookup,
        report: r,
    }
}

/// Rewrite `log` with the codes filled in, returning the new text and how many plays changed.
fn fill(log: &str, codes: &HashMap<String, Code>) -> Result<(String, usize), String> {
    // A filled line grows by the code and whatever the artists gain, call it an eighth —
    // worth guessing at all because the log is tens of megabytes by the time this matters.
    let mut out = String::with_capacity(log.len() + log.len() / 8);
    let mut updated = 0;
    for line in log.lines() {
        let trimmed = line.trim();
        let filled = serde_json::from_str::<LogLine>(trimmed)
            .ok()
            .filter(|p| !p.coded())
            .and_then(|mut p| {
                let code = {
                    let id = askable(&p.track_id)?;
                    codes.get(id)?
                };
                p.isrc = Some(code.isrc.clone());
                // Only when there is something better to say. The export gives one album
                // artist where a playlist gives the full track list, which is the asymmetry
                // worth fixing — but an early poller line with no artists at all must not
                // overwrite a thin list with an empty one.
                if !code.artists.is_empty() {
                    p.artists = code.artists.clone();
                }
                Some(p)
            });
        match filled {
            Some(p) => {
                out.push_str(&serde_json::to_string(&p).map_err(|e| e.to_string())?);
                updated += 1;
            }
            // Untouched lines are copied, not re-serialised. A line this pass has no code for
            // is none of its business, and that includes a line it could not parse.
            None => out.push_str(line),
        }
        out.push('\n');
    }
    Ok((out, updated))
}

/// Ask Spotify for every code the log is missing and write them into it.
///
/// One request per track, because that is all Spotify leaves: `GET /tracks` took fifty ids
/// at once until it was removed for development-mode apps in February 2026. A decade of
/// listening is thousands of distinct releases, so at the client's 150ms pacing this is a
/// job measured in tens of minutes, and it is built to be stopped and restarted rather than
/// to be waited out.
///
/// What makes it resumable is that it has no state of its own. Codes go into the log every
/// `FLUSH_EVERY`, and `plan` works out what is left by reading the log — so a run that stops
/// on Spotify's quota, or because the window was closed, leaves a log that the next run
/// simply continues from. Nothing has to be reconciled, because there is nothing to
/// reconcile.
///
/// No dry run, unlike the import beside it. The import has one because its rules are
/// assumptions about what counts as a play and the dry run is what tests them; there is
/// nothing to test here, and reporting anything useful would mean making every request
/// anyway. The undo is the same as the import's: commit the data repo first.
pub async fn run(
    app: &tauri::AppHandle,
    state: &crate::spotify::AppState,
    client_id: &str,
    data_dir: &Path,
) -> Result<Report, String> {
    use tauri::Emitter;

    let path = data_dir.join("history").join("plays.jsonl");
    let log = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Report::default()),
        Err(e) => return Err(format!("Couldn't read {}: {e}", path.display())),
    };

    let Plan {
        mut known,
        lookup,
        mut report,
    } = plan(&log);

    // Written back by every flush, so the log on disk is always the record of what has been
    // done and `plan` can be trusted to say what is left.
    let write_back = |known: &HashMap<String, Code>| -> Result<usize, String> {
        let (filled, updated) = fill(&log, known)?;
        crate::history::replace_log(&path, &filled)?;
        Ok(updated)
    };

    let started = std::time::Instant::now();
    let mut since_flush = 0;
    let mut asked = 0;
    for id in &lookup {
        match crate::spotify::track_by_id(state, client_id, id).await {
            Ok(Some(entry)) => match entry.isrc.as_deref().and_then(crate::history::isrc_key) {
                Some(isrc) => {
                    // Keyed on the id that was asked about, not the one that came back: with
                    // `market=from_token` Spotify can answer with a relinked release, and
                    // `entry_from` puts the requested uri back in `id` when it does.
                    known.insert(
                        crate::track_id::bare_track_id(&entry.id).to_string(),
                        Code {
                            isrc,
                            artists: entry.artists,
                        },
                    );
                    report.resolved += 1;
                    since_flush += 1;
                }
                None => report.unresolved += 1,
            },
            Ok(None) => report.unresolved += 1,
            // Spotify stopping us is the expected end of a pass this long, not a failure, so
            // what has been resolved is written before the reason is reported.
            Err(e) => {
                report.stopped = Some(e);
                break;
            }
        }
        asked += 1;
        if since_flush >= FLUSH_EVERY {
            report.plays_updated = write_back(&known)?;
            since_flush = 0;
        }
        if asked % PROGRESS_EVERY == 0 {
            let _ = app.emit(
                "history-codes-progress",
                Progress {
                    done: asked,
                    total: lookup.len(),
                    resolved: report.resolved,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                },
            );
        }
    }

    // Unconditional: the codes the log answered for itself cost no request and would
    // otherwise be thrown away by a pass that had nothing to ask about.
    report.plays_updated = write_back(&known)?;
    report.remaining = lookup.len() - asked;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: &str, isrc: Option<&str>, artists: &str) -> String {
        let code = isrc.map_or("null".to_string(), |c| format!("\"{c}\""));
        format!(
            r#"{{"track_id":"{id}","played_at":"2024-03-01T10:00:00Z","isrc":{code},"title":"One","artists":[{artists}]}}"#
        )
    }

    fn code(isrc: &str, artists: &[&str]) -> Code {
        Code {
            isrc: isrc.to_string(),
            artists: artists.iter().map(|a| a.to_string()).collect(),
        }
    }

    #[test]
    fn a_release_the_log_already_coded_once_answers_for_every_other_play_of_it() {
        // The poller writes a code; the import writes another play of the same release
        // without one. Same id, same release, so the code is already in hand.
        let log = format!(
            "{}\n{}\n",
            line(
                "spotify:track:aaa",
                Some("GBAAA0000001"),
                r#""Full","List""#
            ),
            line("spotify:track:aaa", None, r#""Album Artist""#),
        );
        let plan = plan(&log);
        assert!(plan.lookup.is_empty(), "nothing left to ask Spotify");
        assert_eq!(plan.report.from_log, 1);
        assert_eq!(plan.report.looked_up, 0);

        let (out, updated) = fill(&log, &plan.known).unwrap();
        assert_eq!(updated, 1);
        // And it takes the fuller artist list with it, which is the other half of why an
        // imported play fails the library join.
        assert_eq!(out.matches(r#""isrc":"GBAAA0000001""#).count(), 2);
        assert_eq!(out.matches(r#""artists":["Full","List"]"#).count(), 2);
    }

    #[test]
    fn a_release_the_log_has_no_code_for_is_asked_about_once_however_often_it_was_played() {
        let log = format!(
            "{}\n{}\n{}\n",
            line("spotify:track:bbb", None, ""),
            line("spotify:track:bbb", None, ""),
            line("spotify:track:ccc", None, ""),
        );
        let plan = plan(&log);
        assert_eq!(plan.lookup, vec!["bbb".to_string(), "ccc".to_string()]);
        assert_eq!(plan.report.looked_up, 2);
        assert_eq!(plan.report.plays, 3);
    }

    #[test]
    fn a_local_file_is_never_asked_about_because_it_has_no_catalog_id() {
        let log = format!("{}\n", line("spotify:local:::Some+Song:210", None, ""));
        let plan = plan(&log);
        assert!(plan.lookup.is_empty());
        assert_eq!(plan.report.unaskable, 1);
    }

    #[test]
    fn a_podcast_episode_is_refused_although_its_id_looks_like_a_tracks() {
        // `/v1/tracks` answers a null for every one of these, so asking wastes a slot in a
        // request and reads back as an unresolved track.
        let log = format!("{}\n", line("spotify:episode:dddd", None, ""));
        assert!(plan(&log).lookup.is_empty());
    }

    #[test]
    fn a_line_with_no_code_for_it_is_copied_out_exactly_as_it_came_in() {
        let original = r#"{"track_id":"spotify:track:zzz","played_at":"2024-03-01T10:00:00Z","title":"One","artists":[],"future_field":7}"#;
        let (out, updated) = fill(&format!("{original}\n"), &HashMap::new()).unwrap();
        assert_eq!(updated, 0);
        assert_eq!(out, format!("{original}\n"));
    }

    #[test]
    fn a_line_that_is_rewritten_keeps_the_fields_this_version_does_not_read() {
        let original = r#"{"track_id":"spotify:track:zzz","played_at":"2024-03-01T10:00:00Z","title":"One","artists":[],"future_field":7}"#;
        let codes = HashMap::from([("zzz".to_string(), code("GBAAA0000002", &["A"]))]);
        let (out, updated) = fill(&format!("{original}\n"), &codes).unwrap();
        assert_eq!(updated, 1);
        assert!(out.contains(r#""future_field":7"#), "{out}");
        // And in the order the poller writes, so a backfilled log stays uniform.
        assert!(out.starts_with(r#"{"track_id":"spotify:track:zzz","played_at":"2024-03-01T10:00:00Z","isrc":"GBAAA0000002","title":"One","artists":["A"]"#), "{out}");
    }

    #[test]
    fn a_code_with_no_artists_behind_it_leaves_the_ones_the_line_already_had() {
        let log = format!("{}\n", line("spotify:track:eee", None, r#""Album Artist""#));
        let codes = HashMap::from([("eee".to_string(), code("GBAAA0000003", &[]))]);
        let (out, _) = fill(&log, &codes).unwrap();
        assert!(out.contains(r#""artists":["Album Artist"]"#), "{out}");
    }

    #[test]
    fn a_line_that_already_has_a_code_is_left_alone() {
        let log = format!("{}\n", line("spotify:track:fff", Some("GBAAA0000004"), ""));
        let codes = HashMap::from([("fff".to_string(), code("GBAAA0000009", &["Wrong"]))]);
        let (out, updated) = fill(&log, &codes).unwrap();
        assert_eq!(updated, 0);
        assert!(out.contains("GBAAA0000004"), "{out}");
    }

    #[test]
    fn a_blank_code_counts_as_no_code_at_all() {
        // `isrc_key` drops a whitespace-only code rather than storing it, and this has to
        // agree or the line would be skipped as coded and never filled.
        let log = format!("{}\n", line("spotify:track:ggg", Some("   "), ""));
        let plan = plan(&log);
        assert_eq!(plan.lookup, vec!["ggg".to_string()]);
    }

    #[test]
    fn the_log_keeps_its_line_count_and_its_order_through_a_rewrite() {
        let log = format!(
            "{}\n{}\n{}\n",
            line("spotify:track:h1", None, ""),
            line("spotify:track:h2", None, ""),
            line("spotify:track:h3", None, ""),
        );
        let codes = HashMap::from([("h2".to_string(), code("GBAAA0000005", &["B"]))]);
        let (out, _) = fill(&log, &codes).unwrap();
        let ids: Vec<String> = out
            .lines()
            .map(|l| {
                serde_json::from_str::<serde_json::Value>(l).unwrap()["track_id"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            ids,
            ["spotify:track:h1", "spotify:track:h2", "spotify:track:h3"]
        );
    }
}
