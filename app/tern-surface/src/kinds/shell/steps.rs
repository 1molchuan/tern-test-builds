//! Raw/Pseudo steps of a bash command read by Tern itself, for a `code` node
//! with `pseudo` whose program sends only the command's text.
//!
//! [`read`] parses the text with the workspace's Bash grammar and lowers it to
//! the rows omp's own presentation has: one per command of a list (`and` /
//! `or` indented under the first), a pipeline on one row, `for` / `while` /
//! `if` as a head over its indented body, redirections, `| head` and
//! `| tail` as badges, a heredoc's text under its command. What the lowering
//! does not know (a subshell, `case`, a function, an expansion with an
//! operator) keeps its source text; from the first statement that does not
//! parse on, everything does.
//!
//! A command that reads the same either way has no steps, nor does a single
//! plain command, a text over [`MAX_BYTES`] or one whose steps would hold
//! more than [`MAX_HELD`].

use std::{cell::RefCell, rc::Rc};

use serde_json::{Map, Value};
use stencil_cache::Lru;

/// The longest command read (bytes).
#[cfg(native)]
const MAX_BYTES: usize = 16 * 1024;

/// Heap bytes the memo keeps ([`Steps::held`]).
const MEMO_BYTES: usize = 4 * 1024 * 1024;

/// The most heap bytes one command's steps may hold: a longer list keeps its
/// text, rather than push every other command out of the memo.
const MAX_HELD: usize = MEMO_BYTES / 2;

/// What the memo's own record of a command takes, with or without steps.
const RECORD: usize = 128;

/// A command's two presentations (`ShellVizPresentation`), as the `shell`
/// kind draws them.
pub struct Steps {
	/// Its steps.
	pub pseudo: Map<String, Value>,
	/// Its text, a row per line.
	pub raw:    Map<String, Value>,
}

impl Steps {
	/// About how many heap bytes the presentations take: many times the
	/// command's text, as every segment is a map of its own.
	fn held(&self) -> usize {
		held_map(&self.pseudo) + held_map(&self.raw)
	}
}

/// The heap bytes of `map`: its entries and index, with their spare room.
fn held_map(map: &Map<String, Value>) -> usize {
	let slots = (map.len() + 1).next_power_of_two().max(4);
	slots * (size_of::<(u64, String, Value)>() + 2 * size_of::<usize>())
		+ map
			.iter()
			.map(|(key, value)| held_text(key) + held(value))
			.sum::<usize>()
}

/// The heap bytes `value` points to.
fn held(value: &Value) -> usize {
	match value {
		Value::String(text) => held_text(text),
		Value::Array(values) => {
			values.capacity() * size_of::<Value>() + values.iter().map(held).sum::<usize>()
		},
		Value::Object(map) => held_map(map),
		_ => 0,
	}
}

/// The heap bytes of `text`, in the allocator's 16-byte steps.
const fn held_text(text: &String) -> usize {
	text.capacity().next_multiple_of(16)
}

thread_local! {
	/// The UI thread's read commands by content, those without steps too.
	static MEMO: RefCell<Lru<u64, Option<Rc<Steps>>>> = RefCell::new(Lru::new(MEMO_BYTES));
}

/// The steps of bash command `text`, read once per command; `None` when it
/// gains nothing over its text.
pub fn read(text: &str) -> Option<Rc<Steps>> {
	let key = stencil_hash::hash(text);
	MEMO.with_borrow_mut(|memo| {
		if let Some(known) = memo.get(&key) {
			return known.clone();
		}
		let steps = derive(text)
			.map(|steps| (steps.held(), Rc::new(steps)))
			.filter(|&(held, _)| held <= MAX_HELD);
		let weight = RECORD + steps.as_ref().map_or(0, |&(held, _)| held);
		let steps = steps.map(|(_, steps)| steps);
		memo.insert(key, steps.clone(), weight);
		steps
	})
}

/// No grammar runs on the web: commands keep their text.
#[cfg(not(native))]
const fn derive(_text: &str) -> Option<Steps> {
	None
}

#[cfg(native)]
use lower::derive;

#[cfg(native)]
mod lower {
	use std::{borrow::Cow, ops::Range};

	use serde_json::{Map, Value, json};
	use stencil_ast::Lang;
	use tree_sitter::Node;

	use super::{MAX_BYTES, Steps};

	/// Scopes and lists nested deeper keep their source text.
	const MAX_DEPTH: usize = 24;

	/// Syntax nested deeper is not colored.
	const MAX_NESTING: usize = 128;

	/// A `for` list longer than this shows its first two values and a count.
	const LIST_SHOWN: usize = 3;

	/// A run of a row's text in one style (the presentation's tokens).
	struct Seg<'s> {
		text:  Cow<'s, str>,
		style: &'static str,
		tip:   Option<String>,
	}

	impl<'s> Seg<'s> {
		fn new(text: impl Into<Cow<'s, str>>, style: &'static str) -> Self {
			Self { text: text.into(), style, tip: None }
		}
	}

	type Line<'s> = Vec<Seg<'s>>;

	struct Row<'s> {
		depth: usize,
		role:  &'static str,
		line:  Line<'s>,
	}

	/// A list, its pipelines and redirections in source order. The grammar
	/// nests `a && b 2>&1 | c` as if the pipe took the whole list, so the
	/// steps are read from this order instead: `|` binds tighter than `&&`
	/// and `||`, and a redirection belongs to the command before it.
	#[derive(Clone, Copy)]
	enum Item<'t> {
		Op(&'static str),
		Stage(Node<'t>),
		Redirect(Node<'t>),
		Heredoc(Node<'t>),
		/// An argument written after a heredoc's opener.
		Arg(Node<'t>),
	}

	pub(super) fn derive(text: &str) -> Option<Steps> {
		if text.len() > MAX_BYTES {
			return None;
		}
		let tree = stencil_ast::parse_str(Lang::Bash, text)
			.inspect_err(|error| tracing::debug!(%error, "bash grammar"))
			.ok()??;
		let root = tree.root_node();
		if root.kind() != "program" {
			return None;
		}
		let source = Source(text);
		let nodes = kids(root);
		let mut known = nodes
			.iter()
			.position(|node| node.has_error())
			.unwrap_or(nodes.len());
		// The parser can close a statement early and put what broke it (an
		// open quote) beside it: the whole statement keeps its text.
		while (1..nodes.len()).contains(&known)
			&& nodes[known - 1].is_named()
			&& !source
				.gap(nodes[known - 1].end_byte(), nodes[known].start_byte())
				.contains('\n')
		{
			known -= 1;
		}
		let mut statements = nodes
			.iter()
			.filter(|node| node.is_named() && node.kind() != "comment");
		if known == 0 || (statements.clone().count() == 1 && statements.all(|&node| plain(node))) {
			return None;
		}
		let mut rows = Vec::new();
		source.block(&nodes[..known], 0, &mut rows);
		if let Some(broken) = nodes.get(known) {
			let line = source.painted(&nodes[known..], broken.start_byte()..text.len());
			rows.push(Row { depth: 0, role: "raw", line });
		}
		let shown: Vec<String> = rows
			.iter()
			.map(|row| row.line.iter().map(|seg| &*seg.text).collect())
			.collect();
		if text_lines(text).eq(shown.iter().flat_map(|row| text_lines(row))) {
			return None;
		}
		let raw = lines(source.painted(&nodes, 0..text.len()))
			.into_iter()
			.map(|line| Row { depth: 0, role: "raw", line });
		Some(Steps { pseudo: present("pseudo", rows), raw: present("raw", raw) })
	}

	/// The lines of `text` that say something, without their indentation.
	fn text_lines(text: &str) -> impl Iterator<Item = &str> {
		text.lines().map(str::trim).filter(|line| !line.is_empty())
	}

	fn present<'s>(view: &str, rows: impl IntoIterator<Item = Row<'s>>) -> Map<String, Value> {
		let rows: Vec<Value> = rows
			.into_iter()
			.enumerate()
			.map(|(i, row)| {
				let segments: Vec<Value> = row
					.line
					.into_iter()
					.map(|seg| {
						let mut out = Map::new();
						out.insert("text".into(), Value::String(seg.text.into_owned()));
						if !seg.style.is_empty() {
							out.insert("style".into(), seg.style.into());
						}
						if let Some(tip) = seg.tip {
							out.insert("tip".into(), Value::String(tip));
						}
						Value::Object(out)
					})
					.collect();
				json!({"id": format!("row-{i}"), "depth": row.depth, "role": row.role, "segments": segments})
			})
			.collect();
		Map::from_iter([
			("preferences".to_owned(), json!({ "view": view })),
			("rows".to_owned(), Value::Array(rows)),
		])
	}

	fn kids(node: Node<'_>) -> Vec<Node<'_>> {
		node.children(&mut node.walk()).collect()
	}

	/// Whether `nodes[at]` is a piece of a word the grammar split (`run-$i.log`
	/// as `run-$` and `i.log`): no gap to the node before or after it.
	fn split(nodes: &[Node<'_>], at: usize) -> bool {
		nodes[at.saturating_sub(1)..nodes.len().min(at + 2)]
			.windows(2)
			.any(|pair| pair[0].end_byte() == pair[1].start_byte())
	}

	/// Whether `node` is one command without a pipe or redirection.
	fn plain(node: Node<'_>) -> bool {
		match node.kind() {
			"command" => !kids(node)
				.iter()
				.any(|kid| kid.kind().ends_with("_redirect")),
			"negated_command" => node.named_child(0).is_some_and(plain),
			"variable_assignment"
			| "variable_assignments"
			| "declaration_command"
			| "unset_command"
			| "test_command" => true,
			_ => false,
		}
	}

	/// Appends `seg`, joined to the last one in the same plain style.
	fn push<'s>(line: &mut Line<'s>, seg: Seg<'s>) {
		if seg.text.is_empty() {
			return;
		}
		if let Some(last) = line.last_mut()
			&& last.style == seg.style
			&& last.tip.is_none()
			&& seg.tip.is_none()
			&& !seg.style.contains("badge")
		{
			last.text.to_mut().push_str(&seg.text);
			return;
		}
		line.push(seg);
	}

	/// Splits a painted text at its line breaks.
	fn lines(line: Line<'_>) -> Vec<Line<'_>> {
		let mut out = vec![Vec::new()];
		for seg in line {
			for (i, part) in seg.text.split('\n').enumerate() {
				if i > 0 {
					out.push(Vec::new());
				}
				if let Some(line) = out.last_mut() {
					let part = part.strip_suffix('\r').unwrap_or(part);
					push(line, Seg::new(part.to_owned(), seg.style));
				}
			}
		}
		out
	}

	/// The style of a bare word, by its shape.
	fn shape(text: &str) -> &'static str {
		if text.len() > 1 && text.starts_with('-') {
			"flag"
		} else if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
			"num"
		} else if text.contains('/') || text.starts_with(['~', '.']) {
			"path"
		} else {
			"arg"
		}
	}

	/// Whether the shell reads `text` as itself, quoted or not.
	fn inert(text: &str) -> bool {
		!text.is_empty()
			&& text
				.chars()
				.all(|c| c.is_alphanumeric() || "_-./:=@%+,".contains(c))
	}

	/// The variable `$name` or `${name}` reads; `None` for any other
	/// expansion.
	fn variable(text: &str) -> Option<&str> {
		let name = text.strip_prefix('$')?;
		let name = name.strip_circumfix('{', '}').unwrap_or(name);
		(name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
			&& name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
		.then_some(name)
	}

	/// A command's source text.
	#[derive(Clone, Copy)]
	struct Source<'s>(&'s str);

	impl<'s> Source<'s> {
		fn text(self, node: Node<'_>) -> &'s str {
			&self.0[node.byte_range()]
		}

		/// Lowers sibling statements.
		fn block(self, nodes: &[Node<'_>], depth: usize, rows: &mut Vec<Row<'s>>) {
			// The statement before, when it is one row: a comment ending its
			// line stays on it.
			let mut single = None;
			for (i, &node) in nodes.iter().enumerate() {
				if !node.is_named() {
					continue;
				}
				if node.kind() == "comment" {
					let comment = Seg::new(self.text(node), "comment");
					if single.take() == Some(node.start_position().row)
						&& let Some(row) = rows.last_mut()
					{
						row.line.push(Seg::new("  ", ""));
						row.line.push(comment);
					} else {
						rows.push(Row { depth, role: "stmt", line: vec![comment] });
					}
					continue;
				}
				let background = nodes.get(i + 1).is_some_and(|next| next.kind() == "&");
				let before = rows.len();
				if let Some(steps) = self.steps(node, depth, background) {
					rows.extend(steps);
				} else {
					let mut line = self.painted(&[node], node.byte_range());
					if background {
						line.push(Seg::new(" &", "op"));
					}
					rows.push(Row { depth, role: "raw", line });
				}
				single = (rows.len() == before + 1).then(|| node.end_position().row);
			}
		}

		/// The rows of one statement; `None` keeps its source text.
		fn steps(self, node: Node<'_>, depth: usize, background: bool) -> Option<Vec<Row<'s>>> {
			if depth >= MAX_DEPTH {
				return None;
			}
			let items = flatten(node)?;
			let list = |item: &Item<'_>| matches!(item, Item::Op("&&" | "||"));
			// `a && b &` sends the whole list to the background, no one step.
			if background && items.iter().any(list) {
				return None;
			}
			let mut rows = Vec::new();
			let mut lead = None;
			for part in items.split_inclusive(list) {
				let (step, next) = match part {
					[step @ .., Item::Op("&&")] => (step, Some("and ")),
					[step @ .., Item::Op("||")] => (step, Some("or ")),
					step => (step, None),
				};
				let depth = depth + usize::from(lead.is_some());
				let mut line = Vec::new();
				if let Some(word) = lead {
					line.push(Seg::new(word, "op"));
				}
				lead = next;
				if let &[Item::Stage(stage)] = step
					&& !background
					&& let Some(scope) = self.scope(stage, depth)
				{
					let mut scope = scope.into_iter();
					if let Some(mut head) = scope.next() {
						line.append(&mut head.line);
						rows.push(Row { line, ..head });
					}
					rows.extend(scope);
					continue;
				}
				let mut documents = Vec::new();
				self.pipeline(step, &mut line, &mut documents)?;
				if background {
					line.push(Seg::new(" &", "op"));
				}
				rows.push(Row { depth, role: "stmt", line });
				rows.extend(documents.into_iter().map(|line| Row {
					depth: depth + 1,
					role: "document",
					line,
				}));
			}
			Some(rows)
		}

		/// A `for`, `while` or `if` as its head over its body; `None` for any
		/// other statement and for forms the rows have no words for.
		fn scope(self, node: Node<'_>, depth: usize) -> Option<Vec<Row<'s>>> {
			let nodes = kids(node);
			let mut rows = Vec::new();
			let mut line = Vec::new();
			match node.kind() {
				"for_statement" => {
					let [keyword, name, within, rest @ ..] = &nodes[..] else {
						return None;
					};
					if keyword.kind() != "for" || within.kind() != "in" {
						return None;
					}
					line.push(Seg::new("for ", "kw"));
					line.push(Seg::new(self.text(*name), "var def"));
					line.push(Seg::new(" in ", "kw"));
					let body = rest.iter().position(|kid| kid.kind() == "do_group")?;
					let values: Vec<_> = rest[..body]
						.iter()
						.copied()
						.filter(Node::is_named)
						.collect();
					self.values(&values, &mut line)?;
					line.push(Seg::new(":", "op"));
					rows.push(Row { depth, role: "head", line });
					self.block(&kids(rest[body]), depth + 1, &mut rows);
				},
				"while_statement" => {
					let body = nodes.iter().position(|kid| kid.kind() == "do_group")?;
					let keyword = match nodes.first()?.kind() {
						"while" => "while ",
						"until" => "until ",
						_ => return None,
					};
					line.push(Seg::new(keyword, "kw"));
					self.condition(&nodes[1..body], &mut line)?;
					rows.push(Row { depth, role: "head", line });
					self.block(&kids(nodes[body]), depth + 1, &mut rows);
				},
				"if_statement" => {
					let branches = nodes
						.iter()
						.position(|kid| matches!(kid.kind(), "elif_clause" | "else_clause"))
						.unwrap_or(nodes.len());
					self.branch("if ", "head", &nodes[..branches], depth, &mut rows)?;
					for clause in &nodes[branches..] {
						let parts = kids(*clause);
						match clause.kind() {
							"elif_clause" => self.branch("elif ", "mid", &parts, depth, &mut rows)?,
							"else_clause" => {
								let line = vec![Seg::new("else", "kw"), Seg::new(":", "op")];
								rows.push(Row { depth, role: "mid", line });
								self.block(&parts[1..], depth + 1, &mut rows);
							},
							"fi" => {},
							_ => return None,
						}
					}
				},
				_ => return None,
			}
			Some(rows)
		}

		/// One `if` or `elif` with what it runs.
		fn branch(
			self,
			keyword: &'static str,
			role: &'static str,
			nodes: &[Node<'_>],
			depth: usize,
			rows: &mut Vec<Row<'s>>,
		) -> Option<()> {
			let then = nodes.iter().position(|kid| kid.kind() == "then")?;
			let mut line = vec![Seg::new(keyword, "kw")];
			self.condition(&nodes[1..then], &mut line)?;
			rows.push(Row { depth, role, line });
			self.block(&nodes[then + 1..], depth + 1, rows);
			Some(())
		}

		/// A scope's condition, one statement, on its head's line.
		fn condition(self, nodes: &[Node<'_>], line: &mut Line<'s>) -> Option<()> {
			let mut statements = nodes.iter().filter(|node| node.is_named());
			let (&statement, None) = (statements.next()?, statements.next()) else {
				return None;
			};
			let items = flatten(statement)?;
			let mut documents = Vec::new();
			for part in items.split_inclusive(|item| matches!(item, Item::Op("&&" | "||"))) {
				let (step, next) = match part {
					[step @ .., Item::Op("&&")] => (step, " and "),
					[step @ .., Item::Op("||")] => (step, " or "),
					step => (step, ":"),
				};
				self.pipeline(step, line, &mut documents)?;
				line.push(Seg::new(next, "op"));
			}
			documents.is_empty().then_some(())
		}

		/// A `for` loop's values: a list when each is a literal, else as
		/// written.
		fn values(self, values: &[Node<'_>], line: &mut Line<'s>) -> Option<()> {
			let (first, last) = (values.first()?, values.last()?);
			let literals: Option<Vec<String>> = (0..values.len())
				.map(|i| {
					(!split(values, i))
						.then(|| self.quoted(values[i]))
						.flatten()
				})
				.collect();
			let Some(literals) = literals else {
				line.extend(self.painted(values, first.start_byte()..last.end_byte()));
				return Some(());
			};
			let shown = if literals.len() > LIST_SHOWN {
				2
			} else {
				literals.len()
			};
			line.push(Seg::new("[", "op"));
			for (i, literal) in literals.into_iter().take(shown).enumerate() {
				if i > 0 {
					line.push(Seg::new(", ", "op"));
				}
				line.push(Seg::new(literal, "str"));
			}
			if values.len() > shown {
				let all: Vec<&str> = values.iter().map(|&value| self.text(value)).collect();
				line.push(Seg::new(", ", "op"));
				line.push(Seg {
					text:  format!("+{} more", values.len() - shown).into(),
					style: "chip",
					tip:   Some(all.join("\n")),
				});
			}
			line.push(Seg::new("]", "op"));
			Some(())
		}

		/// One pipeline with its redirections, and the text of its heredocs.
		fn pipeline(
			self,
			items: &[Item<'_>],
			line: &mut Line<'s>,
			documents: &mut Vec<Line<'s>>,
		) -> Option<()> {
			// The pipe before the next stage; the first needs none.
			let mut pipe = Some("");
			for &item in items {
				match item {
					Item::Op(op) => {
						if pipe.replace(op).is_some() {
							return None;
						}
					},
					Item::Stage(stage) => {
						let op = pipe.take()?;
						if op == "|"
							&& let Some(cut) = self.cut(stage)
						{
							line.push(cut);
							continue;
						}
						match op {
							"" => {},
							"|" => line.push(Seg::new(" | ", "op")),
							_ => line.push(Seg::new(" |& ", "op")),
						}
						self.command(stage, line);
					},
					Item::Redirect(redirect) => self.redirect(redirect, line),
					Item::Heredoc(heredoc) => {
						for kid in kids(heredoc) {
							match kid.kind() {
								"heredoc_start" => {
									let opener = &self.0[heredoc.start_byte()..kid.end_byte()];
									line.push(Seg::new(format!(" {opener}"), "redir badge"));
								},
								"heredoc_body" => {
									// The grammar leaves out its first line's
									// indentation.
									let start = self.0[..kid.start_byte()]
										.trim_end_matches([' ', '\t'])
										.len();
									let mut body = lines(self.painted(&[kid], start..kid.end_byte()));
									body.pop_if(|last| last.is_empty());
									documents.append(&mut body);
								},
								_ => {},
							}
						}
					},
					Item::Arg(arg) => {
						push(line, Seg::new(" ", ""));
						self.word(arg, line);
					},
				}
			}
			pipe.is_none().then_some(())
		}

		/// One command; any other statement as written.
		fn command(self, node: Node<'_>, line: &mut Line<'s>) {
			match node.kind() {
				"command" => {
					let nodes = kids(node);
					if self.print(&nodes, line).is_some() {
						return;
					}
					let mut end = None;
					for (i, &kid) in nodes.iter().enumerate() {
						let joined = end.replace(kid.end_byte()) == Some(kid.start_byte());
						if kid.kind().ends_with("_redirect") {
							self.redirect(kid, line);
							continue;
						}
						if !joined && line.last().is_some_and(|seg| !seg.text.ends_with(' ')) {
							push(line, Seg::new(" ", ""));
						}
						if split(&nodes, i)
							|| matches!(kid.kind(), "command_name" | "variable_assignment")
						{
							self.paint(kid, "", 0, line);
						} else {
							self.word(kid, line);
						}
					}
				},
				"negated_command" if node.child_count() == 2 => {
					line.push(Seg::new("! ", "op"));
					if let Some(command) = node.child(1) {
						self.command(command, line);
					}
				},
				"variable_assignment" => {
					if let [name, equals, value] = kids(node)[..]
						&& name.kind() == "variable_name"
						&& equals.kind() == "="
					{
						line.push(Seg::new(self.text(name), "var"));
						line.push(Seg::new(" = ", "op"));
						match self.quoted(value).or_else(|| self.formatted(value)) {
							Some(value) => line.push(Seg::new(value, "str")),
							None => self.paint(value, "", 0, line),
						}
					} else {
						self.paint(node, "", 0, line);
					}
				},
				_ => self.paint(node, "", 0, line),
			}
		}

		/// `echo` of plain text as `print(…)`; `None` for options, for words
		/// the shell would split or match against files, and for any other
		/// command.
		fn print(self, nodes: &[Node<'_>], line: &mut Line<'s>) -> Option<()> {
			let [name, args @ ..] = nodes else {
				return None;
			};
			if self.text(*name) != "echo"
				|| self.text(*args.first()?).starts_with('-')
				|| args
					.windows(2)
					.any(|pair| pair[0].end_byte() == pair[1].start_byte())
			{
				return None;
			}
			let values: Vec<String> = args
				.iter()
				.map(|&arg| {
					self
						.quoted(arg)
						.or_else(|| (arg.kind() == "string").then(|| self.formatted(arg))?)
				})
				.collect::<Option<_>>()?;
			line.push(Seg::new("print(", "fn"));
			for (i, value) in values.into_iter().enumerate() {
				if i > 0 {
					line.push(Seg::new(", ", "op"));
				}
				line.push(Seg::new(value, "str"));
			}
			line.push(Seg::new(")", "op"));
			Some(())
		}

		/// A `head` or `tail` stage that only cuts what it is piped, as its
		/// badge.
		fn cut(self, node: Node<'_>) -> Option<Seg<'s>> {
			if node.kind() != "command" {
				return None;
			}
			let words: Vec<&str> = kids(node).into_iter().map(|kid| self.text(kid)).collect();
			let end = match *words.first()? {
				"head" => "⇡ first",
				"tail" => "⇣ last",
				_ => return None,
			};
			let count = match words[1..] {
				[] => "10",
				["-n", count] => count,
				[count] => count
					.strip_prefix("-n")
					.or_else(|| count.strip_prefix('-'))?,
				_ => return None,
			};
			if count.is_empty() || !count.bytes().all(|b| b.is_ascii_digit()) {
				return None;
			}
			Some(Seg {
				text:  format!(" {end} {count}").into(),
				style: "badge",
				tip:   Some(format!("| {}", self.text(node))),
			})
		}

		/// A redirection as its badge.
		fn redirect(self, node: Node<'_>, line: &mut Line<'s>) {
			const OUT: &str = "redir badge badge-discard-out";
			const ERR: &str = "redir badge badge-discard-err";
			const ALL: &str = "redir badge badge-discard-all";
			let nodes = kids(node);
			let (descriptor, rest) = match &nodes[..] {
				[first, rest @ ..] if first.kind() == "file_descriptor" => (self.text(*first), rest),
				rest => ("", rest),
			};
			let [op, words @ ..] = rest else {
				return;
			};
			let Some(target) = words.first() else {
				line.push(Seg::new(format!(" {}", self.text(node)), "redir badge"));
				return;
			};
			// The pieces of a target the grammar split, then the words after
			// it: arguments of the command.
			let pieces = 1
				+ words
					.windows(2)
					.take_while(|pair| pair[0].end_byte() == pair[1].start_byte())
					.count();
			let op = self.text(*op);
			let to = self.gap(target.start_byte(), words[pieces - 1].end_byte());
			let badge = match (descriptor, op, to) {
				("2", ">&", "1") => {
					if let Some(last) = line.last_mut()
						&& last.style == OUT
					{
						*last = Seg::new(" 🔇 all", ALL);
						None
					} else {
						Some(Seg::new(" +err", "redir badge"))
					}
				},
				("" | "1", ">" | ">>", "/dev/null") => Some(Seg::new(" 🔇 out", OUT)),
				("2", ">" | ">>", "/dev/null") => Some(Seg::new(" 🔇 err", ERR)),
				("", "&>" | "&>>", "/dev/null") => Some(Seg::new(" 🔇 all", ALL)),
				_ => {
					let to = (pieces == 1)
						.then(|| self.formatted(*target))
						.flatten()
						.map_or(Cow::Borrowed(to), Cow::Owned);
					Some(Seg::new(format!(" {descriptor}{op}{to}"), "redir badge"))
				},
			};
			line.extend(badge);
			for (i, &word) in words.iter().enumerate().skip(pieces) {
				if words[i - 1].end_byte() != word.start_byte() {
					push(line, Seg::new(" ", ""));
				}
				if split(words, i) {
					self.paint(word, "", 0, line);
				} else {
					self.word(word, line);
				}
			}
		}

		/// An argument: quotes that change nothing dropped, `"a $b"` as
		/// `f"a {b}"`, anything else as written.
		fn word(self, node: Node<'_>, line: &mut Line<'s>) {
			let literal = matches!(node.kind(), "string" | "raw_string")
				.then(|| self.literal(node))
				.flatten()
				.filter(|text| inert(text));
			if let Some(text) = literal {
				push(line, Seg::new(text, "str"));
			} else if let Some(text) = self.formatted(node) {
				push(line, Seg::new(text, "str"));
			} else {
				self.paint(node, "", 0, line);
			}
		}

		/// The text `node` stands for, whatever the shell's state; `None`
		/// when it expands, escapes or matches anything.
		fn literal(self, node: Node<'_>) -> Option<&'s str> {
			let text = self.text(node);
			match node.kind() {
				"raw_string" => text.strip_circumfix('\'', '\''),
				"string" => {
					let quoted = |kid: &Node<'_>| matches!(kid.kind(), "\"" | "string_content");
					let text = text.strip_circumfix('"', '"')?;
					(kids(node).iter().all(quoted) && !text.contains('\\')).then_some(text)
				},
				"word" | "number" => Some(text).filter(|text| inert(text)),
				_ => None,
			}
		}

		/// A literal in double quotes.
		fn quoted(self, node: Node<'_>) -> Option<String> {
			let text = self.literal(node)?;
			(!text.contains(['"', '\\', '\n'])).then(|| format!("\"{text}\""))
		}

		/// A word whose only expansions are variables as `f"…{name}…"`.
		fn formatted(self, node: Node<'_>) -> Option<String> {
			let mut out = String::from("f\"");
			let mut expands = false;
			match node.kind() {
				"string" => self.format_string(node, &mut out, &mut expands)?,
				"concatenation" => {
					for kid in kids(node) {
						match kid.kind() {
							"string" => self.format_string(kid, &mut out, &mut expands)?,
							"simple_expansion" | "expansion" => {
								push_variable(&mut out, self.text(kid))?;
								expands = true;
							},
							_ => push_literal(&mut out, self.literal(kid)?)?,
						}
					}
				},
				_ => return None,
			}
			out.push('"');
			expands.then_some(out)
		}

		/// Appends the inside of a double-quoted string to an f-string.
		fn format_string(self, node: Node<'_>, out: &mut String, expands: &mut bool) -> Option<()> {
			let (mut at, end) = (node.start_byte() + 1, node.end_byte() - 1);
			for kid in kids(node) {
				match kid.kind() {
					"\"" | "string_content" => {},
					"simple_expansion" | "expansion" => {
						// The grammar can count the space before an expansion to it.
						let text = self.text(kid).trim_start();
						push_literal(out, self.0.get(at..kid.end_byte() - text.len())?)?;
						push_variable(out, text)?;
						*expands = true;
						at = kid.end_byte();
					},
					_ => return None,
				}
			}
			push_literal(out, self.0.get(at..end)?)
		}

		/// The source text of `range` colored by its `nodes`.
		fn painted(self, nodes: &[Node<'_>], range: Range<usize>) -> Line<'s> {
			let mut line = Vec::new();
			let mut at = range.start;
			for &node in nodes {
				push(&mut line, Seg::new(self.gap(at, node.start_byte()), ""));
				self.paint(node, "", 0, &mut line);
				at = node.end_byte();
			}
			push(&mut line, Seg::new(self.gap(at, range.end), ""));
			line
		}

		fn gap(self, from: usize, to: usize) -> &'s str {
			self.0.get(from..to).unwrap_or_default()
		}

		/// Appends the source text of `node`, colored; `style` is what it sits
		/// in.
		fn paint(self, node: Node<'_>, style: &'static str, level: usize, line: &mut Line<'s>) {
			let style = match node.kind() {
				"command_name" => "cmd",
				"string" | "raw_string" | "ansi_c_string" | "translated_string" | "heredoc_body" => {
					"str"
				},
				"simple_expansion" | "expansion" | "variable_name" | "special_variable_name" => "var",
				"command_substitution" | "process_substitution" => "",
				"comment" => "comment",
				"test_operator" => "flag",
				"heredoc_start" | "heredoc_end" => "kw",
				"word" | "number" if style.is_empty() => shape(self.text(node)),
				"file_descriptor" => "op",
				"$(" | "`" => "subst",
				"export" | "declare" | "local" | "readonly" | "typeset" | "unset" => "cmd",
				kind if !node.is_named() && style.is_empty() => {
					if kind.starts_with(|c: char| c.is_ascii_alphabetic()) {
						"kw"
					} else {
						"op"
					}
				},
				_ => style,
			};
			let mut at = node.start_byte();
			if level < MAX_NESTING {
				for kid in kids(node) {
					push(line, Seg::new(self.gap(at, kid.start_byte()), style));
					self.paint(kid, style, level + 1, line);
					at = kid.end_byte();
				}
			}
			push(line, Seg::new(self.gap(at, node.end_byte()), style));
		}
	}

	/// Appends `text` to an f-string; `None` when it would need escaping.
	fn push_literal(out: &mut String, text: &str) -> Option<()> {
		if text.contains(['"', '\\', '{', '}', '\n']) {
			return None;
		}
		out.push_str(text);
		Some(())
	}

	/// Appends the variable `text` expands to an f-string.
	fn push_variable(out: &mut String, text: &str) -> Option<()> {
		out.push('{');
		out.push_str(variable(text)?);
		out.push('}');
		Some(())
	}

	/// The [`Item`]s of a statement; `None` when it joins them in a way the
	/// steps do not know. Lists nest as deep as they are long, so this walks
	/// them without recursion.
	fn flatten(node: Node<'_>) -> Option<Vec<Item<'_>>> {
		let mut items = Vec::new();
		let mut rest = vec![(node, false)];
		while let Some((node, after_heredoc)) = rest.pop() {
			match node.kind() {
				"list" | "pipeline" | "redirected_statement" => {
					rest.extend(kids(node).into_iter().rev().map(|kid| (kid, false)));
				},
				"heredoc_redirect" => {
					items.push(Item::Heredoc(node));
					let more = kids(node).into_iter().rev().filter(|kid| {
						!matches!(
							kid.kind(),
							"file_descriptor"
								| "<<"
								| "<<-"
								| "heredoc_start"
								| "heredoc_body"
								| "heredoc_end"
						)
					});
					rest.extend(more.map(|kid| (kid, true)));
				},
				"file_redirect" | "herestring_redirect" => items.push(Item::Redirect(node)),
				"&&" => items.push(Item::Op("&&")),
				"||" => items.push(Item::Op("||")),
				"|" => items.push(Item::Op("|")),
				"|&" => items.push(Item::Op("|&")),
				"comment" => return None,
				"word"
				| "number"
				| "string"
				| "raw_string"
				| "ansi_c_string"
				| "concatenation"
				| "simple_expansion"
				| "expansion"
				| "command_substitution"
					if after_heredoc =>
				{
					items.push(Item::Arg(node));
				},
				_ if node.is_named() => items.push(Item::Stage(node)),
				_ => return None,
			}
		}
		Some(items)
	}
}

#[cfg(test)]
mod tests;
