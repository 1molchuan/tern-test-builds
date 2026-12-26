//! What agents answer their own `/context` and `/usage` with, read from the
//! text: Claude's Markdown table and Copilot's grid with a legend.

/// How an agent's context window is spent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Breakdown {
	/// The model, as the agent named it.
	pub model:  Option<String>,
	/// Tokens in the window.
	pub used:   u64,
	/// The window.
	pub size:   u64,
	/// What fills it, in the agent's order.
	pub parts:  Vec<Part>,
	/// What is left before the reserve.
	pub free:   Option<Part>,
	/// What the agent keeps clear.
	pub buffer: Option<Part>,
}

/// One category of a [`Breakdown`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
	/// The agent's name for it.
	pub name:   String,
	/// Its tokens.
	pub tokens: u64,
}

impl Breakdown {
	/// From the text of a `/context` answer; `None` without a total and at
	/// least one category.
	pub fn parse(text: &str) -> Option<Self> {
		let mut out = Self::default();
		let mut table = false;
		for line in text.lines() {
			let line = line.trim();
			if let Some(cells) = line.strip_circumfix('|', '|') {
				let mut cells = cells.split('|').map(str::trim);
				let (Some(name), Some(count)) = (cells.next(), cells.next()) else {
					continue;
				};
				if name == "Category" {
					table = true;
				} else if table && let Some(tokens) = count_of(count) {
					out.place(name, tokens);
				}
				continue;
			}
			// The first table is the breakdown; the ones after it list files,
			// skills and tools counted in it (Claude also sends it all twice).
			if table {
				break;
			}
			if let Some(model) = line.strip_prefix("**Model:**") {
				out.model = Some(model.trim().to_owned());
			} else if let Some(total) = line.strip_prefix("**Tokens:**") {
				out.total(total);
			} else if let Some(legend) = line.strip_suffix("tokens)").or_else(|| {
				line
					.contains(" tokens (")
					.then(|| line.split(" tokens (").next())
					.flatten()
			}) {
				// `<grid>   <model> · 14k/100k`
				if let Some((head, total)) = legend.rsplit_once(" · ") {
					out.total(total);
					out.model = head.split_whitespace().last().map(str::to_owned);
				}
			} else if out.size > 0
				&& let Some((name, tokens)) = legend_row(line)
			{
				out.place(name, tokens);
			}
		}
		(out.size > 0 && !out.parts.is_empty()).then_some(out)
	}

	/// How many tokens the agent keeps free by compacting: only a reserve it
	/// calls an auto-compact buffer says so.
	pub fn reserve(&self) -> Option<u64> {
		let buffer = self.buffer.as_ref()?;
		let compacts = buffer.name.to_lowercase().contains("compact");
		compacts.then_some(buffer.tokens)
	}

	/// `used / size (…)`.
	fn total(&mut self, text: &str) {
		let text = text.split('(').next().unwrap_or(text);
		if let Some((used, size)) = text.split_once('/')
			&& let (Some(used), Some(size)) = (count_of(used), count_of(size))
		{
			(self.used, self.size) = (used, size);
		}
	}

	/// Files category `name` where it belongs. Deferred tools are listed but
	/// not in the window, so they would overfill it.
	fn place(&mut self, name: &str, tokens: u64) {
		let part = Part { name: name.to_owned(), tokens };
		let lower = name.to_lowercase();
		if lower.contains("(deferred)") {
			return;
		}
		if lower == "free space" {
			self.free = Some(part);
		} else if lower.ends_with("buffer") {
			self.buffer = Some(part);
		} else if tokens > 0 {
			self.parts.push(part);
		}
	}
}

/// `<grid>   ○ System Prompt     5.1k   (5%)`: the name after the legend's
/// mark and its tokens.
fn legend_row(line: &str) -> Option<(&str, u64)> {
	let (rest, share) = line.strip_suffix(')')?.rsplit_once('(')?;
	if !share.ends_with('%') {
		return None;
	}
	let (rest, count) = rest.trim_end().rsplit_once(char::is_whitespace)?;
	let tokens = count_of(count)?;
	let mark = rest
		.char_indices()
		.rev()
		.find(|(_, c)| !(c.is_alphanumeric() || c.is_whitespace() || "-/&()_.".contains(*c)))?;
	let name = rest[mark.0 + mark.1.len_utf8()..].trim();
	(!name.is_empty()).then_some((name, tokens))
}

/// `28`, `15.5k`, `1.2M`, `~80`, `1,204`.
fn count_of(text: &str) -> Option<u64> {
	let text = text.trim().trim_start_matches(['~', '<']).replace(',', "");
	let (number, unit) = match text.chars().last()? {
		'k' | 'K' => (&text[..text.len() - 1], 1e3),
		'm' | 'M' => (&text[..text.len() - 1], 1e6),
		_ => (text.as_str(), 1.0),
	};
	let value: f64 = number.trim().parse().ok()?;
	(value >= 0.0).then_some((value * unit).round() as u64)
}

/// The `name: value` lines of a `/usage` answer.
pub fn facts(text: &str) -> Vec<(String, String)> {
	text
		.lines()
		.filter_map(|line| {
			let (name, value) = line.trim().split_once(": ")?;
			let (name, value) = (name.trim(), value.trim());
			(!name.is_empty() && !value.is_empty()).then(|| (name.to_owned(), value.to_owned()))
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	/// As Claude's adapter 0.118.1 answers, twice in a row.
	const CLAUDE: &str = "## Context Usage\n\n**Model:** claude-haiku-5-5  \n**Tokens:** 15.5k / \
	                      800k (2%)\n\n### Estimated usage by category\n\n| Category | Tokens | \
	                      Percentage |\n|----------|--------|------------|\n| System prompt | 3.2k \
	                      | 0.4% |\n| System tools | 10.1k | 1.3% |\n| System tools (deferred) | \
	                      14.9k | 1.9% |\n| Memory files | 28 | 0.0% |\n| Skills | 2.1k | 0.3% \
	                      |\n| Free space | 751.5k | 93.9% |\n| Autocompact buffer | 33k | 4.1% \
	                      |\n\n### Skills\n\n| Skill | Source | Tokens \
	                      |\n|-------|--------|--------|\n| dataviz | Built-in | ~480 |\n";
	/// As Copilot 1.0.129 answers.
	const COPILOT: &str =
		"Context Usage\n\n○ ○ ○ ○ ◌ ◌ ◌ ◌ ◌ ◌   mock-model · 14k/100k tokens (14%)\n◉ · · · · · · · \
		 · ·   ○ System Prompt           5.1k   (5%)\n· · · · · · · · · ·   ◌ System Tools            \
		 8.6k   (9%)\n· · · · · · · · · ·   ● MCP Tools                  0   (0%)\n· · · · · · · · \
		 · ·   ◉ Messages                 160  (<1%)\n· · · · · · · · · ·   · Free Space             \
		 81.1k  (81%)\n· · · · · · ◎ ◎ ◎ ◎   ◎ Buffer                  5.0k   (5%)";

	fn names(b: &Breakdown) -> Vec<(&str, u64)> {
		b.parts
			.iter()
			.map(|p| (p.name.as_str(), p.tokens))
			.collect()
	}

	#[test]
	fn claudes_table_adds_up_to_its_window_and_says_where_it_compacts() {
		let read = Breakdown::parse(&format!("{CLAUDE}{CLAUDE}")).expect("a breakdown");
		assert_eq!((read.used, read.size), (15_500, 800_000));
		assert_eq!(names(&read), [
			("System prompt", 3200),
			("System tools", 10_100),
			("Memory files", 28),
			("Skills", 2100),
		]);
		assert_eq!(read.reserve(), Some(33_000));
	}

	#[test]
	fn copilots_legend_reads_past_its_grid() {
		let read = Breakdown::parse(COPILOT).expect("a breakdown");
		assert_eq!(read.model.as_deref(), Some("mock-model"));
		assert_eq!((read.used, read.size), (14_000, 100_000));
		assert_eq!(names(&read), [
			("System Prompt", 5100),
			("System Tools", 8600),
			("Messages", 160)
		]);
		assert_eq!(read.free.as_ref().map(|p| p.tokens), Some(81_100));
		assert_eq!(read.reserve(), None, "a plain buffer names no compaction");
	}

	#[test]
	fn other_text_is_no_breakdown() {
		assert_eq!(Breakdown::parse("No context yet.\n\n| a | b |\n|---|---|\n| c | 3 |"), None);
	}
}
