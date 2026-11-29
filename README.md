# Setlist

**Git principles for your Spotify playlists.** Setlist is a desktop app that turns your
playlists into version-controlled files you actually own — then gives you a safe editor,
a cleanup doctor, mood analytics, and a full player on top.

Spotify is a great way to listen to music and a terrible way to *maintain* a music
library. One mis-drag and a playlist you spent years curating is silently reordered.
Duplicates pile up. Songs grey out and vanish without notice. Your play history is
locked away. Setlist fixes this the way developers fixed it for code: **your playlists
become pretty-printed JSON files in a private git repo, and every change is staged,
diffed, and reviewed before it touches Spotify.**

![Setlist editing a playlist: the mood radar and per-track audio metrics, the sidebar
carrying the playlist's staged name and track count, and a bar counting the changes staged
against Spotify.](docs/screenshots/library.png)

## What it does

### Edit with a safety net
- Every playlist is a local file — the source of truth. Edits go to a **draft**, are
  **saved** locally, and only reach Spotify when you **send**.
- **Show changes** before sending: an inline diff marks added, removed, and moved tracks
  against the Spotify mirror.
- **Drift detection:** if a playlist changed on Spotify since your last sync (another
  device, a collaborator), Setlist tells you on open and refuses to clobber it — you
  choose safe, merge, or overwrite.
- Edits that cancel out clean themselves up: add a song, remove it again, and the
  playlist is simply *unmodified* — no phantom "unsaved changes".
- **Undo** (Ctrl+Z) steps back through your edits one at a time; **Revert** drops the lot
  and reloads the last synced version. A bulk removal across several playlists is offered
  back from the message that reports it.
- Songs go in without typing their names: search adds a track, a **whole album** or an
  **artist's top tracks**, the song currently **playing** goes in with one click, and
  another playlist can be **merged in** — each skipping anything already there.
- Sort the editor by title, duration or any audio feature, then **apply that order** to the
  playlist. Like every other edit it is staged and diffed first, so you see what moved
  before Spotify does.

### Keep the library clean
- The **cleanup doctor** scans everything: exact duplicates, near-duplicates (the same
  recording under different release IDs), including across playlists — with reviewable
  fixes that never write to Spotify behind your back.
- **Unavailable tracks** (greyed out in your region, removed from the catalog) are
  flagged, and Setlist suggests a playable identical replacement from your own library
  or Spotify search.
- **Archive** playlists out of sight without deleting them; optionally unfollow them on
  Spotify while keeping the file (and ownership) so nothing is ever lost.
- Select songs with a checkbox (shift-click for a run) and remove them together. In the
  **stale-track** view that reaches across the library: narrow to what you haven't played in
  six months, take the lot, and every affected playlist is staged for review.
- Pin favorites, filter, and search every song across every playlist.

### Understand your music
- Each playlist gets a **mood fingerprint**: a radar of valence, energy, danceability,
  acousticness, instrumentalness, liveness, and speechiness, with per-track values in
  sortable columns.
- **Outlier detection** flags songs that don't fit the playlist — either per metric
  ("this track's energy is way above the rest") or jointly across all eight dimensions,
  which catches *unusual combinations* no single metric reveals. Toggle whichever lens
  you prefer.
- Set a **mood goal** for a playlist (drag the bars) and Setlist flags every track that
  misses the target — curation with a direction.
- Audio features come from ReccoBeats and are cached locally, so the analytics keep
  working no matter what Spotify deprecates next.

### Play it, anywhere
- A built-in player (Spotify Premium) with a persistent playback bar: play any playlist
  from any track, seek, skip, volume.
- A **device picker** moves playback between Setlist, your phone, and your speakers
  mid-song — and when music plays elsewhere, the bar follows the session and stays in
  control.
- The sidebar shows where the music lives: an equalizer on the playlist you're playing
  from, and a subtle chip on every other playlist that also contains the current song.

### Own your history
- A tiny GitHub Actions workflow logs your recently-played tracks to an append-only
  `history/plays.jsonl` every 30 minutes — even with the app closed and the computer
  off. It lives in **your data repo**, not the app's code, so your history and its
  secrets stay with your private data. The Setup screen installs it and mints a
  minimal-scope token with one click each.
- The **History** tab reads that log back two ways. **Log** is every play, newest first,
  filterable, with the songs no playlist holds any more marked. **Charts** is a timeline
  you drill into — all time by week, then a month by day, then a single week — alongside a
  weekday-by-hour grid that averages your listening into a typical week and becomes that
  week's actual hours once you have drilled that far. Every day-grained chart shares one
  scale, so a quiet week still looks quiet next to the month it came from.

## How it compares

There are good tools in and around Spotify, and most of them are not trying to do this.
The honest map:

### What Setlist does that they don't

- **Your playlists exist outside Spotify.** The tools below edit Spotify directly — the
  playlist is Spotify's, and your curation work lives or dies with your account and with
  the tool. Setlist's source of truth is a JSON file in a repo you own. Uninstall it and
  you still have your library.
- **Nothing reaches Spotify unreviewed.** Draft, save, diff, send — with drift detection
  that refuses to clobber a playlist something else changed while you weren't looking.
  None of the tools below has a review step; they write as you click.
- **A Spotify update can't break it.** Setlist talks to the documented Web API through
  your own registered app. The three extension-based tools patch your installed Spotify
  client, which Spotify periodically breaks.
- **Nothing sits between you and Spotify.** Requests go from your machine to Spotify, and
  to ReccoBeats for audio features. No relay, no proxy, no analytics.

### When you want something else

Setlist is narrow on purpose. If one of these is what you're actually after, use the tool
that does it properly — several of them do it very well.

| You want | Use | Why not Setlist |
|---|---|---|
| To theme or reskin Spotify, or add UI tweaks to the client | [spicetify](https://github.com/spicetify/cli) | Setlist is a separate app; it doesn't touch the Spotify client at all |
| Listening **statistics** — listening time, per-artist and per-album breakdowns, imported lifetime history, several users | [your_spotify](https://github.com/Yooooomi/your_spotify) | Setlist's History tab answers "when do I listen, and what am I not playing?" and stops there. It has no artist or album rollups, no imported history, one user, and it only knows what it has logged since you installed it |
| Richer per-track data — Spotify's own audio features, play counts, genres, Last.fm scrobbles — or self-updating rule-based playlists | [sort-play](https://github.com/hoeci/sort-play) | Running inside the Spotify client lets it read data the public Web API doesn't expose. Setlist uses ReccoBeats, whose coverage is patchier, and has no rule-based playlists |
| To tag and rate tracks with your own vocabulary | [tagify](https://github.com/alexk218/tagify) | Setlist *measures* tracks; it doesn't let you annotate them |
| To manage local audio files rather than a Spotify library | [Playlist-Manager-SMP](https://github.com/regorxxx/Playlist-Manager-SMP) | Setlist manages Spotify playlists and has no concept of a file on disk being a song |

The three spicetify tools need your Spotify client patched. That is exactly how they reach
data Setlist can't — and also why they need reinstalling when Spotify ships an update.
Different trade, both reasonable.

[ROADMAP.md](ROADMAP.md) carries this further, including the things this app is never going
to do.

## Download

Installers are on the [Releases page](https://github.com/ulysses822/setlist/releases) —
take the `-setup.exe`. Windows only; see
[Platform support](#platform-support) for why.

Two things the installer can't supply:

- **git, on your PATH.** The version-control panel drives the real `git` binary, so without
  it the versioning half of the app does nothing.
- **Your own Spotify app.** Create one at <https://developer.spotify.com/dashboard>, add
  `http://127.0.0.1:8888/callback` as a redirect URI, and keep the Client ID. Setlist ships
  no credentials of its own.

The installer isn't code-signed, so SmartScreen will stop you with "Windows protected your
PC" — **More info → Run anyway**. If that's a dealbreaker, build it yourself below.

Then, on first run, open the **Setup** tab: paste the Client ID, **Browse…** to a data
folder (a dedicated private git repo works best — Setup refuses one inside the app's own
folders, since uninstalling deletes those), then **Connect Spotify** and **Refresh** your
playlists.

![The Setup tab: a field for the Spotify Client ID, a data-folder picker, the redirect URI
to register, and buttons to connect and refresh playlists.](docs/screenshots/setup.png)

## Build from source

You need **Node.js 22.13+ or 24** (23 and 25 won't do — see below), **Rust 1.88+**
(<https://rustup.rs>), and the MSVC C++ build tools (WebView2 ships with Windows 11).
Details: <https://tauri.app/start/prerequisites/>.

Both floors are recorded where the tools will actually check them — `engines` in
`package.json`, enforced by `engine-strict` in `.npmrc`, and `rust-version` in
`src-tauri/Cargo.toml` — so a version that won't work is refused at install time rather than
failing obscurely later. The odd-looking Node range is the intersection of what the toolchain
requires, not a preference: vitest 5 takes `^22.12 || ^24 || >=26` and eslint 10 takes
`^20.19 || ^22.13 || >=24`, which between them rule out 20, 23 and 25.

```bash
npm install
npm run tauri dev
```

`npm run tauri build` produces a standalone `setlist.exe` plus the NSIS installer under
`src-tauri/target/release/`. You still need your own Spotify app and the Setup-tab
steps above.

### Running the checks

These are exactly what CI runs on every push and pull request
([`.github/workflows/ci.yml`](.github/workflows/ci.yml)), so a green run locally means a green
run there:

```bash
npm run build     # tsc (strict) + vite build
npm test          # both suites, below
npm run test:web  # vitest — the send diff, the cleanup linter, the feature maths
npm run test:rust # the Rust suite — sync/push planner, staging, renames, git
npm run lint      # both linters, below
npm run lint:web  # eslint
npm run lint:rust # cargo fmt --check, then clippy with warnings denied
```

The Rust half is Windows-only (see [Platform support](#platform-support)), so `npm test`,
`npm run test:rust`, `npm run lint` and `npm run lint:rust` won't build elsewhere.
`npm run build`, `npm run test:web` and `npm run lint:web` work anywhere.

Please add a test with a behaviour change — the suites are where the invariants are written
down, and they're the only thing standing between a refactor and someone's real playlists. The
split follows where the logic lives: anything that talks to Spotify, the keyring or git is
Rust, and the maths behind the editor is TypeScript.

[CONTRIBUTING.md](CONTRIBUTING.md) has the rest: what a PR wants to look like, the commit
convention, and why the Windows-only build isn't a bug to be fixed in passing.
[ROADMAP.md](ROADMAP.md) is worth a look before starting anything large.
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) is short, and is what will actually be enforced.

### The listening-history logger (optional)

The logger runs in **your data repo's** GitHub Actions, keeping personal play history and
its CI secrets out of the app's code repo. That also means the copy that runs is the one in
your data repo: when a Setlist release changes the logger, install it again from Setup and
push, or the old one keeps running. Open **Setup → Listening-history logger** and:

1. **Install logger** — writes `.github/workflows/poll-plays.yml` and
   `scripts/poll-plays.mjs` into your data folder. Commit and push them to GitHub (the data
   repo must exist there with Actions enabled).
2. **Generate token** — mints a refresh token scoped to *only*
   `user-read-recently-played`, independent of the app's own login.
3. Add `SPOTIFY_CLIENT_ID`, `SPOTIFY_CLIENT_SECRET`, and `SPOTIFY_REFRESH_TOKEN` as
   secrets **on the data repo** (the Setup screen deep-links there), and the workflow takes
   it from there. (The client secret matters: refreshes authenticated with it don't rotate
   the token, so the secret never goes stale.)

Prefer the terminal — or on macOS/Linux, where the app itself doesn't build but the data
repo's workflow runs fine? `node scripts/get-refresh-token.mjs <client_id>` mints the same
token. It prompts for the client secret with the input hidden rather than taking it as an
argument, since command lines land in your shell history and are visible to other processes;
set `SPOTIFY_CLIENT_SECRET` in the environment instead if you're scripting it.
`.env.example` shows how to run `templates/poll-plays.mjs` locally.

## Your data, your rules

The app repo holds only code. Everything personal lives in the data folder you choose:

| Path (data repo) | What it is |
|------|------|
| `playlists/*.json` | Source of truth — one pretty-printed, diff-friendly file per playlist (content only), named after the playlist and renamed with it |
| `archived.json`, `pinned.json`, `goals.json` | Curation state — archived/pinned lists and per-playlist mood goals |
| `history/plays.jsonl` | Append-only listening log |
| `staged/` | Saved-but-unsent edits, git-ignored — drafts waiting to be sent |
| `cache/` | Derived/rebuildable, git-ignored — audio features, `sync-meta.json` (per-playlist snapshot id, last-synced time, cover URL) and `ui-state.json` (shown columns, outlier method, frozen similarity axes) |

Because the data folder is a git repo, Setlist versions it **for you** — no terminal
needed. The top-bar chip shows when there's something to commit; open it to review every
change (it writes the commit message: which songs you added, removed, or reordered in each
playlist), then **Commit** and **Push** to your remote. Refreshes, curation, and new playlists
are versioned the same way.

**Where the terminal still comes in.** Setlist covers the day-to-day loop — change, review,
commit, push — and stops there on purpose. Reading back through the history, restoring an
earlier version of a playlist, reverting a commit and resolving a merge are git's job, and
git's own tools do them better than a panel in here would. The chip tells you when the
remote has moved so you know to go and pull; it won't merge for you. Commit messages are
written from the real diff, so `git log --oneline` in that folder already reads as a list of
what you changed, not a wall of hashes.

**Editing the files by hand is fine** — it's your repo, and plain JSON is the point. One
rule, and it only runs one way: don't hand-edit a playlist you're about to refresh or send.
Setlist writes a playlist file from its own copy without reading yours first, so your change
would go silently. Finish in the app, then edit. Reading is safe either way — the app
notices a changed file and picks it up. Leave `staged/` and `cache/` to the app; they're
git-ignored and never reach the remote.

Keep that repo **private**: playlists and play history are personal data. Your Spotify
refresh token never touches disk — it lives in the OS credential manager (Windows
Credential Manager) — and the webview runs under a strict CSP.

## Uninstalling

The uninstaller offers one checkbox — *Delete settings and the saved Spotify login*. Ticked,
it removes three things:

| | |
|---|---|
| `%APPDATA%\com.setlist.app` | Your Client ID and the data-folder path |
| `%LOCALAPPDATA%\com.setlist.app` | The WebView2 profile — which now holds only your light/dark choice |
| Windows Credential Manager | The Spotify refresh tokens |

**Your data folder is never touched.** Playlists, history, unsent edits, mood goals and
column layouts are yours and stay exactly where they are, uninstall or not — reinstall, point
Setlist at the same folder, and it picks up mid-edit. The only thing the checkbox costs you is
your light/dark preference.

That holds because Setup won't let you put the data folder inside any of the three rows above,
or inside the install directory — which is the only way an uninstall could reach it.

## Good to know

- **Spotify Premium** is required for in-app playback and the device picker; everything
  else works without it.
- Your Spotify app runs in **Development Mode**: only users you allowlist in the
  dashboard can authorize it. For a personal tool, that's you — done.
- Spotify rate-limits aggressively. Setlist paces requests, honors cooldowns with a
  visible countdown, and refreshes playlists individually by default so big libraries don't
  trip the limit.
- ReccoBeats doesn't cover every release — very new, obscure, or classical tracks may
  show no metrics. Setlist rechecks misses weekly.

## Platform support

Windows only, and the build enforces it.

The refresh token's only home on disk is the OS credential manager, which Setlist reaches
through the `keyring` crate's `windows-native` backend. Compile for macOS or Linux without
enabling the matching backend and `keyring` won't complain — it substitutes an in-memory
mock, login looks like it worked, and the token is gone by the next restart. That failure is
miserable to diagnose from the outside, so `src-tauri/src/spotify/auth.rs` stops the build
instead.

Porting means more than flipping that flag. You'd enable `apple-native` or
`sync-secret-service`, drop the guard, then re-test everything that assumes a particular
desktop: the loopback OAuth listener on `127.0.0.1:8888`, the `open` calls for the browser
and the file manager, and the `git` subprocess behind the version-control panel. PRs welcome
from someone who can actually run the result.

## License

[GPL-3.0-only](LICENSE). You may use, study, modify and redistribute Setlist; derivative
works must stay under the same license.

Setlist is an independent project, **not affiliated with or endorsed by Spotify AB**, and
"Spotify" is their trademark. You bring your own Spotify credentials and your own account —
the project ships neither. The GPL covers this source code; the playlist, track and
audio-feature data it fetches at runtime belongs to Spotify and
[ReccoBeats](https://reccobeats.com) under their terms.

## Project layout (for tinkerers)

| Path | Role |
|------|------|
| `src/` | React + TypeScript UI (library, editor, metrics, player) |
| `src-tauri/src/` | Rust core: Spotify client, OAuth, file I/O, sync engine |
| `templates/poll-plays.{mjs,yml}` | History logger scaffolded into your data repo (script + 30-min cron) |
| `scripts/get-refresh-token.mjs` | One-time scoped-token mint (CLI, dependency-free) |
| `app-icon.png` | Icon master — `npm run tauri icon app-icon.png` regenerates `src-tauri/icons/` |
