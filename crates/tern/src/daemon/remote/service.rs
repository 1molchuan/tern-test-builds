//! What a remote host's Tern service says of itself ([`Service`], with
//! every acceptance of a login) and whether this Tern offers to update it
//! ([`Service::upgrade`]).
//!
//! A service says its version, its commit, its build target, whether it is
//! the system service, whether it takes an update over the link (a user's
//! own packaged service that may write its installation does) and whether
//! it connects to addresses for the login (browser blocks' pages,
//! `super::pages`). One
//! from before updates over the link says nothing: the link records it as
//! [`Service::default`], no version, older than every build that says.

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
	/// It takes an update over the link.
	pub updates: bool,
	/// It connects to addresses for this login, as its access policy's
	/// `forward` allows: browser blocks on the host load their pages
	/// through it (`super::pages`).
	pub forward: bool,
}

/// How a host's service is brought to the newest build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upgrade {
	/// Over the link: the service downloads the build this Tern resolved
	/// for its target, swaps it in and restarts as it; windows reconnect at
	/// once and sessions carry on.
	Link,
	/// `tern remote update` in a tab on the host (`sudo` for the system
	/// service, which installs only as root): a service from before
	/// updates over the link, or the system service, takes none over it.
	Command {
		/// Run it with `sudo`.
		sudo: bool,
	},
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
	/// version), else `None`. A silent service is older than any; a
	/// development build is someone's choice and never offered one, nor a
	/// user's service that cannot update itself (not a package, or a
	/// folder it cannot write).
	pub fn upgrade(&self, ours: &str) -> Option<Upgrade> {
		if self.silent() {
			return Some(Upgrade::Command { sudo: false });
		}
		if self.commit.is_empty() || !self.older_than(ours) {
			return None;
		}
		if self.updates {
			Some(Upgrade::Link)
		} else if self.system {
			Some(Upgrade::Command { sudo: true })
		} else {
			None
		}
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

#[cfg(test)]
mod tests {
	use super::*;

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
	fn only_an_older_packaged_service_is_offered_an_update_and_the_way_fits_it() {
		let service = |version: &str, system: bool, updates: bool| Service {
			version: version.to_owned(),
			commit: String::from("abcdef0123"),
			target: String::from("linux-x86_64"),
			system,
			updates,
			forward: false,
		};
		// A user's own service updates over the link.
		assert_eq!(service("0.5.1", false, true).upgrade("0.5.2"), Some(Upgrade::Link));
		// The system service installs only as root.
		let system = service("0.5.1", true, false).upgrade("0.5.2");
		assert_eq!(system, Some(Upgrade::Command { sudo: true }));
		assert_eq!(system.and_then(Upgrade::command), Some("sudo tern remote update"));
		// A service that says nothing predates updates over the link.
		let silent = Service::default();
		assert!(silent.silent());
		assert_eq!(silent.upgrade("0.5.2"), Some(Upgrade::Command { sudo: false }));
		assert_eq!(silent.describe(), "an older Tern");
		// The same version or a newer one, a development build, and a user's
		// service that cannot update itself are offered nothing.
		assert_eq!(service("0.5.2", false, true).upgrade("0.5.2"), None);
		assert_eq!(service("0.6.0", true, false).upgrade("0.5.2"), None);
		let dev = Service { commit: String::new(), ..service("0.5.1", false, true) };
		assert_eq!(dev.upgrade("0.5.2"), None);
		assert_eq!(service("0.5.1", false, false).upgrade("0.5.2"), None);
		assert_eq!(service("0.5.1", false, true).describe(), "Tern 0.5.1");
	}
}
