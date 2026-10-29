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
//! <app> bundle [--out DIR] [--version V] [--exe PATH] [--icns FILE]
//!                                               a macOS `<Name>.app` of this executable
//! <app> help [dev]                              the app's help, or the developer tooling's
//! ```
//!
//! `help` leads with the app's own commands ([`App::HELP`]) and leaves this
//! tooling to `help dev` ([`crate::help`]); a usage error names the page.
//!
//! `EP` is a Unix-domain socket path or a loopback TCP port (0: any free
//! port, printed as `{"control":{"host":…,"port":…}}`); `serve` defaults
//! to `/tmp/<app>.sock`, and so does `ctl` unless one of the app's control
//! sources routes it elsewhere ([`App::CONTROL_SOURCES`]: Tern's, in one of
//! its panes, to the window showing it). Shots go to `target/shots/<app>` by
//! default: `<out>/<scenario>/<shot>.png` plus `<shot>.layout.json`
//! (`--flat`: straight into `<out>`; `--theme both` runs each scenario light,
//! then dark with `-dark` shot names). Arguments the runtime does not take
//! (`ARGS`, flags in [`App::VALUE_FLAGS`] with their value) go to
//! [`App::boot`]. With [`App::SINGLE_INSTANCE`], opening the window while
//! another instance runs hands the launch to it and exits 0.
//!
//! Before anything else the runtime sets the app's identity
//! ([`App::identity`]), associations (its [`App::BUNDLE`]'s) and web view
//! policy ([`App::WEB_VIEWS`]). The window (and `serve` / `shot`) take
//! `--open-url URL` and `--open-file PATH` (how
//! registered links and files launch the app) out of the arguments and
//! deliver them as `SystemEvent::OpenUrl` / `OpenFiles` once the document is
//! attached.
//! `register` / `unregister` register the associations for the current
//! user (the app becomes its schemes' default handler) or undo it, printing
//! what they did; `bundle` writes `<DIR>/<DISPLAY_NAME>.app` (default
//! `target/bundle`) with this executable, an `Info.plist` declaring the
//! identity, associations and `Info.plist` policy at version `V` (default:
//! the workspace version), the app's launch agents (its [`App::BUNDLE`]'s),
//! the app icon and the document icons. Off macOS it packages a
//! macOS build of the app instead (`--exe PATH`, required there), whose icon
//! it reads from `--icns FILE`: only macOS builds embed the `.icns`.

use std::{path::PathBuf, process::ExitCode, time::Duration};

use stencil_platform::{Associations, DesktopEntry};

use crate::{
	App, Mode,
	control::{self, Endpoint, Listener},
	launch, live,
	session::{self, Session, SizeOverride},
};

/// How often an idle `serve` applies background results (pane output,
/// fetches) between commands.
const SERVE_IDLE: Duration = Duration::from_millis(10);

/// A command-line error: printed with where help is, exit code 2.
struct Usage(String);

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

/// Prints `err` prefixed with the app name; exit code 1.
fn fail<A: App>(err: impl std::fmt::Display) -> ExitCode {
	eprintln!("{}: {err}", A::NAME);
	ExitCode::FAILURE
}

/// [`fail`] for a window launch: Explorer or the Start menu start the app
/// with no standard error to print to, so the message also shows in a
/// message box then ([`stencil_sys::console::alert`]).
fn fail_window<A: App>(err: impl std::fmt::Display) -> ExitCode {
	let message = err.to_string();
	stencil_sys::console::alert(A::DISPLAY_NAME, &message);
	fail::<A>(message)
}

/// The window.
fn window<A: App>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let launch = stencil_platform::split_launch(args);
	let opts = parse::<A>(launch.args, &["--control", "--out", "--exit-after-first-frame"])?;
	if opts.exit_after_first_frame {
		crate::perf::exit_when_interactive();
	}
	if A::SINGLE_INSTANCE
		&& !stencil_platform::single_instance(
			&stencil_platform::app_identity().id,
			std::env::args().skip(1).collect(),
		) {
		// The running instance took this launch (open requests included).
		return Ok(ExitCode::SUCCESS);
	}
	let cwd = std::env::current_dir().unwrap_or_default();
	let opens = launch::opens(launch.urls, launch.files, &cwd);
	let mut app_args = opts.positional;
	app_args.extend(opts.app);
	// The device the app picks opens while the app boots and the platform
	// launches.
	let gpu = match live::open_gpu(A::gpu_choice) {
		Ok(gpu) => gpu,
		Err(err) => return Ok(fail_window::<A>(format!("no GPU: {err}"))),
	};
	let boot = tracing::debug_span!("app_boot").entered();
	let app = A::boot(&app_args, Mode::Window).map_err(|message| {
		stencil_sys::console::alert(A::DISPLAY_NAME, &message);
		Usage(message)
	})?;
	drop(boot);
	crate::perf::launch_mark("boot");
	let listener = match opts.control.as_ref().map(Listener::bind) {
		Some(Ok(listener)) => Some(listener),
		Some(Err(err)) => return Ok(fail_window::<A>(err)),
		None => None,
	};
	let out = opts
		.out
		.unwrap_or_else(|| default_out(A::NAME))
		.join("live");
	live::run(app, gpu, listener, out, opens)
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

/// The associations as indented lines: `scheme://` rows, file types with
/// their extensions, then folders and, for an app whose desktop entry makes
/// it one (`desktop`), the terminal emulator role.
fn describe(associations: &Associations, desktop: &DesktopEntry) -> String {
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
	if associations.folders {
		lines.push(String::from("  folders"));
	}
	if desktop.command_flag.is_some() {
		lines.push(String::from("  terminal emulator"));
	}
	lines.join("\n")
}

/// `register` / `unregister`: the app's URL schemes, file types, folder
/// action and terminal role for the current user.
fn associate<A: App>(register: bool, args: &[String]) -> Result<ExitCode, Usage> {
	let verb = if register { "register" } else { "unregister" };
	if !args.is_empty() {
		return Err(Usage(format!("{verb} takes no arguments")));
	}
	let app = stencil_platform::app_identity();
	let associations = launch::associations();
	if associations == &Associations::default() {
		println!("{}: nothing to {verb}", A::NAME);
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
		describe(associations, &app.bundle.desktop)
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

/// `bundle`: a macOS app bundle around this executable, or around the
/// macOS build of the app `--exe` names.
fn bundle<A: App>(args: Vec<String>) -> Result<ExitCode, Usage> {
	let mut out = PathBuf::from("target/bundle");
	let mut version = env!("CARGO_PKG_VERSION").to_owned();
	let (mut exe, mut icns) = (None, None);
	let mut it = args.into_iter();
	while let Some(arg) = it.next() {
		let mut value = |flag: &str| {
			it.next()
				.ok_or_else(|| Usage(format!("{flag} needs a value")))
		};
		match arg.as_str() {
			"--out" => out = PathBuf::from(value("--out")?),
			"--version" => version = value("--version")?,
			"--exe" => exe = Some(PathBuf::from(value("--exe")?)),
			"--icns" => icns = Some(PathBuf::from(value("--icns")?)),
			other => return Err(Usage(format!("bundle: unexpected argument {other:?}"))),
		}
	}
	let exe = match exe {
		Some(exe) => exe,
		None if cfg!(target_os = "macos") => match std::env::current_exe() {
			Ok(exe) => exe,
			Err(err) => return Ok(fail::<A>(format!("bundle: cannot find this executable: {err}"))),
		},
		None => {
			return Err(Usage(String::from(
				"bundle: app bundles hold a macOS executable; name the macOS build with --exe PATH",
			)));
		},
	};
	let app = stencil_platform::app_identity();
	let read = match icns
		.map(|file| std::fs::read(&file).map_err(|err| (file, err)))
		.transpose()
	{
		Ok(read) => read,
		Err((file, err)) => return Ok(fail::<A>(format!("bundle: {}: {err}", file.display()))),
	};
	let icns = match (read.as_deref(), app.icon) {
		(Some(bytes), _) => Some(bytes),
		(None, Some(icon)) if !icon.icns.is_empty() => Some(icon.icns),
		(None, Some(_)) => {
			return Err(Usage(String::from(
				"bundle: only macOS builds embed the app icon; pass its .icns with --icns FILE",
			)));
		},
		(None, None) => None,
	};
	match crate::bundle::write(app, launch::associations(), &exe, icns, &out, &version) {
		Ok(path) => {
			println!("{}: wrote {} ({} {version})", A::NAME, path.display(), app.id);
			Ok(ExitCode::SUCCESS)
		},
		Err(err) => Ok(fail::<A>(format!("bundle: {err}"))),
	}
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
/// ([`App::CONTROL_SOURCES`]), else the default socket.
fn ctl<A: App>(args: Vec<String>) -> Result<ExitCode, Usage> {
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
fn help<A: App>(args: &[String]) -> Result<ExitCode, Usage> {
	let text = match args {
		[] => crate::help::page::<A>(crate::help::color()),
		[topic] if topic == "dev" => crate::help::dev::<A>(crate::help::color()),
		_ => return Err(Usage(format!("help takes nothing or `dev`, not {:?}", args.join(" ")))),
	};
	print!("{text}");
	Ok(ExitCode::SUCCESS)
}

/// Starts `A`'s diagnostics ([`stencil_trace`]) for `command`, as
/// [`App::trace`] adjusts them.
///
/// The window logs to `<NAME>.log`, `serve` and `shot` to `<NAME>-serve.log`
/// and `<NAME>-shot.log`, and the short commands to standard error only.
fn trace<A: App>(command: Option<&str>) {
	let role = match command {
		Some(command @ ("shot" | "serve")) => format!("{}-{command}", A::NAME),
		Some("ctl" | "register" | "unregister" | "bundle" | "help" | "-h" | "--help") => {
			let config = stencil_trace::Config::new(A::DISPLAY_NAME, A::NAME);
			return stencil_trace::init(A::trace(config).without_file());
		},
		_ => A::NAME.to_owned(),
	};
	stencil_trace::init(A::trace(stencil_trace::Config::new(A::DISPLAY_NAME, &role)));
}

/// Runs app `A`'s command line from `std::env::args`.
pub fn run<A: App>() -> ExitCode {
	crate::perf::launch_mark("main");
	stencil_platform::set_launch_marker(crate::perf::launch_mark);
	stencil_platform::set_app_identity(A::identity());
	stencil_platform::set_webview_policy(A::WEB_VIEWS);
	launch::set_associations((A::BUNDLE.associations)());
	let mut args = A::argv(std::env::args().skip(1).collect()).into_iter();
	let first = args.next();
	trace::<A>(first.as_deref());
	let rest: Vec<String> = args.collect();
	// Where a usage error points: the developer tooling's own page for its
	// commands.
	let topic = match first.as_deref() {
		Some("shot" | "serve" | "ctl" | "bundle") => "help dev",
		_ => "help",
	};
	let result = match first.as_deref() {
		Some("shot") => shot::<A>(rest),
		Some("serve") => serve::<A>(rest),
		Some("ctl") => ctl::<A>(rest),
		Some("register") => associate::<A>(true, &rest),
		Some("unregister") => associate::<A>(false, &rest),
		Some("bundle") => bundle::<A>(rest),
		Some("help" | "-h" | "--help") => help::<A>(&rest),
		Some(_) => window::<A>(first.into_iter().chain(rest).collect()),
		None => window::<A>(Vec::new()),
	};
	result.unwrap_or_else(|Usage(msg)| {
		eprintln!("{name}: {msg}\nsee `{name} {topic}`", name = A::NAME);
		ExitCode::from(2)
	})
}
