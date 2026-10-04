#!/usr/bin/env bun
/**
 * Keeps product changelogs in release shape and cuts their releases.
 *
 *   bun tools/build/changelog.ts fix [--check | --dry-run] [--since REF] [CHANGELOG...]
 *   bun tools/build/changelog.ts cut [--since REF] CHANGELOG VERSION
 *
 * A changelog is a preamble, `## Unreleased`, then one `## <version>` section
 * per release, newest first, its bullets optionally grouped under
 * `### <kind>` headings (crates/tern/src/changelog.rs reads them; CI publishes
 * a version's section with its build). Its product is its directory's name:
 * crates/tern/CHANGELOG.md is released by `tern-v*` tags.
 *
 * `fix` (`bun run fix:changelog`; every crates/<product>/CHANGELOG.md by
 * default) diffs each changelog against its product's newest tag (`--since`
 * overrides) and
 * - moves bullets added to a released section since then into Unreleased,
 *   under the same kind, since no release shipped them; bullets that were
 *   only moved or reworded, or came with a new `## ` section, stay;
 * - drops Unreleased bullets a released section already holds verbatim;
 * - merges duplicate kinds, removes empty ones, orders Unreleased's kinds by
 *   {@link KINDS} and the releases newest first, and removes blank lines
 *   between bullets.
 * It opens an empty Unreleased when there is none. `--check` exits 1 when a
 * changelog would change; `--dry-run` reports without writing.
 *
 * `cut` fixes CHANGELOG, retitles Unreleased `## VERSION` under a new, empty
 * Unreleased and prints the release's section; tools/build/release.sh runs it
 * before committing the notes and tagging. A `## VERSION` already there (cut
 * before) stays as it is while Unreleased is empty.
 */
import { realpath } from 'node:fs/promises';
import { basename, dirname, relative, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { $, Glob } from 'bun';

/** The section collecting the next release's notes. */
const UNRELEASED = 'Unreleased';
/** Unreleased's `### <kind>` order; other kinds follow in their own order. */
const KINDS: readonly string[] = ['Breaking Changes', 'Added', 'Changed', 'Fixed', 'Removed'];
/** A release title, `MAJOR.MINOR.PATCH[-PRE][+BUILD]`, as release.sh accepts versions. */
const VERSION = /^\d+\.\d+\.\d+([-+][0-9A-Za-z.+-]*)?$/;

/** A changelog line; `at` is its 1-based number in the parsed file, 0 for lines the fixer adds. */
interface Line {
   text: string;
   at: number;
}

/** A bullet: its `- ` line, then every line up to the next bullet. */
type Bullet = [Line, ...Line[]];

/** A `### <kind>` heading and its lines; kind `''` holds a section's lines before its first heading. */
interface Group {
   kind: string;
   lines: Line[];
}

/** A `## <title>` section. */
interface Section {
   title: string;
   groups: Group[];
}

/** A parsed changelog: the lines before its first section, then its sections. */
interface Changelog {
   preamble: Line[];
   sections: Section[];
}

/** How many of each repair {@link fix} made. */
interface Fixes {
   promoted: number;
   dropped: number;
   merged: number;
   emptied: number;
}

const isBullet = (text: string) => text.trimStart().startsWith('- ');

/** `lines` without its leading and trailing blank lines. */
function trim(lines: readonly Line[]): Line[] {
   const start = lines.findIndex(line => line.text.trim() !== '');
   const end = lines.findLastIndex(line => line.text.trim() !== '');
   return start < 0 ? [] : lines.slice(start, end + 1);
}

/** The bullets in `lines`; lines before the first belong to none. */
function bullets(lines: readonly Line[]): Bullet[] {
   const out: Bullet[] = [];
   for (const line of lines) {
      if (isBullet(line.text)) out.push([line]);
      else out.at(-1)?.push(line);
   }
   return out;
}

/** A bullet's identity: its text without surrounding blank lines. */
const key = (bullet: readonly Line[]) =>
   trim(bullet)
      .map(line => line.text)
      .join('\n');

/** `lines` without the lines of `gone`. */
function without(lines: readonly Line[], gone: readonly Bullet[]): Line[] {
   const drop = new Set(gone.flat());
   return lines.filter(line => !drop.has(line));
}

function parse(content: string): Changelog {
   const log: Changelog = { preamble: [], sections: [] };
   let lines = log.preamble;
   let current: Section | undefined;
   const texts = content.replace(/\r\n?/g, '\n').replace(/\n$/, '').split('\n');
   for (const [index, text] of texts.entries()) {
      if (/^## \S/.test(text)) {
         lines = [];
         current = { title: text.slice(3).trim(), groups: [{ kind: '', lines }] };
         log.sections.push(current);
      } else if (current && /^###\s+\S/.test(text)) {
         lines = [];
         current.groups.push({ kind: text.replace(/^###\s+/, '').trim(), lines });
      } else {
         lines.push({ text, at: index + 1 });
      }
   }
   return log;
}

function render(log: Changelog): string {
   const out = trim(log.preamble).map(line => line.text);
   if (out.length > 0) out.push('');
   for (const { title, groups } of log.sections) {
      out.push(`## ${title}`);
      for (const { kind, lines } of groups) {
         const body = trim(lines).map(line => line.text);
         if (body.length > 0) out.push('', ...(kind ? [`### ${kind}`, ''] : []), ...body);
      }
      out.push('');
   }
   while (out.at(-1) === '') out.pop();
   return `${out.join('\n')}\n`;
}

/** Whether `section` holds any line. */
const hasNotes = (section: Section | undefined) =>
   section?.groups.some(group => trim(group.lines).length > 0) ?? false;

/** Drops the blank lines between bullets when `lines` holds nothing else before them. */
function compact(lines: readonly Line[]): Line[] {
   const trimmed = trim(lines);
   if (!isBullet(trimmed[0]?.text ?? '')) return trimmed;
   return bullets(trimmed).flatMap(bullet => trim(bullet));
}

function kindRank(kind: string): number {
   if (!kind) return -1;
   const at = KINDS.indexOf(kind);
   return at < 0 ? KINDS.length : at;
}

/** Unreleased first, then releases newest first, then titles that are no version. */
function order(log: Changelog): void {
   const rank = ({ title }: Section) => (title === UNRELEASED ? 0 : VERSION.test(title) ? 1 : 2);
   log.sections.sort(
      (a, b) => rank(a) - rank(b) || (rank(a) === 1 ? Bun.semver.order(b.title, a.title) : 0)
   );
}

/**
 * Repairs `log` in place (module docs); `added` holds the line numbers of the
 * bullets {@link addedBullets} found added since the last release.
 */
function fix(log: Changelog, added: ReadonlySet<number>): Fixes {
   const fixes: Fixes = { promoted: 0, dropped: 0, merged: 0, emptied: 0 };
   let unreleased = log.sections.find(({ title }) => title === UNRELEASED);
   if (!unreleased) {
      unreleased = { title: UNRELEASED, groups: [] };
      log.sections.unshift(unreleased);
   }
   const released = log.sections
      .filter(({ title }) => title !== UNRELEASED)
      .flatMap(({ groups }) => groups);

   const shipped = new Set(released.flatMap(({ lines }) => bullets(lines)).map(key));
   for (const group of unreleased.groups) {
      const dupes = bullets(group.lines).filter(bullet => shipped.has(key(bullet)));
      group.lines = without(group.lines, dupes);
      fixes.dropped += dupes.length;
   }

   for (const group of released) {
      const moved = bullets(group.lines).filter(([first]) => added.has(first.at));
      if (moved.length === 0) continue;
      group.lines = without(group.lines, moved);
      let target = unreleased.groups.findLast(({ kind }) => kind === group.kind);
      if (!target) {
         target = { kind: group.kind, lines: [] };
         unreleased.groups.push(target);
      }
      for (const bullet of moved) {
         const there = bullets(target.lines).some(other => key(other) === key(bullet));
         if (!there) target.lines.push({ text: '', at: 0 }, ...bullet);
      }
      fixes.promoted += moved.length;
   }

   for (const section of log.sections) {
      const groups = new Map<string, Line[]>();
      for (const { kind, lines } of section.groups) {
         const kept = trim(lines);
         const same = groups.get(kind);
         if (kept.length === 0) {
            if (kind) fixes.emptied++;
         } else if (same) {
            same.push({ text: '', at: 0 }, ...kept);
            fixes.merged++;
         } else {
            groups.set(kind, kept);
         }
      }
      section.groups = [...groups].map(([kind, lines]) => ({ kind, lines: compact(lines) }));
      if (section.title === UNRELEASED) {
         section.groups.sort((a, b) => kindRank(a.kind) - kindRank(b.kind));
      }
   }
   order(log);
   return fixes;
}

/**
 * Retitles a fixed `log`'s Unreleased `## version` under a new, empty
 * Unreleased and returns the release; a `## version` cut before is returned
 * as it is.
 *
 * Fails when Unreleased is empty and no `## version` exists, when both hold
 * notes, or when the `## version` there is empty.
 */
function cut(log: Changelog, version: string): Section {
   const unreleased = log.sections.find(({ title }) => title === UNRELEASED);
   const release = log.sections.find(({ title }) => title === version);
   if (release) {
      if (hasNotes(unreleased)) {
         fail(`both ## ${UNRELEASED} and ## ${version} hold notes; merge them into one`);
      }
      if (!hasNotes(release)) fail(`## ${version} holds no notes`);
      return release;
   }
   if (!unreleased || !hasNotes(unreleased)) {
      fail(`## ${UNRELEASED} holds no notes to release as ${version}`);
   }
   unreleased.title = version;
   log.sections.unshift({ title: UNRELEASED, groups: [] });
   order(log);
   return unreleased;
}

/**
 * The new-file line numbers of the bullets a one-file `--unified=0` diff
 * adds, leaving out moves (a removed bullet with the same text), rewordings
 * (a removed bullet in the same hunk) and the notes of a section the same
 * hunk adds (its `## ` heading).
 */
function addedBullets(diff: string): Set<number> {
   interface Change {
      text: string;
      hunk: number;
      paired: boolean;
   }
   const adds: (Change & { line: number })[] = [];
   const removes: Change[] = [];
   const headed = new Set<number>();
   let hunk = -1;
   let line = 0;
   for (const raw of diff.split('\n')) {
      const header = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(raw);
      if (header) {
         hunk++;
         line = Number(header[1]);
         continue;
      }
      if (hunk < 0) continue;
      const text = raw.slice(1);
      if (raw.startsWith('+')) {
         if (text.startsWith('## ')) headed.add(hunk);
         if (isBullet(text)) adds.push({ text: text.trim(), hunk, line, paired: false });
         line++;
      } else if (raw.startsWith('-')) {
         if (isBullet(text)) removes.push({ text: text.trim(), hunk, paired: false });
      } else if (raw.startsWith(' ')) {
         line++;
      }
   }

   for (const add of adds) {
      const move = removes.find(remove => !remove.paired && remove.text === add.text);
      if (move) move.paired = add.paired = true;
   }
   const rewords = new Map<number, number>();
   for (const remove of removes) {
      if (!remove.paired) rewords.set(remove.hunk, (rewords.get(remove.hunk) ?? 0) + 1);
   }
   const lines = new Set<number>();
   for (const add of adds) {
      if (add.paired || headed.has(add.hunk)) continue;
      const left = rewords.get(add.hunk) ?? 0;
      if (left > 0) rewords.set(add.hunk, left - 1);
      else lines.add(add.line);
   }
   return lines;
}

function fail(message: string): never {
   console.error(`changelog: ${message}`);
   process.exit(1);
}

/** The repairs in `fixes`, `''` for none. */
function describe(fixes: Fixes): string {
   const counts: [number, string][] = [
      [fixes.promoted, 'released bullet(s) moved to Unreleased'],
      [fixes.dropped, 'Unreleased duplicate(s) of released bullets dropped'],
      [fixes.merged, 'duplicate kind(s) merged'],
      [fixes.emptied, 'empty kind(s) removed'],
   ];
   return counts
      .filter(([count]) => count > 0)
      .map(([count, what]) => `${count} ${what}`)
      .join(', ');
}

const root = (await $`git rev-parse --show-toplevel`.text()).trim();

/** A changelog fixed in memory, with what it held on disk. */
interface Loaded {
   path: string;
   before: string;
   log: Changelog;
   fixes: Fixes;
   since: string | undefined;
}

/** Reads and fixes `file`, diffing it against `since` or its product's newest tag. */
async function load(file: string, since: string | undefined): Promise<Loaded> {
   // Real paths: git's top level has its symlinks resolved.
   const path = relative(root, await realpath(file));
   const tags = `${basename(dirname(path))}-v*`;
   since ??=
      (
         await $`git -C ${root} -c versionsort.suffix=- tag --list ${tags} --sort=-v:refname`.text()
      ).split('\n')[0] || undefined;
   // Patience anchors on unique lines such as the `## ` headings, so a bullet
   // added under a release keeps out of the hunk of a section added above it;
   // a user's `diff.algorithm = histogram` can merge the two.
   const flags = ['--unified=0', '--diff-algorithm=patience', '--no-color', '--no-ext-diff'];
   const diff = since ? await $`git -C ${root} diff ${flags} ${since} -- ${path}`.text() : '';
   const before = await Bun.file(resolve(root, path)).text();
   const log = parse(before);
   return { path, before, log, fixes: fix(log, addedBullets(diff)), since };
}

const { positionals, values } = parseArgs({
   allowPositionals: true,
   options: {
      check: { type: 'boolean', default: false },
      'dry-run': { type: 'boolean', default: false },
      since: { type: 'string' },
   },
});
const [command, ...args] = positionals;

if (command === 'fix') {
   const files =
      args.length > 0
         ? args
         : await Array.fromAsync(new Glob('crates/*/CHANGELOG.md').scan({ cwd: root, absolute: true }));
   const write = !values.check && !values['dry-run'];
   let changed = 0;
   for (const file of files.toSorted()) {
      const { path, before, log, fixes, since } = await load(file, values.since);
      const after = render(log);
      if (after === before) continue;
      changed++;
      if (write) await Bun.write(resolve(root, path), after);
      const what = describe(fixes) || 'reformatted';
      console.log(`${path}: ${what}${since ? ` since ${since}` : ''}${write ? '' : ' (not written)'}`);
   }
   if (changed === 0) console.log('Changelogs already clean.');
   if (values.check && changed > 0) process.exit(1);
} else if (command === 'cut' && args.length === 2) {
   const [file = '', version = ''] = args;
   if (!VERSION.test(version)) fail(`${version} is not a version (MAJOR.MINOR.PATCH[-PRE][+BUILD])`);
   const { path, before, log, fixes, since } = await load(file, values.since);
   const release = cut(log, version);
   const after = render(log);
   if (after !== before) await Bun.write(resolve(root, path), after);
   const fixed = describe(fixes);
   if (fixed) console.log(`${path}: ${fixed}${since ? ` since ${since}` : ''}`);
   console.log(render({ preamble: [], sections: [release] }));
} else {
   console.error(
      'usage: bun tools/build/changelog.ts fix [--check | --dry-run] [--since REF] [CHANGELOG...]\n' +
         '       bun tools/build/changelog.ts cut [--since REF] CHANGELOG VERSION'
   );
   process.exit(2);
}
