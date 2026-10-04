# Palette, Stylesheets and Icons

A program can bring its own colors (`t`), its own CSS (`s`) and its own icon
glyphs. Each is optional: without them, Tern draws the surface in its own
theme.

## Program palette

Right after `o` and before the surface's first `f`, send your whole resolved
theme with the `t` verb (feature `program-palette`):

```json
{"sf":"s1","dark":{"accent":"#00b4ff","muted":"#9ca3b0","toolSuccessBg":"#0f2a1c"},"light":{…},
 "name":{"dark":"titanium","light":"light"}}
```

- Each variant maps every token you style with to `#rrggbb`: text tokens
  (`accent`, `muted`, omp's `toolTitle`, `mdHeading`, `statusLineModel`,
  `syntax*`, `toolDiff*`, …) and background tokens (`userMessageBg`,
  `toolPendingBg`, `toolSuccessBg`, `toolErrorBg`, `customMessageBg`,
  `selectedBg`, `statusLineBg`, `pageBg`, `cardBg`, `infoBg`). Leave out a
  token you keep at the terminal's default.
- `sf` names the surface; without it the palette goes to the live surface. A
  `t` replaces the previous palette whole. Resend it whenever your theme or
  chosen variant changes; Tern applies it at once, with no frame needed.
- The palette stays with the surface after close, so its scrollback keeps its
  colors.

With "Use program colors" on (the default):

- span tokens and role colors come straight from the palette;
- the semantic tokens (`accent`, `success`, `warning`, `error`, `muted`,
  `dim`, `ins`, `del`, `link`, `path`, `code`, `mark`) and the tones resolve
  through it (`ins` → `toolDiffAdded`, `pending` → `toolPendingBg`, `user` →
  `userMessageBg`, …);
- background tokens become card and selection tints, blended over Tern's
  surface so its glass and hairlines survive;
- `syntax*` tokens color code highlighting and Markdown fences.

Tern still owns the pane around the surface, typography, layout and motion,
and corrects every program color for contrast against the surface it lands
on. With the setting off, Tern resolves tones, tokens and roles through its
own theme, mapping your token names to the nearest semantic tone; the palette
is kept, so switching back needs no resend. Tern picks the variant matching
its own appearance and tells you which with `{"ev":"theme","dark":bool}`; a
program with one variant gets that one either way.

The palette reaches style sheets as CSS variables (`--sf-p-<token>`, the
`--sf-c-*` and `--sf-tint-*` families): see
[CSS Variables](../styles/variables.md).

## Stylesheets

```text
ESC _ tsp;s;{"sf":"s1","name":"main","css":".ask label{display:flex;gap:8px}"} ESC \
```

`s` (feature `styles`) installs or replaces stylesheet `name` (1–64 of
`A–Z a–z 0–9 _ -`) of surface `sf`, the live surface when absent; a null,
absent or empty `css` removes it.

- A surface's sheets cascade after Tern's own in the order they were first
  sent; a replaced sheet keeps its place.
- They stay with the surface after close, so its scrollback keeps its look,
  and snapshots replay them.
- A surface holds at most 256 KiB of CSS. An `s` over that, with a bad name or
  for an unknown surface is rejected with an `error` event and changes
  nothing.
- **Confined to the surface.** Every selector is relative to the surface:
  `.ask label` matches inside its `main`, `dock` and `layer` regions and
  nowhere else. Tern's chrome, other panes and other surfaces are out of
  reach. The scope adds no specificity, so your rule beats a Tern rule of
  equal specificity.
- **Out of reach.** Declarations with `url()` and `position: fixed` are
  dropped; `@font-face` and `@import` are ignored. A sheet's `@keyframes`
  are its own; an animation naming keyframes the sheet doesn't define gets
  Tern's.
- **Errors.** The window skips what it can't parse and reports a sheet's
  problems once per version: `{"ev":"error","sf","sheet":name,"msg":"<line>:<col>: …"}`.

The hooks to target, the cascade and recipes are in
[Styling Views](../styles/index.md); what the CSS engine supports is in
[Supported CSS](../styles/css.md). Plugins don't send `s`: their sheets come
from the manifest and `tern.css`.

## Icons and glyphs

- **Named icons.** Fixed icon slots (`icon` nodes, an `item`'s or `seg`'s
  `icon`, the icon a `role` picks for a card) take names from Tern's icon set.
  The names are listed in [Data](../elements/data.md#icon).
- **Glyphs in text.** Icons inside running text are Nerd Font codepoints
  (Private Use Area) in spans with the `icon` token, keeping any color token
  (`"statusLineModel icon"`). Tern draws `icon` spans in its monospaced Nerd
  Font face at icon metrics, with its own gap, so drop the padding space you
  would put after a glyph in a terminal. Text that isn't spans (an editor's
  buffer, `md` prose) can't be split on the wire, so Tern splits its Private
  Use Area runs into icon spans itself. Don't send emoji or Unicode stand-ins
  for icons.
