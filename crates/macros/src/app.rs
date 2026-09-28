//! `#[app(…)]` on an app's boot function: the `stencil_window::App` impl
//! and the binary's `main`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{
	Expr, ExprLit, GenericArgument, ItemFn, Lit, LitStr, Meta, Path, PathArguments, ReturnType,
	Token, Type, parse::Parser, punctuated::Punctuated, spanned::Spanned,
};

/// The attribute's `key = value` arguments.
#[derive(Default)]
struct Args {
	/// `name = "kraken"`.
	name:          Option<LitStr>,
	/// `world = World`.
	world:         Option<Path>,
	/// `window = options` (a `fn() -> WindowOptions`).
	window:        Option<Path>,
	/// `usage = "…"`.
	usage:         Option<Expr>,
	/// `value_flags = ["--repo"]`.
	value_flags:   Option<Expr>,
	/// `default_shots = ["graph", …]`.
	default_shots: Option<Expr>,
	/// `appearances = [false, true]`.
	appearances:   Option<Expr>,
	/// `timeout = 600` (seconds).
	timeout:       Option<Expr>,
	/// `goldens = "goldens"` (relative to the crate's manifest directory).
	goldens:       Option<LitStr>,
	/// `argv = rewrite` (a `fn(Vec<String>) -> Vec<String>`).
	argv:          Option<Path>,
	/// `companions = Card::companions` (a `fn(&mut App) -> Vec<Companion>`).
	companions:    Option<Path>,
	/// `state = Kraken::state` (a `fn(&mut App) -> serde_json::Value`).
	state:         Option<Path>,
	/// `single_instance = "so.stencil.kraken"`.
	single:        Option<LitStr>,
}

/// A path value (`key = some::path`).
fn path(expr: Expr) -> syn::Result<Path> {
	match expr {
		Expr::Path(p) => Ok(p.path),
		other => Err(syn::Error::new(other.span(), "expected a path")),
	}
}

/// A string literal value.
fn string(expr: Expr) -> syn::Result<LitStr> {
	match expr {
		Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) => Ok(s),
		other => Err(syn::Error::new(other.span(), "expected a string literal")),
	}
}

impl Args {
	/// Parses `key = value, …`.
	fn parse(attr: TokenStream) -> syn::Result<Self> {
		let mut args = Self::default();
		for meta in Punctuated::<Meta, Token![,]>::parse_terminated.parse2(attr)? {
			let Meta::NameValue(nv) = meta else {
				return Err(syn::Error::new(meta.span(), "expected `key = value`"));
			};
			let key = nv
				.path
				.get_ident()
				.map(ToString::to_string)
				.unwrap_or_default();
			let value = nv.value;
			match key.as_str() {
				"name" => args.name = Some(string(value)?),
				"world" => args.world = Some(path(value)?),
				"window" => args.window = Some(path(value)?),
				"usage" => args.usage = Some(value),
				"value_flags" => args.value_flags = Some(value),
				"default_shots" => args.default_shots = Some(value),
				"appearances" => args.appearances = Some(value),
				"timeout" => args.timeout = Some(value),
				"goldens" => args.goldens = Some(string(value)?),
				"argv" => args.argv = Some(path(value)?),
				"companions" => args.companions = Some(path(value)?),
				"state" => args.state = Some(path(value)?),
				"single_instance" => args.single = Some(string(value)?),
				_ => {
					return Err(syn::Error::new(
						nv.path.span(),
						"unknown key; expected name, world, window, usage, value_flags, default_shots, \
						 appearances, timeout, goldens, argv, companions, state or single_instance",
					));
				},
			}
		}
		Ok(args)
	}
}

/// `T` of a `-> Result<T, String>` boot function.
fn app_type(item: &ItemFn) -> syn::Result<Type> {
	let fail = || {
		syn::Error::new(item.sig.output.span(), "the boot function must return `Result<App, String>`")
	};
	let ReturnType::Type(_, ty) = &item.sig.output else {
		return Err(fail());
	};
	let Type::Path(tp) = &**ty else {
		return Err(fail());
	};
	let last = tp.path.segments.last().ok_or_else(fail)?;
	let PathArguments::AngleBracketed(generics) = &last.arguments else {
		return Err(fail());
	};
	match generics.args.first() {
		Some(GenericArgument::Type(app)) if last.ident == "Result" => Ok(app.clone()),
		_ => Err(fail()),
	}
}

/// Expands `#[app(attr)] item`.
pub fn expand(attr: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
	let args = Args::parse(attr)?;
	let item: ItemFn = syn::parse2(item)?;
	let app = app_type(&item)?;
	let boot = &item.sig.ident;
	let missing =
		|what: &str| syn::Error::new(item.sig.ident.span(), format!("#[app] needs `{what} = …`"));
	let name = args.name.ok_or_else(|| missing("name"))?;
	let world = args.world.ok_or_else(|| missing("world"))?;
	let window = args.window.ok_or_else(|| missing("window"))?;
	let rt = quote!(::stencil_window);
	let usage = args.usage.map(|v| quote!(const USAGE: &'static str = #v;));
	let value_flags = args
		.value_flags
		.map(|v| quote!(const VALUE_FLAGS: &'static [&'static str] = &#v;));
	let default_shots = args
		.default_shots
		.map(|v| quote!(const DEFAULT_SHOTS: &'static [&'static str] = &#v;));
	let appearances = args
		.appearances
		.map(|v| quote!(const APPEARANCES: &'static [bool] = &#v;));
	let timeout = args.timeout.map(
		|v| quote!(const TIMEOUT: ::std::time::Duration = ::std::time::Duration::from_secs(#v);),
	);
	let single = args.single.map(
		|id| quote!(const SINGLE_INSTANCE: ::std::option::Option<&'static str> = ::std::option::Option::Some(#id);),
	);
	let goldens = args.goldens.map(|dir| {
		quote! {
			fn goldens() -> ::std::option::Option<::std::path::PathBuf> {
				::std::option::Option::Some(
					::std::path::Path::new(::std::env!("CARGO_MANIFEST_DIR")).join(#dir),
				)
			}
		}
	});
	let argv = args.argv.map(|f| {
		quote! {
			fn argv(args: ::std::vec::Vec<::std::string::String>) -> ::std::vec::Vec<::std::string::String> {
				#f(args)
			}
		}
	});
	let companions = args.companions.map(|f| {
		quote! {
			fn companions(&mut self) -> ::std::vec::Vec<#rt::Companion> {
				#f(self)
			}
		}
	});
	let state = args.state.map(|f| {
		quote! {
			fn state(&mut self) -> #rt::Json {
				#f(self)
			}
		}
	});
	let vis = &item.vis;
	let main = format_ident!("main");
	Ok(quote! {
		#item

		impl #rt::App for #app {
			const NAME: &'static str = #name;
			#usage
			#value_flags
			#default_shots
			#appearances
			#timeout
			#single

			type World = #world;

			fn window() -> #rt::WindowOptions {
				#window()
			}

			fn boot(
				args: &[::std::string::String],
				mode: #rt::Mode,
			) -> ::std::result::Result<Self, ::std::string::String> {
				#boot(args, mode)
			}

			#goldens
			#argv
			#companions
			#state
		}

		/// The app binary's entry point: the runtime's command line
		/// (`stencil_window::cli`); the binary's `main.rs` imports it.
		#vis fn #main() -> ::std::process::ExitCode {
			#rt::cli::run::<#app>()
		}
	})
}
