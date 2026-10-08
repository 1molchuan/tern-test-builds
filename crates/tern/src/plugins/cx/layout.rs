//! Pane and tab arrangement method registration.

use std::path::{Path, PathBuf};

use mlua::{Table, UserDataMethods};

use super::{
	Caller, LayoutCx, app_id, borrow,
	layout_ext::{self, Shown, finish},
	lua_id, workspace,
};
use crate::{
	layout::{Dir, Place, Rect},
	session::{Launch, PluginBlock, Session, TabSpec, hosts},
	view::Tern,
};

/// Registers pane and tab mutations on each scoped context.
pub(super) fn methods<'a, M: UserDataMethods<LayoutCx<'a>>>(methods: &mut M) {
	methods.add_method("new_tab", |_, cx, (spec, opts): (Option<Table>, Option<Table>)| {
		let reveal = layout_ext::reveal(opts.as_ref())?;
		let mut launch = launch(spec.as_ref())?;
		let mut app = borrow(&cx.app)?;
		let anchor = app.session.focus_id();
		let host = prepare_launch(&app.session, &cx.caller, anchor, &mut launch)?;
		let shown = Shown::capture(&app.session);

		layout_ext::begin(&mut app, &cx.caller);
		if let Some(host) = host {
			app.session.switch_host(host);
		}
		let pane = app.session.new_tab_with(launch);
		if !reveal {
			shown.restore(&mut app.session);
		}
		Ok(pane.map(lua_id))
	});
	methods.add_method(
		"split",
		|_, cx, (target, side, spec, opts): (i64, String, Option<Table>, Option<Table>)| {
			let reveal = layout_ext::reveal(opts.as_ref())?;
			let side = dir(&side)?;
			let mut launch = launch(spec.as_ref())?;
			let mut app = borrow(&cx.app)?;
			let target = app_id(target);
			let host = prepare_launch(&app.session, &cx.caller, Some(target), &mut launch)?;
			let shown = Shown::capture(&app.session);

			layout_ext::begin(&mut app, &cx.caller);
			if let Some(host) = host {
				app.session.switch_host(host);
			}
			let pane = if host.is_some_and(|host| hosts::host_of(target) != host) {
				// An SSH-hop directory lives on the attached host, not the
				// local terminal that reported it.
				app.session.new_tab_with(launch)
			} else {
				app.session.split_at(target, side, launch)
			};
			if !reveal {
				shown.restore(&mut app.session);
			} else if opts.is_some()
				&& let Some(pane) = pane
			{
				app.session.focus(pane);
			}
			Ok(pane.map(lua_id))
		},
	);
	methods.add_method("focus", |_, cx, pane: i64| {
		borrow(&cx.app)?.session.focus(app_id(pane));
		Ok(())
	});
	methods.add_method("close", |_, cx, pane: i64| {
		borrow(&cx.app)?.session.close_pane(app_id(pane));
		Ok(())
	});
	methods.add_method(
		"move",
		|_, cx, (pane, target, side, opts): (i64, i64, String, Option<Table>)| {
			let reveal = layout_ext::reveal(opts.as_ref())?;
			let place = if side == "swap" {
				Place::Swap
			} else {
				Place::Edge(dir(&side)?)
			};
			let mut app = borrow(&cx.app)?;
			let pane = app_id(pane);
			let shown = Shown::capture(&app.session);

			layout_ext::begin(&mut app, &cx.caller);
			let ok = app.session.move_pane(pane, app_id(target), place);
			finish(&mut app, shown, (ok && reveal).then_some(pane));
			Ok(ok)
		},
	);
	methods.add_method("resize", |_, cx, (pane, side, cells): (i64, String, f64)| {
		let side = dir(&side)?;
		let mut app = borrow(&cx.app)?;

		layout_ext::begin(&mut app, &cx.caller);
		Ok(resize(&mut app, app_id(pane), side, cells))
	});
	methods.add_method("tab", |_, cx, (spec, opts): (Table, Option<Table>)| {
		let reveal = layout_ext::reveal(opts.as_ref())?;
		let mut spec = workspace::spec(&spec)?;
		let mut app = borrow(&cx.app)?;
		let anchor = app.session.focus_id();
		let host = match caller_location(&app.session, &cx.caller, anchor, None)? {
			Some((host, cwd)) => {
				normalize_tab(&app.session, host, &cwd, &mut spec);
				Some(host)
			},
			None => None,
		};
		let shown = Shown::capture(&app.session);

		layout_ext::begin(&mut app, &cx.caller);
		if let Some(host) = host {
			app.session.switch_host(host);
		}
		let space = app.session.space;
		let (tab, missing) = app.session.build_tab(space, &spec);
		if !reveal {
			shown.restore(&mut app.session);
		}
		let error = (!missing.is_empty()).then(|| format!("could not start {}", missing.join(", ")));
		Ok((tab.map(lua_id), error))
	});
}

/// Carly launches inherit the anchor's machine and directory, not the
/// new-tab Home preference. Plugins retain their ordinary launch defaults.
fn prepare_launch(
	session: &Session,
	caller: &Caller,
	anchor: Option<u64>,
	launch: &mut Launch,
) -> mlua::Result<Option<hosts::HostId>> {
	match caller_location(session, caller, anchor, launch.cwd.as_deref())? {
		Some((host, cwd)) => {
			launch.cwd = Some(cwd);
			Ok(Some(host))
		},
		None => Ok(None),
	}
}

fn caller_location(
	session: &Session,
	caller: &Caller,
	anchor: Option<u64>,
	cwd: Option<&Path>,
) -> mlua::Result<Option<(hosts::HostId, PathBuf)>> {
	#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
	let _ = (session, anchor, cwd);
	match caller {
		Caller::Plugin(_) => Ok(None),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		Caller::Carly { .. } => terminal_location(session, anchor, cwd)
			.map(Some)
			.map_err(mlua::Error::runtime),
	}
}

/// An OSC 7 directory from an SSH hop must never become a local path.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn terminal_location(
	session: &Session,
	anchor: Option<u64>,
	cwd: Option<&Path>,
) -> Result<(hosts::HostId, PathBuf), String> {
	let pane = anchor.and_then(|id| session.pane(id));
	let host = match pane.and_then(|pane| pane.cwd_host.as_deref()) {
		Some(name) => session
			.hosts()
			.iter()
			.find(|host| hosts::names_machine_of(session.hosts(), host.id, name))
			.map(|host| host.id)
			.ok_or_else(|| {
				format!(
					"The focused directory is on {name}, which is not attached to Tern. Attach that \
					 host before opening a terminal there."
				)
			})?,
		None => pane.map_or_else(|| session.current_host(), |pane| hosts::host_of(pane.id)),
	};
	let path = match cwd {
		Some(path) => launch_dir(session, host, Some(path), Path::new("")),
		None => pane.map_or_else(|| session.shell_home(host), |pane| pane.cwd.clone()),
	};
	Ok((host, path))
}

/// Expands a launch directory using the target host's shell home.
pub(super) fn launch_dir(
	session: &Session,
	host: hosts::HostId,
	cwd: Option<&Path>,
	fallback: &Path,
) -> PathBuf {
	match cwd {
		Some(path) if path == Path::new("~") => session.shell_home(host),
		Some(path) => match path.strip_prefix("~") {
			Ok(rest) => session.shell_home(host).join(rest),
			Err(_) => path.to_path_buf(),
		},
		None => fallback.to_path_buf(),
	}
}

fn normalize_tab(session: &Session, host: hosts::HostId, inherited: &Path, spec: &mut TabSpec) {
	let cwd = launch_dir(session, host, spec.cwd.as_deref(), inherited);
	spec.launch.cwd = Some(launch_dir(session, host, spec.launch.cwd.as_deref(), &cwd));
	if let Some(sides) = &mut spec.sides {
		normalize_tab(session, host, &cwd, &mut sides.0);
		normalize_tab(session, host, &cwd, &mut sides.1);
	}
	spec.cwd = Some(cwd);
}

/// A side named `right`, `down`, `left` or `up`.
pub(super) fn dir(name: &str) -> mlua::Result<Dir> {
	match name {
		"right" => Ok(Dir::Right),
		"down" => Ok(Dir::Down),
		"left" => Ok(Dir::Left),
		"up" => Ok(Dir::Up),
		_ => {
			Err(mlua::Error::runtime(format!("unknown direction `{name}` (right, down, left or up)")))
		},
	}
}

/// What a `launch` table asks a new pane to run (none: the shell).
pub(super) fn launch(spec: Option<&Table>) -> mlua::Result<Launch> {
	let Some(spec) = spec else {
		return Ok(Launch::default());
	};
	let block = spec
		.get::<Option<String>>("block")?
		.map(|kind| -> mlua::Result<_> {
			Ok(PluginBlock {
				kind,
				args: spec.get::<Option<Vec<String>>>("args")?.unwrap_or_default(),
			})
		});
	Ok(Launch {
		cwd:     spec.get::<Option<String>>("cwd")?.map(PathBuf::from),
		command: spec.get("command")?,
		block:   block.transpose()?,
	})
}

/// Moves pane `pane`'s nearest divider toward `side` by about `cells` of
/// its cells (negative: the other way); false when no split runs that way.
fn resize(app: &mut Tern, pane: u64, side: Dir, cells: f64) -> bool {
	let side = if cells < 0.0 {
		match side {
			Dir::Left => Dir::Right,
			Dir::Right => Dir::Left,
			Dir::Up => Dir::Down,
			Dir::Down => Dir::Up,
		}
	} else {
		side
	};
	let s = &app.session;
	let Some(tab) = s.tabs.iter().find(|t| t.root.contains(pane)) else {
		return false;
	};
	let (rects, _) = tab.root.layout(Rect::FULL);
	let Some(rect) = rects.iter().find(|(id, _)| *id == pane).map(|(_, r)| *r) else {
		return false;
	};
	let (cols, rows) = s
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.map_or((80, 24), |t| (t.screen().cols(), t.screen().rows()));
	let (share, count) = match side {
		Dir::Left | Dir::Right => (rect.w, cols),
		Dir::Up | Dir::Down => (rect.h, rows),
	};
	let step = (cells.abs() as f32) * share / f32::from(count.max(1));
	let floor = crate::view::stage::floor(app);
	app.session.resize_pane(pane, side, step, floor)
}

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios"))))]
mod tests {
	use super::*;
	use crate::{
		plugins::cx,
		settings::{Settings, TabDir},
	};

	const fn carly() -> Caller {
		Caller::Carly { origin: stencil_carly::Origin::User, turn: 1 }
	}

	fn run(app: &mut Tern, code: &str) -> mlua::Result<()> {
		let lua = mlua::Lua::new();
		cx::scoped(&lua, app, &carly(), |cx| {
			lua.globals().set("cx", cx)?;
			lua.load(code).exec()
		})
	}

	#[test]
	fn carly_terminal_directory_keeps_machine_and_ignores_new_tab_home() {
		let settings = Settings { new_tabs: TabDir::Home, ..Settings::default() };
		let mut session = Session::new(settings, PathBuf::from("/home"), true);
		let focus = session.focus_id().unwrap();
		session.pane_mut(focus).unwrap().cwd = PathBuf::from("/project");
		assert_eq!(
			terminal_location(&session, Some(focus), None).unwrap(),
			(hosts::LOCAL, PathBuf::from("/project"))
		);
		let remote = session.stage_host("developer@devbox").unwrap();
		session.switch_host(remote);
		let remote_focus = session.focus_id().unwrap();
		session.pane_mut(remote_focus).unwrap().cwd = PathBuf::from("/srv/project");
		assert_eq!(
			terminal_location(&session, Some(remote_focus), None).unwrap(),
			(remote, PathBuf::from("/srv/project"))
		);
		assert_eq!(
			terminal_location(&session, Some(remote_focus), Some(Path::new("~/project"))).unwrap(),
			(remote, PathBuf::from("~/project"))
		);
		session.set_host_identity(remote, crate::daemon::identity::Identity {
			hops: vec![crate::daemon::identity::Hop::new(
				"test",
				crate::daemon::identity::Method::SshKey,
				"10.0.0.2",
				"devbox",
				"developer",
			)],
		});
		session.focus(focus);
		session.pane_mut(focus).unwrap().cwd_host = Some("devbox".into());
		assert_eq!(
			terminal_location(&session, Some(focus), None).unwrap(),
			(remote, PathBuf::from("/project")),
			"SSH-hop directory retains its machine"
		);
		session.pane_mut(focus).unwrap().cwd_host = Some("unattached.invalid".into());
		assert!(terminal_location(&session, Some(focus), None).is_err());
	}

	#[test]
	fn carly_launches_and_workspace_leaves_expand_home_on_the_anchor_host() {
		for code in [
			"assert(cx.layout:new_tab({cwd='~/project', command='ls'}))",
			"assert(cx.layout:split(cx.session:focused(), 'right', {cwd='~/project', command='ls'}))",
			"assert(cx.layout:tab({cwd='~/project', {launch={command='ls'}}, {launch={cwd='~', \
			 command='ls'}}}))",
		] {
			let mut session = Session::new(Settings::default(), PathBuf::from("/home"), true);
			let focus = session.focus_id().unwrap();
			let remote = session.stage_host("developer@devbox").unwrap();
			session.set_host_identity(remote, crate::daemon::identity::Identity {
				hops: vec![crate::daemon::identity::Hop::new(
					"test",
					crate::daemon::identity::Method::SshKey,
					"10.0.0.2",
					"devbox",
					"developer",
				)],
			});
			session.pane_mut(focus).unwrap().cwd_host = Some("devbox".into());
			let mut app = Tern::new(session);
			run(&mut app, code).unwrap();
			let launched: Vec<_> = app
				.session
				.panes
				.iter()
				.filter(|p| p.command.as_deref() == Some("ls"))
				.collect();
			assert!(!launched.is_empty(), "{code}");
			assert!(launched.iter().all(|p| hosts::host_of(p.id) == remote), "{code}");
			assert!(
				launched
					.iter()
					.all(|p| p.cwd == Path::new("~/project") || p.cwd == Path::new("~")),
				"{code}"
			);
		}
	}

	#[test]
	fn carly_launch_failure_is_atomic_and_plugin_defaults_stay_unchanged() {
		let mut session = Session::new(Settings::default(), PathBuf::from("/home"), true);
		let focus = session.focus_id().unwrap();
		session.pane_mut(focus).unwrap().cwd_host = Some("unattached.invalid".into());
		let mut launch = Launch::default();
		assert!(
			prepare_launch(&session, &Caller::Plugin("test".into()), Some(focus), &mut launch)
				.unwrap()
				.is_none()
		);
		assert!(launch.cwd.is_none());
		let mut app = Tern::new(session);
		let count = app.session.panes.len();
		for code in [
			"cx.layout:new_tab()",
			"cx.layout:split(cx.session:focused(), 'right')",
			"cx.layout:tab({})",
		] {
			assert!(run(&mut app, code).is_err(), "{code}");
			assert_eq!(app.session.panes.len(), count);
			assert_eq!(app.session.focus_id(), Some(focus));
		}
	}
}
