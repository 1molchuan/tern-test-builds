//! The graphics device Media Foundation decodes and converts frames on, and
//! reading them back from it.

use std::{ffi::c_void, ptr, slice};

use windows::{
	Win32::{
		Foundation::{E_INVALIDARG, E_POINTER, HMODULE},
		Graphics::{
			Direct3D::D3D_DRIVER_TYPE_HARDWARE,
			Direct3D11::{
				D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
				D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
				D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice,
				ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
			},
			Dxgi::Common::{
				DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM, DXGI_SAMPLE_DESC,
			},
		},
	},
	core::{Error, GUID, Interface, Result},
};

use super::{Area, ComPtr, MfLibs};

/// A texture the CPU can read, kept from frame to frame.
struct Staging {
	texture: ID3D11Texture2D,
	width:   u32,
	height:  u32,
	format:  DXGI_FORMAT,
}

pub(super) struct Gpu {
	device:  ID3D11Device,
	context: ID3D11DeviceContext,
	staging: Option<Staging>,
	/// The `IMFDXGIDeviceManager` the reader takes the device from.
	manager: ComPtr,
}

impl Gpu {
	/// A device that decodes video; an error where there is none (a virtual
	/// machine, a remote session, a driver without video).
	pub(super) fn new(libs: &MfLibs) -> Result<Self> {
		let (mut device, mut context) = (None, None);
		// SAFETY: the default adapter, no software module, the SDK version of
		// these bindings; the out pointers are valid.
		unsafe {
			D3D11CreateDevice(
				None,
				D3D_DRIVER_TYPE_HARDWARE,
				HMODULE::default(),
				D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
				None,
				D3D11_SDK_VERSION,
				Some(&raw mut device),
				None,
				Some(&raw mut context),
			)
		}?;
		let (Some(device), Some(context)) = (device, context) else {
			return Err(Error::from_hresult(E_POINTER));
		};
		// Media Foundation's threads use the device beside this one.
		let shared: ID3D11Multithread = context.cast()?;
		// SAFETY: a plain call on a live interface.
		let _ = unsafe { shared.SetMultithreadProtected(true) };
		let manager = libs.device_manager(device.as_raw())?;
		Ok(Self { device, context, staging: None, manager })
	}

	pub(super) const fn manager(&self) -> &ComPtr {
		&self.manager
	}

	/// Hands `read` the rows of `area` in a BGRA `texture`'s subresource
	/// `index`, and the bytes from one row to the next.
	///
	/// # Safety
	/// `texture` must point to an `ID3D11Texture2D` of this device.
	pub(super) unsafe fn read<R>(
		&mut self,
		texture: &ComPtr,
		index: u32,
		area: Area,
		read: impl FnOnce(&[u8], usize) -> R,
	) -> Result<R> {
		let raw = texture.as_ptr();
		// SAFETY: the caller's promise.
		let texture = unsafe { ID3D11Texture2D::from_raw_borrowed(&raw) }
			.ok_or_else(|| Error::from_hresult(E_POINTER))?;
		let mut desc = D3D11_TEXTURE2D_DESC::default();
		// SAFETY: `desc` is a valid out pointer.
		unsafe { texture.GetDesc(&raw mut desc) };
		if ![DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM].contains(&desc.Format)
			|| area.x + area.width > desc.Width
			|| area.y + area.height > desc.Height
		{
			return Err(Error::new(E_INVALIDARG, "unexpected video texture"));
		}
		let staging = self.staging(area.width, area.height, desc.Format)?;
		let part = D3D11_BOX {
			left:   area.x,
			top:    area.y,
			front:  0,
			right:  area.x + area.width,
			bottom: area.y + area.height,
			back:   1,
		};
		let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
		// SAFETY: `part` lies in the source and is the size of the staging
		// texture, which has its format and can be mapped for reading.
		unsafe {
			self.context.CopySubresourceRegion(
				&staging,
				0,
				0,
				0,
				0,
				texture,
				index,
				Some(&raw const part),
			);
			self
				.context
				.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))?;
		}
		let stride = mapped.RowPitch as usize;
		// SAFETY: a mapped texture holds `RowPitch` bytes for each row until it
		// is unmapped below; the slice is gone by then.
		let out = read(
			unsafe { slice::from_raw_parts(mapped.pData.cast::<u8>(), stride * area.height as usize) },
			stride,
		);
		// SAFETY: mapped above.
		unsafe { self.context.Unmap(&staging, 0) };
		Ok(out)
	}

	fn staging(&mut self, width: u32, height: u32, format: DXGI_FORMAT) -> Result<ID3D11Texture2D> {
		if let Some(kept) = &self.staging
			&& (kept.width, kept.height, kept.format) == (width, height, format)
		{
			return Ok(kept.texture.clone());
		}
		let desc = D3D11_TEXTURE2D_DESC {
			Width:          width,
			Height:         height,
			MipLevels:      1,
			ArraySize:      1,
			Format:         format,
			SampleDesc:     DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
			Usage:          D3D11_USAGE_STAGING,
			BindFlags:      0,
			CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
			MiscFlags:      0,
		};
		let mut texture = None;
		// SAFETY: a complete description, no initial data, a valid out pointer.
		unsafe {
			self
				.device
				.CreateTexture2D(&raw const desc, None, Some(&raw mut texture))
		}?;
		let texture = texture.ok_or_else(|| Error::from_hresult(E_POINTER))?;
		self.staging = Some(Staging { texture: texture.clone(), width, height, format });
		Ok(texture)
	}
}

/// The texture behind an `IMFMediaBuffer` and its subresource; `None` for one
/// in main memory.
pub(super) fn texture_of(buffer: &ComPtr) -> Option<(ComPtr, u32)> {
	const IMF_DXGI_BUFFER: GUID = GUID::from_u128(0xe717_4cfa_1c9e_48b1_8866_6262_26bf_c258);
	let dxgi = buffer.query(&IMF_DXGI_BUFFER)?;
	// SAFETY: slot 3 of `IMFDXGIBuffer` is `GetResource`.
	let resource: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
		unsafe { std::mem::transmute(dxgi.vtable_entry(3)) };
	// SAFETY: slot 4 of `IMFDXGIBuffer` is `GetSubresourceIndex`.
	let index: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 =
		unsafe { std::mem::transmute(dxgi.vtable_entry(4)) };
	let mut texture = ptr::null_mut();
	let mut at = 0u32;
	// SAFETY: a live `IMFDXGIBuffer`, and writable out pointers.
	let found = unsafe {
		resource(dxgi.as_ptr(), &ID3D11Texture2D::IID, &raw mut texture) >= 0
			&& index(dxgi.as_ptr(), &raw mut at) >= 0
	};
	let texture = ComPtr::new(texture)?;
	found.then_some((texture, at))
}
