//! How shaped prompt bars ([`super::BarLook::Shaped`]) draw their blocks: a
//! view setting, or the style's own ([`super::PromptStyle::shape`]).

/// How shaped prompt bars draw their blocks: the edges at a side's ends and
/// between two blocks. The right side mirrors the left (its start is at the
/// row's right edge) but for the slants' lean.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PromptShape {
	/// Each bar in its style's own shape ([`super::ShapedBar::shape`]).
	#[default]
	Auto,
	/// A rounded start, thin chevrons between blocks, a pointed end.
	Rounded,
	/// Rounded at both ends, thin chevrons between blocks.
	Pill,
	/// Powerline arrows: a filled arrow where the background changes, a
	/// thin chevron where it doesn't; a flat start.
	Arrow,
	/// Parallelogram edges: slanted ends and dividers.
	Slanted,
	/// Flat edges, thin vertical lines between blocks of one color.
	Square,
	/// Every block a rounded chip of its own, a column apart.
	Chips,
	/// Tokyo Night's: three stepped `░▒▓` stripes from the background to the
	/// first block's color before it, rounded ends, groups of one color a
	/// column apart.
	Fade,
}

impl PromptShape {
	/// Every shape, in a picker's order.
	pub const ALL: [Self; 8] = [
		Self::Auto,
		Self::Rounded,
		Self::Pill,
		Self::Arrow,
		Self::Slanted,
		Self::Square,
		Self::Chips,
		Self::Fade,
	];

	/// The shape's name, as settings spell it.
	#[must_use]
	pub const fn name(self) -> &'static str {
		match self {
			Self::Auto => "auto",
			Self::Rounded => "rounded",
			Self::Pill => "pill",
			Self::Arrow => "arrow",
			Self::Slanted => "slanted",
			Self::Square => "square",
			Self::Chips => "chips",
			Self::Fade => "fade",
		}
	}

	/// The shape named `name` ([`PromptShape::name`]).
	#[must_use]
	pub fn parse(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|shape| shape.name() == name)
	}

	/// The shape's title, as a picker labels it.
	#[must_use]
	pub const fn title(self) -> &'static str {
		match self {
			Self::Auto => "Style's own",
			Self::Rounded => "Rounded",
			Self::Pill => "Pill",
			Self::Arrow => "Arrow",
			Self::Slanted => "Slanted",
			Self::Square => "Square",
			Self::Chips => "Chips",
			Self::Fade => "Fade",
		}
	}

	/// The shape a bar is drawn in with this setting: the setting, or for
	/// [`Self::Auto`] the bar's own (`own`, [`Self::Rounded`] when it has
	/// none). Never [`Self::Auto`].
	#[must_use]
	pub const fn resolve(self, own: Option<Self>) -> Self {
		match (self, own) {
			(Self::Auto, Some(own)) if !matches!(own, Self::Auto) => own,
			(Self::Auto, _) => Self::Rounded,
			(shape, _) => shape,
		}
	}
}

impl serde::Serialize for PromptShape {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serializer.serialize_str(self.name())
	}
}

impl<'de> serde::Deserialize<'de> for PromptShape {
	/// A shape by [`PromptShape::name`]; an unknown name is [`Self::Auto`].
	fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		let name = String::deserialize(deserializer)?;
		Ok(Self::parse(&name).unwrap_or_default())
	}
}
