//! Per-frame data ([`Stream`]): dynamic buffers renamed by `Map(WRITE_DISCARD)`
//! for uniforms and on WARP for raw storage where the driver accepts it.
//! Other raw storage buffers upload from reusable CPU memory. Without
//! constant buffer offsetting, uniforms live in a shadow used at bind time.

use std::sync::Arc;

use parking_lot::Mutex;
use windows::Win32::{
	Foundation::E_INVALIDARG,
	Graphics::{
		Direct3D11::{
			D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE_DISCARD,
			D3D11_MAPPED_SUBRESOURCE, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, ID3D11Buffer,
			ID3D11Device1, ID3D11DeviceContext1,
		},
		Dxgi::DXGI_ERROR_UNSUPPORTED,
	},
};

use super::{
	device::Shared,
	resources::{Shadow, buffer_flags, buffer_region, buffer_width, label, raw_view_desc},
};
use crate::gpu::{
	backend,
	types::{BufferUses, Error},
};

/// A buffer rewritten whole before the frames that read it.
#[derive(Debug)]
pub struct Stream {
	backing: Backing,
	size:    u64,
	shared:  Arc<Shared>,
}

#[derive(Debug)]
enum Backing {
	Dynamic(ID3D11Buffer),
	Storage { raw: ID3D11Buffer, upload: Vec<u8> },
	Shadow(Shadow),
}

impl Stream {
	/// The resource a binding retains independently of this stream.
	pub(super) fn parts(&self) -> (Option<ID3D11Buffer>, Option<Shadow>) {
		match &self.backing {
			Backing::Dynamic(raw) | Backing::Storage { raw, .. } => (Some(raw.clone()), None),
			Backing::Shadow(shadow) => (None, Some(Arc::clone(shadow))),
		}
	}
}

/// Ends a successful map, including if the caller's fill unwinds.
struct Unmap<'a> {
	shared: &'a Shared,
	raw:    &'a ID3D11Buffer,
}

impl Drop for Unmap<'_> {
	fn drop(&mut self) {
		let immediate = self.shared.immediate.lock();
		// SAFETY: this guards the one successful map of `raw`.
		unsafe { immediate.context.Unmap(self.raw, 0) };
	}
}

fn desc(width: u32, uses: BufferUses, mapped: bool) -> D3D11_BUFFER_DESC {
	let (bind, misc) = buffer_flags(uses);
	D3D11_BUFFER_DESC {
		ByteWidth:           width,
		Usage:               if mapped {
			D3D11_USAGE_DYNAMIC
		} else {
			D3D11_USAGE_DEFAULT
		},
		BindFlags:           bind,
		CPUAccessFlags:      if mapped {
			D3D11_CPU_ACCESS_WRITE.0 as u32
		} else {
			0
		},
		MiscFlags:           misc,
		StructureByteStride: 0,
	}
}

/// Checks WARP's support for creating, viewing and mapping a raw storage
/// buffer. Only called before its immediate context is shared.
pub(super) fn supports_mapped_storage(
	device: &ID3D11Device1,
	context: &ID3D11DeviceContext1,
) -> bool {
	const WIDTH: u32 = 16;
	let desc = desc(WIDTH, BufferUses::STORAGE, true);
	let mut buffer = None;
	// SAFETY: complete description and valid out slot. A runtime that
	// does not allow CPU access with raw views can reject the descriptor.
	if unsafe { device.CreateBuffer(&desc, None, Some(&mut buffer)) }.is_err() {
		return false;
	}
	let Some(raw) = buffer else {
		return false;
	};
	let view = raw_view_desc(0, u64::from(WIDTH));
	let mut srv = None;
	// SAFETY: the view is wholly within the raw buffer and the context
	// belongs to this device. If the map succeeds it is always unmapped.
	unsafe {
		if device
			.CreateShaderResourceView(&raw, Some(&view), Some(&mut srv))
			.is_err()
			|| srv.is_none()
		{
			return false;
		}
		let mut mapping = D3D11_MAPPED_SUBRESOURCE::default();
		if context
			.Map(&raw, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapping))
			.is_err()
		{
			return false;
		}
		context.Unmap(&raw, 0);
		!mapping.pData.is_null()
	}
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
	let backing = if uniform && !shared.offsetting {
		Backing::Shadow(Arc::new(Mutex::new(vec![0; width as usize])))
	} else {
		let mut mapped = uniform || shared.mapped_storage;
		let mut raw = None;
		// SAFETY: complete description and valid out slot; no initial data.
		let create = |mapped, raw: &mut Option<ID3D11Buffer>| unsafe {
			shared
				.device
				.CreateBuffer(&desc(width, uses, mapped), None, Some(raw))
		};
		let result = create(mapped, &mut raw);
		let result = if !uniform
			&& mapped
			&& matches!(&result, Err(error) if matches!(error.code(), E_INVALIDARG | DXGI_ERROR_UNSUPPORTED))
		{
			mapped = false;
			raw = None;
			create(mapped, &mut raw)
		} else {
			result
		};
		let raw = shared.made(&format!("stream {name}"), result, raw)?;
		label(&raw, name);
		if mapped {
			Backing::Dynamic(raw)
		} else {
			Backing::Storage { raw, upload: Vec::new() }
		}
	};
	Ok(Stream { backing, size, shared: Arc::clone(shared) })
}

impl backend::Stream for Stream {
	fn write(&mut self, len: u64, fill: impl FnOnce(&mut [u8])) -> Result<(), Error> {
		self.shared.live()?;
		let len = len.min(self.size) as usize;
		match &mut self.backing {
			Backing::Shadow(shadow) => fill(&mut shadow.lock()[..len]),
			Backing::Storage { raw, upload } => {
				// Raw views address 4-byte words. The caller need not fill
				// the rest of its last word; those bytes are undefined.
				let end = len.next_multiple_of(4);
				if end > upload.len() {
					upload.try_reserve(end - upload.len()).map_err(|_| {
						Error::OutOfMemory(stencil_i18n::tr!(
							"error.stream_upload_bytes",
							end = end.to_string()
						))
					})?;
					upload.resize(end, 0);
				}
				fill(&mut upload[..len]);
				if end != 0 {
					let region = buffer_region(0, end as u32);
					let immediate = self.shared.immediate.lock();
					self.shared.live()?;
					// SAFETY: `upload` holds the whole region, which fits the
					// default buffer. The context copies it before returning
					// and orders the update with draws.
					unsafe {
						immediate.context.UpdateSubresource(
							&*raw,
							0,
							Some(&raw const region),
							upload.as_ptr().cast(),
							0,
							0,
						);
					}
				}
			},
			Backing::Dynamic(raw) => {
				let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
				let result = {
					let immediate = self.shared.immediate.lock();
					// SAFETY: a dynamic buffer mapped for writing; discard
					// renames it so earlier draws keep their contents.
					unsafe {
						immediate
							.context
							.Map(&*raw, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
					}
				};
				result.map_err(|error| self.shared.error("stream write", &error))?;
				let _unmap = Unmap { shared: &self.shared, raw };
				// SAFETY: the mapping holds at least `len` bytes and is
				// exclusive until `_unmap` drops, after `fill` is done.
				let bytes = unsafe { std::slice::from_raw_parts_mut(mapped.pData.cast::<u8>(), len) };
				fill(bytes);
			},
		}
		Ok(())
	}
}
