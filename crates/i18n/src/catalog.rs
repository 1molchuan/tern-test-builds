use std::{
	borrow::Cow,
	collections::hash_map::Entry,
	iter,
	sync::{LazyLock, OnceLock},
};

use stencil_hash::{HashMap, HashSet};

use crate::{
	Locale,
	format::{Arg, format_message_cow, pseudo_localize, validate_message},
	parse::{ParseCatalogError, parse_toml_catalog},
	state,
};

type Source = (&'static str, &'static [&'static str]);
type Sources = &'static [Source];
type Messages = HashMap<String, String>;

static KNOWN_TAGS: LazyLock<HashSet<&'static str>> =
	LazyLock::new(|| crate::known_locales().iter().map(|meta| meta.tag).collect());

/// A lazily parsed catalog of compiled translations, optionally overlaid at
/// runtime.
pub struct Catalog {
	domain:  &'static str,
	sources: Sources,
	index:   OnceLock<Index>,
}

#[derive(Default)]
struct Index {
	languages:    HashMap<Locale, Language>,
	invalid_tags: Vec<&'static str>,
}

struct Language {
	first:      &'static Source,
	additional: Vec<&'static Source>,
	parsed:     OnceLock<Parsed>,
}

#[derive(Default)]
struct Parsed {
	messages: Messages,
	errors:   Vec<PartError>,
}

struct PartError {
	tag:   &'static str,
	part:  usize,
	error: ParseCatalogError,
}

impl Catalog {
	/// Creates a catalog from a domain and ordered TOML source parts for each
	/// locale.
	pub const fn new(domain: &'static str, sources: Sources) -> Self {
		Self { domain, sources, index: OnceLock::new() }
	}

	/// Returns the domain used to register and overlay this catalog.
	pub const fn domain(&self) -> &'static str {
		self.domain
	}

	/// Looks up a pattern for the active locale, without formatting arguments.
	pub fn get(&'static self, key: &str) -> Cow<'static, str> {
		let index = self.index();
		let (pattern, pseudo) = state::with_active(|locale, state| {
			let pattern = state
				.overlay(self.domain, locale, key)
				.map(|s| Cow::Owned(s.to_owned()))
				.or_else(|| index.lookup(locale, key).map(Cow::Borrowed));
			(pattern, locale.is_pseudo().then(|| locale.is_rtl()))
		});
		finish_lookup(pattern, pseudo, key)
	}

	/// Looks up a pattern for an explicit locale, without formatting arguments.
	pub fn get_for(&'static self, locale: &Locale, key: &str) -> Cow<'static, str> {
		self
			.pattern_for(locale, key)
			.unwrap_or_else(|| Cow::Owned(key.to_owned()))
	}

	fn pattern_for(&'static self, locale: &Locale, key: &str) -> Option<Cow<'static, str>> {
		let index = self.index();
		let pattern = state::with_active(|_, state| {
			state
				.overlay(self.domain, locale, key)
				.map(|s| Cow::Owned(s.to_owned()))
		})
		.or_else(|| index.lookup(locale, key).map(Cow::Borrowed))?;
		Some(if locale.is_pseudo() {
			Cow::Owned(pseudo_localize(&pattern, locale.is_rtl()))
		} else {
			pattern
		})
	}

	/// Formats a message for the active locale.
	pub fn format(&'static self, key: &str, args: &[(&str, Arg<'_>)]) -> String {
		self.format_for(&state::active_locale(), key, args)
	}

	/// Formats a message for an explicit locale.
	pub fn format_for(
		&'static self,
		locale: &Locale,
		key: &str,
		args: &[(&str, Arg<'_>)],
	) -> String {
		let Some(pattern) = self.pattern_for(locale, key) else {
			return key.to_owned();
		};
		match format_message_cow(locale, &pattern, args) {
			Cow::Owned(formatted) => formatted,
			Cow::Borrowed(_) => pattern.into_owned(),
		}
	}

	/// Returns whether the active locale or a fallback contains the key.
	pub fn has(&'static self, key: &str) -> bool {
		let index = self.index();
		state::with_active(|locale, state| {
			state.overlay(self.domain, locale, key).is_some() || index.lookup(locale, key).is_some()
		})
	}

	/// Lists the locales with compiled translations, in canonical tag order.
	pub fn locales(&'static self) -> Vec<Locale> {
		let mut locales: Vec<_> = self.index().languages.keys().cloned().collect();
		locales.sort_unstable();
		locales
	}

	/// Lists the distinct compiled translation keys, in lexicographic order.
	pub fn keys(&'static self) -> Vec<&'static str> {
		let mut keys: Vec<_> = self
			.index()
			.languages
			.values()
			.flat_map(|language| language.parsed().messages.keys().map(String::as_str))
			.collect();
		keys.sort_unstable();
		keys.dedup();
		keys
	}

	/// Validates the compiled TOML files, message syntax, and argument schemas.
	/// Partial catalogs are allowed; shared keys must agree with English.
	pub fn validate(&'static self) -> Result<(), Vec<String>> {
		let index = self.index();
		let mut errors: Vec<_> = index
			.invalid_tags
			.iter()
			.map(|tag| format!("{}/{tag}: invalid locale tag", self.domain))
			.collect();
		let mut english = HashMap::default();
		if let Some(language) = index.languages.get("en") {
			let parsed = language.parsed();
			errors.extend(parsed.errors(self.domain));
			for (key, message) in &parsed.messages {
				match validate_message(message) {
					Ok(schema) => {
						english.insert(key.as_str(), schema);
					},
					Err(error) => errors.push(format!("{}/en:{key}: {error}", self.domain)),
				}
			}
		}
		for (locale, language) in &index.languages {
			if locale == &Locale::EN {
				continue;
			}
			let parsed = language.parsed();
			errors.extend(parsed.errors(self.domain));
			for (key, message) in &parsed.messages {
				match validate_message(message) {
					Ok(schema) => {
						if let Some(expected) = english.get(key.as_str())
							&& expected != &schema
						{
							errors.push(format!(
								"{}/{locale}:{key}: arguments {:?} do not match English {:?}",
								self.domain, schema.vars, expected.vars
							));
						}
					},
					Err(error) => errors.push(format!("{}/{locale}:{key}: {error}", self.domain)),
				}
			}
		}
		if errors.is_empty() {
			Ok(())
		} else {
			errors.sort_unstable();
			Err(errors)
		}
	}

	pub(crate) fn compiled(&'static self, locale: &Locale, key: &str) -> Option<&'static str> {
		self.index().lookup(locale, key)
	}

	fn index(&'static self) -> &'static Index {
		// Initialize before taking a state read lock: registration takes its
		// write lock. Per-language parsing below never accesses global state.
		self.index.get_or_init(|| {
			let mut index = Index::default();
			index.languages.reserve(self.sources.len());
			for source @ &(tag, _) in self.sources {
				let locale = if KNOWN_TAGS.contains(tag) {
					Locale::borrowed(tag)
				} else if let Ok(locale) = Locale::parse(tag) {
					locale
				} else {
					index.invalid_tags.push(tag);
					continue;
				};
				match index.languages.entry(locale) {
					Entry::Vacant(entry) => {
						entry.insert(Language {
							first:      source,
							additional: Vec::new(),
							parsed:     OnceLock::new(),
						});
					},
					Entry::Occupied(mut entry) => entry.get_mut().additional.push(source),
				}
			}
			state::register_catalog(self);
			index
		})
	}
}

impl Index {
	fn lookup(&self, locale: &Locale, key: &str) -> Option<&str> {
		locale.fallback_tags().find_map(|tag| {
			self
				.languages
				.get(tag)?
				.parsed()
				.messages
				.get(key)
				.map(String::as_str)
		})
	}
}

impl Language {
	fn parsed(&self) -> &Parsed {
		self.parsed.get_or_init(|| {
			let mut parsed = Parsed::default();
			for &(tag, sources) in iter::once(self.first).chain(self.additional.iter().copied()) {
				for (index, text) in sources.iter().enumerate() {
					match parse_toml_catalog(text) {
						Ok(messages) if parsed.messages.is_empty() => parsed.messages = messages,
						Ok(messages) => parsed.messages.extend(messages),
						Err(error) => parsed
							.errors
							.push(PartError { tag, part: index + 1, error }),
					}
				}
			}
			parsed
		})
	}
}

impl Parsed {
	fn errors(&self, domain: &'static str) -> impl Iterator<Item = String> {
		self
			.errors
			.iter()
			.map(move |&PartError { tag, part, error }| format!("{domain}/{tag} part {part}: {error}"))
	}
}

fn finish_lookup(
	pattern: Option<Cow<'static, str>>,
	pseudo: Option<bool>,
	key: &str,
) -> Cow<'static, str> {
	match (pattern, pseudo) {
		(Some(text), Some(rtl)) => Cow::Owned(pseudo_localize(&text, rtl)),
		(Some(text), None) => text,
		(None, _) => Cow::Owned(key.to_owned()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn borrows_lazy_compiled_messages_from_all_parts() {
		static CATALOG: Catalog = Catalog::new("catalog-parts-test", &[
			("en", &["hello = 'Hello {name}'", "title = 'Title'\n[section]\nother = 'strict' "]),
			("fr", &["hello = 'Bonjour {name}'"]),
			("zh-Hant", &["title = '標題'"]),
		]);
		let fr = Locale::parse("fr-CA").unwrap();
		let zh = Locale::parse("zh-HK").unwrap();
		assert!(matches!(CATALOG.get_for(&fr, "title"), Cow::Borrowed("Title")));
		assert!(matches!(CATALOG.get_for(&zh, "title"), Cow::Borrowed("標題")));
		assert_eq!(CATALOG.format_for(&fr, "hello", &[("name", "Ada".into())]), "Bonjour Ada");
		assert_eq!(CATALOG.get_for(&Locale::EN, "section.other"), "strict");
		assert_eq!(CATALOG.get_for(&Locale::EN, "unknown"), "unknown");
		assert_eq!(
			CATALOG.format_for(&Locale::EN, "unknown {name}", &[("name", "Ada".into())]),
			"unknown {name}"
		);
		assert_eq!(CATALOG.keys(), ["hello", "section.other", "title"]);
		assert!(
			state::registered_catalogs()
				.iter()
				.any(|&catalog| std::ptr::eq(catalog, &CATALOG))
		);
		assert!(CATALOG.validate().is_ok());
		let pseudo = CATALOG.format_for(&Locale::EN_XA, "hello", &[("name", "Ada".into())]);
		assert!(pseudo.starts_with("[Ħëľľô Ada"));
	}

	#[test]
	fn lists_locales_without_parsing_and_only_loads_visited_fallbacks() {
		static CATALOG: Catalog = Catalog::new("catalog-lazy-test", &[
			("en", &["title = 'Title'"]),
			("fr_CA", &["hello = 'Allô'\nbye = 'Au revoir'"]),
			("fr", &["title = 'Titre'"]),
			("FR-ca", &["hello = 'Salut'"]),
			("zh-Hant", &["title = '標題'"]),
		]);
		let fr = Locale::parse("fr").unwrap();
		let fr_ca = Locale::parse("fr-CA").unwrap();
		let zh = Locale::parse("zh-Hant").unwrap();
		assert_eq!(CATALOG.locales(), [Locale::EN, fr, fr_ca.clone(), zh]);
		let languages = &CATALOG.index().languages;
		assert!(
			languages
				.values()
				.all(|language| language.parsed.get().is_none())
		);

		assert_eq!(
			state::lookup_domain(CATALOG.domain(), &fr_ca, "hello", &[]).as_deref(),
			Some("Salut")
		);
		assert!(languages["fr-CA"].parsed.get().is_some());
		assert!(languages["fr"].parsed.get().is_none());
		assert!(languages["en"].parsed.get().is_none());

		state::with_locale(fr_ca, || {
			assert!(matches!(CATALOG.get("bye"), Cow::Borrowed("Au revoir")));
			assert!(matches!(CATALOG.get("title"), Cow::Borrowed("Titre")));
			assert!(CATALOG.has("title"));
		});
		assert!(languages["fr"].parsed.get().is_some());
		assert!(languages["en"].parsed.get().is_none());
		assert!(languages["zh-Hant"].parsed.get().is_none());

		assert_eq!(CATALOG.keys(), ["bye", "hello", "title"]);
		assert!(
			languages
				.values()
				.all(|language| language.parsed.get().is_some())
		);
	}

	#[test]
	fn registered_domain_lookup_can_initialize_a_cold_catalog() {
		static CATALOG: Catalog =
			Catalog::new("catalog-cold-domain-test", &[("en", &["title = 'Title'"])]);
		assert!(CATALOG.index.get().is_none());
		state::register_catalog(&CATALOG);
		assert_eq!(
			state::lookup_domain(CATALOG.domain(), &Locale::EN, "title", &[]).as_deref(),
			Some("Title")
		);
	}

	#[test]
	fn reports_parse_syntax_and_placeholder_errors_together() {
		static CATALOG: Catalog = Catalog::new("catalog-errors-test", &[
			("en", &["hello = 'Hello {name}'"]),
			("fr", &["hello = 'Bonjour {person}'\nbad = 'Bonjour {'", "key = 9"]),
			("invalid tag", &["ignored = 'Ignored'"]),
		]);
		assert_eq!(CATALOG.get_for(&Locale::EN, "hello"), "Hello {name}");
		assert!(CATALOG.index().languages["fr"].parsed.get().is_none());
		let errors = CATALOG.validate().unwrap_err();
		assert_eq!(errors.len(), 4);
		assert!(
			errors
				.iter()
				.any(|error| error.contains("invalid tag: invalid locale tag"))
		);
		assert!(errors.iter().any(|error| error.contains("part 2")));
		assert!(errors.iter().any(|error| error.contains("fr:bad")));
		assert!(
			errors
				.iter()
				.any(|error| error.contains("do not match English"))
		);
	}
}
