//! Build script emitting target-class cfg aliases (`native`, `wasm`, `desktop`,
//! `hosts`).

fn main() {
	stencil_cfg::emit();
}
