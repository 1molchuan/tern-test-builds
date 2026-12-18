// Draws ui-bench results as SVG charts, each in a light and a dark variant for GitHub's `<picture>`
// theme switch. Given results from several machines (a Linux and a macOS run), every panel shows
// each framework once per machine, the first file's bar on top:
//
//   bun tools/ui-bench/charts.ts <linux-results.json> [<macos-results.json>] [--out DIR]
//
// Writes fps (only when every run was `--unthrottled`), cpu, memory and launch as
// `<name>-light.svg` / `<name>-dark.svg` to DIR (default `charts/` beside the first results file).
// Every panel has its own linear scale, shared by its machines; when one framework's bars are over
// three times the next framework's, they are cut short with a break and keep their numbers, so one
// outlier (GPUI's 10,000-row list) doesn't flatten the rest of its panel.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

type Stat = { median: number };
type Results = {
	summary: Record<string, Record<string, Record<string, Stat>>>;
	footprint: Record<string, { bytes: number }>;
	options: { runs: number; unthrottled: boolean };
	environment: {
		/** Missing in results written before macOS support: Linux. */
		platform?: 'linux' | 'darwin';
		/** First comma-separated part is the GPU model. */
		gpu: string;
		refreshHz?: number;
		/** Linux runs before `refreshHz`: `… 60.00 Hz`. */
		xrandr?: string;
		electron: string;
		gpui: string;
	};
};

/** One machine's run: its results and how the legend names it. */
type Machine = { r: Results; mac: boolean; label: string };

const FRAMEWORKS = [
	{ id: 'stencil', name: 'StencilKit' },
	{ id: 'electron', name: 'Electron' },
	{ id: 'gpui', name: 'GPUI' },
];

/** `accent`/`other` fill the first machine's bars, `accent2`/`other2` the rest. */
const THEMES = {
	light: {
		ink: '#17191c',
		muted: '#6b7280',
		accent: '#0a6cf5',
		accent2: '#93bdf9',
		other: '#b9bec6',
		other2: '#e0e3e7',
		rule: '#e4e6ea',
	},
	dark: {
		ink: '#e8eaed',
		muted: '#8f96a1',
		accent: '#3d9bff',
		accent2: '#22568f',
		other: '#5b626d',
		other2: '#363b43',
		rule: '#2a2e35',
	},
};
type Theme = (typeof THEMES)['light'];

/** One small multiple: `values[framework][machine]`, lower is better unless `higher`. */
type Panel = {
	title: string;
	note: string;
	values: number[][];
	higher?: boolean;
};

const W = 960;
const PAD = 24;
const COLS = 3;
const GUTTER = 36;
const COL_W = (W - 2 * PAD - (COLS - 1) * GUTTER) / COLS;
const LABEL_W = 80;
const VALUE_W = 76;
const PANEL_TOP = 40;
const PANEL_GAP = 24;
const FONT = "Geist, ui-sans-serif, -apple-system, 'Segoe UI', Helvetica, Arial, sans-serif";
/** Three significant digits, no trailing zeros past the point: 1.12, 32.2, 170, 1,011. */
function fmt(v: number): string {
	if (v >= 100) return Math.round(v).toLocaleString('en-US');
	return v.toFixed(v >= 10 ? 1 : 2);
}

function text(x: number, y: number, s: string, attrs: string): string {
	const body = s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
	return `<text x="${x.toFixed(1)}" y="${y.toFixed(1)}" ${attrs}>${body}</text>`;
}

/** Bar geometry for `n` machines: thinner bars when they share a framework's row. */
function rows(n: number) {
	const bar = n > 1 ? 10 : 14;
	const pitch = bar + 3;
	const group = n * pitch - 3 + 10;
	return { bar, pitch, group, height: PANEL_TOP + FRAMEWORKS.length * group - 10 };
}

function panel(p: Panel, x: number, y: number, t: Theme, n: number): string {
	const out: string[] = [];
	out.push(text(x, y + 14, p.title, `font-size="14" font-weight="600" fill="${t.ink}"`));
	out.push(text(x, y + 31, p.note, `font-size="12" fill="${t.muted}"`));
	// Scale to the runner-up framework when one framework is over three times it, on any machine.
	const tops = p.values.map(v => Math.max(...v)).sort((a, b) => b - a);
	const broken = tops[0] > 3 * tops[1];
	const max = broken ? tops[1] * 1.35 : tops[0];
	const pick = p.higher ? Math.max : Math.min;
	const best = Array.from({ length: n }, (_, m) => pick(...p.values.map(v => v[m])));
	const { bar, pitch, group } = rows(n);
	const barX = x + LABEL_W;
	const barW = COL_W - LABEL_W - VALUE_W;
	FRAMEWORKS.forEach((fw, f) => {
		const top = y + PANEL_TOP + f * group;
		const stencil = fw.id === 'stencil';
		const labelY = top + (n * pitch - 3) / 2 + 4;
		out.push(
			text(x, labelY, fw.name, `font-size="12" font-weight="${stencil ? 600 : 400}" fill="${stencil ? t.ink : t.muted}"`)
		);
		p.values[f].forEach((v, m) => {
			const rowY = top + m * pitch;
			const fill = `fill="${m > 0 ? (stencil ? t.accent2 : t.other2) : stencil ? t.accent : t.other}"`;
			const cut = v > max;
			const w = cut ? barW : Math.max(2, (v / max) * barW);
			if (cut) {
				// Slanted gap near the end: the bar is longer than the panel shows.
				const g = barX + w - 12;
				out.push(
					`<polygon points="${barX},${rowY} ${g + 2},${rowY} ${g - 2},${rowY + bar} ${barX},${rowY + bar}" ${fill}/>`,
					`<polygon points="${g + 6},${rowY} ${barX + w},${rowY} ${barX + w},${rowY + bar} ${g + 2},${rowY + bar}" ${fill}/>`
				);
			} else {
				out.push(`<rect x="${barX}" y="${rowY}" width="${w.toFixed(1)}" height="${bar}" rx="2" ${fill}/>`);
			}
			const win = v === best[m];
			out.push(
				text(
					barX + w + 6,
					rowY + bar / 2 + 4,
					fmt(v),
					`font-size="12" font-weight="${win ? 600 : 400}" fill="${win ? t.ink : t.muted}"`
				)
			);
		});
	});
	return out.join('\n');
}

function chart(title: string, subtitle: string, panels: Panel[], machines: Machine[], t: Theme): string {
	const n = machines.length;
	// A legend line under the subtitle when bars stand for more than one machine.
	const head = n > 1 ? 112 : 88;
	const panelH = rows(n).height;
	const lines = Math.ceil(panels.length / COLS);
	const h = head + lines * panelH + (lines - 1) * PANEL_GAP + PAD;
	const out = [
		`<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${h}" viewBox="0 0 ${W} ${h}" font-family="${FONT}" style="font-variant-numeric: tabular-nums">`,
		text(PAD, PAD + 18, title, `font-size="20" font-weight="600" fill="${t.ink}"`),
		text(PAD, PAD + 40, subtitle, `font-size="13" fill="${t.muted}"`),
	];
	if (n > 1) {
		// Each legend entry: the machine's accent and neutral swatches, then its name.
		let x = PAD;
		machines.forEach((m, i) => {
			out.push(
				`<rect x="${x}" y="${PAD + 54}" width="14" height="10" rx="2" fill="${i > 0 ? t.accent2 : t.accent}"/>`,
				`<rect x="${x + 16}" y="${PAD + 54}" width="14" height="10" rx="2" fill="${i > 0 ? t.other2 : t.other}"/>`,
				text(x + 38, PAD + 63, m.label, `font-size="13" fill="${t.ink}"`)
			);
			x += 38 + m.label.length * 7.2 + 28;
		});
	}
	out.push(
		`<line x1="${PAD}" y1="${head - 14}" x2="${W - PAD}" y2="${head - 14}" stroke="${t.rule}" stroke-width="1"/>`
	);
	panels.forEach((p, i) => {
		const x = PAD + (i % COLS) * (COL_W + GUTTER);
		const y = head + Math.floor(i / COLS) * (panelH + PANEL_GAP);
		out.push(panel(p, x, y, t, n));
	});
	out.push('</svg>', '');
	return out.join('\n');
}

const NOTES: Record<string, string> = {
	list: '10,000 rows, all in the tree, scrolling',
	'list-idiomatic': 'the same list, each framework’s own idiom',
	text: '18,000 words reflowed every frame',
	grid: '640 cells, 160 updates a frame',
	anim: '1,000 cards moving and fading',
};
const ANIMATED = ['list', 'list-idiomatic', 'text', 'grid', 'anim'];

function charts(machines: Machine[]): Record<string, (t: Theme) => string> {
	const get = (c: string, metric: string) =>
		FRAMEWORKS.map(fw => machines.map(m => m.r.summary[c][fw.id][metric].median));
	const e = machines[0].r.environment;
	const unthrottled = machines.every(m => m.r.options.unthrottled);
	const runs = [...new Set(machines.map(m => m.r.options.runs))].join('/');
	const versions = `Electron ${e.electron.match(/electron (\d+)/)?.[1] ?? '?'}, GPUI ${e.gpui.match(/^\d+\.\d+/)?.[0] ?? '?'}`;
	const one = machines.length === 1 ? ` · ${machines[0].label}` : '';
	const pacing = unthrottled
		? 'vsync off'
		: machines
				.map(m => `${Math.round(m.r.environment.refreshHz ?? Number(m.r.environment.xrandr?.match(/([\d.]+) Hz/)?.[1]))} Hz`)
				.join(' / ');
	const setup = `Median of ${runs} runs${one} · ${pacing} · ${versions}`;
	const anyMac = machines.some(m => m.mac);
	const memory = anyMac
		? machines.length > 1
			? 'Linux: PSS, macOS: physical footprint'
			: 'physical footprint'
		: 'PSS';
	const drawn: Record<string, (t: Theme) => string> = {};
	// Paced runs hold the display's refresh in most cases, so their frame rate says little.
	if (unthrottled)
		drawn.fps = t =>
			chart(
				'Frames per second · higher is better',
				setup,
				ANIMATED.map(c => ({ title: c, note: NOTES[c], values: get(c, 'fps'), higher: true })),
				machines,
				t
			);
	return {
		...drawn,
		cpu: t =>
			chart(
				'CPU time per frame, ms · lower is better',
				setup,
				ANIMATED.map(c => ({ title: c, note: NOTES[c], values: get(c, 'cpu_ms_per_frame') })),
				machines,
				t
			),
		memory: t =>
			chart(
				'Memory, MiB · lower is better',
				`${setup} · ${memory} of the whole process tree, peak while running`,
				[
					{ title: 'startup', note: 'a settings page, idle', values: get('startup', 'idle_pss_mib') },
					...ANIMATED.map(c => ({ title: c, note: NOTES[c], values: get(c, 'peak_pss_mib') })),
				],
				machines,
				t
			),
		launch: t =>
			chart(
				'Launch and size · lower is better',
				`${setup} · warm start of a settings page`,
				[
					{ title: 'Launch to first frame', note: 'ms, spawn to presented frame', values: get('startup', 'launch_ms') },
					{ title: 'CPU until first frame', note: 'ms, all threads and processes', values: get('startup', 'launch_cpu_ms') },
					{
						title: 'Size on disk',
						note: 'MiB, binary and runtime files',
						values: FRAMEWORKS.map(fw => machines.map(m => m.r.footprint[fw.id].bytes / 2 ** 20)),
					},
				],
				machines,
				t
			),
	};
}

const args = process.argv.slice(2);
const outAt = args.indexOf('--out');
const inputs = args.filter((a, i) => !a.startsWith('--') && (outAt < 0 || i !== outAt + 1));
if (!inputs.length) {
	console.error('usage: bun tools/ui-bench/charts.ts <results.json>... [--out DIR]');
	process.exit(2);
}
const machines: Machine[] = inputs.map(path => {
	const r: Results = JSON.parse(readFileSync(path, 'utf8'));
	const mac = r.environment.platform === 'darwin';
	const gpu = r.environment.gpu.split(',')[0].replace(/^NVIDIA GeForce /, '');
	return { r, mac, label: `${mac ? 'macOS' : 'Linux'} · ${gpu}` };
});
const out = outAt >= 0 ? args[outAt + 1] : join(dirname(inputs[0]), 'charts');
mkdirSync(out, { recursive: true });
const drawn = charts(machines);
let written = 0;
for (const name in drawn) {
	for (const theme in THEMES) {
		writeFileSync(join(out, `${name}-${theme}.svg`), drawn[name](THEMES[theme as keyof typeof THEMES]));
		written++;
	}
}
console.log(`wrote ${written} charts to ${out}`);
