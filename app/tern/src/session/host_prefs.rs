//! A remote host's own host preferences ([`crate::settings::side`]) as the
//! Settings screen shows and edits them for a tab running there: read from
//! and saved through the host's daemon ([`Client::host_settings`]).

use std::collections::{BTreeMap, VecDeque};
#[cfg(all(test, desktop))]
use std::sync::Arc;

#[cfg(all(test, desktop))]
use parking_lot::Mutex;
use serde_json::Value;

use super::{
	Session,
	hosts::{HostId, HostState},
};
#[cfg(doc)]
use crate::daemon::client::Client;
use crate::settings::{Settings, side};

/// How a pending `Request::HostSettings` reply should be applied when it
/// arrives from a remote host's daemon (FIFO per connection incarnation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplyKind {
	/// A full settings fetch or save (`Session::request_host_prefs`): updates
	/// `settings`, `error`, `available_agents`, and bumps `rev`.
	Full,
	/// A background refresh of agent availability, delegation choices and
	/// confirmed defaults, without touching the settings draft, error or rev.
	AgentsOnly,
}

/// FIFO queue of pending `Request::HostSettings` reply classifications scoped
/// to a single connection incarnation (`HostLink::incarnation`).
///
/// Full detach/reattach drops [`Host::prefs`](super::hosts::Host::prefs), while
/// an in-place reconnect via [`Session::link_changed`] preserves `prefs` and
/// increments `HostLink::incarnation`. Tracking `incarnation` here guarantees
/// stale entries from an earlier connection are discarded before matching any
/// reply or suppressing refreshes on the new connection.
#[derive(Debug, Default)]
pub(crate) struct PendingReplies {
	incarnation: u64,
	queue:       VecDeque<ReplyKind>,
}

impl PendingReplies {
	fn record(&mut self, incarnation: u64, kind: ReplyKind) {
		if self.incarnation != incarnation {
			self.incarnation = incarnation;
			self.queue.clear();
		}
		self.queue.push_back(kind);
	}

	const fn has_in_flight(&self, incarnation: u64) -> bool {
		self.incarnation == incarnation && !self.queue.is_empty()
	}

	fn take(&mut self, incarnation: u64) -> Option<ReplyKind> {
		if self.incarnation != incarnation {
			self.incarnation = incarnation;
			self.queue.clear();
			return None;
		}
		self.queue.pop_front()
	}
}

/// What the window knows of a remote host's host preferences.
#[derive(Debug, Default)]
pub struct HostPrefs {
	/// The last host-confirmed defaults, independent of the settings draft.
	pub(crate) delegate_defaults: BTreeMap<String, crate::settings::agents::DelegateDefaults>,
	/// None identifies a daemon predating delegation defaults support.
	pub(crate) delegate_options:
		Option<std::collections::BTreeMap<String, super::orchestration::defaults::DelegateOptions>>,
	/// A read-only snapshot, separate from the settings saved by this window.
	pub(crate) available_agents: Vec<(String, String)>,
	/// As its daemon last said them, over the defaults (only the host
	/// preferences mean anything); `None` until it answers.
	pub settings: Option<Settings>,
	/// Why the last save did not apply.
	pub error: Option<String>,
	/// Bumped with each answer (the Settings screen rebuilds).
	pub rev: u64,
	/// Requests sent to its daemon since it attached. Answers come in
	/// order, so the answer to the nth brings [`Self::rev`] to n.
	pub asked: u64,
	/// Pending `Request::HostSettings` replies awaiting answers on the current
	/// connection incarnation.
	pub(crate) pending: PendingReplies,
}

impl Session {
	/// Asks remote host `host`'s daemon for its host preferences unless
	/// asked since it attached; they arrive in [`Host::prefs`]. False when
	/// there is nothing to ask: no such remote host, no daemon, or one older
	/// than [`crate::daemon::wire::HOST_SETTINGS_LEVEL`].
	///
	/// [`Host::prefs`]: super::hosts::Host::prefs
	pub fn ask_host_prefs(&mut self, host: HostId) -> bool {
		match self.host(host) {
			Some(h) if !h.is_local() && h.prefs.is_some() => true,
			_ => self.request_host_prefs(host, None).is_ok(),
		}
	}

	/// Sends remote host `host`'s daemon `patch` (JSON in
	/// [`side::host_part`]'s shape, any subset) to apply and save, or with
	/// none just asks; either way it answers with its host preferences.
	/// Returns the request's ticket: [`HostPrefs::rev`] reaches it with the
	/// answer.
	///
	/// # Errors
	///
	/// No such remote host, one not attached, or one whose Tern is older
	/// than [`crate::daemon::wire::HOST_SETTINGS_LEVEL`]; nothing is sent.
	pub fn request_host_prefs(
		&mut self,
		host: HostId,
		patch: Option<String>,
	) -> Result<u64, String> {
		let h = self
			.host_mut(host)
			.filter(|h| !h.is_local())
			.ok_or_else(|| stencil_i18n::tr!("cli.session_host_prefs.no_remote_host").into_owned())?;
		let client = h.link.client.as_ref().ok_or_else(|| {
			stencil_i18n::tr!(
				"cli.session_host_prefs.is_not_connected",
				value_1 = stencil_i18n::Arg::display(&h.name),
			)
		})?;
		if !client.host_settings(patch) {
			return Err(stencil_i18n::tr!(
				"cli.session_host_prefs.runs_a_tern_too_old_to_share",
				value_1 = stencil_i18n::Arg::display(&h.name),
			));
		}
		let incarnation = h.link.incarnation;
		let prefs = h.prefs.get_or_insert_default();
		prefs.pending.record(incarnation, ReplyKind::Full);
		prefs.asked += 1;
		Ok(prefs.asked)
	}

	/// Re-queries a connected remote host's daemon for its advertised agents,
	/// delegation options and confirmed defaults without touching the settings
	/// draft, errors, or [`HostPrefs::rev`] (so an
	/// open Settings page neither loses edits nor rebuilds). Returns `true`
	/// when a request was sent; returns `false` when the host is local, not
	/// connected, already has a host-settings request in flight, or runs a
	/// daemon older than [`crate::daemon::wire::HOST_SETTINGS_LEVEL`].
	pub(crate) fn refresh_remote_agents(&mut self, host: HostId) -> bool {
		let needs_initial = match self.host(host) {
			Some(h) if !h.is_local() && h.link.state == HostState::Connected => h.prefs.is_none(),
			_ => return false,
		};
		if needs_initial {
			return self.request_host_prefs(host, None).is_ok();
		}
		let Some(h) = self.host_mut(host) else {
			return false;
		};
		let incarnation = h.link.incarnation;
		let Some(prefs) = h.prefs.as_mut() else {
			return false;
		};
		if prefs.pending.has_in_flight(incarnation) {
			return false;
		}
		let Some(client) = h.link.client.as_ref() else {
			return false;
		};
		if !client.host_settings(None) {
			return false;
		}
		prefs.pending.record(incarnation, ReplyKind::AgentsOnly);
		true
	}

	/// The capability names the user approved for `plugin`'s UI entry
	/// `entry` on host `host` (its `plugin_grants`): this machine's settings
	/// for the local host, a remote host's as its daemon said them, none
	/// before it answered. The approving host is the one whose plugin runs.
	pub fn plugin_approvals(&self, host: HostId, plugin: &str, entry: &str) -> &[String] {
		let settings = match self.host(host) {
			Some(h) if h.is_local() => Some(&self.settings),
			Some(h) => h.prefs.as_ref().and_then(|p| p.settings.as_ref()),
			None => None,
		};
		let key = tern_plugins::replica::cap::approval_key(plugin, entry);
		settings
			.and_then(|s| s.plugin_grants.get(&key))
			.map_or(&[], Vec::as_slice)
	}

	/// Remote host `host`'s host preferences to edit in place, once its
	/// daemon said them; [`Self::save_host_prefs`] sends the edit.
	pub fn host_prefs_mut(&mut self, host: HostId) -> Option<&mut Settings> {
		self.host_mut(host)?.prefs.as_mut()?.settings.as_mut()
	}

	/// Sends remote host `host`'s edited host preferences to its daemon,
	/// which saves them to its `settings.json` and answers with them as
	/// saved (or why it refused).
	pub fn save_host_prefs(&mut self, host: HostId) {
		let Some(settings) = self
			.host(host)
			.and_then(|h| h.prefs.as_ref()?.settings.as_ref())
		else {
			return;
		};
		let patch = Value::Object(side::host_part(settings)).to_string();
		if let Err(why) = self.request_host_prefs(host, Some(patch)) {
			tracing::warn!(host, why = %why, "host settings unsaved");
		}
	}

	/// Host `host`'s daemon said its host preferences (`json`), with why its
	/// last patch was refused (`error`, empty when it applied).
	pub(super) fn hear_host_prefs(&mut self, host: HostId, json: &str, error: String) {
		let Some(h) = self.host_mut(host) else {
			return;
		};
		let incarnation = h.link.incarnation;
		let prefs = h.prefs.get_or_insert_default();
		let kind = prefs.pending.take(incarnation).unwrap_or(ReplyKind::Full);
		#[derive(serde::Deserialize, Default)]
		struct Advertised {
			#[serde(default)]
			agents:           crate::settings::agents::AgentSettings,
			#[serde(default)]
			available_agents: Vec<(String, String)>,
			#[serde(default)]
			delegate_options: Option<
				std::collections::BTreeMap<String, super::orchestration::defaults::DelegateOptions>,
			>,
		}
		let advertised = serde_json::from_str::<Advertised>(json).unwrap_or_default();
		if kind == ReplyKind::AgentsOnly && prefs.settings.is_some() {
			if prefs.available_agents != advertised.available_agents
				|| prefs.delegate_options != advertised.delegate_options
				|| prefs.delegate_defaults != advertised.agents.delegate_defaults
			{
				prefs.available_agents = advertised.available_agents;
				prefs.delegate_options = advertised.delegate_options;
				prefs.delegate_defaults = advertised.agents.delegate_defaults;
				self.touch();
			}
			return;
		}
		prefs.rev += 1;
		prefs.available_agents = advertised.available_agents;
		prefs.delegate_options = advertised.delegate_options;
		prefs.delegate_defaults = advertised.agents.delegate_defaults;
		prefs.error = (!error.is_empty()).then_some(error);
		// Keys of a newer build's host preferences are ignored: serde skips
		// fields Settings lacks.
		let updates = match serde_json::from_str::<Settings>(json) {
			Ok(settings) => {
				let first = prefs.settings.is_none();
				let updates = first && settings.auto_update;
				prefs.settings = Some(settings);
				updates
			},
			Err(error) => {
				tracing::warn!(host, error = %error, "cannot decode host settings");
				prefs.error = Some(stencil_i18n::tr!(
					"cli.session_host_prefs.its_settings_did_not_decode",
					error = stencil_i18n::Arg::display(&error),
				));
				false
			},
		};
		if updates {
			self.out.auto_updates.push(host);
		}
		self.touch();
	}

	#[cfg(test)]
	pub(crate) fn test_hear_host_prefs(&mut self, host: HostId, json: &str, error: String) {
		self.hear_host_prefs(host, json, error);
	}

	#[cfg(all(test, desktop))]
	pub(crate) fn test_attach_recording_client(
		&mut self,
		host: HostId,
		level: u32,
	) -> Arc<Mutex<Vec<crate::daemon::wire::Request>>> {
		let (client, sent) = crate::daemon::client::recording(level, None);
		let h = self.host_mut(host).expect("host");
		h.link.state = HostState::Connected;
		h.link.client = Some(client);
		sent
	}
}

#[cfg(all(test, desktop))]
mod tests {
	use super::*;
	use crate::daemon::{
		client,
		wire::{HOST_SETTINGS_LEVEL, Request, VERSION},
	};

	#[test]
	fn delegate_options_background_refresh_preserves_pending_edits_and_errors() {
		let (mut s, host, _) = remote_with_client(VERSION);
		assert!(s.ask_host_prefs(host));
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","agents":{"delegate_defaults":{"codex":{"model":"old"}}},"delegate_options":{"codex":{"known":true,"model":[["old","Old model"]]}}}"#,
			String::new(),
		);
		let prefs = s.host_mut(host).unwrap().prefs.as_mut().unwrap();
		prefs.settings.as_mut().unwrap().shell = String::from("user edit");
		prefs
			.settings
			.as_mut()
			.unwrap()
			.agents
			.delegate_defaults
			.get_mut("codex")
			.unwrap()
			.model = Some(String::from("draft model"));
		prefs.error = Some(String::from("previous save failed"));
		let revision = prefs.rev;
		assert!(s.refresh_remote_agents(host));
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/sh","agents":{"delegate_defaults":{"codex":{"model":"new"}}},"delegate_options":{"codex":{"known":true,"model":[["new","New model"]]}}}"#,
			String::new(),
		);
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.settings.as_ref().unwrap().shell, "user edit");
		assert_eq!(prefs.rev, revision);
		assert_eq!(prefs.error.as_deref(), Some("previous save failed"));
		assert_eq!(s.delegate_options(host, "codex").model, [("new".into(), "New model".into())]);
		assert_eq!(
			prefs.settings.as_ref().unwrap().agents.delegate_defaults["codex"]
				.model
				.as_deref(),
			Some("draft model")
		);
		assert_eq!(s.delegate_defaults(host, "codex").model.as_deref(), Some("new"));
		assert_eq!(s.delegate_command(host, "codex"), "tern acp codex --delegated");
	}

	fn remote_with_client(level: u32) -> (Session, HostId, Arc<Mutex<Vec<Request>>>) {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let host = s.stage_host("tester@devbox").expect("host");
		let (client, sent) = client::recording(level, None);
		let h = s.host_mut(host).expect("staged host");
		h.link.state = HostState::Connected;
		h.link.client = Some(client);
		(s, host, sent)
	}

	#[test]
	fn refresh_updates_added_and_removed_agents_without_overwriting_settings_or_bumping_rev() {
		let (mut s, host, sent) = remote_with_client(VERSION);
		assert!(s.ask_host_prefs(host));
		assert_eq!(sent.lock().len(), 1);
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["codex","Codex"]]}"#,
			String::new(),
		);
		let initial_rev = s.host(host).unwrap().prefs.as_ref().unwrap().rev;
		assert_eq!(initial_rev, 1);

		// Simulate an in-progress edit in Settings on the host preferences.
		s.host_prefs_mut(host).unwrap().shell = "/bin/fish".into();
		s.host_mut(host).unwrap().prefs.as_mut().unwrap().error = Some("unsaved note".into());

		// Trigger a remote agent refresh and verify deduplication while in
		// flight.
		assert!(s.refresh_remote_agents(host));
		assert!(!s.refresh_remote_agents(host), "second refresh while in flight is suppressed");
		assert_eq!(sent.lock().len(), 2);
		assert!(matches!(sent.lock()[1], Request::HostSettings { patch: None }));

		// Remote installed claude while host's saved shell is still /bin/bash.
		let version_before = s.version;
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["claude","Claude Code"],["codex","Codex"]]}"#,
			String::new(),
		);
		assert!(s.version > version_before, "agent list change notifies views");
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, initial_rev, "rev must stay unchanged so Settings does not rebuild");
		assert_eq!(
			prefs.settings.as_ref().unwrap().shell,
			"/bin/fish",
			"in-progress Settings edit must not be overwritten"
		);
		assert_eq!(prefs.error.as_deref(), Some("unsaved note"));
		assert_eq!(prefs.available_agents, vec![
			("claude".into(), "Claude Code".into()),
			("codex".into(), "Codex".into())
		]);

		// Remote removed codex.
		assert!(s.refresh_remote_agents(host));
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["claude","Claude Code"]]}"#,
			String::new(),
		);
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, initial_rev);
		assert_eq!(prefs.settings.as_ref().unwrap().shell, "/bin/fish");
		assert_eq!(prefs.available_agents, vec![("claude".into(), "Claude Code".into())]);
	}

	#[test]
	fn refresh_followed_by_save_keeps_fifo_reply_order() {
		let (mut s, host, sent) = remote_with_client(VERSION);
		assert!(s.ask_host_prefs(host));
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["codex","Codex"]]}"#,
			String::new(),
		);

		// 1. Agents-only refresh sent first.
		assert!(s.refresh_remote_agents(host));
		// 2. Settings save sent before the refresh reply arrives.
		s.host_prefs_mut(host).unwrap().shell = "/bin/zsh".into();
		s.save_host_prefs(host);
		assert_eq!(sent.lock().len(), 3);
		assert_eq!(s.host(host).unwrap().prefs.as_ref().unwrap().asked, 2);

		// First reply belongs to the agents refresh (stale shell /bin/bash).
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["claude","Claude Code"]]}"#,
			String::new(),
		);
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, 1, "agents refresh reply must not advance save rev");
		assert_eq!(prefs.settings.as_ref().unwrap().shell, "/bin/zsh");
		assert_eq!(prefs.available_agents, vec![("claude".into(), "Claude Code".into())]);

		// Second reply belongs to the save.
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/zsh","available_agents":[["claude","Claude Code"]]}"#,
			String::new(),
		);
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, 2);
		assert_eq!(prefs.settings.as_ref().unwrap().shell, "/bin/zsh");
	}

	#[test]
	fn older_daemon_without_host_settings_or_available_agents_degrades_gracefully() {
		let (mut s, host, sent) = remote_with_client(HOST_SETTINGS_LEVEL - 1);
		assert!(!s.refresh_remote_agents(host));
		assert!(sent.lock().is_empty());
		assert!(s.host(host).unwrap().prefs.is_none());

		// A daemon at HOST_SETTINGS_LEVEL that omits `available_agents` in JSON.
		let (mut s2, host2, sent2) = remote_with_client(HOST_SETTINGS_LEVEL);
		assert!(s2.ask_host_prefs(host2));
		s2.hear_host_prefs(host2, r#"{"shell":"/bin/bash"}"#, String::new());
		assert_eq!(s2.host(host2).unwrap().prefs.as_ref().unwrap().rev, 1);
		assert!(s2.refresh_remote_agents(host2));
		assert_eq!(sent2.lock().len(), 2);
		s2.hear_host_prefs(host2, r#"{"shell":"/bin/sh"}"#, String::new());
		let prefs = s2.host(host2).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, 1);
		assert_eq!(prefs.settings.as_ref().unwrap().shell, "/bin/bash");
		assert!(prefs.available_agents.is_empty());
	}

	#[test]
	fn refresh_survives_lenses_replacement_without_overwriting_settings_or_rev() {
		let (mut s, host, sent) = remote_with_client(VERSION);
		assert!(s.ask_host_prefs(host));
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["codex","Codex"]]}"#,
			String::new(),
		);
		let initial_rev = s.host(host).unwrap().prefs.as_ref().unwrap().rev;
		assert_eq!(initial_rev, 1);

		// Simulate an in-progress edit in Settings.
		s.host_prefs_mut(host).unwrap().shell = "/bin/fish".into();
		s.host_mut(host).unwrap().prefs.as_mut().unwrap().error = Some("unsaved note".into());

		// Send agents-only refresh, then replace host.plugins.lenses with a new
		// Arc.
		assert!(s.refresh_remote_agents(host));
		assert_eq!(sent.lock().len(), 2);
		let old_ptr = Arc::as_ptr(&s.host(host).unwrap().plugins.lenses);
		let builtin = s.lenses.clone();
		s.host_mut(host).unwrap().plugins.lenses =
			tern_plugins::lens::Lenses::mirror(tern_plugins::lens::Rules::default(), builtin);
		assert_ne!(Arc::as_ptr(&s.host(host).unwrap().plugins.lenses), old_ptr);

		// Reply arrives after lenses replacement: must still be treated as
		// AgentsOnly.
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["claude","Claude Code"],["codex","Codex"]]}"#,
			String::new(),
		);
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, initial_rev, "rev must remain unchanged after lenses replacement");
		assert_eq!(
			prefs.settings.as_ref().unwrap().shell,
			"/bin/fish",
			"in-progress Settings edit must not be overwritten after lenses replacement"
		);
		assert_eq!(prefs.error.as_deref(), Some("unsaved note"));
		assert_eq!(prefs.available_agents, vec![
			("claude".into(), "Claude Code".into()),
			("codex".into(), "Codex".into()),
		]);
	}

	#[test]
	fn reconnect_discards_stale_pending_entries_before_new_reply() {
		use crate::daemon::client::LinkState;

		let (mut s, host, sent) = remote_with_client(VERSION);
		assert!(s.ask_host_prefs(host));
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["codex","Codex"]]}"#,
			String::new(),
		);
		assert_eq!(s.host(host).unwrap().prefs.as_ref().unwrap().rev, 1);

		// Queue an AgentsOnly refresh on the old connection that never answers.
		assert!(s.refresh_remote_agents(host));
		assert_eq!(sent.lock().len(), 2);

		// In-place reconnect via link_changed preserves `prefs` while bumping
		// `link.incarnation`.
		let old_incarnation = s.host(host).unwrap().link.incarnation;
		assert!(!s.link_changed(host, LinkState::Reconnecting {
			attempt: 1,
			error:   String::from("connection reset"),
		},));
		assert!(s.link_changed(host, LinkState::Connected));
		assert!(s.host(host).unwrap().link.incarnation > old_incarnation);
		assert!(s.host(host).unwrap().prefs.is_some());

		// A new full save on the reconnected link must NOT be misclassified as
		// the stale AgentsOnly entry from the dead connection.
		s.host_prefs_mut(host).unwrap().shell = "/bin/zsh".into();
		s.save_host_prefs(host);
		assert_eq!(sent.lock().len(), 3);
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/zsh","available_agents":[["claude","Claude Code"]]}"#,
			String::new(),
		);
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, 2, "new connection's full reply must bump rev");
		assert_eq!(prefs.settings.as_ref().unwrap().shell, "/bin/zsh");
		assert_eq!(prefs.available_agents, vec![("claude".into(), "Claude Code".into())]);

		// Queue another AgentsOnly refresh, then reconnect again: the stale
		// entry must neither block a new refresh nor swallow a subsequent full
		// reply that arrives on the new connection.
		assert!(s.refresh_remote_agents(host));
		assert!(
			!s.link_changed(host, LinkState::Reconnecting {
				attempt: 1,
				error:   String::from("eof"),
			},)
		);
		assert!(s.link_changed(host, LinkState::Connected));
		assert!(
			s.refresh_remote_agents(host),
			"stale AgentsOnly from old connection must not suppress refresh on new connection"
		);
		assert!(
			!s.link_changed(host, LinkState::Reconnecting {
				attempt: 1,
				error:   String::from("eof"),
			},)
		);
		assert!(s.link_changed(host, LinkState::Connected));
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/sh","available_agents":[["omp","omp"]]}"#,
			String::new(),
		);
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, 3, "stale AgentsOnly must not intercept new connection reply");
		assert_eq!(prefs.settings.as_ref().unwrap().shell, "/bin/sh");
		assert_eq!(prefs.available_agents, vec![("omp".into(), "omp".into())]);
	}

	#[test]
	fn reconnect_after_unanswered_full_request_does_not_stall_agent_refresh() {
		use crate::daemon::client::LinkState;

		let (mut s, host, sent) = remote_with_client(VERSION);
		assert!(s.ask_host_prefs(host));
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["codex","Codex"]]}"#,
			String::new(),
		);
		assert_eq!(s.host(host).unwrap().prefs.as_ref().unwrap().rev, 1);

		// Send a full settings save that never gets answered before an in-place
		// reconnect, leaving `rev < asked` permanently on `HostPrefs`.
		s.host_prefs_mut(host).unwrap().shell = "/bin/zsh".into();
		s.save_host_prefs(host);
		assert_eq!(sent.lock().len(), 2);
		{
			let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
			assert_eq!(prefs.rev, 1);
			assert_eq!(prefs.asked, 2);
		}
		assert!(
			!s.refresh_remote_agents(host),
			"in-flight full request on the same incarnation suppresses refresh"
		);

		// In-place reconnect via link_changed preserves `prefs` (and `rev <
		// asked`) while incrementing `link.incarnation`.
		assert!(!s.link_changed(host, LinkState::Reconnecting {
			attempt: 1,
			error:   String::from("connection reset"),
		},));
		assert!(s.link_changed(host, LinkState::Connected));

		// On the new connection, `refresh_remote_agents` must NOT be wedged by
		// the dead connection's unanswered full request.
		assert!(
			s.refresh_remote_agents(host),
			"refresh must resume after in-place reconnect even when rev < asked"
		);
		assert_eq!(sent.lock().len(), 3);
		assert!(matches!(sent.lock()[2], Request::HostSettings { patch: None }));

		// Reply updates `available_agents` without overwriting in-progress
		// Settings edits or bumping `rev`.
		s.hear_host_prefs(
			host,
			r#"{"shell":"/bin/bash","available_agents":[["claude","Claude Code"],["codex","Codex"]]}"#,
			String::new(),
		);
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert_eq!(prefs.rev, 1);
		assert_eq!(prefs.settings.as_ref().unwrap().shell, "/bin/zsh");
		assert_eq!(prefs.available_agents, vec![
			("claude".into(), "Claude Code".into()),
			("codex".into(), "Codex".into()),
		]);
	}
}
