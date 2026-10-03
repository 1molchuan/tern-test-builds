// Renders ```mermaid fences (mdBook has no built-in support): each
// `code.language-mermaid` block is swapped for a `pre.mermaid` and drawn by
// Mermaid, loaded from the CDN only on pages that have a diagram.
(() => {
	const blocks = document.querySelectorAll('pre > code.language-mermaid');
	if (!blocks.length) return;
	const html = document.documentElement.classList;
	const light = html.contains('light') || html.contains('rust');
	for (const code of blocks) {
		const pre = document.createElement('pre');
		pre.className = 'mermaid';
		pre.textContent = code.textContent;
		code.parentElement.replaceWith(pre);
	}
	import('https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs').then(({ default: mermaid }) => {
		mermaid.initialize({ startOnLoad: false, theme: light ? 'default' : 'dark' });
		mermaid.run({ querySelector: 'pre.mermaid' });
	});
})();
