// Vendors omp's built-in themes into Tern: `dark.json`, `light.json` and every
// `defaults/*.json` from omp's theme directory, bundled as one JSON file that
// `crates/tern/src/themes.rs` embeds.
//
//   bun tools/tern/omp-themes.ts [path/to/pi]
//
// Writes `crates/tern/themes/omp.json` = { source, themes: { <name>: <theme json without $schema> } },
// names sorted, `source` the pi commit the themes came from. The pi checkout defaults to
// `OMP_SRC` or /work/pi.
import { readdirSync, readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';

const ROOT = join(import.meta.dir, '..', '..');
const PI = process.argv[2] ?? process.env.OMP_SRC ?? '/work/pi';
const DIR = join(PI, 'packages', 'tui', 'src', 'theme');
const OUT = join(ROOT, 'crates', 'tern', 'themes');

const files = [
   join(DIR, 'dark.json'),
   join(DIR, 'light.json'),
   ...readdirSync(join(DIR, 'defaults'))
      .filter(f => f.endsWith('.json'))
      .map(f => join(DIR, 'defaults', f)),
];

const themes: Record<string, unknown> = {};
for (const file of files) {
   const { $schema: _, ...theme } = JSON.parse(readFileSync(file, 'utf8'));
   if (typeof theme.name !== 'string' || typeof theme.colors !== 'object') {
      throw new Error(`${file}: not an omp theme (needs name and colors)`);
   }
   if (theme.name in themes) throw new Error(`${file}: duplicate theme ${theme.name}`);
   themes[theme.name] = theme;
}

const sorted = Object.fromEntries(Object.keys(themes).sort().map(name => [name, themes[name]]));
const head = Bun.spawnSync(['git', '-C', PI, 'rev-parse', 'HEAD']);
const source = head.success ? head.stdout.toString().trim() : 'unknown';

mkdirSync(OUT, { recursive: true });
writeFileSync(join(OUT, 'omp.json'), `${JSON.stringify({ source, themes: sorted }, null, '\t')}\n`);
console.log(`${Object.keys(sorted).length} themes from ${PI} @ ${source.slice(0, 12)}`);
