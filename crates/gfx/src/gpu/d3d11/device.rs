//! The device ([`Device`]): what every handle of it shares ([`Shared`]),
//! writes, readback, submission and device removal.

use std::sync::{
	Arc,
	atomic::{AtomicBool, Ordering},
};

use parking_lot::Mutex;
use windows::{
	Win32::{
		Foundation::{E_OUTOFMEMORY, HWND},
		Graphics::{
			Direct3D11::{
				D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
				D3D11_MESSAGE, D3D11_MESSAGE_SEVERITY_CORRUPTION, D3D11_MESSAGE_SEVERITY_ERROR,
				D3D11_MESSAGE_SEVERITY_WARNING, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
				ID3D11Device1, ID3D11InfoQueue,
			},
			Dxgi::{
				Common::DXGI_SAMPLE_DESC, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED,
				DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR,
				DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
				DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter1, IDXGIAdapter3, IDXGIFactory2,
			},
		},
	},
	core::{HRESULT, Interface},
};

use super::{
	Direct3D11,
	commands::Commands,
	context::Immediate,
	fxc::Compiler,
	pipeline::{self, Layout, Pipeline, Shader},
	resources::{self, Bindings, Buffer, Sampler, Texture},
	stopwatch::Stopwatch,
	stream::{self, Stream},
	surface::{self, Drawable, Surface},
};
use crate::gpu::{
	backend,
	faults::Faults,
	types::{
		Bind, BufferDesc, BufferUses, Caps, Error, LayoutDesc, PipelineDesc, SamplerDesc,
		SurfaceTarget, TextureDesc, TextureWrite,
	},
};

/// The errors that mean the device is gone, each with what it means.
const REMOVALS: [(HRESULT, &str); 4] = [
	(DXGI_ERROR_DEVICE_REMOVED, "the GPU was removed, disabled or its driver updated"),
	(DXGI_ERROR_DEVICE_HUNG, "the GPU hung on badly formed or too long work"),
	(DXGI_ERROR_DEVICE_RESET, "the GPU was reset by badly formed work"),
	(DXGI_ERROR_DRIVER_INTERNAL_ERROR, "the driver failed"),
];

/// What a device and every resource of it share.
#[derive(Debug)]
pub(super) struct Shared {
	pub device:     ID3D11Device1,
	pub adapter:    IDXGIAdapter1,
	/// The factory of `adapter`, which makes swapchains for it.
	pub factory:    IDXGIFactory2,
	pub immediate:  Mutex<Immediate>,
	pub caps:       Caps,
	/// The driver binds windows of constant buffers
	/// (`*SetConstantBuffers1`).
	pub offsetting: bool,
	/// Presents may tear (`DXGI_FEATURE_PRESENT_ALLOW_TEARING`).
	pub tearing:    bool,
	pub faults:     Arc<Faults>,
	pub compiler:   Compiler,
	/// The debug layer's messages, under validation.
	pub messages:   Option<ID3D11InfoQueue>,
	lost:           AtomicBool,
	reason:         Mutex<Option<String>>,
}

impl Shared {
	/// A device's shared state.
	pub(super) fn new(
		device: ID3D11Device1,
		adapter: IDXGIAdapter1,
		factory: IDXGIFactory2,
		immediate: Immediate,
		caps: Caps,
		features: [bool; 2],
		faults: Arc<Faults>,
		messages: Option<ID3D11InfoQueue>,
	) -> Self {
		let [offsetting, tearing] = features;
		Self {
			device,
			adapter,
			factory,
			immediate: Mutex::new(immediate),
			caps,
			offsetting,
			tearing,
			faults,
			compiler: Compiler::default(),
			messages,
			lost: AtomicBool::new(false),
			reason: Mutex::new(None),
		}
	}

	/// The error of `what` failing with `error`; a removal loses the
	/// device.
	pub(super) fn error(&self, what: &str, error: &windows::core::Error) -> Error {
		let code = error.code();
		if REMOVALS.iter().any(|(removal, _)| *removal == code) {
			self.lose();
			return Error::Gpu(format!("{what}: the Direct3D 11 device is lost ({error})"));
		}
		if code == E_OUTOFMEMORY {
			Error::OutOfMemory(format!("{what}: {error}"))
		} else {
			Error::Gpu(format!("{what}: {error}"))
		}
	}

	/// `made`, once `result` says the call that filled it succeeded.
	pub(super) fn made<T>(
		&self,
		what: &str,
		result: windows::core::Result<()>,
		made: Option<T>,
	) -> Result<T, Error> {
		result.map_err(|error| self.error(what, &error))?;
		made.ok_or_else(|| Error::Gpu(format!("{what}: the driver returned nothing")))
	}

	/// Raises `what` failing with `error`, where no caller takes an error
	/// (a removal is raised once, as it loses the device).
	pub(super) fn raise(&self, what: &str, error: &windows::core::Error) {
		let error = self.error(what, error);
		if !self.gone() {
			self.faults.raise(error);
		}
	}

	/// Whether the device is known lost.
	pub(super) fn gone(&self) -> bool {
		self.lost.load(Ordering::Acquire)
	}

	/// An error once the device is lost: every call returns at once.
	pub(super) fn live(&self) -> Result<(), Error> {
		if self.gone() {
			return Err(Error::Gpu("the Direct3D 11 device is lost".to_owned()));
		}
		Ok(())
	}

	/// Marks the device lost, with the reason the system gives, and raises
	/// it once.
	pub(super) fn lose(&self) {
		if self.lost.swap(true, Ordering::AcqRel) {
			return;
		}
		// SAFETY: a device method, free-threaded.
		let reason = match unsafe { self.device.GetDeviceRemovedReason() } {
			Ok(()) => "no reason given".to_owned(),
			Err(error) => {
				let meaning = REMOVALS
					.iter()
					.find(|(removal, _)| *removal == error.code())
					.map_or("", |(_, meaning)| meaning);
				format!("{meaning} ({error})")
			},
		};
		tracing::error!(%reason, "Direct3D 11 device lost");
		self
			.faults
			.raise(Error::Gpu(format!("the Direct3D 11 device is lost: {reason}")));
		*self.reason.lock() = Some(reason);
	}

	/// Logs what the debug layer said since the last call.
	fn log_messages(&self) {
		let Some(queue) = &self.messages else {
			return;
		};
		// SAFETY: the info queue of this device; each message is read into a
		// buffer of the size the first call reports, aligned for the
		// message struct.
		unsafe {
			for index in 0..queue.GetNumStoredMessages() {
				let mut len = 0_usize;
				if queue.GetMessage(index, None, &mut len).is_err() || len == 0 {
					continue;
				}
				let mut storage = vec![0_u64; len.div_ceil(8)];
				let message = storage.as_mut_ptr().cast::<D3D11_MESSAGE>();
				if queue.GetMessage(index, Some(message), &mut len).is_err() {
					continue;
				}
				let message = &*message;
				let text =
					std::slice::from_raw_parts(message.pDescription, message.DescriptionByteLength);
				let text = String::from_utf8_lossy(text);
				let text = text.trim_end_matches('\0');
				let severity = message.Severity;
				if severity == D3D11_MESSAGE_SEVERITY_CORRUPTION
					|| severity == D3D11_MESSAGE_SEVERITY_ERROR
				{
					tracing::error!(target: "d3d11", "{text}");
				} else if severity == D3D11_MESSAGE_SEVERITY_WARNING {
					tracing::warn!(target: "d3d11", "{text}");
				} else {
					tracing::debug!(target: "d3d11", "{text}");
				}
			}
			queue.ClearStoredMessages();
		}
	}
}

/// An open device. Cloning is the front's: it shares one.
#[derive(Debug)]
pub struct Device(pub(super) Arc<Shared>);

impl Device {
	/// Replays `commands` and presents `present`, under the context's lock.
	fn run(
		&self,
		commands: impl IntoIterator<Item = Commands>,
		present: Option<Drawable>,
	) -> Result<(), Error> {
		let shared = &*self.0;
		let mut guard = shared.immediate.lock();
		let immediate = &mut *guard;
		if shared.gone() {
			return Ok(());
		}
		immediate.stamps.poll(&immediate.context, false);
		for commands in commands {
			immediate.replay(shared, &commands);
		}
		immediate.stamps.close(&immediate.context);
		match present {
			Some(drawable) => surface::present(shared, &drawable)?,
			// SAFETY: hands the replayed work to the GPU.
			None => unsafe { immediate.context.Flush() },
		}
		shared.log_messages();
		Ok(())
	}
}

impl backend::Device<Direct3D11> for Device {
	fn caps(&self) -> Caps {
		self.0.caps
	}

	fn texture(&self, desc: &TextureDesc<'_>) -> Result<Texture, Error> {
		resources::texture(&self.0, desc)
	}

	fn sampler(&self, desc: &SamplerDesc<'_>) -> Result<Sampler, Error> {
		resources::sampler(&self.0, desc)
	}

	fn buffer(&self, desc: &BufferDesc<'_>, contents: Option<&[u8]>) -> Result<Buffer, Error> {
		resources::buffer(&self.0, desc, contents)
	}

	fn stream(&self, label: &str, size: u64, uses: BufferUses) -> Result<Stream, Error> {
		stream::stream(&self.0, label, size, uses)
	}

	fn shader(&self, label: &str, wgsl: &str) -> Result<Shader, Error> {
		self.0.live()?;
		pipeline::shader(label, wgsl)
	}

	fn layout(&self, desc: &LayoutDesc<'_>) -> Result<Layout, Error> {
		self.0.live()?;
		pipeline::layout(desc)
	}

	fn pipeline(&self, desc: &PipelineDesc<'_, Direct3D11>) -> Result<Pipeline, Error> {
		pipeline::pipeline(&self.0, desc)
	}

	fn bindings(
		&self,
		layout: &Layout,
		group: u32,
		binds: &[Bind<'_, Direct3D11>],
	) -> Result<Bindings, Error> {
		resources::bindings(&self.0, layout, group, binds)
	}

	fn write_texture(
		&self,
		texture: &Texture,
		to: &TextureWrite,
		texels: &[u8],
	) -> Result<(), Error> {
		self.0.live()?;
		let [width, height] = to.size;
		let row = u64::from(width) * u64::from(texture.0.texel);
		let needed = u64::from(height.saturating_sub(1)) * u64::from(to.stride) + row;
		if (texels.len() as u64) < needed || u64::from(to.stride) < row {
			return Err(Error::Gpu(format!(
				"texture write: {} bytes for {width}x{height} texels",
				texels.len()
			)));
		}
		let region = D3D11_BOX {
			left:   to.at[0],
			top:    to.at[1],
			front:  0,
			right:  to.at[0] + width,
			bottom: to.at[1] + height,
			back:   1,
		};
		let immediate = self.0.immediate.lock();
		// SAFETY: the region lies in the texture (the front checks it) and
		// `texels` holds every row of it at `stride`; the call copies them.
		unsafe {
			immediate.context.UpdateSubresource(
				&texture.0.raw,
				texture.subresource(to.mip, to.layer),
				Some(&raw const region),
				texels.as_ptr().cast(),
				to.stride,
				0,
			);
		}
		Ok(())
	}

	fn write_buffer(&self, buffer: &Buffer, offset: u64, bytes: &[u8]) -> Result<(), Error> {
		self.0.live()?;
		if let Some(max) = &buffer.0.max_index {
			max.fetch_max(resources::largest_index(bytes), Ordering::Relaxed);
		}
		let start = offset as usize;
		let end = start + bytes.len();
		let immediate = self.0.immediate.lock();
		if let Some(shadow) = &buffer.0.shadow {
			let mut shadow = shadow.lock();
			let Some(range) = shadow.get_mut(start..end) else {
				return Err(Error::Gpu("buffer write past the buffer".to_owned()));
			};
			range.copy_from_slice(bytes);
			if let Some(raw) = &buffer.0.raw {
				// SAFETY: the shadow holds the whole constant buffer (its
				// width), which the call copies.
				unsafe {
					immediate
						.context
						.UpdateSubresource(raw, 0, None, shadow.as_ptr().cast(), 0, 0);
				}
			}
			return Ok(());
		}
		let Some(raw) = &buffer.0.raw else {
			return Ok(());
		};
		if end as u64 > buffer.0.size {
			return Err(Error::Gpu("buffer write past the buffer".to_owned()));
		}
		let region = D3D11_BOX {
			left:   start as u32,
			top:    0,
			front:  0,
			right:  end as u32,
			bottom: 1,
			back:   1,
		};
		// SAFETY: the region lies in the buffer and `bytes` holds it; the
		// call copies them.
		unsafe {
			immediate.context.UpdateSubresource(
				raw,
				0,
				Some(&raw const region),
				bytes.as_ptr().cast(),
				0,
				0,
			);
		}
		Ok(())
	}

	fn commands(&self) -> Result<Commands, Error> {
		self.0.live()?;
		Ok(Commands::default())
	}

	fn submit(
		&self,
		commands: impl IntoIterator<Item = Commands>,
		present: Option<Drawable>,
	) -> Result<(), Error> {
		self.run(commands, present)
	}

	fn read_texture(&self, texture: &Texture, rect: [u32; 4]) -> Result<Vec<u8>, Error> {
		self.0.live()?;
		let [x, y, width, height] = rect;
		let inner = &texture.0;
		let desc = D3D11_TEXTURE2D_DESC {
			Width:          width,
			Height:         height,
			MipLevels:      1,
			ArraySize:      1,
			Format:         inner.format,
			SampleDesc:     DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
			Usage:          D3D11_USAGE_STAGING,
			BindFlags:      0,
			CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
			MiscFlags:      0,
		};
		let mut staging = None;
		// SAFETY: a complete description and a valid out slot.
		let result = unsafe {
			self
				.0
				.device
				.CreateTexture2D(&desc, None, Some(&mut staging))
		};
		let staging = self.0.made("readback", result, staging)?;
		let region = D3D11_BOX {
			left:   x,
			top:    y,
			front:  0,
			right:  x + width,
			bottom: y + height,
			back:   1,
		};
		let row = width as usize * inner.texel as usize;
		let mut texels = vec![0; row * height as usize];
		let immediate = self.0.immediate.lock();
		let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
		// SAFETY: the region lies in mip 0 of the texture (the front checks
		// it); mapping for reading waits for the copy.
		let result = unsafe {
			immediate.context.CopySubresourceRegion(
				&staging,
				0,
				0,
				0,
				0,
				&inner.raw,
				0,
				Some(&raw const region),
			);
			immediate
				.context
				.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
		};
		result.map_err(|error| self.0.error("readback", &error))?;
		for (line, out) in texels.chunks_exact_mut(row.max(1)).enumerate() {
			// SAFETY: the mapping holds `height` rows of at least `row`
			// bytes, `RowPitch` apart.
			let source = unsafe {
				std::slice::from_raw_parts(
					mapped
						.pData
						.cast::<u8>()
						.add(line * mapped.RowPitch as usize),
					row,
				)
			};
			out.copy_from_slice(source);
		}
		// SAFETY: the texture mapped above.
		unsafe { immediate.context.Unmap(&staging, 0) };
		Ok(texels)
	}

	fn stopwatch(&self, laps: u32) -> Option<Stopwatch> {
		Some(Stopwatch::new(laps))
	}

	fn wait(&self) {
		let mut immediate = self.0.immediate.lock();
		if !self.0.gone() {
			immediate.wait(&self.0);
		}
	}

	fn lost(&self) -> bool {
		if self.0.gone() {
			return true;
		}
		// SAFETY: a device method, free-threaded.
		if unsafe { self.0.device.GetDeviceRemovedReason() }.is_err() {
			self.0.lose();
			return true;
		}
		false
	}

	fn lost_reason(&self) -> Option<String> {
		self.0.reason.lock().clone()
	}

	fn allocated(&self) -> Option<u64> {
		let adapter = self.0.adapter.cast::<IDXGIAdapter3>().ok()?;
		let mut total = 0;
		for group in [DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL] {
			let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
			// SAFETY: node 0 of the adapter and a valid out struct.
			unsafe { adapter.QueryVideoMemoryInfo(0, group, &mut info) }.ok()?;
			total += info.CurrentUsage;
		}
		Some(total)
	}

	unsafe fn surface(&self, target: SurfaceTarget) -> Result<Surface, Error> {
		let SurfaceTarget::Hwnd(hwnd) = target;
		self
			.0
			.live()
			.map_err(|error| Error::CreateSurface(error.to_string()))?;
		Ok(Surface::new(&self.0, HWND(hwnd.get() as *mut _)))
	}
}
