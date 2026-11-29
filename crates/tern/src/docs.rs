//! `tern docs`: Tern's book, built in ([`stencil_docs`]), on the command
//! line.
//!
//! `tern docs` lists the pages, `tern docs PAGE` prints one, and
//! `tern docs search WORD…` finds the sections holding every word; `--json`
//! prints each as JSON. omp reads the book this way from Tern's panes.

use std::process::ExitCode;

use serde::Serialize;
use stencil_docs::{Hit, Page};
use stencil_i18n::{Arg, tr};

/// How many hits `tern docs search` prints unless `--limit` says.
const LIMIT: usize = 20;

/// How many hits an unknown page suggests.
const SUGGESTIONS: usize = 5;

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
struct Args {
	/// The words after `docs`, flags aside.
	words: Vec<String>,
	/// `--json`.
	json:  bool,
	/// `--limit N`.
	limit: usize,
	/// `--help` or `-h`.
	help:  bool,
}

/// Runs `tern docs …` (the process's arguments).
pub fn main() -> ExitCode {
	let args = match parse(std::env::args().skip(2)) {
		Ok(args) => args,
		Err(why) => return usage_error(&why),
	};
	if args.help {
		stencil_trace::outln!(
			"{}",
			tr!("cli.docs.help", usage = Arg::display(&tr!("cli.docs.usage")))
		);
		return ExitCode::SUCCESS;
	}
	match args.words.split_first() {
		None => list(args.json),
		Some((verb, query)) if verb == "search" => {
			if query.is_empty() {
				return usage_error(&tr!("cli.docs.search_needs_words"));
			}
			search(&query.join(" "), args.limit, args.json)
		},
		Some(_) => show(&args.words.join(" "), args.json),
	}
}

/// The arguments after `docs`.
fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
	let mut parsed = Args { words: Vec::new(), json: false, limit: LIMIT, help: false };
	let mut args = args.into_iter();
	while let Some(arg) = args.next() {
		match arg.as_str() {
			"--json" => parsed.json = true,
			"--help" | "-h" => parsed.help = true,
			"--limit" => {
				let value = args
					.next()
					.ok_or_else(|| tr!("cli.docs.needs_a_value", flag = Arg::display(&arg)))?;
				parsed.limit = limit(&value)?;
			},
			_ if arg.starts_with("--limit=") => parsed.limit = limit(&arg["--limit=".len()..])?,
			_ if arg.starts_with('-') && arg.len() > 1 => {
				return Err(tr!("cli.docs.unknown_flag", flag = Arg::display(&arg)));
			},
			_ => parsed.words.push(arg),
		}
	}
	Ok(parsed)
}

/// `--limit`'s `value`: a count of at least 1.
fn limit(value: &str) -> Result<usize, String> {
	value
		.parse()
		.ok()
		.filter(|n| *n > 0)
		.ok_or_else(|| tr!("cli.docs.not_a_count", value = Arg::display(&value)))
}

/// Says why the command line is wrong, then the usage; exit code 2.
fn usage_error(why: &str) -> ExitCode {
	stencil_trace::errln!(
		"{}",
		tr!(
			"cli.docs.usage_error",
			why = Arg::display(&why),
			usage = Arg::display(&tr!("cli.docs.usage")),
		)
	);
	ExitCode::from(2)
}

/// A page as `--json` lists it.
#[derive(Serialize)]
struct Listed {
	/// Its path (`guide/remote`).
	path:  &'static str,
	/// Its title.
	title: &'static str,
	/// Its part of the book.
	part:  &'static str,
}

impl From<&'static Page> for Listed {
	fn from(page: &'static Page) -> Self {
		Self { path: page.path, title: page.title, part: page.part }
	}
}

/// A hit as `--json` prints it.
#[derive(Serialize)]
struct Found<'a> {
	/// Its page's path.
	path:    &'static str,
	/// Its page's title.
	title:   &'static str,
	/// Its line in the page, from 1.
	line:    usize,
	/// Its section's heading.
	heading: Option<&'static str>,
	/// The line, cut.
	excerpt: &'a str,
}

impl<'a> From<&'a Hit> for Found<'a> {
	fn from(hit: &'a Hit) -> Self {
		Self {
			path:    hit.page.path,
			title:   hit.page.title,
			line:    hit.line,
			heading: hit.heading,
			excerpt: &hit.excerpt,
		}
	}
}

/// Prints `value` as JSON.
fn print_json(value: &impl Serialize) {
	match serde_json::to_string_pretty(value) {
		Ok(json) => stencil_trace::outln!("{json}"),
		Err(error) => tracing::error!("tern docs: {error}"),
	}
}

/// `tern docs`: every page's path and title, under its part.
fn list(json: bool) -> ExitCode {
	let pages = stencil_docs::pages();
	if json {
		print_json(&pages.iter().map(Listed::from).collect::<Vec<_>>());
		return ExitCode::SUCCESS;
	}
	let width = pages.iter().map(|page| page.path.len()).max().unwrap_or(0);
	let mut part = None;
	for page in pages {
		if part != Some(page.part) {
			if part.is_some() {
				stencil_trace::outln!();
			}
			if !page.part.is_empty() {
				stencil_trace::outln!("{}", page.part);
			}
			part = Some(page.part);
		}
		stencil_trace::outln!("  {:width$}  {}", page.path, page.title);
	}
	ExitCode::SUCCESS
}

/// `tern docs PAGE`: the page's Markdown; an unknown page suggests the
/// nearest and exits 2.
fn show(name: &str, json: bool) -> ExitCode {
	if let Some(page) = stencil_docs::page(name) {
		if json {
			/// A page as `--json` prints it.
			#[derive(Serialize)]
			struct Shown {
				/// Its path, title and part.
				#[serde(flatten)]
				page: Listed,
				/// Its Markdown.
				text: &'static str,
			}
			print_json(&Shown { page: Listed::from(page), text: page.text });
		} else {
			stencil_trace::outln!("{}", page.text.trim_end());
		}
		return ExitCode::SUCCESS;
	}
	stencil_trace::errln!("{}", tr!("cli.docs.no_page", name = Arg::display(&name)));
	let suggestions = suggest(name);
	if !suggestions.is_empty() {
		stencil_trace::errln!("{}", tr!("cli.docs.did_you_mean"));
		for line in &suggestions {
			stencil_trace::errln!("  {line}");
		}
	}
	stencil_trace::errln!("{}", tr!("cli.docs.list_hint"));
	ExitCode::from(2)
}

/// The pages nearest `name`, a line each: those whose path or title holds
/// every word of it (`guide/remot` is `guide remot`), else the search's hits
/// for them (a page each), else the pages whose path or title holds the most
/// of them.
fn suggest(name: &str) -> Vec<String> {
	let name = name.strip_suffix(".md").unwrap_or(name);
	let words: Vec<String> = name
		.split(|c: char| !c.is_alphanumeric())
		.filter(|word| word.len() > 1)
		.map(str::to_lowercase)
		.collect();
	let pages = stencil_docs::pages();
	let named = |page: &Page| {
		let (path, title) = (page.path.to_lowercase(), page.title.to_lowercase());
		words
			.iter()
			.filter(|word| path.contains(word.as_str()) || title.contains(word.as_str()))
			.count()
	};
	let listed = |page: &Page| format!("{}  {}", page.path, page.title);
	let mut by_name: Vec<(usize, &Page)> = pages
		.iter()
		.map(|page| (named(page), page))
		.filter(|(n, _)| *n > 0)
		.collect();
	if by_name.iter().any(|(n, _)| *n == words.len()) {
		by_name.retain(|(n, _)| *n == words.len());
		return by_name
			.into_iter()
			.take(SUGGESTIONS)
			.map(|(_, page)| listed(page))
			.collect();
	}
	let mut hits = stencil_docs::search(&words.join(" "), SUGGESTIONS * 4);
	let mut seen: Vec<&str> = Vec::new();
	hits.retain(|hit| {
		let new = !seen.contains(&hit.page.path);
		seen.push(hit.page.path);
		new
	});
	if !hits.is_empty() {
		return hits.iter().take(SUGGESTIONS).map(Hit::to_string).collect();
	}
	// Stable: equally near pages keep the book's order.
	by_name.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
	by_name
		.into_iter()
		.take(SUGGESTIONS)
		.map(|(_, page)| listed(page))
		.collect()
}

/// `tern docs search QUERY`: at most `limit` hits, a line each.
fn search(query: &str, limit: usize, json: bool) -> ExitCode {
	let hits = stencil_docs::search(query, limit);
	if json {
		print_json(&hits.iter().map(Found::from).collect::<Vec<_>>());
	} else if hits.is_empty() {
		stencil_trace::errln!("{}", tr!("cli.docs.nothing_matches", query = Arg::display(&query)));
	} else {
		for hit in &hits {
			stencil_trace::outln!("{hit}");
		}
	}
	ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parsed(line: &str) -> Result<Args, String> {
		parse(line.split_whitespace().map(str::to_owned))
	}

	#[test]
	fn flags_go_anywhere_and_unknown_ones_are_errors() {
		let args = parsed("search --json remote --limit 3 update").expect("parses");
		assert_eq!(args, Args {
			words: vec!["search".into(), "remote".into(), "update".into()],
			json:  true,
			limit: 3,
			help:  false,
		});
		assert_eq!(parsed("search x --limit=7").map(|args| args.limit), Ok(7));
		assert!(parsed("search x --limit 0").is_err());
		assert!(parsed("search x --limit").is_err());
		assert!(parsed("--frobnicate").is_err());
	}

	#[test]
	fn an_unknown_page_suggests_the_nearest() {
		let suggestions = suggest("guide/remot");
		assert!(
			suggestions
				.first()
				.is_some_and(|line| line.starts_with("guide/remote ")),
			"{suggestions:?}"
		);
		assert!(!suggest("unattended boot").is_empty());
	}
}
