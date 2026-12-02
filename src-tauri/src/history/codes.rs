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
//! The name pair was meant to catch that and cannot here, for a reason specific to the
//! export: it carries one *album* artist where a playlist entry carries the full *track*
//! artist list, so anything with a guest on it compares unequal.
//!
//! Be clear about what fixing the artists is worth, though, because it is less than it looks.
//! `in_library` tries the code before the name pair, so for any play this pass has touched
//! the code has already decided and the fuller artist list is never read — it only decides
//! where a play's code matches nothing, which in practice means a *playlist* track carrying
//! no code of its own. The artists are written mainly because they are what the log rows and
//! the top-track list show you, and one album artist where a song has four reads as wrong.
//! Titles are left alone: they are what you recognise a row by, and the code settles the
//! match regardless.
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
    /// Distinct releases a playlist file already held the code for. Also free.
    pub from_library: usize,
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

/// What the playlist files can answer before Spotify is asked anything.
///
/// A pull writes each track's ISRC into its playlist file, so the library is already a map
/// from release id to code — for every song that has been filed. Reading it costs nothing
/// and it was being ignored: the first real run spent 601 requests to resolve 595 releases,
/// and some unknown share of those were sitting in a playlist file the whole time.
struct FromLibrary {
    codes: HashMap<String, Code>,
    /// Lowercased titles. Used only to decide what to ask about first — a log title the
    /// library also holds is a candidate for a wrong "not in a playlist", which is the thing
    /// worth spending the day's quota on. It never decides whether a play matches; the ISRC
    /// still does that.
    titles: HashSet<String>,
}

fn from_library(data_dir: &Path, staging_dir: &Path) -> Result<FromLibrary, String> {
    let mut codes = HashMap::new();
    let mut titles = HashSet::new();
    for track in crate::spotify::read_all_local(data_dir, staging_dir)?
        .into_iter()
        .flat_map(|p| p.tracks)
    {
        let title = track.title.trim().to_lowercase();
        if !title.is_empty() {
            titles.insert(title);
        }
        if let Some(isrc) = track.isrc.as_deref().and_then(crate::history::isrc_key) {
            codes
                .entry(crate::track_id::bare_track_id(&track.id).to_string())
                .or_insert(Code {
                    isrc,
                    artists: track.artists,
                });
        }
    }
    Ok(FromLibrary { codes, titles })
}

/// What is already known, and what is left to ask Spotify, in the order worth asking.
struct Plan {
    /// Codes already in hand, keyed by bare id.
    known: HashMap<String, Code>,
    /// Ids nothing local carries a code for, most useful first.
    lookup: Vec<String>,
    report: Report,
}

/// One uncoded release, with what is needed to decide how much its code is worth.
struct Candidate {
    id: String,
    plays: usize,
    /// Whether the library holds a song by this name. See `FromLibrary::titles`.
    named_in_library: bool,
}

/// Read the log once, take every code that can be had for free, and order the rest.
///
/// Two local sources answer before Spotify is asked. A bare id names one release, so a
/// release the poller logged with a code is that code on every other line holding that id,
/// including the lines the import wrote without one. And the playlist files hold a code for
/// every track that has been filed. Both are free.
///
/// What is left is ordered rather than left in the order it was logged, because the budget
/// that matters is a day's requests and the list is longer than one. A release whose title
/// the library also holds is a candidate for a wrong "not in a playlist" badge, which is the
/// complaint this whole pass exists to answer; after that, the most-played releases, whose
/// codes are what stop one song ranking as two. The order changes who is asked first and
/// nothing else — a code either comes back or it doesn't, and the ISRC still decides every
/// match.
fn plan(log: &str, library: &FromLibrary) -> Plan {
    let mut r = Report::default();
    let mut known: HashMap<String, Code> = HashMap::new();
    let mut uncoded: Vec<Candidate> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();

    for line in log.lines() {
        let Ok(LogLine {
            track_id,
            isrc,
            title,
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
            None => match seen.get(id) {
                Some(&at) => uncoded[at].plays += 1,
                None => {
                    seen.insert(id.to_string(), uncoded.len());
                    uncoded.push(Candidate {
                        id: id.to_string(),
                        plays: 1,
                        named_in_library: library.titles.contains(&title.trim().to_lowercase()),
                    });
                }
            },
        }
    }

    let mut lookup = Vec::new();
    for c in &uncoded {
        if known.contains_key(&c.id) {
            r.from_log += 1;
        } else if let Some(code) = library.codes.get(&c.id) {
            r.from_library += 1;
            known.insert(
                c.id.clone(),
                Code {
                    isrc: code.isrc.clone(),
                    artists: code.artists.clone(),
                },
            );
        } else {
            lookup.push(c);
        }
    }
    // Stable, so releases of equal weight keep the order they were logged in and a stopped
    // run resumes on the same list rather than a reshuffled one.
    lookup.sort_by(|a, b| {
        b.named_in_library
            .cmp(&a.named_in_library)
            .then_with(|| b.plays.cmp(&a.plays))
    });
    let lookup: Vec<String> = lookup.into_iter().map(|c| c.id.clone()).collect();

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
                // artist where a play of the same song should read with all of them — but an
                // early poller line with no artists at all must not overwrite a thin list
                // with an empty one. See the module docs for why this is mostly cosmetic.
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

/// How many ids to stage in the scratch playlist per round.
///
/// A round costs one write per hundred ids and one read per fifty, so a thousand is about
/// thirty requests and the per-round overhead is already negligible at that size. It is also
/// how much a stopped run can lose, since the log is written once a round.
const ROUND: usize = 1_000;

/// Ask Spotify for every code the log is missing and write them into it.
///
/// Through a scratch playlist rather than one request per track. Spotify removed the batch
/// track read for development-mode apps in February 2026, and one real run showed what the
/// replacement costs: 601 requests resolved 595 releases and then earned a 429 with a
/// 86,255-second Retry-After — a daily quota, not a pacing complaint, so asking more slowly
/// would not have helped. Twelve thousand releases at that rate is three weeks. The playlist
/// endpoints kept their batch sizes, so writing the ids into a playlist and reading it back
/// is about thirty requests per thousand instead of a thousand.
///
/// Resumable, and with no state of its own to make it so: codes go into the log at the end
/// of every round, and `plan` works out what is left by reading the log. A run stopped by
/// the quota, or by the window closing, leaves a log the next run continues from.
///
/// No dry run, unlike the import beside it. The import has one because its rules are
/// assumptions about what counts as a play and the dry run is what tests them; there is
/// nothing to test here, and reporting anything useful would mean doing the work. The undo
/// is the same as the import's: commit the data repo first.
pub async fn run(
    app: &tauri::AppHandle,
    state: &crate::spotify::AppState,
    client_id: &str,
    data_dir: &Path,
    staging_dir: &Path,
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
    } = plan(&log, &from_library(data_dir, staging_dir)?);

    // Written after every round, so the log on disk is always the record of what has been
    // done and `plan` can be trusted next time to say what is left.
    let write_back = |known: &HashMap<String, Code>| -> Result<usize, String> {
        let (filled, updated) = fill(&log, known)?;
        crate::history::replace_log(&path, &filled)?;
        Ok(updated)
    };

    if lookup.is_empty() {
        report.plays_updated = write_back(&known)?;
        return Ok(report);
    }

    let pid = crate::spotify::scratch_playlist(state, client_id).await?;
    let started = std::time::Instant::now();
    let mut asked = 0;

    for round in lookup.chunks(ROUND) {
        // One repeat before giving up on a round, because a round is safe to repeat: it
        // begins by *replacing* the playlist's contents, so whatever a failed attempt left
        // behind is overwritten rather than added to, and the positions still line up.
        //
        // Worth having because the first real run of this ended after a single round on a
        // 503 — Spotify's gateway with nothing to route to, gone again a minute later. A
        // pass of eleven rounds that any one blip can end is a pass nobody can finish.
        //
        // Not when Spotify has asked us to wait, though: a cooldown is standing instruction
        // to stop, and repeating into it spends a request to be told so again.
        let mut attempt = crate::spotify::codes_via_playlist(state, client_id, &pid, round).await;
        if attempt.is_err() && state.cooldown_secs() == 0 {
            attempt = crate::spotify::codes_via_playlist(state, client_id, &pid, round).await;
        }
        match attempt {
            Ok(answers) => {
                for (id, answer) in round.iter().zip(answers) {
                    let isrc = answer
                        .as_ref()
                        .and_then(|e| e.isrc.as_deref())
                        .and_then(crate::history::isrc_key);
                    match (isrc, answer) {
                        (Some(isrc), Some(e)) => {
                            known.insert(
                                id.clone(),
                                Code {
                                    isrc,
                                    artists: e.artists,
                                },
                            );
                            report.resolved += 1;
                        }
                        _ => report.unresolved += 1,
                    }
                }
                asked += round.len();
            }
            // The quota ending a pass this long is its expected ending, not a failure, and a
            // round whose positions could not be trusted is reported the same way: in both
            // cases what earlier rounds resolved is already sound and about to be written.
            Err(e) => {
                report.stopped = Some(e);
                break;
            }
        }
        report.plays_updated = write_back(&known)?;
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

    report.plays_updated = write_back(&known)?;
    report.remaining = lookup.len() - asked;

    // Tidied up even when the pass stopped early, so an abandoned run doesn't leave a
    // playlist sitting in the account. A failure here is worth saying out loud rather than
    // swallowing, but not worth losing the codes over.
    if let Err(e) = crate::spotify::drop_scratch_playlist(state, client_id, &pid).await {
        if report.stopped.is_none() {
            report.stopped = Some(e);
        }
    }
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

    fn no_library() -> FromLibrary {
        FromLibrary {
            codes: HashMap::new(),
            titles: HashSet::new(),
        }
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
        let plan = plan(&log, &no_library());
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
        let plan = plan(&log, &no_library());
        assert_eq!(plan.lookup, vec!["bbb".to_string(), "ccc".to_string()]);
        assert_eq!(plan.report.looked_up, 2);
        assert_eq!(plan.report.plays, 3);
    }

    #[test]
    fn a_local_file_is_never_asked_about_because_it_has_no_catalog_id() {
        let log = format!("{}\n", line("spotify:local:::Some+Song:210", None, ""));
        let plan = plan(&log, &no_library());
        assert!(plan.lookup.is_empty());
        assert_eq!(plan.report.unaskable, 1);
    }

    #[test]
    fn a_podcast_episode_is_refused_although_its_id_looks_like_a_tracks() {
        // `/v1/tracks` answers a null for every one of these, so asking wastes a slot in a
        // request and reads back as an unresolved track.
        let log = format!("{}\n", line("spotify:episode:dddd", None, ""));
        assert!(plan(&log, &no_library()).lookup.is_empty());
    }

    #[test]
    fn a_playlist_file_that_holds_the_code_saves_the_request_for_it() {
        // The library is a map from release id to code already, because a pull writes the
        // ISRC into every playlist file. Asking Spotify for one it holds is a wasted request
        // out of a daily budget that ran out after about six hundred.
        let log = format!(
            "{}\n",
            line("spotify:track:filed", None, r#""Album Artist""#)
        );
        let library = FromLibrary {
            codes: HashMap::from([("filed".to_string(), code("GBAAA0000007", &["Full", "List"]))]),
            titles: HashSet::new(),
        };
        let plan = plan(&log, &library);
        assert!(plan.lookup.is_empty(), "nothing left to ask Spotify");
        assert_eq!(plan.report.from_library, 1);

        let (out, _) = fill(&log, &plan.known).unwrap();
        assert!(out.contains(r#""isrc":"GBAAA0000007""#), "{out}");
        assert!(out.contains(r#""artists":["Full","List"]"#), "{out}");
    }

    #[test]
    fn what_is_left_is_asked_about_in_the_order_the_answers_are_worth() {
        // A day's quota is shorter than the list, so the order is the whole difference
        // between fixing what you can see and fixing it in three weeks. A title the library
        // also holds comes first (it may be badged wrong right now), then play count.
        let log = [
            line("spotify:track:once", None, ""),
            line("spotify:track:often", None, ""),
            line("spotify:track:often", None, ""),
            line("spotify:track:often", None, ""),
            r#"{"track_id":"spotify:track:filedname","played_at":"2024-03-01T10:00:00Z","isrc":null,"title":"Here and Heaven","artists":[]}"#.to_string(),
        ]
        .join("\n")
            + "\n";
        let library = FromLibrary {
            codes: HashMap::new(),
            titles: HashSet::from(["here and heaven".to_string()]),
        };
        assert_eq!(
            plan(&log, &library).lookup,
            ["filedname", "often", "once"],
            "named in the library first, then by plays"
        );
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
        let plan = plan(&log, &no_library());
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
