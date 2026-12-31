//! The page of the agent's MCP servers: those in each of its files, turned on
//! and off or taken out there, and a new one from what its documentation says
//! to paste.

use std::path::Path;

use stencil_acp::mcp;
use stencil_i18n::tr;
use tern_sdk::ui::{self, Control, PrefsRow};

use super::{
	Listed, Settings, option,
	rows::{Group, REMOVE, on_off, sure},
	schema::Words,
	scope_choice, scope_name,
};
use crate::overlays::panel::short;

/// The row that adds a server.
pub(super) const ADD: &str = "mcp-add";
/// What the row of a server is called before the place of its file in
/// [`Settings::servers`] and its name.
pub(super) const SERVER: &str = "mcp:";
/// What the row of a file of servers is called before its place.
pub(super) const SERVERS: &str = "mcp-file:";
/// The same of one that can't be read.
pub(super) const BROKEN: &str = "mcp-broken:";

impl Listed {
	/// Whether the user may edit `path`, which it is read from: not the agent's
	/// own state.
	pub(super) fn opens(&self, path: &Path) -> bool {
		self.source.plain || self.source.path != path
	}
}

impl Settings {
	/// The file a new server goes to: the picked scope's, else the first.
	fn adds_to(&self) -> Option<&Listed> {
		self
			.servers
			.iter()
			.find(|listed| listed.source.scope == self.scope)
			.or_else(|| self.servers.first())
	}

	/// The server of row `row` and its file.
	fn server(&self, row: &str) -> Option<(&mcp::Source, &mcp::Server)> {
		let (place, name) = row.strip_prefix(SERVER)?.split_once(':')?;
		let listed = self.servers.get(place.parse::<usize>().ok()?)?;
		let server = listed.found.iter().find(|server| server.name == name)?;
		Some((&listed.source, server))
	}

	fn server_row(&self, place: usize, source: &mcp::Source, server: &mcp::Server) -> PrefsRow {
		let id = format!("{SERVER}{place}:{}", server.name);
		let removing = self.removing.as_deref() == Some(&id);
		let state = |on: bool| if on { "on" } else { "off" };
		let mut options = vec![option(state(server.on), on_off(server.on))];
		if source.turns() {
			let other = option(state(!server.on), on_off(!server.on));
			options.insert(usize::from(server.on), other);
		}
		options.push(option(REMOVE, tr!("settings.remove")));
		let failed = self.failed.as_ref().filter(|(row, _)| *row == id);
		PrefsRow {
			id,
			label: Some(server.name.clone()),
			hint: Some(server.summary()),
			warning: if removing {
				Some(tr!("settings.remove_from", file = short(&source.path)))
			} else {
				failed.map(|(_, error)| error.clone())
			},
			control: Some(if removing {
				sure()
			} else {
				Control::Choice {
					value: state(server.on).to_owned(),
					options,
					style: Some(ui::ChoiceStyle::Menu),
					mono: None,
				}
			}),
			..PrefsRow::default()
		}
	}

	/// The servers of each file under its scope, and the row that adds one.
	pub(super) fn server_groups(&self) -> Vec<Group> {
		let words = Words("settings");
		let mut groups: Vec<Group> = Vec::new();
		for (place, listed) in self.servers.iter().enumerate() {
			let source = &listed.source;
			let mut rows: Vec<_> = listed
				.found
				.iter()
				.map(|server| self.server_row(place, source, server))
				.collect();
			if let Some(error) = &listed.error {
				let (id, name) = (format!("{BROKEN}{place}"), scope_name(source.scope));
				let mut row = self.file_row(id, name, &listed.broken, Some(error));
				row.control = row.control.filter(|_| listed.opens(&listed.broken));
				rows.push(row);
			}
			let id = source.scope.id();
			match groups.iter_mut().find(|group| group.id == id) {
				Some(group) => group.rows.extend(rows),
				None => groups.push(Group {
					id: id.to_owned(),
					title: Some(words.name("s", id)),
					hint: None,
					rows,
				}),
			}
		}
		let mut scopes: Vec<_> = self
			.servers
			.iter()
			.map(|listed| listed.source.scope)
			.collect();
		scopes.dedup();
		let to = self.adds_to();
		let mut rows = Vec::new();
		if scopes.len() > 1 {
			let options = scopes
				.iter()
				.map(|scope| option(scope.id(), words.name("s", scope.id())))
				.collect();
			rows.extend(to.map(|to| scope_choice(to.source.scope, &to.source.path, options)));
		}
		rows.push(PrefsRow {
			id: ADD.to_owned(),
			label: Some(tr!("settings.add_server").into_owned()),
			warning: self
				.failed
				.as_ref()
				.filter(|(row, _)| row == ADD)
				.map(|(_, error)| error.clone()),
			control: Some(Control::Text {
				value:       String::new(),
				placeholder: Some(tr!("settings.add_server_like").into_owned()),
				secret:      None,
				mono:        None,
			}),
			..PrefsRow::default()
		});
		groups.push(Group {
			id: "mcp-new".to_owned(),
			title: Some(tr!("settings.new_server").into_owned()),
			hint: None,
			rows,
		});
		groups
	}

	/// Adds the server `text` describes; what is wrong with it otherwise,
	/// the text still there to correct.
	pub(super) fn add_server(&mut self, text: &str) {
		if text.trim().is_empty() {
			return;
		}
		let Some(to) = self.adds_to() else {
			return;
		};
		let added = mcp::New::parse(text).and_then(|new| to.source.add(&new));
		self.written |= added.is_ok();
		self.failed = added.err().map(|error| {
			self.type_in(ADD, text);
			(ADD.to_owned(), error.to_string())
		});
		self.reload();
	}

	/// Runs `change` on the server of row `row` and shows what came of it.
	pub(super) fn change_server(
		&mut self,
		row: &str,
		change: impl FnOnce(&mcp::Source, &mcp::Server) -> Result<(), mcp::McpError>,
	) {
		let Some((source, server)) = self.server(row) else {
			return;
		};
		let changed = change(source, server);
		self.written |= changed.is_ok();
		self.failed = changed
			.err()
			.map(|error| (row.to_owned(), error.to_string()));
		self.reload();
	}
}
