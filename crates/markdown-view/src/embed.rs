//! Fence embeds: renderers other crates register ([`register_embed`]) for
//! the fences the markdown parser hands over as embeds ([`Block::Model`]:
//! 3D models, which `stencil-model` draws), by language. A fence no renderer
//! claims, or in a mapped render (an editor), shows as its code block. A
//! fence costs one registry lookup and one call to its renderer.
//!
//! [`Block::Model`]: stencil_markdown::Block::Model

use std::any::{Any, TypeId};

use parking_lot::Mutex;

use super::*;

/// A fence an [`Embed`] draws.
#[derive(Clone, Copy, Debug)]
pub struct EmbedFence<'a> {
	/// The source map's block, if any.
	pub index:   Option<u32>,
	/// The fence's language as written.
	pub lang:    &'a str,
	/// Its source.
	pub source:  &'a str,
	/// It is still being written (an open fence of a streaming view).
	pub partial: bool,
}

/// A renderer of fences in some languages for app type `A`
/// ([`register_embed`]).
pub struct Embed<A: 'static> {
	/// The fence languages it draws (ASCII case-insensitive).
	pub langs:  &'static [&'static str],
	/// The class of the figures it draws, which fence positions count
	/// ([`Builder::fence_at`]).
	pub class:  &'static str,
	/// Draws fence `fence` under `parent`; None: the fence shows as its
	/// code block.
	pub render: fn(&mut Builder<'_, A>, NodeId, &EmbedFence<'_>) -> Option<NodeId>,
	/// The extent of the figure's body (CSS px, its header aside) a lazy
	/// box stands in by before the figure is laid out; None: the fence is
	/// estimated as its code block.
	pub height: fn(&EmbedFence<'_>) -> Option<f32>,
}

impl<A: 'static> Clone for Embed<A> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<A: 'static> Copy for Embed<A> {}

/// Every registered [`Embed`], with its app type.
static EMBEDS: Mutex<Vec<(TypeId, Box<dyn Any + Send + Sync>)>> = Mutex::new(Vec::new());

/// Registers `embed` for markdown views of app type `A` (on every thread):
/// fences in its languages draw through it. Registering the same languages
/// again replaces the earlier renderer; a language two renderers claim
/// draws through the later one.
pub fn register_embed<A: 'static>(embed: Embed<A>) {
	let id = TypeId::of::<A>();
	let mut embeds = EMBEDS.lock();
	embeds.retain(|(t, e)| {
		*t != id
			|| e
				.downcast_ref::<Embed<A>>()
				.is_none_or(|e| e.langs != embed.langs)
	});
	embeds.push((id, Box::new(embed)));
}

/// The renderer of fence language `lang` for app type `A`.
pub(super) fn embed<A: 'static>(lang: &str) -> Option<Embed<A>> {
	let id = TypeId::of::<A>();
	EMBEDS
		.lock()
		.iter()
		.rev()
		.filter(|(t, _)| *t == id)
		.filter_map(|(_, e)| e.downcast_ref::<Embed<A>>())
		.find(|e| e.langs.iter().any(|l| l.eq_ignore_ascii_case(lang)))
		.copied()
}

/// The figure classes of app type `A`'s renderers.
pub(super) fn classes<A: 'static>() -> Vec<&'static str> {
	let id = TypeId::of::<A>();
	EMBEDS
		.lock()
		.iter()
		.filter(|(t, _)| *t == id)
		.filter_map(|(_, e)| e.downcast_ref::<Embed<A>>())
		.map(|e| e.class)
		.collect()
}

impl<A: HasUi> Builder<'_, A> {
	/// Draws embed fence `source` in language `lang` (`closed` once its
	/// fence ended), the source map's block `index`, through the renderer
	/// registered for its language ([`register_embed`]); without one, or in
	/// a mapped render, as its code block.
	pub fn embed(
		&mut self,
		parent: NodeId,
		index: Option<u32>,
		lang: &str,
		source: &str,
		closed: bool,
	) -> NodeId {
		let Some(embed) = embed::<A>(lang).filter(|_| self.sink.is_none()) else {
			let block = CodeBlock { block: index, lang, text: source };
			let hooked = self
				.hooks
				.on_code
				.clone()
				.and_then(|f| f(self.ui, &block, parent));
			return hooked.unwrap_or_else(|| self.code(parent, lang, source, true));
		};
		let fence = EmbedFence { index, lang, source, partial: self.streaming && !closed };
		(embed.render)(self, parent, &fence).unwrap_or_else(|| self.code(parent, lang, source, true))
	}
}
