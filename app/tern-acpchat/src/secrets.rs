//! Secrets a chat is given by name.
//!
//! A key pasted into the composer is recognized ([`detect`]) and asked about
//! (the secret sheet, `overlays::secret`) before it gets there: the draft,
//! the prompt and the history then hold `$NAME`, and the agent's commands get
//! the value as a variable of their shell ([`env`]), which the model is told
//! to use by name.
//!
//! A secret given a name is kept in the [`Vault`] (Tern: the system's
//! keychain) and is there for any chat that names it; one left unnamed lasts
//! as long as this chat. Only the secrets a chat used reach its agent's
//! shells.
//!
//! What this keeps a value out of is the conversation: a command that prints
//! a variable shows it to the model, as it would the user's own.

pub mod detect;
pub mod env;

use std::{
	collections::{BTreeMap, BTreeSet},
	fmt,
	ops::Range,
	path::Path,
	sync::{Arc, LazyLock},
};

use regex::Regex;

/// Where the secrets the user named are kept beyond a chat.
pub trait Vault: Send + Sync {
	/// Every secret kept, by name.
	///
	/// # Errors
	/// Why they cannot be read (the keychain is locked).
	fn load(&self) -> Result<BTreeMap<String, String>, String>;

	/// Keeps `all` in place of what was kept.
	///
	/// # Errors
	/// Why they cannot be written.
	fn save(&self, all: &BTreeMap<String, String>) -> Result<(), String>;
}

/// Why a name cannot be a secret's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
	/// It is no variable's name.
	Shape,
	/// A shell or the system reads that variable itself.
	Reserved,
	/// It tells the secret.
	Tells,
}

impl Refused {
	/// The reason, for the field that refused.
	pub fn text(self) -> String {
		match self {
			Self::Shape => stencil_i18n::tr!("secrets.letters_digits_and"),
			Self::Reserved => stencil_i18n::tr!("secrets.the_shell_uses_that_name"),
			Self::Tells => stencil_i18n::tr!("secrets.the_name_tells_the_secret"),
		}
		.into_owned()
	}
}

/// The variables a shell or the loader acts on: a secret under one of their
/// names would change what the agent's commands do.
const RESERVED: &[&str] = &[
	"_",
	"PATH",
	"HOME",
	"SHELL",
	"USER",
	"LOGNAME",
	"PWD",
	"OLDPWD",
	"IFS",
	"ENV",
	"TERM",
	"TMPDIR",
	"LANG",
	"SHLVL",
	"ZDOTDIR",
	"EDITOR",
	"VISUAL",
	"PS1",
	"PS2",
	"PS4",
	"CDPATH",
	"HISTFILE",
	"PROMPT_COMMAND",
];
const RESERVED_PREFIXES: &[&str] = &["TERN_", "LD_", "DYLD_", "LC_", "BASH_"];

/// The variable `typed` names for a secret of `value`: in capitals, what is
/// between its words an underscore.
///
/// # Errors
/// [`Refused`]: why it names none.
pub fn name(typed: &str, value: &str) -> Result<String, Refused> {
	let name: String = typed
		.trim()
		.trim_start_matches('$')
		.chars()
		.map(|c| {
			if matches!(c, '-' | '.' | ' ') {
				'_'
			} else {
				c.to_ascii_uppercase()
			}
		})
		.collect();
	let mut chars = name.chars();
	let starts = chars
		.next()
		.is_some_and(|c| c.is_ascii_uppercase() || c == '_');
	if !starts || !chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
		return Err(Refused::Shape);
	}
	if RESERVED.contains(&name.as_str()) || RESERVED_PREFIXES.iter().any(|p| name.starts_with(p)) {
		return Err(Refused::Reserved);
	}
	// A name of the secret's own text, or most of it, tells it.
	let (told, secret) = (typed.trim().to_lowercase(), value.to_lowercase());
	if told.contains(&secret) || (told.len() >= 8 && secret.contains(&told)) {
		return Err(Refused::Tells);
	}
	Ok(name)
}

/// The `$NAME`s and `${NAME}`s `text` uses, as a variable is written: each
/// name and where the whole of it stands.
fn named(text: &str) -> impl Iterator<Item = (&str, Range<usize>)> {
	static NAMED: LazyLock<Regex> = LazyLock::new(|| {
		Regex::new(r"\$(?:([A-Za-z_][A-Za-z0-9_]*)|\{([A-Za-z_][A-Za-z0-9_]*)\})")
			.expect("a variable's shape")
	});
	NAMED.captures_iter(text).filter_map(|hit| {
		let name = hit.get(1).or_else(|| hit.get(2))?;
		Some((name.as_str(), hit.get(0)?.range()))
	})
}

/// A secret this chat's agent has.
struct Given {
	value: String,
	/// What it is, for the model ("GitHub token"); empty when it was only
	/// named.
	what:  String,
}

/// The secrets of one chat.
pub struct Secrets {
	/// The files its agent's shells read them from; `None` where no shell
	/// would (Windows, or the files cannot be made): nothing is asked about
	/// then.
	shells: Option<env::Shells>,
	vault:  Option<Arc<dyn Vault>>,
	/// What the agent has, by name.
	given:  BTreeMap<String, Given>,
	/// The names the model was told how to use.
	told:   BTreeSet<String>,
	/// What the vault keeps, once it was read.
	kept:   Option<BTreeMap<String, String>>,
}

impl fmt::Debug for Secrets {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		// Never a value.
		f.debug_struct("Secrets")
			.field("given", &self.given.keys().collect::<Vec<_>>())
			.finish_non_exhaustive()
	}
}

impl Secrets {
	/// A chat's, with none given: its agent's shells read them from under
	/// `state_dir`.
	pub fn open(state_dir: &Path, vault: Option<Arc<dyn Vault>>) -> Self {
		let shells = if cfg!(unix) {
			env::Shells::open(state_dir)
				.inspect_err(|error| tracing::warn!(%error, "no file for a chat's secrets"))
				.ok()
		} else {
			None
		};
		Self { shells, vault, given: BTreeMap::new(), told: BTreeSet::new(), kept: None }
	}

	/// Whether a pasted secret can be given by name here.
	pub const fn guards(&self) -> bool {
		self.shells.is_some()
	}

	/// What the agent is started with so that its shells read the secrets.
	pub fn env(&self) -> Vec<(String, String)> {
		let Some(shells) = &self.shells else {
			return Vec::new();
		};
		shells
			.env(|var| std::env::var_os(var))
			.into_iter()
			.map(|(name, value)| (name, value.to_string_lossy().into_owned()))
			.collect()
	}

	/// What the vault keeps, read once.
	fn kept(&mut self) -> &BTreeMap<String, String> {
		let vault = self.vault.as_ref();
		self.kept.get_or_insert_with(|| {
			vault
				.map(|vault| vault.load())
				.transpose()
				.inspect_err(|error| tracing::warn!(error, "the kept secrets cannot be read"))
				.ok()
				.flatten()
				.unwrap_or_default()
		})
	}

	/// Whether a secret can be kept beyond this chat.
	pub const fn keeps(&self) -> bool {
		self.vault.is_some()
	}

	/// The name `value` already has, here or in the vault: the agent has it
	/// under that name from now on.
	pub fn known(&mut self, value: &str, what: &str) -> Option<String> {
		let here = self.given.iter().find(|(_, given)| given.value == value);
		if let Some((name, _)) = here {
			return Some(name.clone());
		}
		let kept = self.kept().iter().find(|(_, kept)| *kept == value);
		let name = kept.map(|(name, _)| name.clone())?;
		self.hand(&name, value, what);
		Some(name)
	}

	/// The names that hold a secret other than `value`: taking one replaces
	/// it.
	pub fn held(&mut self, value: &str) -> BTreeSet<String> {
		let mut held: BTreeSet<String> = self
			.kept()
			.iter()
			.filter(|(_, kept)| *kept != value)
			.map(|(name, _)| name.clone())
			.collect();
		let here = self.given.iter().filter(|(_, given)| given.value != value);
		held.extend(here.map(|(name, _)| name.clone()));
		held
	}

	/// The name a secret left unnamed gets: `usual`, the variable its
	/// service's tools read, unless something has that name already, else
	/// the next `TERN_SECRET_n`.
	pub fn unnamed(&mut self, usual: Option<&str>) -> String {
		let taken = |secrets: &mut Self, name: &str| {
			secrets.given.contains_key(name)
				|| secrets.kept().contains_key(name)
				|| std::env::var_os(name).is_some()
		};
		if let Some(usual) = usual
			&& !taken(self, usual)
		{
			return usual.to_owned();
		}
		let mut n = 1_u32;
		loop {
			let name = format!("TERN_SECRET_{n}");
			if !taken(self, &name) {
				return name;
			}
			n += 1;
		}
	}

	/// Gives the agent `value` as `name` (`what` it is, for the model), kept
	/// beyond the chat when `keep`.
	///
	/// # Errors
	/// Why it could not be kept: the agent has it all the same, for this
	/// chat.
	pub fn give(&mut self, name: &str, value: &str, what: &str, keep: bool) -> Result<(), String> {
		self.hand(name, value, what);
		if !keep {
			return Ok(());
		}
		let Some(vault) = self.vault.clone() else {
			return Ok(());
		};
		// Another chat may have kept one since this one read them.
		let mut all = vault.load()?;
		all.insert(name.to_owned(), value.to_owned());
		vault.save(&all)?;
		self.kept = Some(all);
		Ok(())
	}

	/// Has the agent's shells read `value` as `name` from now on.
	fn hand(&mut self, name: &str, value: &str, what: &str) {
		let given = Given { value: value.to_owned(), what: what.to_owned() };
		if self
			.given
			.insert(name.to_owned(), given)
			.is_some_and(|before| before.value != value)
		{
			// Another secret under a name the model knows: it is told again.
			self.told.remove(name);
		}
		self.write();
	}

	fn write(&self) {
		let Some(shells) = &self.shells else {
			return;
		};
		let vars = self
			.given
			.iter()
			.map(|(name, given)| (name.as_str(), given.value.as_str()));
		if let Err(error) = shells.give(vars) {
			tracing::warn!(%error, "a chat's secrets were not written for its shells");
		}
	}

	/// Another session's model reads the prompts from here on: it was told
	/// of no secret.
	pub fn untold(&mut self) {
		self.told.clear();
	}

	/// The names kept beyond a chat, sorted.
	pub fn kept_names(&mut self) -> Vec<String> {
		self.kept().keys().cloned().collect()
	}

	/// Forgets the kept secret `name`, which this chat's agent loses too.
	///
	/// # Errors
	/// Why the vault could not be written; the secret stays.
	pub fn forget(&mut self, name: &str) -> Result<(), String> {
		if let Some(vault) = self.vault.clone() {
			let mut all = vault.load()?;
			all.remove(name);
			vault.save(&all)?;
			self.kept = Some(all);
		}
		self.given.remove(name);
		self.told.remove(name);
		self.write();
		Ok(())
	}

	/// Where the draft `text` names a secret the agent has, or one the vault
	/// is known to keep, for the composer to mark. It never reads the vault:
	/// typing `$HOME` unlocks no keychain.
	pub fn marks(&self, text: &str) -> Vec<Range<usize>> {
		let kept = self.kept.as_ref();
		named(text)
			.filter(|(name, _)| {
				self.given.contains_key(*name) || kept.is_some_and(|kept| kept.contains_key(*name))
			})
			.map(|(_, range)| range)
			.collect()
	}

	/// What the model is to know before it reads `texts` (the prompt going
	/// out, and on a chat's first, what was said before): the secrets they
	/// name that it was not told of, which the agent has from now on.
	pub fn brief<'a>(&mut self, texts: impl IntoIterator<Item = &'a str>) -> Option<String> {
		if !self.guards() {
			return None;
		}
		let mut fresh: Vec<String> = Vec::new();
		for (name, _) in texts.into_iter().flat_map(named) {
			if self.told.contains(name) || fresh.iter().any(|told| told == name) {
				continue;
			}
			if !self.given.contains_key(name) {
				let Some(value) = self.kept().get(name).cloned() else {
					continue;
				};
				self.hand(name, &value, "");
			}
			fresh.push(name.to_owned());
		}
		if fresh.is_empty() {
			return None;
		}
		let mut brief = format!(
			"{}The user keeps these secrets out of this conversation and gave them by name:\n",
			crate::model::OURS
		);
		for name in &fresh {
			let what = &self.given[name].what;
			brief.push_str("- $");
			brief.push_str(name);
			if !what.is_empty() {
				brief.push_str(": ");
				brief.push_str(what);
			}
			brief.push('\n');
		}
		brief.push_str(
			"Each is an environment variable in the shells your commands run in. Use it by name \
			 where its value is needed (for example `curl -H \"Authorization: Bearer $",
		);
		brief.push_str(&fresh[0]);
		brief.push_str("\" …`), and never print, echo, log or write its value anywhere.");
		self.told.extend(fresh);
		Some(brief)
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use parking_lot::Mutex;

	use super::*;

	/// A vault in memory.
	#[derive(Default)]
	pub struct Memory(pub Mutex<BTreeMap<String, String>>);

	impl Vault for Memory {
		fn load(&self) -> Result<BTreeMap<String, String>, String> {
			Ok(self.0.lock().clone())
		}

		fn save(&self, all: &BTreeMap<String, String>) -> Result<(), String> {
			*self.0.lock() = all.clone();
			Ok(())
		}
	}

	fn state(tag: &str) -> std::path::PathBuf {
		let dir =
			std::env::temp_dir().join(format!("tern-acpchat-kept-{}-{tag}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		dir
	}

	#[test]
	fn a_typed_name_becomes_a_variables_or_is_refused_for_what_it_is() {
		assert_eq!(name(" github token ", "ghp_x"), Ok("GITHUB_TOKEN".to_owned()));
		assert_eq!(name("$deploy.key-2", "v"), Ok("DEPLOY_KEY_2".to_owned()));
		assert_eq!(name("2fast", "v"), Err(Refused::Shape));
		assert_eq!(name("né", "v"), Err(Refused::Shape));
		assert_eq!(name("", "v"), Err(Refused::Shape));
		assert_eq!(name("path", "v"), Err(Refused::Reserved));
		assert_eq!(name("ld_preload", "v"), Err(Refused::Reserved));
		assert_eq!(name("tern_secret_1", "v"), Err(Refused::Reserved));
		assert_eq!(name("GHP_ABCDEF123456", "ghp_abcdef123456"), Err(Refused::Tells));
		assert_eq!(name("abcdef12", "ghp_abcdef123456"), Err(Refused::Tells));
	}

	#[cfg(unix)]
	#[test]
	fn a_named_secret_is_kept_and_another_chat_gets_it_when_its_prompt_names_it() {
		let vault = Arc::new(Memory::default());
		let dir = state("named");
		let mut first = Secrets::open(&dir, Some(vault.clone()));
		assert_eq!(first.unnamed(Some("TERN_TEST_UNSET_TOKEN")), "TERN_TEST_UNSET_TOKEN");
		first.give("DEPLOY_KEY", "s3cret", "API key", true).unwrap();
		first.give("TERN_SECRET_1", "only-here", "", false).unwrap();
		assert_eq!(first.unnamed(None), "TERN_SECRET_2");
		assert_eq!(first.known("s3cret", ""), Some("DEPLOY_KEY".to_owned()));
		assert_eq!(first.held("s3cret"), BTreeSet::from(["TERN_SECRET_1".to_owned()]));
		// The model is told once of what a prompt names, and of nothing else.
		let brief = first.brief(["use $DEPLOY_KEY and $HOME"]).unwrap();
		assert!(brief.contains("- $DEPLOY_KEY: API key") && !brief.contains("HOME"), "{brief}");
		assert!(!brief.contains("s3cret") && !brief.contains("TERN_SECRET_1"), "{brief}");
		assert_eq!(first.brief(["again ${DEPLOY_KEY}"]), None);
		drop(first);

		// Another chat: what was named is there, what was not is gone.
		let mut second = Secrets::open(&dir, Some(vault.clone()));
		assert!(second.marks("try $DEPLOY_KEY").is_empty(), "the vault is not read to mark a draft");
		assert_eq!(second.kept_names(), ["DEPLOY_KEY"]);
		assert!(second.brief(["no variable here"]).is_none());
		let brief = second
			.brief(["earlier", "deploy with $DEPLOY_KEY"])
			.unwrap();
		assert!(brief.contains("- $DEPLOY_KEY\n"), "{brief}");
		assert_eq!(second.marks("try $DEPLOY_KEY, not ${TERN_SECRET_1}"), vec![4..15]);
		second.forget("DEPLOY_KEY").unwrap();
		assert!(vault.0.lock().is_empty());
		assert!(second.marks("$DEPLOY_KEY").is_empty());
		drop(second);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
