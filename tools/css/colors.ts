#!/usr/bin/env bun
// Modernizes the color idioms of the native stylesheets, in place.
//
//   bun tools/css/colors.ts [--check] <sheet.css>…
//
// Pass every sheet of the cascade in one call: the theme-twin fold reads all
// of them to find rules that could contest a fold.
//
// 1. Triplet tokens: `rgba(var(--x-rgb),a)` / `rgb(var(--x-rgb))`, the
//    pre-relative-color way to tint a token, become
//    `rgb(from var(--x) r g b/a%)` / `var(--x)` on the color token itself
//    (`TRIPLETS` maps each `--x-rgb` to its color token), and a
//    `--x-rgb:r,g,b` definition becomes `--x:#rrggbb` (`DROP` lists the
//    definitions whose color token already exists).
// 2. Pasted token values (`rgba(229,72,77,.08)`, `#e5484d`) become the token
//    (`rgb(from var(--bad) r g b/8%)`, `var(--bad)`), light values in plain
//    rules and dark values in `[data-theme=dark]` rules (`LITERALS`). Custom
//    property definitions keep their literals (lane and ANSI palettes are
//    mirrored in Rust).
// 3. Theme twins: a `[data-theme=dark] S{…}` (or `[data-theme=light] S{…}`)
//    rule after `S{…}` folds into it as `light-dark(light, dark)` wherever
//    the two values have the same shape and differ only in color slots; what
//    does not fold stays in the twin, and an emptied twin is removed. A fold
//    lowers the dark rule's specificity by one class, so a rule anywhere in
//    the cascade that declares the same property, sits in that specificity
//    gap (above the base's, up to the twin's; strictly below the twin's when
//    it comes later) and could style the same elements (its subject shares a
//    component class, tag, id or attribute with the base's, on the same
//    pseudo-element) used to lose to the twin in one theme only; the fold is
//    still made (that was an accident of the twin's extra attribute, which
//    authors compensated with a twin of their own on the contesting rule
//    where it showed) and the rule is reported as CONTESTED for review unless
//    it has such a compensating twin. Pass the sheets in cascade order (kit,
//    termview, surface, editor, then the apps') so "earlier" and "later" mean
//    what the engine sees.
//
// Setup: `bun install --cwd tools/css`.
import { readFileSync, writeFileSync } from "node:fs";
import postcss, { type ChildNode, type Container, type Declaration, type Rule } from "postcss";
import selectorParser from "postcss-selector-parser";

/** `--x-rgb` triplet tokens and the color tokens they stood for. */
const TRIPLETS: Record<string, string> = {
	"--accent-rgb": "--accent",
	"--live-rgb": "--live",
	"--ink-pen-rgb": "--ink-pen",
	"--sf-accent-rgb": "--sf-accent",
	"--sf-ok-rgb": "--sf-ok",
	"--sf-warn-rgb": "--sf-warn",
	"--sf-bad-rgb": "--sf-bad",
	"--sf-muted-rgb": "--sf-muted",
	"--sf-info-rgb": "--sf-info",
	"--sf-user-rgb": "--sf-user",
	"--sf-neutral-rgb": "--sf-neutral",
	"--tn-page-rgb": "--tn-page",
	"--tn-pop-rgb": "--tn-pop",
	"--tn-sel-rgb": "--tn-sel",
	"--tn-panel-rgb": "--tv-bg",
	"--tn-ink-rgb": "--ink",
	"--tn-wash-a-rgb": "--tv-sel-a",
	"--tn-wash-b-rgb": "--tv-sel-b",
	"--bad-rgb": "--bad",
	"--lr": "--lc",
	"--tc": "--tc",
	"--cc": "--cc",
	"--tg": "--tg",
};
/** Triplet definitions dropped outright: their color token is defined beside them (or unused). */
const DROP: Record<string, true> = {
	"--accent-rgb": true, "--live-rgb": true, "--ink-pen-rgb": true, "--lane-rgb": true, "--lr": true,
};
/** Color tokens every page defines: a reference needs no fallback. */
const ALWAYS_DEFINED: Record<string, true> = {
	"--accent": true, "--live": true, "--ink-pen": true, "--bad": true, "--ok": true, "--warn": true, "--ink": true,
	"--tv-bg": true, "--tv-sel-a": true, "--tv-sel-b": true,
};

/** Token values pasted as literals, per theme: `r,g,b` and hex → token. */
const LITERALS: Record<"light" | "dark", Record<string, string>> = {
	light: {
		"229,72,77": "--bad",
		"#e5484d": "--bad",
		"47,174,116": "--ok",
		"#2fae74": "--ok",
		"217,138,11": "--warn",
		"#d98a0b": "--warn",
		"61,111,255": "--accent",
		"#3d6fff": "--accent",
		"168,106,244": "--live",
		"#a86af4": "--live",
		"232,85,45": "--ink-pen",
		"#e8552d": "--ink-pen",
	},
	dark: {
		"255,97,102": "--bad",
		"#ff6166": "--bad",
		"62,207,142": "--ok",
		"#3ecf8e": "--ok",
		"245,165,36": "--warn",
		"#f5a524": "--warn",
		"90,140,255": "--accent",
		"#5a8cff": "--accent",
		"168,106,244": "--live",
		"#a86af4": "--live",
		"255,112,64": "--ink-pen",
		"#ff7040": "--ink-pen",
	},
};

/** Custom properties Rust sets to colors (never defined in a sheet). */
const RUST_COLOR_TOKENS = [
	/^--tv-(?!font$|contrast$)/,
	/^--tn-(page|pop|sel)$/,
	/^--ansi\d+$/,
	/^--sf-(p|c|tint)-/,
	/^--sf-(sel|mark-bg|status-bg|accent|ok|warn|bad|muted|info|user|neutral)$/,
	/^--tc$/,
];
const COLOR_FUNCTIONS: Record<string, true> = {
	rgb: true, rgba: true, hsl: true, hsla: true, oklch: true, oklab: true, "color-mix": true, "light-dark": true,
};
const NAMED_COLORS: Record<string, true> = {
	transparent: true, currentcolor: true, white: true, black: true, red: true, blue: true, green: true,
	yellow: true, orange: true, purple: true, pink: true, gray: true, grey: true, silver: true, gold: true,
	navy: true, teal: true, cyan: true, magenta: true, lime: true, maroon: true, olive: true,
};

/** Color-affecting properties, folded as a family (`border-top-color` and `border` contest each other). */
function family(prop: string): string {
	const p = prop.toLowerCase();
	if (p.startsWith("--")) return p;
	if (p.startsWith("border")) return "border";
	if (p.startsWith("outline")) return "outline";
	if (p.startsWith("background")) return "background";
	if (p.startsWith("text-decoration")) return "text-decoration";
	if (p === "-webkit-mask" || p.startsWith("mask")) return "mask";
	return p;
}

// ---------- value trees

/** One value token or function call, with its span in the source text. */
interface Node {
	start: number;
	end: number;
	fn?: string;
	args?: Node[][][];
}

/** Splits `text[from, to)` at top-level `sep` characters (paren- and string-aware). */
function splitTop(text: string, from: number, to: number, sep: string): [number, number][] {
	const out: [number, number][] = [];
	let depth = 0;
	let start = from;
	let quote = "";
	for (let i = from; i < to; i++) {
		const c = text[i];
		if (quote) {
			if (c === "\\") i++;
			else if (c === quote) quote = "";
			continue;
		}
		if (c === '"' || c === "'") quote = c;
		else if (c === "(") depth++;
		else if (c === ")") depth--;
		else if (depth === 0 && (sep === " " ? /\s/.test(c) : c === sep)) {
			if (i > start) out.push([start, i]);
			start = i + 1;
		}
	}
	if (to > start) out.push([start, to]);
	return out;
}

/** Parses `text[from, to)` as comma-separated layers of whitespace-separated nodes. */
function parseValue(text: string, from = 0, to = text.length): Node[][] {
	return splitTop(text, from, to, ",").map(([a, b]) =>
		splitTop(text, a, b, " ").map(([s, e]) => parseNode(text, s, e)),
	);
}

/** Parses one node; a `name(…)` call recurses into its arguments. */
function parseNode(text: string, start: number, end: number): Node {
	const m = /^([a-zA-Z-]+)\(/.exec(text.slice(start, end));
	if (m && text[end - 1] === ")") {
		return { start, end, fn: m[1].toLowerCase(), args: [parseValue(text, start + m[0].length, end - 1)] };
	}
	return { start, end };
}

/** The node's source text. */
function textOf(src: string, n: Node): string {
	return src.slice(n.start, n.end);
}

// ---------- rewrites

/** `.08` → `8%`, `1` → `` (opaque), `var(--a)` → itself. */
function alphaPercent(alpha: string): string | null {
	const a = alpha.trim();
	if (/^[0-9.]+$/.test(a)) {
		const v = Number(a);
		if (!Number.isFinite(v)) return null;
		if (v >= 1) return "";
		return `${Number((v * 100).toFixed(2))}%`;
	}
	return a;
}

/** A `--x-rgb` reference (possibly with a fallback) as its color token reference. */
function tokenRef(inner: string): string | null {
	const comma = inner.indexOf(",");
	const name = (comma < 0 ? inner : inner.slice(0, comma)).trim();
	const fallback = comma < 0 ? undefined : inner.slice(comma + 1).trim();
	const mapped = TRIPLETS[name];
	if (!mapped) return null;
	if (fallback === undefined || ALWAYS_DEFINED[mapped]) return `var(${mapped})`;
	const fb = fallback.startsWith("var(") ? tokenRef(fallback.slice(4, -1)) : tripletHex(fallback);
	if (!fb) return null;
	return `var(${mapped},${fb})`;
}

/** `r,g,b` → `#rrggbb`. */
function tripletHex(triplet: string): string | null {
	const parts = triplet.split(",").map((p) => p.trim());
	if (parts.length !== 3 || !parts.every((p) => /^\d{1,3}$/.test(p))) return null;
	return `#${parts.map((p) => Number(p).toString(16).padStart(2, "0")).join("")}`;
}

/** Rewrites one value's triplet idioms and pasted literals; `theme` is the rule's theme context. */
function rewriteValue(value: string, theme: "light" | "dark" | null, isCustom: boolean, stats: Stats): string {
	let out = value;
	// rgba(var(--x-rgb)[,fallback],a) and rgb(var(--x-rgb)[,fallback])
	out = out.replace(/\brgba?\(\s*var\(((?:[^()]|\([^()]*\))*)\)\s*(?:,\s*((?:[^()]|\([^()]*\))*?))?\s*\)/g, (whole, inner: string, alpha?: string) => {
		const ref = tokenRef(inner);
		if (!ref) return whole;
		stats.triplets++;
		if (alpha === undefined) return ref;
		const pct = alphaPercent(alpha);
		if (pct === null) return whole;
		if (pct === "") return ref;
		return `rgb(from ${ref} r g b/${pct})`;
	});
	// Bare references left (custom properties aliasing a triplet: `--tc:var(--sf-bad-rgb)`).
	out = out.replace(/\bvar\(((?:[^()]|\([^()]*\))*)\)/g, (whole, inner: string) => {
		const name = inner.split(",")[0].trim();
		if (!TRIPLETS[name] || name === TRIPLETS[name]) return whole;
		const ref = tokenRef(inner);
		if (!ref) return whole;
		stats.triplets++;
		return ref;
	});
	if (isCustom || !theme) return out;
	const map = LITERALS[theme];
	out = out.replace(/\brgba?\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})\s*(?:,\s*([0-9.]+|var\([^()]*\))\s*)?\)/g, (whole, r, g, b, alpha?: string) => {
		const token = map[`${r},${g},${b}`];
		if (!token) return whole;
		stats.literals++;
		const pct = alpha === undefined ? "" : alphaPercent(alpha);
		if (pct === null) return whole;
		if (pct === "") return `var(${token})`;
		return `rgb(from var(${token}) r g b/${pct})`;
	});
	out = out.replace(/#[0-9a-fA-F]{6}\b/g, (hex) => {
		const token = map[hex.toLowerCase()];
		if (!token) return hex;
		stats.literals++;
		return `var(${token})`;
	});
	return out;
}

// ---------- selectors

/** The theme a rule's selector pins (`[data-theme=dark] …`), if any. */
function themeOf(selector: string): "light" | "dark" | null {
	if (/\[data-theme=["']?dark["']?\]/.test(selector)) return "dark";
	if (/\[data-theme=["']?light["']?\]/.test(selector)) return "light";
	return null;
}

/** A selector list normalized for comparison. */
function normalize(selectors: string[]): string {
	return selectors.map((s) => s.replace(/\s*([>+~])\s*/g, "$1").replace(/\s+/g, " ").trim()).join(",");
}

/** The selectors a theme twin is a twin of: the attribute dropped from its first compound. */
function baseSelectors(rule: Rule): string[] | null {
	const out: string[] = [];
	for (const sel of rule.selectors) {
		const m = /^(\S*?)\[data-theme=["']?(?:dark|light)["']?\](\S*)(.*)$/s.exec(sel.trim());
		if (!m) return null;
		const first = m[1] + m[2];
		const rest = m[3].trim();
		if (first === "") out.push(rest === "" ? ":root" : rest);
		else out.push(rest === "" ? first : `${first} ${rest}`);
	}
	return out;
}

/** Specificity packed as `a << 20 | b << 10 | c`. */
function specificity(selector: string): number {
	let a = 0, b = 0, c = 0;
	try {
		selectorParser((root) => {
			root.walk((n) => {
				if (n.type === "id") a++;
				else if (n.type === "class" || n.type === "attribute") b++;
				else if (n.type === "pseudo") {
					if (n.value.startsWith("::")) c++;
					else if (!/^:(is|where|not)$/i.test(n.value)) b++;
				} else if (n.type === "tag") c++;
			});
		}).processSync(selector.replace(/&/g, ".\u0026amp"));
	} catch {
		return -1;
	}
	return (a << 20) | (b << 10) | c;
}

/** What a selector lands on: its subject compound, `null` when it cannot be read. */
interface Subject {
	classes: Set<string>;
	attrs: Set<string>;
	tag?: string;
	id?: string;
	pseudoElement?: string;
	/** Classes the selector requires on ancestors or siblings (`.pf-rows>*`: `pf-rows`). */
	context: Set<string>;
}

/** Classes that name a state, not a component: shared across unrelated components. */
const STATE_CLASSES: Record<string, true> = {
	on: true, off: true, sel: true, cur: true, open: true, show: true, hidden: true, active: true, focus: true,
	focused: true, busy: true, live: true, dim: true, danger: true, bad: true, ok: true, warn: true, err: true,
	add: true, del: true, mod: true, chg: true, frost: true, settled: true, dragging: true, lifted: true,
	headed: true, multi: true, none: true, inline: true, sm: true, lg: true, xs: true, toggle: true, quiet: true,
	accent: true, hover: true, pressed: true, disabled: true, enter: true, leave: true, done: true, wait: true,
	new: true, old: true, failed: true, deleted: true, ro: true, ovr: true, lo: true, hi: true, hk: true, fl: true,
	pk: true, un: true, cf: true, st: true, primary: true, bare: true, split: true, scrolled: true, swiping: true,
	rail: true, chips: true, seg: true, sent: true, amend: true, stderr: true, error: true, head: true,
};

/** The subject compound of a selector (`:is()` alternatives folded in). */
function subject(selector: string): Subject | null {
	try {
		const root = selectorParser().astSync(selector.replace(/&/g, "html"));
		const sel = root.nodes[root.nodes.length - 1];
		const out: Subject = { classes: new Set(), attrs: new Set(), context: new Set() };
		sel.walkClasses((c) => out.context.add(c.value));
		const take = (n: selectorParser.Node) => {
			if (n.type === "class") out.classes.add(n.value);
			else if (n.type === "tag") out.tag = n.value.toLowerCase();
			else if (n.type === "id") out.id = n.value;
			else if (n.type === "attribute") out.attrs.add(`${n.attribute}=${n.value ?? ""}`);
			else if (n.type === "pseudo" && n.value.startsWith("::")) out.pseudoElement = n.value;
			else if (n.type === "pseudo" && /^:(is|where)$/i.test(n.value)) {
				for (const alt of n.nodes) for (const m of alt.nodes) take(m);
			}
		};
		for (let i = sel.nodes.length - 1; i >= 0; i--) {
			const n = sel.nodes[i];
			if (n.type === "combinator") break;
			take(n);
		}
		for (const c of out.classes) out.context.delete(c);
		return out;
	} catch {
		return null;
	}
}

/**
 * Whether a rule on subject `r` could style a box the base's subject `b`
 * styles: same pseudo-element, no contradiction, and a component class, tag,
 * id or attribute in common (state classes prove nothing on their own). A
 * rule on a bare subject (`.pf-rows>*`) counts only where the base names its
 * context.
 */
function overlaps(r: Subject | null, b: Subject | null): boolean {
	if (!r || !b) return true;
	if (r.pseudoElement !== b.pseudoElement) return false;
	if (r.id && b.id && r.id !== b.id) return false;
	if (r.tag && b.tag && r.tag !== b.tag) return false;
	const shared = [...r.classes].filter((c) => b.classes.has(c));
	if (shared.some((c) => !STATE_CLASSES[c])) return true;
	const rComponents = [...r.classes].filter((c) => !STATE_CLASSES[c]);
	const bComponents = [...b.classes].filter((c) => !STATE_CLASSES[c]);
	if (rComponents.length || bComponents.length) return false;
	if (shared.length) return true;
	if (r.tag && b.tag) return true;
	for (const attr of r.attrs) if (b.attrs.has(attr)) return true;
	const bare = r.classes.size === 0 && r.attrs.size === 0 && !r.tag && !r.id;
	return bare && [...r.context].every((c) => b.context.has(c) || b.classes.has(c));
}

// ---------- theme-twin folding

/** Whether a node is a color: a literal, a color function or a color token reference. */
function isColor(src: string, n: Node, tokens: Set<string>): boolean {
	const text = textOf(src, n);
	if (n.fn) {
		if (COLOR_FUNCTIONS[n.fn]) return true;
		if (n.fn === "var") {
			const name = n.args?.[0]?.[0]?.[0];
			return !!name && tokens.has(textOf(src, name));
		}
		return false;
	}
	return /^#[0-9a-fA-F]{3,8}$/.test(text) || NAMED_COLORS[text.toLowerCase()] === true;
}

/**
 * Aligns the base value `b` (in theme `bTheme`) with the twin's `t` (the
 * other theme) and returns the folded text, or `null` when the shapes differ
 * outside color slots.
 */
function fold(b: string, t: string, bTheme: "light" | "dark", tokens: Set<string>): string | null {
	const B = parseValue(b);
	const T = parseValue(t);
	const edits: { start: number; end: number; text: string }[] = [];
	const pair = (x: Node, y: Node): boolean => {
		const xs = textOf(b, x), ys = textOf(t, y);
		if (xs === ys) return true;
		if (x.fn && y.fn && x.fn === y.fn && x.fn !== "light-dark" && x.args && y.args) {
			const same = alignLists(x.args[0], y.args[0]);
			if (same) return true;
		}
		if (!isColor(b, x, tokens) || !isColor(t, y, tokens)) return false;
		let light: string, dark: string;
		if (x.fn === "light-dark" && x.args?.[0].length === 2) {
			const [l, d] = x.args[0].map((layer) => b.slice(layer[0].start, layer[layer.length - 1].end));
			[light, dark] = bTheme === "light" ? [l, ys] : [ys, d];
		} else {
			[light, dark] = bTheme === "light" ? [xs, ys] : [ys, xs];
		}
		edits.push({ start: x.start, end: x.end, text: `light-dark(${light},${dark})` });
		return true;
	};
	const alignLists = (X: Node[][], Y: Node[][]): boolean => {
		if (X.length !== Y.length) return false;
		for (let i = 0; i < X.length; i++) {
			if (X[i].length !== Y[i].length) return false;
			for (let j = 0; j < X[i].length; j++) if (!pair(X[i][j], Y[i][j])) return false;
		}
		return true;
	};
	if (!alignLists(B, T)) return null;
	edits.sort((p, q) => q.start - p.start);
	let out = b;
	for (const e of edits) out = out.slice(0, e.start) + e.text + out.slice(e.end);
	return out;
}

interface Stats {
	triplets: number;
	literals: number;
	folded: number;
	partial: number;
	removed: number;
	skipped: string[];
	threats: string[];
}

/** Every rule of every sheet with what the fold's threat scan needs. */
interface Indexed {
	file: string;
	/** Cascade position: the sheet's index on the command line, then the rule's order in it. */
	order: number;
	rule: Rule;
	context: string;
	selectors: { text: string; spec: number; subject: Subject | null }[];
	families: Set<string>;
}

/** The at-rule chain a node sits in (`@media …`), the fold's scope. */
function contextOf(node: ChildNode): string {
	const parts: string[] = [];
	let p: Container | undefined = node.parent as Container | undefined;
	while (p && p.type !== "root") {
		if (p.type === "atrule") parts.push(`@${p.name} ${p.params}`);
		p = p.parent as Container | undefined;
	}
	return parts.join(" ");
}

function indexRules(file: string, sheet: number, root: postcss.Root): Indexed[] {
	const out: Indexed[] = [];
	let n = 0;
	root.walkRules((rule) => {
		n++;
		if (rule.parent?.type === "atrule" && /keyframes/i.test(rule.parent.name)) return;
		const families = new Set<string>();
		rule.each((node) => {
			if (node.type === "decl") families.add(family(node.prop));
		});
		out.push({
			file,
			order: sheet * 100_000 + n,
			rule,
			context: contextOf(rule),
			selectors: rule.selectors.map((text) => ({ text, spec: specificity(text), subject: subject(text) })),
			families,
		});
	});
	return out;
}

/** Rules whose win over a folded property changes theme (see the module doc), minus those with a twin of their own. */
function threats(
	index: Indexed[],
	compensated: Map<string, Set<string>>,
	base: Indexed,
	twin: Indexed,
	families: Set<string>,
): string[] {
	const lo = Math.max(...base.selectors.map((s) => s.spec));
	const hi = Math.max(...twin.selectors.map((s) => s.spec));
	const out: string[] = [];
	for (const r of index) {
		if (r.rule === base.rule || r.rule === twin.rule || r.context !== base.context) continue;
		if (themeOf(r.rule.selector)) continue;
		const contested = [...r.families].filter((f) => families.has(f));
		if (!contested.length) continue;
		const own = compensated.get(normalize(r.rule.selectors));
		if (own && contested.every((f) => own.has(f))) continue;
		const later = r.order > twin.order;
		for (const s of r.selectors) {
			if (s.spec <= lo || s.spec > hi || (later && s.spec === hi)) continue;
			if (!base.selectors.some((b) => overlaps(b.subject, s.subject))) continue;
			out.push(`${r.file}:${r.rule.source?.start?.line} \`${s.text}\``);
			break;
		}
	}
	return out;
}

// ---------- driver

const args = process.argv.slice(2);
const check = args.includes("--check");
const files = args.filter((a) => !a.startsWith("--"));
const roots = files.map((file) => ({ file, root: postcss.parse(readFileSync(file, "utf8"), { from: file }) }));

// Color tokens: defined as colors in any sheet (through other tokens too), or set by Rust.
const tokens = new Set<string>();
const definitions = new Map<string, string[]>();
for (const { root } of roots) {
	root.walkDecls((d) => {
		if (d.prop.startsWith("--")) definitions.set(d.prop, [...(definitions.get(d.prop) ?? []), d.value]);
	});
}
for (const name of definitions.keys()) if (RUST_COLOR_TOKENS.some((re) => re.test(name))) tokens.add(name);
for (const triplet in TRIPLETS) tokens.add(TRIPLETS[triplet]);
let grew = true;
while (grew) {
	grew = false;
	for (const [name, values] of definitions) {
		if (tokens.has(name)) continue;
		const colorish = values.every((v) => {
			const tree = parseValue(v.trim());
			return tree.length === 1 && tree[0].length === 1 && isColor(v.trim(), tree[0][0], tokens);
		});
		if (colorish) {
			tokens.add(name);
			grew = true;
		}
	}
}

const allStats: Record<string, Stats> = {};
// Pass 1 + 2 on every sheet first, so the fold sees final values.
for (const { file, root } of roots) {
	const stats: Stats = { triplets: 0, literals: 0, folded: 0, partial: 0, removed: 0, skipped: [], threats: [] };
	allStats[file] = stats;
	root.walkDecls((d) => {
		const rule = d.parent as Rule;
		const theme = rule.type === "rule" ? themeOf(rule.selector) ?? (rule.selector.includes("&") ? themeOf((rule.parent as Rule).selector ?? "") : "light") : "light";
		const isCustom = d.prop.startsWith("--");
		if (isCustom && DROP[d.prop]) {
			d.remove();
			stats.triplets++;
			return;
		}
		let value = rewriteValue(d.value, theme, isCustom, stats);
		if (isCustom && TRIPLETS[d.prop] && d.prop !== "--tc") {
			const hex = tripletHex(value);
			if (hex) value = hex;
			d.prop = TRIPLETS[d.prop];
			stats.triplets++;
		} else if (d.prop === "--tc") {
			const hex = tripletHex(value);
			if (hex) {
				value = hex;
				stats.triplets++;
			}
		}
		if (value !== d.value) d.value = value;
	});
	root.walkRules((rule) => {
		if (rule.nodes.length === 0) rule.remove();
	});
}

// Pass 3: fold theme twins.
const index = roots.flatMap(({ file, root }, i) => indexRules(file, i, root));
// Base selectors that have a theme twin, with the families it declares: a
// contesting rule with one of its own was compensated by its author.
const compensated = new Map<string, Set<string>>();
for (const i of index) {
	if (!themeOf(i.rule.selector)) continue;
	const wanted = baseSelectors(i.rule);
	if (!wanted) continue;
	const key = normalize(wanted);
	const set = compensated.get(key) ?? new Set();
	for (const f of i.families) set.add(f);
	compensated.set(key, set);
}
for (const { file, root } of roots) {
	const stats = allStats[file];
	const byRule = new Map<Rule, Indexed>(index.filter((i) => i.file === file).map((i) => [i.rule, i]));
	root.walkRules((twin) => {
		const twinTheme = themeOf(twin.selector);
		if (!twinTheme) return;
		if (!twin.selectors.every((s) => themeOf(s) === twinTheme)) return;
		let base: Rule | undefined;
		if (/^\[data-theme=["']?(dark|light)["']?\]\s*&$/.test(twin.selector.trim()) && twin.parent?.type === "rule") {
			base = twin.parent as Rule;
		} else {
			const wanted = baseSelectors(twin);
			if (!wanted) {
				stats.skipped.push(`${twin.source?.start?.line}: unusual twin \`${twin.selector}\``);
				return;
			}
			const key = normalize(wanted);
			const container = twin.parent as Container;
			let found: Rule | undefined;
			container.each((n) => {
				if (n === twin) return false;
				if (n.type === "rule" && normalize(n.selectors) === key && !themeOf(n.selector)) found = n;
			});
			base = found;
		}
		if (!base) {
			stats.skipped.push(`${twin.source?.start?.line}: no base for \`${twin.selector}\``);
			return;
		}
		const baseTheme: "light" | "dark" = twinTheme === "dark" ? "light" : "dark";
		const baseDecls = new Map<string, Declaration>();
		base.each((n) => {
			if (n.type === "decl") baseDecls.set(n.prop, n);
		});
		const families = new Set<string>();
		const folds: [Declaration, Declaration, string][] = [];
		twin.each((n) => {
			if (n.type !== "decl") return;
			const b = baseDecls.get(n.prop);
			if (!b || b.important !== n.important) return;
			const folded = fold(b.value, n.value, baseTheme, tokens);
			if (folded === null) {
				stats.skipped.push(`${twin.source?.start?.line}: \`${twin.selector}\` ${n.prop}: shapes differ`);
				return;
			}
			folds.push([b, n, folded]);
			families.add(family(n.prop));
		});
		if (folds.length === 0) return;
		const bi = byRule.get(base), ti = byRule.get(twin);
		const contest = bi && ti ? threats(index, compensated, bi, ti, families) : [];
		if (contest.length) {
			stats.threats.push(`${twin.source?.start?.line}: \`${twin.selector}\` contested by ${contest.join("; ")}`);
		}
		for (const [b, t, folded] of folds) {
			b.value = folded;
			t.remove();
		}
		const left = twin.nodes.filter((n) => n.type === "decl").length;
		if (left === 0) {
			const prev = twin.prev();
			twin.remove();
			// A comment that only introduced the twin goes with it.
			if (prev?.type === "comment" && /^\s*(dark|light)\b/i.test(prev.text) && prev.text.length < 60) prev.remove();
			stats.removed++;
			stats.folded++;
		} else {
			stats.partial++;
		}
	});
}

let changed = 0;
for (const { file, root } of roots) {
	const s = allStats[file];
	const out = root.toString();
	const before = readFileSync(file, "utf8");
	const touched = out !== before;
	if (touched) changed++;
	if (touched && !check) writeFileSync(file, out);
	const line = `${file}: triplets ${s.triplets}, literals ${s.literals}, twins folded ${s.folded} (+${s.partial} partial)`;
	console.log(touched ? line : `${line} (unchanged)`);
	for (const t of s.threats) console.log(`  CONTESTED ${t}`);
	for (const k of s.skipped) console.log(`  skipped ${k}`);
}
console.log(`${changed}/${files.length} sheets ${check ? "would change" : "changed"}`);
