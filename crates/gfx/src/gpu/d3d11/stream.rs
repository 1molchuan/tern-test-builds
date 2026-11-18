//! Per-frame data ([`Stream`]): dynamic buffers rewritten with
//! `Map(WRITE_DISCARD)`, which the driver renames, so a write neither waits
//! for the GPU nor disturbs what submitted work reads, and the fill writes
//! once, straight into the memory the GPU reads.

use std::sync::Arc;

use parking_lot::Mutex;
use windows::Win32::Graphics::Direct3D11::{
	D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC,
	D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE,
	D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS, D3D11_USAGE_DYNAMIC, ID3D11Buffer,
};

use super::{
	device::Shared,
	resources::{Shadow, buffer_width, label},
};
use crate::gpu::{
	backend,
	types::{BufferUses, Error},
};

/// A buffer rewritten whole before the frames that read it.
#[derive(Debug)]
pub struct Stream {
	/// The dynamic buffer; `None` for uniform blocks on a driver without
	/// constant buffer offsetting, which live in `shadow`.
	pub(super) raw:    Option<ID3D11Buffer>,
	/// The contents, for those uniform blocks.
	pub(super) shadow: Option<Shadow>,
	/// Bytes of the buffer.
	width:             usize,
	shared:            Arc<Shared>,
}

/// A stream of `size` bytes bound as `uses` (uniform blocks or storage
/// arrays).
pub(super) fn stream(
	shared: &Arc<Shared>,
	name: &str,
	size: u64,
	uses: BufferUses,
) -> Result<Stream, Error> {
	shared.live()?;
	let width = buffer_width(size, uses)?;
	let uniform = uses == BufferUses::UNIFORM;
	if uniform && !shared.offsetting {
		return Ok(Stream {
			raw:    None,
			shadow: Some(Arc::new(Mutex::new(vec![0; width as usize]))),
			width:  width as usize,
			shared: Arc::clone(shared),
		});
	}
	let (bind, misc) = if uniform {
		(D3D11_BIND_CONSTANT_BUFFER.0 as u32, 0)
	} else {
		(D3D11_BIND_SHADER_RESOURCE.0 as u32, D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS.0 as u32)
	};
	let desc = D3D11_BUFFER_DESC {
		ByteWidth:           width,
		Usage:               D3D11_USAGE_DYNAMIC,
		BindFlags:           bind,
		CPUAccessFlags:      D3D11_CPU_ACCESS_WRITE.0 as u32,
		MiscFlags:           misc,
		StructureByteStride: 0,
	};
	let mut raw = None;
	// SAFETY: a complete description and a valid out slot; dynamic buffers
	// start undefined, as a stream does.
	let result = unsafe { shared.device.CreateBuffer(&desc, None, Some(&mut raw)) };
	let raw = shared.made(&format!("stream {name}"), result, raw)?;
	label(&raw, name);
	Ok(Stream {
		raw:    Some(raw),
		shadow: None,
		width:  width as usize,
		shared: Arc::clone(shared),
	})
}

impl Stream {
	/// Raises `error`: the write did not happen, `fill` did not run.
	fn fail(&self, error: Error) {
		self.shared.faults.raise(error);
	}
}

impl backend::Stream for Stream {
	fn write(&mut self, len: u64, fill: impl FnOnce(&mut [u8])) {
		let len = (len as usize).min(self.width);
		if let Some(shadow) = &self.shadow {
			fill(&mut shadow.lock()[..len]);
			return;
		}
		let Some(raw) = &self.raw else {
			self.fail(Error::Gpu("stream write: no buffer".to_owned()));
			return;
		};
		if self.shared.gone() {
			self.fail(Error::Gpu("stream write: the Direct3D 11 device is lost".to_owned()));
			return;
		}
		let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
		let result = {
			let immediate = self.shared.immediate.lock();
			// SAFETY: a dynamic buffer mapped for writing; discarding renames
			// it, so work that bound it before keeps its contents.
			unsafe {
				immediate
					.context
					.Map(raw, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
			}
		};
		if let Err(error) = result {
			// Raised even when the error lost the device (which raises the
			// loss): a fault during a write is how the front knows the write
			// did not happen.
			self.fail(self.shared.error("stream write", &error));
			return;
		}
		// SAFETY: the mapping holds the buffer's `width` bytes, which this
		// thread alone writes until the unmap below (nothing reads the
		// stream until it is bound again, after this returns).
		let bytes = unsafe { std::slice::from_raw_parts_mut(mapped.pData.cast::<u8>(), len) };
		fill(bytes);
		let immediate = self.shared.immediate.lock();
		// SAFETY: the buffer mapped above.
		unsafe { immediate.context.Unmap(raw, 0) };
	}
}
