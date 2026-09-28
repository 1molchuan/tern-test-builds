//! Every app's command line ([`run`], the `main` [`#[app]`](crate::app)
//! emits):
//!
//! ```text
//! <app> [--control EP] [--out DIR] [ARGS]      the window (with a control endpoint)
//! <app> shot [SCENARIO…] [--out DIR] [--size WxH[@S]] [--scale S] [--theme light|dark|both] [--flat] [ARGS]
//! <app> serve [--control EP] [--out DIR] [ARGS] a headless session on a control endpoint
//! <app> ctl [--control EP] COMMAND…             one command to `serve` or a window
//! <app> ctl [--control EP] --file SCENARIO      a scenario's commands, paced by the replies
//! ```
//!
//! `EP` is a Unix-domain socket path or a loopback TCP port (0: any free
//! port, printed as `{"control":{"host":…,"port":…}}`); `serve` and `ctl`
//! default to `/tmp/<app>.sock`. Shots go to `target/shots/<app>` by
//! default: `<out>/<scenario>/<shot>.png` plus `<shot>.layout.json`
//! (`--flat`: straight into `<out>`; `--theme both` runs each scenario light,
//! then dark with `-dark` shot names). Arguments the runtime does not take
//! (`ARGS`, flags in [`App::VALUE_FLAGS`] with their value) go to
//! [`App::boot`]. With [`App::SINGLE_INSTANCE`], opening the window while
//! another instance runs hands the launch to it and exits 0.

use std::{
	path::{Path, PathBuf},
	process::ExitCode,
};

use stencil_ui::gfx::Gpu;

use crate::{
	App, Mode,
	control::{self, Endpoint, Listener},
	live,
	session::{self, Session, SizeOverride},
};

/// A command-line error: printed with the usage, exit code 2.
struct Usage(String);

/// The runtime's usage text for app `name`.
fn usage<A: App>() -> String {
	let name = A::NAME;
	let mut text = format!(
		"usage:
  {name} [--control EP] [--out DIR] [ARGS]         open the window (with a control endpoint)
  {name} shot [SCENARIO...] [--out DIR] [--size WxH[@S]] [--scale S] [--theme light|dark|both] \
		 [--flat] [ARGS]
      render scenarios offscreen (PNG + layout JSON per `shot`); SCENARIO is a .txt file, a
      directory of them or a goldens name (default: the app's default goldens)
  {name} serve [--control EP] [--out DIR] [ARGS]   a headless session on a control endpoint
  {name} ctl [--control EP] COMMAND...             send one command to `serve` or a window
  {name} ctl [--control EP] --file SCENARIO        send a scenario's commands, paced by the replies

EP is a Unix-domain socket path or a TCP port on 127.0.0.1 (0: any free port);
serve and ctl default to {}. Shots default to target/shots/{name}.
Control commands: any scenario command, dump [SEL], tree [SEL], pick X Y, state, stats,
layers, a11y (the accessibility tree; `a11y ACTION SEL [VALUE]` performs a screen reader's
action), menus, system (dialogs, notifications, shell calls, Dock and window state; answered by
`dialog`, `notification-click`, `global-shortcut`, ...), perf [on|off|reset], resize W H, thaw,
quit.

environment:
  STENCIL_GPU=high-performance|low-power   adapter preference (default high-performance)
  STENCIL_PERF=1|N                         frame timing reports every 120 (N) frames",
		Endpoint::socket(name)
	);
	if !A::USAGE.is_empty() {
		text.push_str("\n\n");
		text.push_str(A::USAGE);
	}
	text
}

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
	/// [`App::APPEARANCES`] when not given).
	themes:     Vec<bool>,
	/// `--flat`.
	flat:       bool,
	/// `--file`.
	file:       Option<PathBuf>,
	/// Positional arguments.
	positional: Vec<String>,
	/// Arguments for [`App::boot`].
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
fn parse<A: App>(args: Vec<String>, ours: &[&str]) -> Result<Opts, Usage> {
	let mut opts = Opts { themes: A::APPEARANCES.to_vec(), ..Opts::default() };
	let mut it = args.into_iter();
	while let Some(arg) = it.next() {
		let mut value = |flag: &str| {
			it.next()
				.ok_or_else(|| Usage(format!("{flag} needs a value")))
		};
		let flag = arg.as_str();
		if !ours.contains(&flag) {
			if A::VALUE_FLAGS.contains(&flag) {
				let v = value(flag)?;
				opts.app.extend([arg, v]);
			} else if flag.starts_with('-') {
				opts.app.push(arg);
			} else {
				opts.positional.push(arg);
			}
			continue;
		}
		match flag {
			"--control" => {
				let Ok(ep) = value(flag)?.parse();
				opts.control = Some(ep);
			},
			"--out" => opts.out = Some(PathBuf::from(value(flag)?)),
			"--file" => opts.file = Some(PathBuf::from(value(flag)?)),
			"--size" => {
				let size = parse_size(&value(flag)?)?;
				opts.sizing.size = size.size.or(opts.sizing.size);
				opts.sizing.scale = size.scale.or(opts.sizing.scale);
			},
			"--scale" => opts.sizing.scale = Some(parse_scale(&value(flag)?)?),
			"--theme" => {
				opts.themes = match value(flag)?.as_str() {
					"light" => vec![false],
					"dark" => vec![true],
					"both" => vec![false, true],
					other => {
						return Err(Usage(format!("--theme: expected light|dark|both, got {other:?}")));
					},
				};
			},
			"--flat" => opts.flat = true,
			_ => unreachable!("flag lists match"),
		}
	}
	Ok(opts)
}

/// The default shot directory.
fn default_out(name: &str) -> PathBuf {
	PathBuf::from("target/shots").join(name)
}

/// Scenario files for one `shot` argument: a file, every `.txt` in a
/// directory, or `<goldens>/<name>.txt`.
fn scenario_files<A: App>(arg: &str) -> Result<Vec<PathBuf>, Usage> {
	let direct = PathBuf::from(arg);
	let named = A::goldens().map(|dir| dir.join(format!("{arg}.txt")));
	let path = if direct.exists() {
		direct
	} else if let Some(named) = named.filter(|p| p.exists()) {
		named
	} else {
		return Err(Usage(format!("no scenario {arg:?} (not a file, directory or goldens name)")));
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

/// Prints `err` prefixed with the app name; exit code 1.
fn fail<A: App>(err: impl std::fmt::Display) -> ExitCode {
	eprintln!("{}: {err}", A::NAME);
	ExitCode::FAILURE
}

/// The window.
fn window<A: App>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let opts = parse::<A>(args, &["--control", "--out"])?;
	if let Some(id) = A::SINGLE_INSTANCE
		&& !stencil_platform::single_instance(id)
	{
		// The running instance took this launch.
		return Ok(ExitCode::SUCCESS);
	}
	let mut app_args = opts.positional;
	app_args.extend(opts.app);
	let app = A::boot(&app_args, Mode::Window).map_err(Usage)?;
	let gpu = match Gpu::new() {
		Ok(gpu) => gpu,
		Err(err) => return Ok(fail::<A>(format!("no GPU: {err}"))),
	};
	let listener = match opts.control {
		Some(ep) => match Listener::bind(&ep) {
			Ok(listener) => {
				let out = opts
					.out
					.unwrap_or_else(|| default_out(A::NAME))
					.join("live");
				Some((listener, out))
			},
			Err(err) => return Ok(fail::<A>(err)),
		},
		None => None,
	};
	live::run(app, gpu, listener)
}

/// `shot`: runs scenarios headless.
fn shot<A: App>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let opts = parse::<A>(args, &["--out", "--size", "--scale", "--theme", "--flat"])?;
	let out = opts.out.unwrap_or_else(|| default_out(A::NAME));
	let mut files = Vec::new();
	for arg in &opts.positional {
		files.extend(scenario_files::<A>(arg)?);
	}
	if files.is_empty() {
		if A::DEFAULT_SHOTS.is_empty() {
			let dir = A::goldens().ok_or_else(|| Usage("shot: which scenarios?".to_owned()))?;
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
fn serve<A: App>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let opts = parse::<A>(args, &["--control", "--out"])?;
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
	for request in listener.spawn(|| {}) {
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

/// `ctl`: commands to a running `serve` or window.
fn ctl<A: App>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let mut endpoint = Endpoint::socket(A::NAME);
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
				endpoint = ep;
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
	let sent = match (file, words.is_empty()) {
		(Some(file), true) => control::ctl_file(&endpoint, Path::new(&file)),
		(None, false) => control::ctl(&endpoint, &words.join(" ")),
		(Some(_), false) => return Err(Usage("ctl: --file takes no command".to_owned())),
		(None, true) => return Err(Usage("ctl: missing command".to_owned())),
	};
	Ok(match sent {
		Ok(true) => ExitCode::SUCCESS,
		Ok(false) => ExitCode::FAILURE,
		Err(err) => fail::<A>(format!("{endpoint}: {err} (is `{} serve` running?)", A::NAME)),
	})
}

/// Runs app `A`'s command line from `std::env::args`.
pub fn run<A: App>() -> ExitCode {
	let mut args = A::argv(std::env::args().skip(1).collect()).into_iter();
	let first = args.next();
	let rest: Vec<String> = args.collect();
	let result = match first.as_deref() {
		Some("shot") => shot::<A>(rest),
		Some("serve") => serve::<A>(rest),
		Some("ctl") => ctl::<A>(rest),
		Some("help" | "-h" | "--help") => {
			println!("{}", usage::<A>());
			return ExitCode::SUCCESS;
		},
		Some(_) => window::<A>(first.into_iter().chain(rest).collect()),
		None => window::<A>(Vec::new()),
	};
	result.unwrap_or_else(|Usage(msg)| {
		eprintln!("{}: {msg}\n{}", A::NAME, usage::<A>());
		ExitCode::from(2)
	})
}
