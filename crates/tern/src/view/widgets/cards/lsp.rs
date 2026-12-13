//! Language Server widget: the focused file's server and its controls.

use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, Ui, ui};

use super::{Card, Cx, Tern};
use crate::view::{
	commands::Command,
	file::lsp::{Status, focused_server, restart},
	prefs::{self, Page},
};

/// The focused source file's language server card.
pub fn card() -> Box<dyn Card> {
	Box::new(ServerCard {
		nodes:   None,
		state:   Status::Off,
		enabled: false,
		online:  false,
		facts:   Default::default(),
		error:   String::new(),
	})
}

struct ServerCard {
	nodes:   Option<Nodes>,
	state:   Status,
	enabled: bool,
	online:  bool,
	facts:   [String; 4],
	error:   String,
}

struct Nodes {
	state:   NodeId,
	facts:   [NodeId; 4],
	hint:    NodeId,
	failure: NodeId,
	error:   NodeId,
	restart: NodeId,
	enable:  NodeId,
	disable: NodeId,
}

/// Keep retained strings without allocating on unchanged widget syncs.
fn update(slot: &mut String, text: &str) -> bool {
	if slot == text {
		return false;
	}
	text.clone_into(slot);
	true
}

impl Card for ServerCard {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let Some(s) = focused_server(cx.app) else {
			// The face is blank; cards::give closes it without painting.
			return false;
		};
		let mut changed = self.nodes.is_none()
			|| self.state != s.state
			|| self.enabled != s.enabled
			|| self.online != s.online;
		self.state = s.state;
		self.enabled = s.enabled;
		self.online = s.online;
		let host = cx
			.app
			.session
			.host(s.host)
			.map_or("Unknown host", |h| h.name.as_str());
		for (slot, text) in self.facts.iter_mut().zip([
			host,
			s.language,
			s.server.unwrap_or("Not reported"),
			s.workspace.unwrap_or("Not reported"),
		]) {
			changed |= update(slot, text);
		}
		changed | update(&mut self.error, s.error.unwrap_or_default().trim())
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let n = self.nodes.get_or_insert_with(|| mount(ui, body));
		let state = self.state;
		ui.set_text(n.state, state.label());
		for (value, text) in n.facts.into_iter().zip(&self.facts) {
			ui.set_text(value, text);
			ui.set_attr(value, "title", text.clone());
		}
		let hint = match state {
			Status::Off if self.enabled => {
				"Disabled in server overrides. Change the override in Settings."
			},
			_ if !self.online => "Reconnect the host to manage this server.",
			Status::Waiting => "Waiting for the host to report server status.",
			_ => "",
		};
		ui.set_text(n.hint, hint);
		ui.set_attr(n.hint, "hidden", hint.is_empty());
		ui.set_text(n.error, &self.error);
		ui.set_attr(n.failure, "hidden", self.error.is_empty());
		ui.set_text(n.restart, match state {
			Status::Stopped => "Start server",
			Status::Waiting | Status::Error => "Retry server",
			_ => "Restart server",
		});
		ui.set_attr(n.restart, "hidden", !self.online || !self.enabled || state == Status::Off);
		ui.set_attr(n.enable, "hidden", self.enabled);
		ui.set_attr(n.disable, "hidden", !self.enabled);
	}
}

fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Nodes {
	let head = ui!(ui, body =>
		<div class="wgc-head">
			<span class="wgc-ico" aria-hidden="true"><i:code/></span>
			<span class="wgc-title">"Language server"</span>
			<span ref=state class="wgc-meta wgc-lsp-state" role="status"/>
		</div>
	);
	let rows = ui!(ui, body => <div class="wgc-sec wgc-lsp-facts"/>).root;
	let hint = ui!(ui, body => <div class="wgc-empty"/>).root;
	let failure = ui!(ui, body =>
		<div class="wgc-sec">
			<div class="wgc-row"><span class="wgc-k">"Server error"</span>
				<button ref=copy class="wgc-btn wgc-lsp-copy"><i:copy/>"Copy error"</button>
			</div>
			<div ref=error class="wgc-lsp-error"/>
		</div>
	);
	let m = ui!(ui, body =>
		<div class="wgc-foot">
			<button ref=enable class="wgc-btn wgc-lsp-enable" title="Enable language servers for all files">"Enable servers"</button>
			<button ref=restart class="wgc-btn wgc-lsp-restart"/>
			<button ref=settings class="wgc-btn wgc-lsp-settings" title="Open language server settings">"Settings…"</button>
			<button ref=disable class="wgc-btn wgc-lsp-disable" title="Disable language servers for all files">"Disable servers"</button>
		</div>
	);
	let facts = ["Host", "Language", "Server", "Workspace"].map(|label| {
		ui!(ui, rows => <div class="wgc-row"><span class="wgc-k">{label}</span><span ref=value class="wgc-v"/></div>).value
	});
	for (button, enabled) in [(m.enable, false), (m.disable, true)] {
		ui.on(button, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			if focused_server(app).is_some_and(|s| s.enabled == enabled) {
				Command::ToggleLsp.run(app);
			}
		});
	}
	ui.on(m.restart, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if let Some(server) =
			focused_server(app).filter(|s| s.enabled && s.online && s.state != Status::Off)
		{
			restart(app, Some(server.block));
		}
	});
	ui.on(failure.copy, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if let Some(error) = focused_server(app)
			.and_then(|s| s.error)
			.filter(|e| !e.trim().is_empty())
		{
			let error = error.to_owned();
			app.ui.copy(error);
		}
	});
	ui.on(m.settings, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		super::close(app);
		prefs::open(app, Some(Page::Files));
	});
	Nodes {
		state: head.state,
		facts,
		hint,
		failure: failure.root,
		error: failure.error,
		restart: m.restart,
		enable: m.enable,
		disable: m.disable,
	}
}
