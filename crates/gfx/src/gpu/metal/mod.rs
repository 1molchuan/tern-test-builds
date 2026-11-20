//! The Metal backend of macOS and iOS: [`Metal`].
//!
//! # Mapping
//!
//! - **Recording.** A [`Commands`] encodes into one `MTLCommandBuffer` as the
//!   front calls, except if uploads are pending at its first command: then it
//!   records its operations and encodes only once the submit order is known.
//!   Consecutive passes share the buffer; copies use a blit encoder. Submitting
//!   commits the buffers in order; presenting schedules the drawable on the
//!   last one (or, while the layer presents with Core Animation transactions,
//!   presents it once that buffer is scheduled).
//! - **Streams** write straight into shared-storage buffers the GPU reads in
//!   place (managed storage on a discrete GPU), from a ring that grows only
//!   while every buffer of it is still read by submitted work: a buffer is free
//!   again once the completion handler of the last command buffer that bound it
//!   dropped its hold. A binding of a stream reads the buffer the stream holds
//!   as it is bound.
//! - **Writes** to buffers and textures go through a staging belt. The next
//!   submission encodes them before its first command, in the same buffer if it
//!   was deferred, else in a separate buffer committed ahead of it.
//! - **Bindings** keep their resources in the order of their group's entries;
//!   binding them places each at the slots the current pipeline's layout gives
//!   its entry in the vertex and fragment argument tables, setting only what
//!   changed. Vertex buffers take the table's last slots.
//! - **Failures** are read from each command buffer's completion status:
//!   counted ([`Device::failures`], [`Device::hangs`]), raised as faults, and a
//!   removed GPU marks the device lost.
//!
//! [`Commands`]: commands::Commands
//! [`Device::failures`]: super::backend::Device::failures
//! [`Device::hangs`]: super::backend::Device::hangs

mod adapter;
mod archive;
mod commands;
mod device;
mod done;
mod pipeline;
mod resources;
mod stopwatch;
mod stream;
mod surface;
mod upload;

use std::{fmt, ops::Deref};

use objc2::{Message, rc::Retained};
use objc2_foundation::NSString;

pub use self::{
	adapter::Adapter,
	commands::Commands,
	device::Device,
	done::committed_command_buffers,
	pipeline::{Layout, Pipeline, Shader},
	resources::{Bindings, Buffer, Sampler, Texture},
	stopwatch::Stopwatch,
	stream::Stream,
	surface::{Drawable, Surface},
};
use super::{
	backend::{Backend, Wait},
	types::{Handles, InstanceDesc},
};

/// The Metal backend: macOS's and iOS's [`Native`](super::Native).
#[derive(Clone, Copy, Debug)]
pub struct Metal;

impl Handles for Metal {
	type Buffer = Buffer;
	type Layout = Layout;
	type Sampler = Sampler;
	type Shader = Shader;
	type Stopwatch = Stopwatch;
	type Stream = Stream;
	type Texture = Texture;
}

impl Backend for Metal {
	type Adapter = Adapter;
	type Bindings = Bindings;
	type Commands = Commands;
	type Device = Device;
	type Drawable = Drawable;
	type Pipeline = Pipeline;
	type Surface = Surface;

	/// Every Metal device, the system's default first. Metal's API
	/// validation is switched on by the environment the process starts in
	/// (`MTL_DEBUG_LAYER=1`), not by `desc`.
	fn adapters(_desc: InstanceDesc) -> Wait<'static, Vec<Adapter>> {
		Box::pin(std::future::ready(adapter::adapters()))
	}
}

/// A Metal object that one thread at a time uses, or that Metal lets
/// several use at once, handed between threads.
pub(crate) struct Obj<T: ?Sized>(Retained<T>);

#[expect(
	clippy::non_send_fields_in_send_ty,
	reason = "Obj wraps only Metal resources, layers, command buffers, encoders, pass descriptors, \
	          drawables and binary archives, which Metal lets move between threads (see SAFETY)"
)]
// SAFETY: Metal's resources (buffers, textures, counter sample buffers) and
// layers are safe to use from any thread; command buffers, encoders,
// render pass descriptors and drawables are used by one thread at a time
// (their owner, a `&mut` recorder or drawable) and Metal lets them move
// between threads; a binary archive is used only under its `Archive`'s
// lock, many lookups or one change at a time.
unsafe impl<T: ?Sized> Send for Obj<T> {}
// SAFETY: as for `Send`: what is shared through `&` is only what Metal
// documents as thread-safe (resources, layers, counter sample buffers), or
// a binary archive behind its lock.
unsafe impl<T: ?Sized> Sync for Obj<T> {}

impl<T: Message> Clone for Obj<T> {
	fn clone(&self) -> Self {
		Self(Retained::clone(&self.0))
	}
}

impl<T: ?Sized> Deref for Obj<T> {
	type Target = T;

	fn deref(&self) -> &T {
		&self.0
	}
}

impl<T: Message> fmt::Debug for Obj<T> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{:p}", Retained::as_ptr(&self.0))
	}
}

impl<T: Message> Obj<T> {
	/// Its address, which tells objects apart while they live.
	fn addr(&self) -> usize {
		Retained::as_ptr(&self.0).cast::<()>() as usize
	}
}

/// `label` as Metal takes it, in debug builds only: labels are for GPU
/// debuggers, and release builds skip making a string per object.
fn label(label: &str) -> Option<Retained<NSString>> {
	(cfg!(debug_assertions) && !label.is_empty()).then(|| NSString::from_str(label))
}
