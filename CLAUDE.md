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
  and `node --check` on `scripts/get-refresh-token.mjs` / `templates/poll-plays.mjs`. That covers
  the whole frontend, the two standalone Node scripts, docs and workflows.
- **Not verifiable in-session:** `cargo build`, `clippy`, `cargo fmt --check`, the Rust suite,
  and running the app (needs Windows, WebView2, the credential manager, and real Spotify
  credentials).

For a change under `src-tauri/`, push a branch and let `.github/workflows/ci.yml` be the
verification — its `rust` job runs on `windows-latest` and gates `cargo fmt --check`, `clippy
-D warnings` and the full suite. Cold run is roughly 6 minutes. Report it that way: say CI
verified it, not that the tests were run, and never hand-wave a `cargo fmt` result — a
formatting miss fails the build and is the cheapest thing to get wrong from here.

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

Tags and releases cannot be touched from here at all. Pushing a tag, deleting one, and
deleting a release have each come back 403 or have no tool behind them; dispatching
`release.yml` is the only route in, and it cuts its own tag. Don't retry the 403 — hand the
steps to the user.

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

## Three traps that cost real time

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
features; `history.rs` reads the play log two ways — `read_plays` aggregates per track for the
stale view and drops the log's title/artists, `read_log` keeps them because the History tab's
whole subject is plays whose track no playlist holds.

### Frontend (`src/`)

`api.ts` is the only module that calls `invoke` — the typed mirror of `lib.rs`. (The one other
route in is `rateLimit.tsx`, which `listen`s for the cooldown event the backend emits rather
than polling.) `Library.tsx` is the editor and still the largest file; four hooks carry its
concerns: `usePlaylistDraft` (the edit lifecycle above), `usePlaylistLibrary` (the collection),
`usePlaylistMetrics` (features, aggregates, outliers, goals) and `usePlaylistDoctor` (the
cleanup checks). `prefs.ts` keeps
curation and view state in the data folder rather than localStorage, cached in memory so reads
can stay synchronous during render.

Three top-level tabs: Setup and Library, plus `HistoryView` for the listening log. History
is a tab rather than part of Library because the two hold different sets — the log keeps
plays of songs you removed, heard elsewhere, or never had. It switches between the log list
and `HistoryCharts`, whose shaping lives in `historyStats.ts` (the names differ by more
than a capital on purpose — see the Windows casing trap above): that module buckets by *local*
time deliberately (a UTC hour column answers "when do I listen" wrongly, and differently
either side of a DST boundary), and every day-grained chart shares one scale across the
whole log rather than renormalising per selection.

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
- Comments explain **why**, not what. If a line looks odd, the odd part is what the comment is
  for. The codebase is heavily commented in this style; match it.
- Add a test with a behaviour change. Tests read as sentences in both languages
  (`fn a_renamed_playlist_takes_its_file_and_its_saved_state_with_it`).
- Commit subjects are a sentence in the imperative with no `feat:`/`fix:` prefix, describing the
  change from the user's side. Reasoning goes in the body. One concern per commit.
- Rust is `cargo fmt` default. TypeScript has no formatter — match the file you are editing.
- Doc comments in TypeScript use `/** */` (not `///`, which TypeScript only reads as a
  triple-slash directive and will not show on hover).
- A UI change is not verified by a type-check. Run the app and say what you clicked.
