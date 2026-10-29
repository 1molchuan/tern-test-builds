//! The service's access policy file, `access.toml`: stencil-net's
//! [`Policy`] and one switch of Tern's own, off by default:
//!
//! ```toml
//! # Hosts without libpam may log users in without a PAM session; with the
//! # default ("required") a missing libpam refuses every login.
//! pam = "optional"
//! ```
//!
//! Any other key is an error, as in the policy proper: a typo must not
//! silently drop a restriction.

use std::path::Path;

use serde::Deserialize;
use stencil_net::policy::Policy;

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

/// The top-level keys Tern adds to the policy's.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Extra {
	/// Whether a login needs PAM.
	#[serde(default)]
	pam: Pam,
}

/// Parses a policy file's text (tests; the service [`load`]s its file).
///
/// # Errors
/// When it is not TOML of this shape (unknown keys included).
#[cfg(test)]
pub(super) fn parse(text: &str) -> Result<(Policy, Pam), String> {
	let (policy, rest) = Policy::parse(text)?;
	Ok((policy, pam(rest)?))
}

/// The policy at `path` ([`Policy::load`]: deny-all when the file does not
/// exist) and whether its logins need PAM.
///
/// # Errors
/// When it exists but cannot be read or parsed.
pub(super) fn load(path: &Path) -> Result<(Policy, Pam), String> {
	let (policy, rest) = Policy::load(path)?;
	let pam = pam(rest).map_err(|e| format!("{}: {e}", path.display()))?;
	Ok((policy, pam))
}

/// The `pam` switch among the policy's unknown top-level keys, which must
/// hold nothing else.
fn pam(rest: toml::Table) -> Result<Pam, String> {
	rest
		.try_into::<Extra>()
		.map(|extra| extra.pam)
		.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
	use stencil_net::policy::{Method, Privilege};

	use super::*;

	/// The policy module docs' example.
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
	fn no_file_denies_everything_and_typos_are_errors() {
		let dir = tempfile::tempdir().expect("tmp");
		let (none, pam) = load(&dir.path().join("access.toml")).expect("missing is fine");
		assert!(!none.allows(Method::SshKey, "SHA256:x", "can", Privilege::User));
		assert!(none.is_empty(), "a missing file admits nobody");
		assert_eq!(pam, Pam::Required, "PAM is required unless relaxed");
		let commented = format!("# {}", EXAMPLE.replace('\n', "\n# "));
		assert!(parse(&commented).expect("parses").0.is_empty(), "only comments: nobody");
		assert!(
			parse("[[allow]]\nidentity = \"*\"\nusers = []\n")
				.expect("parses")
				.0
				.is_empty(),
			"a rule naming no user admits nobody"
		);
		assert!(!parse(EXAMPLE).expect("parses").0.is_empty());
		assert!(
			parse("[[allow]]\nidentity = \"*\"\nuser = [\"can\"]\n").is_err(),
			"`user` is not `users`"
		);
		assert!(parse("[[allow]]\nmethod = \"password\"\nidentity = \"*\"\nusers = []\n").is_err());
		assert!(parse("pam = \"sometimes\"\n").is_err());
		assert!(parse("tailscael = true\n").is_err(), "an unknown top-level key");
		let (relaxed, pam) = parse("tailscale = true\npam = \"optional\"\n").expect("parses");
		assert!(relaxed.tailscale());
		assert_eq!(pam, Pam::Optional);
	}
}
