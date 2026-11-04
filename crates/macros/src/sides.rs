//! `#[derive(Sides)]`: which machine each field of a settings struct belongs
//! to, read from `#[side(…)]` field attributes.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, Ident, Path, Token, parse::ParseStream};

/// What a field's `#[side(…)]` says.
enum Mark {
	/// One or both of the flags (`host`, `viewer`, `host | viewer`).
	Flags { host: bool, viewer: bool },
	/// `nested`: the field's own type derives `Sides` and answers for its
	/// fields.
	Nested,
}

/// Expands `#[derive(Sides)]` on `input`.
pub fn expand(input: TokenStream) -> syn::Result<TokenStream> {
	let input: DeriveInput = syn::parse2(input)?;
	let Data::Struct(data) = &input.data else {
		return Err(syn::Error::new(input.ident.span(), "derive(Sides) takes a struct"));
	};
	let Fields::Named(named) = &data.fields else {
		return Err(syn::Error::new(input.ident.span(), "derive(Sides) takes named fields"));
	};
	let module = module(&input)?;
	let name = &input.ident;
	let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
	let mut arms = Vec::with_capacity(named.named.len());
	for field in &named.named {
		let ident = field
			.ident
			.as_ref()
			.ok_or_else(|| syn::Error::new(input.ident.span(), "derive(Sides) takes named fields"))?;
		let key = ident.to_string();
		arms.push(match mark(&field.attrs)? {
			Mark::Flags { host, viewer } => {
				let side = match (host, viewer) {
					(true, true) => quote!(#module::Side::BOTH),
					(true, false) => quote!(#module::Side::HOST),
					_ => quote!(#module::Side::VIEWER),
				};
				quote!([#key, ..] => ::core::option::Option::Some(#side))
			},
			Mark::Nested => {
				let ty = &field.ty;
				quote! {
					[#key] => ::core::option::Option::None,
					[#key, rest @ ..] => <#ty as #module::Sides>::side(rest)
				}
			},
		});
	}
	Ok(quote! {
		impl #impl_generics #module::Sides for #name #ty_generics #where_clause {
			fn side(path: &[&str]) -> ::core::option::Option<#module::Side> {
				match path {
					#(#arms,)*
					_ => ::core::option::Option::None,
				}
			}
		}
	})
}

/// The module the struct's `#[sides(path)]` names, holding `Side` and
/// `Sides`.
fn module(input: &DeriveInput) -> syn::Result<Path> {
	input
		.attrs
		.iter()
		.find(|a| a.path().is_ident("sides"))
		.ok_or_else(|| {
			syn::Error::new(
				input.ident.span(),
				"derive(Sides) needs #[sides(path::to::module)] naming `Side` and `Sides`",
			)
		})?
		.parse_args()
}

/// Reads a field's `#[side(host | viewer)]` or `#[side(nested)]`; a field
/// without one is the viewer's.
fn mark(attrs: &[syn::Attribute]) -> syn::Result<Mark> {
	let Some(attr) = attrs.iter().find(|a| a.path().is_ident("side")) else {
		return Ok(Mark::Flags { host: false, viewer: true });
	};
	attr.parse_args_with(|input: ParseStream<'_>| {
		let (mut host, mut viewer) = (false, false);
		loop {
			let word: Ident = input.parse()?;
			if word == "host" {
				host = true;
			} else if word == "viewer" {
				viewer = true;
			} else if word == "nested" && !host && !viewer && input.is_empty() {
				return Ok(Mark::Nested);
			} else {
				return Err(syn::Error::new(
					word.span(),
					"expected `host`, `viewer`, `host | viewer` or `nested`",
				));
			}
			if input.is_empty() {
				return Ok(Mark::Flags { host, viewer });
			}
			input.parse::<Token![|]>()?;
		}
	})
}
