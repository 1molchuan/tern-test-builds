//! Resolve picker bindings against live chats, then annotate the original
//! draft.
use std::{fmt::Write as _, ops::Range};

use super::{PS5_PIPE, Session, Target, hosts, tasks::Shells};

#[derive(PartialEq)]
struct Launch {
	token: String,
	agent: String,
	host:  Option<String>,
	/// What the chat's agent calls that machine.
	call:  String,
}

/// Finds complete, boundary-safe orchestration mentions.
pub(crate) fn exact_mentions(text: &str, available: &[String]) -> Vec<Range<usize>> {
	let mut found = Vec::new();
	for (at, mark) in text.match_indices(['#', '＃']) {
		if text[..at]
			.split_whitespace()
			.next_back()
			.is_some_and(|word| !text[..at].ends_with(char::is_whitespace) && word.contains("://"))
			|| text[..at]
				.chars()
				.next_back()
				.is_some_and(|c| c.is_ascii_alphanumeric() || "_/-.:@~\\#＃[".contains(c))
		{
			continue;
		}
		let tail = &text[at + mark.len()..];
		let matches: Vec<_> = available
			.iter()
			.filter(|token| {
				let n = token.len();
				tail.get(..n).is_some_and(|s| s.eq_ignore_ascii_case(token))
					&& tail[n..]
						.chars()
						.next()
						.is_none_or(|c| !c.is_ascii_alphanumeric() && !"_-/.".contains(c))
			})
			.collect();
		if matches.len() == 1 {
			found.push(at..at + mark.len() + matches[0].len());
		}
	}
	found
}

/// Whether `a` and `b` share any text.
const fn overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
	a.start < b.end && b.start < a.end
}

impl Session {
	/// Pane `origin`'s draft `text` with what its agent needs to call the
	/// agents and read the chats it mentions: those `selected` in the
	/// picker, by where they stand, and those typed out. `text` as it is
	/// when it mentions none that is there now; `None` when a selected chat
	/// is gone.
	pub(crate) fn annotate_mentions<'a>(
		&mut self,
		origin: u64,
		text: &str,
		selected: impl Iterator<Item = (Range<usize>, &'a Target, bool)>,
	) -> Option<String> {
		let home = hosts::host_of(origin);
		let available: Vec<_> = self
			.mentionable(origin)
			.into_iter()
			.map(|m| Launch {
				token: m.token(),
				agent: m.agent.to_owned(),
				host:  (!m.here).then(|| m.host.address().to_owned()),
				call:  self.called_from(home, m.host.id),
			})
			.collect();
		let mut selected: Vec<_> = selected.collect();
		// A name inside a chat's title is part of that title.
		selected.sort_by_key(|(span, ..)| std::cmp::Reverse(span.len()));
		let mut outer: Vec<Range<usize>> = Vec::new();
		selected.retain(|(span, ..)| {
			let own = !outer.iter().any(|o| overlap(o, span));
			if own {
				outer.push(span.clone());
			}
			own
		});
		// Assigning a reference can change the thread of a previously unbound
		// chat. Validate every occurrence against the same snapshot first.
		for (_, target, _) in &selected {
			if let Target::Existing(chat) = target {
				chat.current(self)?;
				if !self.may_refer(origin, chat.pane) {
					return None;
				}
			}
		}
		let mut bound = Vec::new();
		for (span, target, reference) in selected {
			let action = match target {
				Target::Existing(chat) => {
					let key = self.refer(chat.pane)?.to_string();
					if reference {
						Action::Read(key)
					} else {
						Action::Send(key)
					}
				},
				Target::Launch { host, address, agent } => {
					// Gone since it was picked, it is no target any more.
					let remote = (*host != hosts::host_of(origin)).then_some(address);
					self
						.host(*host)
						.filter(|node| node.address() == address)
						.and_then(|_| {
							available
								.iter()
								.find(|a| a.agent == *agent && a.host.as_ref() == remote)
						})
						.map_or(Action::Literal, Action::Start)
				},
			};
			bound.push((span, action));
		}
		Some(rewrite(text, &available, bound, self.shells(home)))
	}
}

#[derive(PartialEq)]
enum Action<'a> {
	Start(&'a Launch),
	Send(String),
	Read(String),
	Literal,
}

fn rewrite<'a>(
	text: &str,
	available: &'a [Launch],
	mut bound: Vec<(Range<usize>, Action<'a>)>,
	shells: Shells,
) -> String {
	let tokens: Vec<_> = available
		.iter()
		.map(|launch| launch.token.clone())
		.collect();
	for range in exact_mentions(text, &tokens) {
		if bound.iter().any(|(span, _)| overlap(span, &range)) {
			continue;
		}
		let mark_len = text[range.start..].chars().next().map_or(1, char::len_utf8);
		let token = &text[range.start + mark_len..range.end];
		if let Some(launch) = available
			.iter()
			.find(|launch| launch.token.eq_ignore_ascii_case(token))
		{
			bound.push((range, Action::Start(launch)));
		}
	}
	bound.sort_by_key(|(range, _)| range.start);
	let exe = r#""$TERN_EXE" agents"#;
	let mut calls = Vec::new();
	let mut reads = Vec::new();
	for (_, action) in bound {
		let call = match action {
			Action::Start(launch) => {
				let mut call = format!("agent={}", launch.agent);
				if launch.host.is_some() {
					let host = launch.call.as_str();
					// A name off another system may hold spaces.
					let plain = |c: char| c.is_alphanumeric() || "@._:-[]".contains(c);
					let _ = if host.chars().all(plain) {
						write!(call, " --host {host}")
					} else {
						write!(call, " --host \"{}\"", host.replace(['"', '$', '`', '\\'], ""))
					};
				}
				call
			},
			Action::Send(key) => format!("{exe} send {key}"),
			Action::Read(key) => {
				if !reads.contains(&key) {
					reads.push(key);
				}
				continue;
			},
			Action::Literal => continue,
		};
		if !calls.contains(&call) {
			calls.push(call);
		}
	}
	let mut out = text.to_owned();
	if calls.is_empty() && reads.is_empty() {
		return out;
	}
	out.push_str("\n\n[tern orchestration]");
	if !calls.is_empty() {
		let _ = write!(
			out,
			"\nDelegate to the requested agent(s) using {exe} (run `{exe} guide` for usage):"
		);
		for call in calls {
			let _ =
				write!(out, "\n- {call} (pass --watch to be resumed automatically when it finishes)");
		}
	}
	if !reads.is_empty() {
		let _ = write!(out, "\nReferenced chats you can read with {exe} read <ref>:");
		for key in reads {
			let _ = write!(out, "\n- {key}");
		}
	}
	// As the shells of the agent's machine spell it, wherever the window is.
	out.push_str(shells.others());
	if shells == Shells::Windows {
		let _ = write!(out, " {PS5_PIPE}");
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn manual_mentions_keep_whitespace_and_resolve_only_available_targets() {
		let available = [
			Launch {
				token: "claude".into(),
				agent: "claude".into(),
				host:  None,
				call:  "local".into(),
			},
			Launch {
				token: "devbox/codex".into(),
				agent: "codex".into(),
				host:  Some("devbox".into()),
				call:  "devbox".into(),
			},
		];
		let draft = "  请＃claude看看\n#devbox/codex #claude  \n";
		let sent = rewrite(draft, &available, vec![], Shells::Posix);
		let (original, instructions) = sent.split_once("\n\n[tern orchestration]").unwrap();
		assert_eq!(original, draft);
		assert_eq!(instructions.matches("agent=claude").count(), 1);
		for (shells, powershell, cmd) in [
			(Shells::Posix, false, false),
			(Shells::Windows, true, true),
			(Shells::Unknown, true, false),
		] {
			let sent = rewrite(draft, &available, vec![], shells);
			assert!(sent.contains(r#""$TERN_EXE" agents"#), "{shells:?}");
			assert_eq!(sent.contains(r#"& "$env:TERN_EXE" agents"#), powershell, "{shells:?}");
			assert_eq!(sent.contains(r#""%TERN_EXE%" agents"#), cmd, "{shells:?}");
			assert_eq!(sent.contains(PS5_PIPE), shells == Shells::Windows, "{shells:?}");
		}
		assert!(instructions.contains("agent=codex --host devbox"));
		for literal in [
			"#123",
			"#codex",
			"#devbox/claude",
			"#claudex",
			"foo#claude",
			"https://x/#claude",
			"##claude",
			"#claude/path",
		] {
			assert_eq!(rewrite(literal, &available, vec![], Shells::Posix), literal);
		}
	}

	#[test]
	fn explicit_chats_are_opaque_and_keep_their_roles() {
		let text = "#[a] @[b]";
		let sent = rewrite(
			text,
			&[],
			vec![(0..4, Action::Send("one".into())), (5..9, Action::Read("two".into()))],
			Shells::Posix,
		);
		assert!(sent.starts_with(text));
		assert!(sent.contains("agents send one"));
		assert!(sent.contains("agents read <ref>:\n- two"));
	}

	#[test]
	fn a_name_inside_a_chats_title_calls_nobody() {
		let available = [Launch {
			token: "claude".into(),
			agent: "claude".into(),
			host:  None,
			call:  "local".into(),
		}];
		let text = "see @[ask #claude first · devbox] then go";
		let title = text.find('@').unwrap()..text.find(']').unwrap() + 1;
		let read = |text: &str| {
			rewrite(text, &available, vec![(title.clone(), Action::Read("ref".into()))], Shells::Posix)
		};
		let sent = read(text);
		assert!(sent.contains("read <ref>:\n- ref") && !sent.contains("agent=claude"));
		let both = format!("{text} #claude");
		assert_eq!(read(&both).matches("agent=claude").count(), 1);
	}

	#[test]
	fn exact_mentions_require_a_complete_available_target() {
		let available = vec!["claude".into(), "devbox/claude".into(), "标题".into()];
		assert_eq!(exact_mentions("#c #claude #标题 请＃claude看看", &available).len(), 3);
		assert!(exact_mentions("#fix #abc /review #abc", &available).is_empty());
		assert_eq!(exact_mentions("#claude #标题", &available).len(), 2);
		assert!(exact_mentions("#c", &available).is_empty());
		assert!(exact_mentions("https://example/#claude", &available).is_empty());
	}
}
