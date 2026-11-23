//! The terminal cursor (its glide, effects, lock and blink), the composer's
//! caret and the IME field that follows them.

use super::*;

impl Grid {
	/// Sets the field's `spellcheck`: on at the composer's caret while
	/// [`Options::autocorrect`] is, off where the cells take commands.
	pub(super) fn spellcheck<A: 'static>(&self, ui: &mut Ui<A>) {
		let on = self.editor.composer && self.options.autocorrect;
		ui.set_attr(self.typing.input, "spellcheck", if on { "true" } else { "false" });
	}

	/// The IME composition under way in the field (`None`: none). At a
	/// surface caret ([`Grid::set_caret`]) the cells leave it to the host,
	/// which draws it in the editor (`stencil_surface::View::compose`).
	pub fn composition<'a, A: 'static>(&self, ui: &'a Ui<A>) -> Option<&'a Preedit> {
		ui.node(self.typing.input).input().preedit()
	}

	/// Puts the IME field at a focused surface editor's caret element, or
	/// back at the terminal cursor with `None`. A caret inside the dock
	/// marks that editor as the composer: sending from it (a plain Return)
	/// follows the live end again, and the field takes prose there (its
	/// `spellcheck` on unless [`Options::autocorrect`] is off: the host's
	/// text system corrects words, as in a chat app's message field) where
	/// the cells take commands.
	pub fn set_caret<A: 'static>(&mut self, ui: &mut Ui<A>, caret: Option<NodeId>) {
		let composer = caret.is_some_and(|c| ui.ancestors(c).any(|a| a == self.dock.el));
		if self.editor.composer != composer {
			self.editor.composer = composer;
			self.spellcheck(ui);
		}
		self.editor.field = caret.filter(|_| !composer);
		let read = self.follow_composer(ui, caret.filter(|_| self.editor.composer));
		// Mapped back into the cells' own px: a transform carrying the whole
		// pane (a picture in picture moving and tilting) leaves it alone, so
		// the field restyles only when the caret moves.
		let caret = caret.and_then(|c| {
			// The composer's glide read it already (its gliding class only
			// hides it).
			let at = read.unwrap_or_else(|| ui.rect(c));
			ui.to_local(self.drawn.rows_el, at.x, at.y)
				.map(|[x, y]| [x.round(), y.round()])
		});
		if self.editor.caret_at == caret {
			return;
		}
		self.editor.caret_at = caret;
		// A composition under way moves between the cells and the field:
		// the next tick draws it again.
		self.typing.preedit = None;
		self.place_input(ui);
	}

	/// Follows the composer's caret element (`None`: no composer has focus)
	/// for its glide and effects, in `.tv` px. Its box changing starts them
	/// on the frames that follow; none while the host draws the caret
	/// ([`Grid::composer_hosted`]). Returns the caret's viewport rect when
	/// it read it.
	fn follow_composer<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		caret: Option<NodeId>,
	) -> Option<gfx::Rect> {
		if self.editor.composer_at != caret
			&& let Some(old) = self.editor.composer_at.filter(|&c| ui.contains(c))
		{
			ui.remove_class(old, "tv-gliding");
		}
		self.editor.composer_at = caret;
		self.style_composer(ui);
		let style = self.options.composer;
		let rect = caret
			.filter(|_| (style.glide_ms > 0 || style.effects()) && !self.composer_hosted(ui))
			.map(|c| ui.rect(c));
		let at = rect.and_then(|r| {
			let [x0, y0] = ui.to_local(self.editor.fx_top, r.x, r.y)?;
			let [x1, y1] = ui.to_local(self.editor.fx_top, r.right(), r.bottom())?;
			Some(gfx::Rect::new(x0, y0, x1 - x0, y1 - y0))
		});
		match (caret, at) {
			(Some(c), Some(to)) => {
				let now = ui.now;
				if self.editor.composer_fx.follow(to, now) {
					// The stand-in takes over from the next tick; until then
					// the caret never shows at the far end.
					if self.editor.composer_fx.gliding() && style.glide_ms > 0 {
						ui.add_class(c, "tv-gliding");
					}
					ui.wake_at(now);
				}
			},
			_ => self.editor.composer_fx.hide(),
		}
		rect
	}

	/// Whether the host's text interaction draws the composer's caret (its
	/// editor `.hosted`, `stencil_surface::View::host_text`): the caret
	/// Tern draws there hides, and so do its glide's stand-in and effects.
	fn composer_hosted<A: 'static>(&self, ui: &Ui<A>) -> bool {
		self
			.editor
			.composer_at
			.filter(|&c| ui.contains(c))
			.and_then(|c| ui.closest(c, ".sf-editor"))
			.is_some_and(|e| ui.has_class(e, "hosted"))
	}

	/// Puts the composer caret's shape and blink classes on the dock
	/// (`termview.css`): the picked shape, unless programs may switch it and
	/// Vim's normal or visual mode has (the editor's `data-mode`), whose own
	/// caret then shows.
	pub(super) fn style_composer<A: 'static>(&self, ui: &mut Ui<A>) {
		let style = self.options.composer;
		let moded = style.programs
			&& self
				.editor
				.composer_at
				.filter(|&c| ui.contains(c))
				.and_then(|c| ui.closest(c, ".sf-editor"))
				.and_then(|e| ui.attr(e, "data-mode")?.text())
				.is_some_and(|m| m == "normal" || m == "visual");
		let shape = style.shape.filter(|_| !moded);
		let classes = [
			shape.is_some_and(CaretShape::covers),
			shape == Some(CaretShape::Soft),
			shape == Some(CaretShape::Bar),
			shape == Some(CaretShape::Underline),
			!style.blink,
			style.blink && style.smooth_blink,
		];
		if self.editor.caret_classes.replace(Some(classes)) == Some(classes) {
			return;
		}
		let names = [
			"caret-block",
			"caret-soft",
			"caret-bar",
			"caret-underline",
			"caret-steady",
			"caret-fade",
		];
		for (class, on) in names.into_iter().zip(classes) {
			ui.toggle_class(self.dock.el, class, on);
		}
	}

	/// Moves the IME field to the surface caret (after the composition the
	/// editor draws there), else the terminal cursor's cell or the caret of
	/// the composition drawn inline: the system anchors its candidate window
	/// at the field. The field moves by a transform from the cells' origin:
	/// the cursor takes it along at every write of the program, which only
	/// composites again, where `left` / `top` would lay the grid out each
	/// time. The place it has writes nothing.
	pub(super) fn place_input<A: 'static>(&self, ui: &mut Ui<A>) {
		let [x, y] = if let Some(at) = self.editor.caret_at {
			at
		} else {
			let (Some(m), Some((r, c))) =
				(self.sizing.metrics, self.cursor.caret.as_ref().and_then(|c| c.field))
			else {
				return;
			};
			[f32::from(c) * m.w, self.row_top(ui, r)]
		};
		ui.style(self.typing.input)
			.set(P::Left, Length::ZERO)
			.set(P::Top, Length::ZERO)
			.set(P::Transform, TransformFn::translate(x, y));
	}

	/// Shows the cursor element at its box as of now: on its way while it
	/// glides (never under reduced motion).
	pub(super) fn place_cursor<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let Some(to) = self.cursor.travel.target() else {
			return;
		};
		let ms = if ui.reduced_motion {
			0
		} else {
			self.options.cursor.glide_ms
		};
		let at = self.cursor.travel.place(to, ui.now, ms);
		let mut style = InlineStyle::new()
			.with(P::Left, at.x)
			.with(P::Top, at.y)
			.with(P::Width, at.w)
			.with(P::Height, at.h);
		if let Some(size) = self.cursor.font {
			style = style.with(P::FontSize, size);
		}
		ui.set_style(self.cursor.el, style);
	}

	/// A frame of the cursor's and the composer caret's glides and of their
	/// trails and pulses, which run only while the grid has focus in a
	/// focused window and motion is not reduced; true while any goes on.
	pub(super) fn step_cursor<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		if self.cursor.travel.gliding() {
			self.place_cursor(ui);
		}
		let live = !ui.reduced_motion && self.cursor.window && self.focused(ui);
		let still = |style: CursorStyle| if live { style } else { style.still() };
		let row = self.sizing.metrics.map_or_default(|m| m.h);
		let now = ui.now;
		let (drew, draws) =
			ui.painted_mut::<Effects>(self.cursor.fx)
				.map_or((false, false), |mut fx| {
					let drew = !fx.0.is_empty();
					self
						.cursor
						.travel
						.effects(now, still(self.options.cursor), row, &mut fx.0);
					(drew, !fx.0.is_empty())
				});
		// Effects say nothing the accessibility tree shows.
		if drew || draws {
			ui.mark_repaint(self.cursor.fx);
		}
		// The composer's caret: while it glides, a stand-in on its way over
		// the dock and the caret itself hidden. A caret the host draws
		// stands still.
		let hosted = self.composer_hosted(ui);
		if hosted {
			self.editor.composer_fx.hide();
		}
		let style = if hosted {
			self.options.composer.still()
		} else {
			still(self.options.composer)
		};
		let gliding = self.editor.composer_fx.gliding();
		let glide = self
			.editor
			.composer_fx
			.target()
			.filter(|_| gliding)
			.map(|to| {
				let at = self.editor.composer_fx.place(to, now, style.glide_ms);
				(to, at)
			});
		let row = self.editor.composer_fx.target().map_or(row, |t| t.h);
		let mid = glide.filter(|(to, at)| at != to);
		let (drew_top, draws_top) =
			ui.painted_mut::<Effects>(self.editor.fx_top)
				.map_or((false, false), |mut top| {
					let drew = !top.0.is_empty();
					self.editor.composer_fx.effects(now, style, row, &mut top.0);
					if let Some((_, at)) = mid {
						let radius = style.shape.map_or(1.0, |s| {
							let [rx, ry] = s.radii(at).tl;
							rx.min(ry)
						});
						top.0
							.push(caret::Shape::Fill { rect: at, radius, alpha: 1.0 });
					}
					(drew, !top.0.is_empty())
				});
		if let Some(c) = self.editor.composer_at.filter(|&c| ui.contains(c)) {
			ui.toggle_class(c, "tv-gliding", mid.is_some());
		}
		if drew_top || draws_top {
			ui.mark_repaint(self.editor.fx_top);
		}
		self.cursor.travel.gliding() || draws || self.editor.composer_fx.gliding() || draws_top
	}

	/// Whether the program reads a password (a line without echo,
	/// [`Terminal::password_input`]): its cursor draws as a lock in the
	/// cursor's color, blinking, hollow and hidden as the cursor would.
	pub fn set_password_input<A: 'static>(&mut self, ui: &mut Ui<A>, on: bool) {
		if self.cursor.password != on {
			self.cursor.password = on;
			self.cursor.restyled = true;
			let now = ui.now;
			ui.wake_at(now);
		}
	}

	/// Shows the lock icon in the cursor element, as tall as the cell
	/// (`m`) and centered on it.
	pub(super) fn show_lock<A: 'static>(&mut self, ui: &mut Ui<A>, m: Metrics) {
		let cursor = self.cursor.el;
		let svg = *self.cursor.lock.get_or_insert_with(|| {
			ui.set_text(cursor, "");
			let svg = Component::<A>::mount(Icon::Lock, ui, cursor).root;
			ui.set_attr(svg, "aria-hidden", "true");
			svg
		});
		ui.set_style(
			svg,
			InlineStyle::new()
				.with(P::Left, Length::Px((m.w - m.h) / 2.0))
				.with(P::Width, Length::Px(m.h))
				.with(P::Height, Length::Px(m.h)),
		);
	}

	/// Shows the cursor solid while the input has focus in a focused window
	/// and hollow otherwise; `animate` (frame ticks) applies the blink phase
	/// and asks for a frame at the next one, other callers show it on. Idle
	/// [`CARET_BLINK_TIMEOUT_MS`] past [`Cursor::epoch`] no off phase starts:
	/// the cursor holds on and `.caret-idle` on the root stills the carets
	/// of the grid's content (`termview.css`); blinking text blinks on.
	pub(super) fn blink<A: 'static>(&self, ui: &mut Ui<A>, animate: bool) {
		let focused = self.cursor.window && self.focused(ui);
		let live = animate && focused;
		let phases = ((ui.now - self.cursor.epoch).max(0.0) / BLINK_MS).floor();
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "non-negative phase count"
		)]
		let phase = phases as u64;
		let odd = !phase.is_multiple_of(2);
		let start = phases.mul_add(BLINK_MS, self.cursor.epoch);
		let next = start + BLINK_MS;
		let stop = self.cursor.epoch + CARET_BLINK_TIMEOUT_MS;
		let cursor_off = odd && start < stop;
		let idle = live && ui.now >= stop;
		let classes = [!focused, live && self.cursor.blinks && cursor_off, idle];
		if self.cursor.blink_classes.replace(Some(classes)) != Some(classes) {
			ui.toggle_class(self.cursor.el, "hollow", classes[0]);
			ui.toggle_class(self.cursor.el, "off", classes[1]);
			ui.toggle_class(self.root, "caret-idle", classes[2]);
		}
		let blink_off = live && odd && self.drawn.blinking;
		let blinked = ui
			.painted_mut::<Cells>(self.drawn.rows_el)
			.is_some_and(|mut cells| {
				std::mem::replace(&mut cells.frame.blink_off, blink_off) != blink_off
			});
		// Blinking text changes nothing the accessibility tree shows.
		if blinked {
			ui.mark_repaint(self.drawn.rows_el);
		}
		if live {
			if self.drawn.blinking || (self.cursor.blinks && (cursor_off || next < stop)) {
				ui.wake_at(next);
			}
			if !idle {
				ui.wake_at(stop);
			}
		}
	}
}
