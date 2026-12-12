/**
 * How long a Spotify login has left.
 *
 * Since 18 June 2026 a refresh token expires six months after the authorization that minted
 * it. The clock runs from that authorization and refreshing does not extend it, so a login
 * used every day dies on the same date as one never touched. Spotify puts no issuance
 * timestamp on the token, which is why `config.rs` writes down when the login happened —
 * this turns that into something to say.
 *
 * The point is a nudge well before the deadline, not a countdown. The app half of this is
 * self-announcing anyway: an expired login means the next action fails and Setlist says to
 * reconnect. It is the history logger that needs the warning, because it runs unattended in
 * GitHub Actions and the only sign of its token dying is a failing job nobody is watching.
 */

/**
 * Six months, as days.
 *
 * An approximation, deliberately: six calendar months is 181 to 184 days depending on which
 * six, and Spotify documents the lifetime as "6 months" without saying how it rounds. 183 is
 * the middle of that range, so the estimate is at worst a day or two out either way — which
 * is immaterial for a warning that fires three weeks ahead.
 */
export const LIFETIME_DAYS = 183;

/** How far ahead to start saying something. */
const WARN_WITHIN_DAYS = 21;

const DAY_MS = 86_400_000;

export type TokenLife =
  /** No recorded authorization: a login from before Setlist tracked this. */
  | { kind: "unknown" }
  | { kind: "ok"; daysLeft: number }
  | { kind: "soon"; daysLeft: number }
  /** The estimate has run out. Said as "due" rather than "expired" on purpose — see below. */
  | { kind: "due" };

/**
 * `authorizedAt` is unix *seconds* (what the backend stores); `now` is unix *milliseconds*
 * (what `Date.now()` gives). Different units because each side is passing on what it was
 * handed rather than converting twice.
 *
 * Never reports "expired", only "due". The lifetime here is an estimate of Spotify's rule,
 * and the only authority on whether a token is dead is Spotify answering `invalid_grant`.
 * Telling someone their working login has expired would be worse than saying nothing.
 */
export function tokenLife(authorizedAt: number | null, now: number): TokenLife {
  if (authorizedAt === null) return { kind: "unknown" };

  const elapsedDays = (now - authorizedAt * 1000) / DAY_MS;
  const daysLeft = Math.ceil(LIFETIME_DAYS - elapsedDays);

  if (daysLeft <= 0) return { kind: "due" };
  if (daysLeft <= WARN_WITHIN_DAYS) return { kind: "soon", daysLeft };
  return { kind: "ok", daysLeft };
}

/**
 * One sentence for the Setup tab, or `null` when there is nothing worth saying.
 *
 * `ok` and `unknown` both return null: a login with months left is not news, and a login
 * from before this was recorded may be perfectly healthy. Reporting either would be noise on
 * a screen that is already a list of steps.
 */
export function expiryNote(life: TokenLife): string | null {
  switch (life.kind) {
    case "due":
      return "This login is past six months old, so Spotify may ask you to reconnect.";
    case "soon":
      return `This login expires in about ${life.daysLeft} ${
        life.daysLeft === 1 ? "day" : "days"
      }. Spotify expires every login six months after you grant it.`;
    default:
      return null;
  }
}
