// Vendors a VS Code file icon theme as Tern's file icons (the Files pane, path completions):
// every icon the theme uses as `crates/fileicons/icons/<id>.svg`, and the lookup tables
// `crates/fileicons/src/lib.rs` resolves names with as `crates/fileicons/src/table.rs`.
//
//   bun tools/tern/file-icons.ts [theme-extension-dir] [vscode-extensions-dir]
//
// The theme defaults to the newest Celestial Icons in ~/.vscode/extensions (Material Icon Theme
// with Stencil's own folder and file associations). A theme's `languageIds` reach files through
// the extensions and file names VS Code's built-in extensions give each language (a `.babelrc`
// is JSON there); those default to the macOS app's.
import {
   copyFileSync,
   existsSync,
   mkdirSync,
   readdirSync,
   readFileSync,
   rmSync,
   writeFileSync,
} from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';

const ROOT = join(import.meta.dir, '..', '..');
const OUT = join(ROOT, 'crates', 'fileicons');
const VSCODE = '/Applications/Visual Studio Code.app/Contents/Resources/app/extensions';
/** What an executable gets when nothing names it: Tern's own association. */
const EXEC = 'console';

/** A theme association map: name, extension, folder or language id → icon id. */
type Names = Record<string, string>;
type Associations = {
   fileExtensions?: Names;
   fileNames?: Names;
   folderNames?: Names;
   folderNamesExpanded?: Names;
   languageIds?: Names;
};
type Theme = Associations & {
   iconDefinitions: Record<string, { iconPath?: string }>;
   file: string;
   folder: string;
   folderExpanded: string;
   light?: Associations;
};
/** One category's icons, with the light theme's overrides of some. */
type Category = { dark: Names; light: Names };
type Language = { id: string; extensions?: string[]; filenames?: string[] };

const themeDir =
   process.argv[2] ?? newest(join(homedir(), '.vscode', 'extensions'), 'can.celestial-icons-');
const vscodeDir = process.argv[3] ?? VSCODE;

const manifest = JSON.parse(readFileSync(join(themeDir, 'package.json'), 'utf8'));
const themeFile = manifest.contributes?.iconThemes?.[0]?.path;
if (typeof themeFile !== 'string')
   throw new Error(`${themeDir}: no contributes.iconThemes[0].path`);
const themePath = join(themeDir, themeFile);
const theme: Theme = JSON.parse(readFileSync(themePath, 'utf8'));
const vscodeVersion = JSON.parse(
   readFileSync(join(vscodeDir, '..', 'package.json'), 'utf8')
).version;

const fileNames = category('fileNames');
const fileExts = category('fileExtensions');
const folders = category('folderNames');
const opens = category('folderNamesExpanded');
const languageIds = category('languageIds');
if (Object.keys(folders.dark).sort().join('/') !== Object.keys(opens.dark).sort().join('/')) {
   throw new Error(
      'folderNames and folderNamesExpanded name different folders (table.rs pairs them)'
   );
}

// Languages: a name or extension of one the theme has an icon for, unless the theme's own
// names and extensions always decide first.
const langNames = new Map<string, string>();
const langExts = new Map<string, string>();
for (const ext of readdirSync(vscodeDir).sort()) {
   const pkg = join(vscodeDir, ext, 'package.json');
   if (!existsSync(pkg)) continue;
   const languages: Language[] = JSON.parse(readFileSync(pkg, 'utf8')).contributes?.languages ?? [];
   for (const lang of languages) {
      if (!(lang.id in languageIds.dark)) continue;
      // An extension is a suffix of the name: one with a leading dot is the text after one of
      // its dots, the few without one (`language-configuration.json`) whole names; globs aside.
      for (const raw of lang.extensions ?? []) {
         const e = raw.toLowerCase();
         if (/[*?]/.test(e)) continue;
         if (e.startsWith('.')) {
            const key = e.slice(1);
            if (![key, ...extensions(key)].some(x => x in fileExts.dark) && !langExts.has(key)) {
               langExts.set(key, lang.id);
            }
         } else if (!themeNames(e) && !langNames.has(e)) {
            langNames.set(e, lang.id);
         }
      }
      for (const raw of lang.filenames ?? []) {
         const name = raw.toLowerCase();
         if (!themeNames(name) && !langNames.has(name)) langNames.set(name, lang.id);
      }
   }
}

// Icons: every one an association, a default or EXEC uses, indexed in id order.
const used = new Set<string>([theme.file, theme.folder, theme.folderExpanded, EXEC]);
for (const { dark, light } of [fileNames, fileExts, folders, opens, languageIds]) {
   for (const k in dark) used.add(dark[k]);
   for (const k in light) used.add(light[k]);
}
const ids = [...used].sort(byBytes);
const index = new Map(ids.map((id, i) => [id, i]));

rmSync(join(OUT, 'icons'), { recursive: true, force: true });
mkdirSync(join(OUT, 'icons'), { recursive: true });
for (const id of ids) {
   const path = theme.iconDefinitions[id]?.iconPath;
   if (!path) throw new Error(`${themePath}: icon ${id} is not defined`);
   if (!path.endsWith('.svg')) throw new Error(`${themePath}: icon ${id} is not an SVG (${path})`);
   if (!/^[\w.+-]+$/.test(id)) throw new Error(`${themePath}: icon id ${id} is no file name`);
   copyFileSync(join(dirname(themePath), path), join(OUT, 'icons', `${id}.svg`));
}

const out = `// @generated by tools/tern/file-icons.ts from ${manifest.displayName ?? manifest.name} ${manifest.version}
// and VS Code ${vscodeVersion}'s language associations; do not edit.

/// An icon's indexes into [\`NAMES\`] and [\`SOURCES\`]: dark, light.
pub type Pair = (u16, u16);

/// Icon ids (the theme's \`iconDefinitions\` keys), by index.
pub static NAMES: [&str; ${ids.length}] = [
${ids.map(id => `\t${rustStr(id)},\n`).join('')}];

/// Icon sources (\`icons/<id>.svg\`), by index.
pub static SOURCES: [&str; ${ids.length}] = [
${ids.map(id => `\tinclude_str!("../icons/${id}.svg"),\n`).join('')}];

/// A file nothing names (\`file\`).
pub const FILE: Pair = ${pair(theme.file)};
/// An executable nothing names.
pub const EXEC: Pair = ${pair(EXEC)};
/// A folder nothing names (\`folder\`).
pub const FOLDER: Pair = ${pair(theme.folder)};
/// An open folder nothing names (\`folderExpanded\`).
pub const FOLDER_OPEN: Pair = ${pair(theme.folderExpanded)};

${table('/// `fileNames`, by lowercased name.', 'FILE_NAMES', 'Pair', themeRows(fileNames))}
${table('/// `fileExtensions`, by lowercased extension (no leading dot).', 'FILE_EXTS', 'Pair', themeRows(fileExts))}
${table('/// Names VS Code gives a language the theme has an icon for (`languageIds`).', 'LANG_NAMES', 'Pair', langRows(langNames))}
${table('/// Extensions (no leading dot) VS Code gives a language the theme has an icon for.', 'LANG_EXTS', 'Pair', langRows(langExts))}
${table('/// `folderNames` and `folderNamesExpanded`, by lowercased name: closed, open.', 'FOLDERS', '(Pair, Pair)', folderRows())}`;
writeFileSync(join(OUT, 'src', 'table.rs'), out);

console.log(
   `${ids.length} icons, ${Object.keys(fileNames.dark).length} names, ${Object.keys(fileExts.dark).length} extensions, ` +
      `${langNames.size + langExts.size} by language, ${Object.keys(folders.dark).length} folders → ${OUT}`
);

/** Theme category `key` with its keys lowercased, as VS Code matches them; light overrides only. */
function category(key: keyof Associations): Category {
   const lower = (names: Names | undefined, what: string) => {
      const out: Names = {};
      for (const k in names) {
         const lc = k.toLowerCase();
         if (lc in out && out[lc] !== names[k]) throw new Error(`${what}: ${lc} names two icons`);
         out[lc] = names[k];
      }
      return out;
   };
   const dark = lower(theme[key], key);
   const light = lower(theme.light?.[key], `light.${key}`);
   for (const k in light) {
      if (!(k in dark))
         throw new Error(`light.${key}: ${k} has no dark icon (table.rs pairs them)`);
   }
   return { dark, light };
}

/** The text after each of `name`'s dots, longest first: VS Code's extensions of a name. */
function extensions(name: string): string[] {
   return [...name.matchAll(/\./g)].map(m => name.slice(m.index + 1)).filter(ext => ext !== '');
}

/** Whether the theme's own `fileNames` or `fileExtensions` decide `name`'s icon. */
function themeNames(name: string): boolean {
   return name in fileNames.dark || extensions(name).some(ext => ext in fileExts.dark);
}

/** Icons `dark` and `light` as a Rust `Pair` of indexes. */
function pair(dark: string, light = dark): string {
   const [d, l] = [dark, light].map(id => {
      const i = index.get(id);
      if (i === undefined) throw new Error(`icon ${id} was not collected`);
      return i;
   });
   return `(${d}, ${l})`;
}

function* themeRows({ dark, light }: Category): Generator<[string, string]> {
   for (const k in dark) yield [k, pair(dark[k], light[k])];
}

function* langRows(langs: Map<string, string>): Generator<[string, string]> {
   for (const [k, lang] of langs) yield [k, pair(languageIds.dark[lang], languageIds.light[lang])];
}

function* folderRows(): Generator<[string, string]> {
   for (const k in folders.dark) {
      yield [
         k,
         `(${pair(folders.dark[k], folders.light[k])}, ${pair(opens.dark[k], opens.light[k])})`,
      ];
   }
}

/** A Rust static `name: [(&str, type); N]` of `rows` (key, value), sorted by key. */
function table(doc: string, name: string, type: string, rows: Iterable<[string, string]>): string {
   const sorted = [...rows].sort(([a], [b]) => byBytes(a, b));
   const lines = sorted.map(([key, value]) => `\t(${rustStr(key)}, ${value}),\n`).join('');
   return `${doc}\npub static ${name}: [(&str, ${type}); ${sorted.length}] = [\n${lines}];\n`;
}

function rustStr(s: string): string {
   if (/[\u0000-\u001f\u007f]/.test(s))
      throw new Error(`control character in ${JSON.stringify(s)}`);
   return `"${s.replaceAll('\\', '\\\\').replaceAll('"', '\\"')}"`;
}

/** The newest `prefix*` extension directory in `dir`. */
function newest(dir: string, prefix: string): string {
   const found = readdirSync(dir)
      .filter(name => name.startsWith(prefix))
      .sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
   const last = found.at(-1);
   if (!last) throw new Error(`no ${prefix}* in ${dir}: pass the theme extension's directory`);
   return join(dir, last);
}

/** Rust's `str` order (bytes), which the tables' binary searches rely on. */
function byBytes(a: string, b: string): number {
   return Buffer.compare(Buffer.from(a), Buffer.from(b));
}
