//! `styles/effects.tokens`, the provider manifest compiled sheets link to use
//! what `Effects` registers, states exactly that: every longhand and
//! function it names is registered, and each grammar it states admits what
//! the registered parser does for the values the linker substitutes.

use stencil_ui::css::{
	Property, filter_fn, image_fn,
	manifest::{FunctionKind, Manifest, ValueSyntax},
	parse_value,
};

#[test]
fn the_manifest_states_what_effects_registers() {
	<stencil_effects::Effects as stencil_ui::Plugin>::register();
	let manifest = Manifest::parse(include_str!("../styles/effects.tokens"), "effects.tokens")
		.unwrap_or_else(|e| panic!("{e}"));
	assert!(!manifest.properties.is_empty() && !manifest.functions.is_empty());
	for extension in &manifest.properties {
		let property = Property::from_name(&extension.name)
			.unwrap_or_else(|| panic!("`{}` is not registered", extension.name));
		for sample in extension.syntax.samples().unwrap_or_default() {
			assert!(
				parse_value(property, &sample).is_ok(),
				"`{}: {sample}` matches `{}` but the registered parser refuses it",
				extension.name,
				extension.syntax
			);
		}
		if extension.syntax != ValueSyntax::Universal {
			// The initial value is in the grammar the linker holds sheets to.
			let initial = property
				.initial_css()
				.unwrap_or_else(|| panic!("`{}` has an initial value", extension.name));
			assert!(
				extension.syntax.matches(initial),
				"`{}`'s initial value `{initial}` is outside `{}`",
				extension.name,
				extension.syntax
			);
		}
	}
	for (name, kind) in &manifest.functions {
		let registered = match kind {
			FunctionKind::Image => image_fn(name).is_some(),
			FunctionKind::Filter => filter_fn(name).is_some(),
		};
		assert!(registered, "`{name}()` is not registered as a {kind:?} function");
	}
}
