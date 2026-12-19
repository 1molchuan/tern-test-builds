// A type error for the `build.diag` command lens golden (goldens/lens-cargo.txt).

pub fn width(cells: usize) -> f32 {
	let label: String = cells * 2;
	label
}
