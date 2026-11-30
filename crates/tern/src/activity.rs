//! What a host's agents amount to on a phone's live surface: an iOS Live
//! Activity, an Android ongoing notification.
//!
//! One surface per host says what its agents do ([`shown`]): the most
//! urgent pane decides, the others are counted. Its content state
//! ([`content`]) is one JSON shape for the app's own updates and for the
//! pushes the host's daemon posts through the gateway. What could be read
//! (the host's name, the pane's label, what its program said, the approval
//! it asks) travels sealed under the grant's key ([`crate::sealed`]), and
//! the state itself with it: a view that opens the text shows what the
//! text says, so the gateway and the push services can drop or delay a
//! state, never change or reorder one. The counts and times also stand in
//! the clear beside it, for a view without the key and for the gateway's
//! fallback sentence. An approval answered on the Lock Screen comes back
//! sealed the same way ([`seal_reply`], [`open_reply`]).
//!
//! Host and phone both call it, so a surface the app started and the
//! host's next push agree. Timestamps are Unix seconds.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::{
	attention::AttentionState,
	sealed::{self, OVERHEAD, SealError, cut, written},
};

/// The most bytes of a content state's sealed part (before its base64url)
/// the gateway takes: with the clear fields it must stay well inside
/// `ActivityKit`'s 4 KB.
const MAX_SEALED: usize = 1024;

/// The most bytes of plaintext that seal into [`MAX_SEALED`].
const MAX_PLAIN: usize = MAX_SEALED - OVERHEAD;

/// The most bytes of a sealed answer (before its base64url) the gateway
/// queues.
const MAX_REPLY: usize = 512;

/// What a content state's text is sealed as (`kind`); its id is
/// [`content_id`].
const CONTENT: &str = "activity";

/// What an answer is sealed as (`kind`); its id is [`reply_id`].
const REPLY: &str = "answer";

/// The id grant `grant`'s content states are sealed for.
fn content_id(grant: &str) -> String {
	format!("{grant}.activity")
}

/// The id grant `grant`'s answers are sealed for.
fn reply_id(grant: &str) -> String {
	format!("{grant}.answer")
}

/// An approval a Lock Screen may answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
	/// The host's id for the question: an answer names it.
	pub id:      String,
	/// It offers scopes (once, this session), so Allow may ask which.
	pub scopes:  bool,
	/// When the host stops taking an answer to it.
	pub expires: u64,
}

/// One pane's part in a host's activity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pane {
	/// What to call it.
	pub label:   String,
	/// What its program is doing.
	pub state:   AttentionState,
	/// What its program said of that; may be empty.
	pub message: String,
	/// When it entered `state`.
	pub since:   u64,
	/// The approval it waits on, when a Lock Screen may answer it.
	pub ask:     Option<Ask>,
}

/// `working` | `waiting` | `finished` | `failed`: what a surface says its
/// host's agents do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
	/// An agent works and none calls for the user.
	Working,
	/// An agent waits on the user.
	Waiting,
	/// The last turn finished and nothing is under way.
	Finished,
	/// An agent failed and stopped, and none waits.
	Failed,
}

impl Phase {
	/// Its name in a content state.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Working => "working",
			Self::Waiting => "waiting",
			Self::Finished => "finished",
			Self::Failed => "failed",
		}
	}

	/// The phase a pane in `state` stands for; `None` for one at rest.
	const fn of(state: AttentionState) -> Option<Self> {
		match state {
			AttentionState::Working => Some(Self::Working),
			AttentionState::Waiting => Some(Self::Waiting),
			AttentionState::Finished => Some(Self::Finished),
			AttentionState::Failed => Some(Self::Failed),
			AttentionState::Idle => None,
		}
	}

	/// How urgent it is, the most urgent lowest: an agent that waits on the
	/// user goes before one that failed, one that works, one that finished.
	const fn rank(self) -> u8 {
		match self {
			Self::Waiting => 0,
			Self::Failed => 1,
			Self::Working => 2,
			Self::Finished => 3,
		}
	}

	/// Whether, of two panes in it, the one in it since `since` decides
	/// over the one in it since `held`: the agent working the longest (its
	/// timer runs on while others come and go), else the one that called
	/// last, which is the news.
	const fn prefers(self, since: u64, held: u64) -> bool {
		match self {
			Self::Working => since < held,
			Self::Waiting | Self::Finished | Self::Failed => since > held,
		}
	}
}

/// The clear fields of a content state and the text to seal beside them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
	/// What the host's agents do.
	pub phase:   Phase,
	/// How many of them work.
	pub working: u32,
	/// How many wait on the user.
	pub waiting: u32,
	/// When the deciding pane entered `phase`: the surface's timer counts
	/// from it.
	pub since:   u64,
	/// The deciding pane's label.
	pub label:   String,
	/// What its program said; may be empty.
	pub message: String,
	/// The approval it waits on, when a Lock Screen may answer it.
	pub ask:     Option<Ask>,
}

/// What `panes` amount to.
///
/// The most urgent pane decides the phase (waiting, failed, working,
/// finished) and gives the label, message, `since` and `ask`. Among panes
/// as urgent, the one working the longest or the one that called last
/// decides, the first listed of equals. `None` when none is under way or
/// ended a turn.
#[must_use]
pub fn shown(panes: &[Pane]) -> Option<Shown> {
	let mut deciding: Option<(Phase, &Pane)> = None;
	for pane in panes {
		let Some(phase) = Phase::of(pane.state) else {
			continue;
		};
		let decides = deciding.is_none_or(|(held, by)| {
			phase.rank() < held.rank() || (phase == held && phase.prefers(pane.since, by.since))
		});
		if decides {
			deciding = Some((phase, pane));
		}
	}
	let (phase, pane) = deciding?;
	let count = |state: AttentionState| {
		let in_it = panes.iter().filter(|p| p.state == state).count();
		u32::try_from(in_it).unwrap_or(u32::MAX)
	};
	Some(Shown {
		phase,
		working: count(AttentionState::Working),
		waiting: count(AttentionState::Waiting),
		since: pane.since,
		label: pane.label.clone(),
		message: pane.message.clone(),
		// Only a pane that waits has a question to answer.
		ask: pane.ask.clone().filter(|_| phase == Phase::Waiting),
	})
}

/// A content state as the views decode it.
#[derive(Serialize)]
struct State<'a> {
	/// [`Shown::phase`].
	#[serde(rename = "state")]
	phase:   &'static str,
	/// [`Shown::working`].
	working: u32,
	/// [`Shown::waiting`].
	waiting: u32,
	/// [`Shown::since`].
	since:   u64,
	/// When the host produced it.
	at:      u64,
	/// Its number: a view never goes back to a lower one.
	seq:     u64,
	/// The sealed [`Text`].
	sealed:  &'a str,
}

/// What a content state says, authenticated (version 1 of its plaintext):
/// the words and, after them, the state the clear members repeat. A view
/// reads its members by name and believes these, not the clear ones.
#[derive(Serialize)]
struct Text<'a> {
	/// The plaintext's version.
	v:       u8,
	/// The host's name.
	host:    &'a str,
	/// [`Shown::label`], cut to fit.
	label:   &'a str,
	/// [`Shown::message`], cut to fit.
	message: &'a str,
	/// [`Shown::ask`].
	#[serde(skip_serializing_if = "Option::is_none")]
	ask:     Option<&'a Ask>,
	/// [`Shown::phase`].
	state:   &'static str,
	/// [`Shown::working`].
	working: u32,
	/// [`Shown::waiting`].
	waiting: u32,
	/// [`Shown::since`].
	since:   u64,
	/// When the host produced it.
	at:      u64,
	/// Its number: what orders a surface's states.
	seq:     u64,
}

/// The plaintext of `shown` on host `host`, produced at `at` as state
/// number `seq`, within [`MAX_PLAIN`] bytes unless the host's name, the
/// ask and the state alone are longer: a text too long loses the end of
/// its message, and only once that is gone the end of its label, each cut
/// between two characters.
fn text(shown: &Shown, host: &str, at: u64, seq: u64) -> Vec<u8> {
	let json = |label: &str, message: &str| {
		let text = Text {
			v: 1,
			host,
			label,
			message,
			ask: shown.ask.as_ref(),
			state: shown.phase.as_str(),
			working: shown.working,
			waiting: shown.waiting,
			since: shown.since,
			at,
			seq,
		};
		serde_json::to_vec(&text).unwrap_or_default()
	};
	let whole = json(&shown.label, &shown.message);
	if whole.len() <= MAX_PLAIN {
		return whole;
	}
	let room = MAX_PLAIN.saturating_sub(json("", "").len());
	let label = cut(&shown.label, room);
	let message = cut(&shown.message, room - written(label));
	json(label, message)
}

/// The contract's content state JSON for grant `grant`.
///
/// It is the clear fields, `at`, `seq`, and the text sealed with id
/// `<grant>.activity`, kind `activity`:
/// `{"v":1,"host":…,"label":…,"message":…,"ask":…}` with the
/// members `state`, `working`, `waiting`, `since`, `at` and `seq` after
/// them. The state stands in both, and the sealed one is the one to
/// believe. `message` is cut at a char boundary so the sealed part decodes
/// to at most 1024 bytes.
///
/// # Errors
/// When the system gives no random nonce, or the host's name alone is too
/// long to seal.
pub fn content(
	shown: &Shown,
	host: &str,
	at: u64,
	seq: u64,
	key: &[u8; 32],
	grant: &str,
) -> Result<String, SealError> {
	let plain = text(shown, host, at, seq);
	let sealed = sealed::seal(key, grant, &content_id(grant), CONTENT, &plain, MAX_SEALED)?;
	let state = State {
		phase: shown.phase.as_str(),
		working: shown.working,
		waiting: shown.waiting,
		since: shown.since,
		at,
		seq,
		sealed: &sealed,
	};
	Ok(serde_json::to_string(&state).unwrap_or_default())
}

/// An answer from a Lock Screen: `answer` is `allow-once` |
/// `allow-session` | `deny`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
	/// The [`Ask::id`] it answers.
	pub ask:    String,
	/// The answer, as [`crate::attention::Answer::of`] reads it.
	pub answer: String,
	/// When the user gave it.
	pub at:     u64,
}

/// A [`Reply`] as it travels (version 1 of its plaintext).
#[derive(Serialize, Deserialize)]
struct Said<'a> {
	/// The plaintext's version.
	v:      u8,
	/// [`Reply::ask`].
	#[serde(borrow)]
	ask:    Cow<'a, str>,
	/// [`Reply::answer`].
	#[serde(borrow)]
	answer: Cow<'a, str>,
	/// [`Reply::at`].
	at:     u64,
}

/// `reply` for the host of grant `grant`, sealed with id `<grant>.answer`,
/// kind `answer`: `{"v":1,"ask":…,"answer":…,"at":…}`.
///
/// # Errors
/// When the system gives no random nonce, or the reply is longer than the
/// gateway queues.
pub fn seal_reply(reply: &Reply, key: &[u8; 32], grant: &str) -> Result<String, SealError> {
	let said = Said {
		v:      1,
		ask:    Cow::Borrowed(&reply.ask),
		answer: Cow::Borrowed(&reply.answer),
		at:     reply.at,
	};
	let plain = serde_json::to_vec(&said).unwrap_or_default();
	sealed::seal(key, grant, &reply_id(grant), REPLY, &plain, MAX_REPLY)
}

/// The reply `sealed` holds for the host of grant `grant`; `None` when it
/// does not open as that grant's answer under `key`, or is not a version 1
/// reply.
#[must_use]
pub fn open_reply(sealed: &str, key: &[u8; 32], grant: &str) -> Option<Reply> {
	let plain = sealed::open(key, grant, &reply_id(grant), REPLY, sealed)?;
	let said: Said<'_> = serde_json::from_slice(&plain).ok()?;
	(said.v == 1).then(|| Reply {
		ask:    said.ask.into_owned(),
		answer: said.answer.into_owned(),
		at:     said.at,
	})
}

#[cfg(test)]
mod tests {
	use stencil_encoding::base64::{Engine as _, URL_SAFE_NO_PAD};

	use super::*;
	use crate::attention::AttentionState::{Failed, Finished, Idle, Waiting, Working};

	/// The key the tests seal under.
	const KEY: [u8; 32] = [3; 32];

	/// The grant the tests seal for.
	const GRANT: &str = "AQEBAQEBAQEBAQEBAQEBAQ";

	/// A pane called `label` in `state` since `since`, saying its label in
	/// lower case.
	fn pane(label: &str, state: AttentionState, since: u64) -> Pane {
		Pane { label: label.to_owned(), state, message: label.to_lowercase(), since, ask: None }
	}

	/// The key of the known-answer vector every implementation of the
	/// content state shares (the contract's "Authenticated state").
	const VECTOR_KEY: [u8; 32] = [
		0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
		0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d,
		0x1e, 0x1f,
	];

	/// The vector's nonce.
	const VECTOR_NONCE: [u8; 12] =
		[0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xcb];

	/// The vector's grant.
	const VECTOR_GRANT: &str = "EBESExQVFhcYGRobHB0eHw";

	/// The vector's plaintext: the text a host seals for a pane that waits
	/// with a question while another works.
	const VECTOR_PLAIN: &str = concat!(
		r#"{"v":1,"host":"devbox","label":"omp · api","message":"Allow edit to src/main.rs?","#,
		r#""ask":{"id":"q7Jm2xVt0c9RkLwP","scopes":false,"expires":1794330600},"#,
		r#""state":"waiting","working":1,"waiting":1,"since":1794330000,"at":1794330042,"#,
		r#""seq":1794330042000}"#,
	);

	/// The vector's sealed text.
	const VECTOR_SEALED: &str = concat!(
		"wMHCw8TFxsfIycrLe2pRRU1Junzwto7WEJbKMikFgVBEwDOYRqIpb1tfRZTT--eHsGxlYrgkdjXb",
		"qQD6_gS4H_D3gljoSUGnwoJfdHkM_1LJtQ7PTfh5dZp5bfV6ZIaNp35Or5lVlnrSbingsbY6ynR0",
		"ndwxaKtdM55hmfh7pwQUjsPaYAlqGstXlHMXVm47KepopgNQD1ZbJs9ZnEkch-M6p0o-0z9OACjA",
		"kxs_gkQI1odCjGVZcBnE1Md55zdVsugnudv-Ic4hfVzTgNkEzzHPyIt_RJNovUh_9OqF5bRJKyBT",
		"uPx0yYwCP7UQAAbGdfNRs17FbGbvDK89mcW0bwP9yNDIQoKZwvgjtYX13fNOIeXP",
	);

	/// An ask with id `id`.
	fn ask(id: &str) -> Ask {
		Ask { id: id.to_owned(), scopes: true, expires: 1_794_330_600 }
	}

	/// The phase and the deciding pane's label of `panes`.
	fn decided(panes: &[Pane]) -> Option<(Phase, String)> {
		shown(panes).map(|shown| (shown.phase, shown.label))
	}

	/// What the sealed part of content state `state` says: the text a view
	/// believes, the state included.
	fn said(state: &str) -> serde_json::Value {
		let state: serde_json::Value = serde_json::from_str(state).expect("JSON");
		let sealed = state["sealed"].as_str().expect("a sealed part");
		let plain = sealed::open(&KEY, GRANT, &format!("{GRANT}.activity"), "activity", sealed)
			.expect("it opens under the grant's key");
		serde_json::from_slice(&plain).expect("JSON")
	}

	/// How many bytes the sealed part of content state `state` decodes to.
	fn sealed_len(state: &str) -> usize {
		let state: serde_json::Value = serde_json::from_str(state).expect("JSON");
		let sealed = state["sealed"].as_str().expect("a sealed part");
		URL_SAFE_NO_PAD.decode(sealed).expect("base64url").len()
	}

	#[test]
	fn the_most_urgent_pane_decides_waiting_then_failed_working_finished() {
		let all = [
			pane("F", Finished, 4),
			pane("W", Working, 3),
			pane("X", Failed, 2),
			pane("A", Waiting, 1),
			pane("I", Idle, 5),
		];
		assert_eq!(decided(&all), Some((Phase::Waiting, String::from("A"))));
		assert_eq!(decided(&all[..3]), Some((Phase::Failed, String::from("X"))));
		assert_eq!(decided(&all[..2]), Some((Phase::Working, String::from("W"))));
		assert_eq!(decided(&all[..1]), Some((Phase::Finished, String::from("F"))));
		// The order they are listed in decides nothing.
		let mut back = all;
		back.reverse();
		assert_eq!(decided(&back), Some((Phase::Waiting, String::from("A"))));
	}

	#[test]
	fn nothing_under_way_or_ended_shows_nothing() {
		assert_eq!(shown(&[]), None);
		assert_eq!(shown(&[pane("I", Idle, 1), pane("J", Idle, 2)]), None);
	}

	#[test]
	fn working_and_waiting_panes_are_counted_whoever_decides() {
		let panes = [
			pane("a", Working, 1),
			pane("b", Working, 2),
			pane("c", Waiting, 3),
			pane("d", Finished, 4),
			pane("e", Failed, 5),
			pane("f", Idle, 6),
		];
		let both = shown(&panes).expect("shown");
		assert_eq!((both.phase, both.working, both.waiting), (Phase::Waiting, 2, 1));
		let ended = shown(&panes[3..]).expect("shown");
		assert_eq!((ended.phase, ended.working, ended.waiting), (Phase::Failed, 0, 0));
	}

	#[test]
	fn the_deciding_pane_gives_the_label_message_since_and_ask() {
		let mut waits = pane("omp · api", Waiting, 40);
		waits.message = String::from("Allow edit to src/main.rs?");
		waits.ask = Some(ask("q1"));
		let mut other = pane("omp · web", Waiting, 30);
		other.ask = Some(ask("q0"));
		let told = shown(&[pane("build", Working, 10), other, waits]).expect("shown");
		assert_eq!(told, Shown {
			phase:   Phase::Waiting,
			working: 1,
			waiting: 2,
			since:   40,
			label:   String::from("omp · api"),
			message: String::from("Allow edit to src/main.rs?"),
			ask:     Some(ask("q1")),
		});
		// A pane that does not wait has nothing to answer, whatever it says.
		let mut works = pane("build", Working, 10);
		works.ask = Some(ask("q2"));
		assert_eq!(shown(&[works]).expect("shown").ask, None);
	}

	#[test]
	fn among_equals_the_longest_at_work_or_the_last_to_call_decides() {
		let label = |panes: &[Pane]| shown(panes).expect("shown").label;
		assert_eq!(label(&[pane("new", Working, 9), pane("old", Working, 2)]), "old");
		for state in [Waiting, Failed, Finished] {
			assert_eq!(label(&[pane("old", state, 2), pane("new", state, 9)]), "new", "{state:?}");
			assert_eq!(label(&[pane("new", state, 9), pane("old", state, 2)]), "new", "{state:?}");
		}
		// Equals: the first listed.
		for state in [Working, Waiting, Failed, Finished] {
			assert_eq!(label(&[pane("one", state, 5), pane("two", state, 5)]), "one", "{state:?}");
		}
	}

	#[test]
	fn a_content_state_seals_the_text_with_the_state_and_repeats_the_state_in_the_clear() {
		let mut waits = pane("omp · api", Waiting, 1_794_330_000);
		waits.message = String::from("Allow edit to src/main.rs?");
		waits.ask = Some(Ask { id: String::from("q1"), scopes: false, expires: 1_794_330_600 });
		let told = shown(&[waits, pane("build", Working, 5)]).expect("shown");
		let json = content(&told, "devbox", 1_794_330_042, 41, &KEY, GRANT).expect("content");
		let state: serde_json::Value = serde_json::from_str(&json).expect("JSON");
		let sealed = state["sealed"].as_str().expect("a sealed part").to_owned();
		assert_eq!(
			state,
			serde_json::json!({
				"state": "waiting",
				"working": 1,
				"waiting": 1,
				"since": 1_794_330_000_u64,
				"at": 1_794_330_042_u64,
				"seq": 41,
				"sealed": sealed,
			})
		);
		assert!(!json.contains("devbox") && !json.contains("Allow edit"), "{json}");
		let text = said(&json);
		assert_eq!(
			text,
			serde_json::json!({
				"v": 1,
				"host": "devbox",
				"label": "omp · api",
				"message": "Allow edit to src/main.rs?",
				"ask": { "id": "q1", "scopes": false, "expires": 1_794_330_600_u64 },
				"state": "waiting",
				"working": 1,
				"waiting": 1,
				"since": 1_794_330_000_u64,
				"at": 1_794_330_042_u64,
				"seq": 41,
			})
		);
		// The clear members say what the text says, for a view without the
		// key.
		for member in ["state", "working", "waiting", "since", "at", "seq"] {
			assert_eq!(state[member], text[member], "{member}");
		}
		// Without a question there is no `ask`, and the message may be empty.
		let mut works = pane("build", Working, 5);
		works.message.clear();
		let json =
			content(&shown(&[works]).expect("shown"), "devbox", 6, 42, &KEY, GRANT).expect("content");
		assert_eq!(
			said(&json),
			serde_json::json!({
				"v": 1,
				"host": "devbox",
				"label": "build",
				"message": "",
				"state": "working",
				"working": 1,
				"waiting": 0,
				"since": 5,
				"at": 6,
				"seq": 42,
			})
		);
	}

	#[test]
	fn the_known_answer_seals_byte_for_byte_and_opens_to_the_state_it_says() {
		let mut waits = pane("omp · api", Waiting, 1_794_330_000);
		waits.message = String::from("Allow edit to src/main.rs?");
		waits.ask = Some(Ask {
			id:      String::from("q7Jm2xVt0c9RkLwP"),
			scopes:  false,
			expires: 1_794_330_600,
		});
		let told = shown(&[pane("build", Working, 5), waits]).expect("shown");
		let plain = text(&told, "devbox", 1_794_330_042, 1_794_330_042_000);
		assert_eq!(String::from_utf8_lossy(&plain), VECTOR_PLAIN);

		let id = format!("{VECTOR_GRANT}.activity");
		let aad = sealed::aad(VECTOR_GRANT, &id, "activity");
		let out = sealed::seal_with(&VECTOR_KEY, VECTOR_NONCE, &aad, &plain, MAX_SEALED);
		assert_eq!(out.as_deref(), Ok(VECTOR_SEALED));
		let opened = sealed::open(&VECTOR_KEY, VECTOR_GRANT, &id, "activity", VECTOR_SEALED)
			.expect("it opens under the vector's key");
		assert_eq!(opened, plain);
		// What a view shows comes from the text, by member name.
		let text: serde_json::Value = serde_json::from_slice(&opened).expect("JSON");
		assert_eq!(
			(text["state"].as_str(), text["working"].as_u64(), text["waiting"].as_u64()),
			(Some("waiting"), Some(1), Some(1))
		);
		assert_eq!(text["seq"].as_u64(), Some(1_794_330_042_000));
		assert_eq!(sealed::open(&VECTOR_KEY, VECTOR_GRANT, &id, "needs-you", VECTOR_SEALED), None);
	}

	#[test]
	fn a_content_state_opens_only_as_its_grants_activity() {
		let told = shown(&[pane("build", Working, 5)]).expect("shown");
		let json = content(&told, "devbox", 6, 1, &KEY, GRANT).expect("content");
		let state: serde_json::Value = serde_json::from_str(&json).expect("JSON");
		let sealed = state["sealed"].as_str().expect("a sealed part");
		let id = format!("{GRANT}.activity");
		assert!(sealed::open(&KEY, GRANT, &id, "activity", sealed).is_some());
		assert_eq!(sealed::open(&KEY, GRANT, &id, "needs-you", sealed), None);
		assert_eq!(sealed::open(&KEY, GRANT, &format!("{GRANT}.answer"), "answer", sealed), None);
		assert_eq!(sealed::open(&[4; 32], GRANT, &id, "activity", sealed), None);
		assert_eq!(open_reply(sealed, &KEY, GRANT), None, "a state is no answer");
	}

	#[test]
	fn a_long_message_is_cut_between_characters_to_fit_the_sealed_part() {
		let mut waits = pane("omp · api", Waiting, 1);
		waits.ask = Some(ask("q1"));
		waits.message = String::new();
		let empty = shown(std::slice::from_ref(&waits)).expect("shown");
		// What is left for the message beside the label, the ask and the
		// state the text carries.
		let room = MAX_PLAIN - text(&empty, "devbox", 2, 1).len();

		// A message that fits to the byte goes whole.
		waits.message = "x".repeat(room);
		let fits = shown(std::slice::from_ref(&waits)).expect("shown");
		let json = content(&fits, "devbox", 2, 1, &KEY, GRANT).expect("content");
		assert_eq!(sealed_len(&json), MAX_SEALED);
		assert_eq!(said(&json)["message"].as_str().map(str::len), Some(room));

		// One more byte: a two-byte letter does not go in by halves.
		let odd = if room % 2 == 0 { "a" } else { "" };
		waits.message = format!("{odd}{}", "é".repeat(room));
		let long = shown(std::slice::from_ref(&waits)).expect("shown");
		let json = content(&long, "devbox", 2, 1, &KEY, GRANT).expect("content");
		assert_eq!(sealed_len(&json), MAX_SEALED - 1);
		let told = said(&json);
		let message = told["message"].as_str().expect("a message");
		assert_eq!(message, format!("{odd}{}", "é".repeat((room - odd.len()) / 2)));
		assert_eq!(told["label"].as_str(), Some("omp · api"), "the label stays whole");
		assert_eq!(told["ask"]["id"].as_str(), Some("q1"), "and so does the ask");
		assert_eq!(
			(told["state"].as_str(), told["waiting"].as_u64(), told["seq"].as_u64()),
			(Some("waiting"), Some(1), Some(1)),
			"and the state"
		);

		// Escapes count as what they take written out.
		waits.message = "\"\n\u{1}🦀".repeat(room);
		let escaped = shown(std::slice::from_ref(&waits)).expect("shown");
		let json = content(&escaped, "devbox", 2, 1, &KEY, GRANT).expect("content");
		assert!(sealed_len(&json) <= MAX_SEALED && sealed_len(&json) > MAX_SEALED - 6);
		let told = said(&json);
		assert!(
			waits
				.message
				.starts_with(told["message"].as_str().expect("a message"))
		);
	}

	#[test]
	fn a_label_gives_way_only_once_the_message_is_gone_and_a_host_too_long_is_refused() {
		let mut works = pane("", Working, 1);
		works.message = String::from("éé");
		works.label = "é".repeat(MAX_PLAIN);
		let long = shown(&[works]).expect("shown");
		let bare = Shown { label: String::new(), message: String::new(), ..long.clone() };
		let room = MAX_PLAIN - text(&bare, "devbox", 2, 1).len();
		let json = content(&long, "devbox", 2, 1, &KEY, GRANT).expect("content");
		assert!(sealed_len(&json) <= MAX_SEALED);
		let told = said(&json);
		assert_eq!(told["message"].as_str(), Some(""));
		// Every whole letter that fits beside the state, and no more.
		assert_eq!(told["label"].as_str(), Some("é".repeat(room / 2).as_str()));
		assert_eq!(told["state"].as_str(), Some("working"));

		let host = "h".repeat(MAX_PLAIN);
		assert_eq!(content(&long, &host, 2, 1, &KEY, GRANT), Err(SealError::TooLong));
	}

	#[test]
	fn a_reply_round_trips_and_opens_only_as_its_grants_answer() {
		let reply = Reply {
			ask:    String::from("q\"1"),
			answer: String::from("allow-session"),
			at:     1_794_330_100,
		};
		let sealed = seal_reply(&reply, &KEY, GRANT).expect("sealed");
		assert_eq!(open_reply(&sealed, &KEY, GRANT), Some(reply.clone()));
		let id = format!("{GRANT}.answer");
		let plain = sealed::open(&KEY, GRANT, &id, "answer", &sealed).expect("it opens");
		assert_eq!(
			serde_json::from_slice::<serde_json::Value>(&plain).expect("JSON"),
			serde_json::json!({
				"v": 1,
				"ask": "q\"1",
				"answer": "allow-session",
				"at": 1_794_330_100_u64,
			})
		);

		assert_eq!(open_reply(&sealed, &[4; 32], GRANT), None, "another phone's key");
		assert_eq!(open_reply(&sealed, &KEY, "AgICAgICAgICAgICAgICAg"), None, "another grant");
		// The same text sealed for the grant as something else is no answer.
		let seal = |id: &str, kind: &str| {
			sealed::seal(&KEY, GRANT, id, kind, &plain, MAX_REPLY).expect("sealed")
		};
		assert_eq!(open_reply(&seal(&format!("{GRANT}.activity"), "answer"), &KEY, GRANT), None);
		assert_eq!(open_reply(&seal(&id, "activity"), &KEY, GRANT), None);
		assert_eq!(open_reply(&seal(&id, "answer"), &KEY, GRANT), Some(reply));
	}

	#[test]
	fn a_reply_of_another_version_or_shape_or_too_long_is_refused() {
		let id = format!("{GRANT}.answer");
		let sealing = |plain: &str| {
			sealed::seal(&KEY, GRANT, &id, "answer", plain.as_bytes(), MAX_REPLY).expect("sealed")
		};
		let newer = sealing(r#"{"v":2,"ask":"q1","answer":"deny","at":1}"#);
		assert_eq!(open_reply(&newer, &KEY, GRANT), None);
		let broken =
			[r#"{"v":1,"ask":"q1","at":1}"#, r#"{"v":1,"ask":7,"answer":"deny","at":1}"#, "x"];
		for plain in broken {
			assert_eq!(open_reply(&sealing(plain), &KEY, GRANT), None, "{plain}");
		}
		assert_eq!(open_reply("", &KEY, GRANT), None);

		let long = Reply { ask: "q".repeat(MAX_REPLY), answer: String::from("deny"), at: 1 };
		assert_eq!(seal_reply(&long, &KEY, GRANT), Err(SealError::TooLong));
	}
}
