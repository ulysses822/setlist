//! Read the listening-history log the poller appends (history/plays.jsonl) and aggregate it
//! into per-track stats for the stale-track view, the log list and the charts.
//!
//! Reading is all this file does — the log is produced by the GitHub Actions poller
//! (templates/poll-plays.mjs). The one writer is `import`, which merges a Spotify extended
//! streaming history export in to recover what the poller's schedule missed. That module
//! owns the invariant `page` depends on: the log stays in timestamp order.

use std::path::Path;

use serde::{Deserialize, Serialize};

pub mod codes;
pub mod import;

/// One appended play. The log also carries title/artists, but the app already has those from
/// the playlist files, so only the id and timestamp are needed here.
#[derive(Deserialize)]
struct PlayLine {
    track_id: String,
    played_at: String,
}

/// Aggregate plays for one track. `id` is the raw uri (e.g. "spotify:track:…"); the frontend
/// re-keys it with bareId to join against playlist tracks.
#[derive(Serialize)]
pub struct PlayStat {
    pub id: String,
    pub count: u32,
    pub last_played: String,
}

#[derive(Serialize)]
pub struct HistoryReport {
    /// False when history/plays.jsonl doesn't exist yet (logger not set up / no plays).
    pub has_file: bool,
    /// Earliest played_at seen — the start of the tracking window, so the UI can say how far
    /// back "never played" actually looks.
    pub tracked_since: Option<String>,
    pub total_plays: usize,
    pub stats: Vec<PlayStat>,
}

pub fn read_plays(data_dir: &Path) -> Result<HistoryReport, String> {
    let path = data_dir.join("history").join("plays.jsonl");
    let contents = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HistoryReport {
                has_file: false,
                tracked_since: None,
                total_plays: 0,
                stats: Vec::new(),
            });
        }
        Err(e) => return Err(format!("Couldn't read {}: {e}", path.display())),
    };

    use std::collections::HashMap;
    let mut by_id: HashMap<String, (u32, String)> = HashMap::new();
    let mut tracked_since: Option<String> = None;
    let mut total_plays = 0usize;

    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Skip malformed lines rather than failing the whole read.
        let Ok(p) = serde_json::from_str::<PlayLine>(line) else {
            continue;
        };
        total_plays += 1;
        // ISO-8601 timestamps sort correctly as plain strings.
        if tracked_since
            .as_deref()
            .is_none_or(|ts| p.played_at.as_str() < ts)
        {
            tracked_since = Some(p.played_at.clone());
        }
        let entry = by_id.entry(p.track_id).or_insert((0, String::new()));
        entry.0 += 1;
        if p.played_at > entry.1 {
            entry.1 = p.played_at;
        }
    }

    let stats = by_id
        .into_iter()
        .map(|(id, (count, last_played))| PlayStat {
            id,
            count,
            last_played,
        })
        .collect();

    Ok(HistoryReport {
        has_file: true,
        tracked_since,
        total_plays,
        stats,
    })
}

/// One play as the log actually recorded it. `read_plays` above throws title and artists
/// away because the stale view joins against playlist files for those; the log view can't,
/// since its whole point is the plays that have no playlist to join to.
#[derive(Deserialize)]
struct LogLine {
    track_id: String,
    played_at: String,
    /// Absent on every line written before the poller recorded it, and on anything Spotify
    /// has no code for, so this stays a `default` rather than a required field.
    #[serde(default)]
    isrc: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artists: Vec<String>,
    /// Absent on every line written before the poller recorded it, same as `isrc`, and
    /// filled in for the back catalogue by `codes.rs`.
    #[serde(default)]
    duration_ms: Option<u64>,
}

#[derive(Serialize)]
pub struct Play {
    pub track_id: String,
    pub played_at: String,
    /// Carried out to the webview so adding this song to a playlist needs nothing from
    /// Spotify: the code is what a playlist entry is identified by, and the log has it.
    pub isrc: Option<String>,
    pub title: String,
    pub artists: Vec<String>,
    /// Carried out for the same reason as `isrc`: a staged add is built from the row, so a
    /// length the log doesn't hold is a length the playlist entry won't have either.
    pub duration_ms: Option<u64>,
    /// False when no active playlist holds this track. Archived playlists don't count, the
    /// same way they don't anywhere else in the app — archiving one is saying it's out of
    /// the set you curate.
    pub in_library: bool,
}

/// What the library holds, in both the forms a play can be recognised by.
///
/// Two, because the ids don't line up. Spotify relinks a track to a market-playable
/// equivalent, and `entry_from` deliberately stores `linked_from` — the id the catalog and
/// every playlist file reference — while the poller records the uri that actually played,
/// which is the relinked one. Matching ids alone therefore reports a song as missing from a
/// library that holds it, which is the opposite of what the badge is for.
///
/// The ISRC is the one that settles it, and the reason the id alone cannot. An id names a
/// *release*; the same recording sits in the catalogue under several of them, and which one
/// the poller is handed is not ours to choose. `linked_from` only helps where Spotify says
/// it relinked, and the endpoint the poller reads is not among those the relinking docs
/// cover. An ISRC names the recording, so it matches across releases whatever id arrives.
///
/// The name pair stays as a last resort for lines that have no code: the ones written before
/// the poller recorded one, the ones an import wrote, and the ones `codes::fill` asked about
/// and Spotify had no answer for. It is a sound
/// fallback precisely here: a relink substitutes an equivalent recording, so title and
/// artists are the same on both sides. Its failure mode is also the safe one — two
/// genuinely different recordings sharing a title and artist read as in-library, and a
/// badge that stays quiet beats one that lies.
pub struct Library {
    /// Bare ids (see `track_id::bare_track_id`).
    pub ids: std::collections::HashSet<String>,
    /// ISRCs, uppercased: the code is case-insensitive and Spotify is not consistent about
    /// which case it returns, so both sides are folded before they meet.
    pub isrcs: std::collections::HashSet<String>,
    /// (title, artists joined by ", "), both lowercased.
    pub names: std::collections::HashSet<(String, String)>,
}

/// The form `Library::isrcs` is keyed on. Blank and whitespace-only codes are dropped rather
/// than stored, so a track with no code can never match another track with no code.
pub fn isrc_key(isrc: &str) -> Option<String> {
    let t = isrc.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_uppercase())
    }
}

/// Lowercased title and artist list, the form `Library::names` is keyed on.
pub fn name_key(title: &str, artists: &[String]) -> (String, String) {
    (
        title.trim().to_lowercase(),
        artists.join(", ").trim().to_lowercase(),
    )
}

/// One play as the log recorded it, with the two things every caller re-derives worked out
/// once: which local day and hour it happened in.
///
/// Local, not UTC. "When do I listen" is a question about the clock on the wall, and a UTC
/// column would shift every answer by the offset, then shift it differently either side of
/// a daylight-saving boundary. Derived at parse time and cached with the rest, which also
/// means a machine that changes time zone wants a restart before the charts agree with it —
/// a trade worth making for not re-deriving 75,000 timestamps on every keystroke.
///
/// Local means *this machine, now*, including for a play from years ago in another country,
/// and that is a known limitation rather than an oversight. Nothing in the log says where
/// you were: `recently-played` returns UTC, the export's `ts` is UTC, and the poller runs on
/// GitHub's runners, which are UTC and have no idea either. So a year spent on UTC+8 lands
/// in the hour columns of whatever offset is current, out by the difference between the two
/// — and `local_day` shifts with it, so a late-evening play can land on the wrong date in
/// the timeline too. Read the profile chart as "when do I listen, on today's clock".
///
/// The only location data that exists anywhere is `conn_country` in the export, which the
/// importer drops. Resolving it would need a country-to-zone table that cannot answer for
/// the US or Australia, a re-import that backfills lines the importer deliberately skips as
/// duplicates, and it would still leave the poller's own plays on the current offset. Not
/// worth it for an error that is zero unless you have actually moved zones.
pub struct RawPlay {
    pub track_id: String,
    pub played_at: String,
    /// Already through `isrc_key`: uppercased, and `None` rather than blank. Normalised here
    /// because it is read twice per play on every rollup — once to match the library, once
    /// as the key that groups releases of one recording together — and because a code that
    /// only means something uppercased should not be stored any other way.
    pub isrc: Option<String>,
    pub title: String,
    pub artists: Vec<String>,
    pub duration_ms: Option<u64>,
    /// Local calendar day, YYYY-MM-DD, which sorts and range-compares as a string.
    pub local_day: String,
    /// 0 = Monday, matching the profile chart's row order.
    pub local_dow: u8,
    pub local_hour: u8,
}

/// One local calendar day. Days with nothing on them are kept: a day off is signal, and
/// dropping it would silently compress the timeline.
#[derive(Serialize)]
pub struct DayBucket {
    pub iso: String,
    pub dow: u8,
    pub hours: Vec<u32>,
    pub total: u32,
}

#[derive(Serialize)]
pub struct HistorySummary {
    pub has_file: bool,
    pub tracked_since: Option<String>,
    pub total_plays: usize,
    /// How many of them no active playlist holds — the figure the tab leads with.
    pub outside_count: usize,
    pub days: Vec<DayBucket>,
}

#[derive(Serialize)]
pub struct HistoryPage {
    /// Every row that matched, not just the ones returned, so the UI can say what it is
    /// showing a slice of.
    pub total_matches: usize,
    pub rows: Vec<Play>,
}

#[derive(Serialize)]
pub struct TopTrack {
    /// A raw uri as the log recorded it, so it can go straight to the player.
    pub id: String,
    /// See `Play::isrc`.
    pub isrc: Option<String>,
    pub title: String,
    pub artists: Vec<String>,
    /// See `Play::duration_ms`.
    pub duration_ms: Option<u64>,
    pub count: u32,
    pub in_library: bool,
}

/// Spotify did not exist in 2005 and a play cannot be tomorrow. The log is untrusted — it
/// can be hand-edited or cloned from anywhere — and the dense day list is sized from the
/// first and last timestamp, so without this one stray year would allocate for ever.
fn plausible(t: &chrono::DateTime<chrono::FixedOffset>) -> bool {
    use chrono::TimeZone;
    let floor = chrono::Utc.with_ymd_and_hms(2006, 1, 1, 0, 0, 0).unwrap();
    let ceiling = chrono::Utc::now() + chrono::Duration::days(1);
    *t >= floor && *t <= ceiling
}

/// Replace the log with `contents`, by writing beside it and renaming over it.
///
/// Rename is the one filesystem operation that cannot leave a half-written file behind, and
/// this is the file Spotify cannot regenerate: a log truncated by a crash or a power cut
/// would be worse than whatever the write was trying to achieve. Shared by the two modules
/// that rewrite it, so there is one answer to how that is done rather than one each.
pub(crate) fn replace_log(path: &Path, contents: &str) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let tmp = path.with_extension("jsonl.writing");
    std::fs::write(&tmp, contents).map_err(|e| format!("Couldn't write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Couldn't replace {}: {e}", path.display())
    })
}

fn parse_line(line: &str) -> Option<RawPlay> {
    use chrono::{Datelike, Timelike};
    let p = serde_json::from_str::<LogLine>(line).ok()?;
    let when = chrono::DateTime::parse_from_rfc3339(&p.played_at).ok()?;
    if !plausible(&when) {
        return None;
    }
    let local = when.with_timezone(&chrono::Local);
    Some(RawPlay {
        local_day: local.format("%Y-%m-%d").to_string(),
        local_dow: local.weekday().num_days_from_monday() as u8,
        local_hour: local.hour() as u8,
        track_id: p.track_id,
        played_at: p.played_at,
        title: p.title,
        artists: p.artists,
        isrc: p.isrc.as_deref().and_then(isrc_key),
        duration_ms: p.duration_ms,
    })
}

/// Parse the log, reusing the last parse while the file on disk has not moved.
///
/// The same shape as `read_playlist_cached`, and for the same reason turned up a size
/// larger: the History tab filters as you type, and re-reading and re-parsing a log that
/// grows for ever on every keystroke is the one thing that would make this tab unusable
/// after a few years. mtime and size together are what invalidate it — the poller only ever
/// appends, so size alone would almost do, but a restored or rewritten file need not change
/// length and `std::fs` gives both for free.
fn cached_plays(data_dir: &Path) -> Result<Option<std::sync::Arc<Vec<RawPlay>>>, String> {
    use std::sync::{Arc, Mutex, OnceLock};
    type Cache = Mutex<
        Option<(
            std::path::PathBuf,
            std::time::SystemTime,
            u64,
            Arc<Vec<RawPlay>>,
        )>,
    >;
    static CACHE: OnceLock<Cache> = OnceLock::new();

    let path = data_dir.join("history").join("plays.jsonl");
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Couldn't read {}: {e}", path.display())),
    };
    let stamp = meta.modified().map_err(|e| e.to_string())?;
    let size = meta.len();

    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((p, t, n, plays)) = guard.as_ref() {
            if *p == path && *t == stamp && *n == size {
                return Ok(Some(Arc::clone(plays)));
            }
        }
    }

    let contents = std::fs::read_to_string(&path)
        .map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
    // Same tolerance as read_plays: an interrupted append can leave one partial line, and
    // losing the whole view over it would be the wrong trade.
    let plays: Vec<RawPlay> = contents
        .lines()
        .filter_map(|l| parse_line(l.trim()))
        .collect();
    let plays = Arc::new(plays);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((path, stamp, size, Arc::clone(&plays)));
    }
    Ok(Some(plays))
}

/// Whether any active playlist holds this play's song.
///
/// Three tests, strongest first. The id settles a play of the very release a playlist holds;
/// the ISRC settles a play of any other release of that recording; the name pair is left
/// only for the lines logged before the poller carried a code. An empty title can't be
/// matched on, and must not match every other empty one.
fn in_library(p: &RawPlay, library: &Library) -> bool {
    library
        .ids
        .contains(crate::track_id::bare_track_id(&p.track_id))
        || p.isrc
            .as_deref()
            .is_some_and(|code| library.isrcs.contains(code))
        || (!p.title.trim().is_empty() && library.names.contains(&name_key(&p.title, &p.artists)))
}

fn to_play(p: &RawPlay, library: &Library) -> Play {
    Play {
        track_id: p.track_id.clone(),
        played_at: p.played_at.clone(),
        isrc: p.isrc.clone(),
        title: p.title.clone(),
        artists: p.artists.clone(),
        duration_ms: p.duration_ms,
        in_library: in_library(p, library),
    }
}

/// Every local day from the first play to the last, in order, with no gaps.
pub fn day_buckets(plays: &[RawPlay]) -> Vec<DayBucket> {
    use std::collections::HashMap;
    let mut by_day: HashMap<&str, (u8, Vec<u32>, u32)> = HashMap::new();
    let (mut lo, mut hi): (Option<&str>, Option<&str>) = (None, None);
    for p in plays {
        let e = by_day
            .entry(&p.local_day)
            .or_insert_with(|| (p.local_dow, vec![0; 24], 0));
        e.1[p.local_hour as usize] += 1;
        e.2 += 1;
        if lo.is_none_or(|d| p.local_day.as_str() < d) {
            lo = Some(&p.local_day);
        }
        if hi.is_none_or(|d| p.local_day.as_str() > d) {
            hi = Some(&p.local_day);
        }
    }
    let (Some(lo), Some(hi)) = (lo, hi) else {
        return Vec::new();
    };
    let parse = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
    let (Some(first), Some(last)) = (parse(lo), parse(hi)) else {
        return Vec::new();
    };

    use chrono::Datelike;
    let mut out = Vec::new();
    let mut day = first;
    while day <= last {
        let iso = day.format("%Y-%m-%d").to_string();
        match by_day.remove(iso.as_str()) {
            Some((dow, hours, total)) => out.push(DayBucket {
                iso,
                dow,
                hours,
                total,
            }),
            None => out.push(DayBucket {
                dow: day.weekday().num_days_from_monday() as u8,
                iso,
                hours: vec![0; 24],
                total: 0,
            }),
        }
        let Some(next) = day.succ_opt() else { break };
        day = next;
    }
    out
}

/// What the tab needs before it shows anything: the headline counts, and the per-day,
/// per-hour buckets both charts are drawn from.
///
/// The buckets and not the plays. A decade of listening is tens of thousands of plays and
/// megabytes of JSON across the IPC bridge every time the tab opens, where the charts only
/// ever wanted counts — about a day's worth of numbers per day, whatever the volume.
pub fn summary(data_dir: &Path, library: &Library) -> Result<HistorySummary, String> {
    let Some(plays) = cached_plays(data_dir)? else {
        return Ok(HistorySummary {
            has_file: false,
            tracked_since: None,
            total_plays: 0,
            outside_count: 0,
            days: Vec::new(),
        });
    };
    Ok(HistorySummary {
        has_file: true,
        tracked_since: plays
            .iter()
            .map(|p| p.played_at.as_str())
            .min()
            .map(String::from),
        total_plays: plays.len(),
        outside_count: plays.iter().filter(|p| !in_library(p, library)).count(),
        days: day_buckets(&plays),
    })
}

/// Which plays a page is asked for, and which window of them to return.
///
/// A struct rather than six more arguments: `page` was already at the edge of what clippy
/// will accept, and the date bounds pushed it over. They also read better named at the call
/// site, where `""`, `false`, `""`, `""`, `0`, `500` would not.
pub struct PageQuery<'a> {
    /// Matched against title and artists, case-insensitively. Empty matches everything.
    pub filter: &'a str,
    pub outside_only: bool,
    /// Inclusive local-day bounds, `YYYY-MM-DD`. Empty means unbounded on that side.
    ///
    /// Local days rather than timestamps because that is what the user picked in a date
    /// field, and because the buckets the charts are drawn from are local days too — a UTC
    /// bound would select a different set of plays than the chart the user clicked.
    pub from: &'a str,
    pub to: &'a str,
    pub offset: usize,
    pub limit: usize,
}

/// One window of the log, newest first.
///
/// Filtering happens here rather than in the view because the alternative is shipping every
/// play to the webview so it can throw most of them away — and then doing it again on the
/// next keystroke.
pub fn page(data_dir: &Path, library: &Library, q: &PageQuery<'_>) -> Result<HistoryPage, String> {
    let Some(plays) = cached_plays(data_dir)? else {
        return Ok(HistoryPage {
            total_matches: 0,
            rows: Vec::new(),
        });
    };
    let needle = q.filter.trim().to_lowercase();
    // The poller appends chronologically, so walking backwards is the newest-first order
    // the view wants and beats sorting. It is only "enough" because `import` is careful to
    // keep it that way when it merges an export in.
    let matched = plays.iter().rev().filter(|p| {
        if !q.from.is_empty() && p.local_day.as_str() < q.from {
            return false;
        }
        if !q.to.is_empty() && p.local_day.as_str() > q.to {
            return false;
        }
        if q.outside_only && in_library(p, library) {
            return false;
        }
        if needle.is_empty() {
            return true;
        }
        p.title.to_lowercase().contains(&needle)
            || p.artists.iter().any(|a| a.to_lowercase().contains(&needle))
    });
    // Counted and sliced in one pass over the iterator rather than collecting the matches:
    // a bare filter on a decade of plays would otherwise allocate the whole log to return
    // five hundred rows.
    let mut total_matches = 0usize;
    let mut rows = Vec::new();
    for p in matched {
        if total_matches >= q.offset && rows.len() < q.limit {
            rows.push(to_play(p, library));
        }
        total_matches += 1;
    }
    Ok(HistoryPage {
        total_matches,
        rows,
    })
}

/// The most played songs between two local days, inclusive.
///
/// Keyed by bare id so a relinked uri and the catalog one it points at count as one song
/// rather than splitting the total between them.
///
/// `outside_only` is what makes an imported log usable rather than merely large. Going down
/// the unplaylisted plays is how you find songs worth filing, and a decade of history turns
/// that from a list you can reach the end of into tens of thousands of rows in no useful
/// order. Ranked by play count it stays a shortlist however long the log gets: the song you
/// played forty times and never filed is the one you were looking for.
///
/// Filtered after the rollup, not before. A song counts as outside the library once, for all
/// its plays, so dropping the in-library plays first would rank a song by the half of its
/// plays that happened to fall in range.
///
/// Grouped by ISRC where there is one, bare id where there isn't. An id names a release, and
/// the same recording sits in the catalogue under several — so keying on the id alone ranked
/// one song as two or three rows with its plays divided between them, which is wrong in the
/// way that matters most here: a split count sinks the song below the cut and the ranking
/// stops answering the question it exists for. It took an import to make this visible, since
/// the export hands over whichever release you played rather than the one the playlist holds.
///
/// Plays carry no code until `codes::fill` has run, so a log that has never had it run still
/// groups by id and still splits.
pub fn top_tracks(
    data_dir: &Path,
    library: &Library,
    from: &str,
    to: &str,
    outside_only: bool,
    limit: usize,
) -> Result<Vec<TopTrack>, String> {
    let Some(plays) = cached_plays(data_dir)? else {
        return Ok(Vec::new());
    };
    use std::collections::HashMap;

    /// A group mid-rollup. The representative play is held as an index rather than cloned,
    /// so a hundred thousand plays cost a hundred thousand counter bumps and no allocation —
    /// only the rows that survive `limit` are ever materialised.
    struct Group {
        count: u32,
        in_library: bool,
        /// The most recent play in the group. Plays are chronological, so this ends on the
        /// release Spotify served most recently, which is the one most likely still playable
        /// and carrying current metadata.
        newest: usize,
        /// Taken from the first play of the group that has one, rather than from `newest`:
        /// the length belongs to the recording, so any play of it will do, and holding out
        /// for the newest release would show a blank wherever only an older line was filled.
        duration_ms: Option<u64>,
    }

    let mut groups: HashMap<&str, Group> = HashMap::new();
    for (i, p) in plays.iter().enumerate() {
        if p.local_day.as_str() < from || p.local_day.as_str() > to {
            continue;
        }
        let key = p
            .isrc
            .as_deref()
            .unwrap_or_else(|| crate::track_id::bare_track_id(&p.track_id));
        match groups.get_mut(key) {
            Some(g) => {
                g.count += 1;
                g.in_library = g.in_library || in_library(p, library);
                g.newest = i;
                g.duration_ms = g.duration_ms.or(p.duration_ms);
            }
            None => {
                groups.insert(
                    key,
                    Group {
                        count: 1,
                        in_library: in_library(p, library),
                        newest: i,
                        duration_ms: p.duration_ms,
                    },
                );
            }
        }
    }

    /// What the play button is handed, which goes straight to the Web Playback SDK and so
    /// has to be a uri. The log holds one on every line either source writes, but a bare id
    /// is legal in the file and used to be what came back out — harmless while the rollup
    /// returned the first play of a group, and not harmless now that it returns the newest.
    fn play_uri(track_id: &str) -> String {
        if track_id.contains(':') {
            track_id.to_string()
        } else {
            format!("spotify:track:{track_id}")
        }
    }

    // An untitled play is shown by its uri, which is at least something to look up. Borrowed
    // rather than built, because the tie-break calls this on both sides of every comparison.
    let title_of = |i: usize| {
        let p = &plays[i];
        if p.title.trim().is_empty() {
            p.track_id.as_str()
        } else {
            p.title.as_str()
        }
    };

    let mut out: Vec<Group> = groups
        .into_values()
        .filter(|g| !outside_only || !g.in_library)
        .collect();
    out.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| title_of(a.newest).cmp(title_of(b.newest)))
    });
    out.truncate(limit);
    Ok(out
        .into_iter()
        .map(|g| {
            let p = &plays[g.newest];
            TopTrack {
                id: play_uri(&p.track_id),
                isrc: p.isrc.clone(),
                title: title_of(g.newest).to_string(),
                artists: p.artists.clone(),
                duration_ms: g.duration_ms,
                count: g.count,
                in_library: g.in_library,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("setlist-hist-{tag}-{nanos}"));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn missing_file_is_empty_not_an_error() {
        let dir = unique_dir("missing");
        let r = read_plays(&dir).unwrap();
        assert!(
            !r.has_file && r.total_plays == 0 && r.stats.is_empty() && r.tracked_since.is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aggregates_counts_last_played_and_window() {
        let dir = unique_dir("agg");
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let jsonl = [
            r#"{"track_id":"spotify:track:a","played_at":"2026-01-02T10:00:00Z","title":"A","artists":["X"]}"#,
            r#"{"track_id":"spotify:track:a","played_at":"2026-03-05T12:00:00Z","title":"A","artists":["X"]}"#,
            r#"{"track_id":"spotify:track:b","played_at":"2026-02-01T08:00:00Z","title":"B","artists":["Y"]}"#,
            "", // blank line tolerated
            "{not valid json}", // malformed skipped
        ]
        .join("\n");
        std::fs::write(dir.join("history").join("plays.jsonl"), jsonl).unwrap();

        let r = read_plays(&dir).unwrap();
        assert!(r.has_file);
        assert_eq!(r.total_plays, 3);
        assert_eq!(r.tracked_since.as_deref(), Some("2026-01-02T10:00:00Z"));
        let a = r.stats.iter().find(|s| s.id == "spotify:track:a").unwrap();
        assert_eq!(a.count, 2);
        assert_eq!(a.last_played, "2026-03-05T12:00:00Z");
        let b = r.stats.iter().find(|s| s.id == "spotify:track:b").unwrap();
        assert_eq!(b.count, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_log(dir: &std::path::Path, lines: &[&str]) {
        std::fs::create_dir_all(dir.join("history")).unwrap();
        std::fs::write(
            dir.join("history").join("plays.jsonl"),
            format!("{}\n", lines.join("\n")),
        )
        .unwrap();
    }

    fn lib(ids: &[&str], names: &[(&str, &str)]) -> Library {
        Library {
            ids: ids.iter().map(|s| s.to_string()).collect(),
            isrcs: Default::default(),
            names: names
                .iter()
                .map(|(t, a)| (t.to_string(), a.to_string()))
                .collect(),
        }
    }

    fn ids(v: &[&str]) -> Library {
        lib(v, &[])
    }

    /// A page query with no date bounds — what most of these tests want.
    fn q<'a>(filter: &'a str, outside_only: bool, offset: usize, limit: usize) -> PageQuery<'a> {
        PageQuery {
            filter,
            outside_only,
            from: "",
            to: "",
            offset,
            limit,
        }
    }

    /// The whole log, newest first — what `read_log` used to hand back, assembled from the
    /// paged reader so these tests go on exercising the join they were written for.
    fn rows(dir: &std::path::Path, library: &Library) -> Vec<Play> {
        page(dir, library, &q("", false, 0, usize::MAX))
            .unwrap()
            .rows
    }

    fn sum(dir: &std::path::Path, library: &Library) -> HistorySummary {
        summary(dir, library).unwrap()
    }

    fn with_isrcs(codes: &[&str]) -> Library {
        Library {
            ids: Default::default(),
            isrcs: codes.iter().filter_map(|c| isrc_key(c)).collect(),
            names: Default::default(),
        }
    }

    #[test]
    fn the_log_reads_newest_first_with_the_title_the_file_recorded() {
        let dir = unique_dir("logorder");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:aaa","played_at":"2026-01-01T10:00:00Z","title":"First","artists":["A"]}"#,
                r#"{"track_id":"spotify:track:bbb","played_at":"2026-01-02T10:00:00Z","title":"Second","artists":["B","C"]}"#,
            ],
        );
        let log = rows(&dir, &ids(&[]));

        let s = sum(&dir, &ids(&[]));
        assert!(s.has_file);
        assert_eq!(s.total_plays, 2);
        assert_eq!(s.tracked_since.as_deref(), Some("2026-01-01T10:00:00Z"));
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].title, "Second", "newest first");
        assert_eq!(log[0].artists, vec!["B", "C"]);
        assert_eq!(log[1].title, "First");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The reason the log is its own view: a play can name a track no playlist holds, and
    /// the only record of what it was is the log's own title/artists.
    #[test]
    fn a_play_of_something_outside_the_library_is_marked_as_such() {
        let dir = unique_dir("logjoin");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:kept","played_at":"2026-01-01T10:00:00Z","title":"Kept","artists":["A"]}"#,
                r#"{"track_id":"spotify:track:gone","played_at":"2026-01-02T10:00:00Z","title":"Gone","artists":["B"]}"#,
            ],
        );
        // The set holds bare ids, which is what the command builds from the playlists.
        let log = rows(&dir, &ids(&["kept"]));

        let gone = &log[0];
        let kept = &log[1];
        assert_eq!((gone.title.as_str(), gone.in_library), ("Gone", false));
        assert_eq!((kept.title.as_str(), kept.in_library), ("Kept", true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The case that made the badge lie. `entry_from` stores `linked_from` — the catalog id
    /// the playlist files hold — while the poller writes the uri that actually played, which
    /// is the market-relinked one. Nothing can recover a `linked_from` the log never wrote,
    /// so the title and artists it did write are what has to carry the match.
    #[test]
    fn a_relinked_play_still_matches_the_library_copy_it_belongs_to() {
        let dir = unique_dir("logrelink");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:LOCALMARKETVERSION01","played_at":"2026-01-01T10:00:00Z","title":"Soho Nights","artists":["The Puppini Sisters"]}"#,
            ],
        );
        // The library holds the original id, which is nothing like the one that played.
        let library = lib(
            &["4cOdK2wGLETKBW3PvgPWqT"],
            &[("soho nights", "the puppini sisters")],
        );
        let log = rows(&dir, &library);
        assert!(log[0].in_library, "matched on name, not id");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The name fallback must not turn every untitled line into a match for every other one.
    #[test]
    fn a_play_with_no_title_is_judged_on_its_id_alone() {
        let dir = unique_dir("lognotitle");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:unknown","played_at":"2026-01-01T10:00:00Z","title":"","artists":[]}"#,
            ],
        );
        let log = rows(&dir, &lib(&[], &[("", "")]));
        assert!(!log[0].in_library, "an empty title matches nothing");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_partial_last_line_costs_one_play_rather_than_the_whole_log() {
        let dir = unique_dir("logpartial");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:aaa","played_at":"2026-01-01T10:00:00Z","title":"Fine","artists":[]}"#,
                r#"{"track_id":"spotify:track:bb"#,
            ],
        );
        let log = rows(&dir, &ids(&[]));
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].title, "Fine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_that_does_not_exist_yet_is_not_an_error() {
        let dir = unique_dir("lognofile");
        let s = sum(&dir, &ids(&[]));
        assert!(!s.has_file && s.total_plays == 0 && s.days.is_empty());
        assert!(rows(&dir, &ids(&[])).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_play_of_another_release_of_a_recording_the_library_holds_counts_as_yours() {
        // The whole point of carrying the code: the ids differ because they name different
        // releases, and the titles differ because each release labels itself its own way.
        let dir = unique_dir("logisrc");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:played","played_at":"2026-01-01T10:00:00Z","isrc":"GBAAA0000001","title":"Your Song","artists":["Ewan McGregor"]}"#,
            ],
        );
        let log = rows(&dir, &with_isrcs(&["GBAAA0000001"]));
        assert!(log[0].in_library);
    }

    #[test]
    fn an_isrc_matches_whatever_case_either_side_wrote_it_in() {
        let dir = unique_dir("logisrccase");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:played","played_at":"2026-01-01T10:00:00Z","isrc":"gbaaa0000001","title":"X","artists":["A"]}"#,
            ],
        );
        let log = rows(&dir, &with_isrcs(&["GBAAA0000001"]));
        assert!(log[0].in_library);
    }

    #[test]
    fn a_play_with_no_isrc_never_matches_a_library_track_that_has_none_either() {
        // Two missing codes are not a match. Storing the blank would make every unidentified
        // play count as every other one.
        let dir = unique_dir("logisrcblank");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:played","played_at":"2026-01-01T10:00:00Z","isrc":"   ","title":"X","artists":["A"]}"#,
            ],
        );
        let log = rows(&dir, &with_isrcs(&["  ", ""]));
        assert!(!log[0].in_library);
    }

    #[test]
    fn a_play_whose_isrc_is_not_in_the_library_is_still_outside_it() {
        let dir = unique_dir("logisrcmiss");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:played","played_at":"2026-01-01T10:00:00Z","isrc":"GBAAA0000002","title":"X","artists":["A"]}"#,
            ],
        );
        let log = rows(&dir, &with_isrcs(&["GBAAA0000001"]));
        assert!(!log[0].in_library);
    }

    #[test]
    fn a_line_written_before_the_poller_carried_an_isrc_still_reads() {
        // Every line already in the log is missing the field, so its absence has to be
        // ordinary rather than an error, and the older tests have to keep passing.
        let dir = unique_dir("logisrcabsent");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:aaa","played_at":"2026-01-01T10:00:00Z","title":"X","artists":["A"]}"#,
            ],
        );
        let log = rows(&dir, &ids(&["aaa"]));
        assert_eq!(log.len(), 1);
        assert!(log[0].in_library);
    }

    #[test]
    fn isrc_key_folds_case_and_drops_a_code_that_is_not_one() {
        assert_eq!(isrc_key("gbaaa0000001"), Some("GBAAA0000001".to_string()));
        assert_eq!(
            isrc_key("  GBAAA0000001  "),
            Some("GBAAA0000001".to_string())
        );
        assert_eq!(isrc_key(""), None);
        assert_eq!(isrc_key("   "), None);
    }

    #[test]
    fn a_page_reports_every_match_and_returns_only_its_slice() {
        let dir = unique_dir("logpage");
        let lines: Vec<String> = (0..10)
            .map(|i| {
                format!(
                    r#"{{"track_id":"spotify:track:t{i}","played_at":"2026-01-{:02}T10:00:00Z","title":"Song {i}","artists":["A"]}}"#,
                    i + 1
                )
            })
            .collect();
        write_log(&dir, &lines.iter().map(|s| s.as_str()).collect::<Vec<_>>());

        let first = page(&dir, &ids(&[]), &q("", false, 0, 4)).unwrap();
        assert_eq!(
            first.total_matches, 10,
            "the count is of matches, not of rows"
        );
        assert_eq!(first.rows.len(), 4);
        assert_eq!(first.rows[0].title, "Song 9", "newest first");

        let second = page(&dir, &ids(&[]), &q("", false, 4, 4)).unwrap();
        assert_eq!(second.total_matches, 10);
        assert_eq!(second.rows[0].title, "Song 5");

        let past_the_end = page(&dir, &ids(&[]), &q("", false, 99, 4)).unwrap();
        assert_eq!(past_the_end.total_matches, 10);
        assert!(past_the_end.rows.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_filter_searches_the_whole_log_not_just_the_page() {
        // The point of filtering here rather than in the view: a match on play one is found
        // even when only the newest few are ever rendered.
        let dir = unique_dir("logfilter");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:old","played_at":"2026-01-01T10:00:00Z","title":"Bitter Sweet Symphony","artists":["The Verve"]}"#,
                r#"{"track_id":"spotify:track:n1","played_at":"2026-02-01T10:00:00Z","title":"Something","artists":["B"]}"#,
                r#"{"track_id":"spotify:track:n2","played_at":"2026-03-01T10:00:00Z","title":"Else","artists":["C"]}"#,
            ],
        );
        let hit = page(&dir, &ids(&[]), &q("bitter", false, 0, 1)).unwrap();
        assert_eq!(hit.total_matches, 1);
        assert_eq!(hit.rows[0].title, "Bitter Sweet Symphony");

        let by_artist = page(&dir, &ids(&[]), &q("verve", false, 0, 10)).unwrap();
        assert_eq!(by_artist.total_matches, 1, "artists are searched too");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_outside_scope_keeps_only_the_plays_no_playlist_holds() {
        let dir = unique_dir("logscope");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:kept","played_at":"2026-01-01T10:00:00Z","title":"Kept","artists":["A"]}"#,
                r#"{"track_id":"spotify:track:gone","played_at":"2026-01-02T10:00:00Z","title":"Gone","artists":["B"]}"#,
            ],
        );
        let only_outside = page(&dir, &ids(&["kept"]), &q("", true, 0, 10)).unwrap();
        assert_eq!(only_outside.total_matches, 1);
        assert_eq!(only_outside.rows[0].title, "Gone");
        assert_eq!(sum(&dir, &ids(&["kept"])).outside_count, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_date_range_narrows_the_page_by_the_local_day_a_play_landed_on() {
        // What the date fields drive, and what makes a log of years navigable: without it
        // the only way back is Older, five hundred rows at a time.
        let dir = unique_dir("logdates");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:a","played_at":"2024-05-01T10:00:00Z","title":"Old","artists":[]}"#,
                r#"{"track_id":"spotify:track:b","played_at":"2025-07-15T10:00:00Z","title":"Middle","artists":[]}"#,
                r#"{"track_id":"spotify:track:c","played_at":"2026-02-20T10:00:00Z","title":"New","artists":[]}"#,
            ],
        );
        let bounded = |from: &str, to: &str| {
            page(
                &dir,
                &ids(&[]),
                &PageQuery {
                    filter: "",
                    outside_only: false,
                    from,
                    to,
                    offset: 0,
                    limit: 10,
                },
            )
            .unwrap()
        };

        // Both ends are inclusive.
        let mid = bounded("2025-01-01", "2025-12-31");
        assert_eq!(mid.total_matches, 1);
        assert_eq!(mid.rows[0].title, "Middle");

        // Either side alone is open-ended.
        assert_eq!(bounded("2025-01-01", "").total_matches, 2);
        assert_eq!(bounded("", "2025-12-31").total_matches, 2);
        assert_eq!(bounded("", "").total_matches, 3);

        // The count is of every match in range, not of the rows returned — the pager reads
        // it to decide whether there is an Older page.
        let narrow = page(
            &dir,
            &ids(&[]),
            &PageQuery {
                filter: "",
                outside_only: false,
                from: "2024-01-01",
                to: "2026-12-31",
                offset: 0,
                limit: 1,
            },
        )
        .unwrap();
        assert_eq!(narrow.total_matches, 3);
        assert_eq!(narrow.rows.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn top_tracks_can_rank_only_the_songs_no_playlist_holds() {
        let dir = unique_dir("logtopout");
        write_log(
            &dir,
            &[
                // The filed song is played more, so it would otherwise head the list.
                r#"{"track_id":"spotify:track:kept","played_at":"2026-03-01T10:00:00Z","title":"Kept","artists":["A"]}"#,
                r#"{"track_id":"spotify:track:kept","played_at":"2026-03-02T10:00:00Z","title":"Kept","artists":["A"]}"#,
                r#"{"track_id":"spotify:track:kept","played_at":"2026-03-03T10:00:00Z","title":"Kept","artists":["A"]}"#,
                r#"{"track_id":"spotify:track:loose","played_at":"2026-03-04T10:00:00Z","title":"Loose","artists":["B"]}"#,
                r#"{"track_id":"spotify:track:loose","played_at":"2026-03-05T10:00:00Z","title":"Loose","artists":["B"]}"#,
            ],
        );
        let library = ids(&["kept"]);
        let all = top_tracks(&dir, &library, "2026-03-01", "2026-03-31", false, 10).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].title, "Kept");

        let loose = top_tracks(&dir, &library, "2026-03-01", "2026-03-31", true, 10).unwrap();
        assert_eq!(loose.len(), 1);
        assert_eq!(loose[0].title, "Loose");
        assert_eq!(loose[0].count, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_outside_song_keeps_its_whole_count_when_the_list_is_narrowed_to_outside_songs() {
        // Filtering before the rollup would have ranked it on whichever plays survived the
        // filter, so a song played ten times would come back as one.
        let dir = unique_dir("logtopcount");
        let lines: Vec<String> = (1..=9)
            .map(|d| {
                format!(
                    r#"{{"track_id":"spotify:track:loose","played_at":"2026-03-0{d}T10:00:00Z","title":"Loose","artists":[]}}"#
                )
            })
            .collect();
        write_log(&dir, &lines.iter().map(String::as_str).collect::<Vec<_>>());
        let loose = top_tracks(&dir, &ids(&[]), "2026-03-01", "2026-03-31", true, 10).unwrap();
        assert_eq!(loose.len(), 1);
        assert_eq!(loose[0].count, 9);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_buckets_keep_the_days_nobody_listened_on() {
        let dir = unique_dir("logdays");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:a","played_at":"2026-03-10T12:00:00Z","title":"A","artists":[]}"#,
                r#"{"track_id":"spotify:track:b","played_at":"2026-03-13T12:00:00Z","title":"B","artists":[]}"#,
            ],
        );
        let days = sum(&dir, &ids(&[])).days;
        // Midday UTC lands on the same calendar day in every real time zone, so the span is
        // four days wherever this runs.
        assert_eq!(days.len(), 4, "first to last with no gaps");
        assert_eq!(days[0].total, 1);
        assert_eq!(days[1].total, 0);
        assert_eq!(days[2].total, 0);
        assert_eq!(days[3].total, 1);
        assert_eq!(days.iter().map(|d| d.hours.len()).max(), Some(24));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bucket_counts_its_hour_and_numbers_monday_zero() {
        let dir = unique_dir("loghour");
        // 2026-03-09 was a Monday. Noon keeps it Monday in every zone.
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:a","played_at":"2026-03-09T12:00:00Z","title":"A","artists":[]}"#,
            ],
        );
        let days = sum(&dir, &ids(&[])).days;
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].dow, 0, "Monday is row zero");
        assert_eq!(days[0].hours.iter().sum::<u32>(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_timestamp_outside_the_plausible_window_is_left_out() {
        let dir = unique_dir("logwindow");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:ok","played_at":"2026-01-01T10:00:00Z","title":"Fine","artists":[]}"#,
                r#"{"track_id":"spotify:track:old","played_at":"1998-01-01T10:00:00Z","title":"Before Spotify","artists":[]}"#,
                r#"{"track_id":"spotify:track:bad","played_at":"not a date","title":"Junk","artists":[]}"#,
            ],
        );
        assert_eq!(sum(&dir, &ids(&[])).total_plays, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn top_tracks_count_one_song_once_however_its_uri_was_written() {
        let dir = unique_dir("logtop");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:aaa","played_at":"2026-03-10T12:00:00Z","title":"Twice","artists":["A"]}"#,
                r#"{"track_id":"aaa","played_at":"2026-03-10T13:00:00Z","title":"Twice","artists":["A"]}"#,
                r#"{"track_id":"spotify:track:bbb","played_at":"2026-03-10T14:00:00Z","title":"Once","artists":["B"]}"#,
            ],
        );
        let top = top_tracks(&dir, &ids(&[]), "2026-03-01", "2026-03-31", false, 10).unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!((top[0].title.as_str(), top[0].count), ("Twice", 2));
        assert_eq!(top[0].id, "spotify:track:aaa", "a uri the player can take");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn top_tracks_count_one_recording_once_across_the_releases_it_was_played_from() {
        // What an import does to a ranking without this: the export hands over whichever
        // release you played, which needn't be the one the poller logged, so one song
        // arrives as two rows with its plays divided and sinks below both halves' betters.
        let dir = unique_dir("logtopisrc");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:release1","played_at":"2026-03-10T12:00:00Z","isrc":"GBAAA0000001","title":"One Song","artists":["A"]}"#,
                r#"{"track_id":"spotify:track:release2","played_at":"2026-03-10T13:00:00Z","isrc":"gbaaa0000001","title":"One Song","artists":["A"]}"#,
                r#"{"track_id":"spotify:track:other","played_at":"2026-03-10T14:00:00Z","isrc":"GBAAA0000002","title":"Other","artists":["B"]}"#,
            ],
        );
        let top = top_tracks(&dir, &ids(&[]), "2026-03-01", "2026-03-31", false, 10).unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!((top[0].title.as_str(), top[0].count), ("One Song", 2));
        // The release played most recently, which is the one Spotify served last and so the
        // one most likely still playable.
        assert_eq!(top[0].id, "spotify:track:release2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rolled_up_song_takes_its_length_from_whichever_play_of_it_has_one() {
        // The length belongs to the recording, so any play of it will do — and the newest
        // play, which is the row's representative in every other respect, is exactly the one
        // most likely to be an import line with no length in it.
        let dir = unique_dir("logtopdur");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:rel1","played_at":"2026-03-10T12:00:00Z","isrc":"GBAAA0000001","title":"One Song","artists":["A"],"duration_ms":211000}"#,
                r#"{"track_id":"spotify:track:rel2","played_at":"2026-03-10T13:00:00Z","isrc":"GBAAA0000001","title":"One Song","artists":["A"]}"#,
            ],
        );
        let top = top_tracks(&dir, &ids(&[]), "2026-03-01", "2026-03-31", false, 10).unwrap();
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].id, "spotify:track:rel2", "newest release still wins");
        assert_eq!(top[0].duration_ms, Some(211_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_line_written_before_the_poller_carried_a_length_still_reads() {
        let dir = unique_dir("lognodur");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:old","played_at":"2026-03-10T12:00:00Z","title":"Old","artists":[]}"#,
            ],
        );
        let log = rows(&dir, &ids(&[]));
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].duration_ms, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn top_tracks_still_separate_two_releases_no_code_has_joined_up_yet() {
        // Plays carry no code until the backfill has run, and a log that has never had it
        // run must still rank rather than merge everything that shares a missing field.
        let dir = unique_dir("logtopnocode");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:p","played_at":"2026-03-10T12:00:00Z","title":"P","artists":[]}"#,
                r#"{"track_id":"spotify:track:q","played_at":"2026-03-10T13:00:00Z","title":"Q","artists":[]}"#,
            ],
        );
        let top = top_tracks(&dir, &ids(&[]), "2026-03-01", "2026-03-31", false, 10).unwrap();
        assert_eq!(top.len(), 2);
        assert!(top.iter().all(|t| t.count == 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn top_tracks_ignore_what_falls_outside_the_range() {
        let dir = unique_dir("logtoprange");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:in","played_at":"2026-03-10T12:00:00Z","title":"In","artists":[]}"#,
                r#"{"track_id":"spotify:track:out","played_at":"2026-04-10T12:00:00Z","title":"Out","artists":[]}"#,
            ],
        );
        let top = top_tracks(&dir, &ids(&[]), "2026-03-01", "2026-03-31", false, 10).unwrap();
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].title, "In");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_read_sees_a_log_that_has_grown_since_the_first() {
        // The cache is keyed on mtime and size, and the poller appends while the app is
        // open, so a stale answer here would be a tab that never shows today's plays.
        let dir = unique_dir("logcache");
        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:a","played_at":"2026-03-10T12:00:00Z","title":"A","artists":[]}"#,
            ],
        );
        assert_eq!(sum(&dir, &ids(&[])).total_plays, 1);

        write_log(
            &dir,
            &[
                r#"{"track_id":"spotify:track:a","played_at":"2026-03-10T12:00:00Z","title":"A","artists":[]}"#,
                r#"{"track_id":"spotify:track:b","played_at":"2026-03-10T13:00:00Z","title":"B","artists":[]}"#,
            ],
        );
        assert_eq!(
            sum(&dir, &ids(&[])).total_plays,
            2,
            "the cache noticed the append"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
