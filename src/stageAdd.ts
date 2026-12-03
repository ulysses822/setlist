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

/** What a history row knows about the song it played — all a staged entry needs. */
export interface AddableTrack {
  /** The uri the log recorded. */
  id: string;
  isrc: string | null;
  title: string;
  artists: string[];
  /** Null for a play the poller logged before it recorded lengths and the fill has not
   *  reached. The row shows a dash for the length either way, so there is nothing here the
   *  playlist is being denied. */
  duration_ms: number | null;
}

/**
 * Append `track` to `file`'s staged track list.
 *
 * Built from what the row already holds rather than read back from Spotify. Staging is a
 * local write to a local file, so a network round trip to perform one is a round trip that
 * can fail — and it did, with the add refused for the rest of a rate-limit cooldown that had
 * nothing to do with it.
 *
 * What that costs is `is_playable`, which nothing local records. It is already optional, it
 * is already absent on playlists pulled before it existed, and it is refilled the next time
 * this playlist is pulled — which it will be, because the song only reaches Spotify through a
 * send and a send ends by reading the playlist back.
 */
export async function addTrackToPlaylist(
  file: string,
  track: AddableTrack
): Promise<AddOutcome> {
  const entry: TrackEntry = {
    id: track.id,
    isrc: track.isrc,
    title: track.title,
    artists: track.artists,
    added_at: null,
    added_by: null,
    duration_ms: track.duration_ms,
    is_playable: null,
  };

  const [pf, staged] = await Promise.all([api.readPlaylist(file), api.getStaged(file)]);
  const current = staged?.tracks ?? pf.tracks;

  // By code as well as by bare id. The id a log row carries is the release that played,
  // which needn't be the release the playlist holds — resolving through Spotify used to
  // paper over that, and the code is what settles it now that nothing does.
  const code = entry.isrc?.trim().toUpperCase();
  const already = bareId(entry.id);
  const dup = current.some(
    (t) =>
      bareId(t.id) === already ||
      (code !== undefined && code !== "" && t.isrc?.trim().toUpperCase() === code)
  );
  if (dup) {
    return { added: false, entry };
  }

  await api.stagePlaylist(file, staged?.name ?? null, staged?.description ?? null, [
    ...current,
    entry,
  ]);
  return { added: true, entry };
}
