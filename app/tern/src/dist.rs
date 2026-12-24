//! Whose Tern this is: Stencil's, or a distribution of one's own.
//!
//! A build made with `TERN_DIST_ORIGIN` (an `https` origin serving what
//! build.stencil.so does, no trailing slash) and `TERN_DIST_KEY` (the base64
//! of an RSA key's SPKI DER) installs, updates and serves its web client from
//! that origin, and takes a Tern only when that key signed its manifest,
//! never Stencil's ([`crate::signed`]). `build.rs` refuses one without the
//! other. Every other product (omp, ovnfs, ABKit) stays Stencil's. Built with
//! neither, Tern is Stencil's and none of this applies.
//!
//! A distribution's versions carry its marker (`TERN_DIST_MARKER`, `orch`
//! unless set) as their first pre-release identifier: `1.0.3-orch.2` comes
//! after Stencil's 1.0.2 and before its 1.0.3 ([`Config::owns`]).
//!
//! What depends on this takes a [`Config`], so that tests can ask it of both
//! kinds; the program passes [`CONFIG`].

use std::cmp::Ordering;

/// Whose Tern a build is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Config<'a> {
	/// The distribution's origin and its public key (base64 SPKI DER);
	/// `None`: Stencil's.
	pub(crate) own:    Option<(&'a str, &'a str)>,
	/// What marks the distribution's versions.
	pub(crate) marker: &'a str,
}

/// This build's.
pub(crate) const CONFIG: Config<'static> = Config {
	own:    match (option_env!("TERN_DIST_ORIGIN"), option_env!("TERN_DIST_KEY")) {
		(Some(origin), Some(key)) => Some((origin, key)),
		_ => None,
	},
	marker: match option_env!("TERN_DIST_MARKER") {
		Some(marker) => marker,
		None => "orch",
	},
};

/// The product a distribution replaces.
#[cfg(desktop)]
const PRODUCT: &str = "tern";

impl Config<'_> {
	/// Whether this is a distribution of one's own.
	pub(crate) const fn custom(self) -> bool {
		self.own.is_some()
	}

	/// Whether `version` is one of this distribution's (never one for
	/// Stencil's).
	pub(crate) fn owns(self, version: &str) -> bool {
		let version = version.split('+').next().unwrap_or(version);
		self.custom()
			&& version
				.split_once('-')
				.is_some_and(|(_, pre)| pre.split('.').next() == Some(self.marker))
	}

	/// Whether `version` is another's Tern, which this distribution replaces
	/// only when its user says so.
	pub(crate) fn foreign(self, version: &str) -> bool {
		self.custom() && !self.owns(version)
	}
}

#[cfg(desktop)]
impl<'a> Config<'a> {
	/// The build service `product` comes from.
	pub(crate) fn origin(self, product: &str) -> &'a str {
		match self.own {
			Some((origin, _)) if product == PRODUCT => origin,
			_ => crate::update::DEFAULT_BUILD_URL,
		}
	}

	/// The one key `product`'s manifests count with; `None`: Stencil's.
	pub(crate) fn key(self, product: &str) -> Option<&'a str> {
		self.own.filter(|_| product == PRODUCT).map(|(_, key)| key)
	}
}

/// Orders two versions as semver does (`1.10.0` after `1.9.0`, a release
/// after its pre-releases, build metadata ignored); parts that aren't
/// numbers compare as text.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
	/// The version without build metadata, split at its pre-release.
	fn parts(version: &str) -> (&str, Option<&str>) {
		let version = version.split_once('+').map_or(version, |(v, _)| v);
		version
			.split_once('-')
			.map_or((version, None), |(core, pre)| (core, Some(pre)))
	}
	/// Two dot-separated identifiers: numbers by value and before text.
	fn identifier(a: &str, b: &str) -> Ordering {
		match (a.parse::<u64>(), b.parse::<u64>()) {
			(Ok(a), Ok(b)) => a.cmp(&b),
			(Ok(_), Err(_)) => Ordering::Less,
			(Err(_), Ok(_)) => Ordering::Greater,
			(Err(_), Err(_)) => a.cmp(b),
		}
	}
	let ((core_a, pre_a), (core_b, pre_b)) = (parts(a), parts(b));
	let (mut xs, mut ys) = (core_a.split('.'), core_b.split('.'));
	loop {
		match (xs.next(), ys.next()) {
			(None, None) => break,
			(x, y) => match identifier(x.unwrap_or("0"), y.unwrap_or("0")) {
				Ordering::Equal => {},
				other => return other,
			},
		}
	}
	match (pre_a, pre_b) {
		(None, None) => Ordering::Equal,
		(None, Some(_)) => Ordering::Greater,
		(Some(_), None) => Ordering::Less,
		(Some(a), Some(b)) => {
			let (mut xs, mut ys) = (a.split('.'), b.split('.'));
			loop {
				match (xs.next(), ys.next()) {
					(None, None) => return Ordering::Equal,
					(None, Some(_)) => return Ordering::Less,
					(Some(_), None) => return Ordering::Greater,
					(Some(x), Some(y)) => match identifier(x, y) {
						Ordering::Equal => {},
						other => return other,
					},
				}
			}
		},
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;

	/// Stencil's.
	pub(crate) const STENCIL: Config<'static> = Config { own: None, marker: "orch" };

	/// One's own, its key not a key.
	pub(crate) const OWN: Config<'static> =
		Config { own: Some(("https://dist.example/tern", "key")), marker: "orch" };

	#[test]
	fn only_tern_comes_from_the_distribution() {
		assert_eq!(OWN.origin("tern"), "https://dist.example/tern");
		assert_eq!(OWN.key("tern"), Some("key"));
		assert_eq!(STENCIL.origin("tern"), "https://build.stencil.so");
		assert_eq!(STENCIL.key("tern"), None);
		for product in ["omp", "ovnfs", "abkit"] {
			for config in [OWN, STENCIL] {
				assert_eq!(config.origin(product), "https://build.stencil.so", "{product}");
				assert_eq!(config.key(product), None, "{product}");
			}
		}
	}

	#[test]
	fn the_marker_tells_a_distributions_versions() {
		for own in ["1.0.3-orch.1", "1.0.3-orch.10", "1.0.3-orch", "1.0.3-orch.2+build"] {
			assert!(OWN.owns(own) && !OWN.foreign(own), "{own}");
			assert!(!STENCIL.owns(own) && !STENCIL.foreign(own), "{own}");
		}
		for other in ["1.0.3", "1.0.3-rc.1", "1.0.3-orchestra.1", "1.0.3+orch.1", "1.0.3-rc.orch", ""]
		{
			assert!(!OWN.owns(other) && OWN.foreign(other), "{other}");
			assert!(!STENCIL.foreign(other), "{other}");
		}
	}
}
