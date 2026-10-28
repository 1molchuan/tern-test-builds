# Recipes — copy-ready CSS in the house style

Use these house recipes with the shipping sheets (`crates/kit/styles`, `crates/app/styles`, `crates/reel/styles/reel.css`, `crates/tern/styles`). Native effect grammar and copy-ready gallery declarations live in `engine-fx.md` and `crates/window/examples/effects/effects.css`. Prefer CSS extensions over custom painters. Use tokens; a literal product color carries both themes as `light-dark(light, dark)`, a tint is relative to its token (`rgb(from var(--accent) r g b/10%)`).

Treat these as Stencil recipes, not recovered Apple constants. In particular, CSS blur/saturation, displacement lenses, chromatic fringes and press timings approximate a look; native Liquid Glass uses a distinct `glassBackground` pipeline whose private input values are not CSS-equivalent lengths. Read appearance §5 and touches §2/§6 for versioned evidence and limits.

Contents: Rim · Glass popover · Liquid glass bar · Contrast and cursors · Panel · Nav row · Chip / tier badge · Keycap · Segmented thumb · Diff line · Floating action bar · Toast · Skeleton shimmer · Empty-state ring · Arrival animations · Resize grip · Sidebar shapes · Dock

## Rim (edge catches light)
```css
.surface{position:relative;isolation:isolate;border-radius:var(--r-panel)}
.surface::after{content:"";position:absolute;inset:0;border-radius:inherit;padding:1px;pointer-events:none;z-index:20;
  background:linear-gradient(180deg,light-dark(rgba(255,255,255,.95),rgba(255,255,255,.2)),light-dark(rgba(24,26,44,.06),rgba(255,255,255,.07)) 140px,light-dark(rgba(24,26,44,.08),rgba(255,255,255,.05)));
  -webkit-mask:linear-gradient(#000 0 0) content-box,linear-gradient(#000 0 0);-webkit-mask-composite:xor;mask-composite:exclude}
```

## Glass popover (menus, palette, dialogs, ghosts)
```css
.float{border-radius:12px;background:var(--pop-bg);-webkit-backdrop-filter:blur(24px) saturate(180%);backdrop-filter:blur(24px) saturate(180%);
  box-shadow:0 0 0 1px var(--l2),0 18px 50px -12px rgba(0,0,0,.3),inset 0 1px 0 var(--glass-hi);animation:popIn .22s var(--out)}
@keyframes popIn{from{opacity:0;transform:scale(.97) translateY(-3px)}}
```
Palette scale: radius 16, `blur(32px) saturate(190%)`, extra `0 0 120px -40px rgb(from var(--accent) r g b/35%)` bloom.

## Liquid glass bar (one hero per screen)
Use the current analytic refraction declaration from `crates/app/styles/glass.css`:
```css
.glass.refract {
  backdrop-filter: blur(12px) analytic-lens(12px, 1px 1.5px 2px, 0.25px) saturate(1.25);
}
```
For a true joined bud/merge, pair it with `-stencil-shape: shape-union(...)` rather than resizing a displacement map. `engine-fx.md` gives the complete grammar, including living `color-field`, perimeter rims and snapshot capture/removal. Keep the masked rim and separate content timing; ordinary box reveals can still use kit motion helpers.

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
  box-shadow:0 1px 2px rgba(0,0,0,.04),0 30px 80px -40px rgba(24,30,70,.28);transition:left .5s var(--out)}
[data-theme=dark] #panel{box-shadow:0 40px 120px -40px rgba(0,0,0,.9)}
```

## Nav row (and its active card)
```css
.nav-row{height:32px;display:flex;align-items:center;gap:10px;padding:0 8px 0 10px;border-radius:8px;color:var(--t2);font-size:14px;white-space:nowrap;transition:background .15s,color .15s,transform .1s}
.nav-row:hover{background:var(--l1);color:var(--t1)}
.nav-row.on{background:light-dark(var(--card),rgba(255,255,255,.08));color:var(--t1);box-shadow:0 0 0 1px var(--l1),0 1px 2px rgba(0,0,0,.05)}
[data-theme=dark] .nav-row.on{box-shadow:inset 0 1px 0 rgba(255,255,255,.05)}   /* a shadow that changes shape stays a twin */
.nav-row .meta{margin-left:auto;font:11.5px var(--mono);color:var(--t4)}
```

## Chip / tier badge (tone via one color var)
```css
.tier-focus{--tc:var(--ink-pen)} .tier-review{--tc:var(--accent)} .tier-ezpz{--tc:var(--t2)}
.tb{height:18px;padding:0 6px;border-radius:999px;display:inline-flex;align-items:center;gap:5px;font:500 11px/1 var(--sans);
  color:var(--tc);background:rgb(from var(--tc) r g b/10%);box-shadow:inset 0 0 0 1px rgb(from var(--tc) r g b/22%)}
```

## Keycap
```css
.kbd{display:inline-flex;align-items:center;justify-content:center;min-width:20px;height:20px;padding:0 5px;border-radius:5px;font:500 11px/1 var(--mono);color:var(--t2);background:var(--l1);box-shadow:inset 0 0 0 1px var(--l2),inset 0 -1px 0 var(--l1)}
```
Inside buttons: `.btn.sm .kbd{height:17px;min-width:17px;font-size:10.5px;margin-right:-4px}`; on an `.on` button tint it with the accent.

## Segmented thumb
```css
.seg{position:relative;display:flex;height:30px;padding:2px;border-radius:9px;background:var(--l1);box-shadow:inset 0 0 0 1px var(--l1)}
.seg button{position:relative;z-index:1;height:26px;padding:0 12px;border-radius:7px;font-size:13px;font-weight:500;color:var(--t3)}
.seg button.on{color:var(--t1)}
.seg .mthumb{position:absolute;top:2px;bottom:2px;left:2px;border-radius:7px;background:var(--card);box-shadow:0 1px 2px rgba(0,0,0,.08),0 0 0 1px var(--l1);transition:transform .45s var(--out)}
```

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
.bar{display:flex;align-items:center;gap:8px;height:46px;padding:0 7px 0 14px;border-radius:14px;background:var(--pop-bg);
  -webkit-backdrop-filter:blur(24px) saturate(180%);backdrop-filter:blur(24px) saturate(180%);
  box-shadow:0 0 0 1px var(--l2),0 16px 40px -18px rgba(0,0,0,.35),inset 0 1px 0 var(--glass-hi);animation:barIn .5s var(--out)}
@keyframes barIn{from{opacity:0;transform:translateY(12px)}}
```

## Toast
Kit `stencil_kit::toast(ui, text, sub)`: bottom-center, 40px, radius 12, glass, check icon `--ok`, mono sub-line, fades after 2.2s. Errors: same shell, `--bad` warn icon, 1px `rgba(229,72,77,.35)` ring, stay ~5s. In a window ≤600px wide (a phone) the title stands over the sub-line, both wrapping, the sub-line in the body face (`--t2`).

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

## Resize grip (sheets, drawers)
A 7px invisible hit strip on the edge; on hover/drag a 1px `rgb(from var(--accent) r g b/45%)` line; `set_pointer_capture` on press; persist the size on release; double-click resets.
```css
.grip{position:absolute;top:0;bottom:0;left:-3px;width:7px;cursor:col-resize}
.grip:hover,.grip.dragging{background:linear-gradient(90deg,transparent 3px,rgb(from var(--accent) r g b/45%) 3px 4px,transparent 4px)}
```

## Sidebar shapes
Which shape when: SKILL.md §1 Sidebar shapes. All ship in kit; the snippets are the load-bearing rules.

### Navigator (`Navigator`, `kit/styles/navigator.css`)
```rust
let nav = Navigator::<App>::default()
	.toggle(NavToggle::new("changes", "Changes", Icon::Diff).keys("W"))   // a sheet beside the main surface
	.toggle(NavToggle::new("terminal", "Terminal", Icon::Terminal).keys("⌃`")) // a drawer
	.kind(NavKind::new("branches", "Branches", Icon::Branch).keys("1").action(Icon::Plus, "New branch", "New branch  ⌘B"))
	.kind(NavKind::new("remotes", "Remotes", Icon::Globe).keys("2"))
	.active(&settings.kind).collapsed(settings.collapsed)
	.follow(panel)                                   // #panel's left rides the morph
	.on_toggle(|app: &mut App, key| app.flip(key))   // app calls set_pressed
	.on_kind(|app: &mut App, key| app.persist_kind(key))
	.on_filter(|app: &mut App, q| app.filter(q))
	.on_action(|app: &mut App, kind| app.create(kind))
	.on_expand(|app: &mut App| app.set_collapsed(false));
let nav = Component::mount(nav, ui, sidebar);         // #sidebar becomes .nv-host
// sync: nav.set_pressed(ui, "changes", open); nav.set_toggle_mark(ui, "changes", ToggleMark::Count(3));
//       nav.set_count(ui, "remotes", 0) (dims, "Remotes · none"); rows into nav.list; foot into nav.foot;
//       nav.set_foot_mark(ui, Icon::Branch, "main · 1 ahead", "↑1", false);
//       nav.set_collapsed(ui, collapsed, true)       // morph; instant under reduced motion
```
```css
.nv-tg{flex:1 1 0;height:30px;gap:6px;font-size:12.5px;color:var(--t2)}  .nv-tg .bg{position:absolute;inset:0;border-radius:8px;box-shadow:inset 0 0 0 1px var(--l2)} /* fill is its own layer */
.nv-tg.on{color:var(--accent-ink)}  .nv-tg.on .bg{background:rgb(from var(--accent) r g b/10%);box-shadow:inset 0 0 0 1px rgb(from var(--accent) r g b/22%)}
.nv-kind.on{color:var(--accent)}  .nv-kind .bar{left:8px;right:8px;bottom:-2px;height:2px;background:var(--accent)}  .nv-kind.none{color:var(--t4);opacity:.6}
.nv.rail .nv-tgs{flex-direction:column}  .nv.rail .nv-tg,.nv.rail .nv-kind{width:36px;height:32px}  .nv.rail .nv-tg .lbl{position:absolute;opacity:0}
.nv.rail .nv-body{position:absolute;width:calc(var(--nv-w) - 24px);opacity:0;visibility:hidden}  /* fixed width: no reflow */
html.nv-rail{--side:56px}  html.nv-rail #sidebar.nv-host{width:56px}
```
Morph rules: measure the shared parts, switch classes, measure again, spring `transform` from old to new center (pips glued to the button center with `left:50%`), hand labels over to pips back to back (never both), move buttons across with the width but vertically on an eased curve, animate size only on tiny childless layers (the toggles' fills) and on `#sidebar` width / `#panel` left with one spring, and never on the list.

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
.tree-row{height:24px;gap:7px;padding:0 10px 0 calc(10px + var(--d) * 14px);font-size:12.5px;color:var(--t2)}
.tree-row.on{background-color:rgb(from var(--accent) r g b/10%);color:var(--t1);box-shadow:inset 2px 0 0 var(--accent)}
.tree-kids{display:grid;grid-template-rows:1fr;transition:grid-template-rows .3s var(--out)}      /* fold */
.tree-node.shut>.tree-kids{grid-template-rows:0fr}
.tree-kids>div::before{content:"";position:absolute;top:0;bottom:0;left:calc(15px + var(--d) * 14px);width:1px;background:var(--l2)} /* guide at the parent's chevron */
.tree-pane{width:232px;background:light-dark(var(--raise),#0d0d0f);box-shadow:inset -1px 0 0 var(--l2)}
```
Virtualized: `flatten(&items, &|i| open.contains(&i.id))`, pool `div`s absolutely positioned at `i * TREE_ROW`, `row.sync(ui, node)` paints content, `--d`, `.shut` and the guides as per-row background lines.

### Floating card (`html.side-float`, `kit/styles/sidebar.css`)
Root class only; the sidebar's markup stays the list's (`.side-filter`, `NavGroup`/`NavRow`, `.side-foot`).
```css
html.side-float{--side:252px}  html.side-float.side-collapsed{--side:0px}
html.side-float #sidebar{left:8px;bottom:8px;width:236px;padding:8px 8px 12px;gap:6px;border-radius:var(--r-panel);background:var(--panel);
  box-shadow:0 1px 2px rgba(0,0,0,.04),0 30px 80px -40px rgba(24,30,70,.28),inset 0 0 0 1px var(--l1)}
[data-theme=dark].side-float #sidebar{box-shadow:inset 0 0 0 1px var(--l2),0 40px 120px -40px rgba(0,0,0,.9)}
html.side-float #sidebar .nav-row.on{background:var(--l2);box-shadow:none}             /* gray selection */
html.side-float .nav-head .chev{order:-1;margin-left:-2px;opacity:1;color:var(--t4)}     /* carets first, always */
```
Empty kinds fold into one row (any sidebar): `<button class="nav-fold" title="Remotes, stashes, …"><i:chev/><span class="lbl">Remotes, stashes, worktrees…</span><span class="n">0</span></button>` — 26px, 12px `--t4`, caret turned −90°, mono count right.

## Dock (`Dock`, `kit/styles/dock.css`)
Which apps: SKILL.md §1 Dock. The app owns the documents; the dock mirrors them by id.
```rust
let dock = Dock::<App>::new("Repositories").keys("⌘").add("Add a repository", "")
	.on_select(|app: &mut App, id| app.switch(id))            // click (⌘1–9 are the app's keys)
	.on_close(|app: &mut App, id| app.close(id))              // middle-click
	.on_move(|app: &mut App, id, to| app.reorder(id, to))     // drag / ⌥↑↓: the dock already shows it
	.on_menu(|app: &mut App, id, x, y| app.mark_menu(id, x, y))
	.on_add(|app: &mut App, plus| app.open_menu_right_of(plus));
let dock = Component::mount(dock, ui, body);                  // html.has-dock
// sync (only when changed): one DockItem per document, status by priority
dock.set_items(ui, &[DockItem::new("7", "kv-scratch").detail("main · 3 changes").pip(DockPip::Attention("3".into())),
	DockItem::new("8", "New Tab").icon(Icon::Branch)], Some("7"));
```
```css
html.has-dock{--dock:52px}  html.has-dock #sidebar{left:var(--dock)}  html.has-dock #panel{left:calc(var(--dock) + var(--side))}
.dk .sq{width:32px;height:32px;border-radius:10px;background:var(--mk);opacity:.62}  .dk.on .sq{opacity:1;border-radius:12px;box-shadow:0 0 0 2px var(--page),0 0 0 3.5px rgb(from var(--accent) r g b/55%)}
.dk::before{left:-10px;top:8px;bottom:8px;width:4px;border-radius:0 3px 3px 0;background:var(--t1);opacity:0;transform:scaleY(.4)}  .dk.on::before{opacity:1;transform:none}
.dk-pip{position:absolute;top:-2px;right:-3px;height:15px;min-width:15px;border-radius:999px;font:500 9.5px/15px var(--mono);color:#fff;box-shadow:0 0 0 2px var(--page)}  .dk-pip.att{background:var(--ink-pen)}  .dk-pip.acc{background:var(--accent)}
.dk-list.dragging .dk{transition:transform .32s var(--out)}  .dk.lifted .sq{transform:scale(1.08)}   /* the held mark: inline translateY, springs home on drop */
```
