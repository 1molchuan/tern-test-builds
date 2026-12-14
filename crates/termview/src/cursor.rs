//! The terminal cursor (its glide, effects, lock and blink), the composer's
//! caret and the IME field that follows them.

use super::*;

impl Grid {
	/// Sets the field's `spellcheck`: on at the composer's caret while
	/// [`Options::autocorrect`] is, off where the cells take commands.
	pub(super) fn spellcheck(&self, ui: &mut Document) {
		let on = self.editor.composer && self.options.autocorrect;
		ui.set_attr(self.typing.input, "spellcheck", if on { "true" } else { "false" });
	}

	/// The IME composition under way in the field (`None`: none). At a
	/// surface caret ([`Grid::set_caret`]) the cells leave it to the host,
	/// which draws it in the editor (`stencil_surface::View::compose`).
	pub fn composition<'a>(&self, ui: &'a Document) -> Option<&'a Preedit> {
		ui.node(self.typing.input).input().preedit()
	}

	/// Puts the IME field at a focused surface editor's caret element as of
	/// the last layout, or back at the terminal cursor with `None`. Call
	/// again after pending layout changes commit. A caret inside the dock
	/// marks that editor as the composer: sending from it (a plain Return)
	/// follows the live end again, and the field takes prose there (its
	/// `spellcheck` on unless [`Options::autocorrect`] is off: the host's
	/// text system corrects words, as in a chat app's message field) where
	/// the cells take commands.
	pub fn set_caret(&mut self, ui: &mut Document, caret: Option<NodeId>) {
		if caret.is_none() && self.editor.composer_at.is_none() && self.editor.field.is_none() {
			return;
		}
		let key = caret.map(|c| {
			// A compositor transform can move either coordinate space without
			// a document or layout revision.
			let style = self.options.composer;
			let moving = ui.placement_animating(c)
				|| ui.placement_animating(self.drawn.rows_el)
				|| ((style.glide_ms > 0 || style.effects())
					&& ui.placement_animating(self.editor.fx_top));
			(
				c,
				ui.generation(),
				ui.placement_epoch(),
				ui.needs_flush(),
				moving.then(|| ui.frame_count()),
				style,
			)
		});
		ui.memo::<Editor, _>(self.typing.input, key, |ui, _| {
			self.place_caret(ui, caret);
		});
	}

	fn place_caret(&mut self, ui: &mut Document, caret: Option<NodeId>) {
		// Sample once before any class or field writes. Both the glide and
		// the IME follow the same published box, even mid-layout batch.
		let rect = caret.map(|c| ui.rect_now(c).raw());
		// Mapped back into the cells' own px: a transform carrying the whole
		// pane (a picture in picture moving and tilting) leaves it alone, so
		// the field restyles only when the caret moves.
		let at = rect.and_then(|r| ui.to_local(self.drawn.rows_el, r.x, r.y).map(|v| v.round()));
		let composer = caret.filter(|&c| ui.ancestors(c).any(|a| a == self.dock.el));
		if composer.is_some() || self.editor.composer_at.is_some() {
			self.follow_composer(ui, composer.zip(rect));
		}
		if self.editor.composer != composer.is_some() {
			self.editor.composer = composer.is_some();
			self.spellcheck(ui);
		}
		self.editor.field = caret.filter(|_| composer.is_none());
		if self.editor.caret_at == at {
			return;
		}
		// Only crossing between the cells and a surface moves the composition
		// itself. Moving within the editor need not redraw the cells.
		if self.editor.caret_at.is_some() != at.is_some() {
			self.typing.preedit = None;
		}
		self.editor.caret_at = at;
		self.place_input(ui);
	}

	/// Follows the composer's caret element (`None`: no composer has focus)
	/// for its glide and effects, in `.tv` px. Its box changing starts them
	/// on the frames that follow; none while the host draws the caret
	/// ([`Grid::composer_hosted`]).
	fn follow_composer(&mut self, ui: &mut Document, caret: Option<(NodeId, gfx::Rect)>) {
		let node = caret.map(|(c, _)| c);
		let old = std::mem::replace(&mut self.editor.composer_at, node);
		let style = self.options.composer;
		let at = caret
			.filter(|_| (style.glide_ms > 0 || style.effects()) && !self.composer_hosted(ui))
			.and_then(|(_, r)| {
				let p0 = ui.to_local(self.editor.fx_top, r.x, r.y)?;
				let p1 = ui.to_local(self.editor.fx_top, r.right(), r.bottom())?;
				Some(gfx::Rect::from_origin_size(p0, (p1 - p0).into()))
			});
		if old != node
			&& let Some(old) = old.filter(|&c| ui.contains(c))
		{
			ui.remove_class(old, "tv-gliding");
		}
		// set_options handles the style itself; only Vim mode can override it.
		if style.programs && style.shape.is_some() {
			self.style_composer(ui);
		}
		if let (Some(c), Some(to)) = (node, at) {
			let now = ui.now;
			let moved = self.editor.composer_fx.follow(to, now);
			if moved {
				ui.wake_at(now);
			}
			// A replacement element can inherit a glide to the same target.
			if (moved || old != node) && self.editor.composer_fx.gliding() && style.glide_ms > 0 {
				ui.add_class(c, "tv-gliding");
			}
		} else {
			if self.editor.composer_fx.gliding()
				&& let Some(c) = node
			{
				ui.remove_class(c, "tv-gliding");
			}
			self.editor.composer_fx.hide();
		}
	}

	/// Whether the host's text interaction draws the composer's caret (its
	/// editor `.hosted`, `stencil_surface::View::host_text`): the caret
	/// Tern draws there hides, and so do its glide's stand-in and effects.
	fn composer_hosted(&self, ui: &Document) -> bool {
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
	pub(super) fn style_composer(&self, ui: &mut Document) {
		let style = self.options.composer;
		let moded = style.programs
			&& style.shape.is_some()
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
	pub(super) fn place_input(&self, ui: &mut Document) {
		let at = if let Some(at) = self.editor.caret_at {
			at
		} else {
			let (Some(m), Some((r, c))) =
				(self.sizing.metrics, self.cursor.caret.as_ref().and_then(|c| c.field))
			else {
				return;
			};
			Vec2::new(f32::from(c) * m.w, self.row_top(ui, r))
		};
		ui.style(self.typing.input)
			.set(P::Left, Length::ZERO)
			.set(P::Top, Length::ZERO)
			.set(P::Transform, Transform::translate(at.x, at.y));
	}

	/// Shows the cursor element at its box as of now: on its way while it
	/// glides.
	pub(super) fn place_cursor(&mut self, ui: &mut Document) {
		let Some(to) = self.cursor.travel.target() else {
			return;
		};
		let at = self
			.cursor
			.travel
			.place(to, ui.now, self.options.cursor.glide_ms);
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
	/// focused window; true while any goes on.
	pub(super) fn step_cursor(&mut self, ui: &mut Document) -> bool {
		if self.cursor.travel.gliding() {
			self.place_cursor(ui);
		}
		let live = self.cursor.window && self.focused(ui);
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
							let r = s.radii(at).tl;
							r.x.min(r.y)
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
	pub fn set_password_input(&mut self, ui: &mut Document, on: bool) {
		if self.cursor.password != on {
			self.cursor.password = on;
			self.cursor.restyled = true;
			let now = ui.now;
			ui.wake_at(now);
		}
	}

	/// Shows the lock icon in the cursor element, as tall as the cell
	/// (`m`) and centered on it.
	pub(super) fn show_lock(&mut self, ui: &mut Document, m: Metrics) {
		let cursor = self.cursor.el;
		let svg = *self.cursor.lock.get_or_insert_with(|| {
			ui.set_text(cursor, "");
			let svg = IconHandle::mount(Icon::Lock, ui, cursor).root;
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
	pub(super) fn blink(&self, ui: &mut Document, animate: bool) {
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

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ime_follows_the_committed_caret_without_forcing_pending_layout() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut doc = Document::new();
		doc.add_compiled(&SHEET);
		doc.set_viewport(800.0, 600.0, 1.0);
		let body = doc.body();
		let mut grid = Grid::mount(&mut doc, body);
		doc.set_style(grid.root(), "width:800px;height:600px");
		let caret = doc.create(Tag::Span);
		doc.append(grid.dock(), caret);
		doc.set_style(caret, "display:inline-block;width:2px;height:17px");
		doc.update(0.0);
		grid.set_caret(&mut doc, Some(caret));
		let before = doc.rect(grid.input()).raw();
		doc.set_style(caret, "display:inline-block;width:2px;height:17px;margin-left:40px");
		let flushes = doc.flush_times().flushes;
		grid.set_caret(&mut doc, Some(caret));
		assert_eq!(doc.flush_times().flushes, flushes);
		doc.update(1.0);
		grid.set_caret(&mut doc, Some(caret));
		let after = doc.rect(grid.input()).raw();
		assert_eq!(after.x - before.x, 40.0);
	}
}
