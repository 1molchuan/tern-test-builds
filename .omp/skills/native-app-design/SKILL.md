---
name: native-app-design
description: The design language and taste of Stencil's native Rust apps — the workspace/canvas app (crates/app), Reel (crates/reel), Kraken (crates/kraken) and Tern (crates/tern) — built on stencil-ui + stencil-kit ("Geist Glass", native flavour). Use when designing, building, restyling or reviewing any view, component, stylesheet, interaction, keyboard shortcut or motion in those crates (or a new app on the same engine): app shape (inverted-L shell, panel, sheets, expanded surfaces, floating glass bars), tokens, typography, density, light/dark, liquid glass, Apple-grade polish, keyboard-first flows, empty/loading states, the `#[stencil_window::app]` entrypoint and runtime (shot/serve/ctl, goldens, world commands), and screenshot verification. Not for the Solid web apps (use stencil-design) or the archived canvas editor.
---

# Native app design — Geist Glass, native

Four apps share one engine (`crates/ui`: retained DOM + real CSS), one kit (`crates/kit`: tokens, fonts, components, `styles/*.css`) and one taste. When they disagree, `crates/app` is the reference; `crates/reel/styles/reel.css` is the best compact example of component CSS in the house style.

The feel: **a calm Apple desktop app drawn with Vercel/Geist precision.** Warm paper page, one white panel, quiet greys, hairlines instead of borders, mono for machine strings, and glass only where something floats. Everything is keyboard-reachable, animates with purpose, and looks finished in both themes.

Read `references/recipes.md` for copy-ready CSS (glass, rim, nav rows, chips, diff lines, bars, toasts, skeletons) before writing new component CSS.

## 1. App shape

- **Inverted L.** A 56px topbar (`#topbar`, frosted `--topbar-bg`, traffic lights inset via `--tl-inset`) and a naked sidebar (`#sidebar`, `--side` 244/224px) sit on the page; **one** rounded panel (`#panel`, `--panel`, radius `--r-panel` 16, 8px gutter right/bottom) holds the work. The panel carries the rim hairline (`::after` masked gradient, recipes §Rim). Collapsed sidebar → a 56px icon rail with count badges, never nothing.
- **Topbar grammar**, left→right: sidebar toggle · app mark · `/` · workspace/repo switcher (`.tb-btn` + `.ws-av` initials disc) · breadcrumbs (`#crumbs .seg`, the last one `.cur`, new ones `.arrive`) · spacer · grouped tools (`.tb-group`: bare 28px icon buttons in `--t3`, 15px icons, no fill or ring, groups separated by 12px of air; hover tints `--l1` + `--t1`, `.on` keeps the accent tint; one kit definition in `kit/styles/shell.css`) · ⌘K trigger (`.search-trigger` with keycaps) · status/bell · account/prefs. The topbar background is the window drag region.
- **Sidebar grammar:** `.nav-group` (`.nav-head` label + mono count, hover action) of `.nav-row`s; **a click on a section's title collapses/expands it** (chevron turns, children close with the kit's `grid-template-rows` 1fr→0fr, `aria-expanded` on the head, persisted per section; a filter unfolds sections with hits) (icon · `.lbl` · `.meta` mono right), active row `.on` = white card lifted with a 1px ring; a `.side-card` at the foot summarizes state (`.sc-title` + `.sc-grid` dt/dd with mono values). Kraken's foot is lighter — no card, a hairline top and two lines (`.k-branch`: branch icon · name · mono `↑a ↓b` right; then `--t3` 12px `upstream · N commits`, plus a live-dot line while an operation runs).
- **Status bar** (`crates/app`; kit `StatusBar`, `kit/styles/statusbar.css`): a window-wide 26px `footer#statusbar` on `--page` with an `--l1` hairline top and no fill replaces the panel's bottom gutter (`html.has-statusbar` lifts `#panel`/`#sidebar` to `bottom:26px`, collapsed or not). It is the home for many small live facts; the side-card is for one summary. Segments `.sb-it` (20px, radius 5, `--l1` hover, always a `title`; `.v` mono tabular numbers): left = workspace · run status (dot, id, elapsed) · usage facts; spacer; right = global toggles (zoom → fit, theme). Floating canvas chips/HUDs whose facts it carries go away.
- **Inside the panel:** the primary surface fills it; secondary context comes in as a **sheet** docked right (inspector, resizable via a thin grip, persisted width) or a **drawer** from the bottom (terminal). Deep content **expands in place** over the surface (`.xp` / doc surface: `.xp-head` 56px, `.doc-title`, `.callout`, `.code`) instead of navigating away. Full-page modes (welcome, preferences) replace the panel content, not the shell.
- **Overlays float on glass:** ⌘K palette (`.cmdk`), popover menus (`.pop .mi .sep`), toasts (`.toast`, bottom-centre), dialogs (glass card over `--dim` backdrop), bottom action bars (`.p-bar`, `.rv-bar`: 46–48px, radius 14).
- **Small-window apps** (Reel) keep the same vocabulary at card scale: the card *is* a sidebar (nav rows, side-card, key legend), the popup *is* an expanded doc surface.

### Sidebar shapes

Pick the shape from the content, not taste; all four are kit shapes an app adopts with a root class and a component, and all keep the topbar toggle / `[` (list, tree and card collapse with `html.side-collapsed`; the navigator owns its collapse). Recipes §Sidebar shapes has the CSS. Render them with `cargo run -p stencil-kit --example gallery` (`target/kit-gallery-shape-*.png`).

- **List** (default; `NavGroup`/`NavRow`, `kit/styles/sidebar.css`): a handful of destinations and short groups on the page, active row a lifted white card. Start here; move off it only when one of the cases below holds. **Kraken's ref digest** is this shape made dense: a filter over every ref kind at once as `NavGroup` sections (24px rows; branches as a folder tree with the checked-out one bold + check and mono ahead/behind; remotes one globe row each with their branches in a sub-list capped at 5½ rows that scrolls inside behind a bottom `mask-image` fade; tags and stashes as mono chip clouds, the newest tag tinted warn, `title` = full detail; worktrees/submodules as rows; empty kinds folded into one dim `.nav-fold` line) — no Changes/Terminal rows (the graph's working-tree row and the topbar own them). Its `[` rail (56px: an icon + count pip per non-empty kind, the branch button with an ahead/behind pip; a click expands and scrolls to that section) morphs with `motion::RailMorph`: sidebar width and panel `left` in lockstep, the digest fading at a fixed width, kind icons travelling from their section titles to the rail.
- **Navigator** (`Navigator`/`NavToggle`/`NavKind`, `kit/styles/navigator.css`; the gallery demo): many kinds of things, several often empty, looked at one kind at a time. Mount it into `#sidebar` with `.follow(panel)`: on top a row of independent **toggles** for the side surfaces that open beside the always-visible main surface (e.g. a changes sheet and a terminal drawer; never exclusive tabs or a segmented control — the main surface is not a mode), each icon + label, `aria-pressed`, pressed = accent tint with its ring (`set_pressed`), with an attention count or status dot (`set_toggle_mark`); kinds as an icon tab strip (accent + 2px underline on the active one; `set_count(key, 0)` dims a kind and titles it `Remotes · none`), a filter scoped to the active kind (switching kinds clears it), a 24px kind header (label, mono count, the kind's one `NavKind::action`), the list slot (`handle.list`, 26px `NavRow`s, `.nv-empty` for none) and a foot slot (`handle.foot`). Keys: ←/→ Home/End across tabs, `/` in the navigator focuses the filter (Esc clears, ↓ to the first row); apps bind global keys (1–n kinds, `/` filter) and show them via `NavKind::keys`/`NavToggle::keys` in titles. **Collapse** is `set_collapsed(ui, on, animate)` (choreographed with the kit's `motion::RailMorph`, which any sidebar ⇄ rail morph reuses) (the app persists it; `on_expand` fires when a rail kind or the foot is clicked): one spring morph, not a swap — the toggles' icons and the kind tabs fly (FLIP) into the 56px rail (toggles on top as pressed/unpressed icon buttons with pips, separator, kinds with count pips) on a curve that stays clear of the list, the toggles' fills reshape around their icons while labels hand over to pips, the tab hairline shrinks into the separator, list/filter/header fade and slide out at a fixed width (no relayout), `#sidebar`'s width and the panel's `left` spring in lockstep (`html.nv-rail` sets `--side` 56px), and the foot hands over to a branch button with a pip (`set_foot_mark`). Expanding plays it backwards; reduced motion switches instantly.
- **Docked tree** (`Tree`/`TreeItem`/`TreePane`, `kit/styles/tree.css`, root class `html.side-docked`): real hierarchies (folders of branches, file trees) that want disclosure everywhere. The sidebar joins the panel as a flush pane (`TreePane` first in `#panel`: `--raise`, hairline right edge, borderless 40px filter, foot slot); the page sidebar goes and `--side` becomes the 8px gutter. 24px rows, 14px indent, 1px guides per level, chevrons that turn as children fold, sections (`TreeItem::section`, dim while empty), mono meta, accent tint + 2px bar selection, ↑↓ ←→ ⏎ Home/End, `role=tree`. Collapse slides the pane out of the panel. Past a few hundred visible rows, virtualize: `flatten` + a pool of `.tree-row`s every `TREE_ROW` px filled by `FlatRow::sync` (which paints the guides), per §9.
- **Floating card** (`html.side-float`, `kit/styles/sidebar.css`): stage-like panels (canvas, preview, media) where the sidebar should read as its own object — `#sidebar` becomes a `--r-panel` card on `--panel` with a hairline ring and the panel shadow, 8px gutters (`--side` 252/232), grey `--l2` selection instead of the lifted card, carets always shown before group labels, and empty kinds folded into one `.nav-fold` row. Collapse still slides it out.

## 2. Tokens (never hard-code what a token names)

From `crates/kit/styles/theme.css` (light default, `[data-theme=dark]` overrides every one):

- Surfaces: `--page` #efefec (dark #000) · `--panel` · `--card` · `--raise` · `--well` · `--chip-bg` · `--pop-bg` · `--xp-bg` · `--code-bg` · `--tbl-head`.
- Ink: `--t1` primary · `--t2` secondary · `--t3` meta/labels · `--t4` disabled/dim numbers. Lines: `--l1` .06 · `--l2` .09 · `--l3` .14 · `--l4` .22 (alpha of ink, so they work on any surface).
- Colour carries meaning only: `--accent` (+`-rgb`, `-ink`) selection/primary/focus, `--grad` (`#44cfff→#3b6cff`) the brand gradient for the few hero moments (accent buttons, palette selection bar, active icon stroke `url(#ag)`), `--ok` added/success, `--bad` deleted/error, `--warn` caution/conflict, `--ink-pen` (orange) human attention/review, `--live` (purple) **only** presence/running/real-time. Per-app semantic palettes (graph lanes `--lane-0..9`, ANSI) are defined per theme in the app sheet.
- Geometry: `--r-chip` 6 · `--r-ctl` 8 · `--r-card` 12 · `--r-panel` 16 · pills 999 · expanded surfaces 22.
- Motion: `--ease` (.2,.7,.2,1) for state, `--out` (.16,1,.3,1) for arrivals. Materials: `--sheet-*`, `--glass-hi`, `--dim`.

## 3. Type & density

- Geist (`--sans`) for people, **Berkeley Mono** (`--mono`) for machine strings: SHAs, paths, counts, sizes, times, keycaps, `+12 −3`. `font-variant-numeric: tabular-nums` on changing numbers.
- Body 13–14px/1.45–1.5, `letter-spacing:-.003em`; titles 15–17px weight 550 `-.014em`; doc titles 26–27px `-.028em`; meta 11.5–12.5px `--t3`. Weights 400/500/550 only. Sentence case everywhere; no ALL-CAPS section labels (kraken-rs had them; we don't).
- Rows 28–34px, nav rows 30–32px, buttons 32 (`.sm` 28, `.btn.sm` inside bars 24–26). Icons 14–16px stroke 1.45 (`.ico`), 12–13px inside chips. Dense but breathing: 10–14px paddings, 2–8px gaps.
- Paths: dim directory + strong file name (`<span class=dim>src/ui/</span>app.rs`). Truncate with ellipsis, full value in `title`.

## 4. Surfaces, depth, glass (the Apple 101)

- **Depth ladder:** page → panel (soft long shadow) → card/active row (1px `--l1` ring + 1–2px shadow) → floating glass (blur + saturate + rim + long soft drop). Never stack two glass layers without a solid layer between.
- **Hairlines, not borders.** `box-shadow: inset 0 0 0 1px var(--l2)` or `0 0 0 1px var(--l1)`; separators `1px var(--l1)`. Borders only on inputs' focus rings and dashed "not yet" states.
- **Rim light:** floating and panel surfaces get a 1px top-lit gradient ring (white → faint ink) via a masked `::after` — the signature Apple "edge catches light" detail. In dark mode it becomes faint white.
- **Glass recipe:** `background: var(--pop-bg); backdrop-filter: blur(24px) saturate(180%); box-shadow: 0 0 0 1px var(--l2), 0 18px 50px -12px rgba(0,0,0,.3), inset 0 1px 0 var(--glass-hi)`. Use it for things that float over content, never for static panels.
- **Liquid glass** (the showpiece, `crates/app` glass bar `.glass` and expanded shell `.xp-shell`): refraction through an SVG displacement lens (`crates/app/src/lens.rs`, `backdrop-filter: url(#lens)`), a specular highlight following the pointer (`.spec` with `--mx`), chromatic edge fringes (pink left inset, blue right inset), a masked rim gradient, and a spring-driven **droplet** morph when opening/closing (`stencil_kit::motion::{droplet, droplet_frames, spring_animate}`) that frosts (`.frost/.settled`) once it lands. Reserve it for one hero element per screen (the prompt bar, an expanding surface, Reel's popup). Everything else uses the plain glass recipe.
- **Vibrancy** on macOS for small floating windows (Reel): `WindowOptions { material: Some(Material::Sidebar|Hud), chrome: Chrome::None }`, transparent CSS backgrounds with ~.66–.72 alpha tints, rim on the window shell.
- Ambient: the page may carry a faint cyan/blue radial glow top-right (`#ambient`); canvases add the warm/cool `--cv-glow` wash and a dot grid. Keep ambient effects below ~.12 alpha.

## 5. Components & states

Prefer kit components (`Button`, `IconButton`, `Badge`, `Kbd/Kbds`, `StatusDot`, `NavGroup/NavRow`, `Tree/TreePane`, `Menu/MenuItem`, `Segmented`, `MarkdownView`, `toast`, `fuzzy`) and kit classes before inventing. When inventing, match their metrics.

- **Buttons:** `.btn` (white card + ring), `.btn.quiet`, `.btn.on` (accent tint), `.btn.accent` (brand gradient, reserved for a view's hero moment — not routine form submits), danger = `--bad` text/tint, never a solid red slab. Icon buttons are 26–30px squares radius 8 that tint `--l1` on hover. `:active` scales to .97.
- **Forms docked in a sheet** (Kraken's commit composer) are paper, not cards: flush to the sheet with a hairline top, borderless fields (summary 14px/550, body 13px/1.5 `--t2`, `--t4` placeholders), a hairline over one action row of quiet text buttons (`--t3`, `--l1` hover; a toggle's on-state goes `--accent-ink` with a check) · spacer · the submit as a neutral `.btn.sm` with its keycap inside (`Commit ⌘⏎`, options chevron joined as a split). Counters and hints appear only when they matter (count once typing, warn past the limit, errors inline).
- **Chips/pills:** 18–22px tall, radius 999 or 6, `rgba(tone,.1)` fill + `inset 0 0 0 1px rgba(tone,.22)` ring + tone text (`.tb`, `.badge`). Status letters (A/M/D/R) as tiny tinted pills.
- **Selection:** accent tint `rgba(var(--accent-rgb),.08–.12)` + a 2px accent (or `--grad`) bar on the leading edge; keyboard focus uses `:focus-visible` double ring (`0 0 0 1px var(--accent), 0 0 0 4px rgba(accent,.18)`).
- **Switch/segmented:** segmented pill with a sliding thumb (`.seg.mode-seg .mthumb`, `transform` on `--out` .45s); settings toggles are small iOS-style switches; a toggle inside a form's action row is a quiet text toggle (`role=switch`, accent ink + check when on).
- **Every surface has four states designed:** loading (skeleton rows with a slow shimmer, never a bare spinner in the middle of nothing), empty (calm centred message + the one action that fixes it, optionally the app mark in a soft pulsing ring like `#hint .ring`), error (card with the tool's own message in mono and a retry/next step), and success (quiet — a toast, a check, a count update).
- **Feedback:** every mutation says what happened in a toast (`Checked out main`, mono sub-line with the detail); failures keep the tool's exact stderr available (bell/notifications list). Long operations show in-place busy state on the control that started them (spinning icon, `StatusDot::Live`) — no modal progress.
- **Destructive actions** go through a small confirm dialog with the consequence in one sentence; everything undoable is undoable instead (⌘Z), which beats confirming.

## 6. Motion

- Purposeful and short: hovers/state .15s `--ease`; arrivals .22–.45s `--out` from `opacity:0; translateY(4–8px)` or `translateX(-4px)` for crumbs; sheets slide 14px; stagger lists with `animation-delay: calc(var(--i) * 30ms)`.
- Springs for things you "hold" (droplets, thumbs, cameras); CSS keyframes for everything else. Numbers and meters animate (`attention-fill`, segment fills) when they first appear.
- `prefers-reduced-motion` is honoured globally by `kit/styles/motion.css`; don't bypass it. `ui.reduced_motion` gates JS-driven motion.
- Never animate layout-heavy properties on large lists; animate `opacity`/`transform`.

## 7. Keyboard first

Every action reachable by mouse is reachable by keyboard, and the keys are **visible**: keycaps in tooltips (`title="New branch  ⌘B"`), in menu `.sub`, in palette hints, and a key legend on small surfaces (Reel's `.keys` row).

- **⌘K** opens the palette everywhere (fuzzy, grouped, `<mark>` hits, ↑↓ ⏎ Esc, Tab cycles scopes). The palette lists every command, so it is the escape hatch for discoverability.
- **Esc** closes the topmost transient in a fixed order (menu → popover → search → expanded/diff surface → selection → mode). One Esc = one layer.
- Single-letter keys when no text field is focused (`n` new, `r` review, `t` theme, `[` sidebar, `0` fit, `j/k` or ↑↓ move, `/` search, `w` working tree); ⌘-chords for app actions (⌘Z/⇧⌘Z undo/redo, ⌘F find, ⌘, prefs, ⌘T/⌘W/⌘1–9 tabs, ⌘⏎ commit/submit); Reel: J/K move, ←/→ decide, A skim, ⏎ toggle diff, U undo.
- Guard: skip plain-letter shortcuts when `ui.closest(target, "input,textarea")`; embedded terminals swallow keys except the app's ⌘-chords.
- Implement shortcuts in one table-documented `keys.rs` per app (module doc = the shortcut table).
- **Accessible by construction:** the DOM is the VoiceOver/Narrator tree (`stencil_ui::a11y`, browser rules), so author it like the web: name every icon-only control (`aria-label`, or kit's `IconButton` label/title), prefer semantic tags (`button`, `a href`, `h1`–`h4`, `ul/li`, `nav`, `input`) and give custom widgets their ARIA role and state (`role=switch|tab|option|menuitem…`, `aria-checked|selected|expanded|current`), `aria-hidden` decorative icons. Check with `ctl a11y` (or the scenario `a11y ACTION SELECTOR`) on a headless `serve`.
- **Native menus** (`stencil_window::Menus`, a field on the doc returned from `Doc::menus`): a Mac app lists its commands in the menu bar with their shortcuts (`Menus::set_bar`, built from `stencil_window::{Menu, Action, Submenu, Role}`: `Submenu::app_menu` with Settings… ⌘,, the standard `edit_menu`/`window_menu`, `Role::ToggleFullScreen` in View); chosen items arrive in `Doc::menu_action(id)`. Keep the bar in step with state by calling `set_bar` again (it skips unchanged menus); a shortcut owned by a menu item must not also be consumed in `keys.rs`. Right-click object menus may use native popups (`Menus::popup`, system look and keyboard); menus that are part of the design (icons, avatars, anchored to a control) stay kit `Menu` popovers.

## 8. Light & dark

Design both; verify both. Light is default in the canvas app; Reel, Kraken and Tern follow the system appearance (`Event::Appearance`, `Theme::apply`). Dark is pure-black page with a `#0a0a0a` panel, white-alpha lines, brighter accents (`#4f86ff`), softer glass (`rgba(18,18,20,.82)`), shadows replaced by glows. Every custom colour you add needs a `[data-theme=dark]` twin; semantic palettes (lanes, ANSI, syntax) are tuned separately per theme, not inverted.

## 9. Code conventions for views

- Views are retained: mount once with `ui!`, keep refs, and on `sync` rebuild only what changed (keep a `shown` key per region; compare, early-return). Big lists (graphs, diffs, file trees, terminals) are virtualized: spacer + a pool of absolutely positioned rows refilled on scroll/resize.
- State lives outside the DOM (an app/session struct); handlers mutate state then call `render()`; background threads only queue results and wake the window.
- One stylesheet per region in the app's `styles/`, loaded after kit sheets (order key ≥ 10 000) so equal specificity wins; prefix classes per region (`kg-`, `ki-`…) and reuse kit class names where the kit already styles them.
- The CSS engine is a subset: no `:disabled`/`:checked`, no sibling combinators (`+`, `~`), no `resize` — use classes and `[attr]`. A stylesheet parse test per app catches unsupported syntax (`stylesheets_parse`).
- Icons come from `crates/icons/svg/*.svg` (16×16, stroke `currentColor` 1.45, round caps/joins); add missing ones there (kebab-case file → `<i:name/>`), don't inline SVG in views.

## 10. App entrypoint: one macro, one runtime

Every app is a `stencil_window::Doc` (its main document) booted by **`#[stencil_window::app(…)]`** on its boot function; never hand-write `main`, a window driver, a shot runner, a headless harness or a control server — `stencil-window` owns all of them (`DocWindow`, `Session`, `cli::run`, `control`).

```rust
// crates/<app>/src/world.rs (or wherever the boot fn lives)
#[stencil_window::app(
	name = "stencil-app",            // binary name: usage, /tmp/<name>.sock, target/shots/<name>
	world = World,                   // the app's scenario commands (impl stencil_window::scenario::World)
	window = crate::app::options,    // fn() -> WindowOptions
	goldens = "../../goldens",       // scenario dir, relative to the crate manifest
	state = Stencil::state           // fn(&mut App) -> serde_json::Value for `state`
)]
pub fn boot(args: &[String], mode: Mode) -> Result<Stencil, String> { … }

// crates/<app>/src/main.rs — the whole file:
use stencil_app::main;
```

Optional keys: `usage`, `value_flags = ["--repo"]`, `default_shots`, `appearances = [false, true]`, `timeout`, `argv`, `companions` (second documents such as Reel's popup). `Mode::Headless` boots must be deterministic (pinned clocks, no restored user state).

What you get for free, identical in every app: `<app> [--control EP]` (the window), `<app> shot [SCENARIO…] [--theme light|dark|both] [--size WxH[@S]]`, `<app> serve`, `<app> ctl COMMAND…` / `--file SCENARIO`, and the control protocol (scenario commands plus `dump`, `tree`, `pick`, `state`, `stats`, `layers`, `perf`, `resize`, `thaw`, `quit`, one JSON line per reply).

- **Screens are scenarios, not code paths.** Put each state you want to look at in `goldens/<name>.txt` as harness commands plus the app's world commands (`World::run` returns a `Settle`: `After(ms)`, `Until { done, then }` for background work, `Retry`). Adding a view to verify = adding a world command and a golden, never a bespoke screenshot function.
- **`state` is for assertions**: return what a test or agent needs to check (selection, open surface, counts, running ops) as JSON.
- **Drag and drop** is HTML5's: highlight a target on `on:dragenter`/`on:dragleave`, accept in `on:dragover` with `event.set_drop_operation(Some(DropOp::Copy))` (unanswered rejects; the deepest answer wins), read `event.data` in `on:drop`; drag data out with `ui.start_drag(data, image, allowed)` from the `PointerDown` handler (the web only arms it there) and finish in `on:dragend`. Verify headless with `drop SELECTOR file PATH …` (fails if rejected), `drag-end copy` and `ctl stats` (`drag`).
- Doc hooks: `waker` (store the `Wake` for worker threads), `refresh` (apply background results after a wake), `appearance(dark)` (follow the system theme), `tick`, `update`, `sync(host)`, `host_event`, `menus` / `menu_action(id)` / `menu_closed` / `tray_clicked` (native menus; scenarios choose items with `menu ID` / `menu-close`, `ctl menus` lists them).
- **System integration** (`stencil_window::System`, a field on the doc returned from `Doc::system`): native dialogs and message boxes, notifications, open/reveal/trash and URLs, badge/progress/title/edited, recent documents, global shortcuts and keep-awake are called from ordinary handlers, never by spawning `open`/`explorer`/`xdg-open`. Answers arrive in `Doc::system_event` (dialog results under the id the call returned; failed calls as `SystemEvent::Failed`, surfaced as a toast/note, never swallowed). Verify headless: `ctl system` shows what was requested, and scenarios answer with `dialog open PATH…` / `dialog save PATH` / `dialog cancel` / `dialog button N [checked]`, `notification-click ID`, `global-shortcut ACCEL`, `open-files`, `open-url`, `power lock`.

## 11. Verify visually, every time

Render the real surface and look at it, in both themes, at 1440×900 and a smaller size (1280×800):

- Any app: `<app> shot <golden…> --theme both` (PNG + layout JSON under `target/shots/<app>/`), or drive a live window: `<app> --control 0` then `<app> ctl --control <port> 'click .nav-row' …` and `state`.
- Canvas app shortcuts: `just shot goldens/<scenario>.txt`, `just golden <scenario>` (diff against the Chrome reference), `just live` + `just live-ctl`.

Check: alignment to a 2/4px rhythm, no clipped text, ellipsis where needed, consistent row heights, hairlines visible but faint, one primary action per view, empty/loading states, dark theme contrast, nothing looks like a web page (no underlined links, no default scrollbars — `scrollbar-width:thin|none`, no browser-blue focus).
