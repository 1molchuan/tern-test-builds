# Recipes — copy-ready CSS in the house style

Use these house recipes with the shipping sheets (`crates/kit/styles`, `crates/app/styles`, `crates/reel/styles/reel.css`, `crates/tern/styles`). Native effect grammar and copy-ready gallery declarations live in `engine-fx.md` and `crates/window/examples/effects/effects.css`. Prefer CSS extensions over custom painters. Use tokens; a literal product color carries both themes as `light-dark(light, dark)`, a tint is relative to its token (`rgb(from var(--accent) r g b/10%)`).

Treat these as Stencil recipes, not recovered Apple constants. In particular, CSS blur/saturation, displacement lenses, chromatic fringes and press timings approximate a look; native Liquid Glass uses a distinct `glassBackground` pipeline whose private input values are not CSS-equivalent lengths. Read appearance §5 and touches §2/§6 for versioned evidence and limits.

Contents: Rim · Glass popover · Small adaptive glass · Shaped glass · Liquid glass bar · Contrast and cursors · Panel · Nav row · Selection row · Machine strings that truncate · Content-sized fields · Scroll-edge shadow · Chip / tier badge · Keycap · Segmented thumb · Diff line · Floating action bar · Toast · Skeleton shimmer · Empty-state ring · Arrival animations · Resize grip · Sidebar shapes

## Rim (edge catches light)
One property, painted above the element's children in the band just inside the border edge, following border-radius and corner shape; the image is laid out over the border box, so a vertical gradient lights the top, the sides and the bottom. Not hit-testable; gradients only (no `url()`).
```css
.float{-stencil-rim:var(--rim)}                 /* -stencil-rim-width: hairline (1 device px) is the default */
/* theme.css: white .95 at the top → .30 by 140px → .55 at the bottom; dark .04 → .025 → .03 (+8…9 L over a dark face) */
--rim:linear-gradient(180deg,light-dark(rgb(255 255 255/95%),rgb(255 255 255/4%)),
  light-dark(rgb(255 255 255/30%),rgb(255 255 255/2.5%)) 140px,light-dark(rgb(255 255 255/55%),rgb(255 255 255/3%)));
```
A floating surface's rim is white all the way round (apple-craft §2): the dark line belongs outside, in the shadow ladder, and an ink line inside it makes a 2px border. `--modal-rim` is the top stop alone. No masked `::after` rims, no `inset 0 1px 0` highlights.

## Glass popover (menus, palette, dialogs, ghosts)
```css
.float{border-radius:12px;background:var(--pop-glass);backdrop-filter:var(--pop-filter);
  box-shadow:var(--pop-shadow);-stencil-rim:var(--rim);-stencil-backdrop-sense:auto;
  transition:box-shadow .2s var(--ease);
  &:-stencil-backdrop-busy{box-shadow:var(--pop-shadow-busy)}         /* deeper over text and busy backdrops */
  &.arrive:not(.closing){animation:popIn .22s var(--out)}   /* exits must win over more specific arrivals */
  &.closing{/* kit's :root .closing: opacity → 0 + blur(2px) over --leave-pop while the material ramps down */}}
@keyframes popIn{from{backdrop-filter:blur(0);background:transparent;transform:scale(.97) translateY(-3px)}}  /* material ramps in at opacity 1 */
/* theme.css: the ladder — edge outside, contact, near, soft drop; no inset, the rim carries the light */
--pop-edge:light-dark(rgb(0 0 0/17%),rgb(0 0 0/60%));
--pop-shadow:0 0 0 .5px var(--pop-edge),0 1px 2px light-dark(rgb(0 0 0/1.5%),rgb(0 0 0/35%)),   /* light layers small: they share the edge's pixel row */
  0 3px 8px light-dark(rgb(0 0 0/2.5%),rgb(0 0 0/30%)),0 8px 21px -7px light-dark(rgb(0 0 0/9%),rgb(0 0 0/55%));   /* bottom −23%, gone by ~14pt */
```
Modals take the same steps one size up (`--modal-bg`/`--modal-filter`/`--modal-shadow`: `0 1px 3px` 1%, `0 4px 10px` 2%, `0 10px 24px -8px` at 11%; bottom −24%, gone by ~18pt); `-busy` twins multiply the alphas (contact included) by ~1.6 and the blur by 1.25. Static cards take `--card-shadow`, anything dragged or moving `--lift-shadow`. No accent in the fill, the rim or the shadow; no colored bloom; no `0 0 0 1px var(--l2|--l3)` ring; no `opacity < 1` at rest. `bun tools/css/shadows.ts` (in `bun run lint`) flags spread < −⅓ blur, tinted or non-black shadows (except `--live`) and those rings; `/* shadow-lint: allow <why> */` documents an exception.

## Small adaptive glass (pills, chips over content)
```css
.pill{background:var(--pop-glass);backdrop-filter:blur(10px) saturate(180%);   /* small glass: 10px (Apple's 5 at half res) */
  -stencil-rim:var(--rim);-stencil-backdrop-sense:auto;color:var(--t1);
  &:-stencil-backdrop-dark{color:white}                                 /* flips with the backdrop; hysteresis built in */
  .ico{color:color-mix(in oklab,var(--backdrop-color),currentColor 75%)}}   /* vibrant-ish ink: a little of what's behind */
```
`:-stencil-backdrop-dark` (mean luminance < .40 on, > .50 off), `:-stencil-backdrop-busy` (std-dev > .12 on, < .08 off) and the inherited `--backdrop-color` are measured from what the backdrop-filter sees, 1–2 frames late, deterministic in `shot`, never on WebGPU. The sensing element becomes its own layer. Menus, sidebars and sheets don't flip; only small glass does. Vibrancy applies only to ink directly on glass; ink on a ≥50% opaque fill (or any gradient/image background) keeps its color.

## Shaped glass (a `-stencil-shape` union: pills that merge with bubbles)
`box-shadow` can't follow a union, so the parent of its layers casts it; the fill goes near opaque so the shadow under it doesn't gray the glass (omp-pickers.css `.pk-sbar`). The contact line is an outset stroke (crisp, unlike a blurred drop-shadow):
```css
.bar{filter:drop-shadow(0 1px 2px light-dark(rgb(0 0 0/8%),rgb(0 0 0/40%))) drop-shadow(0 6px 14px light-dark(rgb(0 0 0/12%),rgb(0 0 0/45%)))}
.bar .body{background:rgb(from var(--pop-face) r g b/92%)}
.bar .rim{-stencil-shape-stroke:1px;background:linear-gradient(180deg,var(--modal-rim),light-dark(rgb(255 255 255/45%),rgb(255 255 255/6%)))}
.bar .edge{-stencil-shape-stroke:.5px outside;background:var(--pop-edge);pointer-events:none}  /* outside the union, necks included */
```
Icons on it are ink (`--t2`, `--t1` on hover); only the active item's ring wears a hue; the active label is a copy clipped to the moving fill (`motion::clip_frame`/`clip_glide`).

## Liquid glass bar (one hero per screen)
Use the current analytic refraction declaration from `crates/app/styles/glass.css`:
```css
.glass.refract {
  backdrop-filter: blur(12px) analytic-lens(12px, 1px 1.5px 2px, 0.25px) saturate(1.25);
}
```
For a true joined bud/merge, pair it with `-stencil-shape: shape-union(...)` rather than resizing a displacement map. `engine-fx.md` gives the complete grammar, including living `color-field`, perimeter rims and snapshot capture/removal. Keep the rim (`-stencil-rim`, or `-stencil-shape-stroke` on the union) and separate content timing; ordinary box reveals can still use kit motion helpers.

Every glass surface needs opaque and contrast variants. Kit routes the real preferences and supplies shared fallbacks; add product-specific treatment when overriding its materials. Gallery fallback pattern:
```css
@media (prefers-reduced-transparency: reduce) {
  .glass.refract { backdrop-filter: none; background: var(--raise); }
}
@media (prefers-contrast: more) {
  .glass { border: 1px solid var(--t2); }
}
```

## Contrast and cursors

- Use `--t3` for metadata; `--ink3` is decorative only.
- White text/glyphs go on `--accent-fill`, `--ok-fill`, `--bad-fill`, `--live-fill` or `--ink-pen-fill`. Keep plain status tokens for text/tints.
- Use `color:var(--grad-ink)` on `background:var(--grad)`. Kit's gradient ink is dark `#05070b`; Tern derives it per theme and uses a neutral `--tn-grad-face` with a gradient rim when no single ink is safe across the gradient. Preserve the terminal palette.
- Use the arrow for buttons, app navigation and file-open items, including anchor-shaped app actions; use the pointer for true URL links. Retain resize/text cursors where they describe the interaction.

## Panel
```css
#panel{position:fixed;top:var(--top);left:var(--side);right:8px;bottom:8px;border-radius:var(--r-panel);background:var(--panel);overflow:hidden;
  box-shadow:0 1px 2px rgb(0 0 0/4%),0 30px 80px -24px light-dark(rgb(0 0 0/16%),rgb(0 0 0/90%));-stencil-rim:var(--rim);transition:left .5s var(--out)}
```

## Nav row (and its active card)
```css
.nav-row{height:32px;display:flex;align-items:center;gap:10px;padding:0 8px 0 10px;border-radius:8px;color:var(--t2);font-size:14px;white-space:nowrap;transition:background-color .15s var(--ease),color .15s var(--ease),transform .3s var(--out)}
.nav-row:hover{background:var(--l1);color:var(--t1);transition:background-color 0s,color 0s,transform .3s var(--out)}   /* lands with the pointer, eases out behind it */
.nav-row:active{background:var(--l2)}                                                                                  /* a row tints on press, never dips */
.nav-row.on{background:light-dark(var(--card),rgb(255 255 255/8%));color:var(--t1);box-shadow:var(--card-shadow)}
.nav-row .meta{margin-left:auto;font-size:var(--fs-meta);font-variant-numeric:tabular-nums;color:var(--t4)}
```

## Selection row (menus, listbox, completion, pickers, trees, graph rows)
One inset rounded plate everywhere; no leading 2px bar plus tint plus ring.
```css
.row{height:var(--menu-row);margin:0 var(--menu-pad);border-radius:var(--row-r);
  &:hover{background:var(--row-hover)} &:active{background:var(--row-press)}
  &.cur{background:var(--row-cur-idle)} :focus-within>&.cur{background:var(--row-cur)}   /* accent 12%/18% only while the list has focus */
  &.cur:focus-visible,&.kb{box-shadow:var(--row-focus)}}                               /* inset 0 0 0 1px accent 50% */
```
Menu separators are 11px; shortcuts are `Kbds::plain()` (`.kbds.plain`, one `--t3` glyph string).

## Machine strings that truncate
```css
.path{white-space:nowrap;overflow:hidden;text-overflow:ellipsis;-stencil-ellipsis-at:path}   /* src/…/view/app.rs: whole segments go, the leaf stays */
.cmd,.branch{white-space:nowrap;overflow:hidden;text-overflow:ellipsis;-stencil-ellipsis-at:middle}
```
Full value in `title`. Bidi lines and line-clamp's last line still cut at the end.

## Content-sized fields
```css
.composer textarea{field-sizing:content;min-height:40px;max-height:240px}   /* as tall as its lines at the real width */
.inline-name input{field-sizing:content;min-width:4ch}                     /* as wide as its text (+1px caret); empty = placeholder */
```
Kit: `TextArea::min_rows(n).max_rows(m)` grows via field-sizing; `TextArea::rows(n)` is fixed.

## Scroll-edge shadow
```css
.pane{timeline-scope:--body}
.pane .scroller{scroll-timeline-name:--body;scroll-timeline-axis:block}
.pane .bar{animation:edge linear both;animation-timeline:--body;animation-range:0 24px}
@keyframes edge{from{box-shadow:0 1px 0 transparent}to{box-shadow:0 1px 0 var(--l1),0 4px 12px -4px rgb(0 0 0/8%)}}
```
Set the timeline longhands after any `animation` shorthand (it doesn't reset them); no `view()` timelines, no `animationend`; `motion-at` doesn't seek them. For a list edge without a timeline: `Listbox::fade_edges()` / `.kit-scroll-fade` (18px mask).

## Chip / tier badge (tone via one color var)
```css
.tier-focus{--tc:var(--ink-pen)} .tier-review{--tc:var(--accent)} .tier-ezpz{--tc:var(--t2)}
.tb{height:18px;padding:0 6px;border-radius:999px;display:inline-flex;align-items:center;gap:5px;font:500 11px/1 var(--sans);
  color:var(--tc);background:rgb(from var(--tc) r g b/10%);box-shadow:inset 0 0 0 1px rgb(from var(--tc) r g b/22%)}
```

## Keycap
```css
.kbd{display:inline-flex;align-items:center;justify-content:center;min-width:18px;height:18px;padding:0 5px;border-radius:5px;font:500 var(--fs-cap)/1 var(--sans);color:var(--t2);background:var(--l1);box-shadow:inset 0 0 0 1px var(--l2),inset 0 -1px 0 var(--l1)}
```
Inside buttons the keys are no caps (a box in a box): a quiet suffix in the button's own ink, `.btn .kbd{min-width:0;height:auto;padding:0;background:none;box-shadow:none;font:500 var(--fs-cap)/1 var(--sans);color:inherit;opacity:.5}` (`.65` on filled faces); the tooltip still draws them as caps (16px). Menus and dense rows take no caps at all: `Kbds::plain()` renders one `--t3` glyph string (`⇧⌘C`). Surface buttons (`.sf-button`) do the same.

## Segmented thumb
```css
.seg{position:relative;display:flex;height:30px;padding:2px;border-radius:9px;background:var(--l1);box-shadow:inset 0 0 0 1px var(--l1)}
.seg button{position:relative;z-index:1;height:26px;padding:0 12px;border-radius:7px;font-size:13px;font-weight:500;color:var(--t3)}
.seg button.on{color:var(--t1)}
.seg .mthumb{position:absolute;top:2px;bottom:2px;left:2px;border-radius:7px;background:var(--card);box-shadow:var(--card-shadow);transition:transform 500ms spring(500ms,.15)}
```

Hand-built `.pf-seg` groups get the same `.mode-seg` thumb from `stencil_kit::slide_thumb(ui, seg)`.

## Diff line
```css
.dl{display:flex;white-space:pre;font:12px/20px var(--mono)}
.dl .gut{width:44px;flex:none;text-align:right;padding-right:12px;color:var(--t4);font-size:11px;user-select:none}
.dl.add{background:rgb(from var(--ok) r g b/7%)} .dl.add .gut{box-shadow:inset 2px 0 0 rgb(from var(--ok) r g b/60%)}
.dl.del{background:rgb(from var(--bad) r g b/8%)} .dl.del .gut{box-shadow:inset 2px 0 0 rgb(from var(--bad) r g b/60%)}
```
Empty side of a split pair: diagonal hatch `repeating-linear-gradient(135deg,var(--l1) 0 1px,transparent 1px 7px)`.

## Floating action bar (bottom of a surface)
```css
.foot{position:absolute;left:0;right:0;bottom:0;padding:26px 16px 14px;background:linear-gradient(180deg,transparent,var(--xp-bg) 42%);z-index:3}
.bar{display:flex;align-items:center;gap:8px;height:46px;padding:0 7px 0 14px;border-radius:14px;background:var(--pop-glass);
  backdrop-filter:var(--pop-filter);box-shadow:var(--pop-shadow);-stencil-rim:var(--rim);animation:barIn .5s var(--out)}
@keyframes barIn{from{opacity:0;transform:translateY(12px)}}
```

## Toast
Kit `stencil_kit::toast(ui, text, sub)`: bottom-center, 40px, radius 12, glass, check icon `--ok`, `--t3` sub-line, fades after 2.2s. Errors: same shell, `--bad` warn icon, `--bad-ink` title, stay ~5s; no colored ring. Toasts rise 12px above an open `[aria-modal=true]` sheet (hosts may set `--toast-bottom`) and leave through `motion::leave`. In a window ≤600px wide (a phone) the title stands over the sub-line, both wrapping, the sub-line in the body face (`--t2`).

## Skeleton shimmer
```css
.sk{height:10px;border-radius:5px;background:linear-gradient(90deg,var(--l1) 0,var(--l2) 40%,var(--l1) 80%);background-size:300% 100%;animation:sk 1.6s var(--ease) infinite}
@keyframes sk{from{background-position:100% 0}to{background-position:-100% 0}}
```

## Empty-state ring
```css
.ring{width:44px;height:44px;border-radius:50%;box-shadow:inset 0 0 0 1px rgb(from var(--accent) r g b/22%);position:relative}
.ring::before,.ring::after{content:"";position:absolute;inset:0;border-radius:50%;box-shadow:inset 0 0 0 1px rgb(from var(--accent) r g b/35%);animation:hintRing 2.8s var(--ease) infinite}
.ring::after{animation-delay:.35s}
@keyframes hintRing{0%{transform:scale(.3);opacity:0}30%{opacity:1}100%{transform:scale(1.5);opacity:0}}
```

## Arrival animations
```css
@keyframes rise{from{opacity:0;transform:translateY(6px)}to{opacity:1;transform:none}}
.item{animation:rise .2s var(--out) both;animation-delay:calc(var(--i) * 30ms)}
@keyframes segIn{from{opacity:0;transform:translateX(-4px)}}      /* breadcrumbs */
@keyframes inspIn{from{opacity:0;transform:translateX(14px)}}     /* docked sheets */
```
Exits are kit's: transients close through `motion::leave` with `--leave-pop` 120ms / `--leave-modal` 140ms / `--leave-sheet` 180ms and the shared `:root .closing` (opacity → 0, `blur(2px)`, material ramping down). Symbol/label swaps use `motion::replace` (old out 90ms, new in snappy, never both); moving panes `motion::glide`; meters and fills a clip-path reveal on a spring, never `width`. Arrivals on selectors more specific than `.closing` need `:not(.closing)`. Reduce Motion is engine-level (travel dropped, fades capped at 150ms); no per-sheet overrides.

## Resize grip (sheets, drawers)
A 7px invisible hit strip on the edge; on hover/drag a 1px `rgb(from var(--accent) r g b/45%)` line; `set_pointer_capture` on press; persist the size on release; double-click resets.
```css
.grip{position:absolute;top:0;bottom:0;left:-3px;width:7px;cursor:col-resize}
.grip:hover,.grip.dragging{background:linear-gradient(90deg,transparent 3px,rgb(from var(--accent) r g b/45%) 3px 4px,transparent 4px)}
```

## Sidebar shapes
Which shape when: SKILL.md §1 Sidebar shapes. All ship in kit; the snippets are the load-bearing rules.

### Docked tree (`Tree`, `TreePane`, `kit/styles/tree.css`)
```rust
// html.side-docked drops #sidebar and sets --side to the 8px gutter; the pane goes first in #panel.
let root = ui.root();
ui.add_class(root, "side-docked");
let tree = Tree::default().label("Repository").selected("changes")
	.items(vec![
		TreeItem::new("changes", "Changes").icon(Icon::Diff).badge("3"),
		TreeItem::section("branches", "Branches").meta("2").spaced().children(vec![
			TreeItem::new("main", "main").icon(Icon::Check).meta("↑0 ↓0").current(true),
		]),
		TreeItem::section("remotes", "Remotes"), // empty: dims, chevron shut
	])
	.on_select(|app: &mut App, id| app.show(id))
	.on_activate(|app: &mut App, id| app.checkout(id))
	.on_toggle(|app: &mut App, id, open| app.remember_open(id, open));
let pane = Component::mount(TreePane::default().placeholder("Filter").tree(tree), ui, panel);
// later, on state change: pane.tree.set_items(ui, &items) — reconciles by id, keeps folds + selection.
```
```css
.tree-row{height:24px;gap:7px;padding:0 10px 0 calc(10px + var(--d) * 14px);font-size:var(--fs-meta);color:var(--t2)}
.tree-row.on{background:var(--row-cur-idle);border-radius:var(--row-r);color:var(--t1)}  /* the selection plate; --row-cur while the tree has focus */
.tree-kids{display:grid;grid-template-rows:1fr;transition:grid-template-rows .3s var(--out)}      /* fold */
.tree-node.shut>.tree-kids{grid-template-rows:0fr}
.tree-kids>div::before{content:"";position:absolute;top:0;bottom:0;left:calc(15px + var(--d) * 14px);width:1px;background:var(--l2)} /* guide at the parent's chevron */
.tree-pane{width:232px;background:light-dark(var(--raise),#0d0d0f);box-shadow:inset -1px 0 0 var(--l2)}
```
Virtualized: `flatten(&items, &|i| open.contains(&i.id))`, pool `div`s absolutely positioned at `i * TREE_ROW`, `row.sync(ui, node)` paints content, `--d`, `.shut` and the guides as per-row background lines.

### Floating card (`html.side-float`, `app/styles/side.css`)
Root class only; the sidebar's markup stays the list's (`.side-filter`, `NavGroup`/`NavRow`, `.side-foot`).
```css
html.side-float{--side:252px}  html.side-float.side-collapsed{--side:0px}
html.side-float #sidebar{left:8px;bottom:8px;width:236px;padding:8px 8px 12px;gap:6px;border-radius:var(--r-panel);background:var(--panel);
  box-shadow:0 1px 2px rgb(0 0 0/4%),0 30px 80px -24px light-dark(rgb(0 0 0/16%),rgb(0 0 0/90%));-stencil-rim:var(--rim)}
html.side-float #sidebar .nav-row.on{background:var(--l2);box-shadow:none}             /* gray selection */
html.side-float .nav-head .chev{order:-1;margin-left:-2px;opacity:1;color:var(--t4)}     /* carets first, always */
```
Empty kinds fold into one row (any sidebar): `<button class="nav-fold" title="Remotes, stashes, …"><i:chev/><span class="lbl">Remotes, stashes, worktrees…</span><span class="n">0</span></button>` — 26px, 12px `--t4`, caret turned −90°, tabular count right.
