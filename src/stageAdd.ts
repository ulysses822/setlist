// Put a song the History tab is showing into a playlist, without leaving the tab.
//
// It stages, it does not send. A playlist file is the last-synced mirror and edits live in
// `staged/` until a deliberate Send — that is the app's central promise, and an "add" that
// quietly reached Spotify would break it. So this writes the same staged file the editor
// writes, and the song reaches Spotify when the user sends that playlist.
//
// Nothing here touches the editor's in-memory draft, the way Library's own `restage` has
// to. It doesn't need to: App renders a different tree per tab, so Library is unmounted
// while History is on screen and re-reads from disk when it comes back.
//
// Named stageAdd rather than addToPlaylist so it does not sit beside AddToPlaylist.tsx,
// differing only by a capital — on Windows that pair silently resolves to the wrong file.
// `fileNames.test.ts` caught this one on the first run after the file was written, which is
// what it is for.

import { api, type TrackEntry } from "./api";
import { bareId } from "./metricsCalc";

export interface AddOutcome {
  /** False when the playlist already held the song and nothing was written. */
  added: boolean;
  entry: TrackEntry;
}

/**
 * Append `trackId` to `file`'s staged track list.
 *
 * The id is resolved through Spotify rather than used as given. The log records the uri
 * that played, which for a relinked track is a market-specific release; `track_entry` goes
 * through the same `entry_from` a pull uses, which stores `linked_from` — the catalog id
 * every playlist file references. Writing the logged id straight into a playlist would put
 * an id there that nothing else in the data folder agrees with.
 */
export async function addTrackToPlaylist(file: string, trackId: string): Promise<AddOutcome> {
  const entry = await api.trackEntry(trackId);
  const [pf, staged] = await Promise.all([api.readPlaylist(file), api.getStaged(file)]);
  const current = staged?.tracks ?? pf.tracks;

  // By bare id, so a playlist holding the catalog release is not given the relinked one
  // beside it — which is exactly the duplicate the doctor would flag later.
  const already = bareId(entry.id);
  if (current.some((t) => bareId(t.id) === already)) {
    return { added: false, entry };
  }

  await api.stagePlaylist(file, staged?.name ?? null, staged?.description ?? null, [
    ...current,
    entry,
  ]);
  return { added: true, entry };
}
