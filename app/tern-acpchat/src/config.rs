//! The session's config options (ACP `configOptions`): the select option of a
//! category (model, thought level, mode) and its values.

use stencil_acp::acp;

/// The values of a select option, groups flattened.
pub fn choices(select: &acp::SessionConfigSelect) -> Vec<&acp::SessionConfigSelectOption> {
	match &select.options {
		acp::SessionConfigSelectOptions::Ungrouped(list) => list.iter().collect(),
		acp::SessionConfigSelectOptions::Grouped(groups) => {
			groups.iter().flat_map(|g| &g.options).collect()
		},
		_ => Vec::new(),
	}
}

/// The name of a select option's current value.
pub fn current_name(select: &acp::SessionConfigSelect) -> Option<&str> {
	choices(select)
		.into_iter()
		.find(|o| o.value == select.current_value)
		.map(|o| o.name.as_str())
}

/// The select config option of `category`.
pub fn select_of<'a>(
	config: &'a [acp::SessionConfigOption],
	category: &acp::SessionConfigOptionCategory,
) -> Option<(&'a acp::SessionConfigOption, &'a acp::SessionConfigSelect)> {
	config.iter().find_map(|o| match &o.kind {
		acp::SessionConfigKind::Select(s) if o.category.as_ref() == Some(category) => Some((o, s)),
		_ => None,
	})
}
