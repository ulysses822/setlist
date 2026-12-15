# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Setlist is a Tauri 2 desktop app (Rust backend, React 19 + TypeScript frontend) that mirrors
Spotify playlists into version-controlled JSON in a git repo the user owns. See `README.md` for
what it does and `CONTRIBUTING.md` for the full contributor rules.

## Windows only, and the build enforces it

`src-tauri/src/spotify/auth.rs` carries a `compile_error!` for every non-Windows target: without
keyring's `windows-native` backend the refresh token lands in an in-memory mock that forgets it,
so login would look like it worked and be gone by the next restart.

The frontend half type-checks and builds anywhere. On macOS or Linux, `npm run build`,
`npm run test:web` and `npm run lint:web` work; anything touching `cargo` does not.

### If this session is running on Linux (cloud sandbox, container, CI shell)

The `compile_error!` is unconditional, so there is no flag or feature that gets the Rust half
building here. Plan around it rather than fighting it:

- **Verifiable in-session:** `npm run build`, `npm run test:web`, `npm run lint:web`,
  `node --check` on `scripts/get-refresh-token.mjs` / `templates/poll-plays.mjs`, and
  `cargo fmt --check`. That covers the whole frontend, the two standalone Node scripts, docs
  and workflows.
- **Not verifiable in-session:** `cargo build`, `clippy`, the Rust suite, and running the app
  (needs Windows, WebView2, the credential manager, and real Spotify credentials).

`cargo fmt` is the exception among the cargo commands because it parses rather than compiles,
so `cargo fmt --manifest-path src-tauri/Cargo.toml --check` works here and is worth running on
every Rust change. **It is also the most misleading green you can get.** Formatting passing
says nothing about whether the code compiles, and reporting "fmt passes locally" next to a
Rust change invites reading it as more than it is. 0.2.10's branch failed CI on a missing
`#[derive(Debug)]` while fmt was clean — one whole cycle, roughly six minutes, for something
no amount of local checking here could have caught. Say "formatted here, compiled by CI".

GitHub itself is reached with `gh api` (REST) in cloud sessions — the built-in GitHub MCP
server is retired for this account and `gh` porcelain (`gh pr`, `gh release`, …) is refused
because GraphQL is blocked. So `gh api repos/ulysses822/setlist/...` for everything: dispatching
a workflow, reading check runs, opening a PR, merging one.

For a change under `src-tauri/`, push a branch and let `.github/workflows/ci.yml` be the
verification — its `rust` job runs on `windows-latest` and gates `cargo fmt --check`, `clippy
-D warnings` and the full suite. Cold run is roughly 6 minutes. Report it that way: say CI
verified it, not that the tests were run. Run `cargo fmt` before pushing so the cheapest
failure is off the table, and read your own Rust adversarially for the rest, because clippy
with `-D warnings` is strict and every miss costs a full cycle.

Two of those misses are cheap to avoid and neither shows up in `fmt`. **Append new items
above the file's `#[cfg(test)]` block, not at the end of the file** — `items_after_test_module`
is a lint, and a lint is a failed build here. And **dead code is one too**: a constant or
helper left behind by a rewrite fails the build rather than warning. A pure module can be
copied into a scratch crate with stubs for what it borrows from the rest of the crate and
checked here in seconds — just don't filter `never used` out of that output as stub noise,
which is how two dead constants reached CI.

Lockfile bumps are the exception to all of that: cargo's resolver works here even though the
compiler does not. `cargo update`, `cargo metadata --locked`, `cargo fetch --locked` and
`cargo audit` only read `Cargo.lock`, so clearing an advisory is fully verifiable in-session.

Edit the lockfile by hand when you do. `cargo update -p <crate>` re-resolves shared
`windows-sys` edges *downward* — 0.61.2 to 0.59.0, or to 0.52.0 under `--precise` — for the
crates whose version ranges are wide enough to allow it (`dirs-sys`, `errno`, `rustix`,
`tempfile`, `winapi-util`), and downgrades `getrandom` inside `tempfile`. Those resolutions are
the resolver's own and are legal, but they move crates no advisory named, they only ever compile
on Windows, and they bury a five-line security fix in a dozen unrelated ones. Change the
`version` and `checksum` pairs directly instead, then prove it rather than assuming: `cargo
metadata --locked` fails if the lockfile no longer satisfies every requirement, and `cargo fetch
--locked` checks the new checksums against the registry.

`cargo update -p <crate> --precise <version>` is worth trying first all the same. When the bump
is confined it beats a hand edit — moving `plist` 1.9.0 to 1.10.4 touched five version lines,
every one upward, and brought a new transitive dependency a hand edit would have had to add
correctly by itself. Run it, read the whole diff for downgrades, and fall back to editing by
hand if it drags anything backwards.

UI work has a middle path, and it is worth taking before calling a layout change unverified.
Chromium and Playwright are pre-installed, so the real stylesheet can be served against a copy
of the component's markup and *measured*: widths and heights out of `getBoundingClientRect`,
screenshots at each size that matters (`tauri.conf.json` sets the window default to 1100 and
the floor to 880), and both themes by stamping `data-theme` on `<html>`. That is how 0.2.1's
header fix was found, and more usefully how the first attempt at it was caught — pinning the
button row stopped the squashing and moved the squeeze onto the description, which no
type-check would have shown.

Say what it actually was, though. A harness reproduces the stylesheet, not the live DOM, and
WebView2 is not this Chromium. "Measured in a headless harness at these widths" is honest;
"verified" is not, and a look at the real app on Windows is still owed before release.

Two mechanics that cost a few attempts each time. Playwright lives outside the project, is
CommonJS, and `NODE_PATH` does not apply to ESM, so a harness script needs the absolute path
and the default import:

```js
import pw from "/opt/node-tools/node_modules/playwright/index.js";
const { chromium } = pw;
```

And measure clipping explicitly — `scrollWidth > clientWidth` on the elements in a fixed grid
column. A column that is too narrow truncates silently and looks fine in a screenshot, which
is how `.play-when` sat clipped at every width until it was measured rather than eyeballed.

Tags and releases cannot be touched from here at all. Pushing a tag, deleting one, deleting a
release, and **editing or publishing** one have each come back 403 or have no tool behind them;
dispatching `release.yml` is the only route in, and it cuts its own tag. Don't retry the 403 —
hand the steps to the user.

That last one shapes how a release ends, so plan for it rather than discovering it: the
workflow leaves a **draft** whose body is only its own install blurb and the installer's
SHA-256. Writing the release notes into it is a manual step the user has to do. Draft the
notes, write the whole body — notes, then the workflow's existing text — to a file, and send
them that file to paste in one go. Passing `publish: true` to the dispatch skips the draft but
then the release ships with no notes at all, so it is only worth it when nobody wants any.

Repository *settings* are the same class of refusal, and it is worth knowing before planning any
work on how the repo presents itself. `PATCH /repos/{owner}/{repo}` (description, homepage,
`has_discussions`) answers "Repository settings writes are not permitted through this proxy" and
`PUT /repos/{owner}/{repo}/topics` answers the same for the path, both 403. The social preview
image has no API at all, in any session. So topics, the About box and the preview card are
always the user's to click; draft the exact values and hand them over.

The GitHub REST **contents** API is also blocked for writes in cloud sessions: committing a
file through it comes back 403 telling you to `git push` instead. For a change to a repo that
isn't checked out — the user's data repo, say — clone it, commit, push. Use
`git clone --filter=blob:none --sparse --depth 1` and then `git sparse-checkout set <dir>`:
it keeps the clone small and, for the data repo, keeps the user's personal listening history
out of the container entirely, which is the right default for a file you have no reason to
read.

A release bumps itself: dispatch `release.yml` with a `version` and it runs
`scripts/bump-version.mjs`, commits, and pushes that commit once the build has passed.
There is no separate bump pull request, and bumping by hand before dispatching means the
dispatch has to leave `version` empty or it will refuse as already-at-that-version.

## Commands

```bash
npm run tauri dev     # run the app (builds Rust, serves the frontend on :1420)
npm run build         # tsc (strict, noUnusedLocals/Parameters) + vite build
npm test              # test:web then test:rust
npm run lint          # lint:web then lint:rust
```

Individually: `test:web` (vitest), `test:rust` (cargo test), `lint:web` (eslint),
`lint:rust` (`cargo fmt --check` then `clippy -D warnings`). These are exactly what
`.github/workflows/ci.yml` runs, so green locally means green there.

One test at a time:

```bash
npx vitest run src/lint.test.ts                      # one file
npx vitest run -t "marks only the song that moved"   # one test by name
cargo test --manifest-path src-tauri/Cargo.toml safe_name   # substring match
```

Toolchain floors are enforced, not advisory: Node `^22.13 || ^24 || >=26` via `engines` plus
`engine-strict` in `.npmrc` (20, 23 and 25 are each rejected by something), and Rust 1.88 via
`rust-version`.

## Four traps that cost real time

**A unit test that constructs `AppState` kills the whole test binary.** `AppState::new()` builds
a `reqwest::Client`, and referencing that path from a test makes the binary fail to start with
`STATUS_ENTRYPOINT_NOT_FOUND` (`0xc0000139`) before any test runs — a DLL load failure, not a
logic failure. Every Rust test in this repo is a pure free function for this reason. Extract the
logic and test that.

**Two source files whose names differ only by case break the build on Windows only.** NTFS
is case-insensitive, so TypeScript resolving `./Foo` probes `Foo.ts` before `Foo.tsx` and the
probe matches a `foo.ts` beside it: the import lands on the wrong module and the right file is
never pulled into the program. `ci.yml`'s `frontend` job runs on ubuntu and cannot see this —
0.2.6's *release* caught it, on `windows-latest`, after the bump had already merged. A green
`lint:web` here says nothing about Windows. `src/fileNames.test.ts` is the guard that does run
here; keep names distinct rather than relying on noticing.

**Spotify removed endpoints this app used, and the reference pages still document them.**
Setlist is a **Personal tier** app and cannot stop being one. December 2026 renamed the tiers
— Development Mode became Personal, Extended Quota Access became Business — and dropped the
250,000 monthly-user bar that used to gate the upper one, but what replaced it is a registered
business and KYB verification, which an individual has no more of than the users. Personal
carries its own ceiling: an app there may serve at most five users.
Development-mode apps lost a pile of endpoints in the February 2026 changes (9 March 2026 for
apps that already existed), and the per-endpoint reference pages were not updated to match —
`get-several-tracks` still documents its 50-id maximum. **Check the changelog, not the
reference page**, before building on any endpoint:
`developer.spotify.com/documentation/web-api/references/changes/<month>-<year>` and the
February 2026 migration guide. What bit here: `GET /tracks` (fifty ids at once) was taken away,
and one request per track proved unusable — see `history/codes.rs`, which looks codes up through
a scratch playlist instead. **December 2026 reverted it for Personal**, along with the other
"Get Several" endpoints, so that workaround may now be unnecessary; the changelog says nothing
about an id limit or whether `external_ids` comes back with it, and the second is the whole
point, so probe before rewriting. Note what was *not* reverted:
`GET /artists/{id}/top-tracks` is still gone with no replacement, which is why there is no "add from
artist". `GET /playlists/{id}/tracks` is gone in favour of `/items`, which this app already
used. `external_ids` was listed as removed from the track object in February and **reverted in
March**, so ISRCs are still returned — the two changelogs have to be read together. A removed
endpoint answers `403 Forbidden` with no explanation, so `get_json` names the endpoint in its
error; a 403 naming one of these is the endpoint being gone, not a scope or token problem.

**Send PKCE even when authenticating with the client secret.** `mint_history_token` is the
one grant here that holds a client secret, and it used to omit the `code_challenge` on the
reasoning that a confidential client authenticates with its secret instead — which is how the
flow is usually described and was how it worked. It started answering a bare `400`. What
settled it was the differential: `scripts/get-refresh-token.mjs` kept working against the same
client id, the same secret and the same redirect, and the only difference was that the script
computes a challenge whether or not it has a secret. So that grant sends both now. The secret
is still load-bearing for its own reason — it is what stops Spotify rotating the refresh token,
and a rotating one is useless in a GitHub secret the poller cannot write back to.

The general lesson is the differential, not the fix: two clients, one request apart, is worth
more than any amount of reading about which flow is which.

**Refresh tokens expire six months after authorization, and nothing extends them.** Spotify
introduced this on 18 June 2026 and began enforcing it for existing apps on 20 July 2026. The
clock runs from the authorization, not from last use, so a token refreshed every half hour
dies on exactly the same day as one left alone — and the token carries no issuance timestamp,
so the only way to know when it started is to have written it down. `config.rs` does, in
`authorized_at`, set by the login command in `lib.rs` and deliberately *not* by the refresh
path: a rotated token inherits the original deadline rather than earning a new one.

Expiry arrives as `400` with `invalid_grant`, which `auth.rs` already treats as a dead token —
it drops the stored one and tells the user to reconnect, which is the right behaviour and
predates knowing why. The app half is therefore self-announcing. **The history logger is not.**
It runs unattended in Actions with a token in a CI secret, and when that dies it fails every
run forever until a human re-mints it. That is the case the README now covers and the reason
`tokenExpiry.ts` warns three weeks ahead rather than at the end.

**`lint:web` runs `--max-warnings 9`.** There are nine `react-hooks/exhaustive-deps` warnings and
they are deliberate (each is a behavioural question about a stale memo — see the reasoning in
`eslint.config.js`). The count is a ratchet: answer one and lower the number in the same commit;
a tenth fails the build.

## Architecture

**The data folder is the source of truth, not the app.** The app repo holds only code. Playlists
live as pretty-printed JSON in a separate git repo the user picks in Setup, alongside
`archived.json` / `pinned.json` / `goals.json` (committed), `staged/` and `cache/` (gitignored),
and `history/plays.jsonl`. `src-tauri/src/config.rs` resolves that folder; there is deliberately
no fallback, and `validate_data_dir_choice` refuses a folder inside anything an uninstall deletes.

**The edit lifecycle is the core abstraction.** A playlist file is the last-synced mirror. Edits
go to an in-memory draft, are *saved* to `staged/<file>.json`, and only reach Spotify on *push* —
which refuses if Spotify's snapshot id moved since the last sync (drift). `src/playlistDiff.ts`
computes what the user reviews; `src-tauri/src/spotify/sync.rs` plans the actual API calls.
Nothing writes to Spotify without going through that path.

**Two Spotify token families, and the separation is the app's main security claim.** The *main*
token carries every scope the backend needs and never crosses IPC. The *streaming* token carries
only what the Web Playback SDK needs and is the only token the webview ever sees, via the single
`get_streaming_token` command. There is no fallback from one to the other. This is enforced
rather than documented: `const` assertions in `spotify/auth.rs`, plus tests that fail if a
playlist scope appears in the streaming list or if that command is wired to the main accessor.
Treat any change under `src-tauri/src/spotify/` as security-relevant and read `SECURITY.md` first.

**Untrusted input.** A data repo can be cloned from anywhere, so its contents are not trusted:
`safe_name` (`spotify/store.rs`) rejects any playlist filename that isn't a single `.json`
component, `playlist_url` (`spotify.rs`) rejects any non-base-62 id before it reaches a request
path, and `git.rs` resolves `git` to an absolute path from `PATH` (skipping relative entries)
rather than letting `CreateProcess` search the working directory first.

### Rust (`src-tauri/src/`)

`lib.rs` is the whole IPC surface — every `#[tauri::command]`, each a thin wrapper that resolves
config and delegates. `spotify.rs` holds shared state, the rate-limiter (pacing, `Retry-After`,
cooldowns the UI counts down) and the HTTP client; `spotify/` splits into `auth` (PKCE, keychain,
loopback), `store` (reading/writing playlist files), `sync` (push planning), `player`.
`git.rs` shells out to the real `git` binary; `metrics.rs` fetches and caches ReccoBeats audio
features; `history.rs` reads the play log four ways — `read_plays` aggregates per track for the
stale view and drops the log's title/artists, while `summary` (counts and the per-day, per-hour
buckets the charts are drawn from), `page` (one filtered window of rows) and `top_tracks` (a
date range rolled up) keep them, because the History tab's whole subject is plays whose track
no playlist holds. `history/import.rs` is the only writer. Parsing is cached on mtime and size,
the same shape as `read_playlist_cached`.

### The listening log, and why the poller isn't the record

`history/plays.jsonl` in the data folder. Three things about it are settled, were each
expensive to establish, and should not be re-litigated: where the plays come from, what the
log's completeness depends on, and the order it has to stay in.

**The poller cannot be complete, and the schedule is not the lever.** `recently-played` returns
the last 50 tracks and nothing older, so any stretch busier than that loses the excess when it
happens. And GitHub grants a fraction of the runs the cron asks for: measured on one real data
repo over 28 days, **100 runs against 1,344 requested**, median gap 6.9 hours, and in 99
consecutive gaps not one under 3 hours — which rules out the random dropping GitHub's own docs
describe, since that would predict about 37 of them. Tripling the request rate to every 10
minutes was granted **one run in 55 requests**. The delay happens before run creation and is
widely reported on private repos with no official answer and no fix. `templates/poll-plays.yml`
keeps `7,37` as a best-effort convenience. Changing the cron, moving off the hour, or asking
more often has been tried and measured; don't spend another cycle on it.

**Completeness comes from Spotify instead.** Their "Extended streaming history" export reaches
back to the account's creation date, and `history/import.rs` merges it in (Setup, section 6).
So a gap in the log is a delay, not a loss, which is what makes the schedule tolerable. Note
that `recently-played`'s 50-track ceiling is hard — the `before` cursor cannot page past it,
per several developer reports — so widening what one poll recovers is not an option either.

As of 0.2.10 **the importer has never seen a real export**, which is what its dry run is for
and why it has one. Two of its rules are assumptions about two different Spotify surfaces: that
a stream under 30 seconds is not a play (Spotify's documented threshold, so `recently-played`
would not return it, so importing one would inflate every count against the tab's own past),
and that the two sources timestamp the same stream identically once normalised to the second.
The dry run measures both against the overlap with what the poller already logged — read
`new_inside_covered_range` and `near_duplicates` before touching `MIN_MS_PLAYED` or the match
key. Don't "simplify" either rule away; they are load-bearing and the comments say why.

**The log must stay in timestamp order.** `page` reads it backwards instead of sorting, which
is only sound while nothing writes it out of order. The poller appends chronologically; the
importer therefore merges and rewrites the whole file rather than appending, carries existing
lines across byte-for-byte rather than re-serialising them (it is the one file here Spotify
cannot regenerate, and a reformatting rewrite can drop a field this version doesn't read), and
swaps the replacement in by rename. Any future writer inherits all of that.

**Every field on a line is there because nothing else can supply it.** The log carries the
title, the artists, the ISRC and the track length as well as the id and the timestamp, and
that looks like duplication of the playlist files until you remember that the tab's subject is
plays *no playlist holds* — there is nothing to join to. The ISRC is the one that decides
matching; the length is there because `stageAdd.ts` builds a staged playlist entry out of the
row and asks Spotify nothing, so a length the log hasn't got is a blank in the playlist until
that playlist is next sent. The export has neither, which is why `history/codes.rs` exists and
why it asks about a release that is missing *either*.

And two measurements, so nobody re-derives them. **Size is not a problem:** 174 bytes a play
before `duration_ms`, compressing
19×, so a decade of listening (~117,000 plays) is 19.4 MB on disk but about 1.0 MB in the git
pack, parsed in ~105 ms in *Node* and faster in Rust, with a summary payload of 340 KB over
IPC. One file is correct at that size; splitting by year buys nothing measurable and
complicates the poller, the importer and the cache. **Actions minutes are not a problem
either, but the reason is counterintuitive:** GitHub rounds every job up to a whole minute, so
a nine-second poll bills as one, and 2,000 included minutes caps polling at about one run every
22 minutes regardless of job length. Half-hourly would be 1,440 billed minutes, 72% of the
allowance — except that only ~3.5 runs a day actually fire, so real spend is around $0.64 a
month. Frequency was never the constraint; what GitHub grants is.

### Frontend (`src/`)

`api.ts` is the only module that calls `invoke` — the typed mirror of `lib.rs`. (Two modules
`listen` for a backend event rather than polling: `rateLimit.tsx` for the cooldown, and
`HistoryImport.tsx` for the ISRC fill's progress, which is thousands of requests long.) `Library.tsx` is the editor and still the largest file; four hooks carry its
concerns: `usePlaylistDraft` (the edit lifecycle above), `usePlaylistLibrary` (the collection),
`usePlaylistMetrics` (features, aggregates, outliers, goals) and `usePlaylistDoctor` (the
cleanup checks). `prefs.ts` keeps
curation and view state in the data folder rather than localStorage, cached in memory so reads
can stay synchronous during render.

Three top-level tabs: Setup and Library, plus `HistoryView` for the listening log. History
is a tab rather than part of Library because the two hold different sets — the log keeps
plays of songs you removed, heard elsewhere, or never had. It switches between the log list
and `HistoryCharts`, whose shaping lives in `historyStats.ts` (the names differ by more
than a capital on purpose — see the Windows casing trap above). The bucketing itself is the
backend's: `history.rs` buckets by *local* day and hour deliberately (a UTC hour column answers
"when do I listen" wrongly, and differently either side of a DST boundary) and sends counts, so
the webview never holds the plays. The cost is that a machine which changes time zone wants a
restart before the charts agree with it — and that a play from a year spent in another zone is
bucketed on the *current* offset, because no source records where you were. That one is settled
as a documented limitation; the reasoning is on `RawPlay` and the alternatives were costed.

What `historyStats.ts` owns is the drill-down: all time → a year (one bar per month) → a month
→ a week, with all-time showing weeks while they stay legible and years past that, because an
import can land a decade and a week per bar is 523 columns at that length. Every day-grained
chart shares one scale across the whole log rather than renormalising per selection; the coarse
rungs scale against their own bars, since nothing is compared across those zooms. Bars carry an
identity separate from their label — `weekLabel` renders "week of 2 Mar", which recurs
annually, and labels were the React keys until a log long enough to collide existed.

Pure logic lives in `.ts` modules with `.test.ts` beside them (`playlistDiff`, `lint`,
`metricsCalc`, `format`, `historyStats`) — node environment, no jsdom. Rendering is
untested.

## Conventions

- **Spotify and git never share a verb.** Spotify operations are *refresh* (Spotify → your
  files) and *send* (your files → Spotify); pull, push, fetch, merge and commit belong to the
  data repo and nothing else. *Refresh* over *import* because the operation is one you repeat
  every time Spotify moves, and over *sync* because that has no direction and the chip already
  says "Synced" about the repo. Setlist's users all have git on their PATH and a repo they built
  by hand, so a shared word reads as the wrong operation — "pull" in the top bar meant the
  data repo while "Pull playlists" in Setup meant Spotify. This is a UI-text rule only: the
  IPC commands are still `pull_playlist` / `push_playlist`, so `api.ts` stays a literal mirror
  of `lib.rs`.
- **UI text is not comment register, and that is the mistake to expect here.** A comment is
  read by someone studying the code; a label by someone who has already clicked and wants to
  finish. So help text is one sentence, and a second only for a format, a constraint, or
  something that cannot be undone. The reasoning goes in the comment above the component, or in
  a `<details>` the reader opens deliberately. Never in the label.
  Empty states name the action rather than the absence: "Add playlists from Setup first", not
  "No playlists yet — add some from Setup". No exclamation marks, no emoji, and an em-dash
  aside is a second sentence. 0.4.0 rewrote every screen for this, after a five-sentence help
  label shipped on the step added in the same release. The pull is from the bullet below, which
  is right about comments and says nothing about what the user reads.
- Comments explain **why**, not what. If a line looks odd, the odd part is what the comment is
  for. The codebase is heavily commented in this style; match it.
- Add a test with a behaviour change. Tests read as sentences in both languages
  (`fn a_renamed_playlist_takes_its_file_and_its_saved_state_with_it`).
- Commit subjects are a sentence in the imperative with no `feat:`/`fix:` prefix, describing the
  change from the user's side. Reasoning goes in the body. One concern per commit.
- Rust is `cargo fmt` default. TypeScript has no formatter — match the file you are editing.
- Seven function arguments is the ceiling: clippy's `too_many_arguments` fires at eight and
  `-D warnings` turns that into a failed build. `push_playlist` and the `history_page` command
  both sit at seven. Past that, group them — `history::PageQuery` is the pattern, and the call
  sites read better for it than `"", false, "", "", 0, 500` did.
- Doc comments in TypeScript use `/** */` (not `///`, which TypeScript only reads as a
  triple-slash directive and will not show on hover).
- A UI change is not verified by a type-check. Run the app and say what you clicked.
