//! Git operations on the data repo, run from inside the app so the user can review,
//! commit, and push their playlist edits (and curation/history changes) without dropping
//! to a terminal. Everything shells out to `git` against the configured data dir and
//! relies on the user's ambient credential helper for auth — exactly like a terminal push.
//!
//! That binary is resolved to an absolute path from `PATH` before it is ever spawned, and
//! never named bare — see `find_program` for why the current directory has to stay out of
//! the search.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde::Serialize;

use crate::spotify::{PlaylistFile, TrackEntry};

/// One changed path in the data repo, with a human-readable summary of what changed.
#[derive(Serialize, Debug)]
pub struct FileChange {
    /// Path relative to the repo root, e.g. "playlists/road-trip.json".
    pub path: String,
    /// "added" | "modified" | "deleted".
    pub kind: String,
    /// One-line description, e.g. `"Road Trip": +3 −1, reordered`.
    pub summary: String,
}

/// Snapshot of the data repo for the Version-history panel.
#[derive(Serialize, Debug)]
pub struct RepoStatus {
    pub branch: String,
    pub has_remote: bool,
    pub has_upstream: bool,
    /// Local commits not yet on the remote (what a Push would send).
    pub ahead: u32,
    /// Remote commits we don't have (what a pull would bring). The app can't merge, so this
    /// is a warning rather than an action: edit on top of these and the next push is rejected.
    pub behind: u32,
    /// Whether the fetch behind `behind` actually reached the remote on this call. False means
    /// the count is as stale as the last successful fetch, so "0" means "nothing known to be
    /// missing", not "up to date" — the whole point of the field is not to imply the latter.
    pub remote_checked: bool,
    pub clean: bool,
    /// Both git user.name and user.email are set (committing fails otherwise).
    pub identity_ok: bool,
    pub changes: Vec<FileChange>,
}

#[derive(Serialize, Debug)]
pub struct PushOutcome {
    pub pushed: bool,
    pub message: String,
}

/// What a pull did. Three outcomes, not two: "nothing to take" and "refused" both leave
/// the repo exactly as it was, but only one of them is something to act on. A bool could
/// not tell them apart, so the panel painted "you already have everything on the remote"
/// in the same red as a diverged branch.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PullStatus {
    /// Commits came in, so the files on disk are not the ones you read before.
    Pulled,
    /// Already level with the remote. Nothing happened, and nothing needed to.
    UpToDate,
    /// Left alone deliberately: the branches diverged, or the incoming commits touch
    /// files edited here. Both need a person, neither is a failure.
    Refused,
}

#[derive(Serialize)]
pub struct PullOutcome {
    pub status: PullStatus,
    pub message: String,
}

/// Windows gives every child process of a GUI app its own console window. The release build
/// is `windows_subsystem = "windows"` and so owns no console to lend them, which means each
/// git call flashes a black window on screen -- and one tab switch runs several. Debug builds
/// are console-subsystem apps whose children inherit the terminal, which is why this is
/// invisible under `tauri dev` and only shows up in a packaged build.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The extensions to try for a program name that carries none, in the order Windows itself
/// would. `.EXE` ahead of `.BAT`/`.CMD` is the default and worth keeping: Rust refuses to spawn
/// a batch file whose arguments it cannot safely escape (CVE-2024-24576), and a data-folder path
/// is exactly the kind of argument that trips it.
#[cfg(windows)]
fn executable_extensions() -> Vec<String> {
    parse_pathext(&std::env::var("PATHEXT").unwrap_or_default())
}

/// Split a `PATHEXT` value, falling back to Windows' own default when it is empty or holds
/// nothing usable — an unset or mangled variable must not leave the search with no spellings
/// to try and report git missing on a machine where it is plainly installed.
#[cfg(windows)]
fn parse_pathext(raw: &str) -> Vec<String> {
    const FALLBACK: &str = ".COM;.EXE;.BAT;.CMD";
    let split = |s: &str| -> Vec<String> {
        s.split(';')
            .map(|e| e.trim().to_string())
            .filter(|e| e.starts_with('.'))
            .collect()
    };
    let exts = split(raw);
    if exts.is_empty() {
        split(FALLBACK)
    } else {
        exts
    }
}

/// Everywhere else an executable is its bare name.
#[cfg(not(windows))]
fn executable_extensions() -> Vec<String> {
    vec![String::new()]
}

/// Find `name` in `path_var`, returning an absolute path.
///
/// Deliberately narrower than what the OS would do on its own: **every non-absolute entry is
/// skipped**. On Windows an empty `PATH` entry means "the current directory", and `.`, `..` and
/// any bare relative directory resolve against the process CWD — which is not ours to trust.
/// Setlist runs git against a data folder the user may have cloned from anywhere, and
/// `SECURITY.md` promises that folder is treated as untrusted input; if the app is ever started
/// with its CWD inside such a clone, a `git.exe` committed into it must not be what we execute.
fn find_program(name: &str, path_var: &OsStr, exts: &[String]) -> Option<PathBuf> {
    for dir in std::env::split_paths(path_var) {
        if !dir.is_absolute() {
            continue;
        }
        for ext in exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Resolved once, then reused: the lookup walks the filesystem and every tab switch runs
/// several git calls. Only a success is cached, so installing git without restarting the app
/// still works.
static GIT_EXE: OnceLock<PathBuf> = OnceLock::new();

/// The absolute path to the `git` binary, or a message explaining that there isn't one.
///
/// Passing an absolute path to `Command::new` is the point. A bare `"git"` is resolved by
/// `CreateProcess`, which searches the current directory *before* `PATH` — see `find_program`.
fn git_program() -> Result<&'static Path, String> {
    if let Some(found) = GIT_EXE.get() {
        return Ok(found.as_path());
    }
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let found = find_program("git", &path_var, &executable_extensions()).ok_or_else(|| {
        "Couldn't find git on your PATH. Install it from https://git-scm.com/downloads and \
         restart Setlist — the version-control panel drives the real git binary."
            .to_string()
    })?;
    Ok(GIT_EXE.get_or_init(|| found).as_path())
}

fn git_cmd(dir: &Path, args: &[&str]) -> Result<Command, String> {
    let mut cmd = Command::new(git_program()?);
    cmd.arg("-C").arg(dir).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(cmd)
}

fn run(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let cmd = git_cmd(dir, args);
    // "Not installed" is `git_program`'s answer above, so a failure here is the spawn itself:
    // the binary was found and then couldn't be run (permissions, a broken shim, an antivirus
    // holding it). Say which of the two happened rather than blaming PATH for both.
    cmd?.output().map_err(|e| {
        let exe = git_program()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        format!("Couldn't run git at {exe}: {e}")
    })
}

/// Trimmed stdout for a command expected to succeed; Err carries stderr otherwise.
fn run_ok(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = run(dir, args)?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn is_repo(dir: &Path) -> bool {
    run(dir, &["rev-parse", "--is-inside-work-tree"])
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Refuse an operation unless `dir` is a git repo with at least one remote. A GitHub
/// Actions workflow (and a push) need a remote, so a local-only folder can't use these.
/// Errors carry the fix in plain language.
pub fn require_remote(dir: &Path) -> Result<(), String> {
    if !is_repo(dir) {
        return Err(
            "Your data folder isn't a git repository. The logger runs in GitHub Actions, so the \
             data repo has to be a git repo pushed to GitHub. Run `git init` there, then add a \
             GitHub remote and push."
                .into(),
        );
    }
    if run_ok(dir, &["remote"]).unwrap_or_default().is_empty() {
        return Err(
            "Your data repo has no git remote — it's local-only, so GitHub Actions can never run \
             the logger. Add a GitHub remote (`git remote add origin …`) and push first."
                .into(),
        );
    }
    Ok(())
}

pub fn status(dir: &Path) -> Result<RepoStatus, String> {
    read_status(dir, true)
}

/// The same read, with the remote check made optional.
///
/// Everything here is a local git command except the fetch, which is a network round trip
/// and the only slow part. `behind` is the one field that needs it. Straight after a commit
/// nothing about the remote can have changed, so that path reads the rest and skips it: the
/// panel can say what there is to push the moment the commit lands, instead of waiting on a
/// fetch to tell it something it already knows.
fn read_status(dir: &Path, fetch: bool) -> Result<RepoStatus, String> {
    if !is_repo(dir) {
        return Err(
            "Your data folder isn't a git repository. Run `git init` there (or pick a folder that \
             already is one) to use version history."
                .into(),
        );
    }

    let branch =
        run_ok(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_else(|_| "HEAD".into());
    let has_remote = !run_ok(dir, &["remote"]).unwrap_or_default().is_empty();
    let has_upstream = has_upstream(dir);
    // "Ahead" only means something when there's somewhere to push to.
    let ahead = if has_remote {
        ahead_count(dir, &branch, has_upstream)
    } else {
        0
    };
    // Fetch first: without it `behind` would only ever move after a rejected push, which is
    // exactly the moment it's too late to be useful.
    let remote_checked = fetch && has_remote && fetch_quietly(dir, &branch);
    let behind = if has_remote {
        behind_count(dir, &branch, has_upstream)
    } else {
        0
    };

    let name_set = run_ok(dir, &["config", "user.name"])
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    let email_set = run_ok(dir, &["config", "user.email"])
        .map(|s| !s.is_empty())
        .unwrap_or(false);

    let details = changes(dir)?;
    let clean = details.is_empty();
    let changes = details
        .into_iter()
        .map(|d| FileChange {
            path: d.path,
            kind: d.kind.label().into(),
            summary: d.summary,
        })
        .collect();

    Ok(RepoStatus {
        branch,
        has_remote,
        has_upstream,
        ahead,
        behind,
        remote_checked,
        clean,
        identity_ok: name_set && email_set,
        changes,
    })
}

/// Commits on HEAD not yet on the remote. Uses the upstream when set; otherwise falls back
/// to `origin/<branch>` if it exists, else treats every commit on HEAD as unpushed.
/// Refresh the remote-tracking refs so `behind` means something.
///
/// Never blocks: `status` runs at app start and on every panel open, so a fetch that stopped on
/// a credential prompt would hang the window with no way to answer it. `GIT_TERMINAL_PROMPT=0`
/// covers git's own prompt and `credential.interactive=false` covers Git Credential Manager's
/// dialog, which the env var alone does not. A refused or offline fetch is not an error here —
/// the caller reports that the refs weren't refreshed rather than failing the whole status read.
fn fetch_quietly(dir: &Path, branch: &str) -> bool {
    let remote = branch_remote(dir, branch);
    let args = [
        "-c",
        "credential.interactive=false",
        "fetch",
        "--quiet",
        &remote,
    ];
    let Ok(mut cmd) = git_cmd(dir, &args) else {
        return false;
    };
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.output().map(|o| o.status.success()).unwrap_or(false)
}

/// Commits on the remote-tracking ref that `HEAD` doesn't have — `ahead_count`'s mirror, and
/// deliberately the same shape, including falling back to `origin/<branch>` without an upstream.
/// With no remote-tracking ref at all the answer is 0: nothing is *known* to be missing.
/// Whether the current branch has an upstream configured. Both counts need it to know
/// which ref to measure against, and `pull` needs it to name one to merge.
fn has_upstream(dir: &Path) -> bool {
    run(
        dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .map(|o| o.status.success())
    .unwrap_or(false)
}

fn behind_count(dir: &Path, branch: &str, has_upstream: bool) -> u32 {
    let origin_branch = format!("origin/{branch}");
    let range = if has_upstream {
        "HEAD..@{u}".to_string()
    } else if run(dir, &["rev-parse", "--verify", "--quiet", &origin_branch])
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        format!("HEAD..{origin_branch}")
    } else {
        return 0;
    };
    run_ok(dir, &["rev-list", "--count", &range])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn ahead_count(dir: &Path, branch: &str, has_upstream: bool) -> u32 {
    let origin_branch = format!("origin/{branch}");
    let range = if has_upstream {
        "@{u}..HEAD".to_string()
    } else if run(dir, &["rev-parse", "--verify", "--quiet", &origin_branch])
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        format!("{origin_branch}..HEAD")
    } else {
        "HEAD".to_string() // no remote-tracking ref → all local commits are unpushed
    };
    run_ok(dir, &["rev-list", "--count", &range])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

#[derive(Clone, Copy)]
enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

impl ChangeKind {
    fn label(self) -> &'static str {
        match self {
            ChangeKind::Added => "added",
            ChangeKind::Modified => "modified",
            ChangeKind::Deleted => "deleted",
        }
    }
}

struct ChangeDetail {
    path: String,
    kind: ChangeKind,
    /// One-line summary for the file list.
    summary: String,
    /// Extra lines (added/removed track titles) for the commit-message body, if any.
    body: Option<String>,
    is_playlist: bool,
}

/// Split `git status --porcelain=v1 -z` output into one `(path, kind)` per changed file,
/// dropping `cache/`.
///
/// Separate from `changes` so it can be tested against payloads this platform can't produce:
/// a path holding a backslash or a `"` is ordinary on Linux and impossible on Windows, and
/// the whole reason for `-z` is that those arrive intact rather than C-quoted.
fn parse_status(porcelain: &str) -> Vec<(String, ChangeKind)> {
    let mut rows: Vec<(String, ChangeKind)> = Vec::new();
    let mut fields = porcelain.split('\0');
    while let Some(entry) = fields.next() {
        if entry.len() < 4 {
            continue; // including the empty field after the final NUL
        }
        let code = &entry[..2];
        // Columns 0-1 are the status, 2 is a space, and the rest is the path — the new one,
        // for a rename.
        let path = entry[3..].to_string();
        // A rename or copy (`R`/`C` in the index column) is followed by its source path as a
        // separate field. Nothing here wants it — `paired_renames` works moves out for itself,
        // because git only reports one as a rename once it's staged — but it has to be stepped
        // over, or it would be read as an entry of its own.
        if code.starts_with('R') || code.starts_with('C') {
            fields.next();
        }

        if path.starts_with("cache/") {
            continue;
        }

        let kind = if code.contains('D') {
            ChangeKind::Deleted
        } else if code.contains('A') || code == "??" {
            ChangeKind::Added
        } else {
            ChangeKind::Modified
        };
        rows.push((path, kind));
    }
    rows
}

/// Parse `git status --porcelain` into per-file change details, summarizing playlist edits
/// by diffing the committed (HEAD) version against the working file. Skips `cache/`.
fn changes(dir: &Path) -> Result<Vec<ChangeDetail>, String> {
    // Read raw stdout (not run_ok): porcelain encodes status in the first two columns, so
    // trimming would strip the leading space of an unstaged change and shift the path.
    //
    // `-z` is what makes the paths trustworthy. Without it, status C-quotes any path it
    // considers unusual — and a single space is enough to trigger it, so `My Notes.md` in the
    // data folder comes back as `"My Notes.md"`, escapes and all. `-z` emits the raw bytes
    // instead, NUL-terminated, and puts a rename's old path in its own field rather than
    // after a ` -> ` that a filename could contain. Nothing left to unquote or to guess at.
    let raw = run(dir, &["status", "--porcelain=v1", "-z", "-uall"])?;
    if !raw.status.success() {
        return Err(String::from_utf8_lossy(&raw.stderr).trim().to_string());
    }
    let porcelain = String::from_utf8_lossy(&raw.stdout);

    // Collect the raw rows first: pairing the two halves of a rename needs to see both before
    // either is described.
    let rows = parse_status(&porcelain);

    // A playlist file is named after its playlist, so renaming one moves it. Git only reports
    // that as a rename once it's staged; here, before any `git add`, it arrives as a delete
    // plus an untracked add. Pair the halves so the panel and the commit message describe one
    // playlist that moved rather than one removed and another appearing from nowhere.
    let moved = paired_renames(dir, &rows);

    let mut out = Vec::new();
    for (path, kind) in rows {
        if let Some(from) = moved.get(&path) {
            let (summary, body) = playlist_move(dir, from, &path);
            out.push(ChangeDetail {
                path,
                kind: ChangeKind::Modified,
                summary,
                body,
                is_playlist: true,
            });
            continue;
        }
        if moved.values().any(|from| *from == path) {
            continue; // the file it moved out of, already covered by the entry above
        }

        let is_playlist = is_playlist_path(&path);
        let (summary, body) = if is_playlist {
            playlist_change(dir, &path, kind)
        } else {
            (label_for(&path, kind), None)
        };
        out.push(ChangeDetail {
            path,
            kind,
            summary,
            body,
            is_playlist,
        });
    }
    Ok(out)
}

fn is_playlist_path(path: &str) -> bool {
    path.starts_with("playlists/") && path.ends_with(".json")
}

/// Match every added playlist file to the deleted one holding the same Spotify id: new path →
/// old path. A playlist created locally and never pushed has no id, and no committed half to
/// pair with anyway, so it stays an ordinary addition.
fn paired_renames(
    dir: &Path,
    rows: &[(String, ChangeKind)],
) -> std::collections::HashMap<String, String> {
    let mut pairs = std::collections::HashMap::new();
    let mut vacated: std::collections::HashMap<String, String> = rows
        .iter()
        .filter(|(path, kind)| matches!(kind, ChangeKind::Deleted) && is_playlist_path(path))
        .filter_map(|(path, _)| head_playlist(dir, path).map(|pf| (pf.spotify_id, path.clone())))
        .filter(|(id, _)| !id.is_empty())
        .collect();
    if vacated.is_empty() {
        return pairs;
    }
    for (path, _) in rows
        .iter()
        .filter(|(p, k)| matches!(k, ChangeKind::Added) && is_playlist_path(p))
    {
        if let Some(from) =
            working_playlist(dir, path).and_then(|pf| vacated.remove(&pf.spotify_id))
        {
            pairs.insert(path.clone(), from);
        }
    }
    pairs
}

/// Generic one-liner for non-playlist data files.
fn label_for(path: &str, kind: ChangeKind) -> String {
    let what = match path {
        "archived.json" => "Archived-playlist list",
        "pinned.json" => "Pinned-playlist list",
        "goals.json" => "Playlist mood goals",
        "history/plays.jsonl" => "Listening history",
        ".github/workflows/poll-plays.yml" => "History-logger workflow",
        "scripts/poll-plays.mjs" => "History-logger script",
        ".gitignore" => "Git ignore rules",
        _ => return format!("{} {path}", verb(kind)),
    };
    format!("{} — {}", what, kind.label())
}

fn verb(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "Add",
        ChangeKind::Modified => "Update",
        ChangeKind::Deleted => "Remove",
    }
}

fn working_playlist(dir: &Path, path: &str) -> Option<PlaylistFile> {
    std::fs::read_to_string(dir.join(path))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

fn head_playlist(dir: &Path, path: &str) -> Option<PlaylistFile> {
    run(dir, &["show", &format!("HEAD:{path}")])
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
}

/// Describe a playlist that changed file: its committed self at the old path against its
/// working self at the new one. Nothing here cares that the path moved — the interesting
/// change is the rename that caused it, which `diff_playlists` reads off the name.
fn playlist_move(dir: &Path, from: &str, to: &str) -> (String, Option<String>) {
    let (Some(head), Some(working)) = (head_playlist(dir, from), working_playlist(dir, to)) else {
        return (format!("Move {from} → {to}"), None);
    };
    let (summary, body) = diff_playlists(&head, &working);
    // `diff_playlists` compares contents and knows nothing about paths, so a file that only
    // moved comes back as "no track changes" — true of the playlist, and silent about the one
    // thing that actually happened. That is the common case here: a playlist renamed on
    // Spotify has its new name written into the old file on the next pull, and the filename
    // only catches up later, so by the time the file moves both sides already agree.
    if body.is_none() && summary.starts_with("Touch ") {
        return (format!("Move \"{}\" to {to}", working.name), None);
    }
    (summary, body)
}

/// Read a playlist file at HEAD (committed) and in the working tree, then describe the diff.
fn playlist_change(dir: &Path, path: &str, kind: ChangeKind) -> (String, Option<String>) {
    match (head_playlist(dir, path), working_playlist(dir, path)) {
        (None, Some(w)) => (
            format!("Add playlist \"{}\" ({} tracks)", w.name, w.tracks.len()),
            None,
        ),
        (Some(h), None) => (format!("Remove playlist \"{}\"", h.name), None),
        (Some(h), Some(w)) => diff_playlists(&h, &w),
        // Couldn't parse either side — fall back to a path label.
        (None, None) => (format!("{} {path}", verb(kind)), None),
    }
}

/// Describe how playlist `new` differs from `old`: a counts subject plus an added/removed
/// body. Reordering is detected among the tracks common to both and flagged, not listed.
fn diff_playlists(old: &PlaylistFile, new: &PlaylistFile) -> (String, Option<String>) {
    use std::collections::HashSet;
    let old_ids: HashSet<&str> = old.tracks.iter().map(|t| t.id.as_str()).collect();
    let new_ids: HashSet<&str> = new.tracks.iter().map(|t| t.id.as_str()).collect();

    let added: Vec<&TrackEntry> = new
        .tracks
        .iter()
        .filter(|t| !old_ids.contains(t.id.as_str()))
        .collect();
    let removed: Vec<&TrackEntry> = old
        .tracks
        .iter()
        .filter(|t| !new_ids.contains(t.id.as_str()))
        .collect();

    // Order change among the tracks present on both sides (isolates reorder from add/remove).
    let old_common: Vec<&str> = old
        .tracks
        .iter()
        .map(|t| t.id.as_str())
        .filter(|id| new_ids.contains(id))
        .collect();
    let new_common: Vec<&str> = new
        .tracks
        .iter()
        .map(|t| t.id.as_str())
        .filter(|id| old_ids.contains(id))
        .collect();
    let reordered = old_common != new_common;

    // Metadata-only changes when membership and order are unchanged.
    if added.is_empty() && removed.is_empty() && !reordered {
        if old.name != new.name {
            return (format!("Rename \"{}\" → \"{}\"", old.name, new.name), None);
        }
        if old.description != new.description {
            return (format!("Update description of \"{}\"", new.name), None);
        }
        return (format!("Touch \"{}\" (no track changes)", new.name), None);
    }

    let mut parts = Vec::new();
    if !added.is_empty() {
        parts.push(format!("+{}", added.len()));
    }
    if !removed.is_empty() {
        parts.push(format!("−{}", removed.len())); // U+2212 minus
    }
    if reordered {
        parts.push("reordered".into());
    }
    let summary = format!("\"{}\": {}", new.name, parts.join(" "));

    let mut body = String::new();
    if !added.is_empty() {
        body.push_str("Added:\n");
        body.push_str(&track_lines("  + ", &added));
    }
    if !removed.is_empty() {
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str("Removed:\n");
        body.push_str(&track_lines("  − ", &removed));
    }
    (summary, if body.is_empty() { None } else { Some(body) })
}

/// Up to 10 "<prefix><Title — Artists>" lines, then "  …and N more".
fn track_lines(prefix: &str, tracks: &[&TrackEntry]) -> String {
    const CAP: usize = 10;
    let mut s = String::new();
    for t in tracks.iter().take(CAP) {
        s.push_str(prefix);
        s.push_str(&t.title);
        if !t.artists.is_empty() {
            s.push_str(" — ");
            s.push_str(&t.artists.join(", "));
        }
        s.push('\n');
    }
    if tracks.len() > CAP {
        s.push_str(&format!("  …and {} more\n", tracks.len() - CAP));
    }
    s
}

/// Build an editable commit message from the current working-tree changes.
pub fn suggest_message(dir: &Path) -> Result<String, String> {
    let details = changes(dir)?;
    Ok(compose_message(&details))
}

fn compose_message(details: &[ChangeDetail]) -> String {
    match details.len() {
        0 => String::new(),
        1 => {
            let d = &details[0];
            match &d.body {
                Some(b) => format!("{}\n\n{}", d.summary, b.trim_end()),
                None => d.summary.clone(),
            }
        }
        _ => {
            let playlist_edits = details.iter().filter(|d| d.is_playlist).count();
            let others = details.len() - playlist_edits;
            let subject = match (playlist_edits, others) {
                (n, 0) => format!("Update {n} playlists"),
                (0, n) => format!("Update data repo ({n} changes)"),
                (p, o) => format!("Update data repo ({p} playlists, {o} other)"),
            };
            let mut body = String::new();
            for d in details {
                body.push_str(&d.summary);
                body.push('\n');
                if let Some(b) = &d.body {
                    for line in b.trim_end().lines() {
                        body.push_str("  ");
                        body.push_str(line);
                        body.push('\n');
                    }
                }
            }
            format!("{subject}\n\n{}", body.trim_end())
        }
    }
}

/// Ensure `.gitignore` excludes what `git add -A` must never pick up.
///
/// Two kinds of thing. Local-only state — the rebuildable feature cache, and staged edits,
/// which are drafts rather than a synced state worth committing. And credentials: the data
/// repo is where the history logger lives, `.env.example` documents copying a `.env` next to
/// it to run the poller locally, and that file holds the Spotify client secret and a refresh
/// token. Without this rule `commit` stages it and `push` publishes it to GitHub, with the
/// user having done nothing wrong.
///
/// Each rule is added independently, so a repo that already ignores one still gains the
/// others. No-op once all are present.
///
/// This only stops a *future* commit. A `.env` already tracked in the data repo stays tracked
/// (gitignore doesn't apply to tracked files), and its secrets are already published — the
/// fix there is to rotate them, which no change here can do.
fn ensure_ignored(dir: &Path) -> Result<(), String> {
    // Written verbatim, so a directory rule carries its own trailing slash.
    const RULES: [(&str, &str); 4] = [
        (
            "cache/",
            "# Derived audio-feature cache — rebuildable, keep out of git",
        ),
        (
            "staged/",
            "# Saved-but-unpushed edits — drafts, not a state to commit",
        ),
        (
            ".env",
            "# Spotify client secret and refresh token for the poller — never commit",
        ),
        (".env.local", "# Same, for a machine-specific override"),
    ];
    let gi = dir.join(".gitignore");
    let existing = std::fs::read_to_string(&gi).unwrap_or_default();
    let mut next = existing.clone();
    for (pattern, comment) in RULES {
        // Accept the equivalent spellings of the same rule rather than duplicating it: a repo
        // that already ignores `cache` or `/cache/` needs nothing further from us.
        let stem = pattern.trim_end_matches('/');
        let present = existing.lines().any(|l| {
            let t = l.trim();
            t == stem
                || t == format!("{stem}/")
                || t == format!("/{stem}")
                || t == format!("/{stem}/")
        });
        if present {
            continue;
        }
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(&format!("{comment}\n{pattern}\n"));
    }
    if next == existing {
        return Ok(());
    }
    std::fs::write(&gi, next).map_err(|e| format!("Couldn't update .gitignore: {e}"))
}

pub fn commit(dir: &Path, message: &str) -> Result<RepoStatus, String> {
    if !is_repo(dir) {
        return Err("Your data folder isn't a git repository.".into());
    }
    if message.trim().is_empty() {
        return Err("Commit message can't be empty.".into());
    }
    ensure_ignored(dir)?;

    let add = run(dir, &["add", "-A"])?;
    if !add.status.success() {
        return Err(format!(
            "git add failed: {}",
            String::from_utf8_lossy(&add.stderr).trim()
        ));
    }

    let out = run(dir, &["commit", "-m", message])?;
    if !out.status.success() {
        let err = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let lower = err.to_lowercase();
        if lower.contains("please tell me who you are") || lower.contains("user.name") {
            return Err(
                "Git needs an identity before it can commit. In your data repo run:\n  \
                 git config user.name \"Your Name\"\n  git config user.email \"you@example.com\""
                    .into(),
            );
        }
        if lower.contains("nothing to commit") {
            return Err("Nothing to commit — the data repo is already clean.".into());
        }
        return Err(err.trim().to_string());
    }
    // No fetch: a commit cannot have changed what the remote holds, and making someone wait
    // on the network to be told their own commit is ready to push is how "Committed" comes
    // to look like the end of the job.
    read_status(dir, false)
}

/// Files the GitHub Actions history logger commits on its own schedule. The remote almost
/// always sits a few of these commits ahead of us because it polls every 30 minutes, so a
/// push that's rejected purely for *these* is safe to absorb automatically (see `push`).
const POLLER_FILES: &[&str] = &["history/plays.jsonl"];

fn current_branch(dir: &Path) -> String {
    run_ok(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_else(|_| "HEAD".into())
}

/// The remote this branch tracks (its `branch.<b>.remote`), else the first configured remote,
/// else "origin". Used to name the remote-tracking ref for fetch/rebase.
fn branch_remote(dir: &Path, branch: &str) -> String {
    run_ok(dir, &["config", &format!("branch.{branch}.remote")])
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            run_ok(dir, &["remote"])
                .ok()
                .and_then(|s| s.lines().next().map(|l| l.to_string()))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "origin".into())
}

/// After a non-fast-forward rejection, work out whether the remote is only ahead because the
/// history logger appended to its log. Fetch, then look at the files the remote changed since
/// our common ancestor:
///   - if they're all poller files, rebase our commits on top (they touch disjoint files, so
///     this never conflicts) so the next push fast-forwards → `Ok(true)`;
///   - if the remote touched anything else, leave the tree untouched → `Ok(false)` so the
///     caller surfaces a real-divergence error.
///
/// Fetch/rebase failures return `Err`.
fn absorb_poller_commits(dir: &Path, branch: &str) -> Result<bool, String> {
    let remote = branch_remote(dir, branch);
    let remote_ref = format!("{remote}/{branch}");

    let fetched = run(dir, &["fetch", "--quiet", &remote])?;
    if !fetched.status.success() {
        return Err(format!(
            "Couldn't fetch from {remote} to reconcile with the remote:\n{}",
            String::from_utf8_lossy(&fetched.stderr).trim()
        ));
    }

    // Files the remote changed since our shared ancestor (three-dot: merge-base..remote).
    let incoming = run_ok(
        dir,
        &["diff", "--name-only", &format!("HEAD...{remote_ref}")],
    )?;
    let files: Vec<&str> = incoming
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if files.is_empty() || !files.iter().all(|f| POLLER_FILES.contains(f)) {
        return Ok(false);
    }

    // Replay our commits on top of the logger's. Autostash keeps a stray dirty working tree
    // (the app commits before pushing, so this is just belt-and-braces) from blocking it.
    let rebased = run(dir, &["rebase", "--autostash", &remote_ref])?;
    if !rebased.status.success() {
        let err = format!(
            "{}{}",
            String::from_utf8_lossy(&rebased.stdout),
            String::from_utf8_lossy(&rebased.stderr)
        );
        let _ = run(dir, &["rebase", "--abort"]);
        return Err(format!(
            "Tried to fold in the remote's listening-history commits but the rebase failed:\n{}",
            err.trim()
        ));
    }
    Ok(true)
}

/// Take the remote's commits, but only when doing so is a pointer move.
///
/// `status` already fetched (that is what `behind` is counted from), so the objects are
/// local and this is an offline operation — no credentials, nothing that can hang. The fetch
/// is repeated anyway because the panel can sit open while the logger pushes, and a stale
/// count would merge less than the user was shown.
///
/// `--ff-only` is the whole safety argument. Fast-forwarding cannot conflict and cannot lose
/// a local commit: it moves the branch to a commit that already contains ours. The moment
/// that is not true — the branches diverged, or an incoming file is one the working tree has
/// modified — git refuses and nothing has happened. The app does not merge, so a refusal is
/// reported, not worked around.
pub fn pull(dir: &Path) -> Result<PullOutcome, String> {
    if !is_repo(dir) {
        return Err("Your data folder isn't a git repository.".into());
    }
    let branch = current_branch(dir);
    fetch_quietly(dir, &branch);

    let upstream = has_upstream(dir);
    if !upstream {
        return Err(
            "This branch isn't tracking a remote branch, so there's nothing to pull from. \
             Push once to set it up."
                .into(),
        );
    }

    let behind = behind_count(dir, &branch, upstream);
    if behind == 0 {
        return Ok(PullOutcome {
            status: PullStatus::UpToDate,
            message: "Nothing to pull — you already have everything on the remote.".into(),
        });
    }

    let ahead = ahead_count(dir, &branch, upstream);
    if ahead > 0 {
        return Ok(PullOutcome {
            status: PullStatus::Refused,
            message: format!(
                "Can't pull without merging: the remote has {behind} commit{} you don't have \
                 and you have {ahead} it doesn't. Setlist only fast-forwards. Run `git pull \
                 --rebase` in your data folder to sort it out.",
                if behind == 1 { "" } else { "s" },
            ),
        });
    }

    let out = run(dir, &["merge", "--ff-only", "--quiet", "@{u}"])?;
    if out.status.success() {
        return Ok(PullOutcome {
            status: PullStatus::Pulled,
            message: format!(
                "Pulled {behind} commit{}.",
                if behind == 1 { "" } else { "s" }
            ),
        });
    }

    // The realistic refusal with no divergence: an incoming commit touches a file the working
    // tree has changed. Git names the files; committing first is what clears it, and that is
    // the button directly above this one.
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lower = stderr.to_lowercase();
    if lower.contains("local changes") || lower.contains("would be overwritten") {
        return Ok(PullOutcome {
            status: PullStatus::Refused,
            message: format!(
                "Can't pull yet — the incoming commits change files you've edited here. \
                 Commit your changes first, then pull.\n\n{}",
                stderr.trim()
            ),
        });
    }
    Err(stderr.trim().to_string())
}

pub fn push(dir: &Path) -> Result<PushOutcome, String> {
    require_remote(dir)?;
    let branch = current_branch(dir);

    // The logger may land a fresh commit between our fetch and our push, so retry a couple of
    // times — each pass re-absorbs and tries again rather than failing the user's push.
    let mut absorbed = false;
    for attempt in 0..3 {
        let has_upstream = run(
            dir,
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        )
        .map(|o| o.status.success())
        .unwrap_or(false);
        // First push of a branch with no upstream sets one so later pushes are a bare `git push`.
        let args: &[&str] = if has_upstream {
            &["push"]
        } else {
            &["push", "-u", "origin", "HEAD"]
        };

        let out = run(dir, args)?;
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        if out.status.success() {
            let message = if absorbed {
                "Pulled in new listening history from the remote, then pushed.".into()
            } else if stderr.to_lowercase().contains("up-to-date") {
                "Already up to date — nothing to push.".into()
            } else {
                "Pushed to the remote.".into()
            };
            return Ok(PushOutcome {
                pushed: true,
                message,
            });
        }

        let lower = stderr.to_lowercase();
        let rejected = lower.contains("non-fast-forward")
            || lower.contains("fetch first")
            || lower.contains("[rejected]");

        // A rejection might just be the history logger running ahead of us. Try to absorb its
        // commits and push again; only surface an error if the remote diverged on real content.
        if rejected && attempt < 2 {
            match absorb_poller_commits(dir, &branch)? {
                true => {
                    absorbed = true;
                    continue;
                }
                false => {
                    return Err(
                        "Push rejected — the remote has commits beyond the listening-history log \
                         that you don't have. Pull/rebase in a terminal (the app only \
                         auto-syncs the history log), then push again."
                            .into(),
                    );
                }
            }
        }

        let msg = if rejected {
            "Push rejected — the remote has commits you don't have. Pull/rebase in a terminal \
             (the app doesn't merge yet), then push again."
                .to_string()
        } else if lower.contains("authentication")
            || lower.contains("could not read")
            || lower.contains("permission denied")
            || lower.contains("403")
        {
            format!(
                "Push failed — couldn't authenticate to the remote. Make sure `git push` works from a \
                 terminal in this repo.\n\n{}",
                stderr.trim()
            )
        } else {
            stderr.trim().to_string()
        };
        return Err(msg);
    }

    // The loop returns on success or a terminal error; this is only reached if we somehow keep
    // racing the logger past every retry.
    Err("Push kept racing the history logger — try again in a moment.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole point of `find_program`: a relative `PATH` entry is never searched, so a
    /// `git.exe` sitting in whatever directory the app happened to be started from cannot be
    /// what we run. `""` is in the list because that is how Windows spells "the current
    /// directory" inside `PATH`, and it is the spelling most likely to be there by accident.
    ///
    /// The decoy is real and the relative entries all name readable directories, so the only
    /// thing keeping it out of the second assertion is the `is_absolute` check.
    #[test]
    fn only_absolute_path_entries_are_searched() {
        let exts = vec![".probe".to_string()];
        let dir = unique_dir("which");
        let decoy = dir.join("git.probe");
        std::fs::write(&decoy, "not really git").unwrap();

        let relative = ["", ".", "..", "src"];
        let absolute = dir.to_string_lossy().to_string();

        // Found when the directory holding it is named absolutely.
        let mut entries: Vec<String> = relative.iter().map(|s| s.to_string()).collect();
        entries.push(absolute);
        let path = std::env::join_paths(&entries).unwrap();
        assert_eq!(find_program("git", &path, &exts).as_deref(), Some(&*decoy));

        // And not found by any other spelling, even though `.` and `""` are real directories
        // this process can read.
        let relative_only = std::env::join_paths(relative).unwrap();
        assert_eq!(find_program("git", &relative_only, &exts), None);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Directory order wins over extension order, the way the OS resolves it: the first
    /// directory holding any acceptable spelling answers, rather than the whole `PATH` being
    /// swept for `.COM` before anything is tried as `.EXE`.
    #[test]
    fn the_first_directory_holding_a_match_answers() {
        let exts = vec![".com".to_string(), ".exe".to_string()];
        let first = unique_dir("which-first");
        let second = unique_dir("which-second");
        std::fs::write(first.join("git.exe"), "x").unwrap();
        std::fs::write(second.join("git.com"), "x").unwrap();

        let path = std::env::join_paths([&first, &second]).unwrap();
        assert_eq!(
            find_program("git", &path, &exts).as_deref(),
            Some(&*first.join("git.exe"))
        );
        assert_eq!(find_program("nothing-here", &path, &exts), None);

        std::fs::remove_dir_all(&first).unwrap();
        std::fs::remove_dir_all(&second).unwrap();
    }

    /// `Command::new` is only safe from the current-directory search if what it is handed is
    /// absolute, so that property belongs on the value `run` actually uses.
    #[test]
    fn the_resolved_git_is_an_absolute_file() {
        let Ok(exe) = git_program() else {
            eprintln!("skipping: git not available");
            return;
        };
        assert!(exe.is_absolute(), "{}", exe.display());
        assert!(exe.is_file(), "{}", exe.display());
    }

    #[cfg(windows)]
    #[test]
    fn a_broken_pathext_still_leaves_something_to_try() {
        // Whatever PATHEXT says, the search must end up with candidate spellings — otherwise
        // git is reported missing on a machine where it is plainly installed.
        for junk in ["", "   ", ";;;", "exe;com"] {
            assert!(
                parse_pathext(junk)
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case(".exe")),
                "PATHEXT {junk:?} left no way to find git.exe"
            );
        }
        // A real one is honoured as given, in its own order.
        assert_eq!(parse_pathext(".EXE;.CMD"), vec![".EXE", ".CMD"]);
        // Entries without a leading dot are not extensions and are dropped rather than
        // producing a candidate called "gitexe".
        assert_eq!(parse_pathext(".EXE;junk;.CMD"), vec![".EXE", ".CMD"]);
    }

    fn track(id: &str, title: &str, artist: &str) -> TrackEntry {
        TrackEntry {
            id: id.into(),
            isrc: None,
            title: title.into(),
            artists: vec![artist.into()],
            added_at: None,
            added_by: None,
            duration_ms: None,
            is_playable: None,
        }
    }

    fn playlist(name: &str, tracks: Vec<TrackEntry>) -> PlaylistFile {
        PlaylistFile {
            spotify_id: "pid".into(),
            name: name.into(),
            description: String::new(),
            snapshot_id: "snap".into(),
            last_synced: "now".into(),
            cover_url: None,
            tracks,
        }
    }

    #[test]
    fn diff_reports_added_removed_and_reorder() {
        let old = playlist(
            "Road Trip",
            vec![
                track("a", "A", "X"),
                track("b", "B", "Y"),
                track("c", "C", "Z"),
            ],
        );
        // remove b, add d, and move c before a → reorder among the common {a, c}.
        let new = playlist(
            "Road Trip",
            vec![
                track("c", "C", "Z"),
                track("a", "A", "X"),
                track("d", "D", "W"),
            ],
        );
        let (summary, body) = diff_playlists(&old, &new);
        assert_eq!(summary, "\"Road Trip\": +1 −1 reordered");
        let body = body.expect("body");
        assert!(body.contains("Added:\n  + D — W"), "{body}");
        assert!(body.contains("Removed:\n  − B — Y"), "{body}");
    }

    #[test]
    fn pure_reorder_has_no_body() {
        let old = playlist("Mix", vec![track("a", "A", "X"), track("b", "B", "Y")]);
        let new = playlist("Mix", vec![track("b", "B", "Y"), track("a", "A", "X")]);
        let (summary, body) = diff_playlists(&old, &new);
        assert_eq!(summary, "\"Mix\": reordered");
        assert!(body.is_none());
    }

    #[test]
    fn rename_detected_when_tracks_unchanged() {
        let old = playlist("Old", vec![track("a", "A", "X")]);
        let new = playlist("New", vec![track("a", "A", "X")]);
        let (summary, body) = diff_playlists(&old, &new);
        assert_eq!(summary, "Rename \"Old\" → \"New\"");
        assert!(body.is_none());
    }

    #[test]
    fn added_list_caps_at_ten() {
        let old = playlist("Big", vec![]);
        let many: Vec<TrackEntry> = (0..13)
            .map(|i| track(&format!("id{i}"), &format!("T{i}"), "A"))
            .collect();
        let new = playlist("Big", many);
        let (summary, body) = diff_playlists(&old, &new);
        assert_eq!(summary, "\"Big\": +13");
        assert!(body.unwrap().contains("…and 3 more"));
    }

    #[test]
    fn compose_single_change_uses_summary_and_body() {
        let details = vec![ChangeDetail {
            path: "playlists/x.json".into(),
            kind: ChangeKind::Modified,
            summary: "\"X\": +1".into(),
            body: Some("Added:\n  + S — A".into()),
            is_playlist: true,
        }];
        assert_eq!(compose_message(&details), "\"X\": +1\n\nAdded:\n  + S — A");
    }

    #[test]
    fn compose_multiple_changes_summarizes_subject() {
        let details = vec![
            ChangeDetail {
                path: "playlists/a.json".into(),
                kind: ChangeKind::Modified,
                summary: "\"A\": +1".into(),
                body: None,
                is_playlist: true,
            },
            ChangeDetail {
                path: "playlists/b.json".into(),
                kind: ChangeKind::Modified,
                summary: "\"B\": −1".into(),
                body: None,
                is_playlist: true,
            },
        ];
        let msg = compose_message(&details);
        assert!(msg.starts_with("Update 2 playlists\n\n"), "{msg}");
        assert!(msg.contains("\"A\": +1"));
        assert!(msg.contains("\"B\": −1"));
    }

    use std::path::PathBuf;
    use std::process::Command;

    // Both helpers go through `git_program()` rather than naming "git" bare, so the setup in
    // these tests resolves the binary exactly the way `run` does.
    fn git_available() -> bool {
        git_program()
            .and_then(|exe| {
                Command::new(exe)
                    .arg("--version")
                    .output()
                    .map_err(|e| e.to_string())
            })
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new(git_program().unwrap())
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn unique_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("setlist-git-{tag}-{nanos}"));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_playlist(dir: &Path, file: &str, name: &str, ids: &[&str]) {
        let tracks: Vec<String> = ids
            .iter()
            .map(|id| format!("{{\"id\":\"{id}\",\"title\":\"T{id}\",\"artists\":[\"A\"]}}"))
            .collect();
        let json = format!(
            "{{\"spotify_id\":\"p\",\"name\":\"{name}\",\"description\":\"\",\"snapshot_id\":\"s\",\"last_synced\":\"now\",\"tracks\":[{}]}}",
            tracks.join(",")
        );
        std::fs::create_dir_all(dir.join("playlists")).unwrap();
        std::fs::write(dir.join("playlists").join(file), json).unwrap();
    }

    #[test]
    fn a_playlist_that_moved_file_reads_as_a_rename_not_a_remove_and_an_add() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let work = unique_dir("renamed");
        git(&work, &["init", "-q"]);
        git(&work, &["config", "user.name", "Test"]);
        git(&work, &["config", "user.email", "test@example.com"]);
        write_playlist(&work, "road-trip.json", "Road Trip", &["a", "b"]);
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "init"]);

        // What a rename looks like on disk before anything is staged: the old file gone, a new
        // one carrying the same Spotify id in its place.
        std::fs::remove_file(work.join("playlists").join("road-trip.json")).unwrap();
        write_playlist(&work, "long-drives.json", "Long Drives", &["a", "b"]);

        let s = status(&work).unwrap();
        assert_eq!(
            s.changes.len(),
            1,
            "one playlist moved, not two files: {:?}",
            s.changes
        );
        assert_eq!(
            s.changes[0].summary,
            "Rename \"Road Trip\" → \"Long Drives\""
        );
        assert_eq!(s.changes[0].path, "playlists/long-drives.json");

        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn parse_status_takes_paths_verbatim_and_steps_over_a_rename_source() {
        // A real `-z` payload: NUL after every field, nothing quoted or escaped. The two
        // awkward paths are legal on Linux and impossible on Windows, which is exactly why
        // they belong in a unit test rather than in the repo-backed one below.
        let payload = concat!(
            "?? My Notes.md\0",
            "?? back\\slash.txt\0",
            "?? a\"quote.txt\0",
            "RM playlists/new.json\0playlists/old.json\0",
            "?? x -> y.txt\0",
            " D cache/audio-features.json\0",
            "?? plain.txt\0",
        );
        let rows = parse_status(payload);
        let paths: Vec<&str> = rows.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                "My Notes.md",
                "back\\slash.txt",
                "a\"quote.txt",
                // The rename's source is consumed, not mistaken for an entry of its own...
                "playlists/new.json",
                // ...so this one still lines up, `->` in the name and all.
                "x -> y.txt",
                "plain.txt", // cache/ dropped
            ]
        );
        assert!(matches!(rows[3].1, ChangeKind::Modified));
    }

    #[test]
    fn a_file_that_only_moved_says_so() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let work = unique_dir("moved");
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["config", "user.name", "Test"]);
        git(&work, &["config", "user.email", "test@example.com"]);
        // The real shape of this: the playlist was renamed on Spotify a while ago, so the new
        // name is already inside the old file. Only the filename is behind.
        write_playlist(&work, "little-dancer.json", "Dirt Tracks", &["a", "b"]);
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "init"]);

        std::fs::remove_file(work.join("playlists").join("little-dancer.json")).unwrap();
        write_playlist(&work, "dirt-tracks.json", "Dirt Tracks", &["a", "b"]);

        let s = status(&work).unwrap();
        assert_eq!(
            s.changes.len(),
            1,
            "one move, not a remove and an add: {:?}",
            s.changes
        );
        // Both sides parse to the same playlist, so the content diff has nothing to say. The
        // move is the whole change, and the message has to carry it.
        assert_eq!(
            s.changes[0].summary,
            "Move \"Dirt Tracks\" to playlists/dirt-tracks.json"
        );

        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn paths_survive_spaces_and_a_staged_rename() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let work = unique_dir("quoted");
        git(&work, &["init", "-q"]);
        git(&work, &["config", "user.name", "Test"]);
        git(&work, &["config", "user.email", "test@example.com"]);
        // A space is all it takes for `git status` to C-quote a path, and a data folder is a
        // repo people keep their own files in. Non-ASCII rides along to prove the raw bytes
        // come through, since the parser no longer sets core.quotePath.
        std::fs::write(work.join("My Notes.md"), "hi").unwrap();
        std::fs::write(work.join("café list.md"), "hi").unwrap();
        write_playlist(&work, "road-trip.json", "Road Trip", &["a"]);

        let untracked = status(&work).unwrap();
        let mut paths: Vec<&str> = untracked.changes.iter().map(|c| c.path.as_str()).collect();
        paths.sort_unstable();
        assert_eq!(
            paths,
            ["My Notes.md", "café list.md", "playlists/road-trip.json"],
            "paths came back quoted or escaped"
        );

        // A staged rename prints the old path as an extra field. Miss it and the next entry
        // read is a bare path with no status code in front of it.
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "init"]);
        git(&work, &["mv", "My Notes.md", "Some Notes.md"]);
        std::fs::write(work.join("after the rename.md"), "hi").unwrap();

        let renamed = status(&work).unwrap();
        let mut paths: Vec<&str> = renamed.changes.iter().map(|c| c.path.as_str()).collect();
        paths.sort_unstable();
        assert_eq!(
            paths,
            ["Some Notes.md", "after the rename.md"],
            "the rename's source path was read as an entry of its own"
        );

        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn end_to_end_status_commit_push() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let remote = unique_dir("remote");
        git(&remote, &["init", "--bare", "-q", "-b", "main"]);

        let work = unique_dir("work");
        git(&work, &["init", "-q"]);
        git(&work, &["config", "user.name", "Test"]);
        git(&work, &["config", "user.email", "test@example.com"]);
        // Never inherit init.defaultBranch — see remote_with_logger for what that costs.
        git(&work, &["checkout", "-q", "-B", "main"]);
        write_playlist(&work, "road.json", "Road Trip", &["a", "b"]);
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "init"]);
        git(
            &work,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&work, &["push", "-qu", "origin", "main"]);

        // Clean to start.
        let s = status(&work).unwrap();
        assert!(
            s.clean && s.has_remote && s.has_upstream && s.ahead == 0,
            "fresh: {s:?}",
            s = (s.clean, s.has_remote, s.has_upstream, s.ahead)
        );

        // Edit: add track c, remove b.
        write_playlist(&work, "road.json", "Road Trip", &["a", "c"]);
        let s = status(&work).unwrap();
        assert!(!s.clean);
        assert_eq!(s.changes.len(), 1);
        assert!(
            s.changes[0].summary.contains("Road Trip"),
            "{}",
            s.changes[0].summary
        );
        assert!(s.changes[0].summary.contains("+1"));

        let msg = suggest_message(&work).unwrap();
        assert!(msg.contains("Road Trip") && msg.contains("Added:"), "{msg}");

        // Commit, then it should be clean and one ahead.
        let s = commit(&work, &msg).unwrap();
        assert!(s.clean, "after commit should be clean");
        assert_eq!(s.ahead, 1, "one commit to push");

        // Push, then back to in sync.
        let out = push(&work).unwrap();
        assert!(out.pushed);
        let s = status(&work).unwrap();
        assert_eq!(s.ahead, 0, "pushed → not ahead");

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&remote);
    }

    /// The blocker this rule exists for: `.env.example` tells you to copy a `.env` next to
    /// the poller in your data repo, and `commit` runs `git add -A` over that repo. Without
    /// the ignore rule, one Commit + Push publishes a Spotify client secret and refresh token
    /// to GitHub. Asserted end to end, against real git, because the ignore file being right
    /// and the commit being clean are two different claims.
    #[test]
    fn a_dotenv_in_the_data_repo_is_never_committed() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let work = unique_dir("dotenv");
        git(&work, &["init", "-q"]);
        git(&work, &["config", "user.name", "T"]);
        git(&work, &["config", "user.email", "t@e.com"]);
        write_playlist(&work, "road.json", "Road Trip", &["a"]);
        std::fs::write(
            work.join(".env"),
            "SPOTIFY_CLIENT_SECRET=hunter2\nSPOTIFY_REFRESH_TOKEN=AQC-secret\n",
        )
        .unwrap();

        commit(&work, "Add Road Trip").unwrap();

        let tracked = Command::new("git")
            .arg("-C")
            .arg(&work)
            .args(["ls-files"])
            .output()
            .unwrap();
        let tracked = String::from_utf8_lossy(&tracked.stdout);
        assert!(
            !tracked.lines().any(|l| l == ".env"),
            "commit published .env — tracked files: {tracked}"
        );
        assert!(
            tracked.lines().any(|l| l == "playlists/road.json"),
            "the playlist itself should still be committed: {tracked}"
        );
        // The secret must not be anywhere in the committed tree, under any name.
        let blob = Command::new("git")
            .arg("-C")
            .arg(&work)
            .args(["grep", "-I", "hunter2", "HEAD"])
            .output()
            .unwrap();
        assert!(
            !blob.status.success(),
            "secret reached the commit: {}",
            String::from_utf8_lossy(&blob.stdout)
        );

        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn gitignore_gains_every_rule_without_disturbing_an_existing_one() {
        let dir = std::env::temp_dir().join(format!(
            "setlist-ignore-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        // A repo that already ignores the cache must still pick up the staged rule.
        std::fs::write(
            dir.join(".gitignore"),
            "cache/
",
        )
        .unwrap();
        ensure_ignored(&dir).unwrap();
        let gi = std::fs::read_to_string(dir.join(".gitignore")).unwrap();
        assert_eq!(
            gi.matches("cache/").count(),
            1,
            "cache rule duplicated: {gi}"
        );
        assert!(gi.contains("staged/"), "staged rule missing: {gi}");
        assert!(gi.contains(".env"), "credential rule missing: {gi}");

        // `/cache/` and `cache` are the same rule spelled differently — neither should be
        // duplicated, or every commit would grow the file.
        for spelling in ["/cache/", "cache", ".env.local"] {
            let dir = unique_dir("ignore-spelling");
            std::fs::write(dir.join(".gitignore"), format!("{spelling}\n")).unwrap();
            ensure_ignored(&dir).unwrap();
            let gi = std::fs::read_to_string(dir.join(".gitignore")).unwrap();
            assert_eq!(
                gi.lines().filter(|l| l.trim() == spelling).count(),
                1,
                "{spelling} duplicated: {gi}"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        // And running again changes nothing.
        let before = gi;
        ensure_ignored(&dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(".gitignore")).unwrap(),
            before
        );
    }

    #[test]
    fn commit_rejects_empty_message() {
        if !git_available() {
            return;
        }
        let work = unique_dir("emptymsg");
        git(&work, &["init", "-q"]);
        write_playlist(&work, "x.json", "X", &["a"]);
        let err = commit(&work, "   ").unwrap_err();
        assert!(err.to_lowercase().contains("empty"), "got: {err}");
        let _ = std::fs::remove_dir_all(&work);
    }

    /// Set up a bare remote with one playlist commit on `main`, plus a second working clone
    /// standing in for the GitHub Actions logger. Returns (remote, work, logger).
    /// A bare "remote", a work clone, and a second clone standing in for the history logger.
    ///
    /// Every branch name here is stated outright. `git init` without `-b` follows
    /// `init.defaultBranch`, which is `master` unless the machine says otherwise — so on a
    /// machine configured for `main` the bare repo, the work repo and the logger clone all
    /// agreed by luck, and on one that isn't (a CI runner, say) the logger committed to
    /// `master` while the work repo pushed `main`. Different branches never collide, so the
    /// push these tests exist to reject would sail through as a fast-forward and both tests
    /// would fail claiming the push "succeeded".
    fn remote_with_logger(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let remote = unique_dir(&format!("{tag}-remote"));
        git(&remote, &["init", "--bare", "-q", "-b", "main"]);

        let work = unique_dir(&format!("{tag}-work"));
        git(&work, &["init", "-q"]);
        git(&work, &["config", "user.name", "Test"]);
        git(&work, &["config", "user.email", "test@example.com"]);
        git(&work, &["checkout", "-q", "-B", "main"]);
        write_playlist(&work, "road.json", "Road Trip", &["a", "b"]);
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "init"]);
        git(
            &work,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&work, &["push", "-qu", "origin", "main"]);

        let logger = unique_dir(&format!("{tag}-logger"));
        git(
            &logger,
            &["clone", "-q", "-b", "main", remote.to_str().unwrap(), "."],
        );
        git(&logger, &["config", "user.name", "Logger"]);
        git(&logger, &["config", "user.email", "logger@example.com"]);

        (remote, work, logger)
    }

    fn append_history(dir: &Path, line: &str) {
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let path = dir.join("history").join("plays.jsonl");
        let mut s = std::fs::read_to_string(&path).unwrap_or_default();
        s.push_str(line);
        s.push('\n');
        std::fs::write(&path, s).unwrap();
    }

    #[test]
    fn push_absorbs_logger_commits() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let (remote, work, logger) = remote_with_logger("absorb");

        // The logger appends to its history log and pushes — now the remote is ahead of `work`.
        append_history(&logger, "{\"track_id\":\"a\",\"played_at\":\"t1\"}");
        git(&logger, &["add", "history/plays.jsonl"]);
        git(
            &logger,
            &["commit", "-qm", "chore(history): log recently played"],
        );
        git(&logger, &["push", "-q"]);

        // The user edits a playlist and commits, unaware of the logger's commit.
        write_playlist(&work, "road.json", "Road Trip", &["a", "c"]);
        let s = commit(&work, "Edit Road Trip").unwrap();
        assert_eq!(s.ahead, 1);

        // Push should silently fold in the logger's commit and succeed.
        let out = push(&work).unwrap();
        assert!(out.pushed, "should have pushed");
        assert!(
            out.message.to_lowercase().contains("listening history"),
            "expected a sync note, got: {}",
            out.message
        );

        // In sync, and the work tree now holds the logger's history line too.
        let s = status(&work).unwrap();
        assert_eq!(s.ahead, 0, "pushed → not ahead");
        assert!(
            work.join("history/plays.jsonl").exists(),
            "history pulled in"
        );

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&logger);
        let _ = std::fs::remove_dir_all(&remote);
    }

    #[test]
    fn push_rejects_foreign_remote_change() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let (remote, work, other) = remote_with_logger("foreign");

        // Someone (not the logger) changes a playlist on the remote.
        write_playlist(&other, "road.json", "Road Trip", &["a", "b", "z"]);
        git(&other, &["add", "-A"]);
        git(&other, &["commit", "-qm", "Add track on another machine"]);
        git(&other, &["push", "-q"]);

        // Local edit + commit, then push — the remote diverged on a real file, so don't merge.
        write_playlist(&work, "road.json", "Road Trip", &["a", "c"]);
        commit(&work, "Edit Road Trip").unwrap();
        let err = push(&work).unwrap_err();
        assert!(
            err.contains("beyond the listening-history log"),
            "expected a divergence error, got: {err}"
        );
        // The push attempt must not have moved our branch.
        assert_eq!(
            status(&work).unwrap().ahead,
            1,
            "still one local commit, unpushed"
        );

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&other);
        let _ = std::fs::remove_dir_all(&remote);
    }

    #[test]
    fn status_counts_the_commits_the_remote_has_and_we_do_not() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let (remote, work, logger) = remote_with_logger("behind");

        // Nothing has moved yet, and the work clone has just pushed.
        let fresh = status(&work).unwrap();
        assert_eq!((fresh.ahead, fresh.behind), (0, 0), "level with the remote");
        assert!(
            fresh.remote_checked,
            "a local bare remote is always reachable"
        );

        // Someone else lands a commit. The work clone has not fetched, so only status()
        // doing it for us can see this.
        append_history(&logger, r#"{"id":"t1","at":"2026-01-01T00:00:00Z"}"#);
        git(&logger, &["add", "-A"]);
        git(&logger, &["commit", "-qm", "log a play"]);
        git(&logger, &["push", "-q", "origin", "main"]);

        let s = status(&work).unwrap();
        assert_eq!(s.behind, 1, "one commit to pull");
        assert_eq!(s.ahead, 0, "and nothing of ours to push");

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&logger);
        let _ = std::fs::remove_dir_all(&remote);
    }

    /// The two counts answer different questions, and the fetch that feeds `behind` must not
    /// disturb `ahead`: advancing the remote-tracking ref adds commits that `HEAD` doesn't
    /// reach, so `@{u}..HEAD` is unchanged by it.
    #[test]
    fn a_diverged_repo_is_both_ahead_and_behind() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let (remote, work, logger) = remote_with_logger("diverged");

        append_history(&logger, r#"{"id":"t1","at":"2026-01-01T00:00:00Z"}"#);
        git(&logger, &["add", "-A"]);
        git(&logger, &["commit", "-qm", "log a play"]);
        git(&logger, &["push", "-q", "origin", "main"]);

        write_playlist(&work, "road.json", "Road Trip", &["a", "b", "c"]);
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "add a song"]);

        let s = status(&work).unwrap();
        assert_eq!((s.ahead, s.behind), (1, 1), "diverged one commit each way");

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&logger);
        let _ = std::fs::remove_dir_all(&remote);
    }

    /// Without a remote there is nothing to be behind, and nothing was checked — "0" here must
    /// not read as "up to date with somewhere".
    #[test]
    fn a_local_only_repo_is_never_behind_and_never_checked() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let work = unique_dir("noremote");
        git(&work, &["init", "-q"]);
        git(&work, &["config", "user.name", "Test"]);
        git(&work, &["config", "user.email", "test@example.com"]);
        write_playlist(&work, "x.json", "X", &["a"]);
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "init"]);

        let s = status(&work).unwrap();
        assert_eq!(s.behind, 0);
        assert!(!s.remote_checked, "no remote means nothing was checked");

        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn pull_fast_forwards_onto_the_remote() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let (remote, work, logger) = remote_with_logger("pullff");

        append_history(&logger, r#"{"id":"t1","at":"2026-01-01T00:00:00Z"}"#);
        git(&logger, &["add", "-A"]);
        git(&logger, &["commit", "-qm", "log a play"]);
        git(&logger, &["push", "-q", "origin", "main"]);

        let out = pull(&work).unwrap();
        assert_eq!(out.status, PullStatus::Pulled, "got: {}", out.message);
        assert!(
            work.join("history/plays.jsonl").exists(),
            "the logger's file is now here"
        );
        let s = status(&work).unwrap();
        assert_eq!((s.ahead, s.behind), (0, 0), "level again");

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&logger);
        let _ = std::fs::remove_dir_all(&remote);
    }

    #[test]
    fn pull_with_nothing_incoming_says_so_rather_than_failing() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let (remote, work, logger) = remote_with_logger("pullnoop");

        let out = pull(&work).unwrap();
        assert_eq!(out.status, PullStatus::UpToDate);
        assert!(
            out.message.to_lowercase().contains("nothing to pull"),
            "got: {}",
            out.message
        );

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&logger);
        let _ = std::fs::remove_dir_all(&remote);
    }

    /// The case the button exists to stay out of. Diverged is the one state a fast-forward
    /// can't express, and guessing at it is how an app loses someone's commits.
    #[test]
    fn pull_refuses_to_merge_a_diverged_branch_and_leaves_it_alone() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let (remote, work, logger) = remote_with_logger("pulldiv");

        append_history(&logger, r#"{"id":"t1","at":"2026-01-01T00:00:00Z"}"#);
        git(&logger, &["add", "-A"]);
        git(&logger, &["commit", "-qm", "log a play"]);
        git(&logger, &["push", "-q", "origin", "main"]);

        write_playlist(&work, "road.json", "Road Trip", &["a", "b", "c"]);
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-qm", "add a song"]);
        let before = run_ok(&work, &["rev-parse", "HEAD"]).unwrap();

        let out = pull(&work).unwrap();
        assert_eq!(out.status, PullStatus::Refused, "must not merge");
        assert!(
            out.message.to_lowercase().contains("merging"),
            "got: {}",
            out.message
        );
        assert_eq!(
            run_ok(&work, &["rev-parse", "HEAD"]).unwrap(),
            before,
            "a refusal changes nothing"
        );
        let s = status(&work).unwrap();
        assert_eq!((s.ahead, s.behind), (1, 1), "still diverged, untouched");

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&logger);
        let _ = std::fs::remove_dir_all(&remote);
    }
}
