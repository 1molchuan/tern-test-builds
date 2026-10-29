//! The node runtime between two hosts: cold connects, a stream echo and
//! bulk throughput over a real network, for the LAN budgets (cold connect
//! p50 within the round trip plus 3 ms, at least 900 Mbit/s over gigabit
//! Ethernet), uploaded and, with `--download-bytes`, downloaded.
//!
//! One host serves the bench protocol (`netbench/1`: a stream echoes,
//! sinks or sources, by its first byte); the other connects to it by its
//! node id and direct way. Both run without iroh, admit every node and
//! know their peer from the command line. A download measures the
//! server-to-client direction from the side that dials, so it works from a
//! host whose firewall turns away inbound UDP (it cannot serve).
//!
//! On `xeon.internal` (192.168.1.69), with a key kept across runs so the
//! id stays the same:
//!
//! ```text
//! cargo run --release -p stencil-net --features testing --example netbench -- \
//!     serve --listen 0.0.0.0:8377 --key-dir ~/.cache/netbench
//! ```
//!
//! It prints `node <id>`. On this Mac, with that id:
//!
//! ```text
//! cargo run --release -p stencil-net --features testing --example netbench -- \
//!     connect --to udp:192.168.1.69:8377 --id <id> --samples 200 --bytes 1073741824 \
//!     --download-bytes 1073741824
//! ```
//!
//! The client prints `MEASURE lan.<name>=<value>` lines (the QUIC round
//! trip, echo times, cold connect p50/p99, throughput, and
//! `download_throughput_mbit` when asked) and a `CHECK` line per budget,
//! and exits 1 when one fails.

#[path = "../tests/support/mod.rs"]
mod support;

use std::{
	collections::HashMap,
	io,
	net::{Ipv4Addr, Ipv6Addr, SocketAddr},
	path::PathBuf,
	process::ExitCode,
	sync::Arc,
	time::{Duration, Instant},
};

use stencil_net::{
	ConnectionError, DEFAULT_MESH_PORT, KeyFiles, ListenError, Net, NetError, NodeId, NodeKey,
	PeerBook, ProtocolOpts, Way,
	testing::{AllowAll, StaticBook},
};

use crate::support::{BENCH, mbit, measure, ms, percentile};

/// How to call it.
const USAGE: &str = "usage:
  netbench serve [--listen ADDR] [--key-dir DIR]
  netbench connect --to udp:HOST:PORT --id NODE_ID [--samples N] [--bytes N] [--download-bytes N]";

/// What to run.
enum Command {
	/// Serve the bench protocol.
	Serve {
		/// The UDP address to bind.
		listen:  SocketAddr,
		/// Where the node key lives (`None`: a throwaway key).
		key_dir: Option<PathBuf>,
	},
	/// Measure against a server.
	Connect {
		/// The server's direct way.
		to:       Way,
		/// The server's node id.
		id:       NodeId,
		/// Cold connects and echoes to time.
		samples:  usize,
		/// Bytes to send for the throughput.
		bytes:    u64,
		/// Bytes to ask the server for, for the download throughput.
		download: Option<u64>,
	},
}

/// Why a run failed.
#[derive(Debug, thiserror::Error)]
enum Error {
	/// The command line is wrong.
	#[error("{0}")]
	Usage(String),
	/// The node key cannot be made or loaded.
	#[error("cannot make or load the node key")]
	Key(#[source] io::Error),
	/// The node cannot bind.
	#[error("cannot bind the node")]
	Bind(#[source] io::Error),
	/// The bench protocol cannot be claimed.
	#[error("cannot serve the bench protocol")]
	Listen(#[source] ListenError),
	/// The server cannot be reached.
	#[error("cannot connect to the server")]
	Connect(#[source] NetError),
	/// A stream cannot be opened.
	#[error("cannot open a stream")]
	Stream(#[source] ConnectionError),
}

/// The `--flag value` pairs after the command.
struct Flags<'a>(HashMap<&'a str, &'a str>);

impl<'a> Flags<'a> {
	/// The pairs in `args`.
	fn new(args: &'a [String]) -> Result<Self, Error> {
		let mut flags = HashMap::new();
		let mut args = args.iter();
		while let Some(flag) = args.next() {
			let value = args
				.next()
				.ok_or_else(|| Error::Usage(format!("{flag} needs a value")))?;
			flags.insert(flag.as_str(), value.as_str());
		}
		Ok(Self(flags))
	}

	/// `flag`'s value, parsed, if given.
	fn take<T: std::str::FromStr>(&mut self, flag: &str) -> Result<Option<T>, Error>
	where
		T::Err: std::fmt::Display,
	{
		self
			.0
			.remove(flag)
			.map(|value| {
				value
					.parse()
					.map_err(|error| Error::Usage(format!("{flag} {value}: {error}")))
			})
			.transpose()
	}

	/// Fails on a flag nothing took.
	fn finish(self) -> Result<(), Error> {
		match self.0.keys().next() {
			Some(flag) => Err(Error::Usage(format!("unknown flag {flag}"))),
			None => Ok(()),
		}
	}
}

/// The command `args` (without the program name) name.
fn parse(args: &[String]) -> Result<Command, Error> {
	let (command, rest) = args
		.split_first()
		.ok_or_else(|| Error::Usage("no command".into()))?;
	let mut flags = Flags::new(rest)?;
	let command = match command.as_str() {
		"serve" => Command::Serve {
			listen:  flags
				.take("--listen")?
				.unwrap_or_else(|| SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_MESH_PORT))),
			key_dir: flags.take("--key-dir")?,
		},
		"connect" => {
			let to = flags
				.take("--to")?
				.ok_or_else(|| Error::Usage("connect needs --to".into()))?;
			let id = flags
				.take::<String>("--id")?
				.ok_or_else(|| Error::Usage("connect needs --id".into()))?;
			let id = NodeId::parse(&id).map_err(|error| Error::Usage(format!("--id: {error}")))?;
			let samples = flags.take("--samples")?.unwrap_or(200);
			if samples == 0 {
				return Err(Error::Usage("--samples must be at least 1".into()));
			}
			let bytes = flags.take("--bytes")?.unwrap_or(1 << 30);
			let download = flags.take("--download-bytes")?;
			if download == Some(0) {
				return Err(Error::Usage("--download-bytes must be at least 1".into()));
			}
			Command::Connect { to, id, samples, bytes, download }
		},
		other => return Err(Error::Usage(format!("unknown command {other}"))),
	};
	flags.finish()?;
	Ok(command)
}

fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(1).collect();
	let command = match parse(&args) {
		Ok(command) => command,
		Err(error) => {
			eprintln!("netbench: {error}\n{USAGE}");
			return ExitCode::from(2);
		},
	};
	let runtime = match tokio::runtime::Builder::new_multi_thread()
		.enable_all()
		.build()
	{
		Ok(runtime) => runtime,
		Err(error) => {
			eprintln!("netbench: cannot start a runtime: {error}");
			return ExitCode::FAILURE;
		},
	};
	let result = runtime.block_on(async move {
		match command {
			Command::Serve { listen, key_dir } => serve(listen, key_dir).await,
			Command::Connect { to, id, samples, bytes, download } => {
				connect(to, id, samples, bytes, download).await
			},
		}
	});
	match result {
		Ok(code) => code,
		Err(error) => {
			eprintln!("netbench: {error}");
			let mut cause = std::error::Error::source(&error);
			while let Some(error) = cause {
				eprintln!("  because: {error}");
				cause = error.source();
			}
			ExitCode::FAILURE
		},
	}
}

/// Serves the bench protocol on `listen` until Ctrl-C.
async fn serve(listen: SocketAddr, key_dir: Option<PathBuf>) -> Result<ExitCode, Error> {
	let key = match &key_dir {
		Some(dir) => NodeKey::load_or_create(dir, KeyFiles::NODE),
		None => NodeKey::generate_ephemeral(),
	}
	.map_err(Error::Key)?;
	let book: Arc<dyn PeerBook> = Arc::new(StaticBook::default());
	let net = Net::bind(support::config(key, vec![BENCH], book, Arc::new(AllowAll), listen))
		.await
		.map_err(Error::Bind)?;
	let listener = net
		.listen(BENCH, ProtocolOpts::default())
		.map_err(Error::Listen)?;
	let bound = net.local_addr().map_err(Error::Bind)?;
	println!("node {}", net.id());
	println!("serving {} on udp {bound}; Ctrl-C stops", BENCH.escape_ascii());
	for way in net.local_ways() {
		println!("way {way}");
	}
	let serving = support::serve(listener);
	let _ = tokio::signal::ctrl_c().await;
	serving.abort();
	net.shutdown().await;
	Ok(ExitCode::SUCCESS)
}

/// A fresh client node bound at `local` that knows the server from `book`.
async fn client(book: &Arc<dyn PeerBook>, local: SocketAddr) -> Result<Net, Error> {
	let key = NodeKey::generate_ephemeral().map_err(Error::Key)?;
	let config = support::config(key, vec![BENCH], Arc::clone(book), Arc::new(AllowAll), local);
	Net::bind(config).await.map_err(Error::Bind)
}

/// Times `samples` cold connects (each from a fresh node) and echoes, then
/// `bytes` over one stream, and (`download`) that many bytes back from the
/// server over another, against the server `id` at `to`.
async fn connect(
	to: Way,
	id: NodeId,
	samples: usize,
	bytes: u64,
	download: Option<u64>,
) -> Result<ExitCode, Error> {
	let local = match &to {
		Way::Direct { host, .. } if host.parse::<Ipv6Addr>().is_ok() => {
			SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
		},
		Way::Direct { .. } => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
		Way::Iroh { .. } => return Err(Error::Usage("--to must be a udp: way".into())),
	};
	let book: Arc<dyn PeerBook> = Arc::new(StaticBook::new([(id, vec![to.clone()])]));

	println!("{samples} cold connects to {id} over {to}");
	let mut cold = Vec::with_capacity(samples);
	for _ in 0..samples {
		let net = client(&book, local).await?;
		let start = Instant::now();
		let conn = net.connect(id, BENCH).await.map_err(Error::Connect)?;
		cold.push(start.elapsed());
		conn.close(0, b"done");
		tokio::spawn(async move { net.shutdown().await });
	}

	let net = client(&book, local).await?;
	let conn = net.connect(id, BENCH).await.map_err(Error::Connect)?;
	println!("{samples} echoes on one connection");
	let mut echoes = Vec::with_capacity(samples);
	for _ in 0..samples {
		echoes.push(support::echo(&conn).await);
	}
	let rtt = conn.rtt().unwrap_or_default();
	println!("{bytes} bytes over one stream");
	let stream = conn.open_stream().await.map_err(Error::Stream)?;
	let (sent, took) = support::sink(stream.send, stream.recv, bytes, None).await;
	let downloaded = match download {
		Some(bytes) => {
			println!("{bytes} bytes back from the server over one stream");
			let stream = conn.open_stream().await.map_err(Error::Stream)?;
			Some(support::download(stream.send, stream.recv, bytes).await)
		},
		None => None,
	};
	conn.close(0, b"done");
	net.shutdown().await;

	let (p50, p99) = (percentile(&mut cold, 0.5), percentile(&mut cold, 0.99));
	let rate = mbit(sent, took);
	measure("lan.rtt_ms", ms(rtt));
	measure("lan.echo.min_ms", ms(percentile(&mut echoes, 0.0)));
	measure("lan.echo.p50_ms", ms(percentile(&mut echoes, 0.5)));
	measure("lan.cold_connect.p50_ms", ms(p50));
	measure("lan.cold_connect.p99_ms", ms(p99));
	measure("lan.cold_connect.p50_over_rtt_ms", ms(p50.saturating_sub(rtt)));
	measure("lan.throughput_mbit", rate);
	let connects = p50 <= rtt + Duration::from_millis(3);
	let moves = rate >= 900.0;
	let verdict = |ok: bool| if ok { "PASS" } else { "FAIL" };
	println!(
		"CHECK cold connect p50 {:.3} ms <= rtt {:.3} ms + 3 ms: {}",
		ms(p50),
		ms(rtt),
		verdict(connects)
	);
	println!("CHECK throughput {rate:.0} Mbit/s >= 900 Mbit/s: {}", verdict(moves));
	let fetches = downloaded.is_none_or(|(received, took)| {
		let rate = mbit(received, took);
		measure("lan.download_throughput_mbit", rate);
		let ok = rate >= 900.0;
		println!("CHECK download throughput {rate:.0} Mbit/s >= 900 Mbit/s: {}", verdict(ok));
		ok
	});
	Ok(if connects && moves && fetches {
		ExitCode::SUCCESS
	} else {
		ExitCode::FAILURE
	})
}
