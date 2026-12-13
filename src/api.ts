import { invoke } from "@tauri-apps/api/core";

export interface AppConfig {
  client_id: string;
  data_dir: string;
}

/** The mirror of `AuthStatus` in `lib.rs`. */
export interface AuthStatus {
  connected: boolean;
  /** Unix *seconds* of the authorization, or null if it predates Setlist recording it. */
  authorizedAt: number | null;
}

export interface Profile {
  id: string;
  display_name: string | null;
  /** Set when the streaming-only grant didn't complete: the login worked, but there is no
   *  playback token and the built-in player stays dead until you reconnect. Never falls back
   *  to the app's full-scope token — the webview is only ever given a streaming-scoped one. */
  streaming_error: string | null;
}

export interface PlaylistSummary {
  spotify_id: string;
  name: string;
  track_count: number;
  file: string | null;
  error: string | null;
}

export interface ProbeStep {
  step: string;
  ok: boolean;
  detail: string;
}

export interface TrackEntry {
  id: string;
  isrc: string | null;
  title: string;
  artists: string[];
  added_at: string | null;
  added_by: string | null;
  duration_ms: number | null;
  // false = greyed out / unplayable on Spotify; null on playlists pulled before this existed.
  is_playable?: boolean | null;
}

export interface PlaylistFile {
  spotify_id: string;
  name: string;
  description: string;
  snapshot_id: string;
  last_synced: string;
  cover_url: string | null;
  tracks: TrackEntry[];
}

export interface StagedEdit {
  name: string | null;
  description: string | null;
  tracks: TrackEntry[];
}

export interface NamedPlaylist {
  file: string;
  name: string;
  tracks: TrackEntry[];
}

export interface LocalPlaylist {
  file: string;
  name: string;
  spotify_id: string;
  track_count: number;
  snapshot_id: string;
  modified: boolean;
  archived: boolean;
  pinned: boolean;
}

export interface SearchResult {
  id: string;
  title: string;
  artists: string[];
  isrc: string | null;
  album: string | null;
  duration_ms: number | null;
}

/** An album to expand into tracks — `id` is a bare album id, not a uri. */
export interface AlbumResult {
  id: string;
  name: string;
  artists: string[];
  total_tracks: number;
  year: string | null;
}

/** One search, two kinds of answer: songs to add, and albums to expand. */
export interface CatalogSearch {
  tracks: SearchResult[];
  albums: AlbumResult[];
}

export interface ReplacementSuggestion {
  source: "library" | "spotify";
  id: string;
  title: string;
  artists: string[];
  isrc: string | null;
  album: string | null;
  duration_ms: number | null;
  playlist: string | null; // source playlist name when source === "library"
}

export interface LocalTrackHit {
  file: string;
  playlist: string;
  id: string;
  title: string;
  artists: string[];
}

export interface Features {
  acousticness: number;
  danceability: number;
  energy: number;
  instrumentalness: number;
  liveness: number;
  loudness: number;
  speechiness: number;
  tempo: number;
  valence: number;
  key: number;
  mode: number;
}

export interface TrackLite {
  id: string;
  title: string;
  artists: string[];
}

export interface SyncStatus {
  remote_changed: boolean;
  baseline_snapshot: string;
  remote_snapshot: string;
  remote_added: TrackLite[];
  remote_removed: TrackLite[];
}

export type PushStrategy = "safe" | "merge" | "overwrite";

export interface UnfollowReport {
  done: number;
  failed: string[]; // per-playlist failure notes, e.g. "Name (HTTP 403: …)"
}

// Which logger template files were written into the data repo (paths relative to its root).
export interface ScaffoldReport {
  created: string[];
  updated: string[];
}

// One changed path in the data repo, with a human summary of what changed.
export interface FileChange {
  path: string;
  kind: "added" | "modified" | "deleted";
  summary: string;
}

// Snapshot of the data repo's git state for the Version-history panel.
export interface RepoStatus {
  branch: string;
  has_remote: boolean;
  has_upstream: boolean;
  ahead: number; // local commits not yet on the remote
  behind: number; // remote commits we don't have; the app can't merge, so this is a warning
  /** Whether the fetch feeding `behind` reached the remote. False makes `behind: 0` mean
   *  "nothing known to be missing" rather than "up to date". */
  remote_checked: boolean;
  clean: boolean;
  identity_ok: boolean; // git user.name + user.email are set
  changes: FileChange[];
}

export interface PushOutcome {
  pushed: boolean;
  message: string;
}

export interface PullOutcome {
  /**
   * `up_to_date` and `refused` both leave the repo untouched, and neither is a failure —
   * only `refused` is something to act on. See `PullStatus` in git.rs.
   */
  status: "pulled" | "up_to_date" | "refused";
  message: string;
}

/** One play, as the log recorded it. Carries its own title and artists because the whole
 *  point of the log view is the plays whose track no playlist holds any more. */
export interface Play {
  track_id: string;
  played_at: string;
  /** Present once the fill has run. Enough to stage this song without asking Spotify. */
  isrc: string | null;
  title: string;
  artists: string[];
  /** Logged by the poller, and filled in for older plays by the fill. Null until one of
   *  them has reached this release. */
  duration_ms: number | null;
  /** False when no active playlist holds this track. Archived ones don't count. */
  in_library: boolean;
}

/** One local calendar day of the log. Days with nothing on them are present — a day off is
 *  signal, and dropping it would silently compress the timeline. */
export interface DayBucket {
  iso: string; // local YYYY-MM-DD
  dow: number; // 0 = Monday
  hours: number[]; // 24 counts, by local hour
  total: number;
}

/** What the tab needs before it shows anything. Carries the chart buckets rather than the
 *  plays: a decade of listening is tens of thousands of rows, and the charts only ever
 *  wanted counts. */
export interface HistorySummary {
  has_file: boolean; // false when history/plays.jsonl doesn't exist yet
  tracked_since: string | null;
  total_plays: number;
  outside_count: number;
  days: DayBucket[];
}

export interface HistoryPage {
  /** Every row that matched, not just the ones returned. */
  total_matches: number;
  rows: Play[]; // newest first
}

export interface TopTrack {
  id: string; // a raw uri, playable
  isrc: string | null; // see Play.isrc
  title: string;
  artists: string[];
  duration_ms: number | null; // see Play.duration_ms
  count: number;
  in_library: boolean;
}

/** What merging a Spotify extended streaming history export into the log would do, or did. */
export interface ImportReport {
  files: number;
  records: number;
  skipped_not_track: number; // podcast episodes and records with no track uri
  skipped_short: number; // streams too short for Spotify to count as a play
  /**
   * Of those, how many the log already holds — the test for that threshold. A short stream
   * the poller logged is one `recently-played` returned, so anything above zero means the
   * filter is dropping plays the tab already counts.
   */
  short_already_logged: number;
  /**
   * Short streams by five-second bucket (0-5s … 25-30s): those the log holds, and those it
   * does not but which fall inside the span it covers. Where the real floor is — above it a
   * bucket should be mostly logged, below it barely at all.
   */
  short_logged_by_5s: number[];
  short_unlogged_in_span_by_5s: number[];
  skipped_unparsable: number;
  duplicates: number; // already in the log
  new_plays: number;
  /**
   * New plays falling inside the range the log already covers.
   *
   * Expected to be substantial, and on its own it says nothing: the range is the span
   * between the log's first and last play, not the hours the poller actually sampled, and
   * GitHub grants it a few runs a day. Plays in the gaps are genuinely missing. What says
   * the two sources agree is `duplicates`.
   */
  new_inside_covered_range: number;
  /**
   * New plays landing within two minutes of a logged play of the same song without matching
   * it exactly. Large means the two sources timestamp the same stream differently.
   */
  near_duplicates: number;
  earliest: string | null;
  latest: string | null;
  applied: boolean;
}

/**
 * What filling the log's missing ISRCs did.
 *
 * The codes are what let a play match a playlist holding a different release of the same
 * recording, and what stops one song ranking as two rows with its plays divided. Imported
 * plays never have one, because the export has no such field.
 */
export interface CodeReport {
  plays: number;
  already_coded: number;
  unaskable: number; // local files, which have no catalog id to ask about
  from_log: number; // releases the log could code from its own lines, costing no request
  from_library: number; // releases a playlist file already held the code for. Also free
  looked_up: number; // releases Spotify had to be asked about
  resolved: number;
  /**
   * Asked about, no code returned — a release pulled from the catalogue, or one Spotify
   * holds no ISRC for. Asked about again on a later run: the log is the only record of
   * progress and has nowhere to note "asked, nothing there".
   */
  unresolved: number;
  remaining: number; // still to ask about when the pass stopped
  plays_updated: number;
  /** Why it stopped early (usually Spotify's quota), or null if it got through the list. */
  stopped: string | null;
}

/** Where a running fill has got to. Pushed on the "history-codes-progress" event. */
export interface CodeProgress {
  done: number;
  total: number;
  resolved: number;
  /** Since the first request, for estimating what's left from the rate actually managed. */
  elapsed_ms: number;
}

// Aggregated plays for one track (id is the raw uri; re-key with bareId to join playlists).
export interface PlayStat {
  id: string;
  count: number;
  last_played: string; // ISO-8601
}

export interface HistoryReport {
  has_file: boolean; // false when history/plays.jsonl doesn't exist yet
  tracked_since: string | null; // earliest logged play — the start of the tracking window
  total_plays: number;
  stats: PlayStat[];
}

export interface DeviceInfo {
  id: string;
  name: string;
  kind: string; // "Computer", "Smartphone", "Speaker", …
  is_active: boolean;
}

export interface RemotePlayback {
  device_id: string;
  device_name: string;
  paused: boolean;
  position: number;
  duration: number;
  track_name: string;
  uri: string;
  artists: string[];
  cover: string | null;
  context_uri: string | null; // e.g. "spotify:playlist:…" when playing from a playlist
  linked_from_uri: string | null; // original uri when Spotify relinked to a market equivalent
}

export type PlayerAction = "pause" | "resume" | "next" | "previous" | "seek";

export interface PushResult {
  status: "applied" | "conflict";
  /** The file the playlist lives in now — a pushed rename renames the file to match. */
  file: string;
  playlist: PlaylistFile | null;
  conflict: SyncStatus | null;
  /** Non-fatal note after a successful push (e.g. Spotify ignored a description clear). */
  warning: string | null;
}

/** A playlist and the file it lives in. Re-pulling can move it: a rename on Spotify renames
 *  the local file to match. */
export interface PlaylistAt {
  file: string;
  playlist: PlaylistFile;
}

export const api = {
  getConfig: () => invoke<AppConfig>("get_config"),
  setConfig: (clientId: string, dataDir: string) =>
    invoke<void>("set_config", { clientId, dataDir }),
  // Native folder picker (resolves to null if the user cancels). The title is the only
  // thing distinguishing the data folder from an unzipped Spotify export, so it's required.
  pickFolder: (title: string) => invoke<string | null>("pick_folder", { title }),
  // Show a folder in the system file explorer.
  openFolder: (path: string) => invoke<void>("open_folder", { path }),
  redirectUri: () => invoke<string>("redirect_uri"),
  // Both halves of "what state is the connection in": whether a refresh token exists, and
  // when it was authorized. Spotify expires one six months after authorization and will not
  // say when that was, so `authorizedAt` is what Setlist wrote down. Null for a login made
  // before it started recording that.
  authStatus: () => invoke<AuthStatus>("auth_status"),
  // One-time, minimal-scope refresh token for the GitHub Actions history poller. Confidential
  // Authenticated with the client secret so the token doesn't rotate; the secret isn't persisted.
  mintHistoryToken: (clientSecret: string) =>
    invoke<string>("mint_history_token", { clientSecret }),
  // Write the listening-history logger (workflow + script) into the configured data repo.
  scaffoldHistoryLogger: () => invoke<ScaffoldReport>("scaffold_history_logger"),
  // Data-repo version control.
  gitRepoStatus: () => invoke<RepoStatus>("git_repo_status"),
  gitSuggestMessage: () => invoke<string>("git_suggest_message"),
  gitCommit: (message: string) => invoke<RepoStatus>("git_commit", { message }),
  gitPush: () => invoke<PushOutcome>("git_push"),
  gitPull: () => invoke<PullOutcome>("git_pull"),
  // The whole play log, newest first, for the History tab.
  historySummary: () => invoke<HistorySummary>("history_summary"),
  // `from`/`to` are inclusive local days (YYYY-MM-DD); "" leaves that side unbounded.
  historyPage: (
    filter: string,
    outsideOnly: boolean,
    from: string,
    to: string,
    offset: number,
    limit: number
  ) => invoke<HistoryPage>("history_page", { filter, outsideOnly, from, to, offset, limit }),
  historyTop: (from: string, to: string, outsideOnly: boolean, limit: number) =>
    invoke<TopTrack[]>("history_top", { from, to, outsideOnly, limit }),
  // Merge a Spotify extended streaming history export into the log. `apply` false is a dry
  // run that writes nothing — always the first call, since the report is what says whether
  // the import's rules match this export.
  historyImport: (exportDir: string, apply: boolean) =>
    invoke<ImportReport>("history_import", { exportDir, apply }),
  // Fill in the ISRCs the log is missing, asking Spotify only for the ones the log can't
  // answer from its own lines. Rewrites plays.jsonl, so the data repo wants committing
  // first. One request per track and thousands of them, so this runs for tens of minutes
  // and reports progress on "history-codes-progress"; it writes as it goes and a second
  // run continues from wherever the first stopped.
  historyFillCodes: () => invoke<CodeReport>("history_fill_codes"),
  // Per-track listening stats from the data repo's plays.jsonl (stale-track view).
  historyStats: () => invoke<HistoryReport>("history_stats"),
  // Open an allowlisted external page (GitHub / Spotify dashboard) in the browser.
  openExternal: (url: string) => invoke<void>("open_external", { url }),
  rateLimitStatus: () => invoke<number>("rate_limit_status"),
  login: () => invoke<Profile>("spotify_login"),
  logout: () => invoke<void>("spotify_logout"),
  probeWrite: () => invoke<ProbeStep[]>("probe_write"),
  pullPlaylists: () => invoke<PlaylistSummary[]>("pull_playlists"),
  listRemotePlaylists: () => invoke<PlaylistSummary[]>("list_remote_playlists"),
  pullPlaylist: (spotifyId: string) =>
    invoke<PlaylistSummary>("pull_playlist", { spotifyId }),

  listLocalPlaylists: () => invoke<LocalPlaylist[]>("list_local_playlists"),
  readPlaylist: (file: string) => invoke<PlaylistFile>("read_playlist", { file }),
  stagePlaylist: (
    file: string,
    name: string | null,
    description: string | null,
    tracks: TrackEntry[]
  ) => invoke<void>("stage_playlist", { file, name, description, tracks }),
  getStaged: (file: string) => invoke<StagedEdit | null>("get_staged", { file }),
  readAllPlaylists: () => invoke<NamedPlaylist[]>("read_all_playlists"),
  clearStaged: (file: string) => invoke<void>("clear_staged", { file }),
  // Curation and view state kept in the data folder — see prefs.ts.
  getGoals: () => invoke<Record<string, unknown>>("get_goals"),
  setGoals: (goals: unknown) => invoke<void>("set_goals", { goals }),
  getUiState: () => invoke<Record<string, unknown>>("get_ui_state"),
  setUiState: (state: unknown) => invoke<void>("set_ui_state", { state }),
  setArchived: (file: string, archived: boolean) =>
    invoke<void>("set_archived", { file, archived }),
  setPinned: (file: string, pinned: boolean) =>
    invoke<void>("set_pinned", { file, pinned }),
  createPlaylist: (name: string, description: string) =>
    invoke<LocalPlaylist>("create_playlist", { name, description }),
  deletePlaylist: (file: string) => invoke<void>("delete_playlist", { file }),
  unfollowArchived: () => invoke<UnfollowReport>("unfollow_archived"),
  followPlaylist: (file: string) => invoke<void>("follow_playlist", { file }),
  searchCatalog: (query: string) => invoke<CatalogSearch>("search_catalog", { query }),
  // Expand an album into its tracks, in album order. One Spotify request per track, so this
  // takes a few seconds for a long album — the album's own listing carries no ISRCs.
  albumTracks: (albumId: string) => invoke<TrackEntry[]>("album_tracks", { albumId }),
  /**
   * Read one catalog track as a playlist entry, by uri or bare id. Asks Spotify rather than
   * assembling the entry here, so an added track carries the ISRC the duplicate checks need
   * — the player's own state doesn't know it.
   */
  trackEntry: (trackId: string) => invoke<TrackEntry>("track_entry", { trackId }),
  suggestReplacement: (track: TrackEntry) =>
    invoke<ReplacementSuggestion | null>("suggest_replacement", { track }),
  searchLocalTracks: (query: string) =>
    invoke<LocalTrackHit[]>("search_local_tracks", { query }),
  // Files of the local playlists containing any of these track uris (bare-id matched).
  trackPlaylists: (trackIds: string[]) =>
    invoke<string[]>("track_playlists", { trackIds }),
  pushPlaylist: (
    file: string,
    name: string,
    description: string,
    tracks: TrackEntry[],
    strategy: PushStrategy
  ) => invoke<PushResult>("push_playlist", { file, name, description, tracks, strategy }),
  syncStatus: (file: string) => invoke<SyncStatus>("sync_status", { file }),
  refreshPlaylist: (file: string) => invoke<PlaylistAt>("refresh_playlist", { file }),
  trackFeatures: (tracks: TrackEntry[]) =>
    invoke<Record<string, Features>>("track_features", { tracks }),

  /**
   * The only Spotify token that ever crosses into the webview, and it carries the
   * streaming scopes alone — see `ensure_streaming_token` in src-tauri.
   */
  getStreamingToken: () => invoke<string>("get_streaming_token"),
  playerPlay: (
    deviceId: string,
    contextUri: string | null,
    offsetUri: string | null,
    uris: string[] | null
  ) => invoke<void>("player_play", { deviceId, contextUri, offsetUri, uris }),
  playerTransfer: (deviceId: string, play: boolean) =>
    invoke<void>("player_transfer", { deviceId, play }),
  playerDevices: () => invoke<DeviceInfo[]>("player_devices"),
  playerState: () => invoke<RemotePlayback | null>("player_state"),
  playerCommand: (action: PlayerAction, positionMs?: number) =>
    invoke<void>("player_command", { action, positionMs: positionMs ?? null }),
};
