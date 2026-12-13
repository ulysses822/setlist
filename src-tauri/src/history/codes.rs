//! Fill in the details the log is missing — the ISRC, the artists and the track length — by
//! asking Spotify for them.
//!
//! The ISRC is the one that matters. The in-library join has three tests and it is the one
//! that settles them: an id names a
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
//! The track length is here because nothing else can get it. Adding a song to a playlist from
//! the History tab builds the staged entry out of the row and asks Spotify nothing, so a
//! length the log doesn't hold is a blank in the playlist until that playlist is next sent and
//! pulled back. The poller records it now, but the export has no track length in it, so every
//! play the import merged can only be filled from here or from a playlist file.
//!
//! Which is why a release is asked about when it is missing *either* — a line that already has
//! a code but no length is still a line with something to fill, and the batch lookup is cheap
//! enough that completing those costs a few dozen requests rather than a day's quota.
//!
//! This is the second writer of history/plays.jsonl and inherits every rule the first one
//! documents. Order is kept trivially, because lines are rewritten where they sit; a line this
//! pass does not resolve is copied byte for byte; a line it does resolve keeps its unknown
//! fields through `extra` and its field order through the struct; and the replacement is
//! swapped in by rename.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// What Spotify knows about a release that the log should be carrying.
///
/// Every field is optional because every one of them can be missing from the line, from the
/// playlist file and from Spotify's answer, and a pass that insisted on all three would
/// discard a code over a missing length.
#[derive(Clone, Default)]
struct Details {
    isrc: Option<String>,
    artists: Vec<String>,
    duration_ms: Option<u64>,
}

impl Details {
    /// Nothing left to ask about. Spotify has a length for every track it holds, so unlike a
    /// code a missing one only ever means nothing has answered yet.
    fn complete(&self) -> bool {
        self.isrc.is_some() && self.duration_ms.is_some()
    }

    /// Take whatever `other` knows and this doesn't.
    ///
    /// Artists travel with the code rather than separately: they are only ever written into a
    /// line alongside one, so a list arriving without a code has nothing to attach to.
    fn absorb(&mut self, other: Details) {
        if self.isrc.is_none() && other.isrc.is_some() {
            self.isrc = other.isrc;
            self.artists = other.artists;
        }
        if self.duration_ms.is_none() {
            self.duration_ms = other.duration_ms;
        }
    }
}

#[derive(Serialize, Default)]
pub struct Report {
    pub plays: usize,
    /// Plays that already had a code, so were never in question.
    pub already_coded: usize,
    /// Plays whose uri Spotify cannot be asked about at all — local files, and anything
    /// malformed enough to have no id in it.
    pub unaskable: usize,
    /// Distinct releases the log could complete from itself: the poller logged one play with
    /// a code and a length, and the import logged another play of the very same release with
    /// neither. Free, and taken first — they are the same release, so they are the same
    /// recording.
    pub from_log: usize,
    /// Distinct releases a playlist file already held every missing detail for. Also free.
    pub from_library: usize,
    /// Distinct releases left for Spotify to answer, one request per fifty.
    pub looked_up: usize,
    pub resolved: usize,
    /// Asked about, and something is still missing: a 404 for a release pulled from the
    /// catalogue, or a track Spotify holds no ISRC for. These are asked about again on the
    /// next run, since the log is the only record of what has been done and it has nowhere to
    /// write "asked, nothing there". The number should be small; if it isn't, that is worth
    /// knowing.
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
    /// Last of the named fields, which is where the poller writes it, so a line this pass
    /// rewrites keeps the same field order as one the poller wrote fresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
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
/// A pull writes each track's ISRC and length into its playlist file, so the library is
/// already a map from release id to both — for every song that has been filed. Reading it
/// costs nothing and it was being ignored: the first real run spent 601 requests to resolve
/// 595 releases, and some unknown share of those were sitting in a playlist file the whole
/// time.
struct FromLibrary {
    details: HashMap<String, Details>,
    /// Lowercased titles. Used only to decide what to ask about first — a log title the
    /// library also holds is a candidate for a wrong "not in a playlist", which is the thing
    /// worth spending the day's quota on. It never decides whether a play matches; the ISRC
    /// still does that.
    titles: HashSet<String>,
}

fn from_library(data_dir: &Path, staging_dir: &Path) -> Result<FromLibrary, String> {
    let mut details: HashMap<String, Details> = HashMap::new();
    let mut titles = HashSet::new();
    for track in crate::spotify::read_all_local(data_dir, staging_dir)?
        .into_iter()
        .flat_map(|p| p.tracks)
    {
        let title = track.title.trim().to_lowercase();
        if !title.is_empty() {
            titles.insert(title);
        }
        let isrc = track.isrc.as_deref().and_then(crate::history::isrc_key);
        if isrc.is_none() && track.duration_ms.is_none() {
            continue;
        }
        // Entries are merged rather than first-one-wins: a playlist pulled before lengths
        // were stored holds the code, a playlist pulled since holds both, and either file
        // can be the one this release is seen in first.
        details
            .entry(crate::track_id::bare_track_id(&track.id).to_string())
            .or_default()
            .absorb(Details {
                isrc,
                artists: track.artists,
                duration_ms: track.duration_ms,
            });
    }
    Ok(FromLibrary { details, titles })
}

/// What is already known, and what is left to ask Spotify, in the order worth asking.
struct Plan {
    /// Details already in hand, keyed by bare id. Only releases with a line to fill are in
    /// here — a release whose every line is complete has nothing for `fill` to write.
    known: HashMap<String, Details>,
    /// Ids nothing local can complete, most useful first.
    lookup: Vec<String>,
    report: Report,
}

/// One release with a line to fill, and what is needed to decide how much answering it is
/// worth.
struct Candidate {
    id: String,
    plays: usize,
    /// Whether the library holds a song by this name. See `FromLibrary::titles`.
    named_in_library: bool,
    /// Merged across every line of this release: a release logged twice, once by the poller
    /// and once by the import, is one the log can complete by itself.
    have: Details,
    /// Some line of this release is missing a code or a length. False only when every line
    /// of it is already complete, in which case there is nothing to write and nothing to ask.
    incomplete: bool,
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
    let mut releases: Vec<Candidate> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();

    for line in log.lines() {
        let Ok(LogLine {
            track_id,
            isrc,
            title,
            artists,
            duration_ms,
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
        if code.is_some() {
            r.already_coded += 1;
        }
        let short = code.is_none() || duration_ms.is_none();
        let from_line = Details {
            isrc: code,
            artists,
            duration_ms,
        };
        match seen.get(id) {
            Some(&at) => {
                releases[at].plays += 1;
                releases[at].incomplete |= short;
                releases[at].have.absorb(from_line);
            }
            None => {
                seen.insert(id.to_string(), releases.len());
                releases.push(Candidate {
                    id: id.to_string(),
                    plays: 1,
                    named_in_library: library.titles.contains(&title.trim().to_lowercase()),
                    have: from_line,
                    incomplete: short,
                });
            }
        }
    }

    // Indices rather than references, so the loop below can keep its mutable borrow of
    // `releases` while it takes what the library knows, and the sort after it can still read
    // the rest of each candidate.
    let mut lookup: Vec<usize> = Vec::new();
    for (i, c) in releases.iter_mut().enumerate() {
        if !c.incomplete {
            continue;
        }
        // Whether the log answered this release by itself has to be read before the library
        // is consulted, or every release the library also holds would be credited to it.
        let from_log = c.have.complete();
        if !from_log {
            if let Some(d) = library.details.get(&c.id) {
                c.have.absorb(d.clone());
            }
        }
        if from_log {
            r.from_log += 1;
        } else if c.have.complete() {
            r.from_library += 1;
        } else {
            lookup.push(i);
        }
    }
    // Stable, so releases of equal weight keep the order they were logged in and a stopped
    // run resumes on the same list rather than a reshuffled one.
    lookup.sort_by(|&a, &b| {
        let (a, b) = (&releases[a], &releases[b]);
        b.named_in_library
            .cmp(&a.named_in_library)
            .then_with(|| b.plays.cmp(&a.plays))
    });
    let lookup: Vec<String> = lookup.into_iter().map(|i| releases[i].id.clone()).collect();

    r.looked_up = lookup.len();
    Plan {
        // Only the releases with a line to fill. A release whose every line is already
        // complete would match ids in `fill` and change nothing, so it is left out.
        known: releases
            .into_iter()
            .filter(|c| c.incomplete)
            .map(|c| (c.id, c.have))
            .collect(),
        lookup,
        report: r,
    }
}

/// Rewrite `log` with the missing details filled in, returning the new text and how many
/// plays changed.
fn fill(log: &str, details: &HashMap<String, Details>) -> Result<(String, usize), String> {
    // A filled line grows by the code, the length and whatever the artists gain, call it an
    // eighth — worth guessing at all because the log is tens of megabytes by the time this
    // matters.
    let mut out = String::with_capacity(log.len() + log.len() / 8);
    let mut updated = 0;
    for line in log.lines() {
        let trimmed = line.trim();
        let filled = serde_json::from_str::<LogLine>(trimmed)
            .ok()
            .and_then(|mut p| {
                let d = askable(&p.track_id).and_then(|id| details.get(id))?;
                let mut changed = false;
                if !p.coded() {
                    if let Some(isrc) = &d.isrc {
                        p.isrc = Some(isrc.clone());
                        // Artists only alongside a code, and only when there is something
                        // better to say. The export gives one album artist where a play of
                        // the same song should read with all of them — but an early poller
                        // line with no artists at all must not overwrite a thin list with an
                        // empty one. See the module docs for why this is mostly cosmetic.
                        if !d.artists.is_empty() {
                            p.artists = d.artists.clone();
                        }
                        changed = true;
                    }
                }
                if p.duration_ms.is_none() {
                    if let Some(ms) = d.duration_ms {
                        p.duration_ms = Some(ms);
                        changed = true;
                    }
                }
                // A line that gains nothing is copied below rather than re-serialised, so a
                // release this pass could not complete churns none of its lines.
                changed.then_some(p)
            });
        match filled {
            Some(p) => {
                out.push_str(&serde_json::to_string(&p).map_err(|e| e.to_string())?);
                updated += 1;
            }
            // Untouched lines are copied, not re-serialised. A line this pass has nothing to
            // add to is none of its business, and that includes one it could not parse.
            None => out.push_str(line),
        }
        out.push('\n');
    }
    Ok((out, updated))
}

/// How many ids to stage in the scratch playlist per round.
///
/// A round costs one read per `PER_REQUEST` ids, so a thousand is twenty-one requests and the
/// per-round overhead is already negligible at that size. It is also how much a stopped run
/// can lose, since the log is written once a round. It need not divide evenly: the last
/// request of a round is simply shorter.
const ROUND: usize = 1_000;

/// Ids per request. Spotify's reference page documents fifty as the maximum and that page has
/// been wrong about this endpoint before — it went on documenting the limit for the ten months
/// the endpoint did not exist. Forty-eight is what a probe against a real token actually
/// demonstrated, and the two spare slots buy nothing worth a failed batch.
const PER_REQUEST: usize = 48;

/// Ask Spotify for every detail the log is missing and write them into it.
///
/// Forty-eight at a time, which is what `codes_for_ids` is for. One request per track was
/// measured and is not an option: 601 requests resolved 595 releases and then earned a 429
/// with an 86,255-second Retry-After — a daily quota, not a pacing complaint, so asking more
/// slowly would not have helped. Twelve thousand releases at that rate is three weeks.
///
/// Resumable, and with no state of its own to make it so: answers go into the log at the end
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
    let write_back = |known: &HashMap<String, Details>| -> Result<usize, String> {
        let (filled, updated) = fill(&log, known)?;
        crate::history::replace_log(&path, &filled)?;
        Ok(updated)
    };

    if lookup.is_empty() {
        report.plays_updated = write_back(&known)?;
        return Ok(report);
    }

    let started = std::time::Instant::now();
    let mut asked = 0;

    for round in lookup.chunks(ROUND) {
        // One repeat before giving up, which a read is trivially safe to do — it changes
        // nothing, so a second attempt cannot double anything up. Worth having because the
        // first real run of this ended after a single round on a 503, Spotify's gateway with
        // nothing to route to, gone again a minute later. A pass of eleven rounds that any
        // one blip can end is a pass nobody can finish.
        //
        // Not when Spotify has asked us to wait, though: a cooldown is standing instruction
        // to stop, and repeating into it spends a request to be told so again.
        let mut attempt = ask_round(state, client_id, round).await;
        if attempt.is_err() && state.cooldown_secs() == 0 {
            attempt = ask_round(state, client_id, round).await;
        }
        match attempt {
            Ok(answers) => {
                for (id, answer) in round.iter().zip(answers) {
                    let Some(e) = answer else {
                        report.unresolved += 1;
                        continue;
                    };
                    let got = Details {
                        isrc: e.isrc.as_deref().and_then(crate::history::isrc_key),
                        artists: e.artists,
                        duration_ms: e.duration_ms,
                    };
                    // A release that answered with a length but no code still has its length
                    // kept — there is no point throwing away the half that arrived — and is
                    // still counted unresolved, because it is still short of what was asked.
                    let entry = known.entry(id.clone()).or_default();
                    entry.absorb(got);
                    if entry.complete() {
                        report.resolved += 1;
                    } else {
                        report.unresolved += 1;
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
    Ok(report)
}

/// One round's worth of ids, asked forty-eight at a time and stitched back into the order
/// they came in — the caller matches answers to ids positionally, so the order is the result.
///
/// Stops at the first failing request rather than keeping the answers before it. A partial
/// round is not wrong, but the caller treats a round as all-or-nothing and the log is written
/// once a round, so the next run simply asks again for what this one did not record.
async fn ask_round(
    state: &crate::spotify::AppState,
    client_id: &str,
    round: &[String],
) -> Result<Vec<Option<crate::spotify::TrackEntry>>, String> {
    let mut answers = Vec::with_capacity(round.len());
    for chunk in round.chunks(PER_REQUEST) {
        answers.extend(crate::spotify::codes_for_ids(state, client_id, chunk).await?);
    }
    Ok(answers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_never_asks_for_more_ids_than_spotify_will_answer() {
        // Spotify's reference page says fifty and that page has been wrong about this
        // endpoint before — it went on documenting the limit through the ten months the
        // endpoint did not exist. Forty-eight is what a probe against a real token actually
        // demonstrated. Raising this past fifty on the strength of the page alone is the
        // mistake this guards.
        assert!(PER_REQUEST <= 50, "{PER_REQUEST}");
        assert!(PER_REQUEST > 0);
    }

    /// A line as the import writes one: no length, because the export has no track length in
    /// it, and a code only if one is given.
    fn line(id: &str, isrc: Option<&str>, artists: &str) -> String {
        let code = isrc.map_or("null".to_string(), |c| format!("\"{c}\""));
        format!(
            r#"{{"track_id":"{id}","played_at":"2024-03-01T10:00:00Z","isrc":{code},"title":"One","artists":[{artists}]}}"#
        )
    }

    /// A line as the poller writes one: with the length as well, in the position the poller
    /// puts it, so the field-order assertions below are testing the real thing.
    fn logged(id: &str, isrc: Option<&str>, artists: &str, ms: u64) -> String {
        let bare = line(id, isrc, artists);
        format!(r#"{},"duration_ms":{ms}}}"#, &bare[..bare.len() - 1])
    }

    fn no_library() -> FromLibrary {
        FromLibrary {
            details: HashMap::new(),
            titles: HashSet::new(),
        }
    }

    fn details(isrc: Option<&str>, artists: &[&str], duration_ms: Option<u64>) -> Details {
        Details {
            isrc: isrc.map(str::to_string),
            artists: artists.iter().map(|a| a.to_string()).collect(),
            duration_ms,
        }
    }

    #[test]
    fn a_release_the_log_already_knows_about_answers_for_every_other_play_of_it() {
        // The poller writes a code and a length; the import writes another play of the same
        // release with neither. Same id, same release, so both are already in hand.
        let log = format!(
            "{}\n{}\n",
            logged(
                "spotify:track:aaa",
                Some("GBAAA0000001"),
                r#""Full","List""#,
                201_000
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
        // imported play fails the library join, and the length, which is what a staged add
        // out of a history row has no other way of knowing.
        assert_eq!(out.matches(r#""isrc":"GBAAA0000001""#).count(), 2);
        assert_eq!(out.matches(r#""artists":["Full","List"]"#).count(), 2);
        assert_eq!(out.matches(r#""duration_ms":201000"#).count(), 2);
    }

    #[test]
    fn a_release_every_line_of_which_is_complete_is_neither_asked_about_nor_rewritten() {
        let log = format!(
            "{}\n",
            logged(
                "spotify:track:done",
                Some("GBAAA0000010"),
                r#""A""#,
                180_000
            )
        );
        let plan = plan(&log, &no_library());
        assert!(plan.lookup.is_empty());
        assert_eq!(plan.report.from_log, 0, "there was nothing to complete");
        assert!(plan.known.is_empty(), "and nothing for `fill` to write");

        let (out, updated) = fill(&log, &plan.known).unwrap();
        assert_eq!(updated, 0);
        assert_eq!(out, log, "copied byte for byte");
    }

    #[test]
    fn a_line_with_a_code_but_no_length_is_still_a_line_to_fill() {
        // The poller logged codes before it logged lengths, so these exist in a real log and
        // nothing local can answer them. Cheap to ask about through the batch lookup, and
        // the alternative is a blank where the length should be for good.
        let log = format!(
            "{}\n",
            line("spotify:track:coded", Some("GBAAA0000011"), "")
        );
        let plan = plan(&log, &no_library());
        assert_eq!(plan.lookup, vec!["coded".to_string()]);
        assert_eq!(plan.report.already_coded, 1);
    }

    #[test]
    fn a_release_the_log_has_nothing_for_is_asked_about_once_however_often_it_was_played() {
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
    fn a_playlist_file_that_holds_the_details_saves_the_request_for_them() {
        // The library is a map from release id to both already, because a pull writes the
        // ISRC and the length into every playlist file. Asking Spotify for what it holds is
        // a wasted request out of a daily budget that ran out after about six hundred.
        let log = format!(
            "{}\n",
            line("spotify:track:filed", None, r#""Album Artist""#)
        );
        let library = FromLibrary {
            details: HashMap::from([(
                "filed".to_string(),
                details(Some("GBAAA0000007"), &["Full", "List"], Some(222_000)),
            )]),
            titles: HashSet::new(),
        };
        let plan = plan(&log, &library);
        assert!(plan.lookup.is_empty(), "nothing left to ask Spotify");
        assert_eq!(plan.report.from_library, 1);

        let (out, _) = fill(&log, &plan.known).unwrap();
        assert!(out.contains(r#""isrc":"GBAAA0000007""#), "{out}");
        assert!(out.contains(r#""artists":["Full","List"]"#), "{out}");
        assert!(out.contains(r#""duration_ms":222000"#), "{out}");
    }

    #[test]
    fn a_playlist_file_pulled_before_lengths_were_stored_still_leaves_the_length_to_ask_for() {
        // Half an answer is not an answer: the code is taken for free and the release stays
        // on the list, rather than being written off as handled.
        let log = format!("{}\n", line("spotify:track:old", None, ""));
        let library = FromLibrary {
            details: HashMap::from([(
                "old".to_string(),
                details(Some("GBAAA0000008"), &["A"], None),
            )]),
            titles: HashSet::new(),
        };
        let plan = plan(&log, &library);
        assert_eq!(plan.lookup, vec!["old".to_string()]);
        let (out, _) = fill(&log, &plan.known).unwrap();
        assert!(out.contains(r#""isrc":"GBAAA0000008""#), "{out}");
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
            details: HashMap::new(),
            titles: HashSet::from(["here and heaven".to_string()]),
        };
        assert_eq!(
            plan(&log, &library).lookup,
            ["filedname", "often", "once"],
            "named in the library first, then by plays"
        );
    }

    #[test]
    fn a_line_with_nothing_to_add_to_it_is_copied_out_exactly_as_it_came_in() {
        let original = r#"{"track_id":"spotify:track:zzz","played_at":"2024-03-01T10:00:00Z","title":"One","artists":[],"future_field":7}"#;
        let (out, updated) = fill(&format!("{original}\n"), &HashMap::new()).unwrap();
        assert_eq!(updated, 0);
        assert_eq!(out, format!("{original}\n"));
    }

    #[test]
    fn a_line_that_is_rewritten_keeps_the_fields_this_version_does_not_read() {
        let original = r#"{"track_id":"spotify:track:zzz","played_at":"2024-03-01T10:00:00Z","title":"One","artists":[],"future_field":7}"#;
        let known = HashMap::from([(
            "zzz".to_string(),
            details(Some("GBAAA0000002"), &["A"], Some(123_000)),
        )]);
        let (out, updated) = fill(&format!("{original}\n"), &known).unwrap();
        assert_eq!(updated, 1);
        assert!(out.contains(r#""future_field":7"#), "{out}");
        // And in the order the poller writes, so a backfilled log stays uniform.
        assert!(out.starts_with(r#"{"track_id":"spotify:track:zzz","played_at":"2024-03-01T10:00:00Z","isrc":"GBAAA0000002","title":"One","artists":["A"],"duration_ms":123000"#), "{out}");
    }

    #[test]
    fn a_code_with_no_artists_behind_it_leaves_the_ones_the_line_already_had() {
        let log = format!("{}\n", line("spotify:track:eee", None, r#""Album Artist""#));
        let known = HashMap::from([(
            "eee".to_string(),
            details(Some("GBAAA0000003"), &[], Some(100_000)),
        )]);
        let (out, _) = fill(&log, &known).unwrap();
        assert!(out.contains(r#""artists":["Album Artist"]"#), "{out}");
    }

    #[test]
    fn the_code_a_line_already_has_is_never_overwritten_by_one_that_answered_later() {
        // The length is added, because that is what was missing. The code and the artists
        // that came with it are the line's own and settle every match it takes part in.
        let log = format!("{}\n", line("spotify:track:fff", Some("GBAAA0000004"), ""));
        let known = HashMap::from([(
            "fff".to_string(),
            details(Some("GBAAA0000009"), &["Wrong"], Some(150_000)),
        )]);
        let (out, updated) = fill(&log, &known).unwrap();
        assert_eq!(updated, 1);
        assert!(out.contains("GBAAA0000004"), "{out}");
        assert!(!out.contains("GBAAA0000009"), "{out}");
        assert!(!out.contains("Wrong"), "{out}");
        assert!(out.contains(r#""duration_ms":150000"#), "{out}");
    }

    #[test]
    fn a_length_a_line_already_has_is_never_overwritten_either() {
        let log = format!("{}\n", logged("spotify:track:ggg", None, "", 140_000));
        let known = HashMap::from([(
            "ggg".to_string(),
            details(Some("GBAAA0000012"), &["A"], Some(999_000)),
        )]);
        let (out, _) = fill(&log, &known).unwrap();
        assert!(out.contains(r#""duration_ms":140000"#), "{out}");
        assert!(!out.contains("999000"), "{out}");
    }

    #[test]
    fn a_blank_code_counts_as_no_code_at_all() {
        // `isrc_key` drops a whitespace-only code rather than storing it, and this has to
        // agree or the line would be read as coded and never filled.
        let log = format!("{}\n", line("spotify:track:hhh", Some("   "), ""));
        let plan = plan(&log, &no_library());
        assert_eq!(plan.lookup, vec!["hhh".to_string()]);
        assert_eq!(plan.report.already_coded, 0);
    }

    #[test]
    fn the_log_keeps_its_line_count_and_its_order_through_a_rewrite() {
        let log = format!(
            "{}\n{}\n{}\n",
            line("spotify:track:h1", None, ""),
            line("spotify:track:h2", None, ""),
            line("spotify:track:h3", None, ""),
        );
        let known = HashMap::from([(
            "h2".to_string(),
            details(Some("GBAAA0000005"), &["B"], Some(160_000)),
        )]);
        let (out, _) = fill(&log, &known).unwrap();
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
