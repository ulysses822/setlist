// Guards a Windows-only build break that Linux cannot reproduce, and CI's frontend job runs
// on Linux, so nothing else in the repo catches it.
//
// NTFS is case-insensitive. TypeScript resolving `./Foo` probes `Foo.ts` before `Foo.tsx`,
// and on Windows that probe matches a `foo.ts` sitting beside it — so the import silently
// lands on the wrong module and the file that should have been compiled is never pulled
// into the program at all. 0.2.6's release failed exactly this way: `HistoryStats.tsx` and
// `historyStats.ts` were the same name to Windows, and `eslint` on the release runner was
// the first gate to notice, after the bump had already merged.
//
// The file list comes from `import.meta.glob` rather than `node:fs` because `@types/node`
// is not a dependency here and adding it to type one test would put node's globals in reach
// of the app's own code. Vite resolves the pattern at transform time; nothing is imported,
// only the keys are read.

import { describe, expect, it } from "vitest";

/** Matches the extensions TypeScript probes for a bare `./Foo` import. */
const modules = import.meta.glob("./**/*.{ts,tsx,js,jsx,mjs,cjs,json}");

/** "./a/b/Foo.test.ts" -> ["./a/b", "Foo.test"], the pair Windows compares case-blind. */
function split(path: string): [dir: string, name: string] {
  const cut = path.lastIndexOf("/");
  const file = path.slice(cut + 1);
  const dot = file.lastIndexOf(".");
  return [path.slice(0, cut), file.slice(0, dot)];
}

describe("source filenames", () => {
  it("never puts two modules in one directory whose names differ only by case", () => {
    const seen = new Map<string, string[]>();
    for (const path of Object.keys(modules)) {
      const [dir, name] = split(path);
      const key = `${dir}/${name.toLowerCase()}`;
      seen.set(key, [...(seen.get(key) ?? []), path]);
    }
    const clashes = [...seen.values()].filter((paths) => paths.length > 1);
    expect(clashes).toEqual([]);
  });

  it("is actually looking at this repo's files", () => {
    // Without this, a glob that silently matched nothing would pass the test above for ever.
    expect(Object.keys(modules)).toContain("./historyStats.ts");
    expect(Object.keys(modules).length).toBeGreaterThan(20);
  });
});
