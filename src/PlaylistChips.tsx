// The playlist chips closing a song row in the All songs and Stale tracks lists.
//
// Capped to one line, and that is the whole point of the component. Letting them wrap made
// the row height swing between 26px and 46px depending on how many playlists a song happened
// to be in, which read as a ragged list rather than a table. A fixed number of chips plus a
// count keeps every row the same height.
//
// One chip, because two is not a width that holds. At the 880 floor the column is about
// 96px, and two chips sharing it crush to 18px each — narrower than the ellipsis. Fitting
// chips to the measured column would mean observing the width of every row, which is a lot
// of machinery for a second chip at wide windows. The count is never a silent truncation: it
// says how many more there are, and names them on hover.

/** One playlist a song appears in. */
export interface ChipTarget {
  file: string;
  name: string;
}

const VISIBLE = 1;

export default function PlaylistChips({
  playlists,
  onOpen,
  titleFor,
}: {
  playlists: ChipTarget[];
  /** Open that playlist in the editor, centred on the row's track. */
  onOpen: (file: string) => void;
  /** The chip's tooltip, which differs by view: one offers a look, the other a removal. */
  titleFor: (name: string) => string;
}) {
  const shown = playlists.slice(0, VISIBLE);
  const rest = playlists.slice(VISIBLE);
  return (
    <span className="lib-in">
      {shown.map((p) => (
        <button
          key={p.file}
          className="lib-chip"
          onClick={() => onOpen(p.file)}
          title={titleFor(p.name)}
        >
          {p.name}
        </button>
      ))}
      {rest.length > 0 && (
        <span className="lib-chip chip-more" title={rest.map((p) => p.name).join(", ")}>
          +{rest.length}
        </span>
      )}
    </span>
  );
}
