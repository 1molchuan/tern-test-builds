//! Proc macros for the retained UI: `ui!` markup that mounts element trees and
//! binds refs.
//!
//! [`ui!`] lowers HTML-like markup into calls on `stencil_ui::Ui` (the
//! contract is `plan/ui-contract.md`):
//!
//! ```ignore
//! let r = ui!(ui, stage =>
//! 	<section ref=el class="sheet live" class:sub={parent.is_some()}
//! 	         on:click={move |app, ev| app.sheet_click(ev, id)}>
//! 		<div class="sh-top">
//! 			<i class="dot"/>
//! 			<span class="kind">{kind}</span>
//! 			if let Some(t) = title { <span ref=title class="title">{format!("· {t}")}</span> }
//! 			<span ref=time class="time">"0.0s"</span>
//! 		</div>
//! 		for tool in tools { <Tool ref=cards name={tool.name} arg={tool.arg}/> }
//! 		<i:chevron-right/>
//! 	</section>
//! );
//! // r.root == r.el: NodeId, r.title: Option<NodeId>, r.time: NodeId, r.cards: Vec<ToolHandle>
//!
//! // Deferred: a `Fragment<A, _>` mounted later, e.g. as a component's slot prop.
//! let badge = ui!(<span class="badge rv-count">"4"</span>);
//! ```
//!
//! - Lowercase tags are `stencil_ui::Tag` variants (`h1` → `Tag::H1`);
//!   uppercase (or path) tags are `stencil_ui::Component`s built with `Default`
//!   plus one setter per attribute (`is-open={x}` → `.is_open(x)`), whose
//!   markup children mount into `Handle::slot`; `<i:name/>` is the
//!   `stencil_icons::Icon::Name` component.
//! - `class`, `class:name={bool}`, `style`, and `on:event={handler}` apply to
//!   the node (a component's `Handle::root`); other element attributes become
//!   `set_attr` calls.
//! - Children are elements, `"text"`, `{expr}` (any `IntoChild`), and `for` /
//!   `if` / `match` control flow.
//! - `ref=name` exposes a node (or component handle) as a field of the returned
//!   refs value; refs under `for` are `Vec`s, refs under `if` / `match` are
//!   `Option`s, and `root` is always the root node.

use proc_macro::TokenStream;

mod markup;
mod ui;

/// Builds retained UI from markup.
///
/// `ui!(ui_expr, parent_expr => <root …/>)` mounts the tree under
/// `parent_expr` now and evaluates to the refs value; `ui!(<root …/>)`
/// evaluates to a deferred `stencil_ui::Fragment` holding the same mount.
#[proc_macro]
pub fn ui(input: TokenStream) -> TokenStream {
	match ui::expand(input.into()) {
		Ok(tokens) => tokens.into(),
		Err(error) => error.into_compile_error().into(),
	}
}
