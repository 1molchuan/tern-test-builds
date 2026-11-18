//! The recorder ([`Commands`]): a list of this backend's own commands,
//! recorded on any thread and replayed on the immediate context when
//! submitted ([`Immediate::replay`](super::context::Immediate::replay)).

use std::ops::Range;

use super::{
	Direct3D11,
	pipeline::Pipeline,
	resources::{Bindings, Buffer, Texture},
	stopwatch::Stopwatch,
};
use crate::gpu::{
	backend,
	types::{Load, MAX_DYNAMIC, PassDesc, Store, TextureCopy},
};

/// A pass's beginning, with what its end does.
#[derive(Debug)]
pub(super) struct Begin {
	pub color:   Texture,
	pub resolve: Option<Texture>,
	pub depth:   Option<Texture>,
	/// The color every texel becomes first.
	pub clear:   Option<[f32; 4]>,
	/// The color's own texels are dropped at the end.
	pub discard: bool,
	/// The viewport's size: the whole attachment.
	pub size:    [u32; 2],
	/// The first scissor.
	pub area:    [u32; 4],
	pub stamp:   Option<Stamp>,
	/// For GPU debuggers; empty in release builds.
	pub label:   String,
}

/// Timestamps a pass writes.
#[derive(Debug)]
pub(super) struct Stamp {
	pub watch: Stopwatch,
	pub lap:   u32,
	pub begin: bool,
	pub end:   bool,
}

/// A texel copy between textures.
#[derive(Debug)]
pub(super) struct TexelCopy {
	pub src:    Texture,
	pub src_at: [u32; 2],
	pub dst:    Texture,
	pub dst_at: [u32; 2],
	pub size:   [u32; 2],
	pub layers: u32,
}

/// One recorded command.
#[derive(Debug)]
pub(super) enum Command {
	Begin(Box<Begin>),
	End,
	Viewport([f32; 4]),
	Scissor([u32; 4]),
	Pipeline(Pipeline),
	Bind {
		group:    u32,
		bindings: Bindings,
		/// Dynamic offsets, in the order of the group's dynamic entries.
		offsets:  [u32; MAX_DYNAMIC],
	},
	Vertices {
		slot:   u32,
		buffer: Buffer,
		offset: u32,
	},
	Indices {
		buffer: Buffer,
		offset: u32,
	},
	Draw {
		vertices:  Range<u32>,
		instances: Range<u32>,
	},
	DrawIndexed {
		indices:   Range<u32>,
		base:      i32,
		instances: Range<u32>,
	},
	Copy(Box<TexelCopy>),
}

/// A recorder: the commands it took.
#[derive(Debug, Default)]
pub struct Commands {
	pub(super) list: Vec<Command>,
}

impl backend::Commands<Direct3D11> for Commands {
	fn begin_pass(&mut self, desc: &PassDesc<'_, Direct3D11>) {
		let size = desc.color.0.size;
		self.list.push(Command::Begin(Box::new(Begin {
			color: desc.color.clone(),
			resolve: desc.resolve.cloned(),
			depth: desc.depth.cloned(),
			clear: match desc.load {
				Load::Clear(color) => Some(color),
				Load::Load => None,
			},
			discard: desc.store == Store::Discard,
			size,
			area: desc.area.unwrap_or([0, 0, size[0], size[1]]),
			stamp: desc.stamp.map(|stamp| Stamp {
				watch: stamp.watch.clone(),
				lap:   stamp.lap,
				begin: stamp.begin,
				end:   stamp.end,
			}),
			label: if cfg!(debug_assertions) {
				desc.label.to_owned()
			} else {
				String::new()
			},
		})));
	}

	fn end_pass(&mut self) {
		self.list.push(Command::End);
	}

	fn viewport(&mut self, rect: [f32; 4]) {
		self.list.push(Command::Viewport(rect));
	}

	fn scissor(&mut self, rect: [u32; 4]) {
		self.list.push(Command::Scissor(rect));
	}

	fn pipeline(&mut self, pipeline: &Pipeline) {
		self.list.push(Command::Pipeline(pipeline.clone()));
	}

	fn bind(&mut self, group: u32, bindings: &Bindings, offsets: &[u32]) {
		let mut fixed = [0; MAX_DYNAMIC];
		for (slot, offset) in fixed.iter_mut().zip(offsets) {
			*slot = *offset;
		}
		self
			.list
			.push(Command::Bind { group, bindings: bindings.clone(), offsets: fixed });
	}

	fn vertices(&mut self, slot: u32, buffer: &Buffer, offset: u64) {
		self
			.list
			.push(Command::Vertices { slot, buffer: buffer.clone(), offset: offset as u32 });
	}

	fn indices(&mut self, buffer: &Buffer, offset: u64) {
		self
			.list
			.push(Command::Indices { buffer: buffer.clone(), offset: offset as u32 });
	}

	fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
		self.list.push(Command::Draw { vertices, instances });
	}

	fn draw_indexed(&mut self, indices: Range<u32>, base_vertex: i32, instances: Range<u32>) {
		self
			.list
			.push(Command::DrawIndexed { indices, base: base_vertex, instances });
	}

	fn copy(&mut self, copy: &TextureCopy<'_, Direct3D11>) {
		self.list.push(Command::Copy(Box::new(TexelCopy {
			src:    copy.src.clone(),
			src_at: copy.src_at,
			dst:    copy.dst.clone(),
			dst_at: copy.dst_at,
			size:   copy.size,
			layers: copy.layers,
		})));
	}
}
