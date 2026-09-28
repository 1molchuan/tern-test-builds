//! Offscreen captures: Kraken rendered headless to PNGs, for QA and docs.
//!
//! `kraken shot <view>… [--repo DIR] [--out DIR] [--size WxH] [--scale S]
//! [--theme light|dark|both]` loads the repository, drives the session to
//! each view and writes `<out>/<view>[-dark].png`. Views: `welcome`, `graph`
//! (HEAD selected, its detail open), `wip`, `diff`, `file`, `history`,
//! `split`, `prefs`, `palette`, `tabs`, `terminal`, `range`.

use std::{
	path::{Path, PathBuf},
	sync::mpsc,
	time::{Duration, Instant},
};

use stencil_git::model::{DiffRequest, Scope};
use stencil_kit::Theme;
use stencil_ui::{HasUi, gfx, paint};

use super::Kraken;
use crate::{
	session::{
		Session, Waker,
		repo::{OpenMode, Selection},
	},
	settings::{Settings, ThemePref},
};

/// Virtual frame interval (ms).
const FRAME_MS: f64 = 1000.0 / 60.0;
/// The longest wait for background work per view.
const TIMEOUT: Duration = Duration::from_secs(20);

/// What to capture.
#[derive(Clone, Debug, PartialEq)]
pub struct ShotConfig {
	/// Views to capture, in order.
	pub views:  Vec<String>,
	/// The repository (`None`: welcome only).
	pub repo:   Option<PathBuf>,
	/// Output directory.
	pub out:    PathBuf,
	/// Viewport in CSS px.
	pub size:   (u32, u32),
	/// Device px per CSS px.
	pub scale:  f32,
	/// Themes to capture.
	pub themes: Vec<Theme>,
}

impl ShotConfig {
	/// Parses `shot` arguments (after the subcommand).
	///
	/// # Errors
	/// An unknown flag or a malformed value.
	pub fn parse(args: &[String]) -> Result<Self, String> {
		let mut config = Self {
			views:  Vec::new(),
			repo:   None,
			out:    PathBuf::from("target/shots/kraken"),
			size:   (1440, 900),
			scale:  2.0,
			themes: vec![Theme::Light, Theme::Dark],
		};
		let mut it = args.iter();
		while let Some(arg) = it.next() {
			let mut value = || it.next().cloned().ok_or_else(|| format!("{arg} needs a value"));
			match arg.as_str() {
				"--repo" => config.repo = Some(PathBuf::from(value()?)),
				"--out" => config.out = PathBuf::from(value()?),
				"--size" => {
					let v = value()?;
					let (w, h) = v.split_once('x').ok_or_else(|| format!("--size {v}: expected WxH"))?;
					config.size = (w.parse().map_err(|_| "bad width")?, h.parse().map_err(|_| "bad height")?);
				},
				"--scale" => config.scale = value()?.parse().map_err(|_| "bad scale")?,
				"--theme" => {
					config.themes = match value()?.as_str() {
						"light" => vec![Theme::Light],
						"dark" => vec![Theme::Dark],
						_ => vec![Theme::Light, Theme::Dark],
					};
				},
				flag if flag.starts_with("--") => return Err(format!("unknown flag {flag}")),
				view => config.views.push(view.to_owned()),
			}
		}
		if config.views.is_empty() {
			config.views = ["welcome", "graph", "wip", "diff", "prefs", "palette"].map(String::from).to_vec();
		}
		Ok(config)
	}
}

/// A headless Kraken on a virtual clock.
pub struct Studio<'g> {
	/// GPU device.
	gpu:      &'g gfx::Gpu,
	/// Its renderer.
	renderer: gfx::Renderer,
	/// The app.
	pub app:  Kraken,
	/// Document time (ms).
	now:      f64,
	/// Worker wakes.
	wakes:    mpsc::Receiver<()>,
	/// Viewport in CSS px.
	size:     (u32, u32),
	/// Device scale.
	scale:    f32,
}

impl<'g> Studio<'g> {
	/// Boots Kraken over `repo` at `size`.
	pub fn new(gpu: &'g gfx::Gpu, repo: Option<&Path>, size: (u32, u32), scale: f32) -> Self {
		let (tx, wakes) = mpsc::channel();
		let waker = Waker::default();
		let tx = parking_lot::Mutex::new(tx);
		waker.set(move || {
			let _ = tx.lock().send(());
		});
		let mut settings = Settings::load();
		settings.remember_tabs = false;
		settings.theme = ThemePref::Light;
		let session = Session::new(settings, waker, repo);
		let mut app = Kraken::new(session);
		#[expect(clippy::cast_precision_loss, reason = "small viewport sizes")]
		app.ui.set_viewport(size.0 as f32, size.1 as f32, scale);
		Self { gpu, renderer: gfx::Renderer::new(gpu), app, now: 0.0, wakes, size, scale }
	}

	/// Advances `ms` of document time in frames, applying background
	/// results as they arrive.
	pub fn advance(&mut self, ms: f64) {
		let end = self.now + ms;
		let frames = (ms / FRAME_MS).ceil() as u32;
		for _ in 0..frames {
			self.now = (self.now + FRAME_MS).min(end);
			while self.wakes.try_recv().is_ok() {}
			self.app.poll();
			let ui = self.app.ui();
			ui.update(self.now);
			stencil_ui::run_callbacks(&mut self.app);
			self.app.ui.flush();
		}
	}

	/// Advances until `done` holds (or [`TIMEOUT`]), then 400 ms more so
	/// animations settle; returns whether `done` held.
	pub fn wait(&mut self, done: impl Fn(&Kraken) -> bool) -> bool {
		let start = Instant::now();
		let mut ok = false;
		while start.elapsed() < TIMEOUT {
			self.advance(FRAME_MS * 4.0);
			if done(&self.app) {
				ok = true;
				break;
			}
			let _ = self.wakes.recv_timeout(Duration::from_millis(20));
		}
		self.advance(400.0);
		ok
	}

	/// Renders the current frame.
	pub fn render(&mut self) -> gfx::Image {
		let ui = self.app.ui();
		ui.scene(self.gpu, &mut self.renderer);
		if ui.paint.animating {
			ui.scene(self.gpu, &mut self.renderer);
		}
		let clear = paint::canvas_color(ui);
		let (scene, mut glyphs) = ui.frame(self.gpu, &mut self.renderer);
		let px = |v: u32| (v as f32 * self.scale).round() as u32;
		self.renderer
			.render_to_image(self.gpu, scene, &mut glyphs, px(self.size.0), px(self.size.1), self.scale, clear)
	}
}

/// Whether the active repository has its real snapshot.
fn loaded(app: &Kraken) -> bool {
	app.session.repo().is_some_and(|r| r.ready)
}

/// Drives `studio` to `view`; returns false for an unknown view.
pub fn stage(studio: &mut Studio<'_>, view: &str) -> bool {
	let app = &mut studio.app;
	super::prefs::close(app);
	super::palette::close(app);
	match view {
		"welcome" => {
			app.session.new_tab();
			app.render();
			studio.wait(|_| true);
		},
		"graph" | "range" => {
			studio.wait(loaded);
			let app = &mut studio.app;
			let ids: Vec<String> = app.session.repo().map(|r| r.snap.commits.iter().take(3).map(|c| c.id.clone()).collect()).unwrap_or_default();
			app.session.with_repo(|repo, _| {
				repo.close_file();
				if let Some(first) = ids.first() {
					repo.select_commit(first, false, false);
				}
				if view == "range"
					&& let Some(last) = ids.last()
				{
					repo.select_commit(last, true, false);
				}
			});
			app.render();
			studio.wait(|app| app.session.repo().is_some_and(|r| r.detail.is_some() || r.range.is_some()));
		},
		"wip" => {
			studio.wait(loaded);
			let app = &mut studio.app;
			app.session.with_repo(|repo, _| {
				repo.close_file();
				repo.select_wip();
			});
			app.render();
			studio.wait(|_| true);
		},
		"diff" | "file" | "history" | "split" => {
			studio.wait(loaded);
			let app = &mut studio.app;
			let mode = match view {
				"file" => OpenMode::File,
				"history" => OpenMode::History,
				_ => OpenMode::Diff,
			};
			if view == "split" {
				app.session.settings.diff_split = true;
			}
			let request = first_file(app);
			let Some(request) = request else {
				return true;
			};
			let wip = matches!(request.scope, Scope::Staged | Scope::Unstaged);
			app.session.with_repo(|repo, _| {
				if wip {
					repo.select_wip();
				}
				repo.open_file(request, mode);
			});
			app.render();
			studio.wait(|app| {
				app.session.repo().and_then(|r| r.open.as_ref()).is_some_and(|o| {
					o.doc.is_some() || o.file.is_some() || o.history.is_some() || o.error.is_some()
				})
			});
		},
		"prefs" => {
			super::prefs::open(app, None);
			studio.wait(|_| true);
		},
		"palette" => {
			studio.wait(loaded);
			super::palette::open(&mut studio.app, super::palette::Scope::All);
			studio.wait(|_| true);
		},
		"tabs" => {
			super::palette::open(app, super::palette::Scope::Tabs);
			studio.wait(|_| true);
		},
		"terminal" => {
			studio.wait(loaded);
			studio.app.session.set_terminal(true);
			studio.app.render();
			studio.advance(1500.0);
			studio.wait(|_| true);
		},
		_ => return false,
	}
	true
}

/// The first changed working-tree file (unstaged first), else the first
/// file of `HEAD`'s commit.
fn first_file(app: &mut Kraken) -> Option<DiffRequest> {
	let repo = app.session.repo()?;
	if let Some(f) = repo.snap.working.files.first() {
		let scope = if f.unstaged.is_some() { Scope::Unstaged } else { Scope::Staged };
		return Some(DiffRequest { path: f.path.clone(), old_path: f.old_path.clone(), scope });
	}
	let head = repo.snap.commits.first()?.id.clone();
	let detail = repo.detail.clone().filter(|d| d.id == head);
	if detail.is_none() {
		app.session.with_repo(|repo, _| repo.select_commit(&head, false, false));
		return None;
	}
	let file = detail?.files.first()?.clone();
	Some(DiffRequest { path: file.path, old_path: file.old_path, scope: Scope::Commit(head) })
}

/// Captures every configured view and theme.
///
/// # Errors
/// Creating the output directory or writing a PNG failed, or a view is
/// unknown.
pub fn run(gpu: &gfx::Gpu, config: &ShotConfig) -> Result<(), String> {
	std::fs::create_dir_all(&config.out).map_err(|e| e.to_string())?;
	let mut studio = Studio::new(gpu, config.repo.as_deref(), config.size, config.scale);
	for view in &config.views {
		if matches!(view.as_str(), "diff" | "file" | "history" | "split") && !loaded(&studio.app) {
			studio.wait(loaded);
			let _ = first_file(&mut studio.app);
			studio.wait(|app| app.session.repo().is_some_and(|r| r.detail.is_some() || r.snap.working.is_dirty()));
		}
		if !stage(&mut studio, view) {
			return Err(format!("unknown view {view}"));
		}
		for &theme in &config.themes {
			studio.app.session.settings.theme = match theme {
				Theme::Light => ThemePref::Light,
				Theme::Dark => ThemePref::Dark,
			};
			studio.app.render();
			studio.advance(450.0);
			let suffix = if theme == Theme::Dark { "-dark" } else { "" };
			let path = config.out.join(format!("{view}{suffix}.png"));
			studio.render().save_png(&path).map_err(|e| format!("{}: {e}", path.display()))?;
			println!("{}", path.display());
		}
		if view == "split" {
			studio.app.session.settings.diff_split = false;
		}
		let _ = Selection::None;
	}
	Ok(())
}
