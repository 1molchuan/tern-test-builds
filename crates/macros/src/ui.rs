//! `ui!` lowering: turns the markup grammar into calls on the retained `Ui`
//! tree of the UI crate whose path leads the input (`stencil_ui::ui!` passes
//! `$crate`).
//!
//! Elements become `create` + `append` followed by attribute calls in source
//! order, components become `Component::mount` with builder setters, and the
//! whole expansion evaluates to a local generic `__Refs` struct holding `root`
//! and every `ref=name`.

use proc_macro2::{Ident, Spacing, Span, TokenStream as TokenStream2, TokenTree};
use quote::{format_ident, quote};
use stencil_input::EventKind;
use syn::{
	Expr, LitStr, Token,
	parse::{ParseStream, Parser as _},
};

use crate::markup::{Attr, AttrValue, Child, Control, Element, NameKind, Parser};

/// Expands a `ui!` invocation, `krate; ui_expr, parent_expr => <root/>`
/// (mounts now) or `krate; <root/>` (a deferred `krate::Fragment`), where
/// `krate` is the UI crate's path that every emitted item is named through.
pub fn expand(input: TokenStream2) -> syn::Result<TokenStream2> {
	let mut tokens: Vec<TokenTree> = input.into_iter().collect();
	let Some(semi) = tokens.iter().position(|token| is_punct(token, ';')) else {
		return Err(syn::Error::new(
			Span::call_site(),
			"expected the UI crate's path and `;` first; call `ui!` through `stencil_ui::ui!`",
		));
	};
	let krate = tokens.drain(..=semi).take(semi).collect::<TokenStream2>();
	let ui = Ident::new("__ui", Span::mixed_site());
	let parent = Ident::new("__parent", Span::mixed_site());
	if let Some((ui_expr, parent_expr, markup)) = split_context(&tokens)? {
		let body = lower(markup, &krate, &ui, &parent)?;
		// `parent_expr` first: it may read the `Ui` that `ui_expr` borrows.
		return Ok(quote!({
			let #parent: #krate::NodeId = #parent_expr;
			let #ui = &mut *(#ui_expr);
			#body
		}));
	}
	let body = lower(tokens.into_iter().collect(), &krate, &ui, &parent)?;
	Ok(quote!(#krate::Fragment::new(move |#ui, #parent| { #body })))
}

fn is_punct(token: &TokenTree, ch: char) -> bool {
	matches!(token, TokenTree::Punct(punct) if punct.as_char() == ch)
}

/// Splits `ui_expr, parent_expr => markup` when a top-level `=>` precedes the
/// first `<`; `None` means the deferred form.
fn split_context(tokens: &[TokenTree]) -> syn::Result<Option<(Expr, Expr, TokenStream2)>> {
	let markup_start = tokens
		.iter()
		.position(|token| is_punct(token, '<'))
		.unwrap_or(tokens.len());
	let Some(arrow) = (0..markup_start).find(|&at| {
		matches!(&tokens[at], TokenTree::Punct(punct) if punct.as_char() == '=' && punct.spacing() == Spacing::Joint)
			&& tokens.get(at + 1).is_some_and(|token| is_punct(token, '>'))
	}) else {
		return Ok(None);
	};
	let head = tokens[..arrow].iter().cloned().collect::<TokenStream2>();
	let context = |input: ParseStream<'_>| -> syn::Result<(Expr, Expr)> {
		let ui = input.parse()?;
		input.parse::<Token![,]>()?;
		let parent = input.parse()?;
		Ok((ui, parent))
	};
	let (ui, parent) = context.parse2(head).map_err(|error| {
		let span = if arrow == 0 {
			tokens[arrow].span()
		} else {
			error.span()
		};
		syn::Error::new(
			span,
			format!("expected `ui_expr, parent_expr =>` before the markup: {error}"),
		)
	})?;
	Ok(Some((ui, parent, tokens[arrow + 2..].iter().cloned().collect())))
}

/// Parses the single root element and lowers it into the statements and tail
/// expression of the expansion's body.
fn lower(
	markup: TokenStream2,
	krate: &TokenStream2,
	ui: &Ident,
	parent: &Ident,
) -> syn::Result<TokenStream2> {
	let mut parser = Parser::new(markup);
	let root = parser.element()?;
	if let Some(token) = parser.peek() {
		return Err(syn::Error::new(token.span(), "expected a single root element"));
	}
	let mut lowering =
		Lowering { krate: krate.clone(), ui: ui.clone(), next: 0, refs: Vec::new() };
	let mut tree = TokenStream2::new();
	let root_node = lowering.element(&root, parent, Scope::Top, &mut tree)?;
	Ok(lowering.finish(tree, root_node))
}

/// Control-flow context of a node, which decides the shape of its ref field.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
	/// Mounted exactly once: the ref is the value itself.
	Top,
	/// Under `if`/`match`: the ref is an `Option<_>`.
	Branch,
	/// Under `for`: the ref is a `Vec<_>`.
	Loop,
}

impl Scope {
	/// Scope of an `if`/`match` body nested in `self`.
	const fn branch(self) -> Self {
		match self {
			Self::Loop => Self::Loop,
			Self::Top | Self::Branch => Self::Branch,
		}
	}
}

/// One field of the refs struct.
struct RefField {
	/// Field name with the user's span.
	name:  Ident,
	scope: Scope,
	/// Local holding the value: the node/handle binding for [`Scope::Top`],
	/// else the `Vec`/`Option` accumulator.
	local: Ident,
}

/// Attribute routing shared by elements and component roots.
enum Role<'a> {
	/// `ref=name`.
	Ref,
	/// Applied to the node (component: `Handle::root`).
	Node(NodeAttr<'a>),
	/// Element: `set_attr`; component: builder setter.
	Other,
}

/// Attributes applied to a node for both elements and components.
enum NodeAttr<'a> {
	Class,
	Style,
	Toggle(&'a str),
	On(Ident),
	/// DOM attributes that always belong to the root node (`id`, `role`,
	/// `data-*`, `aria-*`), even on component tags.
	Attr,
}

fn role(attr: &Attr) -> syn::Result<Role<'_>> {
	Ok(match (attr.ns.as_deref(), attr.name.as_str()) {
		(None, "ref") => Role::Ref,
		(None, "class") => Role::Node(NodeAttr::Class),
		(None, "style") => Role::Node(NodeAttr::Style),
		(None, name)
			if name == "id"
				|| name == "role"
				|| name.starts_with("data-")
				|| name.starts_with("aria-") =>
		{
			Role::Node(NodeAttr::Attr)
		},
		(Some("class"), class) => Role::Node(NodeAttr::Toggle(class)),
		(Some("on"), event) => Role::Node(NodeAttr::On(event_kind(event, attr.name_span)?)),
		(None, _) => Role::Other,
		(Some(ns), _) => {
			return Err(syn::Error::new(
				attr.span,
				format!("unknown attribute namespace `{ns}:`; expected `on:` or `class:`"),
			));
		},
	})
}

/// `on:<name>` → the `EventKind` variant (its `Debug` name) whose DOM name is
/// `name`.
fn event_kind(name: &str, span: Span) -> syn::Result<Ident> {
	EventKind::ALL
		.iter()
		.find(|kind| kind.dom_name() == name)
		.map(|kind| Ident::new(&format!("{kind:?}"), span))
		.ok_or_else(|| {
			let known = EventKind::ALL
				.iter()
				.map(|kind| kind.dom_name())
				.collect::<Vec<_>>()
				.join(", ");
			syn::Error::new(span, format!("unknown event `on:{name}`; expected one of: {known}"))
		})
}

/// `name` as an identifier at `span`, or `None` for keywords and non-idents.
fn rust_ident(name: &str, span: Span) -> Option<Ident> {
	let mut ident = syn::parse_str::<Ident>(name).ok()?;
	ident.set_span(span);
	Some(ident)
}

/// Converts a kebab-case markup name into the matching CamelCase variant.
fn camel(name: &str, span: Span) -> syn::Result<Ident> {
	let mut variant = String::with_capacity(name.len());
	for part in name.split('-') {
		let mut chars = part.chars();
		let Some(first) = chars.next() else {
			return Err(syn::Error::new(span, "empty name segment"));
		};
		variant.extend(first.to_uppercase());
		variant.push_str(chars.as_str());
	}
	rust_ident(&variant, span)
		.ok_or_else(|| syn::Error::new(span, format!("`{name}` does not map to a Rust identifier")))
}

/// Builder setter for a component attribute: kebab → `snake_case`, keywords
/// as raw identifiers.
fn setter_ident(attr: &Attr) -> syn::Result<Ident> {
	let name = attr.name.replace('-', "_");
	if let Some(ident) = rust_ident(&name, attr.span) {
		return Ok(ident);
	}
	if matches!(name.as_str(), "self" | "Self" | "super" | "crate" | "_") || name.starts_with("r#") {
		return Err(syn::Error::new(
			attr.span,
			format!("`{}` cannot be a component setter", attr.name),
		));
	}
	Ok(Ident::new_raw(&name, attr.span))
}

/// Value tokens for `set_attr` and setters: flag → `true`, string / bare →
/// string literal, `{expr}` → `expr`.
fn attr_value(attr: &Attr) -> TokenStream2 {
	match &attr.value {
		AttrValue::Flag => quote!(true),
		AttrValue::String(literal) | AttrValue::Bare(literal) => quote!(#literal),
		AttrValue::Expr(expr) => quote!(#expr),
	}
}

/// Lowers `class`, `class:*`, `style`, and `on:*` onto `node`.
fn node_attr(
	krate: &TokenStream2,
	ui: &Ident,
	node: &Ident,
	attr: &Attr,
	kind: &NodeAttr<'_>,
) -> syn::Result<TokenStream2> {
	match (kind, &attr.value) {
		(NodeAttr::Class, AttrValue::String(literal) | AttrValue::Bare(literal)) => Ok(literal
			.value()
			.split_whitespace()
			.map(|class| {
				let class = LitStr::new(class, literal.span());
				quote!(#ui.add_class(#node, #class);)
			})
			.collect()),
		(NodeAttr::Class, AttrValue::Expr(expr)) => Ok(quote!(#ui.add_class(#node, #expr);)),
		(NodeAttr::Style, AttrValue::String(literal) | AttrValue::Bare(literal)) => {
			Ok(quote!(#ui.set_style(#node, #literal);))
		},
		(NodeAttr::Style, AttrValue::Expr(expr)) => Ok(quote!(#ui.set_style(#node, #expr);)),
		(NodeAttr::Class | NodeAttr::Style, AttrValue::Flag) => {
			Err(syn::Error::new(attr.span, format!("`{}` needs a value", attr.name)))
		},
		(NodeAttr::Toggle(class), AttrValue::Flag) => {
			let class = LitStr::new(class, attr.name_span);
			Ok(quote!(#ui.toggle_class(#node, #class, true);))
		},
		(NodeAttr::Toggle(class), AttrValue::Expr(expr)) => {
			let class = LitStr::new(class, attr.name_span);
			Ok(quote!(#ui.toggle_class(#node, #class, #expr);))
		},
		(NodeAttr::Toggle(class), AttrValue::String(_) | AttrValue::Bare(_)) => {
			Err(syn::Error::new(attr.span, format!("`class:{class}` takes a `{{bool}}` expression")))
		},
		(NodeAttr::On(kind), AttrValue::Expr(handler)) => {
			Ok(quote!(#ui.on(#node, #krate::EventKind::#kind, #handler);))
		},
		(NodeAttr::On(_), _) => Err(syn::Error::new(
			attr.span,
			format!("`on:{0}` takes a handler, like `on:{0}={{|app, ev| …}}`", attr.name),
		)),
		(NodeAttr::Attr, value) => {
			let name = LitStr::new(&attr.name, attr.name_span);
			let value = match value {
				AttrValue::Flag => quote!(true),
				AttrValue::String(literal) | AttrValue::Bare(literal) => quote!(#literal),
				AttrValue::Expr(expr) => quote!(#expr),
			};
			Ok(quote!(#ui.set_attr(#node, #name, #value);))
		},
	}
}

/// Lowering state for one markup tree.
struct Lowering {
	/// Path of the UI crate (`$crate` of `stencil_ui::ui!`).
	krate: TokenStream2,
	/// The `&mut Ui<A>` binding.
	ui:    Ident,
	/// Next element index (pre-order); names `__n{i}` / `__h{i}` / `__s{i}`.
	next:  usize,
	refs:  Vec<RefField>,
}

impl Lowering {
	/// Wraps the lowered tree with the refs struct, the accumulator locals,
	/// and the refs value.
	fn finish(self, tree: TokenStream2, root_node: TokenStream2) -> TokenStream2 {
		let krate = &self.krate;
		let refs = Ident::new("__Refs", Span::mixed_site());
		let root = Ident::new("root", Span::call_site());
		let names = self
			.refs
			.iter()
			.map(|field| &field.name)
			.collect::<Vec<_>>();
		let locals = self
			.refs
			.iter()
			.map(|field| &field.local)
			.collect::<Vec<_>>();
		let params = (0..self.refs.len())
			.map(|index| format_ident!("T{}", index, span = Span::mixed_site()))
			.collect::<Vec<_>>();
		let generics = if params.is_empty() {
			TokenStream2::new()
		} else {
			quote!(<#(#params),*>)
		};
		let accumulators = self
			.refs
			.iter()
			.map(|field| {
				let local = &field.local;
				match field.scope {
					Scope::Top => TokenStream2::new(),
					Scope::Loop => quote!(let mut #local = ::std::vec::Vec::new();),
					Scope::Branch => quote!(let mut #local = ::core::option::Option::None;),
				}
			})
			.collect::<Vec<_>>();
		quote! {
			#[allow(dead_code, reason = "callers read only the refs they need")]
			struct #refs #generics { pub #root: #krate::NodeId #(, pub #names: #params)* }
			#(#accumulators)*
			#tree
			#refs { #root: #root_node #(, #names: #locals)* }
		}
	}

	/// Registers `ref=name` on a node whose value is bound to `value`.
	fn declare_ref(
		&mut self,
		attr: &Attr,
		scope: Scope,
		value: &Ident,
		seen: bool,
	) -> syn::Result<usize> {
		if seen {
			return Err(syn::Error::new(attr.span, "an element takes at most one `ref`"));
		}
		let name = match &attr.value {
			AttrValue::Bare(literal) => rust_ident(&literal.value(), literal.span()),
			_ => None,
		}
		.ok_or_else(|| syn::Error::new(attr.span, "`ref` takes a field name, like `ref=title`"))?;
		if name == "root" {
			return Err(syn::Error::new(
				name.span(),
				"`root` is reserved: the refs value always has a `root` field",
			));
		}
		if self.refs.iter().any(|field| field.name == name) {
			return Err(syn::Error::new(
				name.span(),
				format!("duplicate ref `{name}`; each ref name appears once per markup"),
			));
		}
		let local = match scope {
			Scope::Top => value.clone(),
			Scope::Branch | Scope::Loop => {
				format_ident!("__ref_{}", name, span = Span::mixed_site())
			},
		};
		self.refs.push(RefField { name, scope, local });
		Ok(self.refs.len() - 1)
	}

	/// Stores `value` into its ref accumulator, after the node's children
	/// mounted.
	fn bind_ref(&self, reference: Option<usize>, value: &Ident, out: &mut TokenStream2) {
		let Some(index) = reference else {
			return;
		};
		let field = &self.refs[index];
		let local = &field.local;
		match field.scope {
			Scope::Top => {},
			Scope::Loop => out.extend(quote!(#local.push(#value);)),
			Scope::Branch => out.extend(quote!(#local = ::core::option::Option::Some(#value);)),
		}
	}

	/// Lowers one element under `parent`; returns its root `NodeId`
	/// expression.
	fn element(
		&mut self,
		element: &Element,
		parent: &Ident,
		scope: Scope,
		out: &mut TokenStream2,
	) -> syn::Result<TokenStream2> {
		let index = self.next;
		self.next += 1;
		match &element.name.kind {
			NameKind::Tag => self.tag_element(element, index, parent, scope, out),
			NameKind::Component(path) => {
				// `Path::default()` (not `<Path as Default>`) so generic
				// components such as `Segmented<A>` infer their parameters.
				let constructed = quote!(#path::default());
				self.component(element, constructed, index, parent, scope, out)
			},
			NameKind::Icon(icon) => {
				let variant = camel(icon, element.name.span)?;
				let constructed = quote!(Icon::#variant);
				self.component(element, constructed, index, parent, scope, out)
			},
		}
	}

	fn tag_element(
		&mut self,
		element: &Element,
		index: usize,
		parent: &Ident,
		scope: Scope,
		out: &mut TokenStream2,
	) -> syn::Result<TokenStream2> {
		let krate = self.krate.clone();
		let ui = self.ui.clone();
		let node = format_ident!("__n{}", index, span = Span::mixed_site());
		let mut name = element.name.text.split('-');
		let mut spelling = name.next().unwrap_or_default().to_owned();
		for part in name {
			let mut chars = part.chars();
			if let Some(first) = chars.next() {
				spelling.extend(first.to_uppercase());
				spelling.push_str(chars.as_str());
			}
		}
		let tag = LitStr::new(&spelling, element.name.span);
		out.extend(quote! {
			let #node = #ui.create(const {
				match #krate::Tag::from_name(#tag) {
					::core::option::Option::Some(tag) => tag,
					::core::option::Option::None => panic!(concat!("unknown UI tag: ", #tag)),
				}
			});
			#ui.append(#parent, #node);
		});
		let mut reference = None;
		for attr in &element.attrs {
			match role(attr)? {
				Role::Ref => {
					reference = Some(self.declare_ref(attr, scope, &node, reference.is_some())?);
				},
				Role::Node(kind) => out.extend(node_attr(&krate, &ui, &node, attr, &kind)?),
				Role::Other => {
					let name = LitStr::new(&attr.name, attr.span);
					let value = attr_value(attr);
					out.extend(quote!(#ui.set_attr(#node, #name, #value);));
				},
			}
		}
		self.children(&element.children, &node, scope, out)?;
		self.bind_ref(reference, &node, out);
		Ok(quote!(#node))
	}

	fn component(
		&mut self,
		element: &Element,
		constructed: TokenStream2,
		index: usize,
		parent: &Ident,
		scope: Scope,
		out: &mut TokenStream2,
	) -> syn::Result<TokenStream2> {
		let krate = self.krate.clone();
		let ui = self.ui.clone();
		let handle = format_ident!("__h{}", index, span = Span::mixed_site());
		let mut setters = TokenStream2::new();
		let mut root_attrs = Vec::new();
		let mut reference = None;
		for attr in &element.attrs {
			match role(attr)? {
				Role::Ref => {
					reference = Some(self.declare_ref(attr, scope, &handle, reference.is_some())?);
				},
				Role::Node(kind) => root_attrs.push((attr, kind)),
				Role::Other => {
					let setter = setter_ident(attr)?;
					let value = attr_value(attr);
					setters.extend(quote!(.#setter(#value)));
				},
			}
		}
		let mount = quote!(#krate::Component::mount(#constructed #setters, &mut *#ui, #parent));
		// Index 0 is the markup root, whose handle feeds the `root` field.
		let is_root = index == 0;
		if !is_root && reference.is_none() && root_attrs.is_empty() && element.children.is_empty() {
			out.extend(quote!(let _ = #mount;));
			return Ok(TokenStream2::new());
		}
		out.extend(quote!(let #handle = #mount;));
		if !root_attrs.is_empty() {
			let node = format_ident!("__n{}", index, span = Span::mixed_site());
			out.extend(quote!(let #node = #krate::Handle::root(&#handle);));
			for (attr, kind) in &root_attrs {
				out.extend(node_attr(&krate, &ui, &node, attr, kind)?);
			}
		}
		if !element.children.is_empty() {
			let slot = format_ident!("__s{}", index, span = Span::mixed_site());
			out.extend(quote!(let #slot = #krate::Handle::slot(&#handle);));
			self.children(&element.children, &slot, scope, out)?;
		}
		self.bind_ref(reference, &handle, out);
		Ok(quote!(#krate::Handle::root(&#handle)))
	}

	fn children(
		&mut self,
		children: &[Child],
		parent: &Ident,
		scope: Scope,
		out: &mut TokenStream2,
	) -> syn::Result<()> {
		let krate = self.krate.clone();
		let ui = self.ui.clone();
		for child in children {
			match child {
				Child::Element(element) => {
					self.element(element, parent, scope, out)?;
				},
				Child::String(text) => out.extend(quote!(#ui.append_text(#parent, #text);)),
				Child::Expr(expr) => out.extend(quote!(
					#krate::IntoChild::mount_child(#expr, &mut *#ui, #parent);
				)),
				Child::Control(control) => self.control(control, parent, scope, out)?,
			}
		}
		Ok(())
	}

	/// Lowers `children` into a fresh statement list.
	fn block(
		&mut self,
		children: &[Child],
		parent: &Ident,
		scope: Scope,
	) -> syn::Result<TokenStream2> {
		let mut out = TokenStream2::new();
		self.children(children, parent, scope, &mut out)?;
		Ok(out)
	}

	fn control(
		&mut self,
		control: &Control,
		parent: &Ident,
		scope: Scope,
		out: &mut TokenStream2,
	) -> syn::Result<()> {
		match control {
			Control::For(control) => {
				let head = &control.head;
				let body = self.block(&control.body, parent, Scope::Loop)?;
				out.extend(quote!(#head { #body }));
			},
			Control::If(control) => {
				let scope = scope.branch();
				for (index, branch) in control.branches.iter().enumerate() {
					let head = &branch.head;
					let body = self.block(&branch.body, parent, scope)?;
					if index == 0 {
						out.extend(quote!(#head { #body }));
					} else {
						out.extend(quote!(else #head { #body }));
					}
				}
				if let Some(children) = &control.else_body {
					let body = self.block(children, parent, scope)?;
					out.extend(quote!(else { #body }));
				}
			},
			Control::Match(control) => {
				let scope = scope.branch();
				let head = &control.head;
				let mut arms = TokenStream2::new();
				for arm in &control.arms {
					let prefix = &arm.prefix;
					let body = self.block(&arm.body, parent, scope)?;
					arms.extend(quote!(#prefix => { #body },));
				}
				out.extend(quote!(#head { #arms }));
			},
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use syn::parse2;

	use super::*;

	/// Expands `input` as `stencil_ui::ui!` does outside `stencil_ui`.
	fn expand(input: TokenStream2) -> syn::Result<TokenStream2> {
		super::expand(quote!(::stencil_ui; #input))
	}

	/// Expands `input`, checks it parses as an expression, and compares tokens.
	#[track_caller]
	fn assert_expands(input: TokenStream2, expected: TokenStream2) {
		let actual = expand(input).expect("markup should expand");
		parse2::<Expr>(actual.clone()).expect("expansion should be a Rust expression");
		assert_eq!(actual.to_string(), expected.to_string());
	}

	/// The tag lookup an element named `name` lowers to.
	fn tag(name: &str) -> TokenStream2 {
		quote! {
			const {
				match ::stencil_ui::Tag::from_name(#name) {
					::core::option::Option::Some(tag) => tag,
					::core::option::Option::None => panic!(concat!("unknown UI tag: ", #name)),
				}
			}
		}
	}

	#[track_caller]
	fn expand_error(input: TokenStream2) -> String {
		expand(input)
			.expect_err("markup should be rejected")
			.to_string()
	}

	#[test]
	fn lowers_element_classes_style_events_and_attrs() {
		let div = tag("div");
		assert_expands(
			quote! {
				ui, parent =>
				<div class="a  b" class:on={active} style="gap:4px" on:click={handler}
					aria-expanded={open} hidden title=hi data-n=3 w=50%/>
			},
			quote! {{
				let __parent: ::stencil_ui::NodeId = parent;
				let __ui = &mut *(ui);
				#[allow(dead_code, reason = "callers read only the refs they need")]
				struct __Refs { pub root: ::stencil_ui::NodeId }
				let __n0 = __ui.create(#div);
				__ui.append(__parent, __n0);
				__ui.add_class(__n0, "a");
				__ui.add_class(__n0, "b");
				__ui.toggle_class(__n0, "on", active);
				__ui.set_style(__n0, "gap:4px");
				__ui.on(__n0, ::stencil_ui::EventKind::Click, handler);
				__ui.set_attr(__n0, "aria-expanded", open);
				__ui.set_attr(__n0, "hidden", true);
				__ui.set_attr(__n0, "title", "hi");
				__ui.set_attr(__n0, "data-n", "3");
				__ui.set_attr(__n0, "w", "50%");
				__Refs { root: __n0 }
			}},
		);
	}

	#[test]
	fn evaluates_context_expressions_once_parent_first() {
		let h1 = tag("h1");
		assert_expands(quote!(&mut app.ui, app.stage => <h1>"Title"{sub}</h1>), quote! {{
			let __parent: ::stencil_ui::NodeId = app.stage;
			let __ui = &mut *(&mut app.ui);
			#[allow(dead_code, reason = "callers read only the refs they need")]
			struct __Refs { pub root: ::stencil_ui::NodeId }
			let __n0 = __ui.create(#h1);
			__ui.append(__parent, __n0);
			__ui.append_text(__n0, "Title");
			::stencil_ui::IntoChild::mount_child(sub, &mut *__ui, __n0);
			__Refs { root: __n0 }
		}});
	}

	#[test]
	fn lowers_component_setters_root_attrs_and_slot_children() {
		let span = tag("span");
		assert_expands(
			quote! {
				ui, parent =>
				<kit::NavRow label="Canvas" icon={Icon::Canvas} is-active class="row"
					on:click={go} type=submit>
					<span>"x"</span>
				</kit::NavRow>
			},
			quote! {{
				let __parent: ::stencil_ui::NodeId = parent;
				let __ui = &mut *(ui);
				#[allow(dead_code, reason = "callers read only the refs they need")]
				struct __Refs { pub root: ::stencil_ui::NodeId }
				let __h0 = ::stencil_ui::Component::mount(
					kit::NavRow::default()
						.label("Canvas")
						.icon(Icon::Canvas)
						.is_active(true)
						.r#type("submit"),
					&mut *__ui,
					__parent
				);
				let __n0 = ::stencil_ui::Handle::root(&__h0);
				__ui.add_class(__n0, "row");
				__ui.on(__n0, ::stencil_ui::EventKind::Click, go);
				let __s0 = ::stencil_ui::Handle::slot(&__h0);
				let __n1 = __ui.create(#span);
				__ui.append(__s0, __n1);
				__ui.append_text(__n1, "x");
				__Refs { root: ::stencil_ui::Handle::root(&__h0) }
			}},
		);
	}

	#[test]
	fn lowers_icons_as_in_scope_icon_components() {
		let (div, i) = (tag("div"), tag("i"));
		assert_expands(
			quote!(ui, parent => <div><i:chevron-right size=12/><i class="dot"/></div>),
			quote! {{
				let __parent: ::stencil_ui::NodeId = parent;
				let __ui = &mut *(ui);
				#[allow(dead_code, reason = "callers read only the refs they need")]
				struct __Refs { pub root: ::stencil_ui::NodeId }
				let __n0 = __ui.create(#div);
				__ui.append(__parent, __n0);
				let _ = ::stencil_ui::Component::mount(
					Icon::ChevronRight.size("12"),
					&mut *__ui,
					__n0
				);
				let __n2 = __ui.create(#i);
				__ui.append(__n0, __n2);
				__ui.add_class(__n2, "dot");
				__Refs { root: __n0 }
			}},
		);
		for input in [quote!(<i:log-in/>), quote!(<i:log-in></i:log-in>)] {
			let expanded = expand(input).expect("dashed icon shorthand should expand");
			assert!(expanded.to_string().contains("Icon :: LogIn"));
		}
	}

	#[test]
	fn refs_are_values_vecs_under_for_and_options_under_if() {
		let (ul, li) = (tag("ul"), tag("li"));
		assert_expands(
			quote! {
				ui, parent =>
				<ul ref=list>
					for item in items { <li ref=rows>{item}</li> }
					if open { <Badge ref=badge/> }
				</ul>
			},
			quote! {{
				let __parent: ::stencil_ui::NodeId = parent;
				let __ui = &mut *(ui);
				#[allow(dead_code, reason = "callers read only the refs they need")]
				struct __Refs<T0, T1, T2> {
					pub root: ::stencil_ui::NodeId,
					pub list: T0,
					pub rows: T1,
					pub badge: T2
				}
				let mut __ref_rows = ::std::vec::Vec::new();
				let mut __ref_badge = ::core::option::Option::None;
				let __n0 = __ui.create(#ul);
				__ui.append(__parent, __n0);
				for item in items {
					let __n1 = __ui.create(#li);
					__ui.append(__n0, __n1);
					::stencil_ui::IntoChild::mount_child(item, &mut *__ui, __n1);
					__ref_rows.push(__n1);
				}
				if open {
					let __h2 = ::stencil_ui::Component::mount(
						Badge::default(),
						&mut *__ui,
						__n0
					);
					__ref_badge = ::core::option::Option::Some(__h2);
				}
				__Refs { root: __n0, list: __n0, rows: __ref_rows, badge: __ref_badge }
			}},
		);
	}

	#[test]
	fn ref_under_if_inside_for_is_a_vec() {
		let expanded = expand(quote! {
			ui, parent => <ul>for item in items { if item.on { <li ref=hits/> } }</ul>
		})
		.expect("nested control flow should expand");
		let text = expanded.to_string();
		assert!(text.contains("let mut __ref_hits = :: std :: vec :: Vec :: new ()"));
		assert!(text.contains("__ref_hits . push (__n1)"));
	}

	#[test]
	fn deferred_form_builds_a_fragment() {
		let span = tag("span");
		assert_expands(quote!(<span class="badge">"4"</span>), quote! {
			::stencil_ui::Fragment::new(move |__ui, __parent| {
				#[allow(dead_code, reason = "callers read only the refs they need")]
				struct __Refs { pub root: ::stencil_ui::NodeId }
				let __n0 = __ui.create(#span);
				__ui.append(__parent, __n0);
				__ui.add_class(__n0, "badge");
				__ui.append_text(__n0, "4");
				__Refs { root: __n0 }
			})
		});
	}

	#[test]
	fn lowers_for_if_else_and_match_children() {
		let expanded = expand(quote! {
			ui, parent =>
			<section>
				for item in items {
					<p>{item}</p>
				}
				if ready {
					<p ref=state>"ready"</p>
				} else if let Some(t) = waiting {
					<p>{t}</p>
				} else {
					<p>"idle"</p>
				}
				match mode {
					Mode::One => <Row ref=row/>,
					Mode::Many(value) if value > 1 => {
						<p>{value}</p>
						<i:spin/>
					},
					_ => {},
				}
			</section>
		})
		.expect("control flow should expand");
		parse2::<Expr>(expanded).expect("expanded control flow should be a Rust expression");
	}

	#[test]
	fn points_out_mismatched_closer() {
		let error = expand_error(quote!(ui, parent => <div></span>));
		assert!(error.contains("mismatched closing tag: expected </div>, found </span>"));
	}

	#[test]
	fn accepts_every_event_kind_by_dom_name() {
		for kind in EventKind::ALL {
			let markup = format!("<div on:{}={{h}}/>", kind.dom_name());
			let markup = markup
				.parse::<TokenStream2>()
				.expect("markup should tokenize");
			let expanded = expand(markup).expect("every event kind should expand");
			let variant = format!(":: stencil_ui :: EventKind :: {kind:?} ,");
			assert!(expanded.to_string().contains(&variant), "{kind:?}");
		}
	}

	#[test]
	fn names_items_through_the_given_crate_path() {
		let expanded = super::expand(quote!(my::ui; <b on:click={h}/>)).expect("should expand");
		let text = expanded.to_string();
		assert!(text.starts_with("my :: ui :: Fragment :: new"));
		assert!(text.contains("my :: ui :: EventKind :: Click"));
		assert!(!text.contains("stencil_ui"));
		let error = super::expand(quote!(<b/>)).expect_err("a path is required");
		assert!(error.to_string().contains("expected the UI crate's path"));
	}

	#[test]
	fn rejects_unknown_event_names() {
		let error = expand_error(quote!(ui, parent => <div on:hover={h}/>));
		assert!(error.contains("unknown event `on:hover`"));
	}

	#[test]
	fn rejects_duplicate_refs() {
		for input in [
			quote!(ui, parent => <div ref=a><span ref=a/></div>),
			quote!(ui, parent => <div>if x { <span ref=a/> } else { <b ref=a/> }</div>),
		] {
			assert!(expand_error(input).contains("duplicate ref `a`"));
		}
		assert!(expand_error(quote!(<div ref=root/>)).contains("`root` is reserved"));
	}

	#[test]
	fn rejects_bare_text() {
		let error = expand_error(quote!(ui, parent => <p>hello</p>));
		assert!(error.contains("text content must be a string literal or {expr}"));
	}

	#[test]
	fn rejects_unknown_namespaces_and_valueless_handlers() {
		assert!(
			expand_error(quote!(<div foo:bar=1/>)).contains("unknown attribute namespace `foo:`")
		);
		assert!(expand_error(quote!(<div on:click/>)).contains("`on:click` takes a handler"));
		assert!(expand_error(quote!(<div class:on="yes"/>)).contains("takes a `{bool}` expression"));
	}

	#[test]
	fn rejects_multiple_roots_and_bad_context() {
		assert!(expand_error(quote!(<div/><div/>)).contains("expected a single root element"));
		assert!(expand_error(quote!(ui => <div/>)).contains("expected `ui_expr, parent_expr =>`"));
	}
}
