//! Daemon-side LSP integration hosted by the file [`super::hub::Hub`].
//!
//! Wraps [`stencil_lsp::LspManager`] so one language server per workspace root
//! is shared across every window (desktop, remote, web, mobile) attached to
//! this host. When [`LspConfig::enabled`] is `false` (the default), zero
//! language servers spawn and all hooks are instant no-ops.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use flume::{Receiver, Sender};
use parking_lot::Mutex;
use serde::Serializer;
use serde_json::{Value, json, value::Serializer as ValueSerializer};
use stencil_hash::HashMap;
use stencil_lsp::{
	LspConfig, LspError, LspManager, ManagerEvent,
	client::Queries,
	manager::{DocumentStatus, HostEnvironment},
	position::{byte_range_to_lsp, byte_to_position, lsp_range_to_byte, text_edits_to_changeset},
	types::{
		CodeAction, CompletionContext, CompletionItem, Diagnostic, FormattingOptions, Position,
		Range, ServerStatus, WorkspaceEdit,
	},
	uri::uri_to_path,
};
use stencil_textbuf::{ChangeSet, Rope};
use stencil_thread::Qos;

use super::{
	disk,
	hub::Sink,
	wire::{LspDiagnostic, LspInlay, LspSemantic, Reply},
};

/// In-flight cancellable LSP request keyed by `(conn, request_id)`.
type InFlightMap = Arc<Mutex<HashMap<(u64, u64), Sender<()>>>>;

/// File-hub wrapper around [`LspManager`].
pub(crate) struct HubLsp {
	manager:   Arc<LspManager>,
	in_flight: InFlightMap,
}

/// Use the same host environment as programs in a terminal pane. Unix login
/// capture runs in the user's home, not the project. Evaluated off the hub.
fn host_env(program: &str) -> HostEnvironment {
	stencil_login::env::pane(program, &[])
		.map_or_else(HostEnvironment::default, HostEnvironment::Login)
}

pub(super) fn status_reply(handle: u64, info: DocumentStatus) -> Reply {
	Reply::LspStatus {
		handle,
		server: info.server,
		language: info.language,
		workspace: info.workspace.to_string_lossy().into_owned(),
		status: info.status,
		capabilities: info.capabilities,
	}
}

impl HubLsp {
	/// Creates a new manager with LSP disabled by default (`enabled = false`).
	pub(crate) fn new() -> Self {
		Self {
			manager:   LspManager::with_host_env(LspConfig::default(), host_env),
			in_flight: Arc::new(Mutex::new(HashMap::default())),
		}
	}

	/// Event stream from the manager (diagnostics and server status updates).
	pub(crate) fn events(&self) -> &Receiver<ManagerEvent> {
		self.manager.events()
	}

	/// Updates LSP configuration.
	pub(crate) fn set_config(&self, config: LspConfig) {
		self.manager.set_config(config);
	}

	/// Records an open text buffer.
	pub(crate) fn did_open(&self, path: PathBuf, version: u64, rope: Rope) {
		self.manager.did_open(path, version as i32, rope);
	}

	/// Forwards an incremental edit.
	pub(crate) fn did_change(
		&self,
		path: &Path,
		version: u64,
		before: &Rope,
		changes: &ChangeSet,
		after: Rope,
	) {
		self
			.manager
			.did_change(path, version as i32, before, changes, after);
	}

	/// Forwards a save notification.
	pub(crate) fn did_save(&self, path: &Path, rope: Option<&Rope>) {
		self.manager.did_save(path, rope);
	}

	/// Forwards a buffer close.
	pub(crate) fn did_close(&self, path: &Path) {
		self.manager.did_close(path);
	}

	/// Returns cached status and capabilities for `path`, if
	/// running/starting/errored.
	pub(crate) fn status_for(&self, handle: u64, path: &Path) -> Option<Reply> {
		self
			.manager
			.status_for(path)
			.map(|info| status_reply(handle, info))
	}

	/// Returns cached diagnostics for `path`, converted to byte ranges on
	/// `rope`.
	pub(crate) fn diagnostics_for(&self, path: &Path, rope: &Rope) -> Vec<LspDiagnostic> {
		convert_diagnostics(rope, self.manager.diagnostics_for(path))
	}

	/// Cancels an in-flight request `(conn, id)`.
	pub(crate) fn cancel(&self, conn: u64, id: u64) {
		self.in_flight.lock().remove(&(conn, id));
	}

	/// Stops queries whose requesting connection is gone.
	pub(crate) fn disconnected(&self, conn: u64) {
		self.in_flight.lock().retain(|(owner, _), _| *owner != conn);
	}

	/// Shuts down all running servers when the hub stops.
	pub(crate) fn shutdown(&self) {
		self.in_flight.lock().clear();
		self.manager.shutdown_all();
	}

	/// Runs an interactive LSP request off the hub thread and replies on `sink`.
	pub(crate) fn dispatch_request(
		&self,
		conn: u64,
		id: u64,
		path: PathBuf,
		rope: Rope,
		method: String,
		params_json: String,
		sink: Sink,
	) {
		if !self.manager.is_enabled() {
			sink.send(Reply::LspResponse {
				id,
				ok: false,
				payload_json: serde_json::to_string(&LspError::Disabled.to_string())
					.unwrap_or_else(|_| "\"disabled\"".to_owned()),
			});
			return;
		}
		if method == "restart" {
			let mgr = Arc::clone(&self.manager);
			let replies = sink.clone();
			let worker =
				stencil_thread::Builder::new("tern-lsp-restart", Qos::User).spawn(move || {
					let target = (!path.as_os_str().is_empty()).then_some(path.as_path());
					let ok = mgr.restart(target);
					let payload = if ok {
						Value::Null
					} else {
						Value::String("No server to restart".to_owned())
					};
					replies.send(Reply::LspResponse { id, ok, payload_json: payload.to_string() });
				});
			if let Err(err) = worker {
				sink.send(Reply::LspResponse {
					id,
					ok: false,
					payload_json: Value::String(err.to_string()).to_string(),
				});
			}
			return;
		}
		let Some(client) = self.manager.client_for(&path) else {
			let detail = match self.manager.status_for(&path) {
				Some(info) => match info.status {
					ServerStatus::Error(msg) => msg,
					ServerStatus::Starting => format!("{} is starting", info.server),
					_ => LspError::NoServer(path.display().to_string()).to_string(),
				},
				None => LspError::NoServer(path.display().to_string()).to_string(),
			};
			sink.send(Reply::LspResponse {
				id,
				ok: false,
				payload_json: Value::String(detail).to_string(),
			});
			return;
		};
		let mgr = Arc::clone(&self.manager);
		let in_flight = Arc::clone(&self.in_flight);
		let (alive, stop) = flume::bounded(0);
		in_flight.lock().insert((conn, id), alive);
		let reply_sink = sink.clone();
		let worker = stencil_thread::Builder::new("tern-lsp-req", Qos::User).spawn(move || {
			let res =
				run_method(&mgr, &client.queries(Some(&stop)), &path, &rope, &method, &params_json);
			in_flight.lock().remove(&(conn, id));
			match res {
				Ok(payload) => reply_sink.send(Reply::LspResponse {
					id,
					ok: true,
					payload_json: serde_json::to_string(&payload).unwrap_or_else(|_| "null".to_owned()),
				}),
				Err(err) => reply_sink.send(Reply::LspResponse {
					id,
					ok: false,
					payload_json: serde_json::to_string(&err.to_string())
						.unwrap_or_else(|_| "\"error\"".to_owned()),
				}),
			}
		});
		if let Err(err) = worker {
			self.in_flight.lock().remove(&(conn, id));
			sink.send(Reply::LspResponse {
				id,
				ok: false,
				payload_json: Value::String(err.to_string()).to_string(),
			});
		}
	}
}

/// Converts raw LSP diagnostics into [`LspDiagnostic`] with UTF-8 byte ranges.
pub(crate) fn convert_diagnostics(rope: &Rope, diags: Vec<Diagnostic>) -> Vec<LspDiagnostic> {
	diags
		.into_iter()
		.map(|diagnostic| {
			let byte_range = lsp_range_to_byte(rope, diagnostic.range);
			LspDiagnostic { start: byte_range.start, end: byte_range.end, diagnostic }
		})
		.collect()
}

/// Applies text edits to a closed file on disk atomically.
pub(crate) fn apply_edits_to_disk(
	path: &Path,
	edits: &[stencil_lsp::types::TextEdit],
) -> Result<(), String> {
	let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
	let text =
		String::from_utf8(bytes).map_err(|e| format!("{}: invalid UTF-8: {e}", path.display()))?;
	let mut rope = Rope::from(text.as_str());
	let cs = text_edits_to_changeset(&rope, edits);
	cs.apply(&mut rope);
	let meta = stencil_textbuf::encoding::Meta::default();
	disk::save(path, stencil_textbuf::encoding::encode(&rope, &meta))
		.map_err(|e| format!("{}: {e}", path.display()))?;
	Ok(())
}

/// Resolves a `file://` URI into a canonical path if it exists on disk, else the decoded path.
pub(crate) fn resolve_uri_path(uri: &str) -> Result<PathBuf, String> {
	let path = uri_to_path(uri).map_err(|e| e.to_string())?;
	Ok(dunce::canonicalize(&path).unwrap_or(path))
}

/// Parses a `position` (either `byte` offset or LSP `position`) from `params`.
fn parse_position(rope: &Rope, params: &Value) -> Position {
	if let Some(byte) = params.get("byte").and_then(Value::as_u64) {
		return byte_to_position(rope, byte as usize);
	}
	params
		.get("position")
		.and_then(|v| serde_json::from_value::<Position>(v.clone()).ok())
		.unwrap_or_default()
}

/// Parses a `range` (either `startByte`/`endByte` or LSP `range`) from
/// `params`.
fn parse_range(rope: &Rope, params: &Value) -> Range {
	if let (Some(start), Some(end)) = (
		params.get("startByte").and_then(Value::as_u64),
		params.get("endByte").and_then(Value::as_u64),
	) {
		return byte_range_to_lsp(rope, (start as usize)..(end as usize));
	}
	params
		.get("range")
		.and_then(|v| serde_json::from_value::<Range>(v.clone()).ok())
		.unwrap_or_else(|| byte_range_to_lsp(rope, 0..rope.len()))
}

/// Executes one hub-side LSP request method against `client`.
fn run_method(
	mgr: &LspManager,
	client: &Queries<'_>,
	path: &Path,
	rope: &Rope,
	method: &str,
	params_json: &str,
) -> Result<Value, LspError> {
	let params: Value = if params_json.trim().is_empty() {
		Value::Null
	} else {
		serde_json::from_str(params_json)?
	};
	match method {
		"completion" => {
			let pos = parse_position(rope, &params);
			let ctx = params
				.get("context")
				.and_then(|v| serde_json::from_value::<CompletionContext>(v.clone()).ok());
			let list = client.completion(path, pos, ctx)?;
			Ok(serde_json::to_value(list)?)
		},
		"completionResolve" => {
			let item: CompletionItem = serde_json::from_value(params)?;
			let resolved = client.completion_resolve(&item)?;
			Ok(serde_json::to_value(resolved)?)
		},
		"hover" => {
			let pos = parse_position(rope, &params);
			let hover = client.hover(path, pos)?;
			Ok(serde_json::to_value(hover)?)
		},
		"signatureHelp" => {
			let pos = parse_position(rope, &params);
			let sig = client.signature_help(path, pos)?;
			Ok(serde_json::to_value(sig)?)
		},
		"definition" => {
			let pos = parse_position(rope, &params);
			let locs = client.definition(path, pos)?;
			Ok(serde_json::to_value(locs)?)
		},
		"declaration" => {
			let pos = parse_position(rope, &params);
			let locs = client.declaration(path, pos)?;
			Ok(serde_json::to_value(locs)?)
		},
		"typeDefinition" => {
			let pos = parse_position(rope, &params);
			let locs = client.type_definition(path, pos)?;
			Ok(serde_json::to_value(locs)?)
		},
		"implementation" => {
			let pos = parse_position(rope, &params);
			let locs = client.implementation(path, pos)?;
			Ok(serde_json::to_value(locs)?)
		},
		"references" => {
			let pos = parse_position(rope, &params);
			let include_decl = params
				.get("includeDeclaration")
				.and_then(Value::as_bool)
				.unwrap_or(true);
			let locs = client.references(path, pos, include_decl)?;
			Ok(serde_json::to_value(locs)?)
		},
		"documentHighlight" => {
			let pos = parse_position(rope, &params);
			let highlights = client.document_highlight(path, pos)?;
			Ok(serde_json::to_value(highlights)?)
		},
		"codeAction" => {
			let range = parse_range(rope, &params);
			let diags = mgr.diagnostics_for(path);
			let actions = client.code_action(path, range, &diags)?;
			Ok(serde_json::to_value(actions)?)
		},
		"codeActionResolve" => {
			let action: CodeAction = serde_json::from_value(params)?;
			let resolved = client.code_action_resolve(&action)?;
			Ok(serde_json::to_value(resolved)?)
		},
		"prepareRename" => {
			let pos = parse_position(rope, &params);
			let prep = client.prepare_rename(path, pos)?;
			Ok(serde_json::to_value(prep)?)
		},
		"rename" => {
			let pos = parse_position(rope, &params);
			let new_name = params
				.get("newName")
				.and_then(Value::as_str)
				.unwrap_or_default();
			let edit = client.rename(path, pos, new_name)?;
			Ok(serde_json::to_value(edit)?)
		},
		"documentSymbol" => {
			let syms = client.document_symbol(path)?;
			Ok(serde_json::to_value(syms)?)
		},
		"workspaceSymbol" => {
			let query = params
				.get("query")
				.and_then(Value::as_str)
				.unwrap_or_default();
			let syms = client.workspace_symbol(query)?;
			Ok(serde_json::to_value(syms)?)
		},
		"formatting" => {
			let opts = params
				.get("options")
				.and_then(|v| serde_json::from_value::<FormattingOptions>(v.clone()).ok())
				.unwrap_or(FormattingOptions {
					tab_size:                 4,
					insert_spaces:            false,
					trim_trailing_whitespace: Some(true),
					insert_final_newline:     Some(true),
				});
			let edits = client.formatting(path, &opts)?;
			Ok(serde_json::to_value(edits)?)
		},
		"rangeFormatting" => {
			let range = parse_range(rope, &params);
			let opts = params
				.get("options")
				.and_then(|v| serde_json::from_value::<FormattingOptions>(v.clone()).ok())
				.unwrap_or(FormattingOptions {
					tab_size:                 4,
					insert_spaces:            false,
					trim_trailing_whitespace: Some(true),
					insert_final_newline:     Some(true),
				});
			let edits = client.range_formatting(path, range, &opts)?;
			Ok(serde_json::to_value(edits)?)
		},
		"inlayHint" => {
			let range = parse_range(rope, &params);
			let hints = client.inlay_hint(path, range)?;
			let resolved = hints.into_iter().map(|hint| LspInlay {
				byte:          stencil_lsp::position::position_to_byte(rope, hint.position),
				label:         hint.label,
				kind:          hint.kind,
				padding_left:  hint.padding_left.unwrap_or(false),
				padding_right: hint.padding_right.unwrap_or(false),
				tooltip:       hint.tooltip,
			});
			Ok(ValueSerializer.collect_seq(resolved)?)
		},
		"semanticTokens" => {
			let byte = |key: &str| params.get(key).and_then(Value::as_u64).map(|b| b as usize);
			let bytes = byte("startByte").unwrap_or(0)..byte("endByte").unwrap_or(rope.len());
			let answer = client.semantic_tokens(path, rope, bytes)?;
			Ok(serde_json::to_value(LspSemantic {
				types:  answer.types.to_vec(),
				tokens: answer
					.tokens
					.into_iter()
					.map(|t| (t.bytes.start, t.bytes.end, t.ty))
					.collect(),
			})?)
		},
		_ => Err(LspError::Unsupported("method")),
	}
}

/// Parses a `WorkspaceEdit` JSON payload sent via `applyWorkspaceEdit`.
pub(crate) fn parse_workspace_edit(params_json: &str) -> Result<WorkspaceEdit, String> {
	serde_json::from_str::<WorkspaceEdit>(params_json).map_err(|e| e.to_string())
}

/// Spawns a helper applying disk-only edits for closed files and reporting
/// back.
pub(crate) fn apply_closed_edits_async(
	id: u64,
	open_applied: usize,
	closed: Vec<(PathBuf, Vec<stencil_lsp::types::TextEdit>)>,
	sink: Sink,
) {
	if closed.is_empty() {
		sink.send(Reply::LspResponse {
			id,
			ok: true,
			payload_json: json!({ "files": open_applied }).to_string(),
		});
		return;
	}
	let _ = stencil_thread::Builder::new("tern-lsp-edit", Qos::User).spawn(move || {
		let mut count = open_applied;
		for (path, edits) in closed {
			if let Err(err) = apply_edits_to_disk(&path, &edits) {
				sink.send(Reply::LspResponse {
					id,
					ok: false,
					payload_json: serde_json::to_string(&err).unwrap_or_else(|_| "\"error\"".to_owned()),
				});
				return;
			}
			count += 1;
		}
		sink.send(Reply::LspResponse {
			id,
			ok: true,
			payload_json: json!({ "files": count }).to_string(),
		});
	});
}
