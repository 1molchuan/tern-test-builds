//! Literal defaults from a Powerlevel10k configuration. This is a reader for a
//! small declaration syntax, not a shell: no evaluation, sourcing or expansion.

use std::collections::BTreeMap;

use crate::Layout;

/// Literal layout and style defaults the native prompt can use without zsh.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
	/// Missing sides use Tern's defaults. An explicitly empty side stays empty.
	pub layout:      Option<Layout>,
	/// The format inside `%D{…}`.
	pub time_format: Option<String>,
	foregrounds:     BTreeMap<String, String>,
	backgrounds:     BTreeMap<String, String>,
	icons:           BTreeMap<String, String>,
}

impl Profile {
	/// Reads supported Powerlevel10k declarations, skipping runtime expressions.
	#[must_use]
	pub fn parse(text: &str) -> Self {
		let mut profile = Self::default();
		let mut lines = text.lines();
		while let Some(line) = lines.next() {
			let line = line.trim();
			// The generated file wraps its declarations in an anonymous `() {`.
			// Named functions, on the other hand, contain runtime code.
			if named_function(line) {
				skip_function(line, &mut lines);
				continue;
			}
			let Some((name, value)) = declaration(line) else {
				continue;
			};
			match name {
				"LEFT_PROMPT_ELEMENTS" | "RIGHT_PROMPT_ELEMENTS" => {
					let Some(first) = value.strip_prefix('(') else {
						continue;
					};
					if let Some(elements) = elements(first, &mut lines) {
						let layout = profile.layout.get_or_insert_with(Layout::default_layout);
						if name == "LEFT_PROMPT_ELEMENTS" {
							layout.left = elements;
						} else {
							layout.right = elements;
						}
					}
				},
				"TIME_FORMAT" => {
					if let Some(value) = literal(value) {
						let format = value.strip_circumfix("%D{", '}').unwrap_or(&value);
						if !format.is_empty() && !format.contains(['{', '}']) {
							profile.time_format = Some(format.to_owned());
						}
					}
				},
				_ => {
					if let Some(element) = name.strip_suffix("_VISUAL_IDENTIFIER_EXPANSION") {
						if let Some(icon) = literal(value) {
							profile.icons.insert(element.to_ascii_lowercase(), icon);
						}
					} else if matches!(name.rsplit('_').next(), Some("BACKGROUND" | "FOREGROUND"))
						&& let Some(color) = literal(value)
						&& !color.is_empty()
						&& color
							.bytes()
							.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'#' | b'-' | b'_'))
					{
						let (target, channel) = name.rsplit_once('_').unwrap_or(("", name));
						let colors = if channel == "FOREGROUND" {
							&mut profile.foregrounds
						} else {
							&mut profile.backgrounds
						};
						colors.insert(target.to_ascii_lowercase(), color);
					}
				},
			}
		}
		profile
	}

	/// Text color for a segment's current state, falling back to the segment and
	/// then the whole bar.
	#[must_use]
	pub fn foreground(&self, element: &str, state: &str) -> Option<&str> {
		color(&self.foregrounds, element, state)
	}

	/// Background for a segment's current state, with the same precedence as its
	/// text color.
	#[must_use]
	pub fn background(&self, element: &str, state: &str) -> Option<&str> {
		color(&self.backgrounds, element, state)
	}

	/// Literal visual identifier for a layout element, e.g. `node_version`.
	#[must_use]
	pub fn icon(&self, element: &str) -> Option<&str> {
		self.icons.get(element).map(String::as_str)
	}
}

fn color<'a>(colors: &'a BTreeMap<String, String>, element: &str, state: &str) -> Option<&'a str> {
	colors
		.get(state)
		.or_else(|| colors.get(element))
		.or_else(|| colors.get(""))
		.map(String::as_str)
}

fn named_function(line: &str) -> bool {
	let header = line.split('{').next().unwrap_or_default().trim_end();
	line.starts_with("function ")
		|| header
			.strip_suffix("()")
			.is_some_and(|name| !name.is_empty() && !name.trim_end().contains(['=', ' ', '\t', '#']))
}

fn skip_function<'a>(header: &'a str, lines: &mut std::str::Lines<'a>) {
	let mut depth = 0;
	for line in std::iter::once(header).chain(lines) {
		for token in line.split_whitespace() {
			if token.starts_with('#') {
				break;
			}
			match token {
				"{" | "(){" => depth += 1,
				"}" | "};" if depth <= 1 => return,
				"}" | "};" => depth -= 1,
				_ => {},
			}
		}
	}
}

fn declaration(mut line: &str) -> Option<(&str, &str)> {
	if let Some(rest) = line
		.strip_prefix("typeset")
		.and_then(|s| s.strip_prefix(char::is_whitespace))
	{
		line = rest.trim_start();
		while line.starts_with('-') {
			let (flag, rest) = line.split_once(char::is_whitespace)?;
			if !flag[1..]
				.bytes()
				.all(|b| matches!(b, b'g' | b'a' | b'r' | b'i'))
			{
				return None;
			}
			line = rest.trim_start();
		}
	}
	let (name, value) = line.strip_prefix("POWERLEVEL9K_")?.split_once('=')?;
	(name.len() <= 128
		&& name
			.bytes()
			.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
	.then_some((name, value))
}

fn end(rest: &str) -> bool {
	let rest = rest.strip_prefix(';').unwrap_or(rest).trim_start();
	rest.is_empty() || rest.starts_with('#')
}

fn elements<'a>(first: &'a str, lines: &mut std::str::Lines<'a>) -> Option<Vec<String>> {
	let mut names = Vec::new();
	let mut valid = true;
	for line in std::iter::once(first).chain(lines) {
		let mut rest = line.trim_start();
		while !rest.is_empty() && !rest.starts_with('#') && rest != "\\" {
			if let Some(tail) = rest.strip_prefix(')') {
				return (valid && end(tail)).then_some(names);
			}
			let boundary = rest
				.find(|c: char| c.is_whitespace() || c == ')')
				.unwrap_or(rest.len());
			let (word, tail) = rest.split_at(boundary);
			rest = tail.trim_start();
			let name = unquote(word).unwrap_or(word);
			valid &= name.len() <= 128
				&& names.len() < 512
				&& name
					.bytes()
					.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
			if valid && !matches!(name, "" | "newline" | "prompt_char") {
				names.push(name.to_owned());
			}
		}
	}
	None
}

fn unquote(word: &str) -> Option<&str> {
	let quote = word.chars().next()?;
	matches!(quote, '\'' | '"').then_some(())?;
	word.strip_circumfix(quote, quote)
}

fn literal(value: &str) -> Option<String> {
	let (value, ansi) = match value.strip_prefix("$'") {
		Some(rest) => (rest, true),
		None => (value, false),
	};
	let (body, rest) = if ansi {
		value.split_once('\'')?
	} else if value.starts_with(['\'', '"']) {
		let quote = value.chars().next()?;
		value[1..].split_once(quote)?
	} else {
		value.split_at(value.find([' ', '\t', ';']).unwrap_or(value.len()))
	};
	if !end(rest)
		|| body.len() > 128
		|| body.contains(['$', '`'])
		|| body.chars().any(char::is_control)
	{
		return None;
	}
	if !ansi {
		return (!body.contains(['\\', '\'', '"', '(', ')', '|', '&', '<', '>']))
			.then(|| body.to_owned());
	}
	let mut chars = body.chars();
	let mut result = String::new();
	while let Some(mut c) = chars.next() {
		if c == '\\' {
			let digits = match chars.next()? {
				'u' => 4,
				'U' => 8,
				'x' => 2,
				_ => return None,
			};
			let mut code = 0;
			for _ in 0..digits {
				code = code * 16 + chars.next()?.to_digit(16)?;
			}
			c = char::from_u32(code)?;
			if c.is_control() {
				return None;
			}
		}
		result.push(c);
	}
	Some(result)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn active_elements_in_order() {
		let profile = Profile::parse(
			r#"
			() {
			  typeset -ga POWERLEVEL9K_LEFT_PROMPT_ELEMENTS=(
			    'dir' # vcs
			    # disabled

			    "custom_thing" newline vcs prompt_char)
			  POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS=() # intentionally blank
			}
		"#,
		);
		let layout = profile.layout.unwrap();
		assert_eq!(layout.left, ["dir", "custom_thing", "vcs"]);
		assert!(layout.right.is_empty());
	}

	#[test]
	fn literal_defaults() {
		let profile = Profile::parse(
			r#"
			typeset -g POWERLEVEL9K_BACKGROUND=233
			POWERLEVEL9K_DIR_ANCHOR_FOREGROUND='#aabbcc' # bright
			POWERLEVEL9K_VCS_MODIFIED_FOREGROUND=red
			POWERLEVEL9K_NODE_VERSION_VISUAL_IDENTIFIER_EXPANSION=$'\ued0d'
			POWERLEVEL9K_TIME_FORMAT='%D{%H:%M}'
		"#,
		);
		assert_eq!(profile.background("dir", "dir_anchor"), Some("233"));
		assert_eq!(profile.foreground("dir", "dir_anchor"), Some("#aabbcc"));
		assert_eq!(profile.foreground("vcs", "vcs_modified"), Some("red"));
		assert_eq!(profile.icon("node_version"), Some("\u{ed0d}"));
		assert_eq!(profile.time_format.as_deref(), Some("%H:%M"));
	}

	#[test]
	fn no_runtime_values() {
		let profile = Profile::parse(
			r#"
			function prompt_example() {
			  typeset -g POWERLEVEL9K_BACKGROUND=42
			}
			POWERLEVEL9K_LEFT_PROMPT_ELEMENTS=(dir "${extras[@]}" vcs)
			POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS=(time)
			POWERLEVEL9K_BACKGROUND=$(printf 3)
			POWERLEVEL9K_DIR_VISUAL_IDENTIFIER_EXPANSION='${P9K_CONTENT}'
			POWERLEVEL9K_TIME_FORMAT=`date`
		"#,
		);
		let layout = Layout { right: vec!["time".to_owned()], ..Layout::default_layout() };
		assert_eq!(profile, Profile { layout: Some(layout), ..Profile::default() });
	}
}
