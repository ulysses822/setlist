// The "+" on a history row: pick a playlist, and the song is staged into it.
//
// A menu per row rather than a select-many toolbar, because the job it serves is reading
// down the log and picking out the occasional keeper, not processing a batch.

import { useState } from "react";
import { api, type LocalPlaylist } from "./api";
import { addTrackToPlaylist } from "./stageAdd";
import { useRateLimit } from "./rateLimit";

interface Props {
  /** The uri the log recorded. Resolved to a catalog entry before anything is written. */
  trackId: string;
  disabled?: boolean;
  /** Told what happened so the row can drop its "not in a playlist" mark and the view can
   *  say where the song went. `added` is false when the playlist already held it. */
  onDone: (playlistName: string, added: boolean) => void;
  onError: (message: string) => void;
}

export default function AddToPlaylist({ trackId, disabled = false, onDone, onError }: Props) {
  const [open, setOpen] = useState(false);
  const [lists, setLists] = useState<LocalPlaylist[] | null>(null);
  const [busy, setBusy] = useState(false);
  const { blocked } = useRateLimit();

  // Read on each open rather than once: a playlist created in the other tab should be in
  // the list without reloading anything, and this is a local file read.
  async function toggle() {
    if (open) {
      setOpen(false);
      return;
    }
    setOpen(true);
    try {
      const all = await api.listLocalPlaylists();
      setLists(
        all
          .filter((p) => !p.archived)
          // Pinned first, then by name. A long library makes the menu a scroll, and the
          // playlists worth pinning are the ones worth reaching first.
          .sort((a, b) => Number(b.pinned) - Number(a.pinned) || a.name.localeCompare(b.name))
      );
    } catch (e) {
      setOpen(false);
      onError(String(e));
    }
  }

  async function choose(pl: LocalPlaylist) {
    setBusy(true);
    try {
      const outcome = await addTrackToPlaylist(pl.file, trackId);
      setOpen(false);
      onDone(pl.name, outcome.added);
    } catch (e) {
      onError(String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <span className="row-add">
      <button
        className="lib-play add-btn"
        title={blocked ? "Spotify paused — rate-limited" : "Add to a playlist"}
        aria-label="Add to a playlist"
        disabled={disabled || blocked || busy}
        onClick={toggle}
      >
        +
      </button>
      {open && (
        <div className="kebab-menu add-menu">
          {lists === null && <span className="hint pad">Reading playlists…</span>}
          {lists?.length === 0 && <span className="hint pad">No playlists yet.</span>}
          {lists?.map((pl) => (
            <button key={pl.file} className="kebab-item" disabled={busy} onClick={() => choose(pl)}>
              {pl.pinned && <span className="add-pin">★</span>}
              <span className="add-name">{pl.name}</span>
              <span className="add-count">{pl.track_count}</span>
            </button>
          ))}
        </div>
      )}
    </span>
  );
}
