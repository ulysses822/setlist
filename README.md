# Setlist

[![Latest release](https://img.shields.io/github/v/release/ulysses822/setlist)](https://github.com/ulysses822/setlist/releases/latest)
[![CI](https://github.com/ulysses822/setlist/actions/workflows/ci.yml/badge.svg)](https://github.com/ulysses822/setlist/actions/workflows/ci.yml)
[![Downloads](https://img.shields.io/github/downloads/ulysses822/setlist/total)](https://github.com/ulysses822/setlist/releases)
[![License: GPL-3.0-only](https://img.shields.io/github/license/ulysses822/setlist)](LICENSE)

A Windows desktop app that mirrors your Spotify playlists into pretty-printed JSON in a git
repo you own, gives you an editor over those files, and only writes to Spotify when you
explicitly send. Spotify reorders playlists on a mis-drag, greys tracks out without notice,
and keeps your play history to itself; keeping the playlists as files you can diff and revert
is the answer to all three.

![Setlist with a 194-track playlist open: the mood radar and the seven feature readings beside
it, the per-track metric columns below, the playlist sidebar with a track count against each
name, and the playback bar.](docs/screenshots/library.png)

**[Download the latest installer](https://github.com/ulysses822/setlist/releases/latest)** —
Windows only, and you bring your own Spotify Client ID. [Download](#download) covers both.

## What it does

**Editing.** Each playlist is a local file. Edits go to a draft, are saved to `staged/`, and
reach Spotify only on send. Before sending, an inline diff marks what was added, removed and
moved against the mirror. If Spotify's snapshot moved since your last refresh — another device,
a collaborator — Setlist says so on open and makes you pick safe, merge or overwrite rather
than clobbering it. Ctrl+Z steps back through edits; Revert drops the lot. Edits that cancel
out leave the playlist unmodified rather than showing phantom unsaved changes.

Songs go in by search, by whole album, from whatever is playing, or
by merging another playlist in; each skips what is already there. Sorting the editor by title,
duration or an audio feature can be applied to the playlist, staged and diffed like any other
edit.

![The same playlist showing its pending changes against Spotify: one song added, four being
removed with their rows struck through, one moved, and a count of all three above the
list.](docs/screenshots/changes.png)

**All songs** is the library as one list: every song once, however many playlists hold it, each
row naming them. Filter by title or artist, sort by title, length or how many playlists a song
is in, play anything from there, and click a row to open it in its playlist. Editing still
happens in the playlist; this view only reads.

**Cleanup.** A doctor pass finds exact duplicates and near-duplicates (the same recording under
different release ids), across playlists as well as within one, and proposes fixes you review.
Tracks that have gone unavailable are flagged with a playable replacement suggested from your
own library or from search. Playlists can be archived out of sight, optionally unfollowed on
Spotify while the file stays. A stale-track view reaches across the library: narrow to what you
have not played in six months, select a run with shift-click, and every affected playlist is
staged for review.

**Metrics.** Each playlist gets a radar of valence, energy, danceability, acousticness,
instrumentalness, liveness and speechiness, with per-track values in sortable columns. Outliers
are flagged either per metric or jointly across all eight dimensions, which catches odd
combinations no single metric shows. A mood goal per playlist flags the tracks that miss it.
Features come from ReccoBeats and are cached locally.

A similarity map plots every playlist against two features you choose, shaded by a third, which
is the quickest way to see which two of them are doing the same job. The axes are fitted once
and then held, so the map does not reshuffle itself every time you edit a playlist; Recalculate
re-fits them when you want it to.

**Playback.** Spotify Premium only: a persistent playback bar, play from any track, seek, skip,
volume, and a device picker that moves playback between Setlist, your phone and your speakers
mid-song. When music plays elsewhere the bar follows that session. The sidebar shows an
equalizer on the playlist you are playing from and a chip on every other playlist holding the
same song.

**Listening history.** A GitHub Actions workflow in your data repo appends recently-played
tracks to `history/plays.jsonl`, with the app closed and the machine off. The History tab reads
it back as a filterable log (marking plays no playlist holds any more) and as charts you drill
from all time into a year, a month and a week, alongside a weekday-by-hour grid. Every day-grained
chart shares one scale, so a quiet week still looks quiet next to its month. A song you keep
playing but never filed can go into a playlist from the row it played on, or from the
top-tracks list.

![The History tab drilled into one year: a bar per month, a weekday-by-hour grid shaded by how
much was played in each slot, and the year's most-played tracks, each with the number of plays
and a marker on the ones no playlist holds.](docs/screenshots/history.png)

The poller is best-effort, not a record. `recently-played` returns the last 50 tracks and
nothing older, and GitHub's scheduler grants a fraction of the runs a cron asks for — measured
on one real data repo, about 3.5 a day against 48 requested, median gap 6.9 hours. What fills
the gaps is Spotify's own **extended streaming history** export, which reaches back to the day
you made the account: request it from your account privacy settings and merge it in from the
History tab, dry run first.

After a merge, let it fill in the codes. The export carries no ISRC, and a Spotify id names a
*release* rather than a recording, so an imported play can end up under a different id from the
one your playlist holds. That shows up as a song you filed years ago sitting under "not in a
playlist". Setlist asks Spotify for the real code one track at a time, which takes a while on a
decade of listening, so it is resumable: leave it, come back, carry on.

Setlist is narrow on purpose. Playlist files outside Spotify, a review step before anything is
written, and no process between you and the API are what it has that the extension-based tools
do not; listening statistics, your own tags, rule-built playlists and Spotify's internal
audio-feature data are things they do better. [ROADMAP.md](ROADMAP.md) names them and says
which to use instead.

## Download

Installers are on the [Releases page](https://github.com/ulysses822/setlist/releases) — take
the `-setup.exe`. Windows only; see [Platform support](#platform-support).

The installer isn't code-signed, so SmartScreen will stop you with "Windows protected your PC"
— **More info → Run anyway**. If that's a dealbreaker, build it yourself below.

Two things the installer can't supply:

- **git, on your PATH.** The version-control panel drives the real `git` binary.
- **Your own Spotify app.** Create one at <https://developer.spotify.com/dashboard>, add
  `http://127.0.0.1:8888/callback` as a redirect URI, keep the Client ID. Setlist ships no
  credentials of its own, and your app runs in Development Mode, so only users you allowlist in
  the dashboard can authorize it — for a personal tool, that's you.

On first run, open the **Setup** tab: paste the Client ID, **Browse…** to a data folder (a
dedicated private git repo; Setup refuses one inside the app's own folders, since uninstalling
deletes those), then **Connect Spotify** and **Refresh**.

![The Setup tab: numbered steps for settings, connecting, pulling your playlists and checking
write access, with fields for the Spotify Client ID and the data folder and the redirect URI to
register.](docs/screenshots/setup.png)

Setup's **write-access check** is worth running once before you trust it with a real send. It
adds and removes a track on a playlist you own, then creates and deletes a test playlist.
Nothing is left behind.

## Build from source

You need Node.js 22.13+, 24 or 26+, Rust 1.88+ (<https://rustup.rs>), and the MSVC C++ build tools
(WebView2 ships with Windows 11). Details: <https://tauri.app/start/prerequisites/>.

Both floors are recorded where the tools check them — `engines` in `package.json` with
`engine-strict` in `.npmrc`, and `rust-version` in `src-tauri/Cargo.toml` — so a version that
won't work is refused at install rather than failing obscurely later. The odd Node range is the
intersection of what the toolchain requires: vitest 5 takes `^22.12 || ^24 || >=26` and eslint
10 takes `^20.19 || ^22.13 || >=24`, which between them rule out 20, 23 and 25.

```bash
npm install
npm run tauri dev
```

`npm run tauri build` produces `setlist.exe` plus the NSIS installer under
`src-tauri/target/release/`. You still need your own Spotify app and the Setup steps above.

### Running the checks

These are what CI runs on every push and pull request
([`.github/workflows/ci.yml`](.github/workflows/ci.yml)), so green locally means green there:

```bash
npm run build     # tsc (strict) + vite build
npm test          # test:web, then test:rust
npm run test:web  # vitest — the send diff, the cleanup linter, the feature maths
npm run test:rust # cargo test — sync/push planner, staging, renames, git
npm run lint      # lint:web, then lint:rust
npm run lint:web  # eslint
npm run lint:rust # cargo fmt --check, then clippy with warnings denied
```

The Rust half is Windows-only, so `npm test`, `npm run test:rust`, `npm run lint` and
`npm run lint:rust` won't build elsewhere. `npm run build`, `npm run test:web` and
`npm run lint:web` work anywhere.

Add a test with a behaviour change. The split follows where the logic lives: anything touching
Spotify, the keyring or git is Rust, the maths behind the editor is TypeScript.
[CONTRIBUTING.md](CONTRIBUTING.md) has the rest.

### The listening-history logger (optional)

The logger runs in **your data repo's** Actions, keeping play history and its CI secrets out of
the app's code repo. That also means the copy that runs is the one in your data repo: when a
release changes the logger, install it again from Setup and push, or the old one keeps running.
Open **Setup → Listening-history logger** and:

1. **Install logger** — writes `.github/workflows/poll-plays.yml` and `scripts/poll-plays.mjs`
   into your data folder. Commit and push them (the data repo must exist on GitHub with Actions
   enabled).
2. **Generate token** — mints a refresh token scoped to only `user-read-recently-played`,
   independent of the app's own login.
3. Add `SPOTIFY_CLIENT_ID`, `SPOTIFY_CLIENT_SECRET` and `SPOTIFY_REFRESH_TOKEN` as secrets on
   the data repo (Setup deep-links there). The client secret matters: refreshes authenticated
   with it don't rotate the token, so a run can't spend one and leave the next with a stale
   copy.

**Re-mint that token every six months.** Since June 2026 Spotify expires a refresh token six
months after you authorize it, measured from the authorization and not extended by use — so
polling every half hour keeps it no fresher than leaving it alone. When it goes, the workflow
starts failing with `400 invalid_grant` on every run, which GitHub will email you about but
nothing else will. Generate a new token, update `SPOTIFY_REFRESH_TOKEN`, and the poller picks
up where it left off; the plays missed in between come back from the streaming-history export.

Setlist's own login has the same six-month life, but that one announces itself — Setup says to
reconnect, and it starts saying so three weeks ahead.

From a terminal instead — including on macOS or Linux, where the app doesn't build but the data
repo's workflow runs fine — `node scripts/get-refresh-token.mjs <client_id>` mints the same
token. It prompts for the secret with input hidden rather than taking it as an argument, since
command lines land in shell history and are visible to other processes; set
`SPOTIFY_CLIENT_SECRET` in the environment if you're scripting it. `.env.example` shows how to
run `templates/poll-plays.mjs` locally.

## The data folder

The app repo holds only code. Everything personal lives in the folder you choose:

| Path (data repo) | What it is |
|------|------|
| `playlists/*.json` | Source of truth — one pretty-printed file per playlist (content only), named after the playlist and renamed with it |
| `archived.json`, `pinned.json`, `goals.json` | Curation state — archived/pinned lists and per-playlist mood goals |
| `history/plays.jsonl` | Append-only listening log |
| `staged/` | Saved-but-unsent edits, git-ignored |
| `cache/` | Rebuildable, git-ignored — audio features, `sync-meta.json` (per-playlist snapshot id, last-synced time, cover URL), `ui-state.json` (shown columns, outlier method, frozen similarity axes) |

Keep that repo **private**: playlists and play history are personal data. Your refresh token
never touches disk — it lives in the Windows Credential Manager — and the webview runs under a
strict CSP.

Because the folder is a git repo, Setlist commits it for you. The top-bar chip shows when
there's something to commit; open it to review every change (it writes the message: which songs
you added, removed or reordered in each playlist), then Commit and Push.

It stops there on purpose. Reading back through history, restoring an earlier version,
reverting a commit and resolving a merge are git's job and its own tools do them better than a
panel in here would. The chip tells you when the remote has moved so you know to go and pull;
it won't merge for you.

Editing the files by hand is fine — it's your repo, and plain JSON is the point. One rule, and
it only runs one way: don't hand-edit a playlist you're about to refresh or send. Setlist writes
a playlist file from its own copy without reading yours first, so your change would go silently.
Finish in the app, then edit. Reading is safe either way. Leave `staged/` and `cache/` alone.

Spotify rate-limits aggressively, so Setlist paces requests, honors cooldowns with a visible
countdown, and refreshes playlists individually by default. ReccoBeats doesn't cover every
release — very new, obscure or classical tracks may show no metrics; misses are rechecked
weekly.

## Uninstalling

The uninstaller offers one checkbox, *Delete settings and the saved Spotify login*. Ticked, it
removes three things:

| | |
|---|---|
| `%APPDATA%\com.setlist.app` | Your Client ID and the data-folder path |
| `%LOCALAPPDATA%\com.setlist.app` | The WebView2 profile — which holds only your light/dark choice |
| Windows Credential Manager | The Spotify refresh tokens |

Your data folder is never touched. Reinstall, point Setlist at the same folder, and it picks up
mid-edit. The only thing the checkbox costs you is your light/dark preference. That holds
because Setup won't let you put the data folder inside any of those three, or inside the install
directory — the only way an uninstall could reach it.

## Platform support

Windows only, and the build enforces it.

The refresh token's only home on disk is the OS credential manager, which Setlist reaches
through the `keyring` crate's `windows-native` backend. Compile for macOS or Linux without
enabling the matching backend and `keyring` won't complain — it substitutes an in-memory mock,
login looks like it worked, and the token is gone by the next restart. That's miserable to
diagnose from the outside, so `src-tauri/src/spotify/auth.rs` stops the build instead.

Porting is more than flipping that flag. You'd enable `apple-native` or `sync-secret-service`,
drop the guard, then re-test everything that assumes a particular desktop: the loopback OAuth
listener on `127.0.0.1:8888`, the `open` calls for the browser and file manager, and the `git`
subprocess behind the version-control panel. PRs welcome from someone who can run the result.

## Project layout

| Path | Role |
|------|------|
| `src/` | React + TypeScript UI (library, editor, metrics, player, history) |
| `src-tauri/src/` | Rust core: Spotify client, OAuth, file I/O, sync engine, git, history |
| `templates/poll-plays.{mjs,yml}` | History logger scaffolded into your data repo |
| `scripts/get-refresh-token.mjs` | One-time scoped-token mint (CLI, dependency-free) |
| `app-icon.png` | Icon master — `npm run tauri icon app-icon.png` regenerates `src-tauri/icons/` |
| `docs/social-card.html` | Source for `docs/social-preview.png`, the card GitHub shows on a link |

## License

[GPL-3.0-only](LICENSE). You may use, study, modify and redistribute Setlist; derivative works
must stay under the same license.

Setlist is an independent project, not affiliated with or endorsed by Spotify AB, and "Spotify"
is their trademark. You bring your own Spotify credentials and account — the project ships
neither. The GPL covers this source code; the playlist, track and audio-feature data it fetches
at runtime belongs to Spotify and [ReccoBeats](https://reccobeats.com) under their terms.
