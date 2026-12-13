//! Multi-workspace, multi-language LSP manager.
//!
//! Designed to run inside a file hub / daemon so all attached windows share one
//! language server process per `(server_name, workspace_root)`.
//!
//! **Critical invariant**: when [`LspConfig::enabled`] is `false` (the
//! default), ZERO language servers are spawned and all document/query methods
//! return immediately without allocating or touching `$PATH`.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
	time::{Duration, Instant},
};

use flume::{Receiver, Sender};
use parking_lot::Mutex;
use stencil_hash::HashMap;
use stencil_textbuf::{ChangeSet, Rope};
use stencil_thread::Qos;

use crate::{
	client::{LspClient, ServerEvent},
	registry::{ResolvedServer, resolve_server},
	types::{Diagnostic, LspConfig, ServerCapabilities, ServerStatus},
	uri::uri_to_path,
};

/// Maximum automatic restarts within [`RESTART_WINDOW`] before marking a server
/// as [`ServerStatus::Error`].
const MAX_RESTARTS: usize = 3;
/// Sliding window for bounded crash restarts.
const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// Key identifying a shared language server instance.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ServerKey {
	/// Registry server name (e.g. `"rust-analyzer"`).
	name:      String,
	/// Canonical workspace root.
	workspace: PathBuf,
}

/// Snapshot of an open document tracked by the manager (kept even while LSP is
/// toggled off so toggling ON can immediately send `didOpen` for open files).
#[derive(Clone)]
struct TrackedDoc {
	/// Current document version.
	version: i32,
	/// Latest rope snapshot.
	text:    Rope,
	/// Server instance currently synced with this document (if any).
	server:  Option<ServerKey>,
}

/// State of one managed server slot.
enum ServerSlot {
	/// Currently starting on a background thread.
	Starting {
		/// Resolved launch spec.
		spec: ResolvedServer,
	},
	/// Running and initialized.
	Running {
		/// Resolved launch spec.
		spec:   ResolvedServer,
		/// Live client handle.
		client: Arc<LspClient>,
	},
	/// Failed or exceeded crash restart budget.
	Failed {
		/// Last error message.
		error: String,
	},
}

/// Events emitted by [`LspManager`] for the host / file hub to forward to
/// windows.
#[derive(Clone, Debug)]
pub enum ManagerEvent {
	/// Diagnostics for `path` were updated (empty vector clears diagnostics).
	Diagnostics {
		/// File path.
		path:        PathBuf,
		/// Current LSP diagnostics.
		diagnostics: Vec<Diagnostic>,
	},
	/// Language server status changed for a workspace/server.
	Status {
		/// Server name.
		server:       String,
		/// Language ID.
		language:     String,
		/// Workspace root.
		workspace:    PathBuf,
		/// Status.
		status:       ServerStatus,
		/// Server capabilities once ready.
		capabilities: Option<ServerCapabilities>,
	},
}

/// Shared mutable state inside [`LspManager`].
struct Inner {
	config:      LspConfig,
	docs:        HashMap<PathBuf, TrackedDoc>,
	servers:     HashMap<ServerKey, ServerSlot>,
	restarts:    HashMap<ServerKey, Vec<Instant>>,
	diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
}

/// Manages language server lifecycles across workspaces and open documents.
pub struct LspManager {
	inner:      Arc<Mutex<Inner>>,
	/// Events emitted outward to the host.
	out_tx:     Sender<ManagerEvent>,
	/// Receiver for outward events.
	out_rx:     Receiver<ManagerEvent>,
	/// Internal channel from `LspClient` instances.
	server_tx:  Sender<ServerEvent>,
	/// Generation counter incremented whenever config disables LSP, so in-flight
	/// background spawns notice and shut down immediately.
	generation: Arc<std::sync::atomic::AtomicU64>,
}

impl LspManager {
	/// Creates a new manager with `config` (defaults to `enabled = false`).
	#[must_use]
	pub fn new(config: LspConfig) -> Arc<Self> {
		let (out_tx, out_rx) = flume::unbounded();
		let (server_tx, server_rx) = flume::unbounded();
		let inner = Arc::new(Mutex::new(Inner {
			config,
			docs: HashMap::default(),
			servers: HashMap::default(),
			restarts: HashMap::default(),
			diagnostics: HashMap::default(),
		}));
		let generation = Arc::new(std::sync::atomic::AtomicU64::new(1));
		let mgr = Arc::new(Self {
			inner: Arc::clone(&inner),
			out_tx,
			out_rx,
			server_tx,
			generation: Arc::clone(&generation),
		});

		// Spawn lightweight forwarder thread handling server events + crash
		// restarts.
		let weak = Arc::downgrade(&mgr);
		let _ = stencil_thread::Builder::new("lsp-manager", Qos::Utility).spawn(move || {
			while let Ok(ev) = server_rx.recv() {
				let Some(mgr) = weak.upgrade() else {
					break;
				};
				mgr.handle_server_event(ev);
			}
		});

		mgr
	}

	/// Receiver for [`ManagerEvent`]s (diagnostics & status updates).
	#[must_use]
	pub const fn events(&self) -> &Receiver<ManagerEvent> {
		&self.out_rx
	}

	/// Current configuration snapshot.
	#[must_use]
	pub fn config(&self) -> LspConfig {
		self.inner.lock().config.clone()
	}

	/// Whether LSP is currently enabled.
	#[must_use]
	pub fn is_enabled(&self) -> bool {
		self.inner.lock().config.enabled
	}

	/// Updates runtime configuration.
	///
	/// - Turning `enabled` OFF immediately shuts down all running servers and
	///   emits empty diagnostics for every previously diagnosed document.
	/// - Turning `enabled` ON immediately attaches all currently tracked open
	///   documents and starts matching servers.
	pub fn set_config(self: &Arc<Self>, config: LspConfig) {
		let (was_enabled, servers_changed, to_shutdown, diag_paths, docs_to_open) = {
			let mut inner = self.inner.lock();
			let was_enabled = inner.config.enabled;
			let servers_changed = inner.config.servers != config.servers;
			inner.config = config.clone();

			if !config.enabled || (was_enabled && servers_changed) {
				self
					.generation
					.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
				let mut clients = Vec::new();
				let mut statuses = Vec::new();
				for (key, slot) in inner.servers.drain() {
					match slot {
						ServerSlot::Running { client, spec } => {
							statuses.push((key.name, spec.language_id, key.workspace));
							clients.push(client);
						},
						ServerSlot::Starting { spec } => {
							statuses.push((key.name, spec.language_id, key.workspace));
						},
						ServerSlot::Failed { .. } => {},
					}
				}
				for doc in inner.docs.values_mut() {
					doc.server = None;
				}
				inner.restarts.clear();
				let diag_paths: Vec<PathBuf> = inner.diagnostics.drain().map(|(p, _)| p).collect();
				for (server, language, workspace) in statuses {
					let _ = self.out_tx.send(ManagerEvent::Status {
						server,
						language,
						workspace,
						status: ServerStatus::Stopped,
						capabilities: None,
					});
				}
				let reopen = if config.enabled {
					inner.docs.keys().cloned().collect::<Vec<_>>()
				} else {
					Vec::new()
				};
				(was_enabled, servers_changed, clients, diag_paths, reopen)
			} else if config.enabled && !was_enabled {
				let reopen = inner.docs.keys().cloned().collect::<Vec<_>>();
				(was_enabled, false, Vec::new(), Vec::new(), reopen)
			} else {
				(was_enabled, false, Vec::new(), Vec::new(), Vec::new())
			}
		};

		// Shut down old servers off-lock.
		if !to_shutdown.is_empty() {
			let _ = stencil_thread::Builder::new("lsp-shutdown", Qos::Utility).spawn(move || {
				for client in to_shutdown {
					client.shutdown();
				}
			});
		}
		for path in diag_paths {
			let _ = self
				.out_tx
				.send(ManagerEvent::Diagnostics { path, diagnostics: Vec::new() });
		}
		if config.enabled && (!was_enabled || servers_changed) {
			for path in &docs_to_open {
				self.ensure_doc_attached(path);
			}
		}
	}

	/// Records an open document; if LSP is enabled, starts or attaches to its
	/// matching language server.
	pub fn did_open(self: &Arc<Self>, path: PathBuf, version: i32, text: Rope) {
		{
			let mut inner = self.inner.lock();
			inner
				.docs
				.insert(path.clone(), TrackedDoc { version, text, server: None });
			if !inner.config.enabled {
				return;
			}
		}
		self.ensure_doc_attached(&path);
	}

	/// Applies a document change; forwards incremental `didChange` if a server
	/// is running for `path`.
	pub fn did_change(
		self: &Arc<Self>,
		path: &Path,
		version: i32,
		before: &Rope,
		changes: &ChangeSet,
		after: Rope,
	) {
		let client = {
			let mut inner = self.inner.lock();
			let server = {
				let Some(doc) = inner.docs.get_mut(path) else {
					return;
				};
				doc.version = version;
				doc.text = after.clone();
				doc.server.clone()
			};
			if !inner.config.enabled {
				return;
			}
			server.and_then(|key| match inner.servers.get(&key) {
				Some(ServerSlot::Running { client, .. }) => Some(Arc::clone(client)),
				_ => None,
			})
		};
		if let Some(client) = client {
			let _ = client.did_change(path, version, before, changes, &after);
		}
	}

	/// Notifies `didSave` if LSP is enabled and a server is attached to `path`.
	pub fn did_save(&self, path: &Path, text: Option<&Rope>) {
		let client = {
			let inner = self.inner.lock();
			if !inner.config.enabled {
				return;
			}
			inner
				.docs
				.get(path)
				.and_then(|d| d.server.as_ref())
				.and_then(|key| match inner.servers.get(key) {
					Some(ServerSlot::Running { client, .. }) => Some(Arc::clone(client)),
					_ => None,
				})
		};
		if let Some(client) = client {
			let owned = text.map(ToString::to_string);
			let _ = client.did_save(path, owned.as_deref());
		}
	}

	/// Closes a tracked document and sends `didClose` to its server if active.
	pub fn did_close(&self, path: &Path) {
		let (client, had_diags) = {
			let mut inner = self.inner.lock();
			let had_diags = inner.diagnostics.remove(path).is_some();
			let server = inner.docs.remove(path).and_then(|d| d.server);
			let client = server.and_then(|key| match inner.servers.get(&key) {
				Some(ServerSlot::Running { client, .. }) => Some(Arc::clone(client)),
				_ => None,
			});
			(client, had_diags)
		};
		if let Some(client) = client {
			let _ = client.did_close(path);
		}
		if had_diags {
			let _ = self.out_tx.send(ManagerEvent::Diagnostics {
				path:        path.to_path_buf(),
				diagnostics: Vec::new(),
			});
		}
	}

	/// Returns the active [`LspClient`] for `path`, if enabled and ready.
	#[must_use]
	pub fn client_for(&self, path: &Path) -> Option<Arc<LspClient>> {
		let inner = self.inner.lock();
		if !inner.config.enabled {
			return None;
		}
		let key = inner.docs.get(path)?.server.as_ref()?;
		match inner.servers.get(key) {
			Some(ServerSlot::Running { client, .. }) => Some(Arc::clone(client)),
			_ => None,
		}
	}

	/// Returns the current status + server name for `path`, if any.
	#[must_use]
	pub fn status_for(&self, path: &Path) -> Option<(String, ServerStatus)> {
		let inner = self.inner.lock();
		if !inner.config.enabled {
			return None;
		}
		let key = inner.docs.get(path)?.server.as_ref()?;
		let status = match inner.servers.get(key)? {
			ServerSlot::Starting { .. } => ServerStatus::Starting,
			ServerSlot::Running { client, .. } => client.status(),
			ServerSlot::Failed { error } => ServerStatus::Error(error.clone()),
		};
		Some((key.name.clone(), status))
	}

	/// Returns the cached diagnostics for `path`.
	#[must_use]
	pub fn diagnostics_for(&self, path: &Path) -> Vec<Diagnostic> {
		self
			.inner
			.lock()
			.diagnostics
			.get(path)
			.cloned()
			.unwrap_or_default()
	}

	/// Restarts the language server serving `path` (or all running servers if
	/// `path` is `None`).
	pub fn restart(self: &Arc<Self>, path: Option<&Path>) {
		let (to_stop, docs_to_reattach) = {
			let mut inner = self.inner.lock();
			if !inner.config.enabled {
				return;
			}
			let target_key = path.and_then(|p| inner.docs.get(p)?.server.clone());
			let keys: Vec<ServerKey> = match target_key {
				Some(k) => vec![k],
				None => inner.servers.keys().cloned().collect(),
			};
			let mut clients = Vec::new();
			for k in &keys {
				inner.restarts.remove(k);
				if let Some(ServerSlot::Running { client, .. }) = inner.servers.remove(k) {
					clients.push(client);
				} else {
					inner.servers.remove(k);
				}
			}
			let mut docs = Vec::new();
			for (doc_path, doc) in &mut inner.docs {
				if doc.server.as_ref().is_some_and(|s| keys.contains(s))
					|| path == Some(doc_path.as_path())
				{
					doc.server = None;
					docs.push(doc_path.clone());
				}
			}
			(clients, docs)
		};

		for client in to_stop {
			client.shutdown();
		}
		for doc_path in docs_to_reattach {
			self.ensure_doc_attached(&doc_path);
		}
	}

	/// Shuts down all running servers cleanly.
	pub fn shutdown_all(&self) {
		self
			.generation
			.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
		let clients: Vec<Arc<LspClient>> = {
			let mut inner = self.inner.lock();
			inner
				.servers
				.drain()
				.filter_map(|(_, slot)| match slot {
					ServerSlot::Running { client, .. } => Some(client),
					_ => None,
				})
				.collect()
		};
		for client in clients {
			client.shutdown();
		}
	}

	/// Resolves and attaches `path` to an existing or newly spawned server.
	fn ensure_doc_attached(self: &Arc<Self>, path: &Path) {
		let (spec, existing_client, doc_snapshot) = {
			let mut inner = self.inner.lock();
			if !inner.config.enabled {
				return;
			}
			let Some(spec) = resolve_server(path, &inner.config) else {
				return;
			};
			let key =
				ServerKey { name: spec.name.clone(), workspace: spec.workspace_root.clone() };
			let Some(doc) = inner.docs.get_mut(path) else {
				return;
			};
			doc.server = Some(key.clone());
			let snap = (doc.version, doc.text.to_string(), spec.language_id.clone());
			match inner.servers.get(&key) {
				Some(ServerSlot::Running { client, .. }) => {
					(None, Some(Arc::clone(client)), Some(snap))
				},
				Some(ServerSlot::Starting { .. } | ServerSlot::Failed { .. }) => (None, None, None),
				None => {
					inner
						.servers
						.insert(key, ServerSlot::Starting { spec: spec.clone() });
					(Some(spec), None, None)
				},
			}
		};

		if let (Some(client), Some((version, text, lang))) = (existing_client, doc_snapshot) {
			let _ = client.did_open(path, &lang, version, &text);
			return;
		}
		if let Some(spec) = spec {
			self.spawn_server(spec);
		}
	}

	/// Spawns `spec` on a utility thread and opens all documents bound to its
	/// key.
	fn spawn_server(self: &Arc<Self>, spec: ResolvedServer) {
		let mgr = Arc::clone(self);
		let start_gen = self.generation.load(std::sync::atomic::Ordering::Acquire);
		let _ = self.out_tx.send(ManagerEvent::Status {
			server:       spec.name.clone(),
			language:     spec.language_id.clone(),
			workspace:    spec.workspace_root.clone(),
			status:       ServerStatus::Starting,
			capabilities: None,
		});
		let _ = stencil_thread::Builder::new(format!("lsp-init-{}", spec.name), Qos::Utility).spawn(
			move || {
				let key =
					ServerKey { name: spec.name.clone(), workspace: spec.workspace_root.clone() };
				let result = LspClient::start(&spec, mgr.server_tx.clone());
				match result {
					Ok(client) => {
						// If LSP was disabled while we were initializing, shut down
						// immediately.
						if mgr.generation.load(std::sync::atomic::Ordering::Acquire) != start_gen {
							client.shutdown();
							return;
						}
						let caps = client.capabilities();
						let docs_to_open: Vec<(PathBuf, i32, String)> = {
							let mut inner = mgr.inner.lock();
							if !inner.config.enabled {
								drop(inner);
								client.shutdown();
								return;
							}
							inner.servers.insert(key.clone(), ServerSlot::Running {
								spec:   spec.clone(),
								client: Arc::clone(&client),
							});
							inner
								.docs
								.iter()
								.filter(|(_, d)| d.server.as_ref() == Some(&key))
								.map(|(p, d)| (p.clone(), d.version, d.text.to_string()))
								.collect()
						};
						for (doc_path, version, text) in docs_to_open {
							let lang = crate::registry::language_id_for_path(&doc_path)
								.unwrap_or(&spec.language_id);
							let _ = client.did_open(&doc_path, lang, version, &text);
						}
						let _ = mgr.out_tx.send(ManagerEvent::Status {
							server:       spec.name.clone(),
							language:     spec.language_id.clone(),
							workspace:    spec.workspace_root.clone(),
							status:       ServerStatus::Ready,
							capabilities: Some(caps),
						});
					},
					Err(err) => {
						if mgr.generation.load(std::sync::atomic::Ordering::Acquire) != start_gen {
							return;
						}
						let msg = err.to_string();
						tracing::warn!(server = %spec.name, error = %msg, "LSP server failed to start");
						mgr.inner
							.lock()
							.servers
							.insert(key, ServerSlot::Failed { error: msg.clone() });
						let _ = mgr.out_tx.send(ManagerEvent::Status {
							server:       spec.name.clone(),
							language:     spec.language_id.clone(),
							workspace:    spec.workspace_root.clone(),
							status:       ServerStatus::Error(msg),
							capabilities: None,
						});
					},
				}
			},
		);
	}

	/// Handles server notifications and bounded crash restarts.
	fn handle_server_event(self: &Arc<Self>, ev: ServerEvent) {
		match ev {
			ServerEvent::Diagnostics { params, .. } => {
				let Ok(path) = uri_to_path(&params.uri) else {
					return;
				};
				let enabled = {
					let mut inner = self.inner.lock();
					if !inner.config.enabled || !inner.config.diagnostics {
						false
					} else {
						if params.diagnostics.is_empty() {
							inner.diagnostics.remove(&path);
						} else {
							inner
								.diagnostics
								.insert(path.clone(), params.diagnostics.clone());
						}
						true
					}
				};
				if enabled {
					let _ = self
						.out_tx
						.send(ManagerEvent::Diagnostics { path, diagnostics: params.diagnostics });
				}
			},
			ServerEvent::Status { .. } => {
				// Primary lifecycle status transitions are published by
				// `spawn_server` / `set_config`.
			},
			ServerEvent::Exited { server, workspace, reason } => {
				let key = ServerKey { name: server.clone(), workspace: workspace.clone() };
				let restart_spec = {
					let mut inner = self.inner.lock();
					if !inner.config.enabled {
						return;
					}
					let Some(ServerSlot::Running { spec, .. } | ServerSlot::Starting { spec }) =
						inner.servers.remove(&key)
					else {
						return;
					};
					let now = Instant::now();
					let hist = inner.restarts.entry(key.clone()).or_default();
					hist.retain(|t| now.duration_since(*t) < RESTART_WINDOW);
					if hist.len() < MAX_RESTARTS {
						hist.push(now);
						inner
							.servers
							.insert(key, ServerSlot::Starting { spec: spec.clone() });
						Ok(spec)
					} else {
						let msg = format!("crashed repeatedly ({reason})");
						inner
							.servers
							.insert(key, ServerSlot::Failed { error: msg.clone() });
						Err((spec.language_id, msg))
					}
				};
				match restart_spec {
					Ok(spec) => {
						tracing::warn!(server = %spec.name, reason = %reason, "restarting crashed LSP server");
						self.spawn_server(spec);
					},
					Err((language, msg)) => {
						let _ = self.out_tx.send(ManagerEvent::Status {
							server,
							language,
							workspace,
							status: ServerStatus::Error(msg),
							capabilities: None,
						});
					},
				}
			},
		}
	}
}

impl Drop for LspManager {
	fn drop(&mut self) {
		self.shutdown_all();
	}
}
