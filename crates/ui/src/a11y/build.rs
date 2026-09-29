//! The tree walk: document order from the root, exposing, ignoring (content
//! kept) or pruning (subtree dropped) each node, and filling each exposed
//! element's name, description, bounds, states and actions.

use accesskit::{
	Action, AriaCurrent, HasPopup, Live, Node, NodeId as AkId, Orientation, Rect, Role, Toggled,
	TreeId, TreeInfo, TreeUpdate,
};
use glam::Mat4;
use rustc_hash::FxHashMap;

use super::{
	Listeners, Names, WINDOW, names,
	names::{Refs, attr_text},
	node_id,
	roles::{self, Explicit},
	text,
};
use crate::{
	AttrValue, Document, Node as DomNode, NodeId, NodeKind, Tag,
	css::{Keyword, Property},
	gfx,
	input::{self, edit::EditState},
	layout, paint,
};

/// Buffers reused across builds.
#[derive(Default)]
pub(super) struct Scratch {
	/// Border box → viewport matrices of the nodes visited so far.
	matrices: FxHashMap<NodeId, Mat4>,
	/// Child ids of the nodes being built (a stack of sibling lists).
	kids:     Vec<AkId>,
	/// A text field's runs.
	runs:     Vec<text::Run>,
	/// Node count of the last build (capacity hint).
	count:    usize,
}

/// `r` as an AccessKit rect.
pub(super) fn ak_rect(r: gfx::Rect) -> Rect {
	Rect {
		x0: f64::from(r.x),
		y0: f64::from(r.y),
		x1: f64::from(r.x + r.w),
		y1: f64::from(r.y + r.h),
	}
}

/// Whether an ARIA boolean attribute is `true` (a present flag counts).
pub(super) fn is_true(value: Option<&AttrValue>) -> bool {
	match value {
		Some(AttrValue::Bool(on)) => *on,
		Some(AttrValue::Str(s)) => s.trim().eq_ignore_ascii_case("true"),
		_ => false,
	}
}

/// An ARIA tristate (`true` / `false` / `mixed`); `None` when absent or
/// invalid.
fn tristate(value: Option<&AttrValue>) -> Option<Toggled> {
	match value? {
		AttrValue::Bool(on) => Some(Toggled::from(*on)),
		AttrValue::Str(s) => match s.trim() {
			t if t.eq_ignore_ascii_case("true") => Some(Toggled::True),
			t if t.eq_ignore_ascii_case("false") => Some(Toggled::False),
			t if t.eq_ignore_ascii_case("mixed") => Some(Toggled::Mixed),
			_ => None,
		},
		AttrValue::Num(_) => None,
	}
}

/// An ARIA `true` / `false` value; `None` when absent or undefined.
fn boolean(value: Option<&AttrValue>) -> Option<bool> {
	match tristate(value)? {
		Toggled::True => Some(true),
		Toggled::False => Some(false),
		Toggled::Mixed => None,
	}
}

/// A numeric attribute value.
fn number(value: Option<&AttrValue>) -> Option<f64> {
	match value? {
		AttrValue::Num(n) => Some(*n),
		AttrValue::Str(s) => s.trim().parse().ok().filter(|n: &f64| n.is_finite()),
		AttrValue::Bool(_) => None,
	}
}

/// A keyword attribute value, trimmed and lowercased.
fn keyword(value: Option<&AttrValue>) -> Option<String> {
	match value? {
		AttrValue::Str(s) => Some(s.trim().to_ascii_lowercase()),
		AttrValue::Bool(true) => Some("true".to_owned()),
		_ => None,
	}
}

/// State inherited down the walk.
#[derive(Clone, Copy, Debug, Default)]
struct Ctx {
	/// The element or an ancestor has a `PointerDown` handler (secondary
	/// presses may open a context menu).
	menu:      bool,
	/// Inside `article`, `aside`, `main`, `nav` or `section`.
	sectioned: bool,
}

/// One build.
struct Builder<'a, 's> {
	/// The document.
	doc:     &'a Document,
	/// Interned attribute names.
	names:   Names,
	/// `id` references.
	refs:    Refs<'a>,
	/// Reused buffers.
	scratch: &'s mut Scratch,
	/// Nodes built so far.
	out:     Vec<(AkId, Node)>,
	/// The focused element.
	focused: Option<NodeId>,
	/// The tree's focus: the focused element once exposed, else the window.
	focus:   AkId,
}

/// Builds the complete tree of `doc` for a window titled `title`.
pub(super) fn tree(doc: &Document, title: Option<&str>, scratch: &mut Scratch) -> TreeUpdate {
	scratch.matrices.clear();
	scratch.kids.clear();
	let names = Names::new();
	let refs = Refs::new(doc, &names);
	let out = Vec::with_capacity(scratch.count + 1);
	let mut b = Builder { doc, names, refs, scratch, out, focused: doc.focused(), focus: WINDOW };
	b.visit(doc.root(), Ctx::default());
	let mut window = Node::new(Role::Window);
	if let Some(title) = title.filter(|t| !t.is_empty()) {
		window.set_label(title);
	}
	window.set_bounds(ak_rect(gfx::Rect::new(0.0, 0.0, doc.viewport[0], doc.viewport[1])));
	window.set_children(std::mem::take(&mut b.scratch.kids));
	b.out.push((WINDOW, window));
	b.scratch.count = b.out.len();
	TreeUpdate {
		nodes:   b.out,
		tree:    Some(TreeInfo {
			root:            WINDOW,
			toolkit_name:    Some("Stencil".to_owned()),
			toolkit_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
		}),
		tree_id: TreeId::ROOT,
		focus:   b.focus,
	}
}

impl Builder<'_, '_> {
	/// Visits `id` and its subtree, pushing exposed nodes' ids to the current
	/// sibling list.
	fn visit(&mut self, id: NodeId, ctx: Ctx) {
		let n = self.doc.node(id);
		if n.pseudo.is_some() {
			return;
		}
		match &n.kind {
			NodeKind::Text(text) => self.text(id, text),
			NodeKind::Element(tag) => self.element(id, *tag, ctx),
		}
	}

	/// Visits `id`'s children.
	fn children(&mut self, id: NodeId, ctx: Ctx) {
		let doc = self.doc;
		for &child in &doc.node(id).children {
			self.visit(child, ctx);
		}
	}

	/// Adds built node `node` for element or text `id`.
	fn push(&mut self, id: NodeId, node: Node) {
		let ak = node_id(id);
		if self.focused == Some(id) {
			self.focus = ak;
		}
		self.out.push((ak, node));
		self.scratch.kids.push(ak);
	}

	/// A text node: a `Label` whose value is its text.
	fn text(&mut self, id: NodeId, text: &str) {
		let doc = self.doc;
		let Some(parent) = doc.node(id).parent else {
			return;
		};
		let style = &doc.node(parent).style.computed;
		if matches!(style.keyword(Property::Visibility), Some(Keyword::Hidden | Keyword::Collapse)) {
			return;
		}
		let preserve = matches!(
			style.keyword(Property::WhiteSpace),
			Some(Keyword::Pre | Keyword::PreWrap | Keyword::PreLine | Keyword::BreakSpaces)
		);
		let value = if preserve {
			text.trim_matches('\n').to_owned()
		} else {
			names::collapse(text)
		};
		if value.trim().is_empty() {
			return;
		}
		let mut node = Node::new(Role::Label);
		node.set_value(value);
		if let Some(bounds) = self.inline_bounds(id) {
			node.set_bounds(ak_rect(bounds));
		}
		self.push(id, node);
	}

	/// The role element `n` is exposed with; `None` when it is ignored (its
	/// content still is).
	fn role(
		&self,
		id: NodeId,
		n: &DomNode,
		tag: Tag,
		listeners: Listeners,
		focusable: bool,
		ctx: Ctx,
	) -> Option<Role> {
		let names = &self.names;
		let explicit = n
			.attr(names.role)
			.and_then(AttrValue::text)
			.and_then(|value| roles::explicit(&value));
		let role = match explicit {
			Some(Explicit::Role(role)) => role,
			// Focusable elements ignore `presentation` (ARIA conflict
			// resolution).
			Some(Explicit::Presentation) if !focusable => return None,
			_ => roles::native(n, tag, names, ctx.sectioned, names::author_named(n, names))?,
		};
		if role != Role::GenericContainer {
			Some(role)
		} else if listeners.click() || focusable {
			// Adapters flatten generic containers: keep actionable ones as
			// groups (Chromium's "clickable" generics).
			Some(Role::Group)
		} else if input::scroll_range(self.doc, id).is_some() {
			Some(Role::ScrollView)
		} else {
			Some(role)
		}
	}

	/// An element: pruned, ignored or exposed with its subtree.
	fn element(&mut self, id: NodeId, tag: Tag, ctx: Ctx) {
		let doc = self.doc;
		let names = self.names;
		let n = doc.node(id);
		let style = &n.style.computed;
		if tag.is_svg_content()
			|| style.is(Property::Display, Keyword::None)
			|| n.attr(names.inert).is_some()
			|| is_true(n.attr(names.aria_hidden))
		{
			return;
		}
		let listeners = doc.a11y.listeners(id);
		let ctx = Ctx {
			menu:      ctx.menu || listeners.pointer_down(),
			sectioned: ctx.sectioned
				|| matches!(tag, Tag::Article | Tag::Aside | Tag::Main | Tag::Nav | Tag::Section),
		};
		let invisible =
			matches!(style.keyword(Property::Visibility), Some(Keyword::Hidden | Keyword::Collapse));
		let focusable = input::focusable(doc, id);
		let edit = n.input.edit.as_deref();
		let role = if invisible || matches!(tag, Tag::Html | Tag::Body) {
			None
		} else if let Some(edit) = edit
			&& n.attr(names.role).is_none()
		{
			// An edit context is a text box unless the author says otherwise.
			Some(if edit.context.multiline {
				Role::MultilineTextInput
			} else {
				Role::TextInput
			})
		} else {
			self.role(id, n, tag, listeners, focusable, ctx)
		};
		let Some(role) = role else {
			self.children(id, ctx);
			return;
		};
		let start = self.scratch.kids.len();
		let mut node = Node::new(role);
		let disabled = self.fill(&mut node, id, n, tag, role, listeners, focusable, ctx);
		if tag.is_text_field() {
			self.field(&mut node, id, n, role, disabled);
		} else if let Some(edit) = edit {
			self.edit(&mut node, id, edit, disabled, ctx);
		} else if !roles::leaf(role) && !matches!(tag, Tag::Img | Tag::Svg | Tag::Hr) {
			self.children(id, ctx);
		}
		let kids: Vec<AkId> = self.scratch.kids.drain(start..).collect();
		if role == Role::GenericContainer && kids.is_empty() && node.label().is_none() {
			// Nothing to say (spacers, decorative painter icons).
			return;
		}
		node.set_children(kids);
		self.push(id, node);
	}

	/// Fills element `id`'s name, description, bounds, states and actions;
	/// returns whether it is disabled.
	#[expect(
		clippy::too_many_arguments,
		reason = "one element's facts, computed once by the caller"
	)]
	fn fill(
		&mut self,
		node: &mut Node,
		id: NodeId,
		n: &DomNode,
		tag: Tag,
		role: Role,
		listeners: Listeners,
		focusable: bool,
		ctx: Ctx,
	) -> bool {
		let doc = self.doc;
		let names = self.names;
		let name = names::name(doc, &names, &self.refs, id, role);
		if let Some(description) = names::description(doc, &names, &self.refs, id, name.as_deref()) {
			node.set_description(description);
		}
		if let Some(name) = name {
			node.set_label(name);
		}
		if let Some(AttrValue::Str(author)) = n.attr(names.id) {
			node.set_author_id(author.as_ref());
		}
		if let Some(bounds) = self.bounds(id, n) {
			node.set_bounds(ak_rect(bounds));
		}
		let control = matches!(tag, Tag::Button | Tag::Input | Tag::Textarea);
		let disabled =
			(control && n.attr(names.disabled).is_some()) || is_true(n.attr(names.aria_disabled));
		if disabled {
			node.set_disabled();
		}
		if focusable {
			node.add_action(Action::Focus);
		}
		if self.focused == Some(id) {
			node.add_action(Action::Blur);
		}
		if !disabled && (roles::clickable(role) || listeners.click()) {
			node.add_action(Action::Click);
		}
		if ctx.menu {
			node.add_action(Action::ShowContextMenu);
		}
		node.add_action(Action::ScrollIntoView);
		self.states(node, n, tag, role, disabled);
		self.scrolling(node, id, n);
		disabled
	}

	/// ARIA states and properties.
	fn states(&self, node: &mut Node, n: &DomNode, tag: Tag, role: Role, disabled: bool) {
		let names = &self.names;
		let level = number(n.attr(names.aria_level))
			.filter(|level| *level >= 1.0)
			.map(|level| level as usize)
			.or(match tag {
				Tag::H1 => Some(1),
				Tag::H2 => Some(2),
				Tag::H3 => Some(3),
				Tag::H4 => Some(4),
				_ => None,
			})
			.or_else(|| (role == Role::Heading).then_some(2));
		if let Some(level) = level {
			node.set_level(level);
		}
		// ARIA's one-based position is AccessKit's zero-based one; AccessKit
		// reads the set size from the item before its container.
		if let Some(size) = number(n.attr(names.aria_setsize)).filter(|size| *size >= 1.0) {
			node.set_size_of_set(size as usize);
		}
		if let Some(pos) = number(n.attr(names.aria_posinset)).filter(|pos| *pos >= 1.0) {
			node.set_position_in_set(pos as usize - 1);
		}
		let checked = tristate(n.attr(names.aria_checked));
		if roles::checkable(role) {
			node.set_toggled(checked.unwrap_or(Toggled::False));
		} else if let Some(checked) = checked {
			node.set_toggled(checked);
		}
		if role == Role::Button
			&& let Some(pressed) = tristate(n.attr(names.aria_pressed))
		{
			node.set_toggled(pressed);
		}
		if let Some(expanded) = boolean(n.attr(names.aria_expanded)) {
			node.set_expanded(expanded);
			if !disabled {
				node.add_action(if expanded {
					Action::Collapse
				} else {
					Action::Expand
				});
			}
		}
		match boolean(n.attr(names.aria_selected)) {
			Some(selected) => node.set_selected(selected),
			None if matches!(role, Role::Tab | Role::ListBoxOption) => node.set_selected(false),
			None => {},
		}
		let current = match keyword(n.attr(names.aria_current)).as_deref() {
			None | Some("false" | "") => None,
			Some("page") => Some(AriaCurrent::Page),
			Some("step") => Some(AriaCurrent::Step),
			Some("location") => Some(AriaCurrent::Location),
			Some("date") => Some(AriaCurrent::Date),
			Some("time") => Some(AriaCurrent::Time),
			Some(_) => Some(AriaCurrent::True),
		};
		if let Some(current) = current {
			node.set_aria_current(current);
		}
		let popup = match keyword(n.attr(names.aria_haspopup)).as_deref() {
			Some("true" | "menu") => Some(HasPopup::Menu),
			Some("listbox") => Some(HasPopup::Listbox),
			Some("tree") => Some(HasPopup::Tree),
			Some("grid") => Some(HasPopup::Grid),
			Some("dialog") => Some(HasPopup::Dialog),
			_ => None,
		};
		if let Some(popup) = popup {
			node.set_has_popup(popup);
		}
		let read_only = is_true(n.attr(names.aria_readonly))
			|| (tag.is_text_field() && n.attr(names.readonly).is_some());
		if read_only {
			node.set_read_only();
		}
		if roles::ranged(role) {
			if let Some(now) = number(n.attr(names.aria_valuenow)) {
				node.set_numeric_value(now);
			}
			if let Some(min) = number(n.attr(names.aria_valuemin)) {
				node.set_min_numeric_value(min);
			}
			if let Some(max) = number(n.attr(names.aria_valuemax)) {
				node.set_max_numeric_value(max);
			}
			if let Some(text) = attr_text(n, names.aria_valuetext) {
				node.set_value(text.trim());
			}
			if roles::adjustable(role) && !disabled && !read_only {
				node.add_action(Action::Increment);
				node.add_action(Action::Decrement);
			}
		}
		if is_true(n.attr(names.aria_modal)) {
			node.set_modal();
		}
		let live = match keyword(n.attr(names.aria_live)).as_deref() {
			Some("polite") => Some(Live::Polite),
			Some("assertive") => Some(Live::Assertive),
			Some("off") => Some(Live::Off),
			_ => match role {
				Role::Alert => Some(Live::Assertive),
				Role::Status | Role::Log => Some(Live::Polite),
				_ => None,
			},
		};
		if let Some(live) = live {
			node.set_live(live);
		}
		let atomic =
			boolean(n.attr(names.aria_atomic)).unwrap_or(matches!(role, Role::Alert | Role::Status));
		if atomic {
			node.set_live_atomic();
		}
		if is_true(n.attr(names.aria_busy)) {
			node.set_busy();
		}
		if is_true(n.attr(names.aria_required))
			|| (tag.is_text_field() && n.attr(names.required).is_some())
		{
			node.set_required();
		}
		if is_true(n.attr(names.aria_multiselectable)) {
			node.set_multiselectable();
		}
		match keyword(n.attr(names.aria_orientation)).as_deref() {
			Some("horizontal") => node.set_orientation(Orientation::Horizontal),
			Some("vertical") => node.set_orientation(Orientation::Vertical),
			_ => {},
		}
		if let Some(description) = attr_text(n, names.aria_roledescription) {
			node.set_role_description(description.trim());
		}
		if let Some(keys) = attr_text(n, names.aria_keyshortcuts) {
			node.set_keyboard_shortcut(keys.trim());
		}
		if role == Role::Link
			&& let Some(href) = n.attr(names.href).and_then(AttrValue::text)
		{
			node.set_url(href.as_ref());
		}
	}

	/// Scroll container properties: clipping, scroll position and range,
	/// scroll actions.
	fn scrolling(&self, node: &mut Node, id: NodeId, n: &DomNode) {
		let style = &n.style.computed;
		let clips = [Property::OverflowX, Property::OverflowY]
			.into_iter()
			.any(|p| !matches!(style.keyword(p), None | Some(Keyword::Visible)));
		if clips {
			node.set_clips_children();
		}
		let Some((max, user)) = input::scroll_range(self.doc, id) else {
			return;
		};
		let scroll = n.scroll;
		if user[0] && max[0] > 0.0 {
			node.set_scroll_x(f64::from(scroll[0]));
			node.set_scroll_x_min(0.0);
			node.set_scroll_x_max(f64::from(max[0]));
			node.add_action(Action::ScrollLeft);
			node.add_action(Action::ScrollRight);
		}
		if user[1] && max[1] > 0.0 {
			node.set_scroll_y(f64::from(scroll[1]));
			node.set_scroll_y_min(0.0);
			node.set_scroll_y_max(f64::from(max[1]));
			node.add_action(Action::ScrollUp);
			node.add_action(Action::ScrollDown);
		}
		node.add_action(Action::SetScrollOffset);
	}

	/// A text field's value, placeholder, selection, editing actions and text
	/// runs.
	fn field(&mut self, node: &mut Node, id: NodeId, n: &DomNode, role: Role, disabled: bool) {
		let names = self.names;
		let input = &n.input;
		let masked = role == Role::PasswordInput;
		let mut runs = std::mem::take(&mut self.scratch.runs);
		text::runs(self.doc, id, &mut runs);
		if masked {
			let chars = runs.iter().fold(0, |count, run| {
				let mut at = run.start;
				let mut count = count;
				while at < run.end {
					at = text::next_char(&input.value, at);
					count += 1;
				}
				count
			});
			node.set_value(std::iter::repeat_n('•', chars).collect::<String>());
		} else {
			node.set_value(input.value.as_str());
		}
		if let Some(placeholder) =
			attr_text(n, names.placeholder).or_else(|| attr_text(n, names.aria_placeholder))
		{
			node.set_placeholder(placeholder.trim());
		}
		node.set_text_selection(text::selection(
			&input.value,
			id,
			&runs,
			0,
			(input.anchor, input.caret),
		));
		if !disabled {
			node.add_action(Action::SetTextSelection);
			if !node.is_read_only() {
				node.add_action(Action::SetValue);
				node.add_action(Action::ReplaceSelectedText);
			}
		}
		let m = self.matrix(id);
		text::push_runs(self.doc, id, &runs, &m, masked, &mut self.out, &mut self.scratch.kids);
		self.scratch.runs = runs;
	}

	/// An edit context's read-only state and, once its app reported a text
	/// window, that window as value, selection and text runs (in place of
	/// the element's DOM content); before that, its DOM content.
	fn edit(&mut self, node: &mut Node, id: NodeId, edit: &EditState, disabled: bool, ctx: Ctx) {
		let read_only = edit.context.read_only || node.is_read_only();
		if read_only {
			node.set_read_only();
		}
		let Some(window) = &edit.text else {
			self.children(id, ctx);
			return;
		};
		let mut runs = std::mem::take(&mut self.scratch.runs);
		text::edit_runs(window, &mut runs);
		node.set_value(window.text.as_str());
		let base = text::edit_base(window);
		node.set_text_selection(text::selection(&window.text, id, &runs, base, window.selection));
		if !disabled {
			node.add_action(Action::SetTextSelection);
			if !read_only {
				node.add_action(Action::ReplaceSelectedText);
			}
		}
		let m = self.matrix(id);
		text::push_edit_runs(self.doc, id, window, &runs, &m, &mut self.out, &mut self.scratch.kids);
		self.scratch.runs = runs;
	}

	/// Matrix from `id`'s border box to viewport CSS px (memoized).
	fn matrix(&mut self, id: NodeId) -> Mat4 {
		if let Some(m) = self.scratch.matrices.get(&id) {
			return *m;
		}
		let (parent, local) = paint::to_parent(self.doc, id);
		let m = match parent {
			Some(parent) => self.matrix(parent) * local,
			None => local,
		};
		self.scratch.matrices.insert(id, m);
		m
	}

	/// Element `id`'s border box in viewport CSS px (inline elements: the
	/// union of their fragments).
	fn bounds(&mut self, id: NodeId, n: &DomNode) -> Option<gfx::Rect> {
		if !n.layout.has_box {
			return self.inline_bounds(id);
		}
		let m = self.matrix(id);
		let local = gfx::Rect::new(0.0, 0.0, n.layout.width, n.layout.height);
		Some(paint::map_rect(&m, &local))
	}

	/// The union of inline content `id`'s fragments in viewport CSS px.
	fn inline_bounds(&mut self, id: NodeId) -> Option<gfx::Rect> {
		let doc = self.doc;
		let mut holder = layout::layout_parent(doc, id);
		while let Some(h) = holder.filter(|&h| !doc.node(h).layout.has_box) {
			holder = layout::layout_parent(doc, h);
		}
		let holder = holder?;
		let h = doc.node(holder);
		let mut union: Option<gfx::Rect> = None;
		for inline in h.layout.inline.iter().chain(&h.layout.anonymous) {
			for (x, y, w, height) in inline.span_rects(id) {
				let r = gfx::Rect::new(x - h.scroll[0], y - h.scroll[1], w, height);
				union = Some(union.map_or(r, |u| u.union(&r)));
			}
		}
		let union = union?;
		let m = self.matrix(holder);
		Some(paint::map_rect(&m, &union))
	}
}
