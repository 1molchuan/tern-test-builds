//! Single language server process client over stdio JSON-RPC 2.0.
//!
//! Spawns a language server child process, runs dedicated `stencil-thread`
//! reader/writer/stderr loops (QoS: `Utility`), handles the LSP 3.17
//! `initialize` / `initialized` / `shutdown` / `exit` lifecycle, tracks server
//! capabilities, correlates requests with `$/cancelRequest` support, and
//! delivers server notifications via a `flume` channel.

use std::{
	io::{BufReader, BufWriter},
	path::{Path, PathBuf},
	process::{Child, Command, Stdio},
	sync::{
		Arc,
		atomic::{AtomicBool, AtomicI64, Ordering},
	},
	time::Duration,
};

use flume::{Receiver, Sender};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use stencil_hash::HashMap;
use stencil_textbuf::{ChangeSet, Rope};
use stencil_thread::Qos;

use crate::{
	LspError,
	position::{byte_range_to_lsp, changeset_to_lsp_changes},
	registry::ResolvedServer,
	rpc::{
		IncomingMessage, OutgoingNotification, OutgoingRequest, OutgoingResponse, RequestId,
		read_frame, write_frame,
	},
	types::{
		CodeAction, CodeActionOrCommand, CompletionContext, CompletionItem, CompletionList,
		CompletionResponse, Diagnostic, DocumentHighlight, DocumentSymbolResponse, FormattingOptions,
		GotoDefinitionResponse, Hover, InlayHint, Location, Position, PrepareRenameResponse,
		PublishDiagnosticsParams, Range, ServerCapabilities, ServerStatus, SignatureHelp,
		SymbolInformation, TextDocumentContentChangeEvent, TextEdit, WorkspaceEdit,
	},
	uri::path_to_uri,
};

/// Default timeout for interactive LSP requests.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Timeout for the `initialize` handshake (servers like rust-analyzer may index
/// briefly).
const INIT_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for graceful `shutdown` before terminating the child process.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Events pushed by a running [`LspClient`] to its owner.
#[derive(Clone, Debug)]
pub enum ServerEvent {
	/// Server status changed.
	Status {
		/// Server registry name.
		server:    String,
		/// Workspace root path.
		workspace: PathBuf,
		/// New status.
		status:    ServerStatus,
	},
	/// Diagnostics published for a document.
	Diagnostics {
		/// Server registry name.
		server:    String,
		/// Workspace root path.
		workspace: PathBuf,
		/// Published diagnostics payload.
		params:    PublishDiagnosticsParams,
	},
	/// Server process exited unexpectedly (not via explicit shutdown).
	Exited {
		/// Server registry name.
		server:    String,
		/// Workspace root path.
		workspace: PathBuf,
		/// Exit summary.
		reason:    String,
	},
}

/// Outgoing framed bytes sent to the writer thread.
enum WriteCmd {
	/// Pre-serialized JSON value to frame and write.
	Payload(Value),
	/// Stop the writer thread.
	Stop,
}

/// Pending request awaiting a JSON-RPC response.
type PendingSender = Sender<Result<Value, LspError>>;

/// Handle to one running language server process.
pub struct LspClient {
	/// Server name (e.g. `"rust-analyzer"`).
	name:          String,
	/// Workspace root directory.
	workspace:     PathBuf,
	/// Writer thread channel.
	write_tx:      Sender<WriteCmd>,
	/// In-flight requests indexed by JSON-RPC request ID.
	pending:       Arc<Mutex<HashMap<i64, PendingSender>>>,
	/// Monotonic request ID generator.
	next_id:       AtomicI64,
	/// Negotiated server capabilities (populated after `initialize`).
	capabilities:  Arc<Mutex<ServerCapabilities>>,
	/// Current server status.
	status:        Arc<Mutex<ServerStatus>>,
	/// Child process handle for graceful shutdown / kill.
	child:         Mutex<Option<Child>>,
	/// Set to true once explicit shutdown has begun.
	shutting_down: Arc<AtomicBool>,
	/// Event sink to notify the manager.
	events:        Sender<ServerEvent>,
}

impl LspClient {
	/// Spawns the language server described by `spec` and performs the LSP 3.17
	/// `initialize` / `initialized` handshake synchronously (call from a
	/// worker thread, never the UI thread).
	pub fn start(spec: &ResolvedServer, events: Sender<ServerEvent>) -> Result<Arc<Self>, LspError> {
		let _ = events.send(ServerEvent::Status {
			server:    spec.name.clone(),
			workspace: spec.workspace_root.clone(),
			status:    ServerStatus::Starting,
		});

		let mut cmd = Command::new(&spec.command);
		cmd.args(&spec.args)
			.current_dir(&spec.workspace_root)
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped());

		let mut child = cmd.spawn().map_err(|source| {
			let msg = format!("failed to spawn `{}`: {source}", spec.command);
			let _ = events.send(ServerEvent::Status {
				server:    spec.name.clone(),
				workspace: spec.workspace_root.clone(),
				status:    ServerStatus::Error(msg),
			});
			LspError::Spawn { command: spec.command.clone(), source }
		})?;

		let stdin = child.stdin.take().ok_or(LspError::Closed)?;
		let stdout = child.stdout.take().ok_or(LspError::Closed)?;
		let stderr = child.stderr.take();

		let (write_tx, write_rx) = flume::unbounded::<WriteCmd>();
		let pending: Arc<Mutex<HashMap<i64, PendingSender>>> =
			Arc::new(Mutex::new(HashMap::default()));
		let capabilities = Arc::new(Mutex::new(ServerCapabilities::default()));
		let status = Arc::new(Mutex::new(ServerStatus::Starting));
		let shutting_down = Arc::new(AtomicBool::new(false));

		let client = Arc::new(Self {
			name:          spec.name.clone(),
			workspace:     spec.workspace_root.clone(),
			write_tx:      write_tx.clone(),
			pending:       Arc::clone(&pending),
			next_id:       AtomicI64::new(1),
			capabilities:  Arc::clone(&capabilities),
			status:        Arc::clone(&status),
			child:         Mutex::new(Some(child)),
			shutting_down: Arc::clone(&shutting_down),
			events:        events.clone(),
		});

		// Writer thread.
		let writer_name = format!("lsp-w-{}", spec.name);
		stencil_thread::Builder::new(writer_name, Qos::Utility)
			.spawn(move || {
				let mut writer = BufWriter::new(stdin);
				while let Ok(cmd) = write_rx.recv() {
					match cmd {
						WriteCmd::Payload(val) => {
							if let Err(err) = write_frame(&mut writer, &val) {
								tracing::debug!(error = %err, "LSP writer closed");
								break;
							}
						},
						WriteCmd::Stop => break,
					}
				}
			})
			.map_err(LspError::Io)?;

		// Stderr drain thread (prevents pipe deadlocks).
		if let Some(stderr) = stderr {
			let srv_name = spec.name.clone();
			let _ = stencil_thread::Builder::new(format!("lsp-e-{srv_name}"), Qos::Background).spawn(
				move || {
					use std::io::BufRead as _;
					let mut reader = BufReader::new(stderr);
					let mut line = String::new();
					loop {
						line.clear();
						match reader.read_line(&mut line) {
							Ok(0) | Err(_) => break,
							Ok(_) => {
								let msg = line.trim_end();
								if !msg.is_empty() {
									tracing::debug!(server = %srv_name, stderr = %msg, "LSP stderr");
								}
							},
						}
					}
				},
			);
		}

		// Reader thread.
		{
			let pending = Arc::clone(&pending);
			let srv_name = spec.name.clone();
			let workspace = spec.workspace_root.clone();
			let shutting_down = Arc::clone(&shutting_down);
			let status = Arc::clone(&status);
			stencil_thread::Builder::new(format!("lsp-r-{srv_name}"), Qos::Utility)
				.spawn(move || {
					let mut reader = BufReader::new(stdout);
					let exit_reason = loop {
						match read_frame(&mut reader) {
							Ok(Some(msg)) => {
								handle_incoming(&srv_name, &workspace, msg, &pending, &write_tx, &events);
							},
							Ok(None) => break "EOF".to_owned(),
							Err(err) => break err.to_string(),
						}
					};
					// Fail all pending requests.
					let drained: Vec<_> = pending.lock().drain().collect();
					for (_, tx) in drained {
						let _ = tx.send(Err(LspError::Closed));
					}
					if !shutting_down.load(Ordering::Acquire) {
						let err_status = ServerStatus::Error(format!("exited: {exit_reason}"));
						*status.lock() = err_status.clone();
						let _ = events.send(ServerEvent::Status {
							server:    srv_name.clone(),
							workspace: workspace.clone(),
							status:    err_status,
						});
						let _ = events.send(ServerEvent::Exited {
							server: srv_name,
							workspace,
							reason: exit_reason,
						});
					}
				})
				.map_err(LspError::Io)?;
		}

		// Perform LSP `initialize` handshake.
		if let Err(err) = client.initialize(spec) {
			client.shutdown();
			let msg = err.to_string();
			*client.status.lock() = ServerStatus::Error(msg.clone());
			let _ = client.events.send(ServerEvent::Status {
				server:    spec.name.clone(),
				workspace: spec.workspace_root.clone(),
				status:    ServerStatus::Error(msg),
			});
			return Err(err);
		}

		*client.status.lock() = ServerStatus::Ready;
		let _ = client.events.send(ServerEvent::Status {
			server:    spec.name.clone(),
			workspace: spec.workspace_root.clone(),
			status:    ServerStatus::Ready,
		});
		Ok(client)
	}

	/// Server name.
	#[must_use]
	pub fn name(&self) -> &str {
		&self.name
	}

	/// Workspace root path.
	#[must_use]
	pub fn workspace(&self) -> &Path {
		&self.workspace
	}

	/// Current server status.
	#[must_use]
	pub fn status(&self) -> ServerStatus {
		self.status.lock().clone()
	}

	/// Negotiated server capabilities.
	#[must_use]
	pub fn capabilities(&self) -> ServerCapabilities {
		self.capabilities.lock().clone()
	}

	/// Sends `initialize` and `initialized`.
	fn initialize(&self, spec: &ResolvedServer) -> Result<(), LspError> {
		let root_uri = path_to_uri(&spec.workspace_root);
		let workspace_name = spec
			.workspace_root
			.file_name()
			.and_then(|n| n.to_str())
			.unwrap_or("workspace");
		let mut params = json!({
			"processId": std::process::id(),
			"clientInfo": {
				"name": "stencil-lsp",
				"version": env!("CARGO_PKG_VERSION"),
			},
			"rootUri": root_uri,
			"workspaceFolders": [{
				"uri": root_uri,
				"name": workspace_name,
			}],
			"capabilities": client_capabilities_json(),
		});
		if let Some(opts) = &spec.initialization_options
			&& let Some(obj) = params.as_object_mut()
		{
			obj.insert("initializationOptions".to_owned(), opts.clone());
		}

		let result: Value = self.request_with_timeout("initialize", Some(params), INIT_TIMEOUT)?;
		if let Some(caps) = result.get("capabilities") {
			*self.capabilities.lock() = ServerCapabilities::from_raw(caps);
		}
		self.notify("initialized", Some(json!({})))?;
		Ok(())
	}

	/// Cleanly shuts down the server (`shutdown` → `exit`), killing the child
	/// if it does not exit promptly.
	pub fn shutdown(&self) {
		if self.shutting_down.swap(true, Ordering::AcqRel) {
			return;
		}
		*self.status.lock() = ServerStatus::Stopped;
		let _ = self.request_with_timeout::<Value>("shutdown", None, SHUTDOWN_TIMEOUT);
		let _ = self.notify("exit", None);
		let _ = self.write_tx.send(WriteCmd::Stop);
		let child = self.child.lock().take();
		if let Some(mut child) = child {
			// Give the process a short window to exit cleanly before killing.
			let deadline = std::time::Instant::now() + Duration::from_millis(250);
			loop {
				if matches!(child.try_wait(), Ok(Some(_))) {
					break;
				}
				if std::time::Instant::now() >= deadline {
					let _ = child.kill();
					let _ = child.wait();
					break;
				}
				std::thread::sleep(Duration::from_millis(10));
			}
		}
		let _ = self.events.send(ServerEvent::Status {
			server:    self.name.clone(),
			workspace: self.workspace.clone(),
			status:    ServerStatus::Stopped,
		});
	}

	/// Sends a JSON-RPC notification (no response expected).
	pub fn notify(&self, method: &str, params: Option<Value>) -> Result<(), LspError> {
		let msg = serde_json::to_value(OutgoingNotification { jsonrpc: "2.0", method, params })?;
		self
			.write_tx
			.send(WriteCmd::Payload(msg))
			.map_err(|_| LspError::Closed)
	}

	/// Starts a JSON-RPC request and returns `(request_id, response_receiver)`
	/// so callers can wait or cancel via [`Self::cancel`].
	pub fn send_request(
		&self,
		method: &str,
		params: Option<Value>,
	) -> Result<(i64, Receiver<Result<Value, LspError>>), LspError> {
		let id = self.next_id.fetch_add(1, Ordering::Relaxed);
		let (tx, rx) = flume::bounded(1);
		self.pending.lock().insert(id, tx);
		let msg = serde_json::to_value(OutgoingRequest {
			jsonrpc: "2.0",
			id: RequestId::Num(id),
			method,
			params,
		})?;
		if self.write_tx.send(WriteCmd::Payload(msg)).is_err() {
			self.pending.lock().remove(&id);
			return Err(LspError::Closed);
		}
		Ok((id, rx))
	}

	/// Cancels an in-flight request via `$/cancelRequest`.
	pub fn cancel(&self, id: i64) {
		let pending_tx = self.pending.lock().remove(&id);
		if let Some(tx) = pending_tx {
			let _ = tx.send(Err(LspError::Canceled));
		}
		let _ = self.notify("$/cancelRequest", Some(json!({ "id": id })));
	}

	/// Sends a request and waits up to `timeout`, decoding the JSON result.
	pub fn request_with_timeout<T: DeserializeOwned>(
		&self,
		method: &str,
		params: Option<Value>,
		timeout: Duration,
	) -> Result<T, LspError> {
		let (id, rx) = self.send_request(method, params)?;
		match rx.recv_timeout(timeout) {
			Ok(Ok(val)) => Ok(serde_json::from_value(val)?),
			Ok(Err(err)) => Err(err),
			Err(flume::RecvTimeoutError::Timeout) => {
				self.cancel(id);
				Err(LspError::Timeout)
			},
			Err(flume::RecvTimeoutError::Disconnected) => Err(LspError::Closed),
		}
	}

	/// Sends a request with [`REQUEST_TIMEOUT`].
	pub fn request<T: DeserializeOwned>(
		&self,
		method: &str,
		params: Option<Value>,
	) -> Result<T, LspError> {
		self.request_with_timeout(method, params, REQUEST_TIMEOUT)
	}

	// ---- Document synchronization ----

	/// Sends `textDocument/didOpen`.
	pub fn did_open(
		&self,
		path: &Path,
		language_id: &str,
		version: i32,
		text: &str,
	) -> Result<(), LspError> {
		self.notify(
			"textDocument/didOpen",
			Some(json!({
				"textDocument": {
					"uri": path_to_uri(path),
					"languageId": language_id,
					"version": version,
					"text": text,
				}
			})),
		)
	}

	/// Sends `textDocument/didChange`, using incremental UTF-16 edits when the
	/// server supports incremental sync or full text otherwise.
	pub fn did_change(
		&self,
		path: &Path,
		version: i32,
		before: &Rope,
		changes: &ChangeSet,
		after: &Rope,
	) -> Result<(), LspError> {
		let incremental = self.capabilities.lock().incremental_sync;
		let content_changes: Vec<TextDocumentContentChangeEvent> = if incremental {
			changeset_to_lsp_changes(before, changes)
		} else {
			vec![TextDocumentContentChangeEvent { range: None, text: after.to_string() }]
		};
		if content_changes.is_empty() {
			return Ok(());
		}
		self.notify(
			"textDocument/didChange",
			Some(json!({
				"textDocument": {
					"uri": path_to_uri(path),
					"version": version,
				},
				"contentChanges": content_changes,
			})),
		)
	}

	/// Sends `textDocument/didSave`.
	pub fn did_save(&self, path: &Path, text: Option<&str>) -> Result<(), LspError> {
		let mut params = json!({
			"textDocument": { "uri": path_to_uri(path) }
		});
		if let Some(t) = text
			&& let Some(obj) = params.as_object_mut()
		{
			obj.insert("text".to_owned(), Value::String(t.to_owned()));
		}
		self.notify("textDocument/didSave", Some(params))
	}

	/// Sends `textDocument/didClose`.
	pub fn did_close(&self, path: &Path) -> Result<(), LspError> {
		self.notify(
			"textDocument/didClose",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) }
			})),
		)
	}

	// ---- Code Intelligence requests ----

	/// `textDocument/completion`.
	pub fn completion(
		&self,
		path: &Path,
		position: Position,
		context: Option<CompletionContext>,
	) -> Result<CompletionList, LspError> {
		let mut params = json!({
			"textDocument": { "uri": path_to_uri(path) },
			"position": position,
		});
		if let Some(ctx) = context
			&& let Some(obj) = params.as_object_mut()
		{
			obj.insert("context".to_owned(), serde_json::to_value(ctx)?);
		}
		let resp: Option<CompletionResponse> =
			self.request("textDocument/completion", Some(params))?;
		Ok(resp.map_or_default(CompletionResponse::into_list))
	}

	/// `completionItem/resolve`.
	pub fn completion_resolve(&self, item: &CompletionItem) -> Result<CompletionItem, LspError> {
		if !self.capabilities.lock().completion_resolve {
			return Ok(item.clone());
		}
		self.request("completionItem/resolve", Some(serde_json::to_value(item)?))
	}

	/// `textDocument/hover`.
	pub fn hover(&self, path: &Path, position: Position) -> Result<Option<Hover>, LspError> {
		self.request(
			"textDocument/hover",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"position": position,
			})),
		)
	}

	/// `textDocument/signatureHelp`.
	pub fn signature_help(
		&self,
		path: &Path,
		position: Position,
	) -> Result<Option<SignatureHelp>, LspError> {
		self.request(
			"textDocument/signatureHelp",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"position": position,
			})),
		)
	}

	/// `textDocument/definition`.
	pub fn definition(&self, path: &Path, position: Position) -> Result<Vec<Location>, LspError> {
		self.goto_request("textDocument/definition", path, position)
	}

	/// `textDocument/declaration`.
	pub fn declaration(&self, path: &Path, position: Position) -> Result<Vec<Location>, LspError> {
		self.goto_request("textDocument/declaration", path, position)
	}

	/// `textDocument/typeDefinition`.
	pub fn type_definition(
		&self,
		path: &Path,
		position: Position,
	) -> Result<Vec<Location>, LspError> {
		self.goto_request("textDocument/typeDefinition", path, position)
	}

	/// `textDocument/implementation`.
	pub fn implementation(
		&self,
		path: &Path,
		position: Position,
	) -> Result<Vec<Location>, LspError> {
		self.goto_request("textDocument/implementation", path, position)
	}

	fn goto_request(
		&self,
		method: &str,
		path: &Path,
		position: Position,
	) -> Result<Vec<Location>, LspError> {
		let resp: Option<GotoDefinitionResponse> = self.request(
			method,
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"position": position,
			})),
		)?;
		Ok(resp.map_or_default(GotoDefinitionResponse::into_locations))
	}

	/// `textDocument/references`.
	pub fn references(
		&self,
		path: &Path,
		position: Position,
		include_declaration: bool,
	) -> Result<Vec<Location>, LspError> {
		let resp: Option<Vec<Location>> = self.request(
			"textDocument/references",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"position": position,
				"context": { "includeDeclaration": include_declaration },
			})),
		)?;
		Ok(resp.unwrap_or_default())
	}

	/// `textDocument/documentHighlight`.
	pub fn document_highlight(
		&self,
		path: &Path,
		position: Position,
	) -> Result<Vec<DocumentHighlight>, LspError> {
		let resp: Option<Vec<DocumentHighlight>> = self.request(
			"textDocument/documentHighlight",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"position": position,
			})),
		)?;
		Ok(resp.unwrap_or_default())
	}

	/// `textDocument/codeAction`.
	pub fn code_action(
		&self,
		path: &Path,
		range: Range,
		diagnostics: &[Diagnostic],
	) -> Result<Vec<CodeActionOrCommand>, LspError> {
		let resp: Option<Vec<CodeActionOrCommand>> = self.request(
			"textDocument/codeAction",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"range": range,
				"context": { "diagnostics": diagnostics },
			})),
		)?;
		Ok(resp.unwrap_or_default())
	}

	/// `codeAction/resolve`.
	pub fn code_action_resolve(&self, action: &CodeAction) -> Result<CodeAction, LspError> {
		self.request("codeAction/resolve", Some(serde_json::to_value(action)?))
	}

	/// `textDocument/prepareRename`.
	pub fn prepare_rename(
		&self,
		path: &Path,
		position: Position,
	) -> Result<Option<PrepareRenameResponse>, LspError> {
		if !self.capabilities.lock().prepare_rename {
			return Ok(None);
		}
		self.request(
			"textDocument/prepareRename",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"position": position,
			})),
		)
	}

	/// `textDocument/rename`.
	pub fn rename(
		&self,
		path: &Path,
		position: Position,
		new_name: &str,
	) -> Result<Option<WorkspaceEdit>, LspError> {
		self.request(
			"textDocument/rename",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"position": position,
				"newName": new_name,
			})),
		)
	}

	/// `textDocument/documentSymbol`.
	pub fn document_symbol(&self, path: &Path) -> Result<Option<DocumentSymbolResponse>, LspError> {
		self.request(
			"textDocument/documentSymbol",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
			})),
		)
	}

	/// `workspace/symbol`.
	pub fn workspace_symbol(&self, query: &str) -> Result<Vec<SymbolInformation>, LspError> {
		let resp: Option<Vec<SymbolInformation>> =
			self.request("workspace/symbol", Some(json!({ "query": query })))?;
		Ok(resp.unwrap_or_default())
	}

	/// `textDocument/formatting`.
	pub fn formatting(
		&self,
		path: &Path,
		options: &FormattingOptions,
	) -> Result<Vec<TextEdit>, LspError> {
		let resp: Option<Vec<TextEdit>> = self.request(
			"textDocument/formatting",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"options": options,
			})),
		)?;
		Ok(resp.unwrap_or_default())
	}

	/// `textDocument/rangeFormatting`.
	pub fn range_formatting(
		&self,
		path: &Path,
		range: Range,
		options: &FormattingOptions,
	) -> Result<Vec<TextEdit>, LspError> {
		let resp: Option<Vec<TextEdit>> = self.request(
			"textDocument/rangeFormatting",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"range": range,
				"options": options,
			})),
		)?;
		Ok(resp.unwrap_or_default())
	}

	/// `textDocument/inlayHint`.
	pub fn inlay_hint(&self, path: &Path, range: Range) -> Result<Vec<InlayHint>, LspError> {
		if !self.capabilities.lock().inlay_hint {
			return Ok(Vec::new());
		}
		let resp: Option<Vec<InlayHint>> = self.request(
			"textDocument/inlayHint",
			Some(json!({
				"textDocument": { "uri": path_to_uri(path) },
				"range": range,
			})),
		)?;
		Ok(resp.unwrap_or_default())
	}

	/// Convenience: `textDocument/inlayHint` over a byte range in `rope`.
	pub fn inlay_hint_bytes(
		&self,
		path: &Path,
		rope: &Rope,
		bytes: std::ops::Range<usize>,
	) -> Result<Vec<InlayHint>, LspError> {
		self.inlay_hint(path, byte_range_to_lsp(rope, bytes))
	}
}

impl Drop for LspClient {
	fn drop(&mut self) {
		self.shutdown();
	}
}

/// Processes one incoming message on the reader thread.
fn handle_incoming(
	server: &str,
	workspace: &Path,
	msg: IncomingMessage,
	pending: &Arc<Mutex<HashMap<i64, PendingSender>>>,
	write_tx: &Sender<WriteCmd>,
	events: &Sender<ServerEvent>,
) {
	match msg {
		IncomingMessage::Response { id, result, error } => {
			let RequestId::Num(num) = id else {
				return;
			};
			let Some(tx) = pending.lock().remove(&num) else {
				return;
			};
			let outcome = if let Some(err) = error {
				Err(LspError::Rpc { code: err.code, message: err.message })
			} else {
				Ok(result.unwrap_or(Value::Null))
			};
			let _ = tx.send(outcome);
		},
		IncomingMessage::Notification { method, params } => {
			if method == "textDocument/publishDiagnostics" {
				match serde_json::from_value::<PublishDiagnosticsParams>(params) {
					Ok(params) => {
						let _ = events.send(ServerEvent::Diagnostics {
							server: server.to_owned(),
							workspace: workspace.to_path_buf(),
							params,
						});
					},
					Err(error) => {
						tracing::debug!(server, %error, "failed to decode publishDiagnostics");
					},
				}
			} else if (method == "window/logMessage" || method == "window/showMessage")
				&& let Some(msg) = params.get("message").and_then(Value::as_str)
			{
				tracing::debug!(server, message = %msg, "LSP message");
			}
		},
		IncomingMessage::Request { id, method, params } => {
			// Respond cleanly to standard server-initiated requests so servers
			// never stall.
			let result = match method.as_str() {
				"workspace/configuration" => {
					let count = params
						.get("items")
						.and_then(Value::as_array)
						.map_or(0, Vec::len);
					Value::Array(vec![Value::Null; count])
				},
				"client/registerCapability"
				| "client/unregisterCapability"
				| "window/workDoneProgress/create"
				| "workspace/inlayHint/refresh"
				| "workspace/semanticTokens/refresh" => Value::Null,
				_ => Value::Null,
			};
			if let Ok(val) = serde_json::to_value(OutgoingResponse {
				jsonrpc: "2.0",
				id,
				result: Some(result),
				error: None,
			}) {
				let _ = write_tx.send(WriteCmd::Payload(val));
			}
		},
	}
}

/// Standard LSP 3.17 client capabilities advertised during `initialize`.
fn client_capabilities_json() -> Value {
	json!({
		"general": {
			"positionEncodings": ["utf-16"],
		},
		"workspace": {
			"applyEdit": true,
			"workspaceEdit": {
				"documentChanges": true,
				"resourceOperations": ["create", "rename", "delete"],
			},
			"workspaceFolders": true,
			"configuration": true,
			"symbol": { "dynamicRegistration": false },
		},
		"textDocument": {
			"synchronization": {
				"dynamicRegistration": false,
				"willSave": false,
				"willSaveWaitUntil": false,
				"didSave": true,
			},
			"completion": {
				"dynamicRegistration": false,
				"completionItem": {
					"snippetSupport": true,
					"commitCharactersSupport": true,
					"documentationFormat": ["markdown", "plaintext"],
					"deprecatedSupport": true,
					"preselectSupport": true,
					"insertReplaceSupport": true,
					"resolveSupport": {
						"properties": ["documentation", "detail", "additionalTextEdits"]
					},
				},
				"contextSupport": true,
			},
			"hover": {
				"dynamicRegistration": false,
				"contentFormat": ["markdown", "plaintext"],
			},
			"signatureHelp": {
				"dynamicRegistration": false,
				"signatureInformation": {
					"documentationFormat": ["markdown", "plaintext"],
					"parameterInformation": { "labelOffsetSupport": true },
					"activeParameterSupport": true,
				},
				"contextSupport": true,
			},
			"declaration": { "linkSupport": true },
			"definition": { "linkSupport": true },
			"typeDefinition": { "linkSupport": true },
			"implementation": { "linkSupport": true },
			"references": { "dynamicRegistration": false },
			"documentHighlight": { "dynamicRegistration": false },
			"documentSymbol": {
				"dynamicRegistration": false,
				"hierarchicalDocumentSymbolSupport": true,
			},
			"codeAction": {
				"dynamicRegistration": false,
				"codeActionLiteralSupport": {
					"codeActionKind": {
						"valueSet": [
							"",
							"quickfix",
							"refactor",
							"refactor.extract",
							"refactor.inline",
							"refactor.rewrite",
							"source",
							"source.organizeImports",
							"source.fixAll",
						]
					}
				},
				"isPreferredSupport": true,
				"dataSupport": true,
				"resolveSupport": { "properties": ["edit"] },
			},
			"formatting": { "dynamicRegistration": false },
			"rangeFormatting": { "dynamicRegistration": false },
			"rename": {
				"dynamicRegistration": false,
				"prepareSupport": true,
			},
			"publishDiagnostics": {
				"relatedInformation": true,
				"versionSupport": true,
				"tagSupport": { "valueSet": [1, 2] },
			},
			"inlayHint": {
				"dynamicRegistration": false,
			},
		},
	})
}
