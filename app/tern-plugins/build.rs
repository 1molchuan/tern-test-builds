//! Sets the target-class cfg aliases (stencil-cfg) and, for a distribution
//! of one's own, the release of Tern it holds.

use std::{env, fs};

/// Tern's changelog, a `## MAJOR.MINOR.PATCH` for each release merged, the
/// newest first.
const CHANGELOG: &str = "../tern/CHANGELOG.md";

fn main() {
	stencil_cfg::emit();
	holds();
}

/// Sets `TERN_DIST_HOLDS`, the newest release a distribution of one's own
/// (`TERN_DIST_ORIGIN`, as `app/tern/build.rs` takes it) has all of.
fn holds() {
	println!("cargo::rerun-if-env-changed=TERN_DIST_ORIGIN");
	if env::var_os("TERN_DIST_ORIGIN").is_none() {
		return;
	}
	println!("cargo::rerun-if-changed={CHANGELOG}");
	let changelog = fs::read_to_string(CHANGELOG).expect("Tern's changelog");
	let release = changelog
		.lines()
		.filter_map(|line| line.strip_prefix("## "))
		.map(str::trim)
		.find(|version| version.starts_with(|c: char| c.is_ascii_digit()) && !version.contains('-'))
		.expect("a release in Tern's changelog");
	println!("cargo::rustc-env=TERN_DIST_HOLDS={release}");
}
