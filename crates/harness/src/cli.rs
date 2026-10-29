//! A harness app's command line ([`run`], the `main`
//! [`#[app]`](stencil_window::app) emits for an app with a world): the
//! runtime's ([`stencil_window::cli`]) plus the developer tooling.
//!
//! ```text
//! <app> [--control EP] [--out DIR] [ARGS]      the window (with a control endpoint)
//! <app> shot [SCENARIO…] [--out DIR] [--size WxH[@S]] [--scale S] [--theme light|dark|both] [--flat] [ARGS]
//! <app> serve [--control EP] [--out DIR] [ARGS] a headless session on a control endpoint
//! <app> ctl [--control EP] COMMAND…             one command to `serve` or a window
//! <app> ctl [--control EP] --file SCENARIO      a scenario's commands, paced by the replies
//! <app> register | unregister                   URL schemes and file types for this user
//! <app> bundle [--out DIR] [--version V] [--exe PATH] [--icns FILE]
//!                                               a macOS `<Name>.app` of this executable
//! <app> help [dev]                              the app's help, or the developer tooling's
//! ```
//!
//! `help` leads with the app's own commands ([`Harness::HELP`]) and leaves
//! this tooling to `help dev` ([`crate::help`]); a usage error names the
//! page.
//!
//! `EP` is a Unix-domain socket path or a loopback TCP port (0: any free
//! port, printed as `{"control":{"host":…,"port":…}}`); `serve` defaults
//! to `/tmp/<app>.sock`, and so does `ctl` unless one of the app's control
//! sources routes it elsewhere ([`Harness::CONTROL_SOURCES`]: Tern's, in one
//! of its panes, to the window showing it). Shots go to `target/shots/<app>`
//! by default: `<out>/<scenario>/<shot>.png` plus `<shot>.layout.json`
//! (`--flat`: straight into `<out>`; `--theme both` runs each scenario light,
//! then dark with `-dark` shot names). Arguments the runtime does not take
//! (`ARGS`, flags in [`App::VALUE_FLAGS`](stencil_window::App::VALUE_FLAGS)
//! with their value) go to [`App::boot`](stencil_window::App::boot). `serve`
//! and `shot` take `--open-url URL` and
//! `--open-file PATH` out of the arguments like the window and deliver them
//! as `SystemEvent::OpenUrl` / `OpenFiles` once the document is attached.

use std::{marker::PhantomData, path::PathBuf, process::ExitCode, time::Duration};

use stencil_window::cli::{self, Launcher, Usage, fail};

use crate::{
	Harness,
	control::{self, Endpoint, Listener},
	live,
	session::{self, Session, SizeOverride},
};

/// How often an idle `serve` applies background results (pane output,
/// fetches) between commands.
const SERVE_IDLE: Duration = Duration::from_millis(10);

/// Parsed runtime options plus the rest.
#[derive(Default)]
struct Opts {
	/// `--control`.
	control:    Option<Endpoint>,
	/// `--out`.
	out:        Option<PathBuf>,
	/// `--size` / `--scale`.
	sizing:     SizeOverride,
	/// `--theme`: appearances to shoot in (`true`: dark;
	/// [`Harness::APPEARANCES`] when not given).
	themes:     Vec<bool>,
	/// `--flat`.
	flat:       bool,
	/// Positional arguments.
	positional: Vec<String>,
	/// Arguments for [`App::boot`](stencil_window::App::boot).
	app:        Vec<String>,
}

/// Parses `WxH`, `WxH@S` or `@S`.
fn parse_size(spec: &str) -> Result<SizeOverride, Usage> {
	let bad = || Usage(format!("--size: expected WxH[@S], got {spec:?}"));
	let (size, scale) = match spec.split_once('@') {
		Some((size, scale)) => (size, Some(parse_scale(scale).map_err(|_| bad())?)),
		None => (spec, None),
	};
	let size = if size.is_empty() {
		None
	} else {
		let (w, h) = size.split_once('x').ok_or_else(bad)?;
		Some([w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?])
	};
	Ok(SizeOverride { size, scale })
}

/// A positive device scale.
fn parse_scale(s: &str) -> Result<f32, Usage> {
	s.parse::<f32>()
		.ok()
		.filter(|s| *s > 0.0)
		.ok_or_else(|| Usage(format!("--scale: expected a positive number, got {s:?}")))
}

/// Splits `args` into runtime options, positionals and app arguments. Only
/// flags in `ours` are the runtime's.
fn parse<A: Harness>(args: Vec<String>, ours: &[&str]) -> Result<Opts, Usage> {
	let mut opts = Opts { themes: A::APPEARANCES.to_vec(), ..Opts::default() };
	let split = cli::split::<A>(
		args,
		|flag| ours.contains(&flag),
		|flag, value| {
			match flag {
				"--control" => {
					let Ok(ep) = value()?.parse();
					opts.control = Some(ep);
				},
				"--out" => opts.out = Some(PathBuf::from(value()?)),
				"--size" => {
					let size = parse_size(&value()?)?;
					opts.sizing.size = size.size.or(opts.sizing.size);
					opts.sizing.scale = size.scale.or(opts.sizing.scale);
				},
				"--scale" => opts.sizing.scale = Some(parse_scale(&value()?)?),
				"--theme" => {
					opts.themes = match value()?.as_str() {
						"light" => vec![false],
						"dark" => vec![true],
						"both" => vec![false, true],
						other => {
							return Err(Usage(format!(
								"--theme: expected light|dark|both, got {other:?}"
							)));
						},
					};
				},
				"--flat" => opts.flat = true,
				_ => unreachable!("flag lists match"),
			}
			Ok(())
		},
	)?;
	opts.positional = split.positional;
	opts.app = split.app;
	Ok(opts)
}

/// The default shot directory.
fn default_out(name: &str) -> PathBuf {
	PathBuf::from("target/shots").join(name)
}

/// Scenario files for one `shot` argument: a file, every `.txt` in a
/// directory, or `<goldens>/<name>.txt`.
fn scenario_files<A: Harness>(arg: &str) -> Result<Vec<PathBuf>, Usage> {
	let direct = PathBuf::from(arg);
	let path = if direct.exists() {
		direct
	} else {
		A::goldens()
			.map_err(|e| Usage(e.to_string()))?
			.map(|dir| dir.join(format!("{arg}.txt")))
			.filter(|p| p.exists())
			.ok_or_else(|| {
				Usage(format!("no scenario {arg:?} (not a file, directory or goldens name)"))
			})?
	};
	if !path.is_dir() {
		return Ok(vec![path]);
	}
	let entries = std::fs::read_dir(&path)
		.map_err(|e| Usage(format!("cannot list {}: {e}", path.display())))?;
	let mut files: Vec<PathBuf> = entries
		.filter_map(Result::ok)
		.map(|e| e.path())
		.filter(|p| p.extension().is_some_and(|x| x == "txt"))
		.collect();
	files.sort();
	Ok(files)
}

/// The window's control endpoint (`--control`) and shot directory
/// (`--out`): the live control hub starts right before the window launches
/// ([`live::install`]).
struct Live<A> {
	/// `--control`.
	control: Option<Endpoint>,
	/// `--out`.
	out:     Option<PathBuf>,
	/// The app.
	app:     PhantomData<fn() -> A>,
}

impl<A: Harness> Launcher for Live<A> {
	fn flags(&self) -> &'static [&'static str] {
		&["--control", "--out"]
	}

	fn flag(&mut self, flag: &str, value: String) {
		match flag {
			"--control" => {
				let Ok(ep) = value.parse();
				self.control = Some(ep);
			},
			_ => self.out = Some(PathBuf::from(value)),
		}
	}

	fn launch(self) -> Result<(), String> {
		let listener = match self.control.as_ref().map(Listener::bind) {
			Some(Ok(listener)) => Some(listener),
			Some(Err(err)) => return Err(err.to_string()),
			None => None,
		};
		let out = self
			.out
			.unwrap_or_else(|| default_out(A::NAME))
			.join("live");
		if let Some(listener) = &listener {
			listener.announce(A::NAME);
		}
		live::install::<A>(listener, out);
		Ok(())
	}
}

/// `args` with each open request as one `--open-url=URL` /
/// `--open-file=PATH` argument (after the others), so option parsing hands
/// them to the [`Session`] intact.
fn joined_opens(args: Vec<String>) -> Vec<String> {
	let launch = stencil_platform::split_launch(args);
	let mut args = launch.args;
	let url = stencil_platform::OPEN_URL_FLAG;
	let file = stencil_platform::OPEN_FILE_FLAG;
	args.extend(launch.urls.into_iter().map(|u| format!("{url}={u}")));
	args.extend(
		launch
			.files
			.into_iter()
			.map(|f| format!("{file}={}", f.display())),
	);
	args
}

/// `shot`: runs scenarios headless.
fn shot<A: Harness>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let opts = parse::<A>(joined_opens(args), &["--out", "--size", "--scale", "--theme", "--flat"])?;
	let out = opts.out.unwrap_or_else(|| default_out(A::NAME));
	let mut files = Vec::new();
	for arg in &opts.positional {
		files.extend(scenario_files::<A>(arg)?);
	}
	if files.is_empty() {
		if A::DEFAULT_SHOTS.is_empty() {
			let dir = A::goldens()
				.map_err(|e| Usage(e.to_string()))?
				.ok_or_else(|| Usage("shot: which scenarios?".to_owned()))?;
			files = scenario_files::<A>(&dir.to_string_lossy())?;
		} else {
			for name in A::DEFAULT_SHOTS {
				files.extend(scenario_files::<A>(name)?);
			}
		}
	}
	let mut session = match Session::<A>::new(opts.app) {
		Ok(session) => session,
		Err(err) => return Ok(fail::<A>(err)),
	};
	let mut failed = 0;
	for file in &files {
		for &dark in &opts.themes {
			let suffix = if dark { "-dark" } else { "" };
			let dir = if opts.flat {
				out.clone()
			} else {
				out.join(file.file_stem().unwrap_or_default())
			};
			match session::run_file(&mut session, file, dir.clone(), opts.sizing, dark, suffix) {
				Ok(shots) => println!("  → {} shot(s) in {}", shots.len(), dir.display()),
				Err(err) => {
					eprintln!("error: {err}");
					failed += 1;
				},
			}
		}
	}
	if failed > 0 {
		eprintln!("{failed} of {} run(s) failed", files.len() * opts.themes.len());
		return Ok(ExitCode::FAILURE);
	}
	Ok(ExitCode::SUCCESS)
}

/// `serve`: a headless session on a control endpoint until `quit`.
fn serve<A: Harness>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let opts = parse::<A>(joined_opens(args), &["--control", "--out"])?;
	let mut app_args = opts.positional;
	app_args.extend(opts.app);
	let endpoint = opts.control.unwrap_or_else(|| Endpoint::socket(A::NAME));
	let out = opts
		.out
		.unwrap_or_else(|| default_out(A::NAME))
		.join("serve");
	let mut session = match Session::<A>::new(app_args) {
		Ok(session) => session,
		Err(err) => return Ok(fail::<A>(err)),
	};
	let viewport = session::Viewport::of(&A::window(), 2.0);
	if let Err(err) = session.open("serve", out, viewport, false, "") {
		return Ok(fail::<A>(err));
	}
	if std::env::var_os("STENCIL_PERF").is_some() {
		session.set_perf(true);
	}
	let listener = match Listener::bind(&endpoint) {
		Ok(listener) => listener,
		Err(err) => return Ok(fail::<A>(err)),
	};
	listener.announce(A::NAME);
	let endpoint = listener.endpoint.clone();
	eprintln!("{}: serving (`{} ctl quit` stops)", A::NAME, A::NAME);
	let requests = listener.spawn(stencil_thread::Wake::Noop);
	loop {
		let request = match requests.recv_timeout(SERVE_IDLE) {
			Ok(request) => request,
			Err(flume::RecvTimeoutError::Timeout) => {
				session.idle();
				continue;
			},
			Err(_) => break,
		};
		let (result, quit) = session.control(&request.line);
		let reply = control::reply(result);
		eprintln!("> {}\n< {}", request.line, reply.chars().take(200).collect::<String>());
		let _ = request.reply.send(reply);
		if quit {
			break;
		}
	}
	if let Err(err) = Listener::remove(&endpoint) {
		return Ok(fail::<A>(format!("{endpoint}: {err}")));
	}
	Ok(ExitCode::SUCCESS)
}

/// `ctl`: commands to a running `serve` or window: `--control`'s, else
/// along the first control source whose route applies
/// ([`Harness::CONTROL_SOURCES`]), else the default socket.
fn ctl<A: Harness>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let mut endpoint: Option<Endpoint> = None;
	let mut file: Option<PathBuf> = None;
	let mut words = Vec::new();
	let mut it = args.into_iter();
	while let Some(arg) = it.next() {
		match arg.as_str() {
			"--control" if words.is_empty() => {
				let Ok(ep) = it
					.next()
					.ok_or_else(|| Usage("--control needs a value".to_owned()))?
					.parse();
				endpoint = Some(ep);
			},
			"--file" if words.is_empty() => {
				file = Some(PathBuf::from(
					it.next()
						.ok_or_else(|| Usage("--file needs a value".to_owned()))?,
				));
			},
			_ => words.push(arg),
		}
	}
	let script = match (file, words.is_empty()) {
		(Some(file), true) => match std::fs::read_to_string(&file) {
			Ok(source) => Some(source),
			Err(err) => return Ok(fail::<A>(format!("{}: {err}", file.display()))),
		},
		(None, false) => None,
		(Some(_), false) => return Err(Usage("ctl: --file takes no command".to_owned())),
		(None, true) => return Err(Usage("ctl: missing command".to_owned())),
	};
	let routed = if endpoint.is_none() {
		A::CONTROL_SOURCES
			.iter()
			.find_map(|source| (source.route)())
	} else {
		None
	};
	let mut channel = match routed {
		Some(Ok(channel)) => channel,
		Some(Err(err)) => return Ok(fail::<A>(err)),
		None => {
			let endpoint = endpoint.unwrap_or_else(|| Endpoint::socket(A::NAME));
			match control::connect(&endpoint) {
				Ok(channel) => channel,
				Err(err) => {
					let hint = format!("is `{} serve` running?", A::NAME);
					return Ok(fail::<A>(format!("{endpoint}: {err} ({hint})")));
				},
			}
		},
	};
	let sent = match &script {
		Some(source) => control::ctl_file(&mut *channel, source),
		None => control::ctl(&mut *channel, &words.join(" ")),
	};
	Ok(match sent {
		Ok(true) => ExitCode::SUCCESS,
		Ok(false) => ExitCode::FAILURE,
		Err(err) => fail::<A>(format!("{channel}: {err}")),
	})
}

/// `help [dev]`: [`crate::help::page`] or [`crate::help::dev`].
fn help<A: Harness>(args: &[String]) -> Result<ExitCode, Usage> {
	let text = match args {
		[] => crate::help::page::<A>(crate::help::color()),
		[topic] if topic == "dev" => crate::help::dev::<A>(crate::help::color()),
		_ => return Err(Usage(format!("help takes nothing or `dev`, not {:?}", args.join(" ")))),
	};
	print!("{text}");
	Ok(ExitCode::SUCCESS)
}

/// Runs app `A`'s command line from `std::env::args`.
///
/// The window logs to `<NAME>.log`, `serve` and `shot` to `<NAME>-serve.log`
/// and `<NAME>-shot.log`, and the short commands to standard error only
/// ([`cli::trace`]).
pub fn run<A: Harness>() -> ExitCode {
	let mut args = cli::start::<A>().into_iter();
	let first = args.next();
	let role = match first.as_deref() {
		Some(command @ ("shot" | "serve")) => Some(format!("{}-{command}", A::NAME)),
		Some("ctl" | "register" | "unregister" | "bundle" | "help" | "-h" | "--help") => None,
		_ => Some(A::NAME.to_owned()),
	};
	cli::trace::<A>(role.as_deref());
	let rest: Vec<String> = args.collect();
	// Where a usage error points: the developer tooling's own page for its
	// commands.
	let topic = match first.as_deref() {
		Some("shot" | "serve" | "ctl" | "bundle") => "help dev",
		_ => "help",
	};
	let live = Live::<A> { control: None, out: None, app: PhantomData };
	let result = match first.as_deref() {
		Some("shot") => shot::<A>(rest),
		Some("serve") => serve::<A>(rest),
		Some("ctl") => ctl::<A>(rest),
		Some("register") => cli::associate::<A>(true, &rest),
		Some("unregister") => cli::associate::<A>(false, &rest),
		Some("bundle") => cli::bundle::<A>(rest),
		Some("help" | "-h" | "--help") => help::<A>(&rest),
		Some(_) => cli::window::<A>(first.into_iter().chain(rest).collect(), live),
		None => cli::window::<A>(Vec::new(), live),
	};
	cli::finish::<A>(result, topic)
}
