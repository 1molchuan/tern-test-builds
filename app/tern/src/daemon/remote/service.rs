//! What a remote host's Tern service says of itself ([`Service`], with
//! every acceptance of a login) and whether this Tern offers to update it
//! ([`Service::upgrade`]).
//!
//! A service says its version, its commit, its build target, whether it is
//! the system service, how it takes an update over the link (a packaged
//! service that may write its installation does: a user's own installs the
//! build the client resolved, the system service only the newest build it
//! fetches itself) and whether it connects to addresses for the login
//! (browser blocks' pages, `super::pages`). One from before updates over
//! the link says nothing: the link records it as [`Service::default`], no
//! version, older than every build that says.

use crate::dist::{CONFIG, Config, compare_versions};

/// What a host's Tern service is, as it said when the link logged in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Service {
	/// The Tern version it runs (`0.5.2`); empty from a service too old to
	/// say.
	pub version: String,
	/// The commit it was built from; empty for a development build.
	pub commit:  String,
	/// Its target on the build service (`linux-x86_64`).
	pub target:  String,
	/// It is the system service (root), not a user's own.
	pub system:  bool,
	/// It installs a build the client resolved, sent over the link (a
	/// user's own service).
	pub updates: bool,
	/// It installs the newest build it fetches itself when the client asks
	/// over the link (the system service, which installs no build a client
	/// names).
	pub fetches: bool,
	/// It connects to addresses for this login, as its access policy's
	/// `forward` allows: browser blocks on the host load their pages
	/// through it (`super::pages`).
	pub forward: bool,
}

/// How a host's service is brought to the newest build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upgrade {
	/// Over the link: the service downloads the newest build of its target
	/// (the one this Tern resolved, or for the system service the one it
	/// fetches itself), swaps it in and restarts as it; windows reconnect at
	/// once and sessions carry on.
	Link,
	/// `tern remote update` in a tab on the host (`sudo` for the system
	/// service, which installs only as root): a service from before it
	/// updated over the link takes none over it.
	Command {
		/// Run it with `sudo`.
		sudo: bool,
	},
}

/// Why a distribution of one's own can't take the place of a host's Tern
/// over the link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
	/// It is the system service, which installs only what its own source
	/// names: an administrator installs the distribution on the host.
	System,
	/// A Mac's Tern takes only an app signed by the same team: setting the
	/// host up over SSH replaces it.
	Signature,
}

impl Blocked {
	/// What to do instead, for people.
	pub fn describe(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::System => stencil_i18n::tr!("daemon.remote_service.replace_system"),
			Self::Signature => stencil_i18n::tr!("daemon.remote_service.replace_mac"),
		}
	}
}

impl Upgrade {
	/// The command line a tab on the host runs for it (`None`: over the
	/// link).
	pub const fn command(self) -> Option<&'static str> {
		match self {
			Self::Link => None,
			Self::Command { sudo: false } => Some("tern remote update"),
			Self::Command { sudo: true } => Some("sudo tern remote update"),
		}
	}
}

impl Service {
	/// The service predates updates over the link: it said nothing.
	pub const fn silent(&self) -> bool {
		self.version.is_empty()
	}

	/// How to update it when it runs a Tern older than `ours` (this Tern's
	/// release, [`crate::release`]), else `None`. A silent service is older
	/// than any. `ours` is `None` from a development build, which can't
	/// tell an older release from a newer one: every service it could
	/// update is offered one (the update says when the host is up to date).
	/// A development build on the host is someone's choice and never
	/// offered one, nor a user's service that cannot update itself (not a
	/// package, or a folder it cannot write).
	///
	/// A distribution of one's own ([`crate::dist`]) offers itself to every
	/// other Tern it can replace over the link, whatever its version
	/// ([`Service::replaced`]).
	pub fn upgrade(&self, ours: Option<&str>) -> Option<Upgrade> {
		self.upgrade_to(CONFIG, ours)
	}

	/// [`Service::upgrade`] offered by a Tern of `config`.
	fn upgrade_to(&self, config: Config<'_>, ours: Option<&str>) -> Option<Upgrade> {
		if self.silent() {
			return Some(Upgrade::Command { sudo: false });
		}
		if self.commit.is_empty() {
			return None;
		}
		if config.foreign(&self.version) {
			return (self.updates && self.blocked_from(config).is_none()).then_some(Upgrade::Link);
		}
		if ours.is_some_and(|ours| !older_in(config, &self.version, ours)) {
			return None;
		}
		if self.updates || self.fetches {
			Some(Upgrade::Link)
		} else if self.system {
			Some(Upgrade::Command { sudo: true })
		} else {
			None
		}
	}

	/// Whether updating it puts this distribution in another's Tern's place:
	/// asked first, never done unasked.
	pub fn replaced(&self) -> bool {
		!self.silent() && CONFIG.foreign(&self.version)
	}

	/// Why this distribution can't take the place of the Tern it runs over
	/// the link; `None` when it can, or has no need to.
	pub fn blocked(&self) -> Option<Blocked> {
		self.blocked_from(CONFIG)
	}

	/// [`Service::blocked`] for a Tern of `config`.
	fn blocked_from(&self, config: Config<'_>) -> Option<Blocked> {
		if self.silent() || !config.foreign(&self.version) {
			None
		} else if self.system {
			Some(Blocked::System)
		} else if self.target.starts_with("macos-") {
			Some(Blocked::Signature)
		} else {
			None
		}
	}

	/// Whether its host's Update automatically setting may update it from a
	/// Tern of release `ours`: over the link, and never from another's Tern
	/// to this distribution.
	pub fn updates_unasked(&self, ours: Option<&str>) -> bool {
		self.unasked_from(CONFIG, ours)
	}

	/// [`Service::updates_unasked`] by a Tern of `config`.
	fn unasked_from(&self, config: Config<'_>, ours: Option<&str>) -> bool {
		!config.foreign(&self.version) && self.upgrade_to(config, ours) == Some(Upgrade::Link)
	}

	/// Whether it has yet to run `version`, which an update installed: it
	/// runs an older Tern (a silent one does) or another's.
	pub fn awaits(&self, version: &str) -> bool {
		self.replaced() || self.older_than(version)
	}

	/// Whether it runs a Tern before `version` (a silent one does).
	pub fn older_than(&self, version: &str) -> bool {
		self.silent() || older(&self.version, version)
	}

	/// What it runs, for people: `Tern 0.5.0`, or `an older Tern`.
	pub fn describe(&self) -> String {
		if self.silent() {
			String::from("an older Tern")
		} else {
			format!("Tern {}", self.version)
		}
	}
}

/// Whether version `theirs` comes before `ours`: `MAJOR.MINOR.PATCH`
/// compared part by part (missing parts are 0), a pre-release (`-rc.1`)
/// before its release; build metadata (`+…`) counts for nothing. Either
/// one not such a version: `false`.
pub fn older(theirs: &str, ours: &str) -> bool {
	older_in(CONFIG, theirs, ours)
}

/// [`older`] for a Tern of `config`: a distribution's pre-releases are its
/// releases, so of two pre-releases of one version it tells the older
/// (`-orch.2` before `-orch.10`).
pub(super) fn older_in(config: Config<'_>, theirs: &str, ours: &str) -> bool {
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
	if config.custom() && a_pre && b_pre {
		return compare_versions(theirs.trim(), ours.trim()).is_lt();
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

#[cfg(test)]
mod tests {
	use super::*;
	use crate::dist::tests::{OWN, STENCIL};

	#[test]
	fn versions_compare_part_by_part_and_releases_follow_their_pre_releases() {
		assert!(older("0.5.1", "0.5.2"));
		assert!(older("0.4.5", "0.5.0"));
		assert!(older("0.9.9", "0.10.0"), "numerically, not as text");
		assert!(older("0.5", "0.5.1"), "missing parts are 0");
		assert!(older("0.5.2-rc.1", "0.5.2"));
		assert!(!older("0.5.2", "0.5.2"));
		assert!(!older("0.5.2+abc", "0.5.2"), "build metadata counts for nothing");
		assert!(!older("0.5.3", "0.5.2"));
		assert!(!older("0.5.2", "0.5.2-rc.1"));
		assert!(!older("nightly", "0.5.2"), "not a version");
		assert!(!older("0.5.1", ""));
	}

	#[test]
	fn a_distributions_versions_order_by_number_between_releases() {
		let own = |a, b| older_in(OWN, a, b);
		for (a, b) in [
			("1.0.2", "1.0.3-orch.1"),
			("1.0.3-orch.1", "1.0.3-orch.2"),
			("1.0.3-orch.2", "1.0.3-orch.10"),
			("1.0.3-orch.10", "1.0.3"),
			("1.0.3-orch.10", "1.0.4-orch.1"),
		] {
			assert!(own(a, b) && !own(b, a), "{a} before {b}");
		}
		assert!(!own("1.0.3-orch.2", "1.0.3-orch.2+rebuilt"));
		assert!(!own("nightly", "1.0.3-orch.1") && !own("1.0.3-orch.1", "nightly"));
		// Stencil's Tern tells no two pre-releases of a version apart.
		assert!(!older_in(STENCIL, "1.0.3-rc.1", "1.0.3-rc.2"));
	}

	#[test]
	fn a_distribution_replaces_another_tern_only_when_asked() {
		let user = |version: &str| Service {
			version: version.to_owned(),
			commit: String::from("abcdef0123"),
			target: String::from("linux-x86_64"),
			updates: true,
			..Service::default()
		};
		let ours = Some("1.0.3-orch.2");
		// Its own older build: offered, and updated unasked.
		let old = user("1.0.3-orch.1");
		assert_eq!(old.upgrade_to(OWN, ours), Some(Upgrade::Link));
		assert!(old.unasked_from(OWN, ours));
		for current in ["1.0.3-orch.2", "1.0.3-orch.3"] {
			assert_eq!(user(current).upgrade_to(OWN, ours), None);
			assert!(!user(current).unasked_from(OWN, ours));
		}
		// Another's, older or newer: offered, never unasked.
		for foreign in ["1.0.2", "1.0.3", "2.0.0", "1.0.3-other.1"] {
			assert_eq!(user(foreign).upgrade_to(OWN, ours), Some(Upgrade::Link), "{foreign}");
			assert!(!user(foreign).unasked_from(OWN, ours), "{foreign}");
		}
		// Not where it is bound to fail.
		let system = Service { system: true, updates: false, fetches: true, ..user("1.0.2") };
		assert_eq!(system.upgrade_to(OWN, ours), None);
		assert_eq!(system.blocked_from(OWN), Some(Blocked::System));
		let mac = Service { target: String::from("macos-arm64"), ..user("1.0.2") };
		assert_eq!(mac.upgrade_to(OWN, ours), None);
		assert_eq!(mac.blocked_from(OWN), Some(Blocked::Signature));
		let own_mac = Service { version: String::from("1.0.3-orch.1"), ..mac.clone() };
		assert_eq!(own_mac.upgrade_to(OWN, ours), Some(Upgrade::Link));
		let own_system = Service { version: String::from("1.0.3-orch.1"), ..system.clone() };
		assert_eq!(own_system.upgrade_to(OWN, ours), Some(Upgrade::Link));
		let dev = Service { commit: String::new(), ..user("1.0.2") };
		assert_eq!(dev.upgrade_to(OWN, ours), None);
		// To Stencil's Tern a distribution's build is a pre-release.
		assert!(user("1.0.3-orch.1").unasked_from(STENCIL, Some("1.0.3")));
		assert!(user("1.0.2").unasked_from(STENCIL, Some("1.0.3")));
		assert_eq!((system.blocked_from(STENCIL), mac.blocked_from(STENCIL)), (None, None));
	}

	#[test]
	fn only_an_older_packaged_service_is_offered_an_update_and_the_way_fits_it() {
		let user = |version: &str, updates: bool| Service {
			version: version.to_owned(),
			commit: String::from("abcdef0123"),
			target: String::from("linux-x86_64"),
			updates,
			..Service::default()
		};
		let system =
			|version: &str, fetches: bool| Service { system: true, fetches, ..user(version, false) };
		let ours = Some("0.5.2");
		// A user's own service, and the system service that fetches its
		// build itself, update over the link.
		assert_eq!(user("0.5.1", true).upgrade(ours), Some(Upgrade::Link));
		assert_eq!(system("0.5.1", true).upgrade(ours), Some(Upgrade::Link));
		// A system service from before it fetched installs only as root.
		let sudo = system("0.5.1", false).upgrade(ours);
		assert_eq!(sudo, Some(Upgrade::Command { sudo: true }));
		assert_eq!(sudo.and_then(Upgrade::command), Some("sudo tern remote update"));
		// A service that says nothing predates updates over the link.
		let silent = Service::default();
		assert!(silent.silent());
		assert_eq!(silent.upgrade(ours), Some(Upgrade::Command { sudo: false }));
		assert_eq!(silent.describe(), "an older Tern");
		// The same version or a newer one, a development build, and a user's
		// service that cannot update itself are offered nothing.
		assert_eq!(user("0.5.2", true).upgrade(ours), None);
		assert_eq!(system("0.6.0", true).upgrade(ours), None);
		let dev = Service { commit: String::new(), ..user("0.5.1", true) };
		assert_eq!(dev.upgrade(ours), None);
		assert_eq!(user("0.5.1", false).upgrade(ours), None);
		assert_eq!(user("0.5.1", true).describe(), "Tern 0.5.1");
		// A development build here can't tell older from newer: whatever
		// could be updated is offered, a newer release's included.
		assert_eq!(user("99.0.0", true).upgrade(None), Some(Upgrade::Link));
		assert_eq!(system("99.0.0", false).upgrade(None), Some(Upgrade::Command { sudo: true }));
		assert_eq!(dev.upgrade(None), None);
		assert_eq!(user("99.0.0", false).upgrade(None), None);
	}
}
