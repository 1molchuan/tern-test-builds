//! One node of a surface drawn on its own, away from the chat it is in
//! ([`View::mount_excerpt`]): the question a started agent waits on, over the
//! composer of the chat that started it.
//!
//! It is the program's own sheet, drawn by the same kinds, so whatever it
//! shows and takes is what its chat shows and takes, and a click goes to the
//! program as one there does. Two things differ. A head
//! (`div.sf-excerpt-head`) says who asks, with the way to its chat. And the
//! pane's keys belong to the chat the sheet stands in, so a text field of the
//! sheet is one of the document's own ([`field`]), which takes them only while
//! it is focused.

use stencil_i18n::tr;
use stencil_ui::{Key, ui};

use super::*;

/// The role of the box a chat docks its questions in, whose look the
/// excerpt wears.
const DIALOG: &str = "omp.dock.dialog";
/// How long after a press in the part a field its program focuses takes the
/// keyboard (ms): the press asked for the field.
const PRESSED_MS: f64 = 2_000.0;

/// Who asks what a view shows alone ([`View::mount_excerpt`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asker {
	/// Its agent's mark.
	pub icon:    Icon,
	/// What it works on.
	pub name:    String,
	/// Its agent's display name.
	pub agent:   String,
	/// The machine it runs on, when that is not the chat's.
	pub machine: Option<String>,
	/// How many others wait as well.
	pub others:  usize,
	/// Its chat can be shown.
	pub open:    bool,
}

/// What the user asked of the head of a view's excerpt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExcerptAct {
	/// Show the chat that asks.
	Open,
	/// Put it aside.
	Later,
	/// Show the next one that waits.
	Next,
}

impl ExcerptAct {
	const fn name(self) -> &'static str {
		match self {
			Self::Open => "open",
			Self::Later => "later",
			Self::Next => "next",
		}
	}

	fn of(name: &str) -> Option<Self> {
		[Self::Open, Self::Later, Self::Next]
			.into_iter()
			.find(|act| act.name() == name)
	}
}

/// What a view that draws one node keeps of it.
#[derive(Default)]
pub struct Excerpt {
	/// The node.
	id:      String,
	/// Who asks it.
	asker:   Rc<Asker>,
	/// Another node or asker than drawn.
	moved:   bool,
	/// The composer's column as a chat docks it, which the styles size a
	/// dialog by, and in it the box of a node that has none of its own.
	col:     Option<NodeId>,
	frame:   Option<NodeId>,
	head:    Option<NodeId>,
	/// The node drawn, if it is.
	drawn:   Vec<String>,
	/// When the pointer was last pressed in it (document ms).
	pressed: Option<f64>,
	/// The field to focus once it stands in the document.
	focus:   Option<NodeId>,
	/// The button Enter in a field presses, and its action.
	submit:  Option<(String, String)>,
	/// The sheet has a button of its own that puts it aside.
	hides:   bool,
}

impl Excerpt {
	/// A part of the same view mounted anew.
	pub(super) fn again(&self) -> Self {
		Self { id: self.id.clone(), asker: Rc::clone(&self.asker), moved: true, ..Self::default() }
	}
}

impl View {
	/// [`View::mount`] for a view that draws one node of its surface alone, in
	/// `host` ([`View::set_excerpt`] says which).
	pub fn mount_excerpt(ui: &mut stencil_ui::Document, host: NodeId) -> Self {
		let view = Self::mount(ui, Hosts { main: host, dock: host, layer: host });
		view.st.borrow_mut().excerpt = Some(Excerpt { moved: true, ..Excerpt::default() });
		view.wire_excerpt(ui);
		view
	}

	/// What only a part's regions have.
	pub(super) fn wire_excerpt(&self, ui: &mut stencil_ui::Document) {
		let regions = self.st.borrow().regions;
		for el in regions {
			ui.add_class(el, "sf-excerpt");
		}
		let rc = Rc::clone(&self.st);
		ui.on_capture_event(regions[1], EventKind::PointerDown, move |ui, _| {
			if let Ok(mut st) = rc.try_borrow_mut()
				&& let Some(excerpt) = &mut st.excerpt
			{
				excerpt.pressed = Some(ui.now);
			}
		});
	}

	/// Has a view of [`View::mount_excerpt`] draw node `id`, which `asker` asks.
	pub fn set_excerpt(&mut self, id: &str, asker: &Asker) {
		let mut st = self.st.borrow_mut();
		let Some(excerpt) = &mut st.excerpt else {
			return;
		};
		if excerpt.id == id && *excerpt.asker == *asker {
			return;
		}
		id.clone_into(&mut excerpt.id);
		if *excerpt.asker != *asker {
			excerpt.asker = Rc::new(asker.clone());
		}
		excerpt.moved = true;
		st.dirty = true;
	}
}

/// Draws the view's node, as its chat's dock would; whether the DOM changed.
pub(super) fn draw(cx: &mut Cx<'_>) -> bool {
	let before = cx.ui.generation();
	let force = cx.st.look.force;
	let doc = cx.doc();
	let Some(excerpt) = &mut cx.st.excerpt else {
		return false;
	};
	let id = excerpt.id.clone();
	let node = doc.get(&id);
	let subtree = node.map(|node| doc.subtree_epoch(node));
	let drawn = cx.st.nodes.get(&id).and_then(|m| m.subtree);
	if !force && !excerpt.moved && subtree == drawn {
		return false;
	}
	excerpt.moved = false;
	excerpt.submit = node.and_then(|node| button(doc, node, |p, _| p.str("tone") == Some("accent")));
	excerpt.hides = node.is_some_and(|node| button(doc, node, |_, act| act == "hide").is_some());
	let mut kids = std::mem::take(&mut excerpt.drawn);
	let col = column(cx);
	let own = node.is_some_and(|node| Props(node.props()).str("role") == Some(DIALOG));
	let slot = if own { col } else { frame(cx, col) };
	kids.retain(|kid| {
		let stays = *kid == id && node.is_some();
		if !stays {
			release(cx.ui, cx.st, doc, kid, "");
		}
		stays
	});
	cx.place_children_into(slot, node.map(|_| id.as_str()).as_slice(), &mut kids);
	let shows = !kids.is_empty();
	if let Some(excerpt) = &mut cx.st.excerpt {
		excerpt.drawn = kids;
		if own && let Some(frame) = excerpt.frame.take() {
			cx.ui.remove(frame);
		}
	}
	let sheet = if own {
		cx.st.nodes.get(&id).map(|m| m.el)
	} else {
		Some(slot)
	};
	if let Some(sheet) = sheet.filter(|_| shows) {
		head(cx, sheet);
	}
	if let Some(field) = cx
		.st
		.excerpt
		.as_mut()
		.and_then(|excerpt| excerpt.focus.take())
	{
		cx.ui.focus(field);
	}
	cx.ui.generation() != before
}

/// The part's column, made once: `div.sf.sf-col`, as a program's that has no
/// role.
fn column(cx: &mut Cx<'_>) -> NodeId {
	if let Some(col) = cx.st.excerpt.as_ref().and_then(|excerpt| excerpt.col) {
		return col;
	}
	let col = cx.ui.create(Tag::Div);
	for class in ["sf", "sf-col", "gap-none"] {
		cx.ui.add_class(col, class);
	}
	cx.ui.append(cx.st.regions[1], col);
	if let Some(excerpt) = &mut cx.st.excerpt {
		excerpt.col = Some(col);
	}
	col
}

/// The box a node drawn without a dialog of its own stands in, in `col`: a
/// tool that asks in its place in a transcript.
fn frame(cx: &mut Cx<'_>, col: NodeId) -> NodeId {
	if let Some(frame) = cx.st.excerpt.as_ref().and_then(|excerpt| excerpt.frame) {
		return frame;
	}
	let frame = cx.ui.create(Tag::Div);
	for class in ["sf", "sf-col", "sf-deco", "sf-excerpt-frame"] {
		cx.ui.add_class(frame, class);
	}
	cx.ui.set_attr(frame, "data-role", DIALOG);
	cx.ui.append(col, frame);
	if let Some(excerpt) = &mut cx.st.excerpt {
		excerpt.frame = Some(frame);
	}
	frame
}

/// Keeps who asks at the top of `sheet`.
fn head(cx: &mut Cx<'_>, sheet: NodeId) {
	let Some(excerpt) = &cx.st.excerpt else {
		return;
	};
	let (asker, hides) = (Rc::clone(&excerpt.asker), excerpt.hides);
	let head = excerpt.head.filter(|&head| cx.ui.contains(head));
	let head = head.unwrap_or_else(|| {
		let el = ui!(retain cx.ui, sheet => <div class="sf-deco sf-excerpt-head"/>);
		cx.on(el, EventKind::Click, move |st, ui, ev| {
			let pressed = ui
				.inclusive_ancestors(ev.target)
				.take_while(|&a| a != el)
				.find_map(|a| ExcerptAct::of(&ui.attr(a, "data-act")?.text()?));
			if let Some(act) = pressed {
				ev.stop();
				st.out.push(Output::Excerpt(act));
			}
		});
		// The keys stay with the chat it stands in.
		cx.on(el, EventKind::PointerDown, |_, _, ev| ev.keep_focus());
		el
	});
	if let Some(excerpt) = &mut cx.st.excerpt {
		excerpt.head = Some(head);
	}
	lead(cx.ui, sheet, &[head]);
	let key = (Rc::clone(&asker), hides, stencil_i18n::revision());
	cx.ui.memo::<Excerpt, _>(head, key, |ui, head| {
		let from = match &asker.machine {
			Some(machine) => format!("{} · {machine}", asker.agent),
			None => asker.agent.clone(),
		};
		let others = asker.others;
		ui!(patch ui, head =>
			<div>
				<span class="sf-excerpt-mark" aria-hidden="true"><Icon props={asker.icon}/></span>
				<span class="sf-excerpt-name">{asker.name.as_str()}</span>
				<span class="sf-excerpt-from">{from.as_str()}</span>
				if others > 0 {
					<button class="sf-excerpt-next" data-act={ExcerptAct::Next.name()}>
						{tr!("excerpt.others", count = others)}
					</button>
				}
				<span class="sf-excerpt-gap"/>
				if asker.open {
					<button class="sf-excerpt-act" data-act={ExcerptAct::Open.name()}
						title={tr!("tray.delegate_open")} aria-label={tr!("tray.delegate_open")}>
						<i:open/>
					</button>
				}
				if !hides {
					<button class="sf-excerpt-act" data-act={ExcerptAct::Later.name()}
						title={tr!("excerpt.later")} aria-label={tr!("excerpt.later")}>
						<i:chev/>
					</button>
				}
			</div>
		);
	});
}

/// The button of `node`'s sheet that `is` one by its props and its click's
/// action, with that action.
fn button(
	doc: &Document,
	node: &Node,
	is: impl Fn(Props<'_>, &str) -> bool,
) -> Option<(String, String)> {
	let mut stack = vec![node];
	while let Some(node) = stack.pop() {
		let p = Props(node.props());
		if p.str("role") == Some("omp.btn")
			&& let Some(act) = p
				.obj("actions")
				.and_then(|acts| acts.get("click")?.as_str())
			&& is(p, act)
		{
			return Some((node.id().to_owned(), act.to_owned()));
		}
		stack.extend(doc.children(node));
	}
	None
}

/// A text field of a part as drawn.
#[derive(Default)]
struct Field {
	/// The element typed in.
	el:   Option<NodeId>,
	/// The text its program holds once it heard all that was typed.
	sent: String,
	/// Every text sent that the program does not show yet, oldest first.
	due:  Vec<String>,
}

/// Draws text field `node` of a part as a field of the document's own. What
/// is typed goes to the program as `edit` events; Enter presses the sheet's
/// main button, and Escape gives the keys back to the chat.
pub fn field(cx: &mut Cx<'_>, node: &Node, m: &mut Mounted, pass: Pass) {
	let multi = node.kind() == Kind::Editor;
	let p = Props(node.props());
	let text = p.str("text").unwrap_or_default();
	if pass.first {
		let tag = if multi { Tag::Textarea } else { Tag::Input };
		let el = cx.ui.create(tag);
		cx.ui.add_class(el, "sf-excerpt-text");
		cx.ui.append(m.el, el);
		m.state::<Field>().el = Some(el);
		wire(cx, el, node.id());
	}
	let focused = cx.doc().focus() == Some(node.id());
	let Some(el) = m.state::<Field>().el else {
		return;
	};
	let ui = &mut *cx.ui;
	let hint = p.str("placeholder").unwrap_or_default();
	ui.set_attr(el, "placeholder", hint.to_owned());
	ui.set_attr(el, "aria-label", p.str("aria").unwrap_or(hint).to_owned());
	if !multi {
		ui.set_attr(el, "type", if p.flag("secret") { "password" } else { "text" });
	}
	for (attr, on) in [("readonly", p.flag("readonly")), ("disabled", p.flag("disabled"))] {
		if on {
			ui.set_attr(el, attr, true);
		} else {
			ui.remove_attr(el, attr);
		}
	}
	ui.toggle_class(m.el, "mono", p.flag("mono"));
	match p.str("variant") {
		Some(variant) => ui.set_attr(m.el, "data-variant", variant.to_owned()),
		None => ui.remove_attr(m.el, "data-variant"),
	}
	let state = m.state::<Field>();
	if let Some(at) = state.due.iter().position(|due| due == text) {
		// What was typed, come back.
		state.due.drain(..=at);
	} else if pass.first || text != state.sent {
		state.due.clear();
		text.clone_into(&mut state.sent);
		ui.set_input_value(el, text);
	}
	let now = cx.ui.now;
	if let Some(excerpt) = &mut cx.st.excerpt
		&& focused
		&& excerpt
			.pressed
			.take_if(|at| now - *at < PRESSED_MS)
			.is_some()
	{
		excerpt.focus = Some(el);
	}
}

fn wire(cx: &mut Cx<'_>, el: NodeId, id: &str) {
	let node = id.to_owned();
	cx.on(el, EventKind::Input, move |st, ui, ev| {
		ev.stop();
		let with = ui.input_value(el).to_owned();
		let Some(m) = st.nodes.get_mut(&node) else {
			return;
		};
		let state = m.state::<Field>();
		if with == state.sent {
			return;
		}
		let len = |text: &str| text.encode_utf16().count();
		let old = len(&state.sent);
		state.sent.clone_from(&with);
		state.due.push(with.clone());
		st.event(json!({
			"ev": "edit", "id": node, "from": 0, "to": old, "text": with, "cursor": len(&with),
			"len": old,
		}));
	});
	cx.on(el, EventKind::KeyDown, move |st, _, ev| {
		let Some(press) = ev.key_press() else {
			return;
		};
		if press.mods.primary || press.mods.secondary || press.mods.alt || press.mods.shift {
			return;
		}
		match press.key {
			Key::Enter => {
				if let Some((button, act)) = st
					.excerpt
					.as_ref()
					.and_then(|excerpt| excerpt.submit.clone())
				{
					queue_act(st, &button, None, &act, Modifiers::default());
				}
			},
			Key::Escape => st.out.push(Output::Compose),
			_ => return,
		}
		ev.prevent();
		ev.stop();
	});
}
