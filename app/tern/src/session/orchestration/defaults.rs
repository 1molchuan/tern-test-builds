//! Host-specific preferences for new delegated chats.

use std::collections::BTreeMap;

pub(crate) use crate::settings::agents::DelegateDefaults;
use crate::{
	session::{Session, hosts::HostId},
	settings::Settings,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub(crate) struct DelegateOptions {
	/// False until this machine has seen a session. Entries are (id, display
	/// name).
	pub known:  bool,
	pub model:  Vec<(String, String)>,
	pub mode:   Vec<(String, String)>,
	pub effort: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DelegateSupport {
	Pending,
	TooOld,
	Ready,
}

impl Session {
	fn delegate_settings(&self, host: HostId) -> Option<&Settings> {
		let host = self.host(host)?;
		if host.is_local() {
			Some(&self.settings)
		} else {
			host.prefs.as_ref()?.settings.as_ref()
		}
	}

	pub(crate) fn delegate_support(&self, host: HostId) -> DelegateSupport {
		let Some(host) = self.host(host) else {
			return DelegateSupport::Pending;
		};
		if host.is_local() {
			return DelegateSupport::Ready;
		}
		if host
			.link
			.client
			.as_ref()
			.is_some_and(|c| c.level() < crate::daemon::wire::HOST_SETTINGS_LEVEL)
		{
			return DelegateSupport::TooOld;
		}
		match &host.prefs {
			Some(prefs) if prefs.settings.is_some() => {
				if prefs.delegate_options.is_some() {
					DelegateSupport::Ready
				} else {
					DelegateSupport::TooOld
				}
			},
			_ => DelegateSupport::Pending,
		}
	}

	pub(crate) fn delegate_defaults(&self, host: HostId, agent: &str) -> DelegateDefaults {
		let Some(host) = self.host(host) else {
			return DelegateDefaults::default();
		};
		let values = if host.is_local() {
			self.settings.agents.delegate_defaults.get(agent)
		} else {
			host
				.prefs
				.as_ref()
				.and_then(|prefs| prefs.delegate_defaults.get(agent))
		};
		values.cloned().unwrap_or_default()
	}

	pub(crate) fn delegate_options(&self, host: HostId, agent: &str) -> DelegateOptions {
		let Some(host) = self.host(host) else {
			return DelegateOptions::default();
		};
		if host.is_local() {
			local_options().remove(agent).unwrap_or_default()
		} else {
			host
				.prefs
				.as_ref()
				.and_then(|p| p.delegate_options.as_ref())
				.and_then(|options| options.get(agent))
				.cloned()
				.unwrap_or_default()
		}
	}

	pub(crate) fn delegate_count(&self, host: HostId) -> usize {
		let Some(host) = self.host(host) else {
			return 0;
		};
		let values = if host.is_local() {
			&self.settings.agents.delegate_defaults
		} else {
			let Some(prefs) = host.prefs.as_ref() else {
				return 0;
			};
			&prefs.delegate_defaults
		};
		values
			.values()
			.filter(|values| **values != DelegateDefaults::default())
			.count()
	}

	/// None for local success. For a remote save, check HostPrefs.error
	/// when HostPrefs.rev reaches the returned ticket.
	pub(crate) fn save_delegate_defaults(
		&mut self,
		host: HostId,
		agent: &str,
		values: DelegateDefaults,
	) -> Result<Option<u64>, String> {
		match self.delegate_support(host) {
			DelegateSupport::Ready => {},
			DelegateSupport::TooOld => {
				return Err(stencil_i18n::tr!("core.delegate.unsupported").into_owned());
			},
			DelegateSupport::Pending => {
				return Err(stencil_i18n::tr!("core.delegate.unavailable").into_owned());
			},
		}
		values.validate(agent)?;
		let mut defaults = self
			.delegate_settings(host)
			.ok_or_else(|| stencil_i18n::tr!("core.delegate.unavailable").into_owned())?
			.agents
			.delegate_defaults
			.clone();
		if values == DelegateDefaults::default() {
			defaults.remove(agent);
		} else {
			let options = self.delegate_options(host, agent);
			// One left as it was saved may be gone by now: that keeps nobody
			// from changing the others.
			let saved = self.delegate_defaults(host, agent);
			for (value, saved, choices) in [
				(&values.model, &saved.model, &options.model),
				(&values.mode, &saved.mode, &options.mode),
				(&values.effort, &saved.effort, &options.effort),
			] {
				if let Some(value) = value
					&& Some(value) != saved.as_ref()
					&& options.known
					&& !choices.iter().any(|(id, _)| id == value)
				{
					return Err(stencil_i18n::tr!(
						"core.delegate.unavailable_value",
						agent = agent,
						value = value.as_str()
					));
				}
			}
			defaults.insert(agent.to_owned(), values);
		}
		if self.host(host).is_some_and(|h| !h.is_local()) {
			let patch = serde_json::json!({"agents": {"delegate_defaults": {
				agent: defaults.get(agent)
			}}})
			.to_string();
			let ticket = self.request_host_prefs(host, Some(patch))?;
			if let Some(prefs) = self.host_mut(host).and_then(|h| h.prefs.as_mut()) {
				match defaults.get(agent) {
					Some(val) => {
						prefs
							.delegate_defaults
							.insert(agent.to_owned(), val.clone());
					},
					None => {
						prefs.delegate_defaults.remove(agent);
					},
				}
				self.touch();
			}
			return Ok(Some(ticket));
		}
		let mut settings = self.settings.clone();
		settings.agents.delegate_defaults = defaults;
		if !self.ephemeral {
			#[cfg(native)]
			settings.save_now().map_err(|error| {
				stencil_i18n::tr!(
					"core.delegate.save_failed",
					error = stencil_i18n::Arg::display(&error)
				)
			})?;
			#[cfg(not(native))]
			settings.save(self.wakes.wake.clone()).map_err(|error| {
				stencil_i18n::tr!(
					"core.delegate.save_failed",
					error = stencil_i18n::Arg::display(&error)
				)
			})?;
		}
		self.settings = settings;
		self.saves_seen = crate::settings::publish(&self.settings);
		self.touch();
		Ok(None)
	}

	pub(crate) fn reset_delegate_defaults(
		&mut self,
		host: HostId,
		agent: &str,
	) -> Result<Option<u64>, String> {
		self.save_delegate_defaults(host, agent, DelegateDefaults::default())
	}

	/// Only `launch_task` calls this. Hand-opened agents keep their own
	/// arguments.
	pub(crate) fn delegate_command(&mut self, host: HostId, agent: &str) -> String {
		if agent == "omp" {
			return String::from(crate::settings::DEFAULT_AGENT);
		}
		if !crate::settings::agents::valid_id(agent) {
			tracing::warn!(agent, "invalid delegation agent id");
			self.out.toasts.push(crate::session::Toast {
				level: stencil_kit::ToastLevel::Warning,
				text:  stencil_i18n::tr!("core.delegate.invalid_agent").into_owned(),
				sub:   String::new(),
				pane:  None,
			});
			return String::from("tern acp");
		}
		let mut command = format!("tern acp {agent}");
		if self.delegate_support(host) == DelegateSupport::Ready
			&& self.delegate_defaults(host, agent) != DelegateDefaults::default()
		{
			command.push_str(" --delegated");
		}
		command
	}
}

/// This host's most recently observed ACP options. Never starts an agent.
pub(crate) fn local_options() -> BTreeMap<String, DelegateOptions> {
	#[cfg(desktop)]
	if let Some(dir) = crate::daemon::state_dir() {
		return tern_acpchat::delegate_options::read_all(&dir.join("acp"))
			.into_iter()
			.map(|(id, options)| {
				(id, DelegateOptions {
					known:  options.known,
					model:  options.model,
					mode:   options.mode,
					effort: options.effort,
				})
			})
			.collect();
	}
	BTreeMap::new()
}

#[cfg(all(test, desktop))]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::{
		daemon::wire::{HOST_SETTINGS_LEVEL, Request, VERSION},
		session::hosts::LOCAL,
	};

	fn session() -> Session {
		Session::new(Settings::default(), std::env::temp_dir(), true)
	}

	fn values(model: &str) -> DelegateDefaults {
		DelegateDefaults { model: Some(model.to_owned()), ..DelegateDefaults::default() }
	}

	#[test]
	fn delegate_defaults_local_save_restore_and_count() {
		let mut s = session();
		assert_eq!(s.delegate_support(LOCAL), DelegateSupport::Ready);
		assert!(!s.delegate_options(LOCAL, "never-started-agent").known);
		s.save_delegate_defaults(LOCAL, "codex", values("gpt-5"))
			.unwrap();
		assert_eq!(s.delegate_count(LOCAL), 1);
		assert_eq!(s.delegate_defaults(LOCAL, "codex"), values("gpt-5"));
		s.reset_delegate_defaults(LOCAL, "codex").unwrap();
		assert_eq!(s.delegate_count(LOCAL), 0);
		assert!(!s.settings.agents.delegate_defaults.contains_key("codex"));
	}

	#[test]
	fn delegate_defaults_remote_save_restore_and_failures_use_target_settings() {
		let mut s = session();
		let host = s.stage_host("tester@windows-box").unwrap();
		let sent = s.test_attach_recording_client(host, VERSION);
		assert_eq!(s.delegate_support(host), DelegateSupport::Pending);
		let response = json!({"agents": {"delegate_defaults": {"codex": {"model": "target-model"}}}, "delegate_options": {"codex": {"known": true, "model": [["target-model", "Target model"]]}}});
		s.test_hear_host_prefs(host, &response.to_string(), String::new());
		assert_eq!(s.delegate_support(host), DelegateSupport::Ready);
		s.settings
			.agents
			.delegate_defaults
			.insert("codex".into(), values("window-model"));
		assert_eq!(s.delegate_command(host, "codex"), "tern acp codex --delegated");
		assert_eq!(s.delegate_options(host, "codex").model[0].1, "Target model");
		assert!(!s.delegate_options(host, "never-started-agent").known);
		assert!(
			s.save_delegate_defaults(host, "codex", values("gone"))
				.is_err()
		);
		assert!(sent.lock().is_empty());
		let ticket = s
			.save_delegate_defaults(host, "codex", values("target-model"))
			.unwrap()
			.unwrap();
		assert!(
			matches!(&sent.lock()[0], Request::HostSettings { patch: Some(patch) } if serde_json::from_str::<serde_json::Value>(patch).unwrap()["agents"]["delegate_defaults"]["codex"]["model"] == "target-model")
		);
		s.test_hear_host_prefs(host, &response.to_string(), "Read-only settings file".into());
		let prefs = s.host(host).unwrap().prefs.as_ref().unwrap();
		assert!(prefs.rev >= ticket);
		assert_eq!(prefs.error.as_deref(), Some("Read-only settings file"));
		s.reset_delegate_defaults(host, "codex").unwrap();
		assert!(
			matches!(&sent.lock()[1], Request::HostSettings { patch: Some(patch) } if serde_json::from_str::<serde_json::Value>(patch).unwrap()["agents"]["delegate_defaults"] == json!({"codex":null}))
		);
		s.test_hear_host_prefs(
			host,
			r#"{"delegate_options":{},"agents":{"delegate_defaults":{}}}"#,
			String::new(),
		);
		assert_eq!(s.delegate_count(host), 0);
		assert_eq!(s.delegate_defaults(LOCAL, "codex"), values("window-model"));
	}

	#[test]
	fn delegate_defaults_a_saved_value_gone_since_keeps_nothing_else_from_saving() {
		let mut s = session();
		let host = s.stage_host("tester@devbox").unwrap();
		let sent = s.test_attach_recording_client(host, VERSION);
		let response = json!({
			"agents": {"delegate_defaults": {"codex": {"model": "retired", "mode": "read-only"}}},
			"delegate_options": {"codex": {"known": true,
				"model": [["current", "Current"]],
				"mode": [["read-only", "Read only"], ["auto", "Auto"]],
				"effort": [["high", "High"]]}}
		});
		s.test_hear_host_prefs(host, &response.to_string(), String::new());
		// A draft in the settings screen is not what is saved.
		let prefs = s.host_mut(host).unwrap().prefs.as_mut().unwrap();
		let draft = &mut prefs.settings.as_mut().unwrap().agents.delegate_defaults;
		draft.insert("codex".into(), values("typed"));
		assert!(
			s.save_delegate_defaults(host, "codex", values("typed"))
				.is_err()
		);
		let saved = |mode: &str, effort: Option<&str>| DelegateDefaults {
			model:  Some("retired".into()),
			mode:   Some(mode.into()),
			effort: effort.map(str::to_owned),
		};
		for wrong in [saved("gone", None), saved("auto", Some("extreme")), DelegateDefaults {
			model: Some("retired-too".into()),
			..saved("auto", None)
		}] {
			assert!(s.save_delegate_defaults(host, "codex", wrong).is_err());
		}
		assert!(sent.lock().is_empty());
		s.save_delegate_defaults(host, "codex", saved("auto", Some("high")))
			.unwrap();
		let sent = sent.lock();
		let [Request::HostSettings { patch: Some(patch) }] = &sent[..] else {
			panic!("{sent:?}");
		};
		let patch: serde_json::Value = serde_json::from_str(patch).unwrap();
		assert_eq!(
			patch["agents"]["delegate_defaults"]["codex"],
			json!({"model": "retired", "mode": "auto", "effort": "high"})
		);
	}

	#[test]
	fn delegate_defaults_older_daemons_are_detected() {
		let mut s = session();
		let host = s.stage_host("old-host").unwrap();
		s.test_attach_recording_client(host, HOST_SETTINGS_LEVEL - 1);
		assert_eq!(s.delegate_support(host), DelegateSupport::TooOld);
		s.test_attach_recording_client(host, VERSION);
		s.test_hear_host_prefs(host, "{}", String::new());
		assert_eq!(s.delegate_support(host), DelegateSupport::TooOld);
		assert!(
			s.save_delegate_defaults(host, "codex", values("model"))
				.is_err()
		);
		assert!(!s.delegate_options(host, "codex").known);
	}

	#[test]
	fn delegate_defaults_values_never_enter_commands() {
		let mut s = session();
		for input in [
			"claude-opus-5-6[1m]",
			"a b",
			"a'b",
			"a\"b",
			"中文",
			"--",
			"$(whoami)",
			"%PATH%",
			"a&b",
			"a,b",
		] {
			let defaults = DelegateDefaults {
				model:  Some(input.into()),
				mode:   Some(input.into()),
				effort: Some(input.into()),
			};
			s.save_delegate_defaults(LOCAL, "codex", defaults.clone())
				.unwrap();
			assert_eq!(s.delegate_defaults(LOCAL, "codex"), defaults);
			assert_eq!(s.delegate_command(LOCAL, "codex"), "tern acp codex --delegated");
			let id = s.new_agent(std::env::temp_dir(), "tern acp codex".into(), None);
			assert_eq!(s.pane(id).unwrap().agent.command.as_deref(), Some("tern acp codex"));
		}
		for input in ["", " ", "a\nb", "a\rb", "a\tb", "a\0b", "a\u{7f}b", &"x".repeat(4097)] {
			assert!(
				s.save_delegate_defaults(LOCAL, "codex", values(input))
					.is_err()
			);
		}
	}

	#[test]
	fn delegate_defaults_marker_requires_ready_host_and_nonempty_defaults() {
		let mut s = session();
		assert_eq!(s.delegate_command(LOCAL, "codex"), "tern acp codex");
		s.settings
			.agents
			.delegate_defaults
			.insert("codex".into(), values("configured"));
		assert_eq!(s.delegate_command(LOCAL, "codex"), "tern acp codex --delegated");
		assert_eq!(s.delegate_command(LOCAL, "claude"), "tern acp claude");
		assert_eq!(s.delegate_command(LOCAL, "omp"), "omp");
		let host = s.stage_host("target").unwrap();
		s.test_attach_recording_client(host, VERSION);
		assert_eq!(s.delegate_command(host, "codex"), "tern acp codex");
		s.test_hear_host_prefs(
			host,
			r#"{"agents":{"delegate_defaults":{"codex":{"model":"configured"}}}}"#,
			String::new(),
		);
		assert_eq!(s.delegate_support(host), DelegateSupport::TooOld);
		assert_eq!(s.delegate_command(host, "codex"), "tern acp codex");
		s.test_hear_host_prefs(
			host,
			r#"{"agents":{"delegate_defaults":{"codex":{"model":"configured"}}},"delegate_options":{}}"#,
			String::new(),
		);
		assert_eq!(s.delegate_command(host, "codex"), "tern acp codex --delegated");
		s.reset_delegate_defaults(LOCAL, "codex").unwrap();
		assert_eq!(s.delegate_command(LOCAL, "codex"), "tern acp codex");
	}
}
