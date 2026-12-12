mod config;
mod git;
mod history;
mod metrics;
mod spotify;
mod track_id;

use config::AppConfig;
use spotify::{
    AppState, LocalPlaylist, LocalTrackHit, PlaylistAt, PlaylistFile, PlaylistSummary, Profile,
    PushResult, SyncStatus, TrackEntry,
};

/// The "connect first" invariant, stated once. Almost every Spotify-touching command needs a
/// client id, and both accessors below go through here so the check and its wording cannot
/// drift apart. Returns the trimmed id.
fn client_id_of(cfg: &AppConfig) -> Result<String, String> {
    let id = cfg.client_id.trim();
    if id.is_empty() {
        return Err("Set your Spotify Client ID first.".into());
    }
    Ok(id.to_string())
}

fn require_client_id(app: &tauri::AppHandle) -> Result<String, String> {
    client_id_of(&config::load(app)?)
}

/// The client id (required) plus the resolved data dir — the shared preamble for commands that
/// both call Spotify and read/write the data folder. One config load serves both, and the id is
/// checked before the data dir so an unconnected app says so rather than complaining about a
/// folder the user has not reached yet.
fn require_client_id_and_data_dir(
    app: &tauri::AppHandle,
) -> Result<(String, std::path::PathBuf), String> {
    let cfg = config::load(app)?;
    Ok((client_id_of(&cfg)?, config::resolve_data_dir(&cfg)?))
}

// Commands marked `(async)` run on the async runtime instead of the main thread. Without it,
// a synchronous command blocks the UI event loop for its whole duration — invisible for a
// config read, but a `git push` over the network would freeze the window for seconds. The
// convention here: anything touching disk, the keyring, a subprocess, or the network gets
// `(async)`; only pure in-memory commands (redirect_uri, rate_limit_status) stay sync.
#[tauri::command(async)]
fn get_config(app: tauri::AppHandle) -> Result<AppConfig, String> {
    config::load(&app)
}

#[tauri::command(async)]
fn set_config(app: tauri::AppHandle, client_id: String, data_dir: String) -> Result<(), String> {
    let data_dir = data_dir.trim().to_string();
    // Reject a bad folder at save time (clear feedback in Setup) rather than on first use.
    // Empty is allowed here — e.g. connecting before choosing a folder — but every command
    // that touches data will refuse until one is configured.
    //
    // This is the only place a data folder is chosen, so it is where the README's "keep it
    // outside this app's folder" is actually enforced rather than merely advised.
    if !data_dir.is_empty() {
        config::validate_data_dir_choice(&app, &data_dir)?;
    }
    // Change these two and leave the rest of the file alone, rather than rebuilding the
    // config from what this command happens to receive. Saving settings has nothing to do
    // with when the Spotify login was authorized, and a fresh struct would drop
    // `authorized_at` on every save — silently retiring the expiry warning for exactly the
    // people who are connected. The same would be true of anything added here later.
    let mut cfg = config::load(&app).unwrap_or_default();
    cfg.client_id = client_id.trim().to_string();
    cfg.data_dir = data_dir;
    config::save(&app, &cfg)
}

/// The loopback URI the user must register in the Spotify dashboard.
#[tauri::command]
fn redirect_uri() -> String {
    spotify::REGISTERED_REDIRECT.to_string()
}

/// Open a native folder picker and return the chosen directory (None if cancelled).
///
/// The caller supplies the dialog title because there are now two folders to choose and the
/// titles are the only thing telling them apart: the data folder in Setup, and the unzipped
/// Spotify export to import history from.
#[tauri::command]
async fn pick_folder(title: String) -> Result<Option<String>, String> {
    let folder = rfd::AsyncFileDialog::new()
        .set_title(title)
        .pick_folder()
        .await;
    Ok(folder.map(|f| f.path().to_string_lossy().to_string()))
}

/// Show a folder in the system file explorer (used for the configured data folder).
#[tauri::command(async)]
fn open_folder(path: String) -> Result<(), String> {
    let dir = config::validate_data_dir(path.trim())?;
    open::that(dir).map_err(|e| e.to_string())
}

/// What state the Spotify connection is in. Two facts from two stores, because answering
/// "can I use this, and for how much longer" needs both: whether a refresh token exists at
/// all (the keychain), and when it was authorized (the config). Spotify expires a refresh
/// token six months after authorization and will not say when that was, so the second half
/// is only knowable because we wrote it down.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthStatus {
    connected: bool,
    /// Unix seconds, or `None` for a login made before this was recorded — which reads as
    /// "connected, expiry unknown" rather than as an alarm, since the token may be fine.
    authorized_at: Option<i64>,
}

#[tauri::command(async)]
fn auth_status(app: tauri::AppHandle) -> AuthStatus {
    AuthStatus {
        connected: spotify::has_refresh_token(),
        authorized_at: config::load(&app).ok().and_then(|c| c.authorized_at),
    }
}

/// Mint a minimal-scope (user-read-recently-played) refresh token for the GitHub Actions
/// history poller. A separate grant from the app's login; returned to the UI, never stored.
/// Uses the confidential flow (client secret, no PKCE) so the resulting token doesn't rotate
/// — see `spotify::mint_history_token`. The secret is passed in transiently, not persisted.
#[tauri::command]
async fn mint_history_token(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    client_secret: String,
) -> Result<String, String> {
    spotify::mint_history_token(&state, require_client_id(&app)?, client_secret).await
}

// The listening-history logger lives in the *data* repo, not here: the app repo holds only
// code, and the poll history (plus its CI secrets) is personal. These templates are baked
// into the binary and written into the configured data repo on request, where that repo's
// own GitHub Actions maintains history/plays.jsonl. Paths are relative to the data-repo root.
const LOGGER_WORKFLOW_PATH: &str = ".github/workflows/poll-plays.yml";
// Dependency-free plain Node ESM (.mjs), run directly with `node` — no tsx/npx, so the
// secret-bearing CI job pulls nothing from npm. See templates/poll-plays.mjs.
const LOGGER_SCRIPT_PATH: &str = "scripts/poll-plays.mjs";
const LOGGER_WORKFLOW: &str = include_str!("../../templates/poll-plays.yml");
const LOGGER_SCRIPT: &str = include_str!("../../templates/poll-plays.mjs");

/// Which template files were newly created vs. overwritten, so the UI can report honestly
/// (re-running updates the templates in place rather than silently no-op'ing).
#[derive(serde::Serialize)]
struct ScaffoldReport {
    created: Vec<String>,
    updated: Vec<String>,
}

/// Write the listening-history logger (workflow + poller script) into the configured data
/// repo, making that repo self-maintaining. Overwrites in place on re-run to pick up
/// template improvements; reports which files were created vs. updated.
#[tauri::command(async)]
fn scaffold_history_logger(app: tauri::AppHandle) -> Result<ScaffoldReport, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    // A logger in a folder that was never pushed anywhere can't run — block it up front.
    git::require_remote(&data_dir)?;

    let mut report = ScaffoldReport {
        created: vec![],
        updated: vec![],
    };
    for (rel, contents) in [
        (LOGGER_WORKFLOW_PATH, LOGGER_WORKFLOW),
        (LOGGER_SCRIPT_PATH, LOGGER_SCRIPT),
    ] {
        let dest = data_dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Couldn't create {}: {e}", parent.display()))?;
        }
        let existed = dest.exists();
        std::fs::write(&dest, contents).map_err(|e| format!("Couldn't write {rel}: {e}"))?;
        if existed {
            report.updated.push(rel.to_string());
        } else {
            report.created.push(rel.to_string());
        }
    }
    Ok(report)
}

/// Snapshot of the data repo for the Version-history panel: branch, pending changes (each
/// summarized), and how far ahead of the remote it is.
#[tauri::command(async)]
fn git_repo_status(app: tauri::AppHandle) -> Result<git::RepoStatus, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    git::status(&data_dir)
}

/// Suggested (editable) commit message for the current working-tree changes.
#[tauri::command(async)]
fn git_suggest_message(app: tauri::AppHandle) -> Result<String, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    git::suggest_message(&data_dir)
}

/// Stage everything (respecting .gitignore) and commit with `message`. Returns fresh status.
#[tauri::command(async)]
fn git_commit(app: tauri::AppHandle, message: String) -> Result<git::RepoStatus, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    git::commit(&data_dir, &message)
}

/// Push local commits to the remote (sets upstream on first push).
#[tauri::command(async)]
fn git_push(app: tauri::AppHandle) -> Result<git::PushOutcome, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    git::push(&data_dir)
}

/// Fast-forward the data repo onto the remote. Refuses anything that would need a merge.
#[tauri::command(async)]
fn git_pull(app: tauri::AppHandle) -> Result<git::PullOutcome, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    git::pull(&data_dir)
}

/// Per-track listening stats from the data repo's plays.jsonl (for the stale-track view).
#[tauri::command(async)]
fn history_stats(app: tauri::AppHandle) -> Result<history::HistoryReport, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    history::read_plays(&data_dir)
}

/// The whole play log, newest first, for the History tab.
///
/// Composes the two reads rather than letting `history` reach into `store`: the log is one
/// file and the library is a directory walk, and keeping `read_log` a function of a set
/// leaves it testable without either.
/// The playlist set a play is judged against: ids, ISRCs and names from every active
/// playlist, staged edits included.
///
/// Built per call rather than cached. It is cheap next to the log, and it has to be current:
/// adding a song from the History tab stages it, and the badge on that row is expected to
/// clear on the next read rather than at some later refresh.
fn history_library(
    app: &tauri::AppHandle,
) -> Result<(std::path::PathBuf, history::Library), String> {
    let cfg = config::load(app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    let staging = config::staging_dir(&data_dir)?;
    let mut library = history::Library {
        ids: Default::default(),
        isrcs: Default::default(),
        names: Default::default(),
    };
    for track in spotify::read_all_local(&data_dir, &staging)?
        .into_iter()
        .flat_map(|p| p.tracks)
    {
        library
            .ids
            .insert(track_id::bare_track_id(&track.id).to_string());
        if let Some(code) = track.isrc.as_deref().and_then(history::isrc_key) {
            library.isrcs.insert(code);
        }
        library
            .names
            .insert(history::name_key(&track.title, &track.artists));
    }
    Ok((data_dir, library))
}

/// Headline counts, and the per-day, per-hour buckets both History charts are drawn from.
#[tauri::command(async)]
fn history_summary(app: tauri::AppHandle) -> Result<history::HistorySummary, String> {
    let (data_dir, library) = history_library(&app)?;
    history::summary(&data_dir, &library)
}

/// One window of the log, newest first, filtered and counted in the backend.
#[tauri::command(async)]
fn history_page(
    app: tauri::AppHandle,
    filter: String,
    outside_only: bool,
    from: String,
    to: String,
    offset: usize,
    limit: usize,
) -> Result<history::HistoryPage, String> {
    let (data_dir, library) = history_library(&app)?;
    history::page(
        &data_dir,
        &library,
        &history::PageQuery {
            filter: &filter,
            outside_only,
            from: &from,
            to: &to,
            offset,
            limit,
        },
    )
}

/// The most played songs between two local days, inclusive.
#[tauri::command(async)]
fn history_top(
    app: tauri::AppHandle,
    from: String,
    to: String,
    outside_only: bool,
    limit: usize,
) -> Result<Vec<history::TopTrack>, String> {
    let (data_dir, library) = history_library(&app)?;
    history::top_tracks(&data_dir, &library, &from, &to, outside_only, limit)
}

/// Merge a Spotify extended streaming history export into the log.
///
/// `apply` false is a dry run: it reads the export and the log, reports what it would add,
/// and writes nothing. That is the intended first step — the report's
/// `new_inside_covered_range` and `near_duplicates` are what say whether the import's rules
/// about what counts as a play actually match this export.
#[tauri::command(async)]
fn history_import(
    app: tauri::AppHandle,
    export_dir: String,
    apply: bool,
) -> Result<history::import::Report, String> {
    let dir = export_dir.trim();
    if dir.is_empty() {
        return Err("Choose the folder holding the unzipped export.".into());
    }
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    history::import::run(&data_dir, std::path::Path::new(dir), apply)
}

/// Fill in the ISRCs the log is missing, so imported plays join the library the way logged
/// ones do.
///
/// Not part of the import: it needs Spotify and the import deliberately doesn't, so that a
/// merge works offline and cannot half-finish against a rate limit. Run after an import, and
/// again whenever one adds plays of releases the log hasn't seen.
#[tauri::command]
async fn history_fill_codes(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<history::codes::Report, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    let staging = config::staging_dir(&data_dir)?;
    let client_id = require_client_id(&app)?;
    history::codes::run(&app, &state, &client_id, &data_dir, &staging).await
}

/// Open an external page in the default browser. Restricted to the hosts the Setup screen
/// links to — the app deliberately doesn't ship a general-purpose URL opener.
#[tauri::command(async)]
fn open_external(url: String) -> Result<(), String> {
    const ALLOWED: [&str; 2] = ["https://github.com/", "https://developer.spotify.com/"];
    if !ALLOWED.iter().any(|prefix| url.starts_with(prefix)) {
        return Err(format!("Refusing to open non-allowlisted URL: {url}"));
    }
    open::that(&url).map_err(|e| e.to_string())
}

/// Remaining Spotify rate-limit cooldown in seconds (0 if not currently limited). Local
/// read — does not call Spotify — so it's safe to poll during a cooldown.
#[tauri::command]
fn rate_limit_status(state: tauri::State<'_, AppState>) -> u64 {
    state.cooldown_secs()
}

#[tauri::command]
async fn spotify_login(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Profile, String> {
    let profile = spotify::login(&state, require_client_id(&app)?).await?;
    // Only here, and never in the refresh path: Spotify measures the six months from this
    // moment, so a rotated token inherits this deadline rather than earning a new one.
    // A failure to write it loses the warning, not the login, so it does not fail the login.
    if let Ok(mut cfg) = config::load(&app) {
        cfg.authorized_at = Some(chrono::Utc::now().timestamp());
        let _ = config::save(&app, &cfg);
    }
    Ok(profile)
}

#[tauri::command(async)]
fn spotify_logout(app: tauri::AppHandle) -> Result<(), String> {
    if let Ok(mut cfg) = config::load(&app) {
        cfg.authorized_at = None;
        let _ = config::save(&app, &cfg);
    }
    spotify::logout()
}

#[tauri::command]
async fn probe_write(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<spotify::ProbeStep>, String> {
    spotify::probe_write(&state, require_client_id(&app)?).await
}

#[tauri::command]
async fn pull_playlists(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<PlaylistSummary>, String> {
    let (client_id, data_dir) = require_client_id_and_data_dir(&app)?;
    spotify::pull_playlists(&state, client_id, data_dir).await
}

/// List the user's playlists (metadata only) so they can be pulled individually.
#[tauri::command]
async fn list_remote_playlists(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<PlaylistSummary>, String> {
    spotify::list_remote(&state, require_client_id(&app)?).await
}

/// Pull one playlist by Spotify id (a few requests — won't trip the rate limit).
#[tauri::command]
async fn pull_playlist(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    spotify_id: String,
) -> Result<PlaylistSummary, String> {
    let (client_id, data_dir) = require_client_id_and_data_dir(&app)?;
    spotify::pull_one(&state, client_id, data_dir, spotify_id).await
}

#[tauri::command(async)]
fn list_local_playlists(app: tauri::AppHandle) -> Result<Vec<LocalPlaylist>, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    let staging = config::staging_dir(&data_dir)?;
    spotify::list_local(&data_dir, &staging)
}

#[tauri::command(async)]
fn read_playlist(app: tauri::AppHandle, file: String) -> Result<PlaylistFile, String> {
    let cfg = config::load(&app)?;
    spotify::read_local(&config::resolve_data_dir(&cfg)?, &file)
}

/// "Save": cache edits (tracks + optional name/description) without touching the canonical
/// JSON or Spotify.
#[tauri::command(async)]
fn stage_playlist(
    app: tauri::AppHandle,
    file: String,
    name: Option<String>,
    description: Option<String>,
    tracks: Vec<TrackEntry>,
) -> Result<(), String> {
    let data_dir = config::resolve_data_dir(&config::load(&app)?)?;
    spotify::stage_local(
        &config::staging_dir(&data_dir)?,
        &file,
        name,
        description,
        tracks,
    )
}

#[tauri::command(async)]
fn get_staged(app: tauri::AppHandle, file: String) -> Result<Option<spotify::StagedEdit>, String> {
    let data_dir = config::resolve_data_dir(&config::load(&app)?)?;
    spotify::get_staged(&config::staging_dir(&data_dir)?, &file)
}

/// Every non-archived playlist with its effective (staged-or-canonical) tracks — for the
/// library-wide cleanup scan.
#[tauri::command(async)]
fn read_all_playlists(app: tauri::AppHandle) -> Result<Vec<spotify::NamedPlaylist>, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    let staging = config::staging_dir(&data_dir)?;
    spotify::read_all_local(&data_dir, &staging)
}

#[tauri::command(async)]
fn clear_staged(app: tauri::AppHandle, file: String) -> Result<(), String> {
    let data_dir = config::resolve_data_dir(&config::load(&app)?)?;
    spotify::clear_staged(&config::staging_dir(&data_dir)?, &file)
}

#[tauri::command(async)]
fn set_archived(app: tauri::AppHandle, file: String, archived: bool) -> Result<(), String> {
    let cfg = config::load(&app)?;
    spotify::set_archived(&config::resolve_data_dir(&cfg)?, &file, archived)
}

/// Mood goals and view state. Both are read once at startup and written through on change,
/// so these are the only two round trips the UI makes for them.
#[tauri::command(async)]
fn get_goals(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let cfg = config::load(&app)?;
    Ok(spotify::load_goals(&config::resolve_data_dir(&cfg)?))
}

#[tauri::command(async)]
fn set_goals(app: tauri::AppHandle, goals: serde_json::Value) -> Result<(), String> {
    let cfg = config::load(&app)?;
    spotify::save_goals(&config::resolve_data_dir(&cfg)?, &goals)
}

#[tauri::command(async)]
fn get_ui_state(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let cfg = config::load(&app)?;
    Ok(spotify::load_ui_state(&config::resolve_data_dir(&cfg)?))
}

#[tauri::command(async)]
fn set_ui_state(app: tauri::AppHandle, state: serde_json::Value) -> Result<(), String> {
    let cfg = config::load(&app)?;
    spotify::save_ui_state(&config::resolve_data_dir(&cfg)?, &state)
}

#[tauri::command(async)]
fn set_pinned(app: tauri::AppHandle, file: String, pinned: bool) -> Result<(), String> {
    let cfg = config::load(&app)?;
    spotify::set_pinned(&config::resolve_data_dir(&cfg)?, &file, pinned)
}

/// Create a new playlist locally (no Spotify call) so it works even while rate-limited.
/// The first push creates it on Spotify.
#[tauri::command(async)]
fn create_playlist(
    app: tauri::AppHandle,
    name: String,
    description: String,
) -> Result<spotify::LocalPlaylist, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    spotify::create_local(&data_dir, &name, &description)
}

#[tauri::command]
async fn delete_playlist(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    file: String,
) -> Result<(), String> {
    let (client_id, data_dir) = require_client_id_and_data_dir(&app)?;
    let staging_dir = config::staging_dir(&data_dir)?;
    spotify::delete_playlist(&state, client_id, data_dir, staging_dir, file).await
}

#[tauri::command]
async fn unfollow_archived(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<spotify::UnfollowReport, String> {
    let (client_id, data_dir) = require_client_id_and_data_dir(&app)?;
    spotify::unfollow_archived(&state, client_id, data_dir).await
}

#[tauri::command]
async fn follow_playlist(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    file: String,
) -> Result<(), String> {
    let (client_id, data_dir) = require_client_id_and_data_dir(&app)?;
    spotify::follow_playlist(&state, client_id, data_dir, file).await
}

/// Which (non-archived) local playlists contain any of the given track uris/ids.
/// Used by the sidebar to mark the playlists the playing song also appears in.
#[tauri::command(async)]
fn track_playlists(app: tauri::AppHandle, track_ids: Vec<String>) -> Result<Vec<String>, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    let staging = config::staging_dir(&data_dir)?;
    spotify::playlists_containing(&data_dir, &staging, track_ids)
}

#[tauri::command(async)]
fn search_local_tracks(app: tauri::AppHandle, query: String) -> Result<Vec<LocalTrackHit>, String> {
    let cfg = config::load(&app)?;
    spotify::search_local(&config::resolve_data_dir(&cfg)?, &query)
}

/// Search the catalog for tracks, albums and artists at once — one request answers all
/// three, so the add box can offer an album or an artist without costing extra calls.
#[tauri::command]
async fn search_catalog(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    query: String,
) -> Result<spotify::CatalogSearch, String> {
    spotify::search_catalog(&state, require_client_id(&app)?, query).await
}

/// Every track on an album, in album order, as playlist entries.
#[tauri::command]
async fn album_tracks(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    album_id: String,
) -> Result<Vec<TrackEntry>, String> {
    spotify::album_tracks(&state, require_client_id(&app)?, album_id).await
}

/// Read one catalog track as a playlist entry — what "add the song that's playing" adds.
/// Spotify is asked rather than the webview trusted, so the entry carries the ISRC and
/// playability a pulled track has.
#[tauri::command]
async fn track_entry(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    track_id: String,
) -> Result<TrackEntry, String> {
    spotify::track_entry(&state, require_client_id(&app)?, track_id).await
}

/// Find a near-identical, playable stand-in for an unavailable (greyed-out) track — checked
/// against the local library first, then Spotify search.
#[tauri::command]
async fn suggest_replacement(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    track: TrackEntry,
) -> Result<Option<spotify::ReplacementSuggestion>, String> {
    let (client_id, data_dir) = require_client_id_and_data_dir(&app)?;
    spotify::suggest_replacement(&state, client_id, data_dir, track).await
}

#[tauri::command]
async fn push_playlist(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    file: String,
    name: String,
    description: String,
    tracks: Vec<TrackEntry>,
    strategy: spotify::PushStrategy,
) -> Result<PushResult, String> {
    let (client_id, data_dir) = require_client_id_and_data_dir(&app)?;
    let staging = config::staging_dir(&data_dir)?;
    spotify::push_playlist(
        &state,
        client_id,
        data_dir,
        staging,
        file,
        name,
        description,
        tracks,
        strategy,
    )
    .await
}

/// Hand the webview a Spotify token. The **only** command that does, and the only token that
/// ever crosses the IPC boundary — so it is deliberately the streaming-scoped one, which can
/// drive playback and nothing else.
///
/// Named for the family rather than generically, because the name is the whole guardrail at
/// this call site: `spotify::streaming_token` and `ensure_token` have the same signature, and
/// swapping one for the other would compile cleanly while handing a compromised renderer
/// `playlist-modify-*`. A test in `spotify::auth` reads this function back and fails if it
/// ever calls anything but the streaming accessor.
#[tauri::command]
async fn get_streaming_token(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    spotify::streaming_token(&state, require_client_id(&app)?).await
}

#[tauri::command]
async fn player_play(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    device_id: String,
    context_uri: Option<String>,
    offset_uri: Option<String>,
    uris: Option<Vec<String>>,
) -> Result<(), String> {
    spotify::player_play(
        &state,
        require_client_id(&app)?,
        device_id,
        context_uri,
        offset_uri,
        uris,
    )
    .await
}

#[tauri::command]
async fn player_transfer(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    device_id: String,
    play: bool,
) -> Result<(), String> {
    spotify::player_transfer(&state, require_client_id(&app)?, device_id, play).await
}

/// List the user's available Spotify Connect devices (for the playback-bar device picker).
#[tauri::command]
async fn player_devices(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<spotify::DeviceInfo>, String> {
    spotify::player_devices(&state, require_client_id(&app)?).await
}

/// Current playback across all devices — lets the bar follow a session playing elsewhere.
#[tauri::command]
async fn player_state(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Option<spotify::RemotePlayback>, String> {
    spotify::player_state(&state, require_client_id(&app)?).await
}

/// Transport command (pause/resume/next/previous/seek) for the active remote device.
#[tauri::command]
async fn player_command(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    action: spotify::PlayerAction,
    position_ms: Option<u64>,
) -> Result<(), String> {
    spotify::player_command(&state, require_client_id(&app)?, action, position_ms).await
}

#[tauri::command]
async fn sync_status(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    file: String,
) -> Result<SyncStatus, String> {
    let (client_id, data_dir) = require_client_id_and_data_dir(&app)?;
    spotify::sync_status(&state, client_id, data_dir, file).await
}

#[tauri::command]
async fn refresh_playlist(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    file: String,
) -> Result<PlaylistAt, String> {
    let (client_id, data_dir) = require_client_id_and_data_dir(&app)?;
    spotify::refresh_playlist(&state, client_id, data_dir, file).await
}

/// Fetch audio features for a specific set of tracks (cached). Used by the editor to fill
/// in metrics for newly added tracks without re-analyzing the whole playlist. Returns a map
/// of bare Spotify id -> Features for the tracks we have data for.
#[tauri::command]
async fn track_features(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    tracks: Vec<TrackEntry>,
) -> Result<std::collections::HashMap<String, metrics::Features>, String> {
    let cfg = config::load(&app)?;
    let data_dir = config::resolve_data_dir(&cfg)?;
    let requested: Vec<(String, Option<String>)> =
        tracks.into_iter().map(|t| (t.id, t.isrc)).collect();
    metrics::features_for(state.http(), data_dir, &requested).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // First plugin, so a second launch is caught before anything else runs. Two instances
        // would share one keychain refresh token and rotate it out from under each other
        // (Spotify's reuse detection then invalidates the whole session — see ensure_token);
        // instead, focus the window of the copy that's already running.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            use tauri::Manager;
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .manage(AppState::new())
        .setup(|app| {
            use tauri::Manager;
            // Let the backend push rate-limit events to the UI (no polling).
            app.state::<AppState>().attach_app(app.handle().clone());
            // Staged edits used to live in the app's config dir. Move any that are still
            // there into the configured data folder, once. Silent by design: a user with no
            // data folder set yet has nothing staged either.
            if let Ok(cfg) = config::load(app.handle()) {
                if let Ok(data_dir) = config::resolve_data_dir(&cfg) {
                    if let (Ok(legacy), Ok(current)) = (
                        config::legacy_staging_dir(app.handle()),
                        config::staging_dir(&data_dir),
                    ) {
                        config::migrate_legacy_staging(&legacy, &current);
                    }
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            set_config,
            redirect_uri,
            pick_folder,
            open_folder,
            auth_status,
            mint_history_token,
            scaffold_history_logger,
            git_repo_status,
            git_suggest_message,
            git_commit,
            git_push,
            git_pull,
            history_stats,
            history_summary,
            history_page,
            history_top,
            history_import,
            history_fill_codes,
            open_external,
            rate_limit_status,
            spotify_login,
            spotify_logout,
            probe_write,
            pull_playlists,
            list_remote_playlists,
            pull_playlist,
            list_local_playlists,
            read_playlist,
            stage_playlist,
            get_staged,
            read_all_playlists,
            clear_staged,
            set_archived,
            set_pinned,
            get_goals,
            set_goals,
            get_ui_state,
            set_ui_state,
            create_playlist,
            delete_playlist,
            unfollow_archived,
            follow_playlist,
            track_playlists,
            search_local_tracks,
            search_catalog,
            album_tracks,
            track_entry,
            suggest_replacement,
            push_playlist,
            sync_status,
            refresh_playlist,
            track_features,
            get_streaming_token,
            player_play,
            player_transfer,
            player_devices,
            player_state,
            player_command
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
