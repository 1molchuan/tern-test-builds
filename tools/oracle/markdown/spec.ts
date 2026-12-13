// What the prototype's `renderMarkdown` draws, brought to the omp rich-block spec the Rust parser
// and kit's view follow (`crates/markdown/src/lib.rs`, `Block::Callout`):
//
// - A quote whose first line is `> [!KIND] Title` (or names a kind by an alias: `info`, `hint`,
//   `warn`, `danger`, `error`) is a callout; the prototype left those quotes. The title is the rest
//   of the marker line (plain text in the fixtures).
// - Every callout's body opens with its title line, `div.co-title`: the title, else the kind's
//   label.
//
// `gen.ts` runs it on every rendered page; `bun tools/oracle/markdown/spec.ts` runs it on the
// fixtures already written (the prototype page need not be at hand).

import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const KINDS: Record<string, string> = {
	note: 'note',
	info: 'note',
	tip: 'tip',
	hint: 'tip',
	important: 'important',
	warning: 'warning',
	warn: 'warning',
	caution: 'caution',
	danger: 'caution',
	error: 'caution',
	insight: 'insight',
};

const LABELS: Record<string, string> = {
	note: 'Note',
	tip: 'Tip',
	important: 'Important',
	warning: 'Warning',
	caution: 'Caution',
	insight: 'Insight',
};

// The prototype's callout icons (`IC.warn` for warning and caution, `IC.info` for the rest).
const ICON_INFO =
	'<svg class="ico co-ic" viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="6.25"/><path d="M8 7.25v3.75M8 4.9v.1"/></svg>';
const ICON_WARN =
	'<svg class="ico co-ic" viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.25 14.25 13H1.75z"/><path d="M8 6.5v3M8 11.25v.1"/></svg>';

/** `html` (the prototype's rendering of `src`) as the spec draws it. */
export function followSpec(src: string, html: string): string {
	// The marker lines of the top-level quotes, in order: what each `<blockquote><p>[!…` holds.
	const markers = [...src.matchAll(/^> ?\[!([A-Za-z]+)\]([^\n]*)$/gm)].map(m => ({ name: m[1], title: m[2].trim() }));
	let marker = 0;
	let out = html.replace(/<blockquote><p>\[!([A-Za-z]+)\]([\s\S]*?)<\/p>([\s\S]*?)<\/blockquote>/g, (whole, name: string, rest: string, after: string) => {
		const kind = KINDS[name.toLowerCase()];
		const text = rest.trimStart();
		// Its marker line: the next one of the name that titles this paragraph, else the next one
		// of the name (marker lines of callouts the prototype drew come between).
		const escaped = (t: string) => t.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
		const later = markers.slice(marker).filter(m => m.name === name);
		const m = later.find(m => m.title && text.startsWith(escaped(m.title))) ?? later.find(m => !m.title);
		if (!kind || !m) return whole;
		marker = markers.indexOf(m) + 1;
		const title = escaped(m.title);
		// The paragraph joined the marker line and the lines after it with a space.
		const body = text.slice(title.length).trim();
		const head = title ? `<div class="co-title">${title}</div>` : '';
		const icon = kind === 'warning' || kind === 'caution' ? ICON_WARN : ICON_INFO;
		return `<div class="callout ${kind}">${icon}<div class="co-body">${head}${body ? `<p>${body}</p>` : ''}${after}</div></div>`;
	});
	// Untitled callouts take their kind's label.
	out = out.replace(/(<div class="callout ([a-z]+)"><svg[^>]*>(?:(?!<\/svg>)[\s\S])*<\/svg><div class="co-body">)(?!<div class="co-title">)/g, (_, open: string, kind: string) => `${open}<div class="co-title">${LABELS[kind]}</div>`);
	return out;
}

if (import.meta.main) {
	const dir = join(import.meta.dir, '..', '..', '..', 'crates', 'markdown', 'tests', 'fixtures');
	let changed = 0;
	for (const file of readdirSync(dir).filter(f => f.endsWith('.json'))) {
		const path = join(dir, file);
		const fixture = JSON.parse(readFileSync(path, 'utf8'));
		const html = followSpec(fixture.src, fixture.html);
		if (html !== fixture.html) {
			fixture.html = html;
			writeFileSync(path, JSON.stringify(fixture, null, '\t') + '\n');
			changed++;
		}
	}
	console.log(`brought ${changed} fixtures to the spec`);
}
