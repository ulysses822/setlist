#!/usr/bin/env node
// Rewrite the version in the five places it lives, so a release can bump itself.
//
//   node scripts/bump-version.mjs 0.2.8
//
// Five places and not one, because each tool reads its own: the installer's filename comes
// from tauri.conf.json, the app's Setup readout from package.json, and the two lockfiles
// carry a copy of their package's own version that goes stale silently. `ci.yml` has a job
// that fails when they disagree; this is what keeps them agreeing.
//
// Every edit asserts how many times it expected to match, and nothing is written until all
// five have been worked out. A version string is short enough to appear somewhere
// unintended, and a bump that quietly edited a dependency's pin, or quietly edited nothing,
// is worse than one that stops — but a bump that stops half way through would leave a tree
// no gate would pass and no human asked for.

import { readFileSync, writeFileSync } from "node:fs";

const next = process.argv[2];
if (!/^\d+\.\d+\.\d+$/.test(next ?? "")) {
  console.error(
    `usage: node scripts/bump-version.mjs <major.minor.patch>  (got ${next ?? "nothing"})`
  );
  process.exit(1);
}

const TAURI = "src-tauri/tauri.conf.json";
const current = JSON.parse(readFileSync(TAURI, "utf8")).version;
if (current === next) {
  console.error(
    `Already ${next}. Leave the version input empty to release the manifests as they stand.`
  );
  process.exit(1);
}

const planned = [];
const problems = [];

/** Plan a replacement, insisting on exactly the number of matches expected. */
function edit(path, pattern, replacement, expected) {
  const before = readFileSync(path, "utf8");
  // Counted through a global clone: `String.match` without /g returns the match and its
  // capture groups, so its length counts groups rather than occurrences.
  const counter = new RegExp(pattern.source, pattern.flags.replace("g", "") + "g");
  const hits = [...before.matchAll(counter)].length;
  if (hits !== expected) {
    problems.push(`${path}: expected ${expected} match(es) for ${counter}, found ${hits}`);
    return;
  }
  planned.push([path, before.replace(pattern, replacement)]);
}

/**
 * Plan a JSON file's field changes through the parser rather than by pattern.
 *
 * Only safe where the file already round-trips byte for byte, which is checked here rather
 * than assumed: npm writes both of these with two-space indent and a trailing newline, and
 * if that ever stops being true this should stop too rather than reformat the whole file
 * and bury the one line that mattered.
 */
function editJson(path, mutate) {
  const before = readFileSync(path, "utf8");
  const parsed = JSON.parse(before);
  if (JSON.stringify(parsed, null, 2) + "\n" !== before) {
    problems.push(`${path} no longer round-trips through JSON.stringify; edit it by pattern instead.`);
    return;
  }
  mutate(parsed);
  planned.push([path, JSON.stringify(parsed, null, 2) + "\n"]);
}

editJson("package.json", (p) => {
  p.version = next;
});
editJson("package-lock.json", (p) => {
  // Both copies: the top-level one and the root package's own entry.
  p.version = next;
  p.packages[""].version = next;
});
// Not through the parser: this file does not round-trip, and reformatting a hand-maintained
// config to change one line is not a trade worth making.
edit(TAURI, new RegExp(`"version": "${current}"`), `"version": "${next}"`, 1);
// The package's own version, which is the one ci.yml reads; a dependency pin further down
// must not be touched.
edit("src-tauri/Cargo.toml", new RegExp(`^version = "${current}"$`, "m"), `version = "${next}"`, 1);
edit(
  "src-tauri/Cargo.lock",
  new RegExp(`(name = "setlist"\\nversion = )"${current}"`),
  `$1"${next}"`,
  1
);

if (problems.length > 0) {
  for (const p of problems) console.error(`::error::${p}`);
  console.error("Nothing was written.");
  process.exit(1);
}
for (const [path, contents] of planned) writeFileSync(path, contents);
console.log(`Bumped ${current} -> ${next} across ${planned.length} files.`);
