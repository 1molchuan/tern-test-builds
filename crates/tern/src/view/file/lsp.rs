//! Window-side Language Server Protocol (LSP) UX:
//! - Host configuration and server lifecycle for installed language servers
//! - Diagnostics feeding `CodeView::set_diagnostics`
//! - Inlay hints feeding `CodeView::set_inlay_hints`
//! - Fuzzy-filtered autocomplete popup (`Ctrl+Space` or trigger characters)
//! - Hover documentation popover (350ms dwell or `LspHover`)
//! - Signature help bar while typing inside `(...)`
//! - `⌘`-click & `F12` Go to Definition / Type Definition / Implementation
//! - Find References peek list (`⇧F12`)
//! - Code Actions quick-fix popup (`⌘.`)
//! - Rename Symbol inline input (`F2`) applying multi-file `WorkspaceEdit` via
//!   hub
//! - Document Formatting (`⌥⇧F`)
//! - The widget bar's focused language server status

use serde_json::{Value, json};
use stencil_code::{Diagnostic as CodeDiag, InlayHint as CodeInlay, InlayKind, Severity};
use stencil_hash::HashMap;
use stencil_kit::{
	Completion as CompletionView, ListboxReveal, ListboxRow, MenuItem, ToastLevel, toast_level,
};
use stencil_lsp::{
	ServerStatus,
	position::text_edits_to_changeset,
	registry::{ServerPreference, language_id_for_path, preferred_server},
	types::{
		CodeActionOrCommand, CompletionContext, CompletionItem, CompletionList,
		CompletionTriggerKind, DiagnosticSeverity, Hover, Location, PrepareRenameResponse,
		ServerCapabilities, SignatureHelp, TextEdit, WorkspaceEdit, completion_kind_tag,
	},
	uri::uri_to_path,
};
use stencil_textbuf::{EditKind, fuzzy, segment::identifier_at};
use stencil_ui::{Key, KeyPress, Modifiers, NodeId, css::Property as P, gfx, ui};

use super::*;
use crate::{files::wire::LspDiagnostic, view::commands::Command};

/// Maximum completion candidates rendered in the autocomplete list.
const MAX_COMPLETIONS: usize = 40;

/// What a pending `Files::lsp_request` ticket is waiting for.
#[derive(Clone, Debug)]
enum Pending {
	/// The active completion query, synchronized with the hub before sending.
	Completion,
	/// Resolving an item (documentation, detail and possibly import edits).
	CompletionResolve { index: usize },
	/// Hover popover anchored at `rect`.
	Hover { block: u64, doc: u64, rect: gfx::Rect },
	/// Signature help bar anchored at caret.
	SignatureHelp { block: u64, doc: u64 },
	/// Jump to definition / type definition / implementation.
	Goto(Navigation),
	/// Find references list.
	References { block: u64, doc: u64, host: HostId },
	/// Code actions quick-fix popup.
	CodeActions { block: u64, host: HostId },
	/// `prepareRename` before opening the inline rename input.
	PrepareRename { block: u64, doc: u64, byte: usize },
	/// `rename` returning a `WorkspaceEdit`.
	Rename { host: HostId },
	/// Document formatting returning `Vec<TextEdit>`.
	Format { block: u64, doc: u64, version: u64 },
	/// Applying a `WorkspaceEdit` through the hub.
	ApplyWorkspaceEdit { label: String },
	/// Inlay hints for `(block, doc, doc_version)`.
	InlayHints { block: u64, doc: u64, version: u64 },
	/// Manual server restart.
	Restart,
}

/// Coordinates and disposition of the latest definition gesture.
#[derive(Clone, Debug)]
struct Navigation {
	block:    u64,
	doc:      u64,
	version:  u64,
	byte:     usize,
	method:   &'static str,
	beside:   bool,
	fallback: Option<(OpenTarget, Modifiers)>,
}

impl Navigation {
	fn current(&self, app: &Tern) -> bool {
		current_source(app, self.block, self.doc)
			&& app
				.files
				.doc(self.doc)
				.and_then(|d| d.text.as_ref())
				.is_some_and(|t| t.borrow().version == self.version)
	}
}

/// Active status of one language server reported by a host.
#[derive(Clone, Debug)]
struct RunningServer {
	server:       String,
	language:     String,
	workspace:    String,
	status:       ServerStatus,
	capabilities: Option<ServerCapabilities>,
}

#[derive(Clone, Copy)]
struct CompletionSite {
	block:        u64,
	doc:          u64,
	version:      u64,
	head:         usize,
	prefix_start: usize,
}

impl CompletionSite {
	fn current(self, app: &Tern) -> bool {
		app.session.settings.lsp.enabled
			&& app.session.settings.lsp.completion
			&& app
				.files
				.lsp
				.capabilities(self.doc)
				.is_some_and(|c| c.completion)
			&& app.files.doc_of_block(self.block).is_some_and(|d| {
				d.id == self.doc
					&& d.text.as_ref().is_some_and(|t| {
						let doc = t.borrow();
						!doc.read_only() && doc.version == self.version
					})
			})
			&& app
				.stage
				.file(self.block)
				.and_then(|v| v.code())
				.is_some_and(|v| {
					v.focused(&app.ui)
						&& v.selections().len() == 1
						&& v.selections().primary().is_empty()
						&& v.primary_head() == self.head
				})
	}
}

struct CompletionQuery {
	site:    CompletionSite,
	context: CompletionContext,
	ticket:  Option<u64>,
}

/// Open autocomplete popup state.
struct CompletionPopup {
	site:      CompletionSite,
	resolving: Option<(u64, usize)>,
	accepting: bool,
	items:     Vec<CompletionCandidate>,
	view:      CompletionView<Tern>,
}

struct CompletionCandidate {
	item:     CompletionItem,
	resolved: bool,
}

/// Open references or code-actions list popup.
enum ListKind {
	References { host: HostId, items: Vec<Location>, beside: bool },
	CodeActions { host: HostId, items: Vec<CodeActionOrCommand> },
}

struct ListPopup {
	block:    u64,
	kind:     ListKind,
	selected: usize,
	root:     NodeId,
	body:     NodeId,
}

/// Open inline rename box.
struct RenamePopup {
	block: u64,
	doc:   u64,
	host:  HostId,
	byte:  usize,
	root:  NodeId,
	input: NodeId,
}

/// All window-side LSP state stored in [`Files`].
#[derive(Default)]
pub(super) struct LspState {
	/// Last preferences translated into a hub configuration.
	config:           Option<crate::settings::lsp::LspSettings>,
	/// Navigation waits for pending edits to reach the host before sending byte
	/// positions.
	navigation:       Option<Navigation>,
	/// Exact target to reveal once a definition's source text has loaded.
	landing:          Option<(u64, u64, stencil_lsp::types::Position)>,
	/// Pending hub LSP requests keyed by ticket.
	pending:          HashMap<u64, Pending>,
	/// Last server snapshot for each client document (resolved from its host and
	/// hub handle).
	servers:          HashMap<u64, RunningServer>,
	/// Cached LSP diagnostics per open document id.
	diagnostics:      HashMap<u64, Vec<LspDiagnostic>>,
	/// Last `(doc_version, visible_start, visible_end)` queried for inlay hints
	/// per block.
	inlay_synced:     HashMap<u64, (u64, usize, usize)>,
	/// Newest autocomplete query (may be waiting for the hub to catch up).
	completion_query: Option<CompletionQuery>,
	/// Active autocomplete popup.
	completion:       Option<CompletionPopup>,
	/// Active hover popover `(block, root)`.
	hover:            Option<(u64, NodeId)>,
	/// Active signature help bar `(block, root)`.
	signature:        Option<(u64, NodeId)>,
	/// Active references / code-actions list popup.
	list:             Option<ListPopup>,
	/// Active inline rename input box.
	rename:           Option<RenamePopup>,
}

/// Sends changed preferences to file hosts before binding their documents.
pub(super) fn sync_config(app: &mut Tern) {
	let desired = &app.session.settings.lsp;
	if app.files.lsp.config.as_ref() != Some(desired) {
		let previous = app.files.lsp.config.replace(desired.clone());
		let turning_off = !desired.enabled && previous.as_ref().is_some_and(|p| p.enabled);
		let inlays_off = !desired.inlay_hints && previous.as_ref().is_some_and(|p| p.inlay_hints);
		let hover_off = !desired.hover && previous.as_ref().is_some_and(|p| p.hover);
		let signatures_off =
			!desired.signature_help && previous.as_ref().is_some_and(|p| p.signature_help);
		let config = desired.to_lsp_config();
		let rebind = app
			.files
			.client
			.lsp_config()
			.is_some_and(|sent| sent.servers != config.servers);
		app.files.client.set_lsp_config(config);
		if turning_off || rebind {
			clear_all(app);
			return;
		}
		if inlays_off {
			clear_inlays(app);
		}
		if hover_off {
			close_hover(app);
		}
		if signatures_off {
			close_signature(app);
		}
	}
}

/// Applies pending editor updates after file views are bound and laid out.
pub(super) fn sync(app: &mut Tern) {
	if !app.session.settings.lsp.enabled {
		return;
	}
	finish_landing(app);
	sync_queries(app);
	if app.session.settings.lsp.inlay_hints {
		request_visible_inlays(app);
	}
}

/// Releases position queries only after the daemon has the editor's snapshot.
pub(super) fn sync_queries(app: &mut Tern) {
	sync_completion(app);
	if let Some(nav) = &app.files.lsp.navigation {
		if !nav.current(app) {
			app.files.lsp.navigation = None;
		} else if app.files.client.lsp_synced(nav.doc) {
			let state = focused_server(app).map(|s| s.state);
			if matches!(state, Some(Status::Waiting | Status::Starting)) {
				return;
			}
			let nav = app.files.lsp.navigation.take().expect("checked above");
			let supported = app
				.files
				.lsp
				.capabilities(nav.doc)
				.is_some_and(|c| match nav.method {
					"typeDefinition" => c.type_definition,
					"implementation" => c.implementation,
					_ => c.definition,
				});
			if !supported {
				missing_target(
					app,
					nav.block,
					nav.doc,
					nav.fallback,
					"Navigation unavailable for this file",
				);
				return;
			}
			let params = json!({ "byte": nav.byte }).to_string();
			if let Some(ticket) = app.files.client.lsp_request(nav.doc, nav.method, params) {
				app.files.lsp.pending.insert(ticket, Pending::Goto(nav));
			}
		}
	}
}

/// Clears all LSP overlays, diagnostics, inlay hints, and cached statuses when
/// LSP is toggled OFF.
fn clear_all(app: &mut Tern) {
	close_all_popups(app);
	app.files.lsp.pending.clear();
	app.files.lsp.navigation = None;
	app.files.lsp.landing = None;
	app.files.lsp.servers.clear();
	app.files.lsp.diagnostics.clear();
	app.files.lsp.inlay_synced.clear();
	let blocks: Vec<(u64, u64)> = app.files.blocks.iter().map(|s| (s.id, s.doc)).collect();
	for (block_id, doc_id) in blocks {
		let text = app.files.doc(doc_id).and_then(|d| d.text.clone());
		if let (Some(text), Some(view)) =
			(text, app.stage.file_mut(block_id).and_then(|v| v.code_mut()))
		{
			let doc = text.borrow();
			view.set_diagnostics(&mut app.ui, &doc, Vec::new());
			view.set_inlay_hints(&mut app.ui, &doc, Vec::new());
		}
	}
}

/// Clears inlay hints from all open code views when the inlay-hints toggle is
/// turned off.
fn clear_inlays(app: &mut Tern) {
	app.files.lsp.inlay_synced.clear();
	let blocks: Vec<(u64, u64)> = app.files.blocks.iter().map(|s| (s.id, s.doc)).collect();
	for (block_id, doc_id) in blocks {
		let text = app.files.doc(doc_id).and_then(|d| d.text.clone());
		if let (Some(text), Some(view)) =
			(text, app.stage.file_mut(block_id).and_then(|v| v.code_mut()))
		{
			view.set_inlay_hints(&mut app.ui, &text.borrow(), Vec::new());
		}
	}
}

/// Closes every floating LSP overlay.
pub(super) fn close_all_popups(app: &mut Tern) {
	close_completion(app);
	close_hover(app);
	close_signature(app);
	close_list(app);
	close_rename(app);
}

impl LspState {
	/// Capabilities negotiated by this document's own ready server.
	pub(super) fn capabilities(&self, doc: u64) -> Option<&ServerCapabilities> {
		let server = self.servers.get(&doc)?;
		if server.status != ServerStatus::Ready {
			return None;
		}
		server.capabilities.as_ref()
	}

	pub(super) fn forget_doc(&mut self, doc: u64) {
		self.servers.remove(&doc);
		self.diagnostics.remove(&doc);
	}
}

/// Lifecycle of the focused file's server. Waiting means the host has not
/// reported for this document, not that another project has a server running.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::view) enum Status {
	Off,
	Waiting,
	Stopped,
	Starting,
	Ready,
	Error,
}

impl Status {
	pub(in crate::view) const fn label(self) -> &'static str {
		match self {
			Self::Off => "Off",
			Self::Waiting => "Waiting",
			Self::Stopped => "Stopped",
			Self::Starting => "Starting",
			Self::Ready => "Ready",
			Self::Error => "Error",
		}
	}
}

/// Borrowed facts about the focused source, including while its host is
/// offline.
pub(in crate::view) struct FocusedServer<'a> {
	pub(in crate::view) block:     u64,
	pub(in crate::view) host:      HostId,
	pub(in crate::view) language:  &'a str,
	pub(in crate::view) server:    Option<&'a str>,
	pub(in crate::view) workspace: Option<&'a str>,
	pub(in crate::view) error:     Option<&'a str>,
	pub(in crate::view) state:     Status,
	pub(in crate::view) enabled:   bool,
	pub(in crate::view) online:    bool,
}

/// Reads only the focused source's host report; unsupported views have no
/// widget face.
pub(in crate::view) fn focused_server(app: &Tern) -> Option<FocusedServer<'_>> {
	let block = app.session.focus_id()?;
	let pane = app.session.pane(block)?.file()?;
	if !pane.mode.is_code() || pane.is_note() {
		return None;
	}
	let host = pane.file.host;
	let online = app.files.client.reaches(host);
	// A retargeted block may still be bound to the previous document until
	// the next stage sync. Never show that file's server in the meantime.
	let report = app
		.files
		.doc_of_block(block)
		.filter(|doc| online && doc.file == pane.file)
		.and_then(|doc| app.files.lsp.servers.get(&doc.id));
	let language = report
		.map(|s| s.language.as_str())
		.or_else(|| language_id_for_path(&pane.file.path))?;
	let preference = preferred_server(language, app.files.client.lsp_config()?)?;
	let enabled = app.session.settings.lsp.enabled;
	let off = !enabled || matches!(preference, ServerPreference::Disabled);
	let report = report.filter(|_| !off);
	let (state, error) = match report.map(|s| &s.status) {
		None if off => (Status::Off, None),
		None => (Status::Waiting, None),
		Some(ServerStatus::Stopped) => (Status::Stopped, None),
		Some(ServerStatus::Starting) => (Status::Starting, None),
		Some(ServerStatus::Ready) => (Status::Ready, None),
		Some(ServerStatus::Error(message)) => (Status::Error, Some(message.as_str())),
	};
	Some(FocusedServer {
		block,
		host,
		language,
		server: report.map(|s| s.server.as_str()),
		workspace: report.map(|s| s.workspace.as_str()),
		error,
		state,
		enabled,
		online,
	})
}

/// Handles `FileEvent::LspDiagnostics`.
pub(super) fn on_diagnostics(app: &mut Tern, doc_id: u64, diagnostics: Vec<LspDiagnostic>) -> bool {
	if !app.session.settings.lsp.enabled
		|| (!app.session.settings.lsp.diagnostics && !diagnostics.is_empty())
	{
		return false;
	}
	let code_diags: Vec<CodeDiag> = diagnostics
		.iter()
		.map(|d| CodeDiag {
			range:    d.start..d.end,
			severity: match d.diagnostic.severity.unwrap_or(DiagnosticSeverity::Error) {
				DiagnosticSeverity::Error => Severity::Error,
				DiagnosticSeverity::Warning => Severity::Warning,
				DiagnosticSeverity::Information => Severity::Info,
				DiagnosticSeverity::Hint => Severity::Hint,
			},
			message:  match &d.diagnostic.source {
				Some(src) if !src.is_empty() => format!("[{src}] {}", d.diagnostic.message),
				_ => d.diagnostic.message.clone(),
			},
		})
		.collect();
	if diagnostics.is_empty() {
		app.files.lsp.diagnostics.remove(&doc_id);
	} else {
		app.files.lsp.diagnostics.insert(doc_id, diagnostics);
	}
	let blocks: Vec<u64> = app
		.files
		.blocks
		.iter()
		.filter(|s| s.doc == doc_id)
		.map(|s| s.id)
		.collect();
	let text = app.files.doc(doc_id).and_then(|d| d.text.clone());
	if let Some(text) = text {
		let borrowed = text.borrow();
		for block_id in blocks {
			if let Some(view) = app.stage.file_mut(block_id).and_then(|v| v.code_mut()) {
				view.set_diagnostics(&mut app.ui, &borrowed, code_diags.clone());
			}
		}
	}
	true
}

/// Handles `FileEvent::LspStatus`.
pub(super) fn on_status(
	app: &mut Tern,
	doc: u64,
	server: String,
	language: String,
	workspace: String,
	status: ServerStatus,
	capabilities: Option<ServerCapabilities>,
) -> bool {
	if !app.session.settings.lsp.enabled || app.files.doc(doc).is_none() {
		return false;
	}
	let ready = matches!(status, ServerStatus::Ready);
	app.files.lsp.servers.insert(doc, RunningServer {
		server,
		language,
		workspace,
		status,
		capabilities,
	});
	if ready && app.session.settings.lsp.inlay_hints {
		for block in app.files.blocks.iter().filter(|b| b.doc == doc) {
			app.files.lsp.inlay_synced.remove(&block.id);
		}
		request_visible_inlays(app);
	}
	true
}

/// Handles `FileEvent::LspResponse`.
pub(super) fn on_response(app: &mut Tern, ticket: u64, ok: bool, payload_json: String) -> bool {
	let Some(pending) = app.files.lsp.pending.remove(&ticket) else {
		return false;
	};
	if let Pending::Goto(nav) = &pending
		&& !nav.current(app)
	{
		return false;
	}
	if !ok {
		let msg = serde_json::from_str::<String>(&payload_json).unwrap_or(payload_json);
		match pending {
			Pending::Completion => {
				app.files.lsp.completion_query = None;
			},
			Pending::CompletionResolve { .. } => {
				if let Some(cmp) = &mut app.files.lsp.completion {
					cmp.resolving = None;
					if cmp.accepting {
						close_completion(app);
						toast_level(&mut app.ui, ToastLevel::Warning, "Completion", &msg);
					}
				}
			},
			Pending::Goto(_)
			| Pending::References { .. }
			| Pending::CodeActions { .. }
			| Pending::PrepareRename { .. }
			| Pending::Rename { .. }
			| Pending::Format { .. }
			| Pending::ApplyWorkspaceEdit { .. } => {
				toast_level(&mut app.ui, ToastLevel::Warning, "Language Server", &msg);
			},
			_ => tracing::debug!(ticket, error = %msg, "LSP background request failed"),
		}
		return false;
	}
	match pending {
		Pending::Completion => {
			if let Some(query) = app.files.lsp.completion_query.take()
				&& query.site.current(app)
				&& let Ok(list) = serde_json::from_str::<CompletionList>(&payload_json)
			{
				show_completion(app, query.site, list.items);
				return true;
			}
		},
		Pending::CompletionResolve { index } => {
			if let Some(cmp) = app.files.lsp.completion.as_mut() {
				cmp.resolving = None;
				if let Ok(item) = serde_json::from_str::<CompletionItem>(&payload_json) {
					if let Some(detail) = &item.detail
						&& let Some(node) = cmp.view.row(index).and_then(|r| r.detail)
					{
						app.ui.set_text(node, detail);
					}
					cmp.items[index] = CompletionCandidate { item, resolved: true };
					if cmp.accepting {
						accept_completion(app);
					} else {
						update_completion_doc(app);
					}
				} else {
					close_completion(app);
				}
				return true;
			}
		},
		Pending::Hover { block, doc, rect } => {
			if !app.files.doc_of_block(block).is_some_and(|d| d.id == doc) {
				return false;
			}
			if let Ok(Some(hover)) = serde_json::from_str::<Option<Hover>>(&payload_json) {
				show_hover(app, block, rect, &hover);
				return true;
			}
			close_hover(app);
		},
		Pending::SignatureHelp { block, doc } => {
			if !current_source(app, block, doc) {
				return false;
			}
			if let Ok(Some(sig)) = serde_json::from_str::<Option<SignatureHelp>>(&payload_json)
				&& !sig.signatures.is_empty()
			{
				show_signature(app, block, &sig);
				return true;
			}
			close_signature(app);
		},
		Pending::Goto(Navigation { block, doc, beside, fallback, .. }) => {
			let host = app
				.files
				.doc(doc)
				.expect("current navigation document")
				.file
				.host;
			if let Ok(locs) = serde_json::from_str::<Vec<Location>>(&payload_json) {
				if locs.is_empty() {
					missing_target(app, block, doc, fallback, "No definition found");
				} else if locs.len() == 1 {
					jump_to_location(app, block, host, &locs[0], beside);
				} else {
					show_references(app, block, host, locs, "Definitions", beside);
				}
				return true;
			}
		},
		Pending::References { block, doc, host } => {
			if !current_source(app, block, doc) {
				return false;
			}
			if let Ok(locs) = serde_json::from_str::<Vec<Location>>(&payload_json) {
				if locs.is_empty() {
					toast_level(&mut app.ui, ToastLevel::Info, "Language Server", "No references found");
				} else {
					show_references(app, block, host, locs, "References", false);
				}
				return true;
			}
		},
		Pending::CodeActions { block, host } => {
			if let Ok(actions) = serde_json::from_str::<Vec<CodeActionOrCommand>>(&payload_json) {
				if actions.is_empty() {
					toast_level(
						&mut app.ui,
						ToastLevel::Info,
						"Code Actions",
						"No quick fixes available",
					);
				} else {
					show_code_actions(app, block, host, actions);
				}
				return true;
			}
		},
		Pending::PrepareRename { block, doc, byte } => {
			let placeholder = serde_json::from_str::<Option<PrepareRenameResponse>>(&payload_json)
				.ok()
				.flatten()
				.and_then(|resp| match resp {
					PrepareRenameResponse::RangeWithPlaceholder { placeholder, .. } => Some(placeholder),
					_ => current_word(app, doc, byte),
				});
			if let Some(word) = placeholder {
				show_rename(app, block, doc, byte, &word);
				return true;
			}
			toast_level(&mut app.ui, ToastLevel::Info, "Rename Symbol", "Cannot rename symbol here");
		},
		Pending::Rename { host } => {
			if let Ok(Some(edit)) = serde_json::from_str::<Option<WorkspaceEdit>>(&payload_json) {
				apply_workspace_edit(app, host, &edit, "Renamed symbol");
				return true;
			}
			toast_level(&mut app.ui, ToastLevel::Info, "Rename Symbol", "Server returned no edits");
		},
		Pending::Format { block, doc, version } => {
			if let Some(text) = app
				.files
				.doc_of_block(block)
				.filter(|d| d.id == doc)
				.and_then(|d| d.text.as_ref())
				&& text.borrow().version == version
				&& let Ok(edits) = serde_json::from_str::<Vec<TextEdit>>(&payload_json)
				&& !edits.is_empty()
			{
				let changes = text_edits_to_changeset(&text.borrow().text, &edits);
				stencil_code::apply_changes(app, block, 0, changes, EditKind::Replace);
				return true;
			}
		},
		Pending::ApplyWorkspaceEdit { label } => {
			let files = serde_json::from_str::<Value>(&payload_json)
				.ok()
				.and_then(|v| v.get("files").and_then(Value::as_u64))
				.unwrap_or(1);
			let detail = if files == 1 {
				String::from("Updated 1 file")
			} else {
				format!("Updated {files} files")
			};
			toast_level(&mut app.ui, ToastLevel::Success, &label, &detail);
			return true;
		},
		Pending::InlayHints { block, doc, version } => {
			if !app.session.settings.lsp.enabled
				|| !app.session.settings.lsp.inlay_hints
				|| !app.files.doc_of_block(block).is_some_and(|d| d.id == doc)
			{
				return false;
			}
			if let Ok(items) = serde_json::from_str::<Vec<Value>>(&payload_json) {
				let text = app.files.doc(doc).and_then(|d| d.text.clone());
				if let (Some(text), Some(view)) =
					(text, app.stage.file_mut(block).and_then(|v| v.code_mut()))
				{
					let borrowed = text.borrow();
					if borrowed.version != version {
						return false;
					}
					let hints: Vec<CodeInlay> = items
						.into_iter()
						.filter_map(|v| {
							let byte = v.get("byte")?.as_u64()? as usize;
							let label = v.get("label")?.as_str()?.to_owned();
							let kind = match v.get("kind").and_then(Value::as_u64) {
								Some(1) => InlayKind::Type,
								Some(2) => InlayKind::Parameter,
								_ => InlayKind::Other,
							};
							Some(CodeInlay {
								byte,
								label,
								kind,
								padding_left: v
									.get("paddingLeft")
									.and_then(Value::as_bool)
									.unwrap_or(false),
								padding_right: v
									.get("paddingRight")
									.and_then(Value::as_bool)
									.unwrap_or(false),
							})
						})
						.collect();
					view.set_inlay_hints(&mut app.ui, &borrowed, hints);
					return true;
				}
			}
		},
		Pending::Restart => {
			toast_level(
				&mut app.ui,
				ToastLevel::Info,
				"Language Server",
				"Restarting language server…",
			);
			return true;
		},
	}
	false
}

// ---- Commands ----

/// Whether this file's ready server offers `cmd` and the editor can use it.
pub(in crate::view) fn supports(app: &Tern, block: u64, cmd: Command) -> bool {
	let settings = &app.session.settings.lsp;
	if !settings.enabled
		|| !app
			.stage
			.file(block)
			.is_some_and(|view| view.mode().is_code())
	{
		return false;
	}
	let Some(doc) = app.files.doc_of_block(block) else {
		return false;
	};
	let Some(caps) = app.files.lsp.capabilities(doc.id) else {
		return false;
	};
	match cmd {
		Command::LspGoToDefinition => caps.definition,
		Command::LspGoToTypeDefinition => caps.type_definition,
		Command::LspGoToImplementation => caps.implementation,
		Command::LspFindReferences => caps.references,
		Command::LspCodeActions => caps.code_action,
		Command::LspRenameSymbol => {
			caps.rename && doc.text.as_ref().is_some_and(|t| !t.borrow().read_only())
		},
		Command::LspHover => caps.hover && settings.hover,
		Command::LspTriggerCompletion => caps.completion && settings.completion,
		Command::LspNextDiagnostic | Command::LspPrevDiagnostic => settings.diagnostics,
		_ => false,
	}
}

/// Appends actions for the symbol under a secondary click; selecting one, not
/// opening the menu, moves the caret to the clicked byte.
pub(super) fn append_symbol_actions(
	app: &mut Tern,
	block: u64,
	x: f32,
	y: f32,
	items: &mut Vec<MenuItem<Tern>>,
) {
	let Some(id) = app.files.doc_of_block(block).map(|d| d.id) else {
		return;
	};
	if app.files.lsp.capabilities(id).is_none() {
		return;
	}
	let Some((at, symbol, version)) = app.code(block, 0).and_then(|code| {
		let byte = code.view.offset_at(code.ui, &code.doc, x, y)?;
		Some((byte, identifier_at(&code.doc.text, byte).is_some(), code.doc.version))
	}) else {
		return;
	};
	let start = items.len();
	for (cmd, beside) in [
		(Command::LspGoToDefinition, false),
		(Command::LspGoToDefinition, true),
		(Command::LspGoToTypeDefinition, false),
		(Command::LspGoToImplementation, false),
		(Command::LspFindReferences, false),
		(Command::LspRenameSymbol, false),
		(Command::LspCodeActions, false),
	] {
		if (!symbol && cmd != Command::LspCodeActions) || !supports(app, block, cmd) {
			continue;
		}
		if items.len() == start {
			items.push(MenuItem::separator())
		}
		let row = if beside {
			MenuItem::new("Open Definition Beside").lead(cmd.icon())
		} else {
			crate::view::menus::item(cmd)
		};
		items.push(row.on_click(move |app: &mut Tern| {
			if !current_source(app, block, id) {
				return;
			}
			let Some(code) = app.code(block, 0) else {
				return;
			};
			if code.doc.version != version {
				return;
			}
			code.view.set_caret(code.ui, &code.doc, at);
			drop(code);
			CodeHost::selection_changed(app, block);
			if beside {
				request_goto(app, "definition", true);
			} else {
				run_command(app, cmd);
			}
		}));
	}
	if items.len() != start {
		items.push(MenuItem::separator())
	}
}

/// Runs an LSP command from the Command Palette or keyboard shortcut.
pub(super) fn run_command(app: &mut Tern, cmd: Command) {
	match cmd {
		Command::ToggleLsp => toggle_lsp(app),
		Command::RestartLsp => restart(app, focused(app)),
		Command::LspNextDiagnostic => step_diagnostic(app, false),
		Command::LspPrevDiagnostic => step_diagnostic(app, true),
		Command::LspGoToDefinition => request_goto(app, "definition", false),
		Command::LspGoToTypeDefinition => request_goto(app, "typeDefinition", false),
		Command::LspGoToImplementation => request_goto(app, "implementation", false),
		Command::LspFindReferences => request_references(app),
		Command::LspRenameSymbol => request_rename(app),
		Command::LspCodeActions => request_code_actions(app),
		Command::LspHover => request_hover_at_caret(app),
		Command::LspTriggerCompletion => {
			if let Some(id) = focused(app)
				&& let Some(view) = app.stage.file_mut(id).and_then(|v| v.code_mut())
			{
				view.focus(&mut app.ui);
				trigger_completion(app, id, CompletionTriggerKind::Invoked, None);
			}
		},
		_ => {},
	}
}

/// Toggles `settings.lsp.enabled` on/off, persists settings, and immediately
/// starts or stops daemon language servers.
pub(super) fn toggle_lsp(app: &mut Tern) {
	let next = !app.session.settings.lsp.enabled;
	app.session.settings.lsp.enabled = next;
	app.session.save_settings();
	sync_config(app);
	toast_level(
		&mut app.ui,
		ToastLevel::Info,
		"Language Servers (LSP)",
		if next { "Enabled" } else { "Disabled" },
	);
	app.render();
}

/// Restarts the active language server for `block` (or all servers if `None`).
pub(in crate::view) fn restart(app: &mut Tern, block: Option<u64>) {
	if !app.session.settings.lsp.enabled {
		toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"Language Server",
			"LSP is disabled — enable it first",
		);
		return;
	}
	if let Some(id) = block {
		if let Some(doc) = app.files.doc_of_block(id).map(|d| d.id)
			&& let Some(ticket) = app.files.client.lsp_request(doc, "restart", "null")
		{
			app.files.lsp.pending.insert(ticket, Pending::Restart);
		} else {
			toast_level(
				&mut app.ui,
				ToastLevel::Info,
				"Language Server",
				"Waiting for the file to open on its host",
			);
		}
		return;
	}
	let ticket = app
		.files
		.client
		.lsp_host_request(crate::session::hosts::LOCAL, "restart", "null");
	app.files.lsp.pending.insert(ticket, Pending::Restart);
}

fn step_diagnostic(app: &mut Tern, backward: bool) {
	let Some(id) = focused(app) else {
		return;
	};
	let text = app.files.doc_of_block(id).and_then(|d| d.text.clone());
	let Some(text) = text else {
		return;
	};
	if let Some(view) = app.stage.file_mut(id).and_then(|v| v.code_mut()) {
		if !view.step_diagnostic(&mut app.ui, &text.borrow(), backward) {
			toast_level(&mut app.ui, ToastLevel::Info, "Diagnostics", "No diagnostics in this file");
		}
	}
}

fn focused_code_context(app: &Tern) -> Option<(u64, u64, HostId, usize)> {
	let block = focused(app)?;
	let doc = app.files.doc_of_block(block)?;
	let head = app.stage.file(block)?.code()?.primary_head();
	Some((block, doc.id, doc.file.host, head))
}

fn current_source(app: &Tern, block: u64, doc: u64) -> bool {
	focused(app) == Some(block) && app.files.doc_of_block(block).is_some_and(|d| d.id == doc)
}

/// A dotted expression can also be a filename. Only follow the latter if the
/// host confirms it exists; `open` alone would create an empty `value.member`
/// buffer.
fn missing_target(
	app: &mut Tern,
	block: u64,
	doc: u64,
	fallback: Option<(OpenTarget, Modifiers)>,
	reason: &'static str,
) {
	if let Some((target, mods)) = fallback
		&& let OpenTarget::Path { path, .. } = &target
		&& let Some(file) = linked_file(app, block, path)
	{
		stat(app, &file, move |app, result| {
			if current_source(app, block, doc) {
				if result.is_ok_and(|entry| entry.kind == wire::EntryKind::File) {
					CodeHost::open(app, block, &target, mods);
				} else {
					toast_level(&mut app.ui, ToastLevel::Info, "Language Server", reason);
				}
			}
		});
	} else {
		toast_level(&mut app.ui, ToastLevel::Info, "Language Server", reason);
	}
}

fn request_goto(app: &mut Tern, method: &'static str, beside: bool) {
	if let Some((block, _, _, byte)) = focused_code_context(app) {
		navigate(app, block, byte, method, beside, None);
	}
}

fn navigate(
	app: &mut Tern,
	block: u64,
	byte: usize,
	method: &'static str,
	beside: bool,
	fallback: Option<(OpenTarget, Modifiers)>,
) -> bool {
	let Some(doc) = app.files.doc_of_block(block) else {
		return false;
	};
	let Some(text) = &doc.text else { return false };
	let nav = Navigation {
		block,
		doc: doc.id,
		version: text.borrow().version,
		byte,
		method,
		beside,
		fallback,
	};
	app.files
		.lsp
		.pending
		.retain(|_, req| !matches!(req, Pending::Goto(_)));
	app.files.lsp.navigation = Some(nav);
	sync_queries(app);
	true
}

fn request_references(app: &mut Tern) {
	if !app.session.settings.lsp.enabled {
		return;
	}
	let Some((block, doc, host, byte)) = focused_code_context(app) else {
		return;
	};
	let params = json!({ "byte": byte, "includeDeclaration": true }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc, "references", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::References { block, doc, host });
	}
}

fn request_code_actions(app: &mut Tern) {
	if !app.session.settings.lsp.enabled {
		return;
	}
	let Some((block, doc, host, byte)) = focused_code_context(app) else {
		return;
	};
	let params = json!({ "startByte": byte, "endByte": byte }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc, "codeAction", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::CodeActions { block, host });
	}
}

fn request_rename(app: &mut Tern) {
	if !app.session.settings.lsp.enabled {
		return;
	}
	let Some((block, doc, _host, byte)) = focused_code_context(app) else {
		return;
	};
	if !app
		.files
		.lsp
		.capabilities(doc)
		.is_some_and(|caps| caps.prepare_rename)
	{
		if let Some(word) = current_word(app, doc, byte) {
			show_rename(app, block, doc, byte, &word);
		}
		return;
	}
	let params = json!({ "byte": byte }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc, "prepareRename", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::PrepareRename { block, doc, byte });
	}
}

fn request_hover_at_caret(app: &mut Tern) {
	if !app.session.settings.lsp.enabled || !app.session.settings.lsp.hover {
		return;
	}
	let Some((block, doc, _host, byte)) = focused_code_context(app) else {
		return;
	};
	let rect =
		caret_rect_of(app, block, doc).unwrap_or_else(|| gfx::Rect::new(80.0, 80.0, 8.0, 16.0));
	close_hover(app);
	let params = json!({ "byte": byte }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc, "hover", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::Hover { block, doc, rect });
	}
}

/// Requests LSP document formatting for the focused code block, returning
/// whether a request started (LSP disabled or no context: `false`, so the
/// caller can fall back to the external formatter).
pub(crate) fn request_format(app: &mut Tern) -> bool {
	if !app.session.settings.lsp.enabled {
		return false;
	}
	let Some((block, doc, _host, _byte)) = focused_code_context(app) else {
		return false;
	};
	if !app
		.files
		.lsp
		.capabilities(doc)
		.is_some_and(|caps| caps.formatting)
	{
		return false;
	}
	if !app.files.client.lsp_synced(doc) {
		return false;
	}
	let Some((version, tab_size, insert_spaces)) =
		app.files.doc(doc).and_then(|d| d.text.as_ref()).map(|t| {
			let t = t.borrow();
			match t.meta.indent {
				stencil_textbuf::encoding::Indent::Tabs => (t.version, 4, false),
				stencil_textbuf::encoding::Indent::Spaces(n) => (t.version, u32::from(n.max(1)), true),
			}
		})
	else {
		return false;
	};
	let params = json!({
		"options": {
			"tabSize": tab_size,
			"insertSpaces": insert_spaces,
			"trimTrailingWhitespace": true,
			"insertFinalNewline": true
		}
	})
	.to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc, "formatting", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::Format { block, doc, version });
		true
	} else {
		false
	}
}

/// Requests inlay hints for every visible code block whose version or visible
/// range changed since the last query.
fn request_visible_inlays(app: &mut Tern) {
	let blocks: Vec<(u64, u64)> = app.files.blocks.iter().map(|s| (s.id, s.doc)).collect();
	for (block_id, doc_id) in blocks {
		let Some(doc) = app.files.doc(doc_id) else {
			continue;
		};
		if doc.load != Load::Ready || doc.file.is_note() {
			continue;
		}
		let Some(text) = &doc.text else {
			continue;
		};
		let Some(view) = app.stage.file(block_id).and_then(|v| v.code()) else {
			continue;
		};
		let borrowed = text.borrow();
		let vis = view.visible_byte_range(&borrowed);
		let key = (borrowed.version, vis.start, vis.end);
		if app.files.lsp.inlay_synced.get(&block_id) == Some(&key) {
			continue;
		}
		if !app
			.files
			.lsp
			.capabilities(doc_id)
			.is_some_and(|caps| caps.inlay_hint)
		{
			continue;
		}
		let version = borrowed.version;
		drop(borrowed);
		app.files.lsp.inlay_synced.insert(block_id, key);
		let params = json!({ "startByte": vis.start, "endByte": vis.end }).to_string();
		if let Some(ticket) = app.files.client.lsp_request(doc_id, "inlayHint", params) {
			app.files.lsp.pending.insert(ticket, Pending::InlayHints {
				block: block_id,
				doc: doc_id,
				version,
			});
		}
	}
}

// ---- CodeHost interactive hooks ----

/// Intercepts keys when an LSP overlay is open on `block`.
pub(super) fn on_key(app: &mut Tern, block: u64, press: &KeyPress) -> bool {
	if press.key == Key::Escape
		&& app
			.files
			.lsp
			.completion_query
			.as_ref()
			.is_some_and(|q| q.site.block == block)
	{
		close_completion(app);
		return true;
	}
	if let Some(cmp) = app.files.lsp.completion.as_mut()
		&& cmp.site.block == block
		&& press.mods == Modifiers::default()
	{
		match &press.key {
			Key::Down | Key::Up => {
				let next = cmp
					.view
					.step_to(if press.key == Key::Down { 1 } else { -1 });
				select_completion(app, next, ListboxReveal::Nearest);
				return true;
			},
			Key::Enter | Key::Tab => {
				accept_completion(app);
				return true;
			},
			Key::Escape => {
				close_completion(app);
				return true;
			},
			_ => {},
		}
	}
	if let Some(list) = app.files.lsp.list.as_mut()
		&& list.block == block
	{
		let len = match &list.kind {
			ListKind::References { items, .. } => items.len(),
			ListKind::CodeActions { items, .. } => items.len(),
		};
		match &press.key {
			Key::Down => {
				if len > 0 {
					list.selected = (list.selected + 1) % len;
					render_list_rows(app);
				}
				return true;
			},
			Key::Up => {
				if len > 0 {
					list.selected = list.selected.checked_sub(1).unwrap_or(len - 1);
					render_list_rows(app);
				}
				return true;
			},
			Key::Enter => {
				accept_list_item(app);
				return true;
			},
			Key::Escape => {
				close_list(app);
				return true;
			},
			_ => {},
		}
	}
	if press.key == Key::Escape {
		let had_any = app.files.lsp.hover.is_some()
			|| app.files.lsp.signature.is_some()
			|| app.files.lsp.rename.is_some();
		if had_any {
			close_hover(app);
			close_signature(app);
			close_rename(app);
			return true;
		}
	}
	false
}

/// Handles `⌘`-click at `byte`: if LSP is enabled and `byte` sits on an
/// identifier, sends `textDocument/definition` and returns `true`; otherwise
/// returns `false` so URL/path links work untouched.
pub(super) fn on_cmd_click(
	app: &mut Tern,
	block: u64,
	byte: usize,
	mods: Modifiers,
	fallback: Option<&OpenTarget>,
) -> bool {
	if !app.session.settings.lsp.enabled {
		return false;
	}
	let Some(doc) = app.files.doc_of_block(block) else {
		return false;
	};
	let participates = language_id_for_path(&doc.file.path)
		.zip(app.files.client.lsp_config())
		.and_then(|(lang, config)| preferred_server(lang, config))
		.is_some_and(|pref| !matches!(pref, ServerPreference::Disabled));
	if !participates {
		return false;
	}
	let method = if mods.shift {
		"typeDefinition"
	} else {
		"definition"
	};
	let has_ident = doc
		.text
		.as_ref()
		.is_some_and(|t| identifier_at(&t.borrow().text, byte).is_some());
	if !has_ident {
		return false;
	}
	// Jump history returns to the clicked symbol, not the caret the pointer left
	// behind.
	if let Some(text) = &doc.text
		&& let Some(view) = app.stage.file_mut(block).and_then(|v| v.code_mut())
	{
		view.set_caret(&mut app.ui, &text.borrow(), byte);
	}
	if focused(app) != Some(block) {
		app.session.focus(block);
	}
	CodeHost::selection_changed(app, block);
	navigate(app, block, byte, method, mods.alt, fallback.cloned().map(|t| (t, mods)))
}

/// Handles 350ms mouse dwell hover notifications from `CodeView`.
pub(super) fn on_hover_dwell(
	app: &mut Tern,
	block: u64,
	byte: Option<usize>,
	rect: Option<gfx::Rect>,
) {
	if !app.session.settings.lsp.enabled || !app.session.settings.lsp.hover {
		return;
	}
	let (Some(byte), Some(rect)) = (byte, rect) else {
		close_hover(app);
		return;
	};
	let Some(doc) = app.files.doc_of_block(block) else {
		return;
	};
	let doc_id = doc.id;
	if !app
		.files
		.lsp
		.capabilities(doc_id)
		.is_some_and(|caps| caps.hover)
	{
		close_hover(app);
		return;
	}
	let has_ident = doc
		.text
		.as_ref()
		.is_some_and(|t| identifier_at(&t.borrow().text, byte).is_some());
	if !has_ident {
		close_hover(app);
		return;
	}
	close_hover(app);
	let params = json!({ "byte": byte }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc_id, "hover", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::Hover { block, doc: doc_id, rect });
	}
}

/// Requests completion for the new prefix and updates signature help.
pub(super) fn on_typed(app: &mut Tern, block: u64, inserted: &str) {
	if !app.session.settings.lsp.enabled {
		return;
	}
	close_hover(app);
	if inserted.is_empty() {
		return;
	}
	let last_ch = inserted.chars().last().unwrap_or(' ');

	// Signature help triggers.
	if app.session.settings.lsp.signature_help {
		let mut buf = [0; char::MAX_LEN_UTF8];
		let ch = last_ch.encode_utf8(&mut buf);
		let retrigger = app
			.files
			.lsp
			.signature
			.as_ref()
			.is_some_and(|(id, _)| *id == block);
		let trigger = app
			.files
			.doc_of_block(block)
			.and_then(|d| app.files.lsp.capabilities(d.id))
			.is_some_and(|c| {
				c.signature_help
					&& (c.signature_triggers.iter().any(|t| t == ch)
						|| (retrigger && c.signature_retriggers.iter().any(|t| t == ch)))
			});
		if trigger {
			trigger_signature_help(app, block);
		} else if last_ch == ')' || last_ch == '\n' {
			close_signature(app);
		}
	}

	if !app.session.settings.lsp.completion {
		return;
	}
	let Some(caps) = app
		.files
		.doc_of_block(block)
		.and_then(|d| app.files.lsp.capabilities(d.id))
	else {
		return;
	};
	let mut buf = [0; char::MAX_LEN_UTF8];
	let ch: &str = last_ch.encode_utf8(&mut buf);
	if caps.completion_triggers.iter().any(|trigger| trigger == ch) {
		trigger_completion(app, block, CompletionTriggerKind::TriggerCharacter, Some(ch.to_owned()));
	} else if last_ch.is_alphanumeric() || last_ch == '_' {
		// Request against the new snapshot: a previous item's textEdit and
		// additionalTextEdits are coordinates in the *previous* document.
		trigger_completion(app, block, CompletionTriggerKind::Invoked, None);
	}
}

fn trigger_completion(
	app: &mut Tern,
	block: u64,
	kind: CompletionTriggerKind,
	trigger_char: Option<String>,
) {
	close_completion(app);
	let Some(d) = app.files.doc_of_block(block) else {
		return;
	};
	let Some(view) = app.stage.file(block).and_then(|v| v.code()) else {
		return;
	};
	let Some(text) = &d.text else { return };
	let head = view.primary_head();
	let doc = text.borrow();
	let site = CompletionSite {
		block,
		doc: d.id,
		version: doc.version,
		head,
		prefix_start: identifier_at(&doc.text, head).map_or(head, |w| w.start),
	};
	drop(doc);
	app.files.lsp.completion_query = Some(CompletionQuery {
		site,
		context: CompletionContext { trigger_kind: kind, trigger_character: trigger_char },
		ticket: None,
	});
	sync_completion(app);
}

/// Wait for local OT edits to reach the hub before sending byte positions.
pub(super) fn sync_completion(app: &mut Tern) {
	if let Some(site) = app
		.files
		.lsp
		.completion_query
		.as_ref()
		.map(|q| q.site)
		.or_else(|| app.files.lsp.completion.as_ref().map(|c| c.site))
		&& !site.current(app)
	{
		close_completion(app);
		return;
	}
	if let Some(query) = &mut app.files.lsp.completion_query
		&& query.ticket.is_none()
		&& app.files.client.lsp_synced(query.site.doc)
	{
		let params = json!({ "byte": query.site.head, "context": query.context }).to_string();
		if let Some(ticket) = app
			.files
			.client
			.lsp_request(query.site.doc, "completion", params)
		{
			query.ticket = Some(ticket);
			app.files.lsp.pending.insert(ticket, Pending::Completion);
		}
	}
}

fn trigger_signature_help(app: &mut Tern, block: u64) {
	let Some(doc) = app.files.doc_of_block(block) else {
		return;
	};
	let doc_id = doc.id;
	let Some(head) = app
		.stage
		.file(block)
		.and_then(|v| v.code())
		.map(|c| c.primary_head())
	else {
		return;
	};
	let params = json!({ "byte": head }).to_string();
	if let Some(ticket) = app
		.files
		.client
		.lsp_request(doc_id, "signatureHelp", params)
	{
		app.files
			.lsp
			.pending
			.retain(|_, req| !matches!(req, Pending::SignatureHelp { .. }));
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::SignatureHelp { block, doc: doc_id });
	}
}

// ---- Autocomplete Popup ----

fn show_completion(app: &mut Tern, site: CompletionSite, items: Vec<CompletionItem>) {
	let Some(text) = app.files.doc(site.doc).and_then(|d| d.text.as_ref()) else {
		return;
	};
	let doc = text.borrow();
	let prefix = doc.text.text(site.prefix_start..site.head);
	let matches = completion_matches(items, &prefix);
	drop(doc);
	if matches.is_empty() {
		return;
	}
	let Some(anchor) = caret_rect_of(app, site.block, site.doc) else {
		return;
	};
	let (items, rows): (Vec<_>, Vec<_>) = matches
		.into_iter()
		.map(|(item, hits)| {
			let row = ListboxRow {
				label: item.label.clone(),
				detail: item
					.detail
					.clone()
					.unwrap_or_else(|| completion_kind_tag(item.kind).to_owned()),
				marks: Some(hits),
				..Default::default()
			};
			(CompletionCandidate { item, resolved: false }, row)
		})
		.unzip();
	let view = CompletionView::mount_capped(
		&mut app.ui,
		"lsp-cmp",
		"Autocomplete",
		&rows,
		anchor,
		MAX_COMPLETIONS,
		|app, index| {
			select_completion(app, index, ListboxReveal::None);
			accept_completion(app);
		},
		|app, index| select_completion(app, index, ListboxReveal::None),
	);
	app.files.lsp.completion =
		Some(CompletionPopup { site, items, view, resolving: None, accepting: false });
	update_completion_doc(app);
	resolve_selected_completion(app);
}

fn completion_matches(
	items: Vec<CompletionItem>,
	query: &str,
) -> Vec<(CompletionItem, Vec<usize>)> {
	let mut matches: Vec<_> = items
		.into_iter()
		.enumerate()
		.filter_map(|(i, item)| {
			let key = item.filter_text.as_deref().unwrap_or(&item.label);
			let m = fuzzy::fuzzy(query, key)?;
			let hits = if key == item.label {
				m.hits
			} else {
				Vec::new()
			};
			Some((item, m.score, hits, i))
		})
		.collect();
	let rank = |a: &(CompletionItem, f64, Vec<usize>, usize),
	            b: &(CompletionItem, f64, Vec<usize>, usize)| {
		(b.0.preselect == Some(true))
			.cmp(&(a.0.preselect == Some(true)))
			.then_with(|| b.1.total_cmp(&a.1))
			.then_with(|| {
				a.0.sort_text
					.as_deref()
					.unwrap_or(&a.0.label)
					.cmp(b.0.sort_text.as_deref().unwrap_or(&b.0.label))
			})
			.then_with(|| a.3.cmp(&b.3))
	};
	if matches.len() > MAX_COMPLETIONS {
		matches.select_nth_unstable_by(MAX_COMPLETIONS, rank);
		matches.truncate(MAX_COMPLETIONS);
	}
	matches.sort_unstable_by(rank);
	matches
		.into_iter()
		.map(|(item, _, hits, _)| (item, hits))
		.collect()
}

#[cfg(test)]
mod completion_tests {
	use super::*;

	#[test]
	fn typed_prefix_uses_server_filter_and_sort_keys_before_capping() {
		let mut items: Vec<_> = (0..MAX_COMPLETIONS + 4)
			.map(|i| CompletionItem { label: format!("print{i:02}"), ..Default::default() })
			.collect();
		items.push(CompletionItem { label: "unrelated".to_owned(), ..Default::default() });
		items.push(CompletionItem {
			label: "format!".to_owned(),
			filter_text: Some("print".to_owned()),
			sort_text: Some("000".to_owned()),
			..Default::default()
		});
		let shown = completion_matches(items, "pri");
		assert_eq!(shown[0].0.label, "format!");
		assert!(shown[0].1.is_empty(), "filterText positions aren't positions in the label");
		assert_eq!(shown[1].1, [0, 1, 2]);
		assert_eq!(shown.last().unwrap().0.label, format!("print{:02}", MAX_COMPLETIONS - 2));
	}
}

fn select_completion(app: &mut Tern, index: usize, reveal: ListboxReveal) {
	if let Some(cmp) = &mut app.files.lsp.completion
		&& cmp.view.select(&mut app.ui, index, reveal)
	{
		cmp.accepting = false;
		update_completion_doc(app);
		resolve_selected_completion(app);
	}
}

fn update_completion_doc(app: &mut Tern) {
	if let Some(cmp) = &app.files.lsp.completion {
		let item = &cmp.items[cmp.view.sel()].item;
		cmp.view
			.set_doc(&mut app.ui, item.documentation.as_ref().map(|d| d.as_str()));
	}
}

fn resolve_selected_completion(app: &mut Tern) {
	let Some(cmp) = &mut app.files.lsp.completion else {
		return;
	};
	let index = cmp.view.sel();
	if let Some((ticket, prev)) = cmp.resolving {
		if prev == index {
			return;
		}
		app.files.client.lsp_cancel(ticket);
		app.files.lsp.pending.remove(&ticket);
		cmp.resolving = None;
	}
	let doc = cmp.site.doc;
	if cmp.items[index].resolved
		|| !app
			.files
			.lsp
			.capabilities(doc)
			.is_some_and(|c| c.completion_resolve)
	{
		return;
	}
	let cmp = app.files.lsp.completion.as_mut().expect("open completion");
	if let Ok(json) = serde_json::to_string(&cmp.items[index].item)
		&& let Some(ticket) = app.files.client.lsp_request(doc, "completionResolve", json)
	{
		cmp.resolving = Some((ticket, index));
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::CompletionResolve { index });
	}
}

fn accept_completion(app: &mut Tern) {
	let Some(site) = app.files.lsp.completion.as_ref().map(|c| c.site) else {
		return;
	};
	if !site.current(app) {
		close_completion(app);
		return;
	}
	resolve_selected_completion(app);
	if let Some(cmp) = &mut app.files.lsp.completion
		&& cmp.resolving.is_some()
	{
		// The server may add import edits during resolve. Accept the whole
		// item when that reply arrives, unless typing/motion dismisses it.
		cmp.accepting = true;
		return;
	}
	let Some(mut cmp) = app.files.lsp.completion.take() else {
		return;
	};
	let item = cmp.items.swap_remove(cmp.view.sel()).item;
	cmp.view.remove(&mut app.ui);
	let Some(d) = app.files.doc(site.doc) else {
		return;
	};
	let Some(text) = d.text.clone() else { return };
	let mut doc = text.borrow_mut();
	let bytes = |r| {
		let range = stencil_lsp::position::lsp_range_to_byte(&doc.text, r);
		(stencil_lsp::position::byte_range_to_lsp(&doc.text, range.clone()) == r).then_some(range)
	};
	let (range, body) = if let Some(edit) = item.text_edit {
		let edit = edit.into_text_edit();
		let Some(range) = bytes(edit.range) else {
			return;
		};
		if edit.range.start.line != edit.range.end.line
			|| !(range.start..=range.end).contains(&site.head)
		{
			return;
		}
		(range, edit.new_text)
	} else {
		(site.prefix_start..site.head, item.insert_text.unwrap_or(item.label))
	};
	let Some(other) = item
		.additional_text_edits
		.into_iter()
		.flatten()
		.map(|edit| Some((bytes(edit.range)?, edit.new_text.into())))
		.collect::<Option<Vec<_>>>()
	else {
		return;
	};
	let env = (item.insert_text_format == Some(2)).then(|| {
		stencil_code::SnippetEnv::from_path(
			Some(&d.file.path),
			doc.text.byte_to_line(range.start),
			String::new(),
			String::new(),
		)
	});
	let Some(view) = app.stage.file_mut(site.block).and_then(|v| v.code_mut()) else {
		return;
	};
	let tx = view.replace_completion(&mut app.ui, &mut doc, range, &body, env.as_ref(), other);
	drop(doc);
	if let Some(tx) = tx {
		CodeHost::edited(app, site.block, &tx);
		CodeHost::selection_changed(app, site.block);
	} else {
		toast_level(
			&mut app.ui,
			ToastLevel::Warning,
			"Completion",
			"Unsupported snippet or conflicting edits. The file was not changed.",
		);
	}
}

pub(super) fn dismiss_completion_for(app: &mut Tern, block: u64) {
	if app
		.files
		.lsp
		.completion_query
		.as_ref()
		.is_some_and(|q| q.site.block == block)
		|| app
			.files
			.lsp
			.completion
			.as_ref()
			.is_some_and(|c| c.site.block == block)
	{
		close_completion(app);
	}
}

fn close_completion(app: &mut Tern) {
	let ticket = app.files.lsp.completion_query.take().and_then(|q| q.ticket);
	let resolve = app.files.lsp.completion.take().and_then(|cmp| {
		cmp.view.remove(&mut app.ui);
		cmp.resolving.map(|(ticket, _)| ticket)
	});
	for ticket in ticket.into_iter().chain(resolve) {
		app.files.client.lsp_cancel(ticket);
		app.files.lsp.pending.remove(&ticket);
	}
}

// ---- Hover Popover ----

fn show_hover(app: &mut Tern, block: u64, rect: gfx::Rect, hover: &Hover) {
	close_hover(app);
	let body = hover.contents.to_markdown();
	if body.trim().is_empty() {
		return;
	}
	let parent = app.ui.root();
	let r = ui!(&mut app.ui, parent =>
		<div class="lsp-pop lsp-hover" role="tooltip">
			<div class="lsp-hover-body">{body}</div>
		</div>
	);
	place_popup(&mut app.ui, r.root, rect, 420.0, 200.0, true);
	app.files.lsp.hover = Some((block, r.root));
}

fn close_hover(app: &mut Tern) {
	app.files
		.lsp
		.pending
		.retain(|_, request| !matches!(request, Pending::Hover { .. }));
	if let Some((_, node)) = app.files.lsp.hover.take() {
		app.ui.remove(node);
	}
}

// ---- Signature Help Bar ----

fn show_signature(app: &mut Tern, block: u64, sig: &SignatureHelp) {
	close_signature(app);
	let Some(doc_id) = app.files.doc_of_block(block).map(|d| d.id) else {
		return;
	};
	let Some(anchor) = caret_rect_of(app, block, doc_id) else {
		return;
	};
	let active_sig = sig.active_signature.unwrap_or(0) as usize;
	let Some(info) = sig
		.signatures
		.get(active_sig)
		.or_else(|| sig.signatures.first())
	else {
		return;
	};
	let active_param = info.active_parameter.or(sig.active_parameter).unwrap_or(0) as usize;
	let parent = app.ui.root();
	let r = ui!(&mut app.ui, parent => <div class="lsp-pop lsp-sig"/>);
	if let Some(param) = info.parameters.get(active_param) {
		let span_range = match &param.label {
			stencil_lsp::types::ParameterLabel::Simple(s) => info
				.label
				.find(s.as_str())
				.map(|start| start..start + s.len()),
			stencil_lsp::types::ParameterLabel::Offsets([a, b]) => {
				let a = (*a as usize).min(info.label.len());
				let b = (*b as usize).clamp(a, info.label.len());
				(info.label.is_char_boundary(a) && info.label.is_char_boundary(b)).then_some(a..b)
			},
		};
		if let Some(range) = span_range {
			let before = info.label[..range.start].to_owned();
			let active = info.label[range.clone()].to_owned();
			let after = info.label[range.end..].to_owned();
			ui!(&mut app.ui, r.root =>
				<span class="lsp-sig-row">
					<span>{before}</span>
					<span class="lsp-sig-active">{active}</span>
					<span>{after}</span>
				</span>
			);
		} else {
			let label = info.label.clone();
			ui!(&mut app.ui, r.root => <span>{label}</span>);
		}
	} else {
		let label = info.label.clone();
		ui!(&mut app.ui, r.root => <span>{label}</span>);
	}
	place_popup(&mut app.ui, r.root, anchor, 440.0, 36.0, true);
	app.files.lsp.signature = Some((block, r.root));
}

fn close_signature(app: &mut Tern) {
	app.files
		.lsp
		.pending
		.retain(|_, req| !matches!(req, Pending::SignatureHelp { .. }));
	if let Some((_, node)) = app.files.lsp.signature.take() {
		app.ui.remove(node);
	}
}

// ---- References & Code Actions Popups ----

fn show_references(
	app: &mut Tern,
	block: u64,
	host: HostId,
	items: Vec<Location>,
	title: &str,
	beside: bool,
) {
	close_list(app);
	let Some(doc_id) = app.files.doc_of_block(block).map(|d| d.id) else {
		return;
	};
	let anchor =
		caret_rect_of(app, block, doc_id).unwrap_or_else(|| gfx::Rect::new(100.0, 100.0, 8.0, 16.0));
	let heading = format!("{title} ({})", items.len());
	let parent = app.ui.root();
	let r = ui!(&mut app.ui, parent =>
		<div class="lsp-pop lsp-list-pop">
			<div class="lsp-list-head">
				<span>{heading}</span>
				<span class="lsp-list-meta">"↑↓ · ⏎ · Esc"</span>
			</div>
			<div ref=body class="lsp-list-body"/>
		</div>
	);
	place_popup(&mut app.ui, r.root, anchor, 420.0, 280.0, false);
	app.files.lsp.list = Some(ListPopup {
		block,
		kind: ListKind::References { host, items, beside },
		selected: 0,
		root: r.root,
		body: r.body,
	});
	render_list_rows(app);
}

fn show_code_actions(app: &mut Tern, block: u64, host: HostId, items: Vec<CodeActionOrCommand>) {
	close_list(app);
	let Some(doc_id) = app.files.doc_of_block(block).map(|d| d.id) else {
		return;
	};
	let anchor =
		caret_rect_of(app, block, doc_id).unwrap_or_else(|| gfx::Rect::new(100.0, 100.0, 8.0, 16.0));
	let heading = format!("Code Actions ({})", items.len());
	let parent = app.ui.root();
	let r = ui!(&mut app.ui, parent =>
		<div class="lsp-pop lsp-list-pop">
			<div class="lsp-list-head">
				<span>{heading}</span>
				<span class="lsp-list-meta">"⏎ Apply · Esc"</span>
			</div>
			<div ref=body class="lsp-list-body"/>
		</div>
	);
	place_popup(&mut app.ui, r.root, anchor, 380.0, 240.0, false);
	app.files.lsp.list = Some(ListPopup {
		block,
		kind: ListKind::CodeActions { host, items },
		selected: 0,
		root: r.root,
		body: r.body,
	});
	render_list_rows(app);
}

fn render_list_rows(app: &mut Tern) {
	let Some(list) = app.files.lsp.list.as_ref() else {
		return;
	};
	let body = list.body;
	let selected = list.selected;
	let rows: Vec<(usize, String, String)> = match &list.kind {
		ListKind::References { items, .. } => items
			.iter()
			.enumerate()
			.map(|(i, loc)| {
				let name = uri_to_path(&loc.uri)
					.ok()
					.and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
					.unwrap_or_else(|| loc.uri.clone());
				let pos =
					format!("Ln {}, Col {}", loc.range.start.line + 1, loc.range.start.character + 1);
				(i, name, pos)
			})
			.collect(),
		ListKind::CodeActions { items, .. } => items
			.iter()
			.enumerate()
			.map(|(i, item)| match item {
				CodeActionOrCommand::CodeAction(a) => {
					let badge = if a.is_preferred == Some(true) {
						String::from("★ quickfix")
					} else {
						a.kind.clone().unwrap_or_default()
					};
					(i, a.title.clone(), badge)
				},
				CodeActionOrCommand::Command(c) => (i, c.title.clone(), String::from("cmd")),
			})
			.collect(),
	};
	app.ui.clear_children(body);
	for (idx, title, meta) in rows {
		let is_sel = idx == selected;
		ui!(&mut app.ui, body =>
			<button class="lsp-list-row" class:sel={is_sel}
				on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
				on:click={move |app: &mut Tern, _| {
					if let Some(list) = app.files.lsp.list.as_mut() {
						list.selected = idx;
					}
					accept_list_item(app);
				}}>
				<span class="lsp-list-title">{title}</span>
				<span class="lsp-list-meta">{meta}</span>
			</button>
		);
	}
}

fn accept_list_item(app: &mut Tern) {
	let Some(list) = app.files.lsp.list.take() else {
		return;
	};
	app.ui.remove(list.root);
	match list.kind {
		ListKind::References { host, items, beside } => {
			if let Some(loc) = items.get(list.selected) {
				jump_to_location(app, list.block, host, loc, beside);
			}
		},
		ListKind::CodeActions { host, items } => {
			if let Some(CodeActionOrCommand::CodeAction(action)) = items.get(list.selected) {
				if let Some(edit) = &action.edit {
					apply_workspace_edit(app, host, edit, &action.title);
				} else {
					toast_level(
						&mut app.ui,
						ToastLevel::Info,
						&action.title,
						"Action has no direct workspace edit",
					);
				}
			}
		},
	}
}

fn close_list(app: &mut Tern) {
	if let Some(list) = app.files.lsp.list.take() {
		app.ui.remove(list.root);
	}
}

// ---- Inline Rename Input ----

fn show_rename(app: &mut Tern, block: u64, doc: u64, byte: usize, current: &str) {
	close_rename(app);
	let Some(host) = app.files.doc(doc).map(|d| d.file.host) else {
		return;
	};
	let anchor =
		caret_rect_of(app, block, doc).unwrap_or_else(|| gfx::Rect::new(120.0, 120.0, 8.0, 16.0));
	let parent = app.ui.root();
	let r = ui!(&mut app.ui, parent =>
		<div class="lsp-pop lsp-rename">
			<div class="lsp-rename-head">"Rename Symbol (⏎ to apply, Esc to cancel)"</div>
			<input ref=input class="lsp-rename-in" type="text"
				on:keydown={|app: &mut Tern, ev| {
					let Some(press) = ev.key_press() else { return };
					match press.key {
						Key::Enter => {
							ev.prevent();
							ev.stop();
							submit_rename(app);
						},
						Key::Escape => {
							ev.prevent();
							ev.stop();
							close_rename(app);
						},
						_ => {},
					}
				}}/>
		</div>
	);
	app.ui.set_input_value(r.input, current);
	app.ui.focus(r.input);
	app.ui.select_input(r.input);
	place_popup(&mut app.ui, r.root, anchor, 280.0, 68.0, false);
	app.files.lsp.rename =
		Some(RenamePopup { block, doc, host, byte, root: r.root, input: r.input });
}

fn submit_rename(app: &mut Tern) {
	let Some(ren) = app.files.lsp.rename.take() else {
		return;
	};
	let new_name = app.ui.input_value(ren.input).trim().to_owned();
	app.ui.remove(ren.root);
	if new_name.is_empty() {
		return;
	}
	let params = json!({ "byte": ren.byte, "newName": new_name }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(ren.doc, "rename", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::Rename { host: ren.host });
	}
	// Return focus to the code view.
	if let Some(view) = app.stage.file_mut(ren.block).and_then(|v| v.code_mut()) {
		view.focus(&mut app.ui);
	}
}

fn close_rename(app: &mut Tern) {
	if let Some(ren) = app.files.lsp.rename.take() {
		app.ui.remove(ren.root);
		if let Some(view) = app.stage.file_mut(ren.block).and_then(|v| v.code_mut()) {
			view.focus(&mut app.ui);
		}
	}
}

// ---- Navigation & Edit Application Helpers ----

/// Follows a server location without converting its UTF-16 column to a display
/// column.
pub(super) fn jump_to_location(
	app: &mut Tern,
	block: u64,
	host: HostId,
	loc: &Location,
	beside: bool,
) {
	let Ok(path) = uri_to_path(&loc.uri) else {
		toast_level(
			&mut app.ui,
			ToastLevel::Warning,
			"Go to definition",
			"The server returned a location outside the file system",
		);
		return;
	};
	let mut file = FileRef { host, path };
	file.path = resolve(app, &file);
	nav::record_current(app);
	let same_file = app
		.files
		.doc_of_block(block)
		.is_some_and(|d| d.file == file);
	let id = if same_file && !beside {
		block
	} else {
		let how = if beside {
			Where::Beside
		} else {
			Where::Replace(block)
		};
		let Some(id) = open_source(app, Open::new(file, how)) else {
			return;
		};
		id
	};
	if let Some(shown) = app.files.block_mut(id) {
		shown.first = FirstChange::Off;
		shown.placed = true;
		app.files.lsp.landing = Some((id, shown.doc, loc.range.start));
		finish_landing(app);
	}
}

fn finish_landing(app: &mut Tern) {
	let Some((block, doc, position)) = app.files.lsp.landing else {
		return;
	};
	if !current_source(app, block, doc) {
		app.files.lsp.landing = None;
		return;
	}
	let Some(target) = app.files.doc(doc) else {
		return;
	};
	if matches!(target.load, Load::Opening | Load::Loading { .. }) {
		return;
	}
	if let Some(text) = &target.text
		&& let Some(view) = app.stage.file_mut(block).and_then(|v| v.code_mut())
	{
		let doc = text.borrow();
		view.goto_byte(
			&mut app.ui,
			&doc,
			stencil_lsp::position::position_to_byte(&doc.text, position),
		);
		view.focus(&mut app.ui);
	}
	app.files.lsp.landing = None;
}

fn apply_workspace_edit(app: &mut Tern, host: HostId, edit: &WorkspaceEdit, label: &str) {
	let Ok(params_json) = serde_json::to_string(edit) else {
		return;
	};
	let ticket = app
		.files
		.client
		.lsp_host_request(host, "applyWorkspaceEdit", params_json);
	app.files
		.lsp
		.pending
		.insert(ticket, Pending::ApplyWorkspaceEdit { label: label.to_owned() });
}

fn current_word(app: &Tern, doc_id: u64, byte: usize) -> Option<String> {
	let text = app.files.doc(doc_id)?.text.as_ref()?;
	let rope = &text.borrow().text;
	let r = identifier_at(rope, byte)?;
	Some(rope.text(r).into_owned())
}

fn caret_rect_of(app: &mut Tern, block: u64, doc_id: u64) -> Option<gfx::Rect> {
	let text = app.files.doc(doc_id)?.text.clone()?;
	let view = app.stage.file_mut(block)?.code_mut()?;
	view.caret_rect(&mut app.ui, &text.borrow())
}

/// Positions a fixed glass popup near `anchor`, flipping above or below to stay
/// inside the window viewport.
fn place_popup<A: 'static>(
	ui: &mut Ui<A>,
	node: NodeId,
	anchor: gfx::Rect,
	est_w: f32,
	est_h: f32,
	prefer_above: bool,
) {
	let root = ui.root();
	let vp = ui.rect(root);
	let vw = if vp.w > 0.0 { vp.w } else { 1280.0 };
	let vh = if vp.h > 0.0 { vp.h } else { 800.0 };
	let below = anchor.y + anchor.h + 4.0;
	let above = (anchor.y - est_h - 4.0).max(8.0);
	let y = if prefer_above {
		if anchor.y - est_h - 4.0 >= 8.0 {
			above
		} else {
			below
		}
	} else if below + est_h > vh - 8.0 && anchor.y > est_h + 12.0 {
		above
	} else {
		below
	};
	let x = anchor.x.min((vw - est_w - 8.0).max(8.0)).max(8.0);
	ui.style(node).set(P::Left, x).set(P::Top, y);
}
