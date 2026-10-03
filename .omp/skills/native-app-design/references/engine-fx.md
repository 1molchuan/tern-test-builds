# Engine effects — what our renderer can build, and the primitives the rest needs

Use when a design calls for a signature effect (glass budding and merging, blur-replace, color fields and glows, ripples, per-glyph text, snapshot transitions). For *what Apple ships* (names, families, defaults, evidence), read `effects.md`. This file is **Stencil engineering scope**: whether CSS + kit builds an effect **today**, or it needs a new engine primitive (**P1–P9**), and where that primitive plugs in. Formulas credited to community rebuilds are [community], not Apple code; looks taken from the Siri/Control Center capture are [recorded] (touches §1); `[INFERENCE]` marks our reading.

Contents: 1 Today vs needs · 2 Engine primitives · 3 The recorded macOS 26 effects, as plans

## 1. Today vs needs

**Today (CSS + kit, no engine work):**
- **Blur-replace and in-place swaps:** two stacked layers animating `opacity`, `transform` and `filter: blur()` (touches §8).
- **Push, pop, fades, slides:** transitions and `@keyframes`.
- **Matched geometry and zoom:** `flip_spring` / `reveal_spring`. Under a non-uniform scale, correct the radii per axis (`r/sx`, `r/sy`) and counter-scale the children; `reveal_spring`'s `clip-path` avoids both.
- **Symbol-style effects on our stroked SVG icons:** stacked icons for replace, `@keyframes` or spring frames for bounce, wiggle, pulse and breathe, `stroke-dashoffset` for draw on/off. "By layer" variants need multi-path icons.
- **Odometer digits:** per-digit DOM columns with a `mask-image` edge fade.
- **Text shimmer:** `background-clip: text` with a sliding band (touches §9).
- **Dot-ring spinner:** N tinted dots under one `steps()` rotation (touches §9).
- **Glass materializing:** animate the backdrop `blur()`/`saturate()` and `kit::lens::set_scale` (refraction strength, no re-raster).
- **Lens on a moving thumb of stable size:** the displacement map moves with the box.
- **Press light from the touch point:** a radial highlight at `--px/--py` (touches §3).
- **Text resolving per line:** a layer with blur. Per word or glyph means spans, which costs layout per node.

**Approximations available today:**
- **Living color inside hero glass:** an oversized blurred gradient sliding `background-position` (touches §7), or a kit `Painter` drawing a few moving radial-gradient prims.
- **Edge glow:** masked rings carrying wide linear gradients that slide `background-position` (`conic-gradient` doesn't exist).
- **Scroll edge effect:** a few stacked `backdrop-filter: blur()` bands with `mask-image` gradients.
- **Budding:** `motion::droplet` from a ~16px rect on the parent's edge. It stretches a single rect; there is no neck between two shapes.

**Needs an engine primitive:**

| Effect | Needs |
|---|---|
| Glass budding, merging, absorption; presentations whose glass grows out of a control; unions at rest | P1 (+ P2 to refract through the union) |
| Lens on a swelling or morphing shape | P2 |
| Color field inside glass, perimeter edge glow, mesh gradient | P3 (masked by P1) |
| Per-glyph text resolve, morph, numeric roll at scale | P4 |
| Poof, genie, wipe/warp transitions, exit snapshots, mirrored background extension | P5 (+ P8 for poof) |
| Press ripple distortion | P6 |
| Goo merge of arbitrary content, additive glows and orbs, true variable blur | P7 |
| Particles (sparks, confetti, poof dust) | P8 |
| Second-order follow, acceleration squash, FLIP radius correction | P9 (kit only) |

## 2. Engine primitives

The renderer draws analytic SDF shapes in one instanced uber-shader (`crates/gfx/src/shaders/prim.wgsl`, shared SDFs in `common.wgsl`), runs whole-layer effects as `fmode` passes (`crates/gfx/src/shaders/filter.wgsl`, planned in `plan.rs::apply_filters`), and its whole vocabulary is the fixed `gfx::Filter` and prim `kind` enums (`crates/gfx/src/scene.rs`, `gpu_types.rs`). There is no per-element custom WGSL. A kit `Painter` (`Document::set_painter`; `PaintCx { scene, now, request_frame }` in `crates/ui/src/paint/mod.rs`) can already draw time-based content built from existing prims, which covers several stopgaps.

- **P1 — Smooth-union SDF shapes.** A prim `kind` that folds N rounded rects (≥ 8: rect, radii, optional squircle exponent) with quadratic smooth-min, `h = clamp(.5 + .5(b − a)/k, 0, 1); d = mix(b, a, h) − k·h(1 − h)`, reusing `rrect_sd`. Two shapes stay joined while their gap `g < k/2`, and the bulge peaks at `k/4`. A bud pulled away therefore thins and pinches off by itself; animating `k → 0` forces an early pinch. Kit springs drive it: spawn the child as an `h/2` circle inside the parent's edge, spring it to its target rect, and hold `k` near the merge distance ([community: LiquidGlassKit](https://github.com/DnV1eX/LiquidGlassKit), [IQ smin](https://iquilezles.org/articles/smin)). Plain smooth-union also swells shapes where they overlap; tune against a capture. Integration: `gpu_types.rs` `kind` + `shade_*` in `fs_prim` + `Scene`/`Cmd` + `plan.rs` emission.
- **P2 — Analytic lens.** Compute the displacement inside the `DISPLACE` pass (`filter.wgsl` case 7) from the SDF normal (a rect, or the P1 union) instead of sampling the map pre-rasterized by `crates/kit/src/lens.rs`. Morphing glass then refracts without a new map per size; today the map cache is keyed by `w, h, r, band`.
- **P3 — Color field.** A procedural fill prim with a time uniform, in three variants: (a) moving anchors with smoothstep falloff ([community: Aurora](https://github.com/tornikegomareli/Aurora/blob/main/Sources/Aurora/AuroraGlow.metal), about 11 anchors on Lissajous paths `0.5 + .42·(sin(t·fx + φx), cos(t·fy + φy))`, f .17–.43, reach `.55·max(w,h)`); (b) a vertex-colored mesh (MeshGradient-like); (P3b) a ring whose gradient runs along the perimeter, with a phase, reusing `border_perimeter` (`prim.wgsl`). Anchors travel through the data buffer (`push_data` in `plan.rs`), and the field is masked by P1.
- **P4 — Per-glyph attributes.** Add alpha, dy and scale (and optionally a per-glyph blur level) to `GlyphInstance` + `Prim`, honored in the glyph cases of `fs_prim` and baked in `crates/ui/src/paint/text.rs`, plus a `Ui` API to animate a text node's glyphs. Glyphs are atlas quads carrying only key, x and y today.
- **P5 — Subtree snapshot.** Render a node's subtree to an `ImageId` (`Renderer::render_to_texture` exists; only whole-viewport capture is exposed, through `crates/ui/src/effect.rs`), keep it alive after the node is removed, and composite it through a small library of transition filters. `Effect::Melt`'s two-layer composite is the template.
- **P6 — Ripple filter.** `Filter::Ripple { center, t, amplitude, frequency, decay, speed }` as an `fmode` beside `DISPLACE`, which already carries the parent ↔ local matrices. Set `filter_margin` to the amplitude. The formula Apple ships in its WWDC24 sample code: `d = |p − o|`, `t′ = max(0, t − d/speed)`, `r = A·sin(f·t′)·e^(−decay·t′)`, sampled at `p + r·normalize(p − o)`.
- **P7 — Filter and blend gaps.**
  - An alpha color-matrix for the goo threshold (`α′ = 18α − 7` over a group blur animated 0 → 12 → 0; [community: CSS-Tricks](https://css-tricks.com/gooey-effect/)). This is the merge fallback for images and glyphs, which P1 can't describe as shapes.
  - Paint `hue-rotate` and `contrast` through the existing `MATRIX` path; today they parse but are dropped in `crates/ui/src/paint/convert.rs`.
  - Map `mix-blend-mode: plus-lighter` onto the existing `gfx::BlendMode::Plus`.
  - A mask-driven variable blur.
- **P8 — Particles.** The prim pipeline is already instanced, so this is a kit emitter: a `Painter` drawing N prims per frame, with lifetime, velocity, gravity, color over life and a seeded RNG so goldens stay deterministic. Additive blending comes from P7.
- **P9 — Kit physics, no engine work.** A second-order follow filter (shake, wiggle, trailing highlights; [community: Pow](https://github.com/EmergeTools/Pow) uses f 3, ζ .85, r −.2), acceleration-driven squash (`scale(1+s, 1−s)`, |s| ≤ .15), FLIP radius correction with counter-scaled children, and a `spring_animate` callback at the perceptual duration alongside the one at settle.

## 3. The recorded macOS 26 effects, as plans

These are the four effects from the capture in touches §1 [recorded].
- **Popup budding out of the bar:** P1 shape + kit springs (+ P2 for refraction). The content arrives on its own clock with blur-replace, which works today. Until P1 exists, use `motion::droplet` from a small rect on the parent's edge.
- **Content blur-and-swap:** works today. P4 is needed only for per-glyph variants.
- **Submit choreography:** chips absorbed into the bar (`flip` toward the bar, plus the P1 neck); mic → dot ring (today); the answer card budding (P1); the answer text resolving (today per line, P4 per glyph). Order and timings: touches §1, §5.
- **Color field inside glass:** P3 masked by P1, under the glass rim. Today's stand-in is the sliding blurred wash plus a radial flare from the control (touches §7).
