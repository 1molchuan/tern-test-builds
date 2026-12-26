//! `web_search` (Claude `WebSearch`, Codex `webSearch` with its
//! `search` / `openPage` / `findInPage` actions, Antigravity `search_web`,
//! `OpenCode` `websearch`, Vibe `web_search`).

use jiff::Timestamp;
use serde_json::Value;
use tern_sdk::ui::{self, Node, Span};

use super::{Card, Cx, input, input_value, note_text, plain_title, reported, texts, tool_response};
use crate::{
	model::{Tool, ToolStatus},
	msg::Msg,
};

/// The lines of a page's excerpt (omp's `COLLAPSED_LINES`).
const EXCERPT_LINES: usize = 3;

/// One cited source.
#[derive(Default)]
struct Source {
	/// Its title.
	title:     String,
	/// Its URL.
	url:       String,
	/// When it was published, in wall-clock ms.
	published: Option<i64>,
	/// The first lines of its text.
	excerpt:   Option<String>,
}

/// omp's web search (`web-search.ts`): `Web search` · the query, inline
/// while it runs; settled, `N sources` with the answer as Markdown (key
/// `answer`) and an `omp.tool.sources` grid of `omp.tool.source` rows (domain
/// mark, linked title, muted domain and age, and once unfolded an excerpt
/// where there is no answer). Codex's `openPage` reads like omp's URL
/// read (`Read` · the URL) and `findInPage` like its grep (`Grep` · the pattern
/// `in <url>`); Codex reports no results, so its calls stay inline heads.
pub(super) fn web_search(tool: &Tool, cx: &Cx<'_>) -> Card {
	let action = input_value(tool, "action");
	let field = |key: &str| {
		action
			.and_then(|a| a.get(key))
			.and_then(Value::as_str)
			.filter(|s| !s.is_empty())
	};
	match field("type") {
		Some("openPage") => {
			let mut card = Card::new(stencil_i18n::tr!("view_tools_web.read").into_owned(), "text");
			card.target = field("url")
				.map(str::to_owned)
				.or_else(|| plain_title(tool));
			card.href = field("url").map(str::to_owned);
			card.inline = true;
			return card;
		},
		Some("findInPage") => {
			let mut card = Card::new(stencil_i18n::tr!("view_tools_web.grep").into_owned(), "pattern");
			card.target = field("pattern")
				.map(str::to_owned)
				.or_else(|| plain_title(tool));
			if let Some(url) = field("url") {
				card.meta.push(format!("in {url}").into());
				card.href = Some(url.to_owned());
			}
			card.inline = true;
			return card;
		},
		_ => {},
	}
	let response = tool_response(tool);
	let mut card = Card::new(stencil_i18n::tr!("view_tools_web.web_search"), "query");
	card.target = input(tool, "query")
		.or_else(|| field("query"))
		.map(str::to_owned)
		.or_else(|| {
			action
				.and_then(|a| a.get("queries"))
				.and_then(Value::as_array)
				.map(|q| {
					q.iter()
						.filter_map(Value::as_str)
						.collect::<Vec<_>>()
						.join(", ")
				})
				.filter(|q| !q.is_empty())
		})
		.or_else(|| {
			response
				.and_then(|r| r.get("query"))
				.and_then(Value::as_str)
				.map(str::to_owned)
		})
		.or_else(|| {
			plain_title(tool).map(|t| {
				t.strip_prefix("Web search: ")
					.or_else(|| t.strip_prefix("Search "))
					.map_or_else(|| t.clone(), |q| q.trim_matches('"').to_owned())
			})
		})
		.filter(|q| q != "Web search");
	if let Some(domains) = input_value(tool, "allowed_domains")
		.and_then(Value::as_array)
		.map(|d| d.iter().filter_map(Value::as_str).collect::<Vec<_>>())
		.filter(|d| !d.is_empty())
	{
		card.meta.push(format!("in {}", domains.join(", ")).into());
	}
	if tool.status != ToolStatus::Done {
		card.inline = true;
		return card;
	}
	let (answer, sources) = match response
		.and_then(|r| r.get("results"))
		.and_then(Value::as_array)
	{
		Some(results) => structured(results),
		None => vibe_result(tool).unwrap_or_else(|| (None, content_sources(tool))),
	};
	let provider = reported(tool, "provider")
		.and_then(Value::as_str)
		.filter(|p| !p.is_empty());
	if answer.is_none() && sources.is_empty() && provider.is_none() {
		card.inline = true;
		return card;
	}
	let count = stencil_i18n::tr!("counts.sources", count = sources.len());
	card.meta.push(match provider {
		Some(id) => format!("{} · {count}", provider_name(id)).into(),
		None => count.into(),
	});
	if sources.is_empty() {
		card.tone = Some("warning");
	}
	let answered = answer.is_some();
	if let Some(answer) = answer {
		card.body.push(ui::md(answer).key("answer").into());
	}
	card.body.push(if sources.is_empty() {
		note_text(stencil_i18n::tr!("view_tools_web.no_sources_returned"))
	} else {
		ui::col()
			.key("sources")
			.role("omp.tool.sources")
			.children(
				sources
					.iter()
					.enumerate()
					.map(|(i, s)| source_row(i, s, !answered, cx.now)),
			)
			.into()
	});
	card
}

/// Claude's `WebSearchOutput.results`: hit blocks (`{content: [{title,
/// url}]}`) are the sources, string entries the answer.
fn structured(results: &[Value]) -> (Option<String>, Vec<Source>) {
	let mut answer = Vec::new();
	let mut sources = Vec::new();
	for entry in results {
		match entry {
			Value::String(text) if !text.trim().is_empty() => answer.push(text.trim()),
			Value::Object(_) => {
				let hits = entry.get("content").and_then(Value::as_array);
				for hit in hits.into_iter().flatten() {
					let Some(url) = hit.get("url").and_then(Value::as_str) else {
						continue;
					};
					let title = hit.get("title").and_then(Value::as_str).unwrap_or("");
					sources.push(Source {
						title: title.to_owned(),
						url: url.to_owned(),
						..Source::default()
					});
				}
			},
			_ => {},
		}
	}
	let answer = (!answer.is_empty()).then(|| answer.join("\n\n"));
	(answer, sources)
}

/// Vibe's `rawOutput {answer, sources: [{title, url}]}`.
fn vibe_result(tool: &Tool) -> Option<(Option<String>, Vec<Source>)> {
	let output = tool.raw_output.as_ref()?;
	let sources = output.get("sources")?.as_array()?;
	let answer = output
		.get("answer")
		.and_then(Value::as_str)
		.filter(|a| !a.trim().is_empty())
		.map(str::to_owned);
	let text = |s: &Value, key: &str| s.get(key).and_then(Value::as_str).map(str::to_owned);
	let sources = sources
		.iter()
		.filter_map(|s| {
			let title = text(s, "title").unwrap_or_default();
			Some(Source { title, url: text(s, "url")?, ..Source::default() })
		})
		.collect();
	Some((answer, sources))
}

/// A search provider's id as it writes its name.
fn provider_name(id: &str) -> String {
	match id {
		"openai" => "OpenAI".to_owned(),
		"tinyfish" => "TinyFish".to_owned(),
		_ => {
			let mut chars = id.chars();
			chars
				.next()
				.map_or_default(|c| c.to_uppercase().chain(chars).collect())
		},
	}
}

/// `OpenCode`'s hits: `## [Title](url)`, a `Published: <time>` line where it
/// is known, a blank line and the page's text, which may hold headings and
/// links of its own.
fn headed_sources(text: &str) -> Vec<Source> {
	let mut sources: Vec<(Source, Vec<&str>)> = Vec::new();
	let mut lines = text.lines().peekable();
	while let Some(line) = lines.next() {
		if let Some(rest) = line.strip_prefix("## [").and_then(|r| r.strip_suffix(')'))
			&& let Some((title, url)) = rest.rsplit_once("](")
			&& url.starts_with("http")
			// Not a linked heading in a page's text with a paragraph right under it.
			&& lines
				.peek()
				.is_none_or(|next| next.is_empty() || next.starts_with("Published: "))
		{
			let published = lines
				.next_if(|next| next.starts_with("Published: "))
				.and_then(|next| next["Published: ".len()..].trim().parse::<Timestamp>().ok())
				.map(Timestamp::as_millisecond);
			let source =
				Source { title: title.to_owned(), url: url.to_owned(), published, excerpt: None };
			sources.push((source, Vec::new()));
		} else if let Some((source, excerpt)) = sources.last_mut()
			&& excerpt.len() < EXCERPT_LINES
			&& let Some(line) = excerpt_line(line)
			&& line != source.title
		{
			excerpt.push(line);
		}
	}
	sources
		.into_iter()
		.map(|(mut source, excerpt)| {
			source.excerpt = (!excerpt.is_empty()).then(|| excerpt.join("\n"));
			source
		})
		.collect()
}

/// A line of a page without its Markdown marks; `None` when it says nothing.
fn excerpt_line(line: &str) -> Option<&str> {
	let line = line.trim().trim_start_matches(['#', '>', '-', '*', ' ']);
	line.contains(char::is_alphanumeric).then_some(line)
}

/// Sources from the result's text: `OpenCode`'s ([`headed_sources`]), else
/// the adapter's `Title (url)` lines.
fn content_sources(tool: &Tool) -> Vec<Source> {
	let headed: Vec<Source> = texts(tool).flat_map(headed_sources).collect();
	if !headed.is_empty() {
		return headed;
	}
	texts(tool)
		.flat_map(str::lines)
		.filter_map(|line| {
			let line = line.trim();
			let open = line.rfind(" (")?;
			let url = line[open + 2..].strip_suffix(')')?;
			(url.starts_with("http://") || url.starts_with("https://")).then(|| Source {
				title: line[..open].trim().to_owned(),
				url: url.to_owned(),
				..Source::default()
			})
		})
		.collect()
}

/// omp's `sourceRow`: the domain's initial as a badge, the linked title, the
/// muted domain and how old the page is at `now` (role `omp.tool.source`, key
/// `<i>:<url>`), its excerpt under them when `excerpt` (an answer already says
/// it).
fn source_row(index: usize, source: &Source, excerpt: bool, now: u64) -> Node<Msg> {
	let domain = domain(&source.url);
	let initial = domain
		.trim_start_matches("www.")
		.chars()
		.next()
		.map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect());
	let title = if source.title.trim().is_empty() {
		source.url.as_str()
	} else {
		source.title.as_str()
	};
	let mut row = ui::row()
		.key(format!("{index}:{}", source.url))
		.gap("sm")
		.align("baseline")
		.role("omp.tool.source")
		.href(source.url.as_str())
		.child(ui::badge(initial).key("mark").title(domain))
		.child(
			ui::text(Span::new(title).style("link").href(source.url.as_str()))
				.key("title")
				.lines(2_u32)
				.truncate("end"),
		);
	let age = source.published.and_then(|at| age(at, now));
	let meta: Vec<&str> = [Some(domain).filter(|d| !d.is_empty()), age.as_deref()]
		.into_iter()
		.flatten()
		.collect();
	if !meta.is_empty() {
		row = row.child(
			ui::text(Span::new(meta.join(" · ")).style("muted"))
				.key("meta")
				.lines(1_u32),
		);
	}
	if let Some(text) = source.excerpt.as_deref().filter(|_| excerpt) {
		row = row.child(
			ui::text(Span::new(text).style("muted"))
				.key("excerpt")
				.role("omp.tool.excerpt")
				.wrap("word")
				.lines(EXCERPT_LINES as u32),
		);
	}
	row.into()
}

/// omp's `formatAge` of a page published `at` (`3h`, `5d`, `2w`, `3mo`, `1y`);
/// `None` for the future.
fn age(at: i64, now: u64) -> Option<String> {
	const HOUR: i64 = 3_600_000;
	const DAY: i64 = 24 * HOUR;
	let ms = i64::try_from(now)
		.ok()?
		.checked_sub(at)
		.filter(|&ms| ms >= 0)?;
	Some(match ms / DAY {
		0 => format!("{}h", (ms / HOUR).max(1)),
		days @ 1..7 => format!("{days}d"),
		days @ 7..30 => format!("{}w", days / 7),
		days @ 30..365 => format!("{}mo", days / 30),
		days => format!("{}y", days / 365),
	})
}

/// The host of `url`, without `www.`.
fn domain(url: &str) -> &str {
	let rest = url.split_once("://").map_or(url, |(_, r)| r);
	let host = rest.split(['/', '?', '#']).next().unwrap_or("");
	host.strip_prefix("www.").unwrap_or(host)
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};

	use super::super::testkit::{all, apply, live, render, tool};

	/// One rendered search: its updates and what the node shows.
	struct Case {
		name:    &'static str,
		updates: Vec<Value>,
		key:     &'static str,
		title:   &'static str,
		target:  &'static str,
		meta:    Option<Value>,
		frame:   &'static str,
		href:    Option<&'static str>,
		sources: usize,
		answer:  bool,
	}

	#[test]
	fn web_searches_render_like_omp() {
		let call = json!({"_meta":{"claudeCode":{"toolName":"WebSearch"}},"toolCallId":"toolu_08W","sessionUpdate":"tool_call","name":"WebSearch",
			"rawInput":{"query":"acp tool call terminal_output"},"status":"pending",
			"title":"Search \"acp tool call terminal_output\"","kind":"fetch","content":[]});
		let result = json!({"_meta":{"claudeCode":{"toolName":"WebSearch"}},"toolCallId":"toolu_08W","sessionUpdate":"tool_call_update","status":"completed",
			"rawOutput":"Web search results for query: …",
			"content":[{"type":"content","content":{"type":"text","text":"Tool calls (https://agentclientprotocol.com/protocol/tool-calls)"}}]});
		let hook = json!({"_meta":{"claudeCode":{"toolName":"WebSearch","toolResponse":{"query":"acp tool call terminal_output",
			"results":[{"tool_use_id":"srvtoolu_1","content":[{"title":"Tool calls","url":"https://agentclientprotocol.com/protocol/tool-calls"},
				{"title":"Terminals","url":"https://www.agentclientprotocol.com/protocol/terminals"}]},"Terminal output streams in _meta."],
			"durationSeconds":2.1}}},"toolCallId":"toolu_08W","sessionUpdate":"tool_call_update"});
		let codex = json!({"sessionUpdate":"tool_call","toolCallId":"item_0006","kind":"search","title":"Web search: codex acp tool_call","status":"in_progress",
			"rawInput":{"type":"webSearch","id":"item_0006","query":"codex acp tool_call","action":{"type":"search","query":"codex acp tool_call","queries":["codex acp tool_call"]}}});
		let codex_done =
			json!({"sessionUpdate":"tool_call_update","toolCallId":"item_0006","status":"completed"});
		let cases = [
			Case {
				name:    "claude pending (8.8)",
				updates: vec![call.clone()],
				key:     "toolu_08W",
				title:   "Web search",
				target:  "acp tool call terminal_output",
				meta:    None,
				frame:   "inline",
				href:    None,
				sources: 0,
				answer:  false,
			},
			Case {
				name:    "claude result content (8.8)",
				updates: vec![call.clone(), result.clone()],
				key:     "toolu_08W",
				title:   "Web search",
				target:  "acp tool call terminal_output",
				meta:    Some(json!(["1 source"])),
				frame:   "card",
				href:    None,
				sources: 1,
				answer:  false,
			},
			Case {
				name:    "claude structured hook (8.8 + WebSearchOutput)",
				updates: vec![call, result, hook],
				key:     "toolu_08W",
				title:   "Web search",
				target:  "acp tool call terminal_output",
				meta:    Some(json!(["2 sources"])),
				frame:   "card",
				href:    None,
				sources: 2,
				answer:  true,
			},
			Case {
				name:    "codex search (13.7)",
				updates: vec![codex, codex_done],
				key:     "item_0006",
				title:   "Web search",
				target:  "codex acp tool_call",
				meta:    None,
				frame:   "inline",
				href:    None,
				sources: 0,
				answer:  false,
			},
			Case {
				name:    "codex open page",
				updates: vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_0007","kind":"search","title":"Open page: https://example.com/a","status":"in_progress",
						"rawInput":{"type":"webSearch","id":"item_0007","query":"","action":{"type":"openPage","url":"https://example.com/a"}}}),
				],
				key:     "item_0007",
				title:   "Read",
				target:  "https://example.com/a",
				meta:    None,
				frame:   "inline",
				href:    Some("https://example.com/a"),
				sources: 0,
				answer:  false,
			},
			Case {
				name:    "codex find in page",
				updates: vec![
					json!({"sessionUpdate":"tool_call","toolCallId":"item_0008","kind":"search","title":"Find in page for 'lock' in https://example.com/a","status":"in_progress",
						"rawInput":{"type":"webSearch","id":"item_0008","query":"","action":{"type":"findInPage","url":"https://example.com/a","pattern":"lock"}}}),
				],
				key:     "item_0008",
				title:   "Grep",
				target:  "lock",
				meta:    Some(json!(["in https://example.com/a"])),
				frame:   "inline",
				href:    Some("https://example.com/a"),
				sources: 0,
				answer:  false,
			},
		];
		for case in cases {
			let mut t = live();
			apply(&mut t, &case.updates);
			let nodes = render(&t);
			let n = tool(&nodes, case.key);
			let name = case.name;
			let p = n.props();
			assert_eq!(p["role"], "omp.tool.web_search", "{name}");
			assert_eq!(p["title"], case.title, "{name}");
			assert_eq!(p["target"], case.target, "{name}");
			assert_eq!(p.get("meta"), case.meta.as_ref(), "{name}");
			assert_eq!(p["frame"], case.frame, "{name}");
			assert_eq!(p.get("href").and_then(Value::as_str), case.href, "{name}");
			let rows: Vec<_> = all(n, "row")
				.into_iter()
				.filter(|r| r.props()["role"] == "omp.tool.source")
				.collect();
			assert_eq!(rows.len(), case.sources, "{name}: sources");
			if let Some(row) = rows.first() {
				assert_eq!(row.props()["href"], "https://agentclientprotocol.com/protocol/tool-calls");
				let badge = all(row, "badge");
				assert_eq!(badge[0].props()["text"], "A", "{name}");
			}
			let answer = all(n, "md")
				.into_iter()
				.any(|m| m.props()["key"] == "answer");
			assert_eq!(answer, case.answer, "{name}: answer");
		}
	}
}
