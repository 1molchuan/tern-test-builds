//! Every app's command line ([`run`], the `main` [`#[app]`](crate::app)
//! emits):
//!
//! ```text
//! <app> [--control EP] [--out DIR] [ARGS]      the window (with a control endpoint)
//! <app> shot [SCENARIO…] [--out DIR] [--size WxH[@S]] [--scale S] [--theme light|dark|both] [--flat] [ARGS]
//! <app> serve [--control EP] [--out DIR] [ARGS] a headless session on a control endpoint
//! <app> ctl [--control EP] COMMAND…             one command to `serve` or a window
//! <app> ctl [--control EP] --file SCENARIO      a scenario's commands, paced by the replies
//! <app> register | unregister                   URL schemes and file types for this user
//! <app> bundle [--out DIR] [--version V]        a macOS `<Name>.app` of this executable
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
//!
//! Before anything else the runtime sets the app's identity
//! ([`App::identity`]) and associations ([`App::ASSOCIATIONS`]). The window
//! (and `serve` / `shot`) take `--open-url URL` and `--open-file PATH` (how
//! registered links and files launch the app) out of the arguments and
//! deliver them as `SystemEvent::OpenUrl` / `OpenFiles` once the document is
//! attached; the window's [`Secrets`](crate::Secrets) are the system's.
//! `register` / `unregister` register the associations for the current
//! user (the app becomes its schemes' default handler) or undo it, printing
//! what they did; `bundle` writes `<DIR>/<DISPLAY_NAME>.app` (default
//! `target/bundle`) with this executable, an `Info.plist` declaring the
//! identity and associations at version `V` (default: the workspace
//! version) and the document icons, on macOS only.

use std::{
	path::{Path, PathBuf},
	process::ExitCode,
	sync::mpsc,
	time::Duration,
};

use stencil_platform::Associations;

use crate::{
	App, Mode,
	control::{self, Endpoint, Listener},
	live,
	session::{self, Session, SizeOverride},
	system,
};

/// How often an idle `serve` applies background results (pane output,
/// fetches) between commands.
const SERVE_IDLE: Duration = Duration::from_millis(10);

/// A command-line error: printed with the usage, exit code 2.
struct Usage(String);

/// The runtime's usage text for app `name`.
fn usage<A: App>() -> String {
	let name = A::NAME;
	let mut text = format!(
		"usage:
  {name} [--control EP] [--out DIR] [--exit-after-first-frame] [ARGS]
                                                   open the window (with a control endpoint);
                                                   --exit-after-first-frame prints the launch marks
                                                   (JSON, ms since main) and exits 0 once the first
                                                   frame is presented and input is taken
  {name} shot [SCENARIO...] [--out DIR] [--size WxH[@S]] [--scale S] [--theme light|dark|both] \
		 [--flat] [ARGS]
      render scenarios offscreen (PNG + layout JSON per `shot`); SCENARIO is a .txt file, a
      directory of them or a goldens name (default: the app's default goldens)
  {name} serve [--control EP] [--out DIR] [ARGS]   a headless session on a control endpoint
  {name} ctl [--control EP] COMMAND...             send one command to `serve` or a window
  {name} ctl [--control EP] --file SCENARIO        send a scenario's commands, paced by the replies
  {name} register                                  register the app's URL schemes and file types
                                                   for this user (default handler of its schemes)
  {name} unregister                                undo `register`
  {name} bundle [--out DIR] [--version V]          write DIR/<Name>.app (default target/bundle)
                                                   around this executable (macOS)

EP is a Unix-domain socket path or a TCP port on 127.0.0.1 (0: any free port);
serve and ctl default to {}. Shots default to target/shots/{name}.
The window, shot and serve take --open-url URL and --open-file PATH (delivered to the app as
system events once it runs); registered links and files launch the app with them.
Control commands: any scenario command, dump [SEL], tree [SEL], pick X Y, state, stats,
layers, a11y (the accessibility tree; `a11y ACTION SEL [VALUE]` performs a screen reader's
action), menus, system (dialogs, notifications, shell calls, shares, Dock and window state,
associations, headless secret accounts; answered by `dialog`, `notification-click`,
`global-shortcut`, `share-finish`, ...), perf [on|off|reset|mark|since] (`since`: the frames
after `perf mark`, `settled` the ones up to the first that asked for no other), resize W H, thaw,
quit, webcall SEL JSON (a web call on the element's native page, e.g.
`webcall .page {{\"op\":\"eval\",\"function\":\"() => document.title\"}}`), webreports SEL (what
the element's driven page reported lately).

environment:
  STENCIL_GPU=high-performance|low-power   adapter preference (default high-performance)
  STENCIL_PERF=1|N                         frame timing reports every 120 (N) frames
  STENCIL_PERF_NODES=1                     `perf since` names the elements each frame restyled,
                                           laid out and wrote (headless)",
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
	control:                Option<Endpoint>,
	/// `--out`.
	out:                    Option<PathBuf>,
	/// `--size` / `--scale`.
	sizing:                 SizeOverride,
	/// `--theme`: appearances to shoot in (`true`: dark;
	/// [`App::APPEARANCES`] when not given).
	themes:                 Vec<bool>,
	/// `--flat`.
	flat:                   bool,
	/// `--exit-after-first-frame`.
	exit_after_first_frame: bool,
	/// `--file`.
	file:                   Option<PathBuf>,
	/// Positional arguments.
	positional:             Vec<String>,
	/// Arguments for [`App::boot`].
	app:                    Vec<String>,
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
			"--exit-after-first-frame" => opts.exit_after_first_frame = true,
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
	let launch = stencil_platform::split_launch(args);
	let opts = parse::<A>(launch.args, &["--control", "--out", "--exit-after-first-frame"])?;
	if opts.exit_after_first_frame {
		crate::perf::exit_when_interactive();
	}
	if A::SINGLE_INSTANCE && !stencil_platform::single_instance(&stencil_platform::app_identity().id)
	{
		// The running instance took this launch (open requests included).
		return Ok(ExitCode::SUCCESS);
	}
	let cwd = std::env::current_dir().unwrap_or_default();
	let opens = system::opens(launch.urls, launch.files, &cwd);
	let mut app_args = opts.positional;
	app_args.extend(opts.app);
	// The device opens while the app boots and the platform launches.
	let gpu = match live::open_gpu() {
		Ok(gpu) => gpu,
		Err(err) => return Ok(fail::<A>(format!("no GPU: {err}"))),
	};
	crate::secrets::use_window_store();
	let app = A::boot(&app_args, Mode::Window).map_err(Usage)?;
	crate::perf::launch_mark("boot");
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
	live::run(app, gpu, listener, opens)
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

/// The associations as indented lines: `scheme://` rows, then file types
/// with their extensions.
fn describe(associations: &Associations) -> String {
	let mut lines = Vec::new();
	for scheme in &associations.schemes {
		lines.push(format!("  {}:// ({})", scheme.scheme, scheme.name));
	}
	for kind in &associations.file_types {
		let extensions: Vec<String> = kind
			.extensions
			.iter()
			.map(|ext| format!(".{ext}"))
			.collect();
		lines.push(format!("  {} ({})", extensions.join(" "), kind.name));
	}
	lines.join("\n")
}

/// `register` / `unregister`: the app's URL schemes and file types for the
/// current user.
fn associate<A: App>(register: bool, args: &[String]) -> Result<ExitCode, Usage> {
	let verb = if register { "register" } else { "unregister" };
	if !args.is_empty() {
		return Err(Usage(format!("{verb} takes no arguments")));
	}
	let app = stencil_platform::app_identity();
	let associations = system::associations();
	if associations.schemes.is_empty() && associations.file_types.is_empty() {
		println!("{}: no URL schemes or file types to {verb}", A::NAME);
		return Ok(ExitCode::SUCCESS);
	}
	let result = if register {
		stencil_platform::register_associations(app, associations)
	} else {
		stencil_platform::unregister_associations(app, associations)
	};
	if let Err(err) = result {
		return Ok(fail::<A>(format!("{verb}: {err}")));
	}
	let done = if register {
		"registered"
	} else {
		"unregistered"
	};
	println!(
		"{}: {done} {} ({}) for this user:\n{}",
		A::NAME,
		app.name,
		app.id,
		describe(associations)
	);
	for scheme in &associations.schemes {
		let default = stencil_platform::is_default_for_scheme(app, &scheme.scheme);
		let answer = if default {
			"this app"
		} else {
			"another app (or none)"
		};
		println!("  default handler of {}://: {answer}", scheme.scheme);
	}
	Ok(ExitCode::SUCCESS)
}

/// `bundle`: a macOS app bundle around this executable.
fn bundle<A: App>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let mut out = PathBuf::from("target/bundle");
	let mut version = env!("CARGO_PKG_VERSION").to_owned();
	let mut it = args.into_iter();
	while let Some(arg) = it.next() {
		let mut value = |flag: &str| {
			it.next()
				.ok_or_else(|| Usage(format!("{flag} needs a value")))
		};
		match arg.as_str() {
			"--out" => out = PathBuf::from(value("--out")?),
			"--version" => version = value("--version")?,
			other => return Err(Usage(format!("bundle: unexpected argument {other:?}"))),
		}
	}
	Ok(write_bundle::<A>(&out, &version))
}

/// Writes the bundle of `bundle` and reports it.
#[cfg(target_os = "macos")]
fn write_bundle<A: App>(out: &Path, version: &str) -> ExitCode {
	let app = stencil_platform::app_identity();
	match crate::bundle::write(app, system::associations(), out, version) {
		Ok(path) => {
			println!("{}: wrote {} ({} {version})", A::NAME, path.display(), app.id);
			ExitCode::SUCCESS
		},
		Err(err) => fail::<A>(format!("bundle: {err}")),
	}
}

/// App bundles are macOS's: explains that.
#[cfg(not(target_os = "macos"))]
fn write_bundle<A: App>(_out: &Path, _version: &str) -> ExitCode {
	fail::<A>(
		"bundle: app bundles are macOS-only; on this platform `register` associates the app's URL \
		 schemes and file types with this executable for the current user",
	)
}

/// `shot`: runs scenarios headless.
fn shot<A: App>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let opts = parse::<A>(joined_opens(args), &["--out", "--size", "--scale", "--theme", "--flat"])?;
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
	let requests = listener.spawn(|| {});
	loop {
		let request = match requests.recv_timeout(SERVE_IDLE) {
			Ok(request) => request,
			Err(mpsc::RecvTimeoutError::Timeout) => {
				session.idle();
				continue;
			},
			Err(mpsc::RecvTimeoutError::Disconnected) => break,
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
	crate::perf::launch_mark("main");
	stencil_platform::set_launch_marker(crate::perf::launch_mark);
	stencil_platform::set_app_identity(A::identity());
	system::set_associations((A::ASSOCIATIONS)());
	let mut args = A::argv(std::env::args().skip(1).collect()).into_iter();
	let first = args.next();
	let rest: Vec<String> = args.collect();
	let result = match first.as_deref() {
		Some("shot") => shot::<A>(rest),
		Some("serve") => serve::<A>(rest),
		Some("ctl") => ctl::<A>(rest),
		Some("register") => associate::<A>(true, &rest),
		Some("unregister") => associate::<A>(false, &rest),
		Some("bundle") => bundle::<A>(rest),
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
