# Fixtures

- `tsp/*.json`: TSP surface conformance cases (`src/surface/tests.rs`).
- `prompt-looks/<style>/<case>.json`: parity cases for the native prompt's
  preset looks (`src/prompt_bar/looks/tests.rs`): a bar's `facts`, the
  payload zsh's native prompt drew for them before the presets were drawn
  in Rust (`bar`), and the input line it printed (`input`). Generated once
  from that engine's sample mode with the facts set per case; the tests split
  the facts into the shell's state and the values Tern computes, and compare
  classic, rainbow and agnoster as blocks (zsh's segments without their
  separator glyphs).
- `screen-tss5.bin`, `history-tsh3.bin`: a 40×10 screen and its scrollback
  as the last hand-rolled snapshot formats (`TSS5`, `TSH3`) wrote them,
  read by `src/screen/snapshot_legacy.rs`. The screen has the alternate
  grid active over a cleared main grid, a saved cursor on each, scroll
  region rows 3–8, tab stops at columns 5, 13 and 30, G1 line drawing
  shifted in, pushed kitty keyboard flags, a native prompt bar, an inline
  surface, 400 styled, hyperlinked and marked lines (392 in the scrollback)
  and a finished command with exit status 3.
