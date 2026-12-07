//! Spotify client core: `AppState`, rate limiting, and the shared typed-fetch helpers that
//! every Spotify call goes through, plus the library-level operations built directly on them
//! (probe, search, replacement lookup, follow/unfollow/delete).
//!
//! The larger, more separable concerns live in sibling submodules and are re-exported so the
//! public surface stays `spotify::Name`:
//! - `auth`: OAuth (PKCE login, token refresh, keychain, loopback catcher)
//! - `sync`: pull/push/divergence detection against the local mirror
//! - `player`: Spotify Connect playback control
//! - `store`: on-disk persistence (committed JSON, sidecar, staging, archive/pin)

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

mod auth;
mod player;
mod store;
mod sync;
pub use auth::*;
pub use player::*;
pub use store::*;
pub use sync::*;

pub(crate) const API: &str = "https://api.spotify.com/v1";

/// Real Spotify ids are 22 characters. This cap leaves generous room for a format change and
/// only exists so a garbage id is rejected — and echoed back — at a sane size.
const MAX_ID_LEN: usize = 64;

/// Whether `id` is the shape Spotify issues: non-empty, short, and base-62.
///
/// The one check standing between an id and a request path. Ids reach us from the JSON in the
/// data folder — a git repo, which can be cloned from anywhere — and from the webview, and are
/// then interpolated into a request path sent with a full-scope token. That makes them
/// untrusted input in the one place a URL is most forgeable: the `url` crate resolves dot
/// segments before sending, so an id of `../me/player/pause` turns a PUT on a playlist into a
/// PUT on the player, and a `?` or `#` quietly rewrites whatever query the caller appended.
/// Spotify ids are base-62, so anything else is not an id at all — reject it rather than
/// percent-encode it, since an escaped slash only buys a puzzling 404.
pub(crate) fn is_spotify_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_LEN && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// `{API}/{kind}/{id}` for a read of a catalog resource — a track, an album, an artist.
///
/// `kind` is always a literal from this file, never input; `id` is checked for the reason
/// `is_spotify_id` gives. The error doesn't name the data folder the way `playlist_url`'s
/// does, because these ids come back from a search rather than from disk.
pub(crate) fn catalog_url(kind: &str, id: &str) -> Result<String, String> {
    if !is_spotify_id(id) {
        return Err(format!(
            "{:?} is not a Spotify id.",
            id.chars().take(MAX_ID_LEN).collect::<String>()
        ));
    }
    Ok(format!("{API}/{kind}/{id}"))
}

/// `{API}/playlists/{id}`, but only once `id` is verifiably a Spotify id — see
/// `is_spotify_id` for what that is guarding against.
pub(crate) fn playlist_url(id: &str) -> Result<String, String> {
    if !is_spotify_id(id) {
        return Err(format!(
            "{:?} is not a Spotify playlist id — check its spotify_id in your data folder.",
            id.chars().take(MAX_ID_LEN).collect::<String>()
        ));
    }
    Ok(format!("{API}/playlists/{id}"))
}

// Spotify's Web API rate limit is a rolling ~30s window (undisclosed size). We pace our own
// requests to a steady rate to avoid bursting past it, and when a 429 does come back we honor
// its Retry-After and record a cooldown so the UI can block further calls (which would only
// extend the wait) and show a countdown.
const MIN_REQUEST_INTERVAL: Duration = Duration::from_millis(150);
// Auto-wait+retry only for short cooldowns.
const AUTO_RETRY_CAP_SECS: u64 = 8;
// When a 429 has no parseable Retry-After (the header may legally be an HTTP-date), assume a
// cooldown *above* the auto-retry cap: retrying while genuinely limited only extends the block,
// so fail safe toward waiting.
const RETRY_AFTER_FALLBACK_SECS: u64 = 30;
const MAX_ATTEMPTS: u32 = 3;
/// How long to wait before asking again after a 5xx; the second retry doubles it. A 5xx is
/// Spotify's own gateway and the one that was reported cleared inside a few seconds, so with
/// the two retries MAX_ATTEMPTS allows this rides out about six seconds of it. Past that the
/// user is told, because a button that sits busy for longer than a slow request looks hung.
const SERVER_ERROR_BACKOFF: Duration = Duration::from_secs(2);

/// Take a plain-mutex guard, recovering rather than panicking if the lock is poisoned.
///
/// Every `std::sync::Mutex` in this crate guards a value that cannot be observed half-written:
/// an `Instant`, an `Option<Instant>`, a parse cache keyed on (mtime, size). None of those
/// critical sections spans an await or a fallible call, so poisoning them takes a panic in
/// unrelated code on another thread — and `unwrap()` would then inherit that panic at every
/// later call, turning one thread's failure into a permanently dead rate limiter or a sidebar
/// that cannot list playlists again for the rest of the session. There is no invariant left to
/// protect, so take the value and carry on.
pub(crate) fn lock_recover<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub struct AppState {
    pub(crate) http: reqwest::Client,
    // token stays private: only auth's ensure_token/store_access (and invalidate_token) touch it.
    pub(crate) token: Mutex<Option<CachedToken>>,
    // The streaming-scoped token handed to the Web Playback SDK — its own family so the
    // full-scope main token never crosses IPC (see auth::ensure_streaming_token).
    pub(crate) streaming_token: Mutex<Option<CachedToken>>,
    pub(crate) granted_scope: Mutex<Option<String>>,
    // Plain std mutexes: critical sections are tiny and never held across an await. Read
    // through `lock_recover`, never `unwrap`.
    rate_limited_until: std::sync::Mutex<Option<Instant>>,
    last_request: std::sync::Mutex<Instant>,
    // Serializes library-mutating pulls. Two pulls running at once (e.g. a bulk pull overlapping
    // a single re-pull, or a double-clicked button) each seed their own filename set, so they can
    // independently mint the same new file name for two different playlists and clobber one. A
    // held-across-await lock makes pulls mutually exclusive without affecting read-only commands.
    pub(crate) pull_lock: Mutex<()>,
    // Set once during Tauri setup; used to push rate-limit events to the UI so it
    // doesn't have to poll.
    app: std::sync::OnceLock<tauri::AppHandle>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            // Always bound requests: reqwest has no default timeout, so a socket that connects
            // but then stalls (captive portal, half-open TCP, flaky Wi-Fi) would otherwise hang
            // forever. That matters doubly for token refresh — `ensure_token` holds the token
            // mutex across the refresh await, so a stalled refresh would block *every* other API
            // command until the OS TCP timeout (minutes) fired. A connect+request ceiling makes
            // network instability degrade into a prompt error instead of a frozen data layer.
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(30))
                .build()
                .expect("failed to build HTTP client"),
            token: Mutex::new(None),
            streaming_token: Mutex::new(None),
            granted_scope: Mutex::new(None),
            rate_limited_until: std::sync::Mutex::new(None),
            last_request: std::sync::Mutex::new(Instant::now() - MIN_REQUEST_INTERVAL),
            pull_lock: Mutex::new(()),
            app: std::sync::OnceLock::new(),
        }
    }

    /// Attach the app handle (called once from Tauri's setup hook).
    pub fn attach_app(&self, handle: tauri::AppHandle) {
        let _ = self.app.set(handle);
    }

    /// Tell the UI a cooldown is in effect (it counts down locally from there).
    fn emit_cooldown(&self, secs: u64) {
        use tauri::Emitter;
        if let Some(app) = self.app.get() {
            let _ = app.emit("rate-limit-cooldown", secs);
        }
    }

    /// Shared HTTP client (used by the metrics module for ReccoBeats calls).
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Remaining rate-limit cooldown in whole seconds (rounded up), or 0 if not limited.
    pub fn cooldown_secs(&self) -> u64 {
        let guard = lock_recover(&self.rate_limited_until);
        match *guard {
            Some(until) => secs_until(until, Instant::now()),
            None => 0,
        }
    }

    fn set_cooldown(&self, secs: u64) {
        *lock_recover(&self.rate_limited_until) = Some(Instant::now() + Duration::from_secs(secs));
        self.emit_cooldown(secs);
    }

    /// Drop the cached access token so the next `ensure_token` re-mints from the refresh
    /// token. Used when Spotify answers 401 despite a locally-unexpired token (revoked or
    /// invalidated server-side).
    pub(crate) async fn invalidate_token(&self) {
        self.token.lock().await.take();
    }

    /// Reserve the next request slot (enforces MIN_REQUEST_INTERVAL between calls) and return
    /// how long the caller should sleep before sending. The lock is released before sleeping.
    fn reserve_slot(&self) -> Duration {
        let mut last = lock_recover(&self.last_request);
        let now = Instant::now();
        let earliest = *last + MIN_REQUEST_INTERVAL;
        let wait = earliest.saturating_duration_since(now);
        *last = if wait.is_zero() { now } else { earliest };
        wait
    }
}

/// Whole seconds remaining until `until`, rounded up so a sub-second remainder still shows as
/// ≥1 while genuinely blocked (never 0), and 0 once elapsed. Rounding up is `ceil`, not a flat
/// `+1`: a wait landing exactly on a second boundary must report that second, not one more.
fn secs_until(until: Instant, now: Instant) -> u64 {
    if until > now {
        (until - now).as_secs_f64().ceil() as u64
    } else {
        0
    }
}

fn retry_after_secs(resp: &reqwest::Response) -> Option<u64> {
    resp.headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// A wait in the units a person would use.
///
/// Spotify's daily quota comes back as a `Retry-After` of about 86,400, and "Wait 86255s" is
/// a number nobody can act on — said as "about 24 hours" it reads as "come back tomorrow",
/// which is the actual advice.
fn human_wait(secs: u64) -> String {
    match secs {
        0..=90 => format!("{secs} seconds"),
        91..=5400 => format!("about {} minutes", secs.div_ceil(60)),
        _ => format!("about {} hours", secs.div_ceil(3600)),
    }
}

fn rate_limit_msg(secs: u64) -> String {
    if secs > 0 {
        format!(
            "Spotify is rate-limiting this account (HTTP 429). Try again in {}.",
            human_wait(secs)
        )
    } else {
        "Spotify is rate-limiting this account (HTTP 429).".to_string()
    }
}

/// A Spotify failure in words someone can act on.
///
/// The body is an envelope that repeats the status and adds, at best, a phrase meant for
/// whoever runs the service: one real run ended on `no healthy upstream`, which is Spotify's
/// gateway saying it had no backend to route to. Printing that at a user tells them nothing
/// about what to do, and every 5xx has the same answer anyway.
pub(crate) fn plain_failure(status: reqwest::StatusCode, body: &str) -> String {
    let reason = failure_reason(status, body);
    if status.is_server_error() {
        return format!("{reason} Nothing was changed — try again in a few minutes.");
    }
    reason
}

/// What went wrong, with no claim about what it left behind.
///
/// Split out because that claim is not always true. The batched push cannot make it: a batch
/// past the first means Spotify already holds part of what was sent, and it says so itself.
pub(crate) fn failure_reason(status: reqwest::StatusCode, body: &str) -> String {
    if status.is_server_error() {
        return format!("Spotify's API is having trouble right now (HTTP {status}).");
    }
    #[derive(Deserialize)]
    struct Envelope {
        error: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        message: String,
    }
    match serde_json::from_str::<Envelope>(body) {
        Ok(e) => format!("Spotify answered {status}: {}", e.error.message.trim()),
        Err(_) => format!("Spotify answered {status}: {}", body.trim()),
    }
}

/// Rate-limit preflight shared by every Spotify call: if we're in a cooldown longer than we'd
/// auto-wait, fail fast (issuing the request would only extend it); wait out a short cooldown;
/// then pace to MIN_REQUEST_INTERVAL so a burst doesn't trip the rolling window. Returns Err only
/// when we refuse up front. Extracted so reads, writes, and the player poll can't drift apart.
pub(crate) async fn rate_limit_preflight(state: &AppState) -> Result<(), String> {
    let cooldown = state.cooldown_secs();
    if cooldown > AUTO_RETRY_CAP_SECS {
        state.emit_cooldown(cooldown); // re-sync a UI whose local countdown drifted
        return Err(rate_limit_msg(cooldown));
    }
    if cooldown > 0 {
        tokio::time::sleep(Duration::from_secs(cooldown)).await;
    }
    let wait = state.reserve_slot();
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
    Ok(())
}

pub(crate) struct CachedToken {
    pub(crate) value: String,
    pub(crate) expires_at: Instant,
}

#[derive(Serialize)]
pub struct Profile {
    pub id: String,
    pub display_name: Option<String>,
    /// Set when the second, streaming-only authorization didn't complete. The login itself
    /// succeeded and every non-playback feature works; the built-in player does not, because
    /// the webview is given no token at all rather than the full-scope one (see
    /// `auth::ensure_streaming_token`). Reconnecting retries the grant.
    pub streaming_error: Option<String>,
}

#[derive(Serialize)]
pub struct PlaylistSummary {
    pub spotify_id: String,
    pub name: String,
    pub track_count: usize,
    /// The written file name, or `None` if the playlist was skipped.
    pub file: Option<String>,
    /// Set when the playlist could not be pulled (e.g. Spotify-restricted).
    pub error: Option<String>,
}

// Spotify API response shapes (only the fields we use)

#[derive(Deserialize)]
pub(crate) struct ProfileResp {
    pub(crate) id: String,
    pub(crate) display_name: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Paging<T> {
    // For playlists the user neither owns nor collaborates on, the new /items endpoint
    // omits contents entirely — default to empty rather than failing to deserialize.
    #[serde(default = "Vec::new")]
    pub(crate) items: Vec<T>,
    #[serde(default)]
    pub(crate) next: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ImageObj {
    pub(crate) url: String,
}

// Spotify returns `"images": null` (an explicit null, not an omitted field) for
// playlists without a custom cover. `#[serde(default)]` only fills a *missing*
// field, so a present-but-null value would otherwise fail the whole response with
// "error decoding response body". Treat null the same as absent.
pub(crate) fn null_default<'de, D, T>(de: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(de)?.unwrap_or_default())
}

#[derive(Deserialize)]
pub(crate) struct PlaylistObj {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) snapshot_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(crate) images: Vec<ImageObj>,
    #[serde(default)]
    pub(crate) tracks: TracksRef,
}

// The `/me/playlists` listing includes a track total without the track contents — handy
// for showing a count before the (more expensive) per-playlist track fetch.
#[derive(Deserialize, Default)]
pub(crate) struct TracksRef {
    #[serde(default)]
    pub(crate) total: usize,
}

#[derive(Deserialize)]
pub(crate) struct PlaylistTrackObj {
    pub(crate) added_at: Option<String>,
    pub(crate) added_by: Option<AddedBy>,
    // Spotify's playlist-track object names this `item` (their February 2026 API change
    // renamed it from `track`, so older examples and SDKs will show the old name).
    pub(crate) item: Option<TrackObj>,
}

#[derive(Deserialize)]
pub(crate) struct AddedBy {
    pub(crate) id: String,
}

#[derive(Deserialize)]
pub(crate) struct TrackObj {
    pub(crate) uri: String,
    pub(crate) name: String,
    pub(crate) artists: Vec<ArtistObj>,
    pub(crate) external_ids: Option<ExternalIds>,
    #[serde(default)]
    pub(crate) album: Option<AlbumObj>,
    #[serde(default)]
    pub(crate) duration_ms: Option<u64>,
    // Only present when the request supplies a `market`. `false` = greyed out / unplayable.
    #[serde(default)]
    pub(crate) is_playable: Option<bool>,
    // With `market` set, Spotify "relinks" a track to a market-playable equivalent, replacing
    // the top-level uri. `linked_from` carries the original the playlist actually references —
    // we keep that as the canonical id so diffs and pushes stay stable.
    #[serde(default)]
    pub(crate) linked_from: Option<LinkedFrom>,
}

#[derive(Deserialize)]
pub(crate) struct LinkedFrom {
    pub(crate) uri: String,
}

#[derive(Deserialize)]
pub(crate) struct ArtistObj {
    pub(crate) name: String,
}

#[derive(Deserialize)]
pub(crate) struct AlbumObj {
    pub(crate) name: String,
}

#[derive(Deserialize)]
pub(crate) struct PlaylistMeta {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) snapshot_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(crate) images: Vec<ImageObj>,
}

#[derive(Deserialize)]
pub(crate) struct ExternalIds {
    pub(crate) isrc: Option<String>,
}

pub(crate) fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

// Shared fetch helpers
//
// All three mint their own bearer token via `ensure_token` (cached, so this is cheap) and
// share the same 401 recovery: a 401 despite a locally-unexpired token means Spotify
// invalidated it server-side, so drop the cache and re-mint once from the refresh token.
// That also covers a token that expires mid-flow (e.g. a bulk pull outliving the ~1h TTL).

// Ceiling on pages followed per paginated listing — insurance against a malformed
// self-referencing `next` link looping forever. Far above any real library: 200 pages is
// 20k tracks in one playlist, or 10k playlists.
const MAX_PAGES: usize = 200;

pub(crate) fn pagination_guard(pages: &mut usize) -> Result<(), String> {
    *pages += 1;
    if *pages > MAX_PAGES {
        return Err(format!(
            "Spotify pagination did not terminate after {MAX_PAGES} pages — aborting."
        ));
    }
    Ok(())
}

/// GET a JSON resource. On a non-2xx response, include Spotify's response body in the error
/// so failures like 403/404 are diagnosable.
/// The path a request went to, for an error someone has to act on.
///
/// Path only, and deliberately. Spotify answers some refusals with nothing but `{"error":
/// {"status":403,"message":"Forbidden"}}`, which on its own doesn't say which call was
/// refused — and the thing that narrows it is the endpoint, not the query, which on a batch
/// read is fifty ids long and on a search is whatever the user typed.
fn endpoint(url: &str) -> &str {
    let rest = url.split_once("//").map_or(url, |(_, r)| r);
    let path = rest.find('/').map_or("/", |i| &rest[i..]);
    path.split_once('?').map_or(path, |(p, _)| p)
}

/// Read JSON, treating a 404 as `None` rather than a failure.
///
/// The distinction earns its place now that catalog reads happen one item at a time: an id
/// that was in the catalogue yesterday can be gone today, and a caller walking a list of
/// them has to tell "that one isn't there" from "the call failed".
pub(crate) async fn get_json_opt<T: serde::de::DeserializeOwned>(
    state: &AppState,
    client_id: &str,
    url: &str,
) -> Result<Option<T>, String> {
    let mut refreshed_auth = false;
    for attempt in 0..MAX_ATTEMPTS {
        rate_limit_preflight(state).await?;

        let token = ensure_token(state, client_id).await?;
        let resp = state
            .http
            .get(url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(err)?;
        let status = resp.status();

        if status.as_u16() == 401 && !refreshed_auth {
            refreshed_auth = true;
            state.invalidate_token().await;
            continue;
        }
        if status.as_u16() == 429 {
            let secs = retry_after_secs(&resp).unwrap_or(RETRY_AFTER_FALLBACK_SECS);
            state.set_cooldown(secs);
            // Auto-recover from short blips; surface longer cooldowns to the user.
            if secs <= AUTO_RETRY_CAP_SECS && attempt + 1 < MAX_ATTEMPTS {
                tokio::time::sleep(Duration::from_secs(secs)).await;
                continue;
            }
            return Err(rate_limit_msg(secs));
        }
        // Spotify's end, not this request, and the reported one cleared on its own in a
        // few seconds. Asking again is what the user would do with the error anyway, so do
        // it for them. Reads only: this request changed nothing, so repeating it cannot
        // land twice.
        if status.is_server_error() && attempt + 1 < MAX_ATTEMPTS {
            tokio::time::sleep(SERVER_ERROR_BACKOFF * (attempt + 1)).await;
            continue;
        }
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            // A 5xx is Spotify's gateway, not this request: the body carries an operator's
            // phrase and the endpoint is beside the point, because every 5xx has the same
            // answer. Everything else keeps the endpoint named, which is how a 403 from one
            // of the endpoints withdrawn in February is told apart from a scope problem.
            if status.is_server_error() {
                return Err(plain_failure(status, &body));
            }
            return Err(format!(
                "HTTP {status} from {}: {}",
                endpoint(url),
                body.trim()
            ));
        }
        return resp.json::<T>().await.map(Some).map_err(err);
    }
    Err(rate_limit_msg(state.cooldown_secs()))
}

/// Read JSON where the thing asked for is expected to exist.
pub(crate) async fn get_json<T: serde::de::DeserializeOwned>(
    state: &AppState,
    client_id: &str,
    url: &str,
) -> Result<T, String> {
    get_json_opt(state, client_id, url)
        .await?
        .ok_or_else(|| format!("HTTP 404 Not Found from {}", endpoint(url)))
}

/// Send a (typically mutating) request and return the raw (status, body). `rb` must NOT
/// carry auth — the bearer token is attached here so a 401 can be retried once with a
/// freshly-minted token (safe even for mutations: a 401 was rejected before being applied).
///
/// Writes follow the same rate-limit rules as reads (get_json): fail fast during a long
/// cooldown, pace requests, and record Retry-After when a 429 comes back — otherwise a
/// 429 on a push/unfollow would neither start the UI countdown nor stop follow-up calls.
/// Deliberately does NOT auto-retry on 429: re-sending a mutation blindly could double-apply it.
pub(crate) async fn send_capture(
    state: &AppState,
    client_id: &str,
    rb: reqwest::RequestBuilder,
) -> Result<(reqwest::StatusCode, String), String> {
    rate_limit_preflight(state).await?;
    let token = ensure_token(state, client_id).await?;
    let retry_rb = rb.try_clone(); // None only for streaming bodies, which we never use
    let mut resp = rb.bearer_auth(&token).send().await.map_err(err)?;
    if resp.status().as_u16() == 401 {
        if let Some(rb2) = retry_rb {
            state.invalidate_token().await;
            let token = ensure_token(state, client_id).await?;
            resp = rb2.bearer_auth(&token).send().await.map_err(err)?;
        }
    }
    let status = resp.status();
    if status.as_u16() == 429 {
        let secs = retry_after_secs(&resp).unwrap_or(RETRY_AFTER_FALLBACK_SECS);
        state.set_cooldown(secs);
        return Err(rate_limit_msg(secs));
    }
    let body = resp.text().await.unwrap_or_default();
    Ok((status, body))
}

/// GET a resource and return the raw (status, body), auto-recovering from a *short* 429 by
/// waiting out the Retry-After and retrying — like `get_json`, but keeping the raw body so the
/// caller can handle a non-JSON answer (e.g. a 204 no-content). Used by the player poll, which
/// fires every few seconds: without this, the first 429 in a rate-limit window would flap a hard
/// error onto the playback bar instead of quietly backing off. Safe to retry because it's a GET.
pub(crate) async fn capture_get_retry(
    state: &AppState,
    client_id: &str,
    url: &str,
) -> Result<(reqwest::StatusCode, String), String> {
    let mut refreshed_auth = false;
    for attempt in 0..MAX_ATTEMPTS {
        rate_limit_preflight(state).await?;
        let token = ensure_token(state, client_id).await?;
        let resp = state
            .http
            .get(url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(err)?;
        let status = resp.status();
        if status.as_u16() == 401 && !refreshed_auth {
            refreshed_auth = true;
            state.invalidate_token().await;
            continue;
        }
        if status.as_u16() == 429 {
            let secs = retry_after_secs(&resp).unwrap_or(RETRY_AFTER_FALLBACK_SECS);
            state.set_cooldown(secs);
            if secs <= AUTO_RETRY_CAP_SECS && attempt + 1 < MAX_ATTEMPTS {
                tokio::time::sleep(Duration::from_secs(secs)).await;
                continue;
            }
            return Err(rate_limit_msg(secs));
        }
        // Spotify's end, not this request, and the reported one cleared on its own in a
        // few seconds. Asking again is what the user would do with the error anyway, so do
        // it for them. Reads only: this request changed nothing, so repeating it cannot
        // land twice.
        if status.is_server_error() && attempt + 1 < MAX_ATTEMPTS {
            tokio::time::sleep(SERVER_ERROR_BACKOFF * (attempt + 1)).await;
            continue;
        }
        let body = resp.text().await.unwrap_or_default();
        return Ok((status, body));
    }
    Err(rate_limit_msg(state.cooldown_secs()))
}

// Pre-flight: does this app actually have playlist WRITE access?
//
// Spotify's docs don't settle whether a Development-Mode app may mutate playlists or
// whether that requires Extended Quota Mode, so the only reliable answer is to try it.
// This probe creates a throwaway playlist, adds then removes a track, and unfollows it —
// touching no existing playlist — and reports the HTTP result of each step.

#[derive(Serialize)]
pub struct ProbeStep {
    pub step: String,
    pub ok: bool,
    pub detail: String,
}

fn step(name: &str, status: reqwest::StatusCode, body: &str) -> ProbeStep {
    let ok = status.is_success();
    let detail = if ok {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {}", body.trim())
    };
    ProbeStep {
        step: name.to_string(),
        ok,
        detail,
    }
}

pub async fn probe_write(state: &AppState, client_id: String) -> Result<Vec<ProbeStep>, String> {
    // A long-lived public track used only as a transient add/remove target.
    const TEST_TRACK: &str = "spotify:track:4cOdK2wGLETKBW3PvgPWqT";

    let me: ProfileResp = get_json(state, &client_id, &format!("{API}/me")).await?;

    let mut steps = Vec::new();

    // 0. Show the scopes Spotify actually granted — a missing playlist-modify-* would be a
    //    fixable cause (re-consent), as opposed to a platform-level Dev-Mode block.
    let scope = state.granted_scope.lock().await.clone().unwrap_or_default();
    let has_modify = scope.contains("playlist-modify");
    steps.push(ProbeStep {
        step: "Granted scopes".to_string(),
        ok: has_modify,
        detail: if scope.is_empty() {
            "(unknown — reconnect to refresh)".to_string()
        } else {
            scope
        },
    });

    // 1. Modify an EXISTING playlist you own: add a track, then remove it (reversible).
    //    This is the endpoint that actually matters and is independent of create.
    let list: serde_json::Value =
        get_json(state, &client_id, &format!("{API}/me/playlists?limit=50")).await?;
    let owned = list["items"].as_array().and_then(|items| {
        items
            .iter()
            .find(|p| p["owner"]["id"].as_str() == Some(me.id.as_str()))
            .and_then(|p| {
                let id = p["id"].as_str()?.to_string();
                let name = p["name"].as_str().unwrap_or("playlist").to_string();
                Some((id, name))
            })
    });

    if let Some((pid, pname)) = owned {
        let items = format!("{}/items", playlist_url(&pid)?);
        let add_body = serde_json::json!({ "uris": [TEST_TRACK] });
        let (st, body) =
            send_capture(state, &client_id, state.http.post(&items).json(&add_body)).await?;
        steps.push(step(&format!("Add a track to \"{pname}\""), st, &body));

        // Only attempt removal if the add actually landed, to avoid leaving a stray track.
        if st.is_success() {
            let del_body = serde_json::json!({ "items": [ { "uri": TEST_TRACK } ] });
            let (st, body) =
                send_capture(state, &client_id, state.http.delete(&items).json(&del_body)).await?;
            steps.push(step(
                &format!("Remove that track from \"{pname}\""),
                st,
                &body,
            ));
        }
    } else {
        steps.push(ProbeStep {
            step: "Add a track to an existing playlist".to_string(),
            ok: false,
            detail: "No playlist you own was found to test on".to_string(),
        });
    }

    // 2. Create a brand-new playlist. Creation goes through POST /me/playlists; the older
    //    POST /users/{id}/playlists is deprecated and answers 403.
    let create_body = serde_json::json!({
        "name": "Setlist write test — safe to delete",
        "public": false,
        "description": "Created by Setlist to check write access. Safe to delete."
    });
    let (st, body) = send_capture(
        state,
        &client_id,
        state
            .http
            .post(format!("{API}/me/playlists"))
            .json(&create_body),
    )
    .await?;
    steps.push(step("Create a new playlist", st, &body));

    // Clean up the throwaway playlist if creation succeeded.
    if st.is_success() {
        if let Some(pid) = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("id").and_then(|i| i.as_str()).map(str::to_string))
        {
            let (st, body) = send_capture(
                state,
                &client_id,
                state
                    .http
                    .delete(format!("{}/followers", playlist_url(&pid)?)),
            )
            .await?;
            steps.push(step("Clean up the new playlist", st, &body));
        }
    }

    Ok(steps)
}

#[derive(Serialize)]
pub struct SearchResult {
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub isrc: Option<String>,
    pub album: Option<String>,
    pub duration_ms: Option<u64>,
}

/// A near-identical, playable stand-in for an unavailable track. `source` is "library" (found
/// in another of the user's playlists) or "spotify" (found via search); `playlist` names the
/// source playlist when it came from the library.
#[derive(Serialize)]
pub struct ReplacementSuggestion {
    pub source: String,
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub isrc: Option<String>,
    pub album: Option<String>,
    pub duration_ms: Option<u64>,
    pub playlist: Option<String>,
}

/// Outcome of unfollowing the archived playlists: how many succeeded, and a per-playlist
/// note for each one Spotify refused (instead of silently dropping failures).
#[derive(Serialize)]
pub struct UnfollowReport {
    pub done: usize,
    pub failed: Vec<String>,
}

/// Unfollow every archived playlist from Spotify (removes them from the library;
/// you remain the owner so Setlist can still read/edit them).
pub async fn unfollow_archived(
    state: &AppState,
    client_id: String,
    data_dir: PathBuf,
) -> Result<UnfollowReport, String> {
    let mut report = UnfollowReport {
        done: 0,
        failed: Vec::new(),
    };
    for file in load_archived(&data_dir) {
        let Ok(pf) = read_local(&data_dir, &file) else {
            continue;
        };
        // Locally-created, never-pushed playlists have no Spotify id — nothing to unfollow
        // (an empty id would produce a malformed /playlists//followers request).
        if pf.spotify_id.is_empty() {
            continue;
        }
        // A malformed id is one playlist's problem, not the batch's: report it alongside the
        // HTTP failures below and keep unfollowing the rest.
        let url = match playlist_url(&pf.spotify_id) {
            Ok(u) => format!("{u}/followers"),
            Err(e) => {
                report.failed.push(format!("\"{}\" ({e})", pf.name));
                continue;
            }
        };
        let result = send_capture(state, &client_id, state.http.delete(url)).await;
        match result {
            Ok((st, _)) if st.is_success() => report.done += 1,
            Ok((st, body)) => {
                report
                    .failed
                    .push(format!("\"{}\" (HTTP {st}: {})", pf.name, body.trim()))
            }
            // A transport error (offline, rate limit) mid-loop must not discard the report —
            // the playlists already unfollowed stay counted, and the rest are listed as
            // failed rather than silently skipped. Rate-limit failures short-circuit in the
            // preflight, so continuing doesn't hammer Spotify.
            Err(e) => report.failed.push(format!("\"{}\" ({e})", pf.name)),
        }
    }
    Ok(report)
}

pub async fn follow_playlist(
    state: &AppState,
    client_id: String,
    data_dir: PathBuf,
    file: String,
) -> Result<(), String> {
    let pf = read_local(&data_dir, &file)?;
    if pf.spotify_id.is_empty() {
        return Err("This playlist isn't on Spotify yet — push it first.".into());
    }
    let (st, b) = send_capture(
        state,
        &client_id,
        state
            .http
            .put(format!("{}/followers", playlist_url(&pf.spotify_id)?))
            .json(&serde_json::json!({ "public": false })),
    )
    .await?;
    if !st.is_success() {
        return Err(format!("Re-follow failed. {}", plain_failure(st, &b)));
    }
    Ok(())
}

/// Delete a playlist: unfollow it on Spotify (removes it from your library — the closest
/// Spotify has to delete, since you stay the owner) and remove all local traces of it.
pub async fn delete_playlist(
    state: &AppState,
    client_id: String,
    data_dir: PathBuf,
    staging_dir: PathBuf,
    file: String,
) -> Result<(), String> {
    let pf = read_local(&data_dir, &file)?;
    // A locally-created playlist that was never pushed has an empty spotify_id; there's
    // nothing to unfollow on Spotify, so skip the API call and just drop the local copy.
    if !pf.spotify_id.is_empty() {
        let (st, b) = send_capture(
            state,
            &client_id,
            state
                .http
                .delete(format!("{}/followers", playlist_url(&pf.spotify_id)?)),
        )
        .await?;
        if !st.is_success() {
            return Err(format!(
                "Delete (unfollow) failed. {}",
                plain_failure(st, &b)
            ));
        }
    }

    if let Ok(path) = playlist_path(&data_dir, &file) {
        if path.exists() {
            std::fs::remove_file(path).map_err(err)?;
        }
    }
    clear_staged(&staging_dir, &file)?;
    set_archived(&data_dir, &file, false)?;
    set_pinned(&data_dir, &file, false)?;
    Ok(())
}

/// An album a search turned up, as something to expand rather than something to play.
#[derive(Serialize)]
pub struct AlbumResult {
    /// Bare album id, for `album_tracks` — not a uri: an album is never added as one thing.
    pub id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub total_tracks: usize,
    /// Just the year out of the release date, which is what tells two pressings apart.
    pub year: Option<String>,
}

/// What one search answers with: tracks to add individually, and albums to expand into
/// tracks.
///
/// Artists used to be here too, as something to expand into a top-ten sampler. Spotify
/// removed `GET /artists/{id}/top-tracks` for development-mode apps in February 2026 and
/// named no replacement, so there is nothing an artist result could be clicked for.
#[derive(Serialize)]
pub struct CatalogSearch {
    pub tracks: Vec<SearchResult>,
    pub albums: Vec<AlbumResult>,
}

/// Search the catalog for tracks and albums at once.
///
/// One request for both: `limit` applies per type, so this costs exactly what searching for
/// tracks alone used to. Adding an album a song at a time was the thing worth fixing, and
/// paying two requests to fix it would have traded one chore for a rate-limit cooldown.
pub async fn search_catalog(
    state: &AppState,
    client_id: String,
    query: String,
) -> Result<CatalogSearch, String> {
    if query.trim().is_empty() {
        return Ok(CatalogSearch {
            tracks: Vec::new(),
            albums: Vec::new(),
        });
    }
    // Spotify caps the search `limit` at 10 — asking for 20 answers 400.
    let url = format!(
        "{API}/search?type=track,album&limit=10&q={}",
        urlencoding::encode(query.trim())
    );

    #[derive(Deserialize)]
    struct AlbumSearchObj {
        id: String,
        name: String,
        #[serde(default)]
        artists: Vec<ArtistObj>,
        #[serde(default)]
        total_tracks: usize,
        #[serde(default)]
        release_date: Option<String>,
    }

    // Each key is absent unless its type was asked for, and Spotify has been known to answer
    // a multi-type search with one of them missing — so a missing album list means "none",
    // not a failed search for the tracks that did come back.
    #[derive(Deserialize)]
    struct CatalogResp {
        #[serde(default)]
        tracks: Option<Paging<TrackObj>>,
        #[serde(default)]
        albums: Option<Paging<AlbumSearchObj>>,
    }

    let resp: CatalogResp = get_json(state, &client_id, &url).await?;
    Ok(CatalogSearch {
        tracks: resp
            .tracks
            .map(|p| p.items)
            .unwrap_or_default()
            .into_iter()
            .map(|t| SearchResult {
                id: t.uri,
                title: t.name,
                artists: t.artists.into_iter().map(|a| a.name).collect(),
                isrc: t.external_ids.and_then(|e| e.isrc),
                album: t.album.map(|a| a.name),
                duration_ms: t.duration_ms,
            })
            .collect(),
        albums: resp
            .albums
            .map(|p| p.items)
            .unwrap_or_default()
            .into_iter()
            .map(|a| AlbumResult {
                id: a.id,
                name: a.name,
                artists: a.artists.into_iter().map(|x| x.name).collect(),
                total_tracks: a.total_tracks,
                year: a.release_date.and_then(|d| year_of(&d)),
            })
            .collect(),
    })
}

/// The year out of a Spotify release date, which is `YYYY`, `YYYY-MM` or `YYYY-MM-DD`
/// depending on how precisely the release is known. `None` for anything else, so a blank or
/// malformed date shows no year rather than a misleading fragment of one.
fn year_of(release_date: &str) -> Option<String> {
    let year: String = release_date.chars().take(4).collect();
    (year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit())).then_some(year)
}

/// Read one catalog track, or `None` if Spotify has no such track.
///
/// One request per track, which is not a choice. Spotify removed `GET /tracks` — the read
/// that took fifty ids at once — for development-mode apps in its February 2026 changes,
/// effective 9 March 2026 for apps that already existed, and the migration guide names this
/// endpoint, one request per track, as the replacement. Setlist cannot leave development
/// mode: since May 2025 Spotify has only accepted quota-extension applications from
/// organisations, against a 250,000 monthly-user bar.
///
/// So treat a list of ids as expensive. `MIN_REQUEST_INTERVAL` paces these at 150ms, which
/// is six and a half a second and makes any caller holding thousands of ids a long-running
/// job that has to be resumable rather than a loop.
pub(crate) async fn track_by_id(
    state: &AppState,
    client_id: &str,
    id: &str,
) -> Result<Option<TrackEntry>, String> {
    // `market=from_token` so `is_playable` comes back, matching what a pull records.
    let url = format!("{}?market=from_token", catalog_url("tracks", id)?);
    Ok(get_json_opt::<TrackObj>(state, client_id, &url)
        .await?
        .map(entry_from))
}

/// Every track on an album, in album order, as playlist entries.
///
/// Two requests rather than one: an album's own track listing returns Spotify's *simplified*
/// track object, which carries no `external_ids`, so every ISRC would come back null — and
/// the ISRC is what both duplicate checks key on. The listing supplies the ids and their
/// order; a batch read of those ids supplies the tracks themselves.
pub async fn album_tracks(
    state: &AppState,
    client_id: String,
    album_id: String,
) -> Result<Vec<TrackEntry>, String> {
    #[derive(Deserialize)]
    struct SimpleTrackObj {
        #[serde(default)]
        id: Option<String>,
    }

    let mut ids: Vec<String> = Vec::new();
    let mut url = format!(
        "{}/tracks?limit=50&market=from_token",
        catalog_url("albums", &album_id)?
    );
    let mut pages = 0;
    loop {
        pagination_guard(&mut pages)?;
        let page: Paging<SimpleTrackObj> = get_json(state, &client_id, &url).await?;
        ids.extend(page.items.into_iter().filter_map(|t| t.id));
        match page.next {
            Some(next) => url = next,
            None => break,
        }
    }

    // Two steps, and the second is now a request per track. The album's own listing returns
    // Spotify's *simplified* track object, which carries no `external_ids`, so every ISRC
    // would come back null — and the ISRC is what both duplicate checks key on. An album is
    // a few dozen tracks, so a few dozen requests at 150ms apart is a pause, not a problem.
    let mut out = Vec::with_capacity(ids.len());
    for id in &ids {
        if let Some(entry) = track_by_id(state, &client_id, id).await? {
            out.push(entry);
        }
    }
    Ok(out)
}

/// A Spotify track object as a playlist entry.
///
/// `added_at` / `added_by` stay unset: Spotify stamps those when the push actually adds the
/// track, so filling them in here would date the addition to whenever Setlist happened to
/// read the track.
///
/// When `market` relinked the track to a local equivalent, the id kept is `linked_from` —
/// the one the catalog (and therefore every other playlist file) references. Storing the
/// relinked uri instead would make the next pull read as though the track had been swapped.
pub(crate) fn entry_from(t: TrackObj) -> TrackEntry {
    TrackEntry {
        id: t.linked_from.map(|l| l.uri).unwrap_or(t.uri),
        isrc: t.external_ids.and_then(|e| e.isrc),
        title: t.name,
        artists: t.artists.into_iter().map(|a| a.name).collect(),
        added_at: None,
        added_by: None,
        duration_ms: t.duration_ms,
        is_playable: t.is_playable,
    }
}

/// Read one track from the catalog as a playlist entry.
///
/// This exists so "add the song that's playing" produces the same entry a pull would. The
/// webview's player state knows the title, artists and duration but not the ISRC, and the
/// ISRC is what the duplicate checks key on — a track added without one is invisible to them
/// until the next pull refills it.
pub async fn track_entry(
    state: &AppState,
    client_id: String,
    track_id: String,
) -> Result<TrackEntry, String> {
    // Either form in. Every caller of this holds a *uri* — the log records one, the player
    // reports one — while the catalog path needs the bare id, and `is_spotify_id` rejects
    // the colons rather than quietly truncating. Two call sites, and only one of them
    // remembered to strip it, so the "+" on a history row answered `"spotify:track:…" is
    // not a Spotify id` from the day it was written. Normalising here is what stops the
    // third call site getting it wrong too.
    let id = crate::track_id::bare_track_id(&track_id);
    track_by_id(state, &client_id, id)
        .await?
        .ok_or_else(|| format!("Spotify has no track {id}."))
}

// Drop-in replacement search for unavailable (greyed-out) tracks

/// Normalize text for loose comparison: lowercase, alphanumerics only, single-spaced.
fn norm_text(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if c.is_whitespace() && !out.ends_with(' ') && !out.is_empty() {
            out.push(' ');
        }
    }
    out.trim_end().to_string()
}

/// The "base" song title: text before a " - " suffix or a trailing "(…)" — these usually carry
/// remaster/version decoration, so dropping them lets "Song" match "Song - 2011 Remaster".
fn base_title(s: &str) -> String {
    let mut t = s;
    if let Some(i) = t.find(" - ") {
        t = &t[..i];
    }
    if let Some(i) = t.find(" (") {
        t = &t[..i];
    }
    norm_text(t)
}

/// Whether `cand` is a near-identical drop-in for the original: same base title, an overlapping
/// artist, and (when both durations are known) within 3 seconds.
fn near_identical(
    o_title: &str,
    o_artists: &[String],
    o_dur: Option<u64>,
    c_title: &str,
    c_artists: &[String],
    c_dur: Option<u64>,
) -> bool {
    if base_title(o_title) != base_title(c_title) {
        return false;
    }
    let oset: std::collections::HashSet<String> = o_artists.iter().map(|a| norm_text(a)).collect();
    if !c_artists.iter().any(|a| oset.contains(&norm_text(a))) {
        return false;
    }
    match (o_dur, c_dur) {
        (Some(a), Some(b)) => (a as i64 - b as i64).abs() <= 3000,
        _ => true,
    }
}

/// Scan the local library for a playable track that's a near-identical stand-in for `track`
/// (a different, still-available release of the same song). Prefers a same-ISRC match, then the
/// closest duration. No network.
fn library_replacement(data_dir: &Path, track: &TrackEntry) -> Option<ReplacementSuggestion> {
    let dir = data_dir.join("playlists");
    let entries = std::fs::read_dir(&dir).ok()?;
    let mut best: Option<(i64, ReplacementSuggestion)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(pf) = read_playlist_cached(&path) else {
            continue;
        };
        for cand in &pf.tracks {
            if cand.id == track.id || cand.id.starts_with("spotify:local:") {
                continue;
            }
            if cand.is_playable == Some(false) {
                continue;
            }
            let same_isrc = track.isrc.is_some() && track.isrc == cand.isrc;
            if !(same_isrc
                || near_identical(
                    &track.title,
                    &track.artists,
                    track.duration_ms,
                    &cand.title,
                    &cand.artists,
                    cand.duration_ms,
                ))
            {
                continue;
            }
            let delta = match (track.duration_ms, cand.duration_ms) {
                (Some(a), Some(b)) => (a as i64 - b as i64).abs(),
                _ => 5000,
            };
            let score = if same_isrc { delta - 100_000 } else { delta };
            if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) {
                best = Some((
                    score,
                    ReplacementSuggestion {
                        source: "library".into(),
                        id: cand.id.clone(),
                        title: cand.title.clone(),
                        artists: cand.artists.clone(),
                        isrc: cand.isrc.clone(),
                        album: None,
                        duration_ms: cand.duration_ms,
                        playlist: Some(pf.name.clone()),
                    },
                ));
            }
        }
    }
    best.map(|(_, s)| s)
}

/// Find a near-identical, playable replacement for an unavailable track: first from the user's
/// own library (no network), then via a market-scoped Spotify search.
pub async fn suggest_replacement(
    state: &AppState,
    client_id: String,
    data_dir: PathBuf,
    track: TrackEntry,
) -> Result<Option<ReplacementSuggestion>, String> {
    if let Some(s) = library_replacement(&data_dir, &track) {
        return Ok(Some(s));
    }

    let primary = track.artists.first().cloned().unwrap_or_default();
    let query = format!("{} {}", track.title, primary);
    // `market=from_token` keeps results to what's playable for this user (so a suggestion can't
    // itself be greyed out) and reports `is_playable`.
    let url = format!(
        "{API}/search?type=track&limit=10&market=from_token&q={}",
        urlencoding::encode(query.trim())
    );

    #[derive(Deserialize)]
    struct SearchResp {
        tracks: Paging<TrackObj>,
    }

    let resp: SearchResp = get_json(state, &client_id, &url).await?;
    let mut best: Option<(i64, ReplacementSuggestion)> = None;
    for t in resp.tracks.items {
        let id = t
            .linked_from
            .as_ref()
            .map(|l| l.uri.clone())
            .unwrap_or_else(|| t.uri.clone());
        if id == track.id || t.is_playable == Some(false) {
            continue;
        }
        let artists: Vec<String> = t.artists.iter().map(|a| a.name.clone()).collect();
        let isrc = t.external_ids.as_ref().and_then(|e| e.isrc.clone());
        let same_isrc = track.isrc.is_some() && track.isrc == isrc;
        if !(same_isrc
            || near_identical(
                &track.title,
                &track.artists,
                track.duration_ms,
                &t.name,
                &artists,
                t.duration_ms,
            ))
        {
            continue;
        }
        let delta = match (track.duration_ms, t.duration_ms) {
            (Some(a), Some(b)) => (a as i64 - b as i64).abs(),
            _ => 5000,
        };
        let score = if same_isrc { delta - 100_000 } else { delta };
        if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) {
            best = Some((
                score,
                ReplacementSuggestion {
                    source: "spotify".into(),
                    id,
                    title: t.name.clone(),
                    artists,
                    isrc,
                    album: t.album.as_ref().map(|a| a.name.clone()),
                    duration_ms: t.duration_ms,
                    playlist: None,
                },
            ));
        }
    }
    Ok(best.map(|(_, s)| s))
}

// Bulk ISRC lookup by way of a scratch playlist

/// The name the scratch playlist is created under.
///
/// Fixed rather than unique so that a run interrupted before it could tidy up leaves exactly
/// one of these behind, and the next run finds and reuses it instead of accumulating them.
pub(crate) const SCRATCH_PLAYLIST: &str = "Setlist — temporary, safe to delete";

/// Find the scratch playlist, or make one.
///
/// Private, and named so a human who stumbles on it in their Spotify client knows what it is
/// and that it can go.
pub(crate) async fn scratch_playlist(state: &AppState, client_id: &str) -> Result<String, String> {
    let mut url = format!("{API}/me/playlists?limit=50");
    let mut pages = 0;
    loop {
        pagination_guard(&mut pages)?;
        // `PlaylistObj`, matching what a pull reads this same endpoint as.
        let page: Paging<PlaylistObj> = get_json(state, client_id, &url).await?;
        if let Some(found) = page.items.iter().find(|p| p.name == SCRATCH_PLAYLIST) {
            return Ok(found.id.clone());
        }
        match page.next {
            Some(next) => url = next,
            None => break,
        }
    }

    let (st, body) = send_capture(
        state,
        client_id,
        state
            .http
            .post(format!("{API}/me/playlists"))
            .json(&serde_json::json!({
                "name": SCRATCH_PLAYLIST,
                "description": "Setlist uses this to look up track codes in bulk. Deleting it is safe.",
                "public": false,
            })),
    )
    .await?;
    if !st.is_success() {
        return Err(format!(
            "Couldn't create the lookup playlist. {}",
            plain_failure(st, &body)
        ));
    }
    let created: PlaylistMeta = serde_json::from_str(&body).map_err(err)?;
    Ok(created.id)
}

/// Stop following the scratch playlist, which is how Spotify deletes one.
pub(crate) async fn drop_scratch_playlist(
    state: &AppState,
    client_id: &str,
    pid: &str,
) -> Result<(), String> {
    let (st, body) = send_capture(
        state,
        client_id,
        state
            .http
            .delete(format!("{}/followers", playlist_url(pid)?)),
    )
    .await?;
    if st.is_success() {
        return Ok(());
    }
    Err(format!(
        "Couldn't remove the lookup playlist. {} It is called {SCRATCH_PLAYLIST:?} in your Spotify account and can be deleted by hand.",
        plain_failure(st, &body)
    ))
}

/// Read the ISRC, artists and length of every track `ids` names, 100 ids per write and 50 per
/// read instead of one request per track.
///
/// Why this exists: Spotify removed the batch track read for development-mode apps in
/// February 2026, leaving one request per track against a daily quota that one real run put
/// somewhere near 600. A decade of listening is twelve thousand releases, which at that rate
/// is three weeks. Writing the ids into a playlist and reading the playlist back costs about
/// thirty requests per thousand, because the playlist endpoints kept their batch sizes.
///
/// The answers come back positionally. Adds preserve the order of the `uris` array, so entry
/// *i* of the playlist answers for id *i* — which matters because a read may hand back a
/// relinked release instead of the one asked for, and `linked_from`, which used to say so,
/// went in the same February change. Position survives relinking; a uri comparison would not.
///
/// It is therefore only sound while the playlist holds exactly what was put in it, and that
/// is checked rather than assumed: a short read means the positions have shifted and the
/// whole round is discarded. A wrong ISRC is worse than a missing one — it would file a play
/// under another recording for good.
///
/// Returns one slot per id, `None` where Spotify had nothing to say about it at all.
pub(crate) async fn codes_via_playlist(
    state: &AppState,
    client_id: &str,
    pid: &str,
    ids: &[String],
) -> Result<Vec<Option<TrackEntry>>, String> {
    for id in ids {
        if !is_spotify_id(id) {
            return Err(format!("{id:?} is not a Spotify id."));
        }
    }
    let items = format!("{}/items", playlist_url(pid)?);
    let uris: Vec<String> = ids.iter().map(|id| format!("spotify:track:{id}")).collect();

    // The first write is a PUT, which replaces whatever the previous round left behind; the
    // rest append. The same shape as a push, for the same reason.
    for (i, chunk) in uris.chunks(100).enumerate() {
        let rb = if i == 0 {
            state.http.put(&items)
        } else {
            state.http.post(&items)
        };
        let (st, body) = send_capture(
            state,
            client_id,
            rb.json(&serde_json::json!({ "uris": chunk })),
        )
        .await?;
        if !st.is_success() {
            return Err(format!(
                "Couldn't send a batch of ids for lookup. {}",
                plain_failure(st, &body)
            ));
        }
    }

    // No `market`: it is what asks Spotify to relink, and nothing here needs `is_playable`.
    let mut url = format!("{items}?limit=50");
    let mut out: Vec<Option<TrackEntry>> = Vec::with_capacity(ids.len());
    let mut pages = 0;
    loop {
        pagination_guard(&mut pages)?;
        let page: Paging<PlaylistTrackObj> = get_json(state, client_id, &url).await?;
        out.extend(page.items.into_iter().map(|e| e.item.map(entry_from)));
        match page.next {
            Some(next) => url = next,
            None => break,
        }
    }

    if out.len() != ids.len() {
        return Err(format!(
            "Staged {} ids for lookup and read {} back, so which answer belongs to which id is no longer known. Nothing was recorded for this batch.",
            ids.len(),
            out.len()
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The premise `playlist_url` exists for: a raw id in the path is not inert. If this ever
    /// fails, the request client stopped normalizing and the doc comment needs revisiting —
    /// the validator itself should stay either way.
    #[test]
    fn an_unchecked_id_can_move_the_request_off_the_playlists_endpoint() {
        let forged =
            reqwest::Url::parse(&format!("{API}/playlists/../me/player/pause/items")).unwrap();
        assert_eq!(forged.path(), "/v1/me/player/pause/items");

        // And a `?` in the id eats the query the caller appended after it.
        let swallowed =
            reqwest::Url::parse(&format!("{API}/playlists/x?a=1?fields=snapshot_id")).unwrap();
        assert_eq!(swallowed.query(), Some("a=1?fields=snapshot_id"));
    }

    #[test]
    fn playlist_url_only_accepts_a_base_62_id() {
        // The shape Spotify actually issues: 22 base-62 characters.
        assert_eq!(
            playlist_url("37i9dQZF1DXcBWIGoYBM5M").unwrap(),
            "https://api.spotify.com/v1/playlists/37i9dQZF1DXcBWIGoYBM5M"
        );

        // Each of these would rewrite the request rather than name a playlist. `..` is the
        // dangerous one: `url` resolves it, so the path below would leave /playlists/
        // entirely and hit the player with whatever verb the caller chose.
        for bad in [
            "",
            "../me/player/pause",
            "abc/followers",
            "abc?fields=x",
            "abc#frag",
            "abc%2f",
            "spotify:playlist:abc",
            "abc def",
        ] {
            assert!(playlist_url(bad).is_err(), "should have rejected {bad:?}");
        }

        // Well-formed but absurd is still rejected, so the message can safely quote it.
        assert!(playlist_url(&"a".repeat(MAX_ID_LEN + 1)).is_err());
        assert!(playlist_url(&"a".repeat(MAX_ID_LEN)).is_ok());
    }

    #[test]
    fn catalog_url_checks_its_id_as_closely_as_a_playlist_id() {
        assert_eq!(
            catalog_url("tracks", "4cOdK2wGLETKBW3PvgPWqT").unwrap(),
            "https://api.spotify.com/v1/tracks/4cOdK2wGLETKBW3PvgPWqT"
        );
        assert_eq!(
            catalog_url("albums", "1234567890abcdefABCDEF").unwrap(),
            "https://api.spotify.com/v1/albums/1234567890abcdefABCDEF"
        );

        // These ids come from the webview rather than the data folder, which makes them no
        // more trustworthy — the same escapes have to be refused here.
        for bad in [
            "",
            "../me/player/pause",
            "abc/tracks",
            "abc?market=x",
            "abc#frag",
            "abc%2f",
            "spotify:track:abc",
            "abc def",
            &"a".repeat(MAX_ID_LEN + 1),
        ] {
            assert!(
                catalog_url("tracks", bad).is_err(),
                "should have rejected {bad:?}"
            );
        }
    }

    /// The real one, from a run that hit it: Spotify's gateway answering with a phrase
    /// meant for whoever operates the service. It tells a user nothing, and the answer to
    /// every 5xx is the same, so none of it should reach them.
    #[test]
    fn a_server_error_says_it_is_spotifys_end_and_keeps_the_operators_phrase_out_of_it() {
        let msg = plain_failure(
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
            r#"{ "error": { "status": 503, "message": "no healthy upstream" } }"#,
        );
        assert!(!msg.contains("no healthy upstream"), "got: {msg}");
        assert!(
            msg.contains("503"),
            "the status is still worth naming: {msg}"
        );
        assert!(msg.contains("try again"), "got: {msg}");
    }

    /// The split itself. plain_failure ends by saying nothing was changed; failure_reason
    /// does not, because the batched push has already changed something by the time it can
    /// fail and makes its own account of how much.
    #[test]
    fn only_the_reassuring_half_claims_nothing_was_changed() {
        let body = r#"{ "error": { "status": 503, "message": "no healthy upstream" } }"#;
        let reason = failure_reason(reqwest::StatusCode::SERVICE_UNAVAILABLE, body);
        let full = plain_failure(reqwest::StatusCode::SERVICE_UNAVAILABLE, body);

        assert!(!reason.contains("Nothing was changed"), "got: {reason}");
        assert!(full.contains("Nothing was changed"), "got: {full}");
        // The diagnosis is the same sentence either way — one source for it, not two.
        assert!(
            full.starts_with(&reason),
            "{full} should open with {reason}"
        );
    }

    /// The other half: anything that is not a 5xx is about this request, so Spotify's own
    /// sentence is the useful part and is kept.
    #[test]
    fn a_client_error_keeps_what_spotify_said_about_it() {
        let msg = plain_failure(
            reqwest::StatusCode::FORBIDDEN,
            r#"{ "error": { "status": 403, "message": "Insufficient client scope" } }"#,
        );
        assert!(msg.contains("Insufficient client scope"), "got: {msg}");
        assert!(msg.contains("403"), "got: {msg}");
    }

    /// A body that is not the envelope at all — an HTML error page from something in front
    /// of the API, say — still has to come out as one line rather than panicking or
    /// swallowing itself.
    #[test]
    fn a_body_that_is_not_the_envelope_is_passed_through_as_it_stands() {
        let msg = plain_failure(reqwest::StatusCode::BAD_GATEWAY, "<html>nope</html>");
        assert!(msg.contains("502"), "got: {msg}");
        assert!(
            !msg.contains("<html>"),
            "a 5xx drops the body either way: {msg}"
        );

        let msg = plain_failure(reqwest::StatusCode::BAD_REQUEST, "plain words");
        assert!(msg.contains("plain words"), "got: {msg}");
    }

    #[test]
    fn a_failure_names_the_endpoint_it_came_from_and_not_the_query() {
        assert_eq!(
            endpoint("https://api.spotify.com/v1/tracks?market=from_token&ids=a,b,c"),
            "/v1/tracks"
        );
        assert_eq!(
            endpoint("https://api.spotify.com/v1/me/player"),
            "/v1/me/player"
        );
        // Paging urls come back from Spotify rather than being built here, so they are the
        // ones most likely to arrive in a shape this did not expect.
        assert_eq!(
            endpoint("https://api.spotify.com/v1/playlists/abc/tracks?offset=100&limit=50"),
            "/v1/playlists/abc/tracks"
        );
        assert_eq!(endpoint("https://api.spotify.com"), "/");
        assert_eq!(endpoint("not a url at all"), "/");
    }

    /// A local file has no catalog entry, and `bareId` on the frontend leaves its whole
    /// `spotify:local:…` uri intact — so one arriving here is refused by the id check rather
    /// than turning into a request for a track that cannot exist.
    #[test]
    fn a_local_file_uri_is_not_a_catalog_id() {
        assert!(catalog_url("tracks", "spotify:local:::Some+Song:210").is_err());
    }

    #[test]
    fn a_fetched_track_becomes_an_entry_spotify_would_recognize() {
        let raw = serde_json::json!({
            "uri": "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
            "name": "Bohemian Rhapsody",
            "artists": [{ "name": "Queen" }],
            "external_ids": { "isrc": "GBUM71029604" },
            "album": { "name": "A Night at the Opera" },
            "duration_ms": 354_320,
            "is_playable": true
        });
        let entry = entry_from(serde_json::from_value(raw).unwrap());

        assert_eq!(entry.id, "spotify:track:4cOdK2wGLETKBW3PvgPWqT");
        assert_eq!(entry.title, "Bohemian Rhapsody");
        assert_eq!(entry.artists, vec!["Queen".to_string()]);
        // The ISRC is the point of reading the track at all: it is what the duplicate checks
        // key on, and the webview's player state has no idea what it is.
        assert_eq!(entry.isrc.as_deref(), Some("GBUM71029604"));
        assert_eq!(entry.duration_ms, Some(354_320));
        assert_eq!(entry.is_playable, Some(true));
        // Spotify stamps these on the push; claiming a time here would date the addition to
        // whenever the track happened to be read.
        assert!(entry.added_at.is_none());
        assert!(entry.added_by.is_none());
    }

    #[test]
    fn a_release_year_is_read_from_every_precision_spotify_uses() {
        // Spotify's `release_date` is one of these three, by how precisely the date is known.
        assert_eq!(year_of("1975-11-21").as_deref(), Some("1975"));
        assert_eq!(year_of("1975-11").as_deref(), Some("1975"));
        assert_eq!(year_of("1975").as_deref(), Some("1975"));

        // Anything else shows no year, rather than a fragment of one that reads like a year.
        for bad in ["", "197", "19x5", "unknown", "-1975"] {
            assert!(
                year_of(bad).is_none(),
                "should not have read a year from {bad:?}"
            );
        }
    }

    #[test]
    fn a_relinked_track_is_stored_under_the_id_the_playlists_reference() {
        let raw = serde_json::json!({
            // What `market=from_token` hands back: the uri playable in this market…
            "uri": "spotify:track:LOCALMARKETVERSION01",
            "name": "Song",
            "artists": [{ "name": "A" }],
            // …and the original it was substituted for, which is what playlist files hold.
            "linked_from": { "uri": "spotify:track:4cOdK2wGLETKBW3PvgPWqT" }
        });
        let entry = entry_from(serde_json::from_value(raw).unwrap());

        assert_eq!(entry.id, "spotify:track:4cOdK2wGLETKBW3PvgPWqT");
        // Nothing was supplied for these, and absent must not read as a value.
        assert!(entry.isrc.is_none());
        assert!(entry.duration_ms.is_none());
        assert!(entry.is_playable.is_none());
    }

    #[test]
    fn secs_until_ceils_and_never_reports_zero_while_blocked() {
        let now = Instant::now();
        // A whole-second boundary reports exactly that second, not one more.
        assert_eq!(secs_until(now + Duration::from_secs(2), now), 2);
        // ~1.5s left rounds up to 2s.
        assert_eq!(secs_until(now + Duration::from_millis(1500), now), 2);
        // A sub-second remainder still shows as 1s — never 0 while genuinely blocked.
        assert_eq!(secs_until(now + Duration::from_millis(1), now), 1);
        // At/after the deadline, 0.
        assert_eq!(secs_until(now, now), 0);
        assert_eq!(secs_until(now - Duration::from_secs(1), now), 0);
    }

    #[test]
    fn a_poisoned_lock_does_not_spread() {
        // A panic while holding one of these locks used to be permanent: every later `unwrap()`
        // inherited it, so a single unlucky thread could kill the rate limiter or the playlist
        // cache for the rest of the session. The guarded values are plain scalars and a
        // (mtime, size)-keyed cache — nothing a panic can leave half-written — so the second
        // reader should see the value, not the panic.
        let m = std::sync::Mutex::new(41);
        let poisoner = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let mut g = m.lock().unwrap();
                    *g += 1;
                    panic!("thread died mid-critical-section");
                })
                .join()
        });
        assert!(poisoner.is_err(), "the helper thread was supposed to panic");
        assert!(m.is_poisoned(), "and to leave the lock poisoned");

        // The write it managed before dying is visible, and the lock still works.
        assert_eq!(*lock_recover(&m), 42);
        *lock_recover(&m) = 7;
        assert_eq!(*lock_recover(&m), 7);
    }
}
