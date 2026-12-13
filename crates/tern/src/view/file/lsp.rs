//! Window-side Language Server Protocol (LSP) UX:
//! - Config sync (`settings.lsp`, default OFF: zero overhead when disabled)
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
//! - Toolbar LSP status chip (Starting / Ready / Error)

use std::path::PathBuf;

use serde_json::{Value, json};
use stencil_code::{Diagnostic as CodeDiag, InlayHint as CodeInlay, InlayKind, Severity};
use stencil_editor::{LspChip, LspChipTone};
use stencil_hash::HashMap;
use stencil_kit::{MenuItem, ToastLevel, toast_level};
use stencil_lsp::{
	LspConfig, ServerStatus,
	position::{text_edits_to_changeset, word_range_at},
	registry::language_id_for_path,
	types::{
		CodeActionOrCommand, CompletionContext, CompletionItem, CompletionList,
		CompletionTriggerKind, DiagnosticSeverity, Hover, Location, PrepareRenameResponse,
		ServerCapabilities, SignatureHelp, TextEdit, WorkspaceEdit, completion_kind_tag,
	},
	uri::uri_to_path,
};
use stencil_textbuf::{ChangeSet, EditKind, Selections, Transaction, fuzzy, trigger};
use stencil_ui::{Key, KeyPress, Modifiers, NodeId, css::Property as P, gfx, ui};

use super::*;
use crate::{files::wire::LspDiagnostic, view::commands::Command};

/// Maximum completion candidates rendered in the autocomplete list.
const MAX_COMPLETIONS: usize = 40;

/// What a pending `Files::lsp_request` ticket is waiting for.
#[derive(Clone, Debug)]
enum Pending {
	/// Autocomplete list for `(block, doc, prefix_start_byte)`.
	Completion { block: u64, doc: u64, prefix_start: usize },
	/// Resolving docs for item index `index` in the open completion list.
	CompletionResolve { block: u64, index: usize },
	/// Hover popover anchored at `rect`.
	Hover { block: u64, rect: gfx::Rect },
	/// Signature help bar anchored at caret.
	SignatureHelp { block: u64 },
	/// Jump to definition / type definition / implementation.
	Goto { block: u64, host: HostId, beside: bool },
	/// Find references list.
	References { block: u64, host: HostId },
	/// Code actions quick-fix popup.
	CodeActions { block: u64, host: HostId },
	/// `prepareRename` before opening the inline rename input.
	PrepareRename { block: u64, doc: u64, byte: usize },
	/// `rename` returning a `WorkspaceEdit`.
	Rename { host: HostId },
	/// Document formatting returning `Vec<TextEdit>`.
	Format { block: u64, doc: u64 },
	/// Applying a `WorkspaceEdit` through the hub.
	ApplyWorkspaceEdit { label: String },
	/// Inlay hints for `(block, doc, doc_version)`.
	InlayHints { block: u64, doc: u64, version: u64 },
	/// Manual server restart.
	Restart,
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

/// Open autocomplete popup state.
struct CompletionPopup {
	block:        u64,
	doc:          u64,
	prefix_start: usize,
	items:        Vec<CompletionItem>,
	filtered:     Vec<usize>,
	selected:     usize,
	root:         NodeId,
	list:         NodeId,
	doc_el:       NodeId,
}

/// Open references or code-actions list popup.
enum ListKind {
	References { host: HostId, items: Vec<Location> },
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
	/// Last config pushed to hubs.
	config:       LspConfig,
	/// Pending hub LSP requests keyed by ticket.
	pending:      HashMap<u64, Pending>,
	/// Active servers reported by hosts.
	servers:      Vec<(HostId, RunningServer)>,
	/// Cached LSP diagnostics per open document id.
	diagnostics:  HashMap<u64, Vec<LspDiagnostic>>,
	/// Last `(doc_version, visible_start, visible_end)` queried for inlay hints
	/// per block.
	inlay_synced: HashMap<u64, (u64, usize, usize)>,
	/// Active autocomplete popup.
	completion:   Option<CompletionPopup>,
	/// Active hover popover `(block, root)`.
	hover:        Option<(u64, NodeId)>,
	/// Active signature help bar `(block, root)`.
	signature:    Option<(u64, NodeId)>,
	/// Active references / code-actions list popup.
	list:         Option<ListPopup>,
	/// Active inline rename input box.
	rename:       Option<RenamePopup>,
}

/// Syncs `settings.lsp` to every connected host hub and refreshes inlay hints
/// for visible code views when enabled. When `settings.lsp.enabled` is `false`,
/// this is a zero-cost check (after clearing any state from an earlier toggle).
pub(super) fn sync(app: &mut Tern) {
	let desired = app.session.settings.lsp.to_lsp_config();
	if app.files.lsp.config != desired {
		let turning_off = !desired.enabled && app.files.lsp.config.enabled;
		let inlays_off = !desired.inlay_hints && app.files.lsp.config.inlay_hints;
		app.files.lsp.config = desired.clone();
		app.files.client.set_lsp_config(desired.clone());
		if turning_off {
			clear_all(app);
			return;
		}
		if inlays_off {
			clear_inlays(app);
		}
	}
	if !desired.enabled {
		return;
	}
	if desired.inlay_hints {
		request_visible_inlays(app);
	}
}

/// Clears all LSP overlays, diagnostics, inlay hints, and cached statuses when
/// LSP is toggled OFF.
fn clear_all(app: &mut Tern) {
	close_all_popups(app);
	app.files.lsp.pending.clear();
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
	/// Builds the toolbar LSP status chip for a file on `host` of `lang` at
	/// `path_str`.
	pub(super) fn chip_for(&self, host: HostId, lang: &str, path_str: &str) -> Option<LspChip> {
		let matching = self
			.servers
			.iter()
			.filter(|(h, s)| *h == host && s.language == lang)
			.find(|(_, s)| path_str.starts_with(&s.workspace))
			.or_else(|| {
				self
					.servers
					.iter()
					.find(|(h, s)| *h == host && s.language == lang)
			});
		let (_, srv) = matching?;
		match &srv.status {
			ServerStatus::Stopped => None,
			ServerStatus::Starting => Some(LspChip {
				label: format!("LSP · {}…", srv.server),
				title: format!("Starting {} — click to restart or disable LSP", srv.server),
				tone:  LspChipTone::Starting,
			}),
			ServerStatus::Ready => Some(LspChip {
				label: format!("LSP · {}", srv.server),
				title: format!("{} ready — click to restart or disable LSP", srv.server),
				tone:  LspChipTone::Ready,
			}),
			ServerStatus::Error(err) => Some(LspChip {
				label: format!("LSP · {} !", srv.server),
				title: format!("{} error: {err} — click to restart or disable LSP", srv.server),
				tone:  LspChipTone::Error,
			}),
		}
	}
}

/// Opens a quick popover menu when the user clicks the LSP toolbar status chip.
pub(super) fn open_chip_menu(app: &mut Tern, id: u64) {
	let Some(bar) = app.stage.file(id).map(stencil_editor::FileView::toolbar) else {
		return;
	};
	let r = app.ui.rect(bar);
	let items = vec![
		MenuItem::new("Restart Language Server").on_click(move |app: &mut Tern| {
			restart(app, Some(id));
		}),
		MenuItem::new("Disable Language Server (LSP)").on_click(|app: &mut Tern| {
			toggle_lsp(app);
		}),
		MenuItem::separator(),
		MenuItem::new("Language Server Settings…").on_click(|app: &mut Tern| {
			crate::view::prefs::open(app, Some(crate::view::prefs::Page::Files));
		}),
	];
	let _ = EditorHost::popup(app, id, r.x + r.w - 180.0, r.y + r.h, bar, items);
}

/// Handles `FileEvent::LspDiagnostics`.
pub(super) fn on_diagnostics(app: &mut Tern, doc_id: u64, diagnostics: Vec<LspDiagnostic>) -> bool {
	if !app.session.settings.lsp.enabled || !app.session.settings.lsp.diagnostics {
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
	host: HostId,
	server: String,
	language: String,
	workspace: String,
	status: ServerStatus,
	capabilities: Option<ServerCapabilities>,
) -> bool {
	if let Some((_, existing)) = app
		.files
		.lsp
		.servers
		.iter_mut()
		.find(|(h, s)| *h == host && s.server == server && s.workspace == workspace)
	{
		existing.status = status.clone();
		if capabilities.is_some() {
			existing.capabilities = capabilities;
		}
	} else {
		app.files.lsp.servers.push((host, RunningServer {
			server,
			language,
			workspace,
			status: status.clone(),
			capabilities,
		}));
	}
	if matches!(status, ServerStatus::Ready) {
		// Server just became ready: clear inlay cache so visible files request
		// hints.
		app.files.lsp.inlay_synced.clear();
		request_visible_inlays(app);
	}
	true
}

/// Handles `FileEvent::LspResponse`.
pub(super) fn on_response(app: &mut Tern, ticket: u64, ok: bool, payload_json: String) -> bool {
	let Some(pending) = app.files.lsp.pending.remove(&ticket) else {
		return false;
	};
	if !ok {
		let msg = serde_json::from_str::<String>(&payload_json).unwrap_or(payload_json);
		match pending {
			Pending::Goto { .. }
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
		Pending::Completion { block, doc, prefix_start } => {
			if let Ok(list) = serde_json::from_str::<CompletionList>(&payload_json) {
				show_completion(app, block, doc, prefix_start, list.items);
				return true;
			}
		},
		Pending::CompletionResolve { block, index } => {
			if let Ok(item) = serde_json::from_str::<CompletionItem>(&payload_json)
				&& let Some(cmp) = app.files.lsp.completion.as_mut()
				&& cmp.block == block
				&& let Some(slot) = cmp.items.get_mut(index)
			{
				*slot = item;
				update_completion_doc(app);
				return true;
			}
		},
		Pending::Hover { block, rect } => {
			if let Ok(Some(hover)) = serde_json::from_str::<Option<Hover>>(&payload_json) {
				show_hover(app, block, rect, &hover);
				return true;
			}
			close_hover(app);
		},
		Pending::SignatureHelp { block } => {
			if let Ok(Some(sig)) = serde_json::from_str::<Option<SignatureHelp>>(&payload_json)
				&& !sig.signatures.is_empty()
			{
				show_signature(app, block, &sig);
				return true;
			}
			close_signature(app);
		},
		Pending::Goto { block, host, beside } => {
			if let Ok(locs) = serde_json::from_str::<Vec<Location>>(&payload_json) {
				if locs.is_empty() {
					toast_level(&mut app.ui, ToastLevel::Info, "Language Server", "No definition found");
				} else if locs.len() == 1 {
					jump_to_location(app, block, host, &locs[0], beside);
				} else {
					show_references(app, block, host, locs, "Definitions");
				}
				return true;
			}
		},
		Pending::References { block, host } => {
			if let Ok(locs) = serde_json::from_str::<Vec<Location>>(&payload_json) {
				if locs.is_empty() {
					toast_level(&mut app.ui, ToastLevel::Info, "Language Server", "No references found");
				} else {
					show_references(app, block, host, locs, "References");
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
					_ => None,
				})
				.or_else(|| current_word(app, doc, byte));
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
		Pending::Format { block, doc } => {
			if let Ok(edits) = serde_json::from_str::<Vec<TextEdit>>(&payload_json)
				&& !edits.is_empty()
			{
				apply_local_text_edits(app, block, doc, &edits, None);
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
			if !app.session.settings.lsp.enabled || !app.session.settings.lsp.inlay_hints {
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
			if let Some(id) = focused(app) {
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
	sync(app);
	toast_level(
		&mut app.ui,
		ToastLevel::Info,
		"Language Servers (LSP)",
		if next { "Enabled" } else { "Disabled" },
	);
	app.render();
}

/// Restarts the active language server for `block` (or all servers if `None`).
pub(super) fn restart(app: &mut Tern, block: Option<u64>) {
	if !app.session.settings.lsp.enabled {
		toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"Language Server",
			"LSP is disabled — enable it first",
		);
		return;
	}
	if let Some(id) = block
		&& let Some(doc) = app.files.doc_of_block(id).map(|d| d.id)
		&& let Some(ticket) = app.files.client.lsp_request(doc, "restart", "null")
	{
		app.files.lsp.pending.insert(ticket, Pending::Restart);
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

fn request_goto(app: &mut Tern, method: &str, beside: bool) {
	if !app.session.settings.lsp.enabled {
		return;
	}
	let Some((block, doc, host, byte)) = focused_code_context(app) else {
		return;
	};
	let params = json!({ "byte": byte }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc, method, params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::Goto { block, host, beside });
	}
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
			.insert(ticket, Pending::References { block, host });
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
	let params = json!({ "byte": byte }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc, "hover", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::Hover { block, rect });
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
	let (tab_size, insert_spaces) =
		app.files
			.doc(doc)
			.and_then(|d| d.text.as_ref())
			.map_or((4, false), |t| match t.borrow().meta.indent {
				stencil_textbuf::encoding::Indent::Tabs => (4, false),
				stencil_textbuf::encoding::Indent::Spaces(n) => (u32::from(n.max(1)), true),
			});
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
			.insert(ticket, Pending::Format { block, doc });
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
		// Only query if a ready server supports inlay hints for this
		// host/language.
		let lang = language_id_for_path(&doc.file.path);
		let supports = lang.is_some_and(|l| {
			app.files.lsp.servers.iter().any(|(h, s)| {
				*h == doc.file.host
					&& s.language == l
					&& matches!(s.status, ServerStatus::Ready)
					&& s.capabilities.as_ref().is_some_and(|c| c.inlay_hint)
			})
		});
		if !supports {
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
	if let Some(cmp) = app.files.lsp.completion.as_mut()
		&& cmp.block == block
	{
		match &press.key {
			Key::Down => {
				if !cmp.filtered.is_empty() {
					cmp.selected = (cmp.selected + 1) % cmp.filtered.len();
					render_completion_rows(app);
					resolve_selected_completion(app);
				}
				return true;
			},
			Key::Up => {
				if !cmp.filtered.is_empty() {
					cmp.selected = cmp
						.selected
						.checked_sub(1)
						.unwrap_or(cmp.filtered.len() - 1);
					render_completion_rows(app);
					resolve_selected_completion(app);
				}
				return true;
			},
			Key::Enter | Key::Tab
				if !press.mods.alt && !press.mods.secondary && !press.mods.primary =>
			{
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
pub(super) fn on_cmd_click(app: &mut Tern, block: u64, byte: usize, mods: Modifiers) -> bool {
	if !app.session.settings.lsp.enabled {
		return false;
	}
	let Some(doc) = app.files.doc_of_block(block) else {
		return false;
	};
	let doc_id = doc.id;
	let host = doc.file.host;
	let has_ident = doc
		.text
		.as_ref()
		.is_some_and(|t| word_range_at(&t.borrow().text, byte).is_some());
	if !has_ident {
		return false;
	}
	let params = json!({ "byte": byte }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc_id, "definition", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::Goto { block, host, beside: mods.alt });
		return true;
	}
	false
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
	let has_ident = doc
		.text
		.as_ref()
		.is_some_and(|t| word_range_at(&t.borrow().text, byte).is_some());
	if !has_ident {
		close_hover(app);
		return;
	}
	let params = json!({ "byte": byte }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc_id, "hover", params) {
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::Hover { block, rect });
	}
}

/// Handles typing inside a code block: updates live autocomplete filtering,
/// triggers completion on trigger characters / identifiers, and updates
/// signature help inside `(...)`.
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
		if last_ch == '(' || last_ch == ',' {
			trigger_signature_help(app, block);
		} else if last_ch == ')' || last_ch == '\n' {
			close_signature(app);
		}
	}

	// Completion live filtering & auto-triggering.
	if !app.session.settings.lsp.completion {
		return;
	}
	let is_trigger = matches!(last_ch, '.' | ':');
	let is_ident = last_ch.is_alphanumeric() || last_ch == '_';

	if is_trigger {
		trigger_completion(
			app,
			block,
			CompletionTriggerKind::TriggerCharacter,
			Some(last_ch.to_string()),
		);
		return;
	}
	if app
		.files
		.lsp
		.completion
		.as_ref()
		.is_some_and(|c| c.block == block)
	{
		if is_ident {
			refilter_completion(app);
		} else {
			close_completion(app);
		}
		return;
	}
	if is_ident {
		// Trigger completion automatically once the user has typed at least 1
		// identifier char after a non-identifier boundary (using
		// `stencil_textbuf::trigger`!).
		let should_trigger = app
			.files
			.doc_of_block(block)
			.and_then(|d| d.text.as_ref())
			.and_then(|t| {
				let head = app.stage.file(block)?.code()?.primary_head();
				let rope = &t.borrow().text;
				let line = rope.byte_to_line(head);
				let lr = rope.line_range(line);
				let line_text = rope.text(lr.clone());
				let rel = head.saturating_sub(lr.start);
				let trigger_match = trigger::find(&line_text, rel, ".", trigger::Start::Anywhere, None)
					.or_else(|| trigger::find(&line_text, rel, "::", trigger::Start::Anywhere, None));
				Some(trigger_match.is_some() || word_range_at(rope, head).is_some_and(|w| w.len() >= 2))
			})
			.unwrap_or(false);
		if should_trigger {
			trigger_completion(app, block, CompletionTriggerKind::Invoked, None);
		}
	}
}

fn trigger_completion(
	app: &mut Tern,
	block: u64,
	kind: CompletionTriggerKind,
	trigger_char: Option<String>,
) {
	if !app.session.settings.lsp.enabled || !app.session.settings.lsp.completion {
		return;
	}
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
	let prefix_start = doc
		.text
		.as_ref()
		.and_then(|t| word_range_at(&t.borrow().text, head).map(|r| r.start))
		.unwrap_or(head);
	let ctx = CompletionContext { trigger_kind: kind, trigger_character: trigger_char };
	let params = json!({ "byte": head, "context": ctx }).to_string();
	if let Some(ticket) = app.files.client.lsp_request(doc_id, "completion", params) {
		app.files.lsp.pending.insert(ticket, Pending::Completion {
			block,
			doc: doc_id,
			prefix_start,
		});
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
			.insert(ticket, Pending::SignatureHelp { block });
	}
}

// ---- Autocomplete Popup ----

fn show_completion(
	app: &mut Tern,
	block: u64,
	doc: u64,
	prefix_start: usize,
	items: Vec<CompletionItem>,
) {
	close_completion(app);
	if items.is_empty() {
		return;
	}
	let Some(anchor) = caret_rect_of(app, block, doc) else {
		return;
	};
	let parent = app.ui.root();
	let r = ui!(&mut app.ui, parent =>
		<div class="lsp-pop lsp-cmp" role="listbox" aria-label="Autocomplete">
			<div ref=list class="lsp-cmp-list"/>
			<div ref=doc_el class="lsp-cmp-doc"/>
		</div>
	);
	place_popup(&mut app.ui, r.root, anchor, 320.0, 300.0, false);
	app.files.lsp.completion = Some(CompletionPopup {
		block,
		doc,
		prefix_start,
		items,
		filtered: Vec::new(),
		selected: 0,
		root: r.root,
		list: r.list,
		doc_el: r.doc_el,
	});
	refilter_completion(app);
	resolve_selected_completion(app);
}

fn refilter_completion(app: &mut Tern) {
	let query = {
		let Some(cmp) = app.files.lsp.completion.as_ref() else {
			return;
		};
		let head = app
			.stage
			.file(cmp.block)
			.and_then(|v| v.code())
			.map_or(cmp.prefix_start, |c| c.primary_head());
		app.files
			.doc(cmp.doc)
			.and_then(|d| d.text.as_ref())
			.map(|t| {
				let rope = &t.borrow().text;
				let start = cmp.prefix_start.min(rope.len());
				let end = head.clamp(start, rope.len());
				rope.text(start..end).into_owned()
			})
			.unwrap_or_default()
	};
	let Some(cmp) = app.files.lsp.completion.as_mut() else {
		return;
	};
	let mut scored: Vec<(f64, usize)> = cmp
		.items
		.iter()
		.enumerate()
		.filter_map(|(i, item)| {
			let key = item.filter_text.as_deref().unwrap_or(&item.label);
			let m = fuzzy::fuzzy(&query, key)?;
			let preselect_bonus = if item.preselect == Some(true) {
				100.0
			} else {
				0.0
			};
			Some((m.score + preselect_bonus, i))
		})
		.collect();
	scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
	scored.truncate(MAX_COMPLETIONS);
	cmp.filtered = scored.into_iter().map(|(_, i)| i).collect();
	if cmp.filtered.is_empty() {
		close_completion(app);
		return;
	}
	cmp.selected = cmp.selected.min(cmp.filtered.len() - 1);
	render_completion_rows(app);
}

fn render_completion_rows(app: &mut Tern) {
	let Some(cmp) = app.files.lsp.completion.as_ref() else {
		return;
	};
	let list_node = cmp.list;
	let selected = cmp.selected;
	let rows: Vec<(usize, &'static str, String, String)> = cmp
		.filtered
		.iter()
		.enumerate()
		.map(|(vis_idx, &item_idx)| {
			let item = &cmp.items[item_idx];
			(
				vis_idx,
				completion_kind_tag(item.kind),
				item.label.clone(),
				item.detail.clone().unwrap_or_default(),
			)
		})
		.collect();
	app.ui.clear_children(list_node);
	for (vis_idx, kind, label, detail) in rows {
		let is_sel = vis_idx == selected;
		ui!(&mut app.ui, list_node =>
			<button class="lsp-cmp-row" class:sel={is_sel}
				on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
				on:click={move |app: &mut Tern, _| {
					if let Some(cmp) = app.files.lsp.completion.as_mut() {
						cmp.selected = vis_idx;
					}
					accept_completion(app);
				}}>
				<span class="lsp-cmp-kind">{kind}</span>
				<span class="lsp-cmp-label">{label}</span>
				<span class="lsp-cmp-detail">{detail}</span>
			</button>
		);
	}
	update_completion_doc(app);
}

fn update_completion_doc(app: &mut Tern) {
	let Some(cmp) = app.files.lsp.completion.as_ref() else {
		return;
	};
	let doc_el = cmp.doc_el;
	let doc_text = cmp
		.filtered
		.get(cmp.selected)
		.and_then(|&i| cmp.items.get(i))
		.and_then(|it| it.documentation.as_ref().map(|d| d.as_str().to_owned()))
		.unwrap_or_default();
	app.ui.clear_children(doc_el);
	app.ui.toggle_class(doc_el, "hidden", doc_text.is_empty());
	if !doc_text.is_empty() {
		ui!(&mut app.ui, doc_el => <span>{doc_text}</span>);
	}
}

fn resolve_selected_completion(app: &mut Tern) {
	let req = app.files.lsp.completion.as_ref().and_then(|cmp| {
		let &idx = cmp.filtered.get(cmp.selected)?;
		let item = cmp.items.get(idx)?;
		if item.documentation.is_some() || item.data.is_none() {
			return None;
		}
		let json = serde_json::to_string(item).ok()?;
		Some((cmp.block, cmp.doc, idx, json))
	});
	if let Some((block, doc, index, json)) = req
		&& let Some(ticket) = app.files.client.lsp_request(doc, "completionResolve", json)
	{
		app.files
			.lsp
			.pending
			.insert(ticket, Pending::CompletionResolve { block, index });
	}
}

fn accept_completion(app: &mut Tern) {
	let Some(cmp) = app.files.lsp.completion.take() else {
		return;
	};
	app.ui.remove(cmp.root);
	let Some(&idx) = cmp.filtered.get(cmp.selected) else {
		return;
	};
	let Some(item) = cmp.items.get(idx).cloned() else {
		return;
	};
	let is_snippet = item.insert_text_format == Some(2);
	let mut edits: Vec<TextEdit> = Vec::new();
	let mut caret_delta: Option<usize> = None;

	if let Some(te) = item.text_edit {
		let mut edit = te.into_text_edit();
		if is_snippet {
			let (plain, offset) = expand_snippet(&edit.new_text);
			edit.new_text = plain;
			caret_delta = offset;
		}
		edits.push(edit);
	} else {
		let raw = item.insert_text.unwrap_or(item.label);
		let (plain, offset) = if is_snippet {
			expand_snippet(&raw)
		} else {
			(raw, None)
		};
		caret_delta = offset;
		let head = app
			.stage
			.file(cmp.block)
			.and_then(|v| v.code())
			.map_or(cmp.prefix_start, |c| c.primary_head());
		if let Some(text) = app.files.doc(cmp.doc).and_then(|d| d.text.as_ref()) {
			let rope = &text.borrow().text;
			let start = cmp.prefix_start.min(rope.len());
			let end = head.clamp(start, rope.len());
			let range = stencil_lsp::position::byte_range_to_lsp(rope, start..end);
			edits.push(TextEdit { range, new_text: plain });
		}
	}
	if let Some(additional) = item.additional_text_edits {
		edits.extend(additional);
	}
	if !edits.is_empty() {
		apply_local_text_edits(app, cmp.block, cmp.doc, &edits, caret_delta);
	}
}

fn close_completion(app: &mut Tern) {
	if let Some(cmp) = app.files.lsp.completion.take() {
		app.ui.remove(cmp.root);
	}
}

/// Expands LSP snippet placeholders (`$1`, `${1:default}`, `$0`) into plain
/// text and returns `(expanded_text, caret_byte_offset_inside_text)`.
pub(super) fn expand_snippet(snippet: &str) -> (String, Option<usize>) {
	let mut out = String::with_capacity(snippet.len());
	let mut first_stop: Option<usize> = None;
	let mut final_stop: Option<usize> = None;
	let bytes = snippet.as_bytes();
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'\\' && i + 1 < bytes.len() {
			out.push(bytes[i + 1] as char);
			i += 2;
			continue;
		}
		if bytes[i] == b'$' && i + 1 < bytes.len() {
			if bytes[i + 1] == b'{' {
				// `${n:placeholder}` or `${n}`
				let mut j = i + 2;
				let num_start = j;
				while j < bytes.len() && bytes[j].is_ascii_digit() {
					j += 1;
				}
				let tabstop = std::str::from_utf8(&bytes[num_start..j])
					.ok()
					.and_then(|s| s.parse::<u32>().ok());
				if let Some(n) = tabstop {
					if j < bytes.len() && bytes[j] == b':' {
						j += 1;
						let val_start = j;
						let mut depth = 1usize;
						while j < bytes.len() && depth > 0 {
							match bytes[j] {
								b'{' => depth += 1,
								b'}' => depth -= 1,
								_ => {},
							}
							if depth > 0 {
								j += 1;
							}
						}
						if depth == 0 {
							let pos = out.len();
							let default_val = std::str::from_utf8(&bytes[val_start..j]).unwrap_or("");
							out.push_str(default_val);
							if n == 0 {
								final_stop = Some(pos);
							} else if first_stop.is_none() {
								first_stop = Some(pos);
							}
							i = j + 1;
							continue;
						}
					} else if j < bytes.len() && bytes[j] == b'}' {
						let pos = out.len();
						if n == 0 {
							final_stop = Some(pos);
						} else if first_stop.is_none() {
							first_stop = Some(pos);
						}
						i = j + 1;
						continue;
					}
				}
			} else if bytes[i + 1].is_ascii_digit() {
				let mut j = i + 1;
				while j < bytes.len() && bytes[j].is_ascii_digit() {
					j += 1;
				}
				let n = std::str::from_utf8(&bytes[i + 1..j])
					.ok()
					.and_then(|s| s.parse::<u32>().ok())
					.unwrap_or(0);
				let pos = out.len();
				if n == 0 {
					final_stop = Some(pos);
				} else if first_stop.is_none() {
					first_stop = Some(pos);
				}
				i = j;
				continue;
			}
		}
		if let Some(ch) = snippet[i..].chars().next() {
			out.push(ch);
			i += ch.len_utf8();
		} else {
			break;
		}
	}
	(out, first_stop.or(final_stop))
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
	if let Some((_, node)) = app.files.lsp.signature.take() {
		app.ui.remove(node);
	}
}

// ---- References & Code Actions Popups ----

fn show_references(app: &mut Tern, block: u64, host: HostId, items: Vec<Location>, title: &str) {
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
		kind: ListKind::References { host, items },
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
		ListKind::References { host, items } => {
			if let Some(loc) = items.get(list.selected) {
				jump_to_location(app, list.block, host, loc, false);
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

fn jump_to_location(app: &mut Tern, block: u64, host: HostId, loc: &Location, beside: bool) {
	let Ok(path) = uri_to_path(&loc.uri) else {
		return;
	};
	let target_line = loc.range.start.line;
	let target_col = loc.range.start.character;
	let same_file = app
		.files
		.doc_of_block(block)
		.is_some_and(|d| d.file.host == host && d.file.path == path);
	if same_file && !beside {
		goto(app, block, target_line, target_col);
		return;
	}
	let file = FileRef { host, path: PathBuf::from(&path) };
	let how = if beside {
		Where::Beside
	} else {
		Where::Replace(block)
	};
	let req = Open { file, line: Some(target_line + 1), col: Some(target_col + 1), how };
	let _ = open(app, req);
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

/// Applies local LSP `TextEdit`s directly to an open code view's `Document`
/// (creating a proper undo entry and syncing to the hub via
/// `CodeHost::edited`).
fn apply_local_text_edits(
	app: &mut Tern,
	block: u64,
	doc_id: u64,
	edits: &[TextEdit],
	caret_delta: Option<usize>,
) {
	let Some(text_rc) = app.files.doc(doc_id).and_then(|d| d.text.clone()) else {
		return;
	};
	let tx = {
		let mut doc = text_rc.borrow_mut();
		if doc.read_only() {
			return;
		}
		let cs: ChangeSet = text_edits_to_changeset(&doc.text, edits);
		if cs.is_empty() {
			return;
		}
		let after_head = if let Some(delta) = caret_delta
			&& let Some(first) = cs.edits().first()
		{
			first.range.start + delta
		} else if let Some(first) = cs.edits().first() {
			first.range.start + first.text.len()
		} else {
			0
		};
		let before = Selections::caret(
			app.stage
				.file(block)
				.and_then(|v| v.code())
				.map_or(0, |c| c.primary_head()),
		);
		let after = Selections::caret(after_head);
		let tx = Transaction { changes: cs, before, after, kind: EditKind::Other, at_ms: app.ui.now };
		doc.apply(&tx);
		tx
	};
	if let Some(view) = app.stage.file_mut(block).and_then(|v| v.code_mut()) {
		let doc = text_rc.borrow();
		view.set_selections(&mut app.ui, &doc, tx.after.clone());
		view.layout(&mut app.ui, &doc);
	}
	CodeHost::edited(app, block, &tx);
}

fn current_word(app: &Tern, doc_id: u64, byte: usize) -> Option<String> {
	let text = app.files.doc(doc_id)?.text.as_ref()?;
	let rope = &text.borrow().text;
	let r = word_range_at(rope, byte)?;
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

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn snippet_expansion_handles_placeholders_and_tabstops() {
		assert_eq!(expand_snippet("println!(\"$1\")"), ("println!(\"\")".to_owned(), Some(10)));
		assert_eq!(
			expand_snippet("foo(${1:bar}, ${2:baz})$0"),
			("foo(bar, baz)".to_owned(), Some(4))
		);
		assert_eq!(expand_snippet("plain_ident"), ("plain_ident".to_owned(), None));
	}
}
