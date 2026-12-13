use std::{
	fs,
	path::{Path, PathBuf},
};

use proc_macro::TokenStream;
use quote::quote;
use stencil_css::{Links, manifest::Providers};
use syn::{
	Ident, LitStr, Token,
	parse::{Parse, ParseStream},
	punctuated::Punctuated,
};

/// `"name", "path.css" (, tokens = "manifest")? (, provides = "manifest")?`.
struct Args {
	name:     LitStr,
	path:     LitStr,
	tokens:   Option<LitStr>,
	provides: Option<LitStr>,
}

/// One `key = "value"` argument.
struct Keyed {
	key:   Ident,
	value: LitStr,
}

impl Parse for Keyed {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		let key = input.parse()?;
		input.parse::<Token![=]>()?;
		Ok(Self { key, value: input.parse()? })
	}
}

impl Parse for Args {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		let name = input.parse()?;
		input.parse::<Token![,]>()?;
		let path = input.parse()?;
		let mut args = Self { name, path, tokens: None, provides: None };
		if input.parse::<Option<Token![,]>>()?.is_some() {
			for keyed in Punctuated::<Keyed, Token![,]>::parse_terminated(input)? {
				let slot = match keyed.key.to_string().as_str() {
					"tokens" => &mut args.tokens,
					"provides" => &mut args.provides,
					_ => {
						return Err(syn::Error::new(
							keyed.key.span(),
							"expected `tokens = \"…\"` or `provides = \"…\"`",
						));
					},
				};
				if slot.replace(keyed.value).is_some() {
					return Err(syn::Error::new(keyed.key.span(), "given twice"));
				}
			}
		}
		Ok(args)
	}
}

/// The CSS file, relative to the invoking Rust file as `include_str!`'s is.
fn css_file(literal: &LitStr) -> syn::Result<PathBuf> {
	let caller = literal.span().unwrap().local_file().ok_or_else(|| {
		syn::Error::new(literal.span(), "sheet! requires a file-backed path literal")
	})?;
	let parent = caller
		.parent()
		.ok_or_else(|| syn::Error::new(literal.span(), "sheet! path has no parent"))?;
	Ok(parent.join(literal.value()))
}

/// A provider manifest, relative to the invoking crate's root (one path for
/// every sheet of a crate, wherever its Rust file sits).
fn manifest(literal: &LitStr) -> syn::Result<Providers> {
	let root = std::env::var_os("CARGO_MANIFEST_DIR")
		.ok_or_else(|| syn::Error::new(literal.span(), "CARGO_MANIFEST_DIR is unset"))?;
	Providers::load(&Path::new(&root).join(literal.value()))
		.map_err(|e| syn::Error::new(literal.span(), e))
}

pub(super) fn validate(input: TokenStream) -> TokenStream {
	let check = || -> syn::Result<proc_macro2::TokenStream> {
		let args: Args = syn::parse(input)?;
		let file = css_file(&args.path)?;
		let src = fs::read_to_string(&file)
			.map_err(|e| syn::Error::new(args.path.span(), format!("{}: {e}", file.display())))?;
		let links = Links {
			reads:    args
				.tokens
				.as_ref()
				.map(manifest)
				.transpose()?
				.unwrap_or_default(),
			provides: args
				.provides
				.as_ref()
				.map(manifest)
				.transpose()?
				.unwrap_or_default(),
		};
		let mut diagnostics =
			stencil_css::validate_sheet(&src, &args.name.value(), &links).into_iter();
		if let Some(first) = diagnostics.next() {
			let mut err = syn::Error::new(args.path.span(), first.to_string());
			for more in diagnostics {
				err.combine(syn::Error::new(args.path.span(), more.to_string()));
			}
			return Err(err);
		}
		// Rebuild when a linked manifest changes, `@use`d ones included.
		let tracked = links
			.reads
			.files()
			.iter()
			.chain(links.provides.files())
			.map(|f| f.display().to_string());
		Ok(quote! { #(const _: &str = ::core::include_str!(#tracked);)* })
	};
	match check() {
		Ok(tracking) => tracking.into(),
		Err(e) => e.to_compile_error().into(),
	}
}
