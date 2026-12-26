//! What a paste holds that is a secret by its shape.
//!
//! That is a key or token of a service that marks its own (`ghp_…`,
//! `sk-ant-…`, `AKIA…`), a private key block, the password in a URL, or a
//! paste that is one long random token and nothing else. Prose, paths,
//! hashes and ids are none.

use std::{ops::Range, sync::LazyLock};

use regex::Regex;

/// What a secret is, as far as its shape tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
	/// An Anthropic API key (`sk-ant-…`).
	Anthropic,
	/// An `OpenAI` API key (`sk-proj-…`).
	OpenAi,
	/// Some service's `sk-…` key.
	ApiKey,
	/// A GitHub token (`ghp_…`, `github_pat_…`).
	GitHub,
	/// A GitLab token (`glpat-…`).
	GitLab,
	/// A Slack token (`xoxb-…`).
	Slack,
	/// An AWS access key id (`AKIA…`).
	Aws,
	/// A Google API key (`AIza…`).
	Google,
	/// An npm token (`npm_…`).
	Npm,
	/// A Hugging Face token (`hf_…`).
	HuggingFace,
	/// A Stripe key or webhook secret (`sk_live_…`, `whsec_…`).
	Stripe,
	/// A JSON Web Token.
	Jwt,
	/// A PEM private key block.
	PrivateKey,
	/// The password of a URL's user.
	UrlPassword,
	/// One long random token, of no service that marks its own.
	Token,
}

impl Kind {
	/// What a person calls it.
	pub fn label(self) -> String {
		use stencil_i18n::tr;
		match self {
			Self::Anthropic => "Anthropic API key".to_owned(),
			Self::OpenAi => "OpenAI API key".to_owned(),
			Self::ApiKey => tr!("secrets.kind_api_key").into_owned(),
			Self::GitHub => "GitHub token".to_owned(),
			Self::GitLab => "GitLab token".to_owned(),
			Self::Slack => "Slack token".to_owned(),
			Self::Aws => "AWS access key".to_owned(),
			Self::Google => "Google API key".to_owned(),
			Self::Npm => "npm token".to_owned(),
			Self::HuggingFace => "Hugging Face token".to_owned(),
			Self::Stripe => "Stripe key".to_owned(),
			Self::Jwt => "JWT".to_owned(),
			Self::PrivateKey => tr!("secrets.kind_private_key").into_owned(),
			Self::UrlPassword => tr!("secrets.kind_url_password").into_owned(),
			Self::Token => tr!("secrets.kind_token").into_owned(),
		}
	}

	/// The variable its service's own tools read it from, where there is
	/// one a chat can be given it as.
	pub const fn usual_name(self) -> Option<&'static str> {
		Some(match self {
			Self::Anthropic => "ANTHROPIC_API_KEY",
			Self::OpenAi => "OPENAI_API_KEY",
			Self::GitHub => "GITHUB_TOKEN",
			Self::GitLab => "GITLAB_TOKEN",
			Self::Slack => "SLACK_TOKEN",
			Self::Google => "GOOGLE_API_KEY",
			Self::Npm => "NPM_TOKEN",
			Self::HuggingFace => "HF_TOKEN",
			Self::Stripe => "STRIPE_API_KEY",
			Self::ApiKey
			| Self::Aws
			| Self::Jwt
			| Self::PrivateKey
			| Self::UrlPassword
			| Self::Token => return None,
		})
	}
}

/// A secret in a text: where it is and what it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
	/// Its bytes in the text.
	pub range: Range<usize>,
	/// What it is.
	pub kind:  Kind,
}

/// The shapes services give their secrets, the more particular first: group 1
/// is the secret where the pattern matches more than it.
static SHAPES: LazyLock<Vec<(Kind, Regex)>> = LazyLock::new(|| {
	let shape = |kind, source: &str| (kind, Regex::new(source).expect("a secret's shape"));
	vec![
		shape(
			Kind::PrivateKey,
			r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
		),
		shape(Kind::Anthropic, r"sk-ant-[A-Za-z0-9_-]{20,}"),
		shape(Kind::OpenAi, r"sk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{20,}"),
		shape(Kind::Stripe, r"(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}|whsec_[A-Za-z0-9]{24,}"),
		shape(Kind::ApiKey, r"sk-[A-Za-z0-9_-]{20,}"),
		shape(Kind::GitHub, r"gh[opusr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{22,}"),
		shape(Kind::GitLab, r"glpat-[A-Za-z0-9_-]{20,}"),
		shape(Kind::Slack, r"xox[abprs]-[A-Za-z0-9-]{10,}"),
		shape(Kind::Aws, r"(?:AKIA|ASIA)[A-Z0-9]{16}"),
		shape(Kind::Google, r"AIza[A-Za-z0-9_-]{30,}"),
		shape(Kind::Npm, r"npm_[A-Za-z0-9]{30,}"),
		shape(Kind::HuggingFace, r"hf_[A-Za-z0-9]{30,}"),
		shape(Kind::Jwt, r"eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}"),
		shape(Kind::UrlPassword, r"(?i)\b[a-z][a-z0-9+.-]*://[^/:@?#\s]*:([^/?#\s@]{8,})@"),
	]
});

/// The secrets in `text`, in its order, none inside another.
pub fn find(text: &str) -> Vec<Found> {
	let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
	let bytes = text.as_bytes();
	let mut found: Vec<(usize, Found)> = Vec::new();
	for (rank, (kind, shape)) in SHAPES.iter().enumerate() {
		for hit in shape.captures_iter(text) {
			let whole = hit.get(0).expect("the match");
			let secret = hit.get(1).unwrap_or(whole);
			// A shape inside a longer word is that word, not a key.
			let before = whole.start().checked_sub(1).map(|at| bytes[at]);
			let after = bytes.get(secret.end()).copied();
			let marked = *kind == Kind::PrivateKey || *kind == Kind::UrlPassword;
			if !marked && (before.is_some_and(word) || after.is_some_and(word)) {
				continue;
			}
			found.push((rank, Found { range: secret.range(), kind: *kind }));
		}
	}
	// Where two overlap, the one found first in the text, then the more
	// particular shape.
	found.sort_by_key(|(rank, hit)| (hit.range.start, *rank));
	let mut kept: Vec<Found> = Vec::new();
	for (_, hit) in found {
		if kept
			.last()
			.is_none_or(|last| last.range.end <= hit.range.start)
		{
			kept.push(hit);
		}
	}
	if kept.is_empty()
		&& let Some(range) = lone_token(text)
	{
		kept.push(Found { range, kind: Kind::Token });
	}
	kept
}

/// The least a random token's characters tell apart, in bits each: a word
/// or a name repeats its letters and stays under it.
const RANDOM_BITS: f64 = 3.6;

/// `text` without the blank around it, when it is one random token: 20 to
/// 512 printable characters of three kinds (or 32 of letters and digits)
/// that are no path, address, assignment, id or hash.
fn lone_token(text: &str) -> Option<Range<usize>> {
	let token = text.trim();
	let start = text.len() - text.trim_start().len();
	let len = token.len();
	if !(20..=512).contains(&len) || !token.bytes().all(|b| b.is_ascii_graphic()) {
		return None;
	}
	if named_otherwise(token) {
		return None;
	}
	let has = |test: fn(&u8) -> bool| token.as_bytes().iter().any(test);
	let (lower, upper, digit) =
		(has(u8::is_ascii_lowercase), has(u8::is_ascii_uppercase), has(u8::is_ascii_digit));
	let other = has(|b| !b.is_ascii_alphanumeric());
	let kinds = usize::from(lower) + usize::from(upper) + usize::from(digit) + usize::from(other);
	if kinds < 3 && !(len >= 32 && digit && (lower || upper)) {
		return None;
	}
	let mut counts = [0_usize; 128];
	for b in token.bytes() {
		counts[usize::from(b)] += 1;
	}
	#[expect(clippy::cast_precision_loss, reason = "counts of at most 512 characters")]
	let bits: f64 = counts
		.iter()
		.filter(|&&n| n > 0)
		.map(|&n| {
			let share = n as f64 / len as f64;
			-share * share.log2()
		})
		.sum();
	(bits >= RANDOM_BITS).then_some(start..start + len)
}

/// Whether `token` reads as something with a name of its own: an address, a
/// path, a `name=value`, an id, a hash, or words joined by marks.
fn named_otherwise(token: &str) -> bool {
	static OTHERS: LazyLock<Regex> = LazyLock::new(|| {
		Regex::new(concat!(
			r"(?i)^(?:",
			// a URL, a path, a variable or an assignment
			r"[a-z][a-z0-9+.-]*://|\.{1,2}/|~/|[a-z]:[\\/]|\$|@|[a-z_]\w*=[^=]",
			// a mail address
			r"|[^@]+@[^@]+\.[^@]+$",
			// a UUID
			r"|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$",
			// a digest: MD5, SHA-1, SHA-256 and their like, in hex
			r"|(?:[0-9a-f]{32}|[0-9a-f]{40}|[0-9a-f]{56}|[0-9a-f]{64}|[0-9a-f]{96}|[0-9a-f]{128})$",
			r")",
		))
		.expect("what a token is not")
	});
	if OTHERS.is_match(token) {
		return true;
	}
	// One folder in another, or a file's name.
	let parts = |sep: char| token.split(sep).filter(|part| !part.is_empty()).count();
	if parts('/') > 1 || parts('\\') > 1 {
		return true;
	}
	// Words joined by marks (`my-feature-branch-name`, `some.module.path`):
	// most of its runs of letters are words' length.
	let runs: Vec<&str> = token
		.split(|c: char| !c.is_ascii_alphabetic())
		.filter(|run| !run.is_empty())
		.collect();
	let wordy = runs.iter().filter(|run| run.len() >= 3).count();
	let marks = token.bytes().filter(|b| !b.is_ascii_alphanumeric()).count();
	let digits = token.bytes().filter(u8::is_ascii_digit).count();
	marks >= 2 && wordy >= 3 && digits * 4 < token.len() && cased_as_words(&runs)
}

/// Whether each of `runs` is cased as a word is: all small, all capitals, or
/// a capital then small letters.
fn cased_as_words(runs: &[&str]) -> bool {
	runs.iter().all(|run| {
		let rest = &run[1..];
		run.bytes().all(|b| b.is_ascii_lowercase())
			|| run.bytes().all(|b| b.is_ascii_uppercase())
			|| rest.bytes().all(|b| b.is_ascii_lowercase())
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn kinds(text: &str) -> Vec<(Kind, &str)> {
		find(text)
			.into_iter()
			.map(|hit| (hit.kind, &text[hit.range]))
			.collect()
	}

	#[test]
	fn a_services_own_shape_is_found_where_it_stands_and_named_for_the_service() {
		let github = format!("ghp_{}", "a1B2".repeat(9));
		let text = format!(
			"export GITHUB_TOKEN={github}\ncurl -H 'x-api-key: sk-ant-api03-{}'",
			"Zy9".repeat(10)
		);
		let found = kinds(&text);
		assert_eq!(found[0], (Kind::GitHub, github.as_str()));
		assert_eq!(found[1].0, Kind::Anthropic);
		assert!(found[1].1.starts_with("sk-ant-api03-") && !found[1].1.ends_with('\''));
		assert_eq!(found.len(), 2);
		// The more particular shape wins the same text.
		let openai = format!("sk-proj-{}", "x9Y".repeat(12));
		assert_eq!(kinds(&openai), [(Kind::OpenAi, openai.as_str())]);
		let other = format!("sk-{}", "q7W".repeat(12));
		assert_eq!(kinds(&other), [(Kind::ApiKey, other.as_str())]);
		assert_eq!(kinds("AKIAIOSFODNN7EXAMPLE"), [(Kind::Aws, "AKIAIOSFODNN7EXAMPLE")]);
	}

	#[test]
	fn a_shape_inside_a_longer_word_is_no_key() {
		assert!(kinds("task-sk-notakeynotakeynotakeynotakey").is_empty());
		assert!(kinds("AKIAIOSFODNN7EXAMPLEX").is_empty());
		assert!(kinds("the risk-averse path").is_empty());
	}

	#[test]
	fn a_private_key_is_its_whole_block_and_a_urls_password_only_the_password() {
		let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\nAAAA\n-----END OPENSSH \
		           PRIVATE KEY-----";
		let text = format!("here:\n{key}\nthanks");
		assert_eq!(kinds(&text), [(Kind::PrivateKey, key)]);
		let url = "postgres://app:s3cr3t-Pa55w0rd@db.internal:5432/main";
		assert_eq!(kinds(url), [(Kind::UrlPassword, "s3cr3t-Pa55w0rd")]);
		assert!(kinds("https://user@example.com/path and ssh://git@github.com:22/x").is_empty());
	}

	#[test]
	fn a_paste_that_is_one_random_token_is_a_secret_and_what_has_a_name_is_not() {
		let token = "Xk7pQ2mZ9vL4tR8wN3bH6yJ1";
		assert_eq!(kinds(&format!("  {token}\n")), [(Kind::Token, token)]);
		assert_eq!(
			kinds("0f3a9c7e5b1d2468ace0bdf13579a2c4e6f8b0d2X").len(),
			1,
			"41 characters: no digest"
		);
		for named in [
			"a quick note about the deploy",
			"/Users/me/projects/tern/src/main.rs",
			"src/view/agent_panel/usage.rs",
			"https://example.com/a/b?c=1234567890",
			"someone.long.name@example.com",
			"550e8400-e29b-41d4-a716-446655440000",
			"da39a3ee5e6b4b0d3255bfef95601890afd80709",
			"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
			"feat/sidebar-project-hover-card",
			"my-feature-branch-with-a-long-name",
			"stencil_secrets::use_window_store",
			"DATABASE_URL=postgres://localhost/main",
			"$SOME_VARIABLE_NAME_THAT_IS_LONG",
			"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1A-",
			"short1A-",
		] {
			assert!(kinds(named).is_empty(), "{named}");
		}
		// In a sentence it is no lone token.
		assert!(kinds(&format!("use {token} for it")).is_empty());
	}
}
