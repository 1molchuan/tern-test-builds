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
	/// `name = "example"`.
	name:          Option<LitStr>,
	/// `world = World`.
	world:         Option<Path>,
	/// `window = options` (a `fn() -> WindowOptions`).
	window:        Option<Path>,
	/// `help = HELP` (a `stencil_window::Help`).
	help:          Option<Expr>,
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
	/// `state = Example::state` (a `fn(&mut App) -> serde_json::Value`).
	state:         Option<Path>,
	/// `gpu_choice = crate::gpu::choice` (a `fn() -> GpuChoice`).
	gpu_choice:    Option<Path>,
	/// `ctl_channel = crate::ctl::channel` (a `fn() -> Option<io::Result<Box<dyn
	/// Channel>>>`).
	ctl_channel:   Option<Path>,
	/// `id = "so.stencil.example"`.
	id:            Option<LitStr>,
	/// `display_name = "Example"`.
	display_name:  Option<LitStr>,
	/// `associations = crate::associations` (a `fn() -> Associations`).
	associations:  Option<Path>,
	/// `icon = "assets/icon/tern"` (relative to the crate's manifest
	/// directory).
	icon:          Option<LitStr>,
	/// `usage = [("NSMicrophoneUsageDescription", "…")]`.
	usage:         Option<Expr>,
	/// `agents = [DAEMON]` (`stencil_window::Agent` values).
	agents:        Option<Expr>,
	/// The bare `single_instance` flag.
	single:        bool,
}

/// Pixel sizes of the PNG renders an `icon` provides.
const ICON_PNG_SIZES: [u32; 8] = [16, 32, 48, 64, 128, 256, 512, 1024];

/// The files of `icon = "<dir>/<stem>"`, relative to the manifest directory:
/// `<dir>/<stem>.icns`, `<dir>/<stem>.ico` and `<dir>/png/<stem>-<px>.png`
/// for every [`ICON_PNG_SIZES`].
struct IconFiles {
	/// macOS icon family.
	icns: String,
	/// Windows icon.
	ico:  String,
	/// PNG renders by pixel size, ascending.
	png:  Vec<(u32, String)>,
}

impl IconFiles {
	/// The files of `prefix`; `None` when it names no file (empty, absolute
	/// or ending in `/`).
	fn new(prefix: &str) -> Option<Self> {
		let (dir, stem) = prefix.rsplit_once('/').unwrap_or(("", prefix));
		if stem.is_empty() || prefix.starts_with('/') {
			return None;
		}
		let png_dir = if dir.is_empty() {
			String::from("png")
		} else {
			format!("{dir}/png")
		};
		Some(Self {
			icns: format!("{prefix}.icns"),
			ico:  format!("{prefix}.ico"),
			png:  ICON_PNG_SIZES
				.iter()
				.map(|&px| (px, format!("{png_dir}/{stem}-{px}.png")))
				.collect(),
		})
	}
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
	/// Parses `key = value, …` and bare flags.
	fn parse(attr: TokenStream) -> syn::Result<Self> {
		let mut args = Self::default();
		for meta in Punctuated::<Meta, Token![,]>::parse_terminated.parse2(attr)? {
			let nv = match meta {
				Meta::Path(flag) if flag.is_ident("single_instance") => {
					args.single = true;
					continue;
				},
				Meta::NameValue(nv) if nv.path.is_ident("single_instance") => {
					return Err(syn::Error::new(
						nv.span(),
						"`single_instance` is a flag (the lock uses `id`): write `single_instance`",
					));
				},
				Meta::NameValue(nv) => nv,
				other => {
					return Err(syn::Error::new(
						other.span(),
						"expected `key = value` or the `single_instance` flag",
					));
				},
			};
			let key = nv.path.get_ident().map_or_default(ToString::to_string);
			let value = nv.value;
			match key.as_str() {
				"name" => args.name = Some(string(value)?),
				"world" => args.world = Some(path(value)?),
				"window" => args.window = Some(path(value)?),
				"help" => args.help = Some(value),
				"value_flags" => args.value_flags = Some(value),
				"default_shots" => args.default_shots = Some(value),
				"appearances" => args.appearances = Some(value),
				"timeout" => args.timeout = Some(value),
				"goldens" => args.goldens = Some(string(value)?),
				"argv" => args.argv = Some(path(value)?),
				"companions" => args.companions = Some(path(value)?),
				"state" => args.state = Some(path(value)?),
				"gpu_choice" => args.gpu_choice = Some(path(value)?),
				"ctl_channel" => args.ctl_channel = Some(path(value)?),
				"id" => args.id = Some(string(value)?),
				"display_name" => args.display_name = Some(string(value)?),
				"associations" => args.associations = Some(path(value)?),
				"usage" => args.usage = Some(value),
				"agents" => args.agents = Some(value),
				"icon" => {
					let icon = string(value)?;
					if IconFiles::new(&icon.value()).is_none() {
						return Err(syn::Error::new(
							icon.span(),
							"expected the icon files' path prefix relative to the crate \
							 (`assets/icon/tern`)",
						));
					}
					args.icon = Some(icon);
				},
				_ => {
					return Err(syn::Error::new(
						nv.path.span(),
						"unknown key; expected name, id, display_name, icon, world, window, help, \
						 value_flags, default_shots, appearances, timeout, goldens, argv, companions, \
						 state, gpu_choice, ctl_channel, associations, usage, agents or \
						 single_instance",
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
	let help = args.help.map(|v| quote!(const HELP: #rt::Help = #v;));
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
	let single = args.single.then(|| {
		quote!(
			const SINGLE_INSTANCE: bool = true;
		)
	});
	let id = args.id.map(
		|id| quote!(const ID: ::std::option::Option<&'static str> = ::std::option::Option::Some(#id);),
	);
	let display_name = args
		.display_name
		.map(|name| quote!(const DISPLAY_NAME: &'static str = #name;));
	let associations = args
		.associations
		.map(|f| quote!(const ASSOCIATIONS: fn() -> #rt::Associations = #f;));
	let usage = args
		.usage
		.map(|v| quote!(const USAGE: &'static [(&'static str, &'static str)] = &#v;));
	let agents = args
		.agents
		.map(|v| quote!(const AGENTS: &'static [#rt::Agent] = &#v;));
	let icon = args.icon.and_then(|prefix| {
		let files = IconFiles::new(&prefix.value())?;
		let include = |file: &str| {
			let file = LitStr::new(&format!("/{file}"), prefix.span());
			quote!(::std::include_bytes!(::std::concat!(::std::env!("CARGO_MANIFEST_DIR"), #file)))
		};
		let (icns, ico) = (include(&files.icns), include(&files.ico));
		let png = files.png.iter().map(|(px, file)| {
			let bytes = include(file);
			quote!((#px, #bytes))
		});
		// Each target embeds only the encodings its platform reads: the
		// `.icns` on macOS (bundle, Dock), the `.ico` on Windows, the PNGs
		// elsewhere but Apple's (iOS icons come from its asset catalog).
		Some(quote! {
			const ICON: ::std::option::Option<&'static #rt::AppIcon> = {
				#[cfg(target_os = "macos")]
				const ICNS: &[u8] = #icns;
				#[cfg(not(target_os = "macos"))]
				const ICNS: &[u8] = &[];
				#[cfg(windows)]
				const ICO: &[u8] = #ico;
				#[cfg(not(windows))]
				const ICO: &[u8] = &[];
				#[cfg(not(any(target_os = "macos", target_os = "ios")))]
				const PNG: &[(u32, &[u8])] = &[#(#png),*];
				#[cfg(any(target_os = "macos", target_os = "ios"))]
				const PNG: &[(u32, &[u8])] = &[];
				static ICON: #rt::AppIcon = #rt::AppIcon { png: PNG, icns: ICNS, ico: ICO };
				::std::option::Option::Some(&ICON)
			};
		})
	});
	let goldens = args.goldens.map(|dir| {
		quote! {
			fn goldens() -> ::std::io::Result<::std::option::Option<::std::path::PathBuf>> {
				::std::result::Result::Ok(::std::option::Option::Some(
					::stencil_window::fixture_root!()?.join(#dir),
				))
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
	let gpu_choice = args.gpu_choice.map(|f| {
		quote! {
			fn gpu_choice() -> #rt::GpuChoice {
				#f()
			}
		}
	});
	// The control channel exists off the web only, as the runtime's hook.
	let ctl_channel = args.ctl_channel.map(|f| {
		quote! {
			#[cfg(not(target_arch = "wasm32"))]
			fn ctl_channel() -> ::std::option::Option<
				::std::io::Result<::std::boxed::Box<dyn #rt::control::Channel>>,
			> {
				#f()
			}
		}
	});
	let vis = &item.vis;
	let main = format_ident!("main");
	Ok(quote! {
		#item

		impl #rt::App for #app {
			const NAME: &'static str = #name;
			#id
			#display_name
			#icon
			#usage
			#agents
			#associations
			#help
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
			#gpu_choice
			#ctl_channel
		}

		/// The app binary's entry point: the runtime's command line
		/// (`stencil_window::cli`); the binary's `main.rs` imports it.
		#vis fn #main() -> ::std::process::ExitCode {
			#rt::cli::run::<#app>()
		}
	})
}

#[cfg(test)]
mod tests {
	use quote::quote;

	use super::*;

	#[track_caller]
	fn parse_error(attr: TokenStream) -> String {
		Args::parse(attr)
			.err()
			.expect("the options should be rejected")
			.to_string()
	}

	#[test]
	fn identity_options_and_the_single_instance_flag_parse() {
		let args = Args::parse(quote! {
			name = "example", id = "so.stencil.example", display_name = "Example",
			single_instance, associations = crate::associations
		})
		.expect("the options should parse");
		assert_eq!(args.name.map(|s| s.value()).as_deref(), Some("example"));
		assert_eq!(args.id.map(|s| s.value()).as_deref(), Some("so.stencil.example"));
		assert_eq!(args.display_name.map(|s| s.value()).as_deref(), Some("Example"));
		assert!(args.single);
		let associations = args.associations.expect("associations should be a path");
		assert_eq!(quote!(#associations).to_string(), quote!(crate::associations).to_string());

		let plain = Args::parse(quote!(name = "reel")).expect("the options should parse");
		assert!(!plain.single && plain.id.is_none() && plain.associations.is_none());
	}

	#[test]
	fn the_old_single_instance_id_and_other_flags_are_rejected() {
		assert_eq!(
			parse_error(quote!(single_instance = "so.stencil.example")),
			"`single_instance` is a flag (the lock uses `id`): write `single_instance`"
		);
		assert_eq!(
			parse_error(quote!(headless)),
			"expected `key = value` or the `single_instance` flag"
		);
		assert_eq!(parse_error(quote!(id = so::stencil)), "expected a string literal");
		assert!(parse_error(quote!(bundle_id = "x")).starts_with("unknown key"));
	}

	#[test]
	fn an_icon_prefix_names_the_icns_the_ico_and_the_png_renders() {
		let files = IconFiles::new("assets/icon/tern").expect("a prefix with a stem");
		assert_eq!(files.icns, "assets/icon/tern.icns");
		assert_eq!(files.ico, "assets/icon/tern.ico");
		assert_eq!(files.png.first(), Some(&(16, String::from("assets/icon/png/tern-16.png"))));
		assert_eq!(files.png.last(), Some(&(1024, String::from("assets/icon/png/tern-1024.png"))));
		let bare = IconFiles::new("tern").expect("a bare stem");
		assert_eq!(bare.png[0].1, "png/tern-16.png");

		let rejected =
			"expected the icon files' path prefix relative to the crate (`assets/icon/tern`)";
		assert_eq!(parse_error(quote!(icon = "assets/icon/")), rejected);
		assert_eq!(parse_error(quote!(icon = "/abs/tern")), rejected);
		assert_eq!(parse_error(quote!(icon = "")), rejected);
	}
}
