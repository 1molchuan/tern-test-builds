//! `tern web serve`: the session daemon for browsers, on one HTTP/1.1
//! listener (loopback port [`DEFAULT_PORT`] unless `--listen` says
//! otherwise).
//!
//! - `GET /` and the files under it: the web client. A release build serves a
//!   shell built into it (its page, JS glue, web manifest and icons) whose page
//!   loads this release's wasm from the build service
//!   (`{build_url}/web/tern/{version}/stencil_tern_web_bg.wasm`), pinned by its
//!   Subresource Integrity, so a tampered download does not run with the page's
//!   token. A development build serves `tern-web/` beside the directory holding
//!   this executable — `target/tern-web/`, where `just tern-web` builds it, for
//!   a `tern` built in the workspace. `--assets DIR` serves `DIR` in either.
//!   Nothing there is secret.
//! - `GET /wire`: a WebSocket carrying the daemon's [`wire`] protocol verbatim
//!   to the user's daemon (started when none runs, as a window does): each
//!   binary message is exactly one frame, length prefix included, as on the
//!   daemon's socket. A browser is a window like any other — its first frame
//!   must be a `Hello` of kind `Window`; welcome, snapshots, output and
//!   structure follow — so a browser tab and a native window show one session
//!   live.
//! - `GET /api`: a WebSocket of JSON requests: what `tern ls`, `tern split`,
//!   `tern capture` … do, and `events` pushed as they happen (`api.rs` lists
//!   the methods).
//! - `GET /fonts?chars=…` and `GET /fonts/ID`: the installed faces of this host
//!   that draw characters the web client's own fonts lack, and their files
//!   ([`fonts`]).
//!
//! # Access
//!
//! Every upgrade and font request carries `?token=T` (a browser cannot set
//! headers on a WebSocket), compared in constant time with the token in
//! `--token FILE`, by default `web-token` in Tern's config directory: created
//! on first run (256 random bits, hex, only its owner may read it) and printed
//! in the URL `serve` prints. Holding it is acting as this user, as the
//! daemon's socket is. Without a token, a peer that reached this host over
//! Tailscale is admitted when the access policy of `--access FILE` (the file
//! `tern remote serve` reads) turns Tailscale on and lets its login act as this
//! user; its panes carry that identity (`tern whoami`; Unix hosts only, as
//! for `tern remote serve`). Browsers name the
//! page they run on (`Origin`): only this server's own origin and those
//! `--allow-origin` lists may upgrade or read fonts. Tailscale admission also
//! needs the `Host` to be an address or a `*.ts.net` name, so a page of another
//! site rebinding its name to this host rides no one's tailnet login. Hops
//! claimed in a browser's hello are replaced, as the network service does.
//!
//! Connections share the user I/O runtime; at most 64 are before
//! authentication at once, each given 10 s to send its request. File access,
//! font loading and synchronous daemon calls run on its blocking pool.
//!
//! `serve` refuses to start while the user turned sharing off
//! ([`crate::settings::Settings::share_sessions`]); one already serving
//! keeps serving until it stops.

mod api;
mod fonts;
mod ws;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::{
	collections::HashMap,
	fs::{self, File},
	io::{self, Read as _, Write as _},
	net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener},
	path::{Path, PathBuf},
	process::ExitCode,
	sync::{
		Arc, LazyLock, OnceLock,
		atomic::{AtomicUsize, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use bytes::Bytes;
use stencil_encoding::hex;
use stencil_trace::{errln, outln};
use tokio::{
	io::{AsyncBufRead, AsyncBufReadExt as _, AsyncWriteExt as _, BufReader},
	net::{
		TcpStream,
		tcp::{OwnedReadHalf, OwnedWriteHalf},
	},
};

use super::{
	client::start_daemon,
	identity::Identity,
	script::Script,
	transport::{self, Stream},
	wire::{self, ClientKind, Request},
};

/// The port `serve` listens on by default (on loopback).
pub const DEFAULT_PORT: u16 = 8377;
/// How long a connection may take to send its request.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// Connections before authentication at once.
const MAX_PENDING: usize = 64;
/// The largest request head.
const MAX_HEAD: usize = 16 << 10;
/// The largest `/api` message.
const MAX_API_MESSAGE: usize = 16 << 20;
/// How long a daemon started for a browser gets to answer.
const STARTUP: Duration = Duration::from_secs(5);
/// How long a write to a browser may stall before it counts as gone.
const WRITE_STALL: Duration = Duration::from_secs(60);

/// The token file in Tern's config directory.
const TOKEN_FILE: &str = "web-token";
/// The command line.
fn usage() -> std::borrow::Cow<'static, str> {
	stencil_i18n::tr!("daemon.web.usage")
}
/// What `/` answers when there is no web client to serve.
const NO_CLIENT: &str =
	"No web client here: build it with `just tern-web`, or pass --assets DIR.\n";
/// The web client's page.
#[cfg_attr(
	not(any(tern_web_cdn, test)),
	expect(dead_code, reason = "the built-in shell's; tested in every build")
)]
const INDEX: &str = include_str!("../../../tern-web/index.html");
/// The page's link to the wasm beside it, which the built-in shell points at
/// the build service.
#[cfg_attr(
	not(any(tern_web_cdn, test)),
	expect(dead_code, reason = "the built-in shell's; tested in every build")
)]
const WASM_LINK: &str = r#"href="pkg/stencil_tern_web_bg.wasm""#;
/// The manifest template; the bootstrap selects a localized description.
const MANIFEST: &str = include_str!("../../../tern-web/manifest.webmanifest");
/// Browser shell copy shared by the two Wasm hosts.
const BOOTSTRAP_COPY: &str = include_str!("../../../tern-web/bootstrap.json");
/// The built-in shell's files beside its page (`/` and `/index.html`), by
/// path.
#[cfg(tern_web_cdn)]
const SHELL: [(&str, &[u8]); 10] = [
	("/pkg/stencil_tern_web.js", include_bytes!(concat!(env!("OUT_DIR"), "/stencil_tern_web.js"))),
	("/manifest.webmanifest", MANIFEST.as_bytes()),
	("/bootstrap.json", BOOTSTRAP_COPY.as_bytes()),
	("/bootstrap.js", include_bytes!("../../../tern-web/bootstrap.js")),
	("/apple-touch-icon.png", include_bytes!("../../assets/icon/web/apple-touch-icon.png")),
	("/favicon-32.png", include_bytes!("../../assets/icon/web/favicon-32.png")),
	("/favicon.svg", include_bytes!("../../assets/icon/web/favicon.svg")),
	("/icon-192.png", include_bytes!("../../assets/icon/web/icon-192.png")),
	("/icon-512.png", include_bytes!("../../assets/icon/web/icon-512.png")),
	("/icon-maskable-512.png", include_bytes!("../../assets/icon/web/icon-maskable-512.png")),
];

/// `tern web SUBCOMMAND …`.
pub fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(2).collect();
	match args.split_first() {
		Some((command, rest)) if command == "serve" => serve_main(rest),
		_ => {
			errln!("{}", usage());
			ExitCode::from(2)
		},
	}
}

/// Parsed `tern web serve` arguments.
struct Args {
	/// `--listen`.
	listen:       SocketAddr,
	/// `--token`.
	token:        Option<PathBuf>,
	/// `--assets`.
	assets:       Option<PathBuf>,
	/// `--allow-origin`, each.
	allow_origin: Vec<String>,
	/// `--access`.
	access:       Option<PathBuf>,
}

/// Parses the arguments.
fn parse(args: &[String]) -> Result<Args, String> {
	let mut out = Args {
		listen:       SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT),
		token:        None,
		assets:       None,
		allow_origin: Vec::new(),
		access:       None,
	};
	let mut it = args.iter();
	while let Some(arg) = it.next() {
		let mut value = || {
			it.next().ok_or_else(|| {
				stencil_i18n::tr!("daemon.web.needs_value", arg = stencil_i18n::Arg::display(&arg),)
			})
		};
		match arg.as_str() {
			"--listen" => {
				out.listen = value()?.parse().map_err(|e| {
					stencil_i18n::tr!("daemon.web.listen", e = stencil_i18n::Arg::display(&e),)
				})?;
			},
			"--token" => out.token = Some(PathBuf::from(value()?)),
			"--assets" => out.assets = Some(PathBuf::from(value()?)),
			"--allow-origin" => out
				.allow_origin
				.push(value()?.trim_end_matches('/').to_owned()),
			"--access" => out.access = Some(PathBuf::from(value()?)),
			other => {
				return Err(stencil_i18n::tr!(
					"daemon.web.unknown_argument",
					other = stencil_i18n::Arg::display(&other),
				));
			},
		}
	}
	if cfg!(not(unix)) && out.access.is_some() {
		return Err(String::from("--access (Tailscale admission) needs a Unix host"));
	}
	Ok(out)
}

/// The server's settings and state.
struct Server {
	/// The user's daemon.
	socket:       PathBuf,
	/// What `?token=` must say.
	token:        String,
	/// The web client's files.
	client:       Client,
	/// Origins other than this server's own that may upgrade.
	allow_origin: Vec<String>,
	/// The access policy admitting Tailscale peers without a token.
	access:       Option<PathBuf>,
	/// Connections before authentication.
	pending:      AtomicUsize,
	/// The installed fonts tabs ask for.
	fonts:        fonts::Fonts,
}

/// `tern web serve …`.
fn serve_main(args: &[String]) -> ExitCode {
	let fail = |message: &str| {
		tracing::error!(error = message, "web server startup failed");
		errln!(
			"{}",
			stencil_i18n::tr!("daemon.web.web_serve", message = stencil_i18n::Arg::display(&message),)
		);
		ExitCode::FAILURE
	};
	let args = match parse(args) {
		Ok(args) => args,
		Err(error) => {
			errln!(
				"{}",
				stencil_i18n::tr!(
					"daemon.web.web_serve_2",
					error = stencil_i18n::Arg::display(&error),
					USAGE = stencil_i18n::Arg::display(&usage()),
				)
			);
			return ExitCode::from(2);
		},
	};
	if let Err(error) = super::remote::ensure_sharing_on() {
		return fail(error);
	}
	let Some(socket) = super::socket_path() else {
		return fail("no directory for the daemon's socket");
	};
	let Some(token_path) = args
		.token
		.clone()
		.or_else(|| crate::settings::config_dir().map(|d| d.join(TOKEN_FILE)))
	else {
		return fail("no config directory for the token");
	};
	let token = match load_or_create_token(&token_path) {
		Ok(token) => token,
		Err(error) => {
			return fail(&stencil_i18n::tr!(
				"daemon.web.token",
				token_path = stencil_i18n::Arg::display(&token_path.display()),
				error = stencil_i18n::Arg::display(&error),
			));
		},
	};
	let client = args
		.assets
		.clone()
		.map_or_else(Client::builtin, Client::Dir);
	let listener = match TcpListener::bind(args.listen) {
		Ok(listener) => listener,
		Err(error) => {
			return fail(&stencil_i18n::tr!(
				"daemon.web.listen_2",
				listen = stencil_i18n::Arg::display(&args.listen),
				error = stencil_i18n::Arg::display(&error),
			));
		},
	};
	if let Err(error) = listener.set_nonblocking(true) {
		return fail(&stencil_i18n::tr!(
			"daemon.web.listen_2",
			listen = stencil_i18n::Arg::display(&args.listen),
			error = stencil_i18n::Arg::display(&error),
		));
	}
	let local = listener.local_addr().map_or_default(|a| a.to_string());
	let url = format!("http://{local}/?token={token}");
	outln!("{}", serde_json::json!({ "listening": local, "url": url }));
	let _ = io::stdout().flush();
	let source = client.source();
	errln!(
		"{}",
		stencil_i18n::tr!(
			"daemon.web.web_serve_open_web_client",
			url = stencil_i18n::Arg::display(&url),
			source = stencil_i18n::Arg::display(&source),
		)
	);
	tracing::info!(address = %local, source = %source, "web server started");
	let server = Arc::new(Server {
		socket,
		token,
		client,
		allow_origin: args.allow_origin,
		access: args.access,
		pending: AtomicUsize::new(0),
		fonts: fonts::Fonts::new(),
	});
	let (done, stopped) = flume::bounded(1);
	stencil_io::io(stencil_thread::Qos::User).spawn(async move {
		if let Err(error) = accept(server, listener).await {
			tracing::error!(%error, "web listener stopped");
		}
		let _ = done.send(());
	});
	let _ = stopped.recv();
	ExitCode::SUCCESS
}

/// Accepts browsers and serves each connection on the shared user runtime.
async fn accept(server: Arc<Server>, listener: TcpListener) -> io::Result<()> {
	let listener = tokio::net::TcpListener::from_std(listener)?;
	loop {
		let stream = match listener.accept().await {
			Ok((stream, _)) => stream,
			Err(error) => {
				tracing::warn!(%error, "cannot accept web connection");
				continue;
			},
		};
		let Some(pending) = Pending::take(&server) else {
			continue;
		};
		let server = Arc::clone(&server);
		let peer = stream.peer_addr().ok();
		stencil_io::io(stencil_thread::Qos::User).spawn(tracing::Instrument::instrument(
			async move {
				tracing::debug!("web connection accepted");
				if let Err(error) = handle(server, stream, pending).await {
					log(peer, &error.to_string());
				}
				tracing::debug!("web connection closed");
			},
			tracing::debug_span!("web_connection", ?peer),
		));
	}
}

/// Where the web client's files come from.
enum Client {
	/// A directory: `--assets DIR`, else (a development build) `tern-web/`
	/// beside this executable's directory.
	Dir(PathBuf),
	/// The shell built into this executable.
	#[cfg(tern_web_cdn)]
	Shell {
		/// The page, its wasm link pinned to `wasm`.
		index: Bytes,
		/// This release's wasm on the build service.
		wasm:  String,
	},
}

impl Client {
	/// The client without `--assets`: the built-in shell, its wasm this
	/// release's on the build service.
	#[cfg(tern_web_cdn)]
	fn builtin() -> Self {
		let wasm = wasm_url(&crate::update::build_url(), crate::VERSION);
		let index = pin_wasm(INDEX, &wasm, env!("TERN_WEB_INTEGRITY")).into();
		Self::Shell { index, wasm }
	}

	/// The client without `--assets` in a development build: the directory
	/// `just tern-web` builds.
	#[cfg(not(tern_web_cdn))]
	fn builtin() -> Self {
		Self::Dir(default_assets())
	}

	/// Where the client comes from, for the operator: its directory, or the
	/// wasm's address.
	fn source(&self) -> String {
		match self {
			Self::Dir(dir) => dir.display().to_string(),
			#[cfg(tern_web_cdn)]
			Self::Shell { wasm, .. } => wasm.clone(),
		}
	}
}

/// The address of Tern `version`'s wasm on the build service at `base`.
#[cfg_attr(
	not(any(tern_web_cdn, test)),
	expect(dead_code, reason = "the built-in shell's; tested in every build")
)]
fn wasm_url(base: &str, version: &str) -> String {
	format!("{base}/web/tern/{version}/stencil_tern_web_bg.wasm")
}

/// The page `index` loading its wasm from `url`, which the browser runs only
/// when its digest is `integrity` (`sha384-<base64>`).
#[cfg_attr(
	not(any(tern_web_cdn, test)),
	expect(dead_code, reason = "the built-in shell's; tested in every build")
)]
fn pin_wasm(index: &str, url: &str, integrity: &str) -> String {
	index.replacen(WASM_LINK, &format!(r#"href="{url}" integrity="{integrity}""#), 1)
}

/// Where the web client is in a development build: `tern-web/` beside this
/// executable's directory (`target/tern-web/` for `target/*/tern`).
#[cfg(not(tern_web_cdn))]
fn default_assets() -> PathBuf {
	std::env::current_exe()
		.ok()
		.and_then(|exe| Some(exe.parent()?.parent()?.join("tern-web")))
		.unwrap_or_else(|| PathBuf::from("tern-web"))
}

/// Logs `message` about the connection from `peer`: the operator's line on
/// standard error, as the server always printed it, and the same in the log
/// file.
fn log(peer: Option<SocketAddr>, message: &str) {
	tracing::info!(peer = ?peer, "{message}");
	if let Some(peer) = peer {
		errln!(
			"{}",
			stencil_i18n::tr!(
				"daemon.web.web_serve_3",
				peer = stencil_i18n::Arg::display(&peer),
				message = stencil_i18n::Arg::display(&message),
			)
		);
	} else {
		errln!(
			"{}",
			stencil_i18n::tr!("daemon.web.web_serve", message = stencil_i18n::Arg::display(&message),)
		);
	}
}

/// The token in `path`, created there (only its owner may read it: on Unix
/// by its mode, on Windows by the ACL it inherits from the user's profile)
/// when there is none.
///
/// # Errors
/// When the file cannot be read or written, others may read it (Unix), or
/// its token is too short or not URL-safe.
#[tracing::instrument(level = "debug", skip_all, name = "web_token", fields(path = %path.display()))]
fn load_or_create_token(path: &Path) -> io::Result<String> {
	let invalid = |why: String| io::Error::new(io::ErrorKind::InvalidData, why);
	match File::open(path) {
		Ok(file) => {
			#[cfg(unix)]
			if file.metadata()?.permissions().mode() & 0o077 != 0 {
				return Err(invalid(
					stencil_i18n::tr!("daemon.web.others_may_read_chmod_600",).into_owned(),
				));
			}
			let mut text = String::new();
			file.take(1024).read_to_string(&mut text)?;
			let token = text.trim();
			if token.len() < 16 {
				return Err(invalid(
					stencil_i18n::tr!("daemon.web.token_has_least_16_characters",).into_owned(),
				));
			}
			if !token
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
			{
				return Err(invalid(
					stencil_i18n::tr!("daemon.web.token_letters_digits_only",).into_owned(),
				));
			}
			Ok(token.to_owned())
		},
		Err(error) if error.kind() == io::ErrorKind::NotFound => {
			if let Some(dir) = path.parent() {
				fs::create_dir_all(dir)?;
			}
			let mut bytes = [0; 32];
			getrandom::fill(&mut bytes).map_err(io::Error::other)?;
			let token = hex::encode(&bytes);
			let mut file = stencil_sys::fs::private_files()
				.write(true)
				.create_new(true)
				.open(path)?;
			writeln!(file, "{token}")?;
			Ok(token)
		},
		Err(error) => Err(error),
	}
}

/// A slot among the [`MAX_PENDING`] connections before authentication,
/// freed when dropped.
struct Pending(Arc<Server>);

impl Pending {
	/// A slot, if one is free.
	fn take(server: &Arc<Server>) -> Option<Self> {
		if server.pending.fetch_add(1, Ordering::AcqRel) >= MAX_PENDING {
			server.pending.fetch_sub(1, Ordering::AcqRel);
			return None;
		}
		Some(Self(Arc::clone(server)))
	}
}

impl Drop for Pending {
	fn drop(&mut self) {
		self.0.pending.fetch_sub(1, Ordering::AcqRel);
	}
}

/// A request's method, target and headers.
struct Head {
	/// `GET`, `HEAD` …
	method:  String,
	/// The target's path.
	path:    String,
	/// The target's query, without `?`.
	query:   String,
	/// Headers, names lowercase.
	headers: Vec<(String, String)>,
}

impl Head {
	/// Header `name`'s (lowercase) first value.
	fn header(&self, name: &str) -> Option<&str> {
		self
			.headers
			.iter()
			.find(|(n, _)| n == name)
			.map(|(_, v)| v.as_str())
	}

	/// Query parameter `name`'s value.
	fn param(&self, name: &str) -> Option<&str> {
		self.query.split('&').find_map(|pair| {
			let (key, value) = pair.split_once('=')?;
			(key == name).then_some(value)
		})
	}
}

/// Runs potentially large message decoding on the shared CPU pool.
async fn compute<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
	let (done, result) = flume::bounded(1);
	stencil_thread::pool(stencil_thread::Qos::User).spawn(move || {
		let _ = done.send(work());
	});
	result.recv_async().await.map_err(io::Error::other)
}

/// Reads a request head (up to [`MAX_HEAD`] bytes) and parses it.
///
/// # Errors
/// When the stream fails or ends, or it is not an HTTP/1.x request head.
async fn read_head(reader: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Head> {
	let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_owned());
	let mut lines = Vec::new();
	let mut used = 0;
	loop {
		let mut line = Vec::new();
		let limit = MAX_HEAD - used;
		while line.len() < limit {
			let available = tokio::time::timeout(HANDSHAKE, reader.fill_buf())
				.await
				.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
			if available.is_empty() {
				break;
			}
			let n = available
				.iter()
				.position(|&b| b == b'\n')
				.map_or(available.len(), |n| n + 1)
				.min(limit - line.len());
			line.extend_from_slice(&available[..n]);
			reader.consume(n);
			if line.last() == Some(&b'\n') {
				break;
			}
		}
		let n = line.len();
		if n == 0 {
			return Err(io::ErrorKind::UnexpectedEof.into());
		}
		used += n;
		if line.last() != Some(&b'\n') {
			return Err(bad("the request head is too large"));
		}
		let line = String::from_utf8(line).map_err(|_| bad("the request head is not UTF-8"))?;
		let line = line.trim_end_matches(['\r', '\n']);
		if line.is_empty() {
			break;
		}
		lines.push(line.to_owned());
	}
	let mut lines = lines.into_iter();
	let request = lines.next().ok_or_else(|| bad("no request line"))?;
	let mut words = request.split(' ');
	let (Some(method), Some(target), Some(version), None) =
		(words.next(), words.next(), words.next(), words.next())
	else {
		return Err(bad("a request line is METHOD TARGET VERSION"));
	};
	if !version.starts_with("HTTP/1.") {
		return Err(bad("HTTP/1.x only"));
	}
	let (path, query) = target.split_once('?').unwrap_or((target, ""));
	if !path.starts_with('/') {
		return Err(bad("the target is a path"));
	}
	let headers = lines
		.map(|line| {
			let (name, value) = line
				.split_once(':')
				.filter(|(name, _)| !name.is_empty() && !name.contains([' ', '\t']))
				.ok_or_else(|| bad("a header is NAME: VALUE"))?;
			Ok((name.to_ascii_lowercase(), value.trim().to_owned()))
		})
		.collect::<io::Result<_>>()?;
	Ok(Head { method: method.to_owned(), path: path.to_owned(), query: query.to_owned(), headers })
}

/// Writes a short plain-text response with `status` and `extra` headers
/// (each ending in CRLF).
fn respond(status: &str, extra: &str, body: impl Into<Bytes>) -> Response {
	let body = body.into();
	Response {
		head: format!(
			"HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: \
			 {}\r\nConnection: close\r\n{extra}\r\n",
			body.len()
		),
		body: Some(Body::Bytes(body)),
	}
}

/// An HTTP response prepared without holding a socket or a font lock.
struct Response {
	/// The complete response head.
	head: String,
	/// Absent for a successful HEAD request.
	body: Option<Body>,
}

/// Response bytes, retained without copying the host's files or fonts.
enum Body {
	/// A file read on the blocking pool.
	File(File),
	/// A built-in asset or a generated response.
	Bytes(Bytes),
	/// A shared installed font.
	Font(stencil_ui::text::FaceData),
}

impl Response {
	/// Writes a prepared response without blocking the runtime.
	async fn write(self, out: &mut OwnedWriteHalf) -> io::Result<()> {
		out.write_all(self.head.as_bytes()).await?;
		match self.body {
			None => {},
			Some(Body::Bytes(bytes)) => out.write_all(&bytes).await?,
			Some(Body::Font(data)) => out.write_all(&data).await?,
			Some(Body::File(mut file)) => {
				let mut chunk = vec![0; 64 << 10];
				loop {
					let (next, bytes, n) = stencil_io::unblock(stencil_thread::Qos::User, move || {
						let n = file.read(&mut chunk)?;
						Ok::<_, io::Error>((file, chunk, n))
					})
					.await??;
					file = next;
					chunk = bytes;
					if n == 0 {
						break;
					}
					out.write_all(&chunk[..n]).await?;
				}
			},
		}
		Ok(())
	}
}

/// Serves one connection: a file, or an upgrade to `/wire` or `/api`.
async fn handle(server: Arc<Server>, stream: TcpStream, pending: Pending) -> io::Result<()> {
	let _ = stream.set_nodelay(true);
	let peer = stream.peer_addr()?;
	let local = stream.local_addr()?.ip();
	let (input, mut out) = stream.into_split();
	let mut reader = BufReader::new(input);
	let head = match read_head(&mut reader).await {
		Ok(head) => head,
		Err(error) if error.kind() == io::ErrorKind::InvalidData => {
			return respond("400 Bad Request", "", format!("{error}\n"))
				.write(&mut out)
				.await;
		},
		Err(error) => return Err(error),
	};
	if head.method == "GET" && matches!(head.path.as_str(), "/wire" | "/api") {
		return upgrade(server, head, reader, out, peer, local, pending).await;
	}
	drop(pending);
	let response = stencil_io::unblock(stencil_thread::Qos::User, move || {
		match (head.method.as_str(), head.path.as_str()) {
			("GET" | "HEAD", path) if path == "/fonts" || path.starts_with("/fonts/") => {
				Ok(fonts::serve(&server, &head, peer, local))
			},
			("GET" | "HEAD", _) => {
				if let Some(manifest) = boot_manifest(&head) {
					return Ok(manifest);
				}
				match &server.client {
					Client::Dir(root) => serve_file(root, &head),
					#[cfg(tern_web_cdn)]
					Client::Shell { index, .. } => Ok(serve_shell(index, &head)),
				}
			},
			_ => Ok(respond("405 Method Not Allowed", "Allow: GET, HEAD\r\n", "GET only\n")),
		}
	})
	.await
	.map_err(io::Error::other)??;
	response.write(&mut out).await
}

/// A localized install description and its rendered manifest, built on demand.
#[derive(serde::Deserialize)]
struct InstallCopy {
	/// Text shown in the browser's install prompt.
	description: String,
	/// Manifest for this language, unchanged for the life of the server.
	#[serde(skip)]
	manifest:    OnceLock<Bytes>,
}

/// The packaged page opts in by adding its negotiated locale to the manifest
/// URL.
fn boot_manifest(head: &Head) -> Option<Response> {
	if head.path != "/manifest.webmanifest" {
		return None;
	}
	let language = head.param("language")?;
	static COPY: LazyLock<HashMap<&str, InstallCopy>> =
		LazyLock::new(|| serde_json::from_str(BOOTSTRAP_COPY).expect("valid bootstrap copy"));
	let copy = COPY.get(language)?;
	let body = copy.manifest.get_or_init(|| {
		let locale = stencil_i18n::Locale::parse(language).expect("a compiled language tag");
		let mut manifest: serde_json::Value =
			serde_json::from_str(MANIFEST).expect("valid web app manifest");
		manifest["description"] = copy.description.as_str().into();
		manifest["lang"] = locale.tag().into();
		manifest["dir"] = locale.direction().as_attr().into();
		Bytes::from(manifest.to_string())
	});
	Some(send(
		"application/manifest+json",
		"Cache-Control: no-cache\r\n",
		body.len() as u64,
		Body::Bytes(body.clone()),
		head,
	))
}

/// Serves the web client's file `head` names (a directory: its
/// `index.html`), never one outside `root`.
fn serve_file(root: &Path, head: &Head) -> io::Result<Response> {
	let Ok(root) = root.canonicalize() else {
		return Ok(respond("404 Not Found", "", NO_CLIENT));
	};
	let mut path = root.clone();
	for part in head.path.split('/').filter(|p| !p.is_empty()) {
		if part == "." || part == ".." || part.contains(['\\', '%', '\0']) {
			return Ok(respond("404 Not Found", "", "Not found\n"));
		}
		path.push(part);
	}
	if path.is_dir() {
		path.push("index.html");
	}
	let file = path
		.canonicalize()
		.ok()
		.filter(|p| p.starts_with(&root))
		.and_then(|p| File::open(p).ok());
	let Some(file) = file else {
		let body = if head.path == "/" {
			NO_CLIENT
		} else {
			"Not found\n"
		};
		return Ok(respond("404 Not Found", "", body));
	};
	let len = file.metadata()?.len();
	Ok(send(content_type(&path), "Cache-Control: no-cache\r\n", len, Body::File(file), head))
}

/// Serves the built-in shell's file `head` names: `index` at `/` and
/// `/index.html`, else one [`SHELL`] lists.
#[cfg(tern_web_cdn)]
fn serve_shell(index: &Bytes, head: &Head) -> Response {
	let (name, body) = match head.path.as_str() {
		"/" | "/index.html" => ("/index.html", index.clone()),
		path => match SHELL.iter().find(|(name, _)| *name == path) {
			Some(&(name, body)) => (name, Bytes::from_static(body)),
			None => return respond("404 Not Found", "", "Not found\n"),
		},
	};
	let kind = content_type(Path::new(name));
	send(kind, "Cache-Control: no-cache\r\n", body.len() as u64, Body::Bytes(body), head)
}

/// Answers `head` with `len` bytes of `body` (none for `HEAD`) of media
/// type `kind`, with `headers` (each ending in CRLF; `Cache-Control` among
/// them).
fn send(kind: &str, headers: &str, len: u64, body: Body, head: &Head) -> Response {
	Response {
		head: format!(
			"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: \
			 {len}\r\n{headers}X-Content-Type-Options: nosniff\r\nReferrer-Policy: \
			 no-referrer\r\nConnection: close\r\n\r\n"
		),
		body: (head.method != "HEAD").then_some(body),
	}
}

/// The media type of the file at `path`, by its extension.
fn content_type(path: &Path) -> &'static str {
	match path.extension().and_then(|e| e.to_str()) {
		Some("html") => "text/html; charset=utf-8",
		Some("js" | "mjs") => "text/javascript; charset=utf-8",
		Some("wasm") => "application/wasm",
		Some("css") => "text/css; charset=utf-8",
		Some("json" | "map") => "application/json",
		Some("webmanifest") => "application/manifest+json",
		Some("svg") => "image/svg+xml",
		Some("png") => "image/png",
		Some("ico") => "image/x-icon",
		Some("woff2") => "font/woff2",
		Some("ttf") => "font/ttf",
		Some("txt") => "text/plain; charset=utf-8",
		_ => "application/octet-stream",
	}
}

/// Whether a browser's page at `origin` may upgrade: this server's own
/// origin (its `host`) or one `allowed` lists. No `Origin` is no browser.
fn origin_allowed(origin: Option<&str>, host: Option<&str>, allowed: &[String]) -> bool {
	let Some(origin) = origin else {
		return true;
	};
	allowed.iter().any(|a| a == origin)
		|| host.is_some_and(|host| {
			origin
				.strip_prefix("http://")
				.or_else(|| origin.strip_prefix("https://"))
				.is_some_and(|o| o.eq_ignore_ascii_case(host))
		})
}

/// Whether `host` (a `Host` header) cannot be a name rebound to this
/// server by another site: an address, or a Tailscale `MagicDNS` name.
fn unrebindable(host: &str) -> bool {
	if host.starts_with('[') {
		return host
			.split_once(']')
			.is_some_and(|(ip, _)| ip[1..].parse::<IpAddr>().is_ok());
	}
	let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
	let name = name.trim_end_matches('.').to_ascii_lowercase();
	name.parse::<IpAddr>().is_ok() || name.ends_with(".ts.net")
}

/// Whether `given` is `token`, in time independent of where they differ.
fn token_matches(given: &str, token: &str) -> bool {
	given.len() == token.len()
		&& given
			.bytes()
			.zip(token.bytes())
			.fold(0, |diff, (a, b)| diff | (a ^ b))
			== 0
}

impl Server {
	/// Who the upgrade `head` from `peer` (to `local`) is: the daemon's own
	/// user for the token, a Tailscale identity for a tailnet peer the
	/// policy admits.
	///
	/// # Errors
	/// Why it is not admitted (for the log).
	fn authorize(
		&self,
		head: &Head,
		peer: SocketAddr,
		local: IpAddr,
	) -> Result<Option<Identity>, String> {
		if let Some(given) = head.param("token") {
			return if token_matches(given, &self.token) {
				Ok(None)
			} else {
				Err(stencil_i18n::tr!("daemon.web.wrong_token").into_owned())
			};
		}
		let Some(access) = &self.access else {
			return Err(stencil_i18n::tr!("daemon.web.no_token").into_owned());
		};
		if !head.header("host").is_some_and(unrebindable) {
			return Err(stencil_i18n::tr!("daemon.web.no_token_host_no_address_tailnet").into_owned());
		}
		tailnet_identity(access, peer, local).map(Some)
	}
}

/// The identity of the tailnet peer at `peer` the policy at `access`
/// admits ([`super::remote`]'s check).
#[cfg(unix)]
fn tailnet_identity(access: &Path, peer: SocketAddr, local: IpAddr) -> Result<Identity, String> {
	super::remote::tailnet_identity(access, peer, local)
}

/// Tailscale admission needs a Unix host (`parse` refuses `--access`).
#[cfg(not(unix))]
fn tailnet_identity(_access: &Path, _peer: SocketAddr, _local: IpAddr) -> Result<Identity, String> {
	Err(stencil_i18n::tr!("daemon.web.no_token").into_owned())
}

/// Upgrades the request `head` to the WebSocket it names, once its origin
/// and its token (or tailnet identity) check out.
async fn upgrade(
	server: Arc<Server>,
	head: Head,
	reader: BufReader<OwnedReadHalf>,
	mut out: OwnedWriteHalf,
	peer: SocketAddr,
	local: IpAddr,
	pending: Pending,
) -> io::Result<()> {
	let websocket = head
		.header("upgrade")
		.is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
		&& head.header("connection").is_some_and(|v| {
			v.split(',')
				.any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
		})
		&& head.header("sec-websocket-version") == Some("13");
	let Some(_) = head.header("sec-websocket-key").filter(|_| websocket) else {
		return respond(
			"426 Upgrade Required",
			"Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n",
			"a WebSocket\n",
		)
		.write(&mut out)
		.await;
	};
	if !origin_allowed(head.header("origin"), head.header("host"), &server.allow_origin) {
		log(Some(peer), "denied: another site's page");
		return respond("403 Forbidden", "", "this origin may not connect\n")
			.write(&mut out)
			.await;
	}
	let served = Arc::clone(&server);
	let (head, authorized) = stencil_io::unblock(stencil_thread::Qos::User, move || {
		let authorized = served.authorize(&head, peer, local);
		(head, authorized)
	})
	.await?;
	let identity = match authorized {
		Ok(identity) => identity,
		Err(why) => {
			log(Some(peer), &format!("denied: {why}"));
			return respond("401 Unauthorized", "", "a token is needed (?token=…)\n")
				.write(&mut out)
				.await;
		},
	};
	tracing::info!(
		peer = %peer,
		kind = if identity.is_some() { "tailscale" } else { "token" },
		"web authentication accepted"
	);
	let socket = server.socket.clone();
	let is_wire = head.path == "/wire";
	// The daemon is there before the browser hears the upgrade succeed.
	let upstream = stencil_io::unblock(stencil_thread::Qos::User, move || {
		if is_wire {
			daemon_stream(&socket).map(Upstream::Wire)
		} else {
			Script::connect_to(&socket).map(|script| Upstream::Api(Box::new(script)))
		}
	})
	.await?;
	let upstream = match upstream {
		Ok(upstream) => upstream,
		Err(error) => {
			log(Some(peer), &format!("no session daemon: {error}"));
			return respond("503 Service Unavailable", "", format!("{error}\n"))
				.write(&mut out)
				.await;
		},
	};
	let switching = format!(
		"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: \
		 Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
		ws::accept(head.header("sec-websocket-key").unwrap_or_default())
	);
	out.write_all(switching.as_bytes()).await?;
	drop(pending);
	let writer = Arc::new(ws::Writer::new(out));
	let result = match upstream {
		Upstream::Wire(daemon) => {
			let reader = ws::Reader::new(reader, Arc::clone(&writer), wire::MAX_FRAME + 4);
			proxy(reader, &writer, daemon, identity).await
		},
		Upstream::Api(script) => {
			let reader = ws::Reader::new(reader, Arc::clone(&writer), MAX_API_MESSAGE);
			api::serve(reader, &writer, *script, &server.socket).await
		},
	};
	if let Err(error) = &result {
		writer.close(ws::POLICY, &error.to_string()).await;
	}
	writer.shutdown();
	result
}

/// What an upgraded connection talks to.
enum Upstream {
	/// `/wire`: the daemon's socket.
	Wire(Stream),
	/// `/api`: a script.
	Api(Box<Script>),
}

/// The user's daemon's socket, starting the daemon when none answers,
/// unless its user stopped it (`daemon::held_refusal`): a tab left open
/// does not bring the sessions back.
fn daemon_stream(socket: &Path) -> io::Result<Stream> {
	if let Ok(stream) = transport::connect(socket) {
		return Ok(stream);
	}
	if let Some(why) = super::held_refusal(socket, &super::identity::hostname()) {
		return Err(io::Error::other(why));
	}
	start_daemon(&std::env::current_exe()?, socket)?;
	let deadline = Instant::now() + STARTUP;
	loop {
		match transport::connect(socket) {
			Ok(stream) => return Ok(stream),
			Err(error) if Instant::now() >= deadline => return Err(error),
			Err(_) => thread::sleep(Duration::from_millis(20)),
		}
	}
}

/// Relays between a browser speaking the wire protocol and its daemon
/// until either leaves: frames down as they come, frames up once the
/// browser said hello as a window (every hello stamped with `identity`).
async fn proxy(
	mut browser: ws::Reader<BufReader<OwnedReadHalf>>,
	writer: &Arc<ws::Writer>,
	daemon: Stream,
	identity: Option<Identity>,
) -> io::Result<()> {
	let daemon = transport::into_async(daemon)?;
	let (mut input, mut output) = tokio::io::split(daemon);
	let down = async {
		while let Ok(payload) = wire::read_frame_async(&mut input).await {
			writer.frame(payload).await?;
		}
		writer
			.close(ws::GOING_AWAY, "the session daemon stopped")
			.await;
		Ok(())
	};
	let result = tokio::select! {
		result = down => result,
		result = forward(&mut browser, &mut output, identity.as_ref()) => result,
	};
	// The policy close precedes dropping the daemon's connection.
	if let Err(error) = &result {
		writer.close(ws::POLICY, &error.to_string()).await;
	}
	writer.shutdown();
	result
}

/// The browser's frames to the daemon; the first must be a hello, and
/// every hello is a window's carrying `identity` (a browser claims none).
async fn forward(
	browser: &mut ws::Reader<BufReader<OwnedReadHalf>>,
	daemon: &mut (impl tokio::io::AsyncWrite + Unpin),
	identity: Option<&Identity>,
) -> io::Result<()> {
	let broken = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_owned());
	let mut greeted = false;
	while let Some(message) = browser.receive().await? {
		let ws::Message::Binary(frame) = message else {
			return Err(broken("the wire carries binary messages"));
		};
		let frame = Bytes::from(frame);
		let payload = frame
			.split_first_chunk::<4>()
			.filter(|(len, payload)| u32::from_le_bytes(**len) as usize == payload.len())
			.map(|_| frame.slice(4..))
			.ok_or_else(|| broken("a message is one length-prefixed frame"))?;
		match compute(move || Request::decode(payload)).await? {
			Ok(Request::Hello { version, kind: ClientKind::Window, window, fresh, every, .. }) => {
				greeted = true;
				let hello = Request::Hello {
					version,
					identity: identity.cloned(),
					kind: ClientKind::Window,
					window,
					fresh,
					every,
				};
				wire::write_frame_async(daemon, &hello.frame()?).await?;
			},
			Ok(Request::Hello { .. }) => return Err(broken("a browser says hello as a window")),
			_ if !greeted => return Err(broken("a request before the hello")),
			// A browser tab drives no pages (scripts' browser ops never go to
			// it), runs no control lines, never stops or restarts the daemon
			// its host runs, has none of that host's windows show anything,
			// changes no host plugin locale, and gives it no gateway to
			// push to (the daemon would refuse one from a window anyway).
			Ok(
				Request::Browsers
				| Request::Controls
				| Request::Stop
				| Request::Restart { .. }
				| Request::Relaunches
				| Request::Shutdown { .. }
				| Request::Show { .. }
				| Request::PluginLocale(_)
				| Request::PushGrant { .. }
				| Request::PushRevoke { .. },
			) => {},
			// Anything else, a newer protocol's message included, is the
			// daemon's to read.
			_ => daemon.write_all(&frame).await?,
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test(flavor = "current_thread")]
	async fn a_request_head_parses_and_oversized_or_malformed_ones_do_not() {
		let text = "GET /wire?token=abc&x=1 HTTP/1.1\r\nHost: 127.0.0.1:8377\r\nUpgrade: \
		            websocket\r\n\r\nleftover";
		let head = read_head(&mut text.as_bytes()).await.expect("a head");
		assert_eq!((head.method.as_str(), head.path.as_str()), ("GET", "/wire"));
		assert_eq!(head.param("token"), Some("abc"));
		assert_eq!(head.header("upgrade"), Some("websocket"));
		let huge = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD));
		assert!(read_head(&mut huge.as_bytes()).await.is_err());
		assert!(
			read_head(&mut b"GET / SPDY/3\r\n\r\n".as_slice())
				.await
				.is_err()
		);
		assert!(
			read_head(&mut b"GET / HTTP/1.1\r\nno colon\r\n\r\n".as_slice())
				.await
				.is_err()
		);
	}

	#[test]
	fn the_built_in_shell_pins_the_pages_wasm_link_to_the_build_service() {
		assert_eq!(INDEX.matches(WASM_LINK).count(), 1, "index.html links its wasm once");
		let url = wasm_url("https://build.stencil.so", "1.2.3");
		assert_eq!(url, "https://build.stencil.so/web/tern/1.2.3/stencil_tern_web_bg.wasm");
		let page = pin_wasm(INDEX, &url, "sha384-abc");
		assert!(!page.contains(WASM_LINK));
		assert!(page.contains(
			r#"<link id="wasm" rel="preload" as="fetch" crossorigin href="https://build.stencil.so/web/tern/1.2.3/stencil_tern_web_bg.wasm" integrity="sha384-abc">"#
		));
	}

	#[tokio::test(flavor = "current_thread")]
	async fn the_boot_manifest_translates_metadata_without_changing_the_installed_app() {
		let request = b"GET /manifest.webmanifest?language=ar HTTP/1.1\r\n\r\n";
		let head = read_head(&mut request.as_slice()).await.unwrap();
		let response = boot_manifest(&head).unwrap();
		assert!(
			response
				.head
				.contains("Content-Type: application/manifest+json\r\n")
		);
		let Some(Body::Bytes(body)) = response.body else {
			panic!("expected a manifest body");
		};
		let manifest: serde_json::Value = serde_json::from_slice(&body).unwrap();
		let original: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
		assert_eq!(manifest["lang"], "ar");
		assert_eq!(manifest["dir"], "rtl");
		assert_ne!(manifest["description"], original["description"]);
		for key in ["name", "short_name", "start_url", "scope", "icons"] {
			assert_eq!(manifest[key], original[key]);
		}
	}

	#[test]
	fn only_this_servers_origin_and_listed_ones_may_upgrade() {
		let allowed = [String::from("https://app.example")];
		let host = Some("127.0.0.1:8377");
		assert!(origin_allowed(None, host, &allowed), "not a browser");
		assert!(origin_allowed(Some("http://127.0.0.1:8377"), host, &allowed));
		assert!(origin_allowed(Some("https://app.example"), host, &allowed));
		assert!(!origin_allowed(Some("http://evil.example"), host, &allowed));
		assert!(!origin_allowed(Some("null"), host, &allowed));
	}

	#[test]
	fn only_addresses_and_tailnet_names_count_as_unrebindable() {
		assert!(unrebindable("100.101.102.103:8377"));
		assert!(unrebindable("[fd7a:115c:a1e0::1]:8377"));
		assert!(unrebindable("box.tail1234.ts.net:8377"));
		assert!(!unrebindable("evil.example:8377"));
		assert!(!unrebindable("ts.net.evil.example"));
	}

	#[cfg(unix)]
	#[test]
	fn tokens_are_created_private_and_refused_when_others_may_read_them() {
		let dir = tempfile::tempdir().expect("a directory");
		let path = dir.path().join("sub/web-token");
		let token = load_or_create_token(&path).expect("created");
		assert_eq!(token.len(), 64);
		assert_eq!(load_or_create_token(&path).expect("read back"), token);
		assert_eq!(fs::metadata(&path).expect("the file").permissions().mode() & 0o777, 0o600);
		fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
		assert!(load_or_create_token(&path).is_err());
		assert!(token_matches(&token, &token));
		assert!(!token_matches(&token[1..], &token));
	}
}
