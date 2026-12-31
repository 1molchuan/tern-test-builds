//! Comparing Tern releases for remote hosts and plugin manifests.

/// A manifest names a plain release, never a range or pre-release.
#[cfg(native)]
pub(crate) fn is_release(version: &str) -> bool {
	let mut parts = version.split('.');
	let number = |p: &str| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u64>().is_ok();
	(0..3).all(|_| parts.next().is_some_and(number)) && parts.next().is_none()
}

/// Whether `theirs` predates `ours`. Unknown versions return `false`.
///
/// Compare numeric parts (missing parts are 0), a pre-release (`-rc.1`)
/// before its release. Ignore build metadata (`+…`).
pub fn older(theirs: &str, ours: &str) -> bool {
	let (Some((a, a_pre)), Some((b, b_pre))) = (parse(theirs), parse(ours)) else {
		return false;
	};
	let len = a.len().max(b.len());
	let part = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
	for i in 0..len {
		match part(&a, i).cmp(&part(&b, i)) {
			std::cmp::Ordering::Less => return true,
			std::cmp::Ordering::Greater => return false,
			std::cmp::Ordering::Equal => {},
		}
	}
	a_pre && !b_pre
}

/// A version's numeric parts and whether it is a pre-release.
fn parse(version: &str) -> Option<(Vec<u64>, bool)> {
	let version = version.trim();
	let version = version.split('+').next().unwrap_or(version);
	let (core, pre) = match version.split_once('-') {
		Some((core, _)) => (core, true),
		None => (version, false),
	};
	let parts = core
		.split('.')
		.map(|p| p.parse().ok())
		.collect::<Option<Vec<u64>>>()?;
	Some((parts, pre))
}

/// What marks the versions of a distribution of Tern (`TERN_DIST_MARKER`,
/// `orch` unless set): the first of their pre-release identifiers
/// (`1.0.7-orch.2`).
pub const DIST_MARKER: &str = match option_env!("TERN_DIST_MARKER") {
	Some(marker) => marker,
	None => "orch",
};

/// The newest release this build has all of, by the changelog it was built
/// with (`build.rs`), when it is a distribution's.
#[cfg(native)]
const DIST_HOLDS: Option<&str> = option_env!("TERN_DIST_HOLDS");

/// Whether `version` is a pre-release of such a version (`1.0.7-rc.1`).
pub fn pre_release(version: &str) -> bool {
	parse(version).is_some_and(|(_, pre)| pre)
}

/// Whether this Tern, of version `current`, lacks what release `minimum`
/// brought.
#[cfg(native)]
pub(crate) fn lacks(current: &str, minimum: &str) -> bool {
	older(held(current, DIST_MARKER, DIST_HOLDS), minimum)
}

/// The release that says what a Tern of version `current` has. A version
/// marked `marker` tells only its place among the releases: `1.0.7-orch.1`
/// comes before 1.0.7 whether it has merged it or not, so the release it
/// `holds` counts instead.
#[cfg(native)]
fn held<'a>(current: &'a str, marker: &str, holds: Option<&'a str>) -> &'a str {
	let version = current.split('+').next().unwrap_or(current);
	let own = version
		.split_once('-')
		.is_some_and(|(_, pre)| pre.split('.').next() == Some(marker));
	holds.filter(|_| own).unwrap_or(current)
}

#[cfg(all(test, native))]
mod tests {
	use super::*;

	#[test]
	fn a_distribution_has_the_release_it_merged_whatever_its_number() {
		let lacks = |holds, minimum| older(held("1.0.4-orch.1", "orch", holds), minimum);
		assert!(lacks(Some("1.0.3"), "1.0.4"), "numbered ahead of the release");
		assert!(!lacks(Some("1.0.3"), "1.0.3"));
		assert!(!lacks(Some("1.0.4"), "1.0.4"), "numbered after it");
		assert!(lacks(None, "1.0.4"), "a build that doesn't say goes by its number");
		for other in ["1.0.4", "1.0.4-rc.1", "1.0.4-orchid.1", "nightly"] {
			assert_eq!(held(other, "orch", Some("1.0.9")), other, "no distribution's");
		}
		assert_eq!(held("1.0.4-orch.1+abc", "orch", Some("1.0.4")), "1.0.4");
	}
}
