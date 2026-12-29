//! The skill that tells agents of `tern agents`: `tern-delegation`, in the
//! folders agents read their user's skills from.
//!
//! The user's daemon writes it as it starts, so that an agent the user asks
//! to delegate knows how without a `#` in the prompt. It is Tern's as long as
//! it says what Tern wrote, by the hash kept beside it: one the user edited,
//! or took away, stays so.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

use stencil_hash::stable_hash;

const NAME: &str = "tern-delegation";
const FILE: &str = "SKILL.md";
/// Holds the hash of what Tern wrote last.
const MARK: &str = ".tern";
const SKILL: &str = include_str!("../../../assets/skills/tern-delegation/SKILL.md");

/// Writes the skill for this user's agents, or brings Tern's own up to date.
pub(crate) fn install() {
	let home = crate::session::home_dir();
	let claude = std::env::var_os("CLAUDE_CONFIG_DIR")
		.filter(|dir| !dir.is_empty())
		.map_or_else(|| home.join(".claude"), PathBuf::from);
	for root in [home.join(".agents"), claude] {
		let dir = root.join("skills").join(NAME);
		if let Err(error) = write(&dir, SKILL) {
			tracing::warn!(dir = %dir.display(), %error, "cannot write the delegation skill");
		}
	}
}

fn write(dir: &Path, skill: &str) -> io::Result<()> {
	let (file, mark) = (dir.join(FILE), dir.join(MARK));
	let hash = |bytes: &[u8]| format!("{:016x}", stable_hash(bytes));
	let missing = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
	let wrote = match fs::read_to_string(&mark) {
		Ok(wrote) => Some(wrote),
		Err(error) if missing(&error) => None,
		Err(error) => return Err(error),
	};
	match (fs::read(&file), wrote) {
		(Ok(now), _) if now == skill.as_bytes() => return Ok(()),
		(Ok(now), Some(wrote)) if hash(&now) == wrote.trim() => {},
		(Err(error), None) if missing(&error) => {},
		(Err(error), _) if !missing(&error) => return Err(error),
		// The user's own, or taken away.
		_ => return Ok(()),
	}
	stencil_acp::registry::write_atomic(&file, skill.as_bytes())?;
	stencil_acp::registry::write_atomic(&mark, hash(skill.as_bytes()).as_bytes())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_skill_is_kept_up_to_date_until_its_user_changes_it() {
		let tmp = tempfile::tempdir().unwrap();
		let dir = tmp.path().join("skills").join(NAME);
		let read = || fs::read_to_string(dir.join(FILE)).ok();
		write(&dir, "one").unwrap();
		assert_eq!(read().as_deref(), Some("one"));
		write(&dir, "two").unwrap();
		assert_eq!(read().as_deref(), Some("two"));
		fs::write(dir.join(FILE), "mine").unwrap();
		write(&dir, "three").unwrap();
		assert_eq!(read().as_deref(), Some("mine"));
		fs::remove_file(dir.join(FILE)).unwrap();
		write(&dir, "three").unwrap();
		assert_eq!(read(), None, "taken away for good");

		// One of that name Tern never wrote is the user's too.
		let theirs = tmp.path().join("theirs");
		fs::create_dir(&theirs).unwrap();
		fs::write(theirs.join(FILE), "theirs").unwrap();
		write(&theirs, "three").unwrap();
		assert_eq!(fs::read_to_string(theirs.join(FILE)).unwrap(), "theirs");
	}

	#[test]
	fn agents_can_read_what_the_skill_is_for() {
		let (front, body) = SKILL
			.strip_prefix("---\n")
			.unwrap()
			.split_once("\n---\n")
			.unwrap();
		assert!(front.starts_with(&format!("name: {NAME}\ndescription: ")));
		// The agents' own limit.
		let description = front.split_once("description: ").unwrap().1;
		assert!(description.len() <= 1024 && !description.contains('\n'));
		assert!(!body.contains('\r'));
	}
}
