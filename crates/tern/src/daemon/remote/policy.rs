//! The access policy: which authenticated identity may act as which local
//! user. Denies by default.
//!
//! System mode reads `/etc/tern/access.toml`; each `[[allow]]` names an
//! identity, optionally the method that must have verified it, and the
//! users it may act as:
//!
//! ```toml
//! # Tailscale identities count (see below).
//! tailscale = true
//!
//! # alice's Tailscale login is the local user alice.
//! [[allow]]
//! method = "tailscale"
//! identity = "alice@github"
//! users = ["alice"]
//!
//! # Any key in a user's own ~/.ssh/authorized_keys logs in as that user
//! # (every user but root: "*" never matches root).
//! [[allow]]
//! method = "ssh-key"
//! identity = "*"
//! users = ["*"]
//!
//! # This key may act as root (it must also be in root's authorized_keys).
//! [[allow]]
//! method = "ssh-key"
//! identity = "SHA256:qkBSm3pQ0yH0M0Z8n4y5c5b9ZrWm0Zp0n5b6Q1a2b3c"
//! users = ["root"]
//! ```
//!
//! An SSH key's identity is its `SHA256:` fingerprint; a Tailscale peer's
//! is its login (`user@github`), or its first tag (`tag:ci`) for tagged
//! nodes. The first user a matching rule names explicitly is the default
//! when a client names none.
//!
//! Rules are checked against the account the name resolves to: its
//! canonical name must be the one asked for, and `*` never admits an
//! account with uid 0 however it is spelled (`root`, `toor`, …).
//!
//! Two top-level switches, both off by default:
//!
//! ```toml
//! # Tailscale identities count at all (and only for connections that
//! # arrive on the Tailscale interface; see the module docs of `remote`).
//! tailscale = true
//! # Hosts without libpam may log users in without a PAM session; with the
//! # default ("required") a missing libpam refuses every login.
//! pam = "optional"
//! ```

use std::path::Path;

use serde::Deserialize;

use crate::daemon::identity::Method;

/// Where system mode reads the policy.
pub(super) const SYSTEM_PATH: &str = "/etc/tern/access.toml";

/// The policy file.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
	/// Whether Tailscale identities are accepted at all.
	#[serde(default)]
	tailscale: bool,
	/// Whether a login needs PAM.
	#[serde(default)]
	pam:       Pam,
	/// Its rules.
	#[serde(default)]
	allow:     Vec<Rule>,
}

/// Whether logins need a PAM session (system mode).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Pam {
	/// No libpam, no login (the default: fail closed).
	#[default]
	Required,
	/// Hosts without libpam log users in without a session.
	Optional,
}

/// How a rule names a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum MethodName {
	/// [`Method::SshKey`].
	SshKey,
	/// [`Method::Tailscale`].
	Tailscale,
}

/// One `[[allow]]`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
	/// The method that must have verified the identity; any when unset.
	method:   Option<MethodName>,
	/// The identity, or `*` for any.
	identity: String,
	/// Users it may act as; `*` for any but root.
	users:    Vec<String>,
}

impl Rule {
	/// Whether the rule speaks of `principal` verified by `method`.
	fn matches(&self, method: Method, principal: &str) -> bool {
		let method_ok = match self.method {
			None => true,
			Some(MethodName::SshKey) => method == Method::SshKey,
			Some(MethodName::Tailscale) => method == Method::Tailscale,
		};
		method_ok && method != Method::Local && (self.identity == "*" || self.identity == principal)
	}

	/// Whether the rule lets its identity act as the account `user`
	/// (`privileged`: its uid is 0, whatever its name).
	fn admits(&self, user: &str, privileged: bool) -> bool {
		self
			.users
			.iter()
			.any(|u| u == user || (u == "*" && !privileged && user != "root"))
	}
}

/// Who may act as whom.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Policy {
	/// The rules, in file order.
	rules:     Vec<Rule>,
	/// Tailscale identities count.
	tailscale: bool,
	/// Whether logins need PAM.
	pam:       Pam,
}

impl Policy {
	/// Parses a policy file's text.
	///
	/// # Errors
	/// When it is not TOML of this shape (unknown keys included: a typo
	/// must not silently drop a restriction).
	pub(super) fn parse(text: &str) -> Result<Self, String> {
		let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
		Ok(Self { rules: file.allow, tailscale: file.tailscale, pam: file.pam })
	}

	/// The policy at `path`; an empty (deny-all) one when the file does
	/// not exist.
	///
	/// # Errors
	/// When it exists but cannot be read or parsed.
	pub(super) fn load(path: &Path) -> Result<Self, String> {
		let _span = tracing::debug_span!("remote_policy_load", path = %path.display()).entered();
		match std::fs::read_to_string(path) {
			Ok(text) => Self::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
			Err(error) => Err(format!("{}: {error}", path.display())),
		}
	}

	/// User mode's policy without a file: any key in `user`'s own
	/// `authorized_keys` acts as `user` — unless `user` is root, which
	/// needs an explicit policy.
	pub(super) fn own_keys(user: &str) -> Self {
		let users = if user == "root" {
			Vec::new()
		} else {
			vec![user.to_owned()]
		};
		Self {
			rules: vec![Rule { method: Some(MethodName::SshKey), identity: String::from("*"), users }],
			..Self::default()
		}
	}

	/// Whether Tailscale identities are accepted at all.
	pub(super) const fn tailscale(&self) -> bool {
		self.tailscale
	}

	/// Whether logins need PAM.
	pub(super) const fn pam(&self) -> Pam {
		self.pam
	}

	/// Whether `principal`, verified by `method`, may act as the account
	/// named `user` whose uid is `uid` (the resolved account: `*` never
	/// admits uid 0).
	pub(super) fn allows(
		&self,
		method: Method,
		principal: &str,
		user: &str,
		uid: libc::uid_t,
	) -> bool {
		self
			.rules
			.iter()
			.any(|r| r.matches(method, principal) && r.admits(user, uid == 0))
	}

	/// The user `principal` acts as when the client names none: the first
	/// user a matching rule names explicitly.
	pub(super) fn default_user(&self, method: Method, principal: &str) -> Option<&str> {
		self
			.rules
			.iter()
			.filter(|r| r.matches(method, principal))
			.flat_map(|r| r.users.iter())
			.map(String::as_str)
			.find(|&u| u != "*")
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The module docs' example.
	const EXAMPLE: &str = r#"
		[[allow]]
		method = "tailscale"
		identity = "alice@github"
		users = ["alice"]

		[[allow]]
		method = "ssh-key"
		identity = "*"
		users = ["*"]

		[[allow]]
		method = "ssh-key"
		identity = "SHA256:root-key"
		users = ["root"]
	"#;

	#[test]
	fn the_policy_maps_identities_to_users_and_denies_the_rest() {
		let policy = Policy::parse(EXAMPLE).expect("parses");
		assert!(policy.allows(Method::Tailscale, "alice@github", "alice", 501));
		assert!(
			!policy.allows(Method::Tailscale, "alice@github", "can", 502),
			"only the users named"
		);
		assert!(
			!policy.allows(Method::Tailscale, "someone@github", "someone", 503),
			"unknown logins are denied"
		);
		assert!(
			policy.allows(Method::SshKey, "SHA256:any", "can", 502),
			"any authorized key, any user"
		);
		assert!(!policy.allows(Method::SshKey, "SHA256:any", "root", 0), "* is never root");
		assert!(
			policy.allows(Method::SshKey, "SHA256:root-key", "root", 0),
			"root with its explicit key"
		);
		assert!(
			!policy.allows(Method::Tailscale, "SHA256:root-key", "root", 0),
			"…verified the named way"
		);
		assert!(
			!policy.allows(Method::Local, "can", "can", 502),
			"local hops are never network identities"
		);
		assert!(!policy.tailscale(), "Tailscale stays off unless switched on");
		assert_eq!(policy.pam(), Pam::Required, "PAM is required unless relaxed");
		assert_eq!(policy.default_user(Method::Tailscale, "alice@github"), Some("alice"));
		assert_eq!(policy.default_user(Method::SshKey, "SHA256:root-key"), Some("root"));
		assert_eq!(policy.default_user(Method::SshKey, "SHA256:any"), None);
	}

	#[test]
	fn no_file_denies_everything_and_typos_are_errors() {
		let dir = tempfile::tempdir().expect("tmp");
		let none = Policy::load(&dir.path().join("access.toml")).expect("missing is fine");
		assert!(!none.allows(Method::SshKey, "SHA256:x", "can", 502));
		assert!(
			Policy::parse("[[allow]]\nidentity = \"*\"\nuser = [\"can\"]\n").is_err(),
			"`user` is not `users`"
		);
		assert!(
			Policy::parse("[[allow]]\nmethod = \"password\"\nidentity = \"*\"\nusers = []\n").is_err()
		);
		assert!(Policy::parse("pam = \"sometimes\"\n").is_err());
		let relaxed = Policy::parse("tailscale = true\npam = \"optional\"\n").expect("parses");
		assert!(relaxed.tailscale());
		assert_eq!(relaxed.pam(), Pam::Optional);
	}

	#[test]
	fn wildcards_never_admit_uid_0_by_any_name() {
		let policy = Policy::parse(EXAMPLE).expect("parses");
		assert!(!policy.allows(Method::SshKey, "SHA256:any", "toor", 0), "a uid-0 alias is root");
		let toor =
			Policy::parse("[[allow]]\nidentity = \"SHA256:k\"\nusers = [\"toor\"]\n").expect("parses");
		assert!(toor.allows(Method::SshKey, "SHA256:k", "toor", 0), "named explicitly, it may");
	}

	#[test]
	fn user_mode_admits_own_keys_but_never_root() {
		let mine = Policy::own_keys("can");
		assert!(mine.allows(Method::SshKey, "SHA256:x", "can", 502));
		assert!(!mine.allows(Method::SshKey, "SHA256:x", "other", 503));
		assert!(!mine.allows(Method::Tailscale, "can@github", "can", 502));
		assert!(!Policy::own_keys("root").allows(Method::SshKey, "SHA256:x", "root", 0));
	}
}
