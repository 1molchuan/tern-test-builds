//! The Direct3D 11 backend of Windows: [`Direct3D11`].
//!
//! It drives Direct3D 11, DXGI and `DirectComposition` directly, and runs
//! wherever the renderer can (feature level `11_0`: storage arrays in the
//! vertex and fragment stages), virtual machines' GPUs and WARP included,
//! with no other API behind it.
//!
//! # Mapping
//!
//! - **Commands are a list of this backend's own**, recorded on any thread and
//!   replayed on the immediate context as they are submitted, under the one
//!   lock everything touching the context takes ([`Immediate`]). Deferred
//!   contexts would record the same calls twice on drivers that do not run
//!   command lists natively (most but NVIDIA's emulate them in the runtime),
//!   reset all state at every `FinishCommandList`, and could not pick registers
//!   by the pipeline bound at replay; a frame's few hundred calls replay in
//!   microseconds. Replay keeps resources alive by their reference counts until
//!   it ran; Direct3D 11 itself keeps what submitted work reads.
//! - **Streams** are dynamic buffers rewritten with `Map(WRITE_DISCARD)`: the
//!   driver renames them, so a write never waits for the GPU or disturbs
//!   submitted work, and the fill writes once, straight into the memory the GPU
//!   reads. The map and unmap take the context's lock; the fill runs without
//!   it.
//! - **Bindings** keep their group's resources in the entries' order with their
//!   register relative to the group's base registers; binding them adds the
//!   bases the current pipeline's layout gives the group ([`hlsl::Registers`]).
//!   Uniform blocks bind 256-byte windows of a constant buffer with
//!   `*SetConstantBuffers1`; where the driver lacks constant buffer offsetting,
//!   uniform buffers and streams live in memory and each bind copies its window
//!   into a renamed scratch constant buffer of its register. Storage arrays are
//!   raw views of a buffer.
//! - **`vertex_index` and `instance_index`** come from a buffer of 0, 1, 2, …
//!   bound at two vertex slots of its own (see [`hlsl`]), grown during replay
//!   before a draw that reads past it: as far as its last vertex or instance,
//!   or for an indexed draw past the largest index its index buffer was ever
//!   given (tracked as it is written). Free per draw.
//! - **Passes** set their attachments, clear, and at their end resolve
//!   (`ResolveSubresource`), discard (`DiscardView`) what is not kept, and
//!   unbind what they bound, so the next pass can render into what this one
//!   sampled.
//! - **Shaders** go through naga's HLSL writer and FXC ([`fxc`]), compiled once
//!   per process and kept on disk ([`set_shader_cache`]); pipelines are built
//!   on several threads at once.
//! - **Surfaces** are flip-model swapchains made for composition on a
//!   `DirectComposition` visual over the window's client area, below its child
//!   windows, with premultiplied alpha. Presenting is part of submitting.
//! - **Device removal**, from whatever call reports it, marks the device lost
//!   with the reason the system gives and raises it once as a fault; every
//!   later call returns doing nothing.
//!
//! [`Immediate`]: context::Immediate

mod adapter;
mod cache;
mod commands;
mod context;
mod device;
mod fxc;
mod hlsl;
mod pipeline;
mod resources;
mod stopwatch;
mod stream;
mod surface;

use std::{
	path::PathBuf,
	sync::{
		OnceLock,
		atomic::{AtomicBool, Ordering},
	},
};

pub use self::{
	adapter::Adapter,
	commands::Commands,
	device::Device,
	pipeline::{Layout, Pipeline, Shader},
	resources::{Bindings, Buffer, Sampler, Texture},
	stopwatch::Stopwatch,
	stream::Stream,
	surface::{Drawable, Surface},
};
use super::{
	backend::{Backend, Wait},
	types::{Api, Handles, InstanceDesc},
};

/// The Direct3D 11 backend: Windows' [`Native`](super::Native).
#[derive(Clone, Copy, Debug)]
pub struct Direct3D11;

impl Handles for Direct3D11 {
	type Buffer = Buffer;
	type Layout = Layout;
	type Sampler = Sampler;
	type Shader = Shader;
	type Stopwatch = Stopwatch;
	type Stream = Stream;
	type Texture = Texture;
}

impl Backend for Direct3D11 {
	type Adapter = Adapter;
	type Bindings = Bindings;
	type Commands = Commands;
	type Device = Device;
	type Drawable = Drawable;
	type Pipeline = Pipeline;
	type Surface = Surface;

	/// Every DXGI adapter at feature level `11_0` or above, the system's
	/// high-performance preference first and WARP last. `desc.validate`
	/// turns on the Direct3D debug layer where the Graphics Tools are
	/// installed; its messages are logged at each submission.
	fn adapters(desc: InstanceDesc) -> Wait<'static, Vec<Adapter>> {
		Box::pin(std::future::ready(adapters(desc.validate)))
	}
}

/// The process's first adapter listing and the validation it was made
/// with, made by whoever asks first: [`translucent_windows`] for a host's
/// first window, or the first device opening, which overlap at launch.
static LISTED: OnceLock<(bool, Vec<Adapter>)> = OnceLock::new();

/// The first device opening took [`LISTED`]: later ones list again (a GPU
/// may have come or gone since).
static TAKEN: AtomicBool = AtomicBool::new(false);

/// The first listing, made now unless it was.
fn listed(validate: bool) -> &'static (bool, Vec<Adapter>) {
	LISTED.get_or_init(|| (validate, adapter::adapters(validate)))
}

/// The adapters for a device opening: the first listing for the first
/// opening (so a launch lists them once), a new one afterwards.
fn adapters(validate: bool) -> Vec<Adapter> {
	if !TAKEN.swap(true, Ordering::AcqRel) {
		let (listed_with, adapters) = listed(validate);
		if *listed_with == validate {
			return adapters.clone();
		}
	}
	adapter::adapters(validate)
}

/// Whether this process will draw with Direct3D 11, whose swapchains
/// present through `DirectComposition` and so can be translucent, rather
/// than with its Vulkan or OpenGL fallbacks, which present only through a
/// window's redirection surface (composited opaque; Windows' Vulkan drivers
/// offer no premultiplied swapchain): Direct3D 11 lists an adapter (with
/// `validate`, as the device opening will) and `STENCIL_GPU_API` names
/// neither Vulkan nor OpenGL. Naming one beside Direct3D 11 answers no too,
/// since its hardware adapter then beats Direct3D 11's WARP. Answered
/// before any device exists; the listing is the first device opening's.
pub fn translucent_windows(validate: bool) -> bool {
	let fallback_named = crate::named_apis()
		.is_some_and(|named| named.contains(Api::Vulkan) || named.contains(Api::OpenGl));
	!fallback_named && !listed(validate).1.is_empty()
}

/// Where FXC's output is kept between launches, once named.
static SHADER_CACHE: OnceLock<PathBuf> = OnceLock::new();

/// Keeps the bytecode FXC compiles in `dir` from now on, and reads it from
/// there instead of compiling the same shader again. Only the first call
/// counts.
pub fn set_shader_cache(dir: PathBuf) {
	if SHADER_CACHE.set(dir).is_err() {
		tracing::debug!("the shader cache folder was already set");
	}
}
