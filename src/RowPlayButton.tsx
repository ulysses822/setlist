// The play button on a list row, which becomes a pause button while that row is the song
// that is running.
//
// One component rather than one per view because the rule is not "is this row's track the
// current one". A row shows pause only when it is current *and* the player is not paused,
// and clicking a current row has to toggle rather than restart it from the top. Five views
// each held a copy of the play half; `isPlaying` lives in the player context for the same
// reason, and this is the other half of that.
//
// The glyphs are the transport's own, not the ▶ character the rows used to carry: a text
// pause glyph renders differently in every font that has one, and several don't.

import { IcoPause, IcoPlay, useNowPlaying } from "./player";
import { RATE_LIMITED, useRateLimit } from "./rateLimit";

interface Props {
  /** The uri or bare id of this row's track. Matched the relink-aware way. */
  trackId: string;
  /** Start this row playing. Each view decides what context to start it in. */
  onPlay: () => void;
  /** Tooltip while this row is not the current track — the view's own wording for why it
   *  can or cannot be played. */
  title: string;
  disabled?: boolean;
  /** `lib-play` for list views, `t-play` inside the editor's track rows. */
  className?: string;
}

export default function RowPlayButton({
  trackId,
  onPlay,
  title,
  disabled = false,
  className = "lib-play",
}: Props) {
  const player = useNowPlaying();
  // Starting a row, and toggling one, both reach Spotify — through `playerPlay` for a row
  // that isn't current, and through the Connect command path whenever playback is on
  // another device. So a cooldown stops these the way it stops every other call, and says
  // so rather than leaving a button that looks live and does nothing.
  const { blocked } = useRateLimit();
  const current = player?.isPlaying(trackId) ?? false;
  const paused = player?.playing?.paused ?? true;
  const label = blocked ? RATE_LIMITED : current ? (paused ? "Resume" : "Pause") : title;

  return (
    <button
      className={className}
      title={label}
      aria-label={blocked ? "Playback paused — Spotify rate limit" : label}
      disabled={disabled || blocked}
      onClick={() => (current ? player?.toggle() : onPlay())}
    >
      {current && !paused ? <IcoPause /> : <IcoPlay />}
    </button>
  );
}
