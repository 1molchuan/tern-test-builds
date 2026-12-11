//! The window's per-frame pass over its panes and hosts ([`Session::poll`]).

use super::*;

/// What [`Session::poll`] changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polled {
	/// Nothing.
	Nothing,
	/// Only panes' screens: output without events, exits or other state.
	Screens,
	/// The session's state (and maybe screens too).
	State,
}

impl Session {
	/// Parses queued output of every pane, handles what the programs asked
	/// for and notices exits; says what changed.
	pub fn poll(&mut self) -> Polled {
		let _span = tracing::trace_span!("session_poll", panes = self.panes.len()).entered();
		#[cfg(native)]
		let daemon_changed =
			self.poll_attempts() | self.apply_daemon() | self.poll_plugins() | self.poll_prompts();
		#[cfg(wasm)]
		let daemon_changed = self.apply_daemon() | self.poll_prompts();
		self.flush_canvas();
		let heard = self.plugin.events.len();
		// A window out of sight shows none of its panes: frames stop, so
		// their screens acknowledge program frames as they apply them.
		let visible: Vec<u64> = if self.window_shown {
			self.visible()
		} else {
			Vec::new()
		};
		let focus = self.window_focused.then(|| self.focus_id()).flatten();
		let clock = self.surface_clock();
		let mut changed = daemon_changed;
		let mut screens = false;
		let mut exits = Vec::new();
		// Agent turns that ended: pane, how.
		let mut turn_ends = Vec::new();
		let mut toasts = Vec::new();
		let mut clipboard = None;
		let mut primary = None;
		enum AlertChange {
			New(u64, Alert, Option<String>),
			Refresh(u64, Alert, String),
		}
		let mut alerts = Vec::new();
		let held = self.held_hosts();
		let clipboard_policy = self.settings.clipboard_policy();
		let hyperlinks = self.settings.hyperlinks != Permission::Deny;
		#[cfg(native)]
		let parsed = self.parse_wake();
		for pane in &mut self.panes {
			let Some(term) = pane.term.as_mut() else {
				continue;
			};
			if held.contains(&hosts::host_of(pane.id)) {
				continue;
			}
			term.set_surface_clock(clock);
			#[cfg(native)]
			if let Some(wake) = &parsed {
				term.parse_in_background(wake.clone());
			}
			term.set_visible(visible.contains(&pane.id));
			let screen = term.screen_mut();
			screen.set_clipboard_policy(clipboard_policy);
			screen.set_allow_hyperlinks(hyperlinks);
			let listened = term.screen().surfaces().listening();
			screens |= term.pump();
			let events = term.events();
			let seen = focus == Some(pane.id);
			#[cfg(native)]
			let local = hosts::on_this_machine(hosts::host_of(pane.id));
			// A streamed surface frame (not the command's first surface) is
			// the pane's screen alone unless it changed what other views
			// read of the surfaces (below); every other event is state.
			let mut streamed = false;
			use shell_events::{HandleVar, ShellEvent};
			for event in events {
				let classified = shell_events::classify_event(event);
				if matches!(classified, ShellEvent::SurfaceChanged(_))
					&& (pane.surfaced || !term.screen().surfaces().listening())
				{
					streamed = true;
					continue;
				}
				changed = true;
				match classified {
					ShellEvent::HandleVar(var) => {
						let cleared_omp = matches!(var, HandleVar::OmpSession(None));
						pane.commands.handles.apply_var(var);
						if cleared_omp {
							pane.agent.listed_omp_session = None;
						}
					},
					ShellEvent::Bell => {
						pane.signals.bells += 1;
						if !seen {
							alerts.push(AlertChange::New(pane.id, Alert::Bell, None));
						}
					},
					ShellEvent::TitleChanged { title } => {
						self
							.plugin
							.events
							.push(crate::plugins::Event::Title { pane: pane.id, title: title.clone() });
						pane.title = title;
					},
					ShellEvent::CwdChanged { path, host } => {
						pane.dir.reported = true;
						let Some(path) = path else {
							continue;
						};
						let at = hosts::host_of(pane.id);
						pane.dir.host = host.filter(|h| !hosts::names_machine_of(&self.hosts, at, h));
						self.plugin.events.push(crate::plugins::Event::Cwd {
							pane: pane.id,
							path: path.to_string_lossy().into_owned(),
						});
						// A new directory is read as it comes into sight
						// (`watch_git` below).
						pane.dir.path = path;
						self.prompts.observe(pane.id, &pane.dir.path, None, false);
					},
					ShellEvent::BridgeReady(ready) => {
						let dialect = stencil_term::ShellDialect::parse_name(&ready.shell)
							.or_else(|| pane.bridge.as_ref().map(|b| b.dialect))
							.unwrap_or(stencil_term::ShellDialect::Zsh);
						let mut defs = pane.bridge.as_ref().map_or_default(|b| b.defs.clone());
						if let Some(aliases) = &ready.aliases {
							defs.aliases = aliases.clone();
						}
						if let Some(wrappers) = &ready.wrappers {
							defs.wrappers = wrappers.clone();
						}
						if !ready.cwd.is_empty() {
							pane.dir.reported = true;
							pane.dir.path = PathBuf::from(&ready.cwd);
						}
						let shell_state = shell_events::shell_state_from_ready(&ready);
						self
							.prompts
							.observe(pane.id, &pane.dir.path, Some(shell_state), true);
						pane.bridge = Some(BridgeState { dialect, last_ready: ready, defs });
						self.out.completions.push(Completing::Moved(pane.id));
					},
					ShellEvent::BridgeCompletion(comp) => {
						self.out.bridge_completions.push((pane.id, comp));
					},
					ShellEvent::CommandStarted { cmdline } => {
						pane.commands.handles.command_started();
						self.out.completions.push(Completing::Moved(pane.id));
						self
							.plugin
							.events
							.push(crate::plugins::Event::CommandStarted {
								pane: pane.id,
								line: cmdline.clone(),
							});
						pane.commands.generation = pane
							.commands
							.generation
							.checked_add(1)
							.expect("shell command generation exhausted");
						pane.commands.running =
							Some(Running { line: cmdline, started: stencil_time::clock::instant() });
						pane.commands.run_mark =
							Some((stencil_time::clock::now(), term.screen().command_row()));
						pane.surfaced = false;
						pane.commands.reports = false;
					},
					ShellEvent::SurfaceChanged(_)
						if !pane.surfaced && term.screen().surfaces().listening() =>
					{
						pane.surfaced = true;
						// The command's first surface: the title so far is the
						// shell's (zsh's preexec sets the command line), so the
						// surface's own title stands in until the program sets
						// one. A screen restored with open surfaces had them
						// before this window saw the command start.
						if !listened {
							pane.title.clear();
						}
					},
					ShellEvent::CommandFinished { exit_status, .. } => {
						let _ = pane.commands.handles.command_finished();
						self.out.completions.push(Completing::Moved(pane.id));
						// A program that died mid-work leaves its progress up.
						pane.commands.reports = false;
						pane.signals.progress = None;
						let Some(run) = pane.commands.running.take() else {
							continue;
						};
						// The command may have committed, staged or checked out.
						#[cfg(native)]
						if local {
							self.git.refresh(&pane.dir.path);
							#[cfg(hosts)]
							{
								// It may also have made or removed a checkout.
								self.checkout_epoch += 1;
								if let Some(root) = crate::gitinfo::root_of(&pane.dir.path) {
									self.repos.refresh(&stencil_git::repos::Place::local(root));
								}
							}
						}
						// On another host: the repository found holding the
						// directory there; a directory found outside one is
						// looked at again, as the command may have made one.
						if !hosts::runs_git_here(hosts::host_of(pane.id)) {
							use stencil_git::{repo::RepoSession, repos::Place};
							let dir = Place::new(hosts::host_of(pane.id), pane.dir.path.clone());
							self.repos.retry(&dir);
							if let Some(root) = self.repos.holding(&dir).map(RepoSession::location) {
								self.repos.refresh(&root);
							}
						}
						let took = stencil_time::clock::since(run.started);
						self
							.plugin
							.events
							.push(crate::plugins::Event::CommandFinished {
								pane:    pane.id,
								line:    run.line.clone(),
								status:  exit_status,
								took_ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
							});
						if took >= LONG_COMMAND && !seen {
							let detail = crate::inbox::done_detail(&run.line, exit_status, Some(took));
							alerts.push(AlertChange::New(pane.id, Alert::Done(exit_status), Some(detail)));
							toasts.push(finished_toast(pane.id, &run.line, exit_status, took));
						}
						pane.commands.finished = Some(pane.commands.generation);
						pane.commands.ran.push_front(Ran {
							line: run.line.clone(),
							status: exit_status,
							took,
							at: stencil_time::clock::now(),
							row: pane.commands.run_mark.take().and_then(|(_, row)| row),
						});
						pane.commands.ran.truncate(RAN);
						pane.commands.last = Some(Finished { line: run.line, status: exit_status, took });
					},
					ShellEvent::Notification(n) => {
						let shown = self.settings.notifications
							&& !self
								.filters
								.drops(&self.settings.notification_filters, &n, &mut toasts);
						if !shown {
							continue;
						}
						// A program reporting its status says when it waits
						// or finished (`Event::Status`), which its banner
						// announces: its notices would only repeat that.
						let Some(state) = AttentionState::of_notice(term.screen()) else {
							continue;
						};
						let (text, sub) = attention::notice_text(n);
						if let Some(alert) = state.alert().filter(|_| !seen) {
							let detail = attention::notice_line(&text, &sub);
							alerts.push(AlertChange::New(pane.id, alert, Some(detail)));
						}
						toasts.push(Toast { level: ToastLevel::Info, text, sub, pane: Some(pane.id) });
					},
					ShellEvent::Other(Event::Progress { state, percent }) => {
						pane.signals.progress =
							(state != ProgressState::Unset).then_some((state, percent));
						pane.commands.reports = true;
					},
					ShellEvent::Resume(_) => {},
					ShellEvent::Status(Update { record, entered }) => {
						pane.commands.reports |= record.is_some();
						let (state, msg) = record.map_or_default(|r| {
							let state = r.state;
							let text = attention::status_text(r);
							(Some(state), (!text.is_empty()).then_some(text))
						});
						if !entered {
							if let Some(alert) = AttentionState::of(state).alert().filter(|_| !seen) {
								alerts.push(AlertChange::Refresh(pane.id, alert, msg.unwrap_or_default()));
							}
							continue;
						}
						pane.signals.since = state.map(|_| stencil_time::clock::now());
						if state.is_some_and(State::under_way) {
							// The agent took up the prompt handed to it.
							if pane.agent.prompt.is_none() {
								pane.agent.pending = false;
							}
						} else if !pane.agent.pending {
							// Carly's turn ends when the agent leaves work
							// after taking her prompt.
							pane.agent.carly_turn = false;
						}
						if state == Some(State::Done) {
							pane.signals.turns += 1;
						}
						let end = match state {
							Some(State::Done) => Some(TurnEnd::Done),
							Some(State::Error) => Some(TurnEnd::Failed),
							_ => None,
						};
						// The turn's tools may have committed, staged or
						// checked out.
						#[cfg(native)]
						if local && end.is_some() {
							self.git.refresh(&pane.dir.path);
						}
						// With a prompt waiting, the agent is about to work
						// again: the turn that ended is not the one asked for.
						if let Some(end) = end
							&& pane.agent.prompt.is_none()
							&& !pane.agent.pending
						{
							turn_ends.push((pane.id, end));
						}
						let alert = AttentionState::of(state).alert();
						if let Some(alert) = alert.filter(|_| !seen) {
							alerts.push(AlertChange::New(pane.id, alert, msg));
						}
					},
					// Only Linux has a primary selection.
					ShellEvent::Other(Event::ClipboardWrite { target, data })
						if target == ClipboardTarget::Clipboard || cfg!(target_os = "linux") =>
					{
						let (mut text, mut html, mut custom) = (None, None, Vec::new());
						for (mime, bytes) in data {
							if mime.starts_with("text/plain") && text.is_none() {
								text = String::from_utf8(bytes).ok();
							} else if mime.starts_with("text/html") && html.is_none() {
								html = String::from_utf8(bytes).ok();
							} else if mime == stencil_surface::OMP_RICHTEXT_MIME
								&& !custom
									.iter()
									.any(|(kind, _)| kind == stencil_surface::OMP_RICHTEXT_FLAVOR)
							{
								custom.push((stencil_surface::OMP_RICHTEXT_FLAVOR.to_owned(), bytes));
							}
						}
						let clip = (text.is_some() || html.is_some() || !custom.is_empty())
							.then(|| Clip { text: text.unwrap_or_default(), html, custom });
						// A write already under way when the setting turned
						// to Never still arrives.
						match (self.settings.clipboard_write, clip, target) {
							(Permission::Allow, clip @ Some(_), ClipboardTarget::Clipboard) => {
								clipboard = clip;
							},
							(Permission::Allow, Some(clip), ClipboardTarget::PrimarySelection) => {
								primary = Some(clip.text);
							},
							(Permission::Ask, Some(clip), _) => {
								self.out.copy_asks.push((pane.id, target, clip));
							},
							_ => {},
						}
					},
					ShellEvent::ClipboardRead(request) => {
						term.respond(|s| s.clipboard_read_denied(&request));
					},
					ShellEvent::ClipboardPermission(request) => {
						term
							.respond(|s| s.resolve_clipboard_permission(&request, PermissionAnswer::Deny));
					},
					// Only the window showing the focused pane answers (the
					// daemon never does); unanswered, the widget falls back to
					// the shell's own listing.
					ShellEvent::Other(Event::Completion(request))
						if seen && self.settings.native_completion =>
					{
						term.write(&stencil_term::completion::ack(request.id));
						self
							.out
							.completions
							.push(Completing::Asked { pane: pane.id, request });
					},
					ShellEvent::Other(Event::CompletionEnded(id)) if seen => {
						self
							.out
							.completions
							.push(Completing::Ended { pane: pane.id, id });
					},
					ShellEvent::Other(Event::CompletionFound(found)) if seen => {
						self
							.out
							.completions
							.push(Completing::Found { pane: pane.id, found });
					},
					ShellEvent::TransferRequest(request) => {
						term.respond(|s| s.permit_transfer(&request.id, false));
					},
					ShellEvent::Other(Event::MediaNamed(named)) => {
						self.out.named_media.push((pane.id, named));
					},
					ShellEvent::CloseNotification(_)
					| ShellEvent::SurfaceChanged(_)
					| ShellEvent::Other(_) => {},
				}
			}
			if streamed {
				if pane.surface_facts.as_ref().is_some_and(|f| f.holds(term)) {
					screens = true;
				} else {
					pane.surface_facts = Some(SurfaceFacts::of(term));
					changed = true;
				}
			}
			if let Some(status) = term.exit_status() {
				term.screen_mut().close_live_surfaces();
				term.screen_mut().program_exited();
				pane.ended = pane.term.take();
				pane.commands.running = None;
				pane.title.clear();
				pane.signals.progress = None;
				exits.push((pane.id, status));
				changed = true;
			}
		}
		screens |= self.pump_mirrors(&visible, &held, clock);
		for (pane, end) in turn_ends {
			// Only an agent's turns: other programs report status too.
			if self.pane(pane).is_some_and(Pane::is_agent) {
				self
					.plugin
					.events
					.push(crate::plugins::Event::AgentFinished { pane, end });
			}
		}
		changed |= crate::plugins::ops::agents::poll(self);
		self.hook_here(heard, &exits);
		screens |= self.retry_lens_views(Instant::now());
		for (id, status) in exits {
			tracing::debug!(id, status, "pane program exited");
			if self.pane(id).is_some_and(Pane::is_agent) {
				self
					.plugin
					.events
					.push(crate::plugins::Event::AgentFinished { pane: id, end: TurnEnd::Exited });
			}
			if self.end_session_on_success(id, status) {
				continue;
			}
			let kept = self.keeps_open(id);
			// In sight (drawn in the window that has the keys), the pane's own
			// card says how it ended: a toast would say it twice.
			let in_sight = status != 0 && self.window_focused && self.drawn(id);
			if status == 0 && !kept {
				self.close_pane(id);
			} else if let Some(place) = self.pane(id).map(|p| self.place(p).label)
				&& let Some(pane) = self.pane_mut(id)
			{
				pane.exited = Some(status);
				pane.agent.prompt = None;
				pane.agent.pending = false;
				pane.agent.error = None;
				pane.agent.carly_turn = false;
				// A kept-open pane whose program succeeded just stays to be read.
				if status == 0 {
					continue;
				}
				if focus != Some(id) {
					alerts.push(AlertChange::New(
						id,
						Alert::Exited(status),
						Some(crate::inbox::exited_detail(status, &place)),
					));
				}
				if in_sight {
					continue;
				}
				let what = if pane.plugin.is_some() {
					"Block"
				} else {
					"Shell"
				};
				toasts.push(Toast {
					level: ToastLevel::Error,
					text:  stencil_i18n::tr!(
						"cli.session_poll.exited_with",
						what = stencil_i18n::Arg::display(&what),
						status = stencil_i18n::Arg::display(&status),
					),
					sub:   place,
					pane:  Some(id),
				});
			}
		}
		for change in alerts {
			match change {
				AlertChange::New(id, alert, detail) => {
					let detail = detail
						.or_else(|| self.pane(id).map(Pane::label))
						.unwrap_or_default();
					self.record(id, alert, detail);
				},
				AlertChange::Refresh(id, alert, detail) => self.inbox.refresh(id, alert, detail),
			}
		}
		if clipboard.is_some() {
			self.out.clipboard = clipboard;
		}
		if primary.is_some() {
			self.out.primary = primary;
		}
		#[cfg(native)]
		if let Some(error) = crate::settings::save_failure() {
			toasts.push(unsaved_toast(error));
			changed = true;
		}
		self.out.toasts.extend(toasts);
		// Routed windows drain git independently; headless sessions still
		// get every result through this full poll.
		let git_changed = self.wakes.woken.is_none() && self.poll_git();
		changed |= git_changed;
		changed |= self.themes.poll();
		#[cfg(desktop)]
		{
			changed |= self.agents.poll();
		}
		self.release_screens();
		#[cfg(native)]
		self.poll_backlog_later();
		if changed {
			if !git_changed {
				self.touch();
			}
			Polled::State
		} else if screens {
			Polled::Screens
		} else {
			Polled::Nothing
		}
	}
}
