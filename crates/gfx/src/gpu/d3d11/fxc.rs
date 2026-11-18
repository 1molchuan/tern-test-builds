//! FXC, the system's HLSL compiler (`D3DCompile` of `d3dcompiler_47.dll`),
//! with its output kept in memory for the process and on disk between
//! launches ([`cache::key`]).
//!
//! The library comes from the system folder only: another program's
//! compiler on `PATH` is never loaded (a `dxcompiler.dll` found that way
//! crashed the process under wgpu).

use std::{
	ffi::{CString, c_void},
	sync::{Arc, OnceLock},
};

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use windows::{
	Win32::{
		Foundation::HMODULE,
		Graphics::Direct3D::{Fxc::D3DCOMPILE_ENABLE_STRICTNESS, ID3DBlob},
		System::LibraryLoader::{
			GetModuleFileNameW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
		},
	},
	core::{HRESULT, PCSTR, s, w},
};

use super::{cache, hlsl::Hlsl};
use crate::gpu::cache::Key;

/// `D3DCompile`, with the include handler and macros it is never given as
/// plain pointers.
type D3DCompile = unsafe extern "system" fn(
	source: *const c_void,
	len: usize,
	name: PCSTR,
	defines: *const c_void,
	include: *mut c_void,
	entry: PCSTR,
	target: PCSTR,
	flags1: u32,
	flags2: u32,
	code: *mut Option<ID3DBlob>,
	errors: *mut Option<ID3DBlob>,
) -> HRESULT;

/// What FXC compiles with: the flags wgpu-hal used.
const FLAGS: u32 = D3DCOMPILE_ENABLE_STRICTNESS;

/// The loaded compiler.
#[derive(Debug)]
struct Fxc {
	compile:  D3DCompile,
	/// Its path, size and date: part of every cache key.
	identity: String,
}

impl Fxc {
	/// `D3DCompile` of the system's `d3dcompiler_47.dll`.
	fn load() -> Result<Self, String> {
		// SAFETY: a plain library load restricted to the system folder; the
		// module stays loaded for the process (it is never freed).
		let module =
			unsafe { LoadLibraryExW(w!("d3dcompiler_47.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
				.map_err(|e| format!("d3dcompiler_47.dll: {e}"))?;
		// SAFETY: `module` is loaded and the name is a static C string.
		let proc = unsafe { GetProcAddress(module, s!("D3DCompile")) }
			.ok_or_else(|| "d3dcompiler_47.dll has no D3DCompile".to_owned())?;
		// SAFETY: `D3DCompile` has this signature (d3dcompiler.h); the
		// blob out-parameters are nullable interface pointers, which
		// `Option<ID3DBlob>` is.
		let compile =
			unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, D3DCompile>(proc) };
		Ok(Self { compile, identity: identity(module) })
	}

	/// The DXBC of `hlsl`'s entry point for `profile`.
	fn compile(&self, hlsl: &Hlsl, profile: &str) -> Result<Vec<u8>, String> {
		let entry = CString::new(hlsl.entry.as_str()).map_err(|e| e.to_string())?;
		let profile = CString::new(profile).map_err(|e| e.to_string())?;
		let mut code = None;
		let mut errors = None;
		// SAFETY: the source, entry and profile outlive the call, which
		// reads `len` bytes of the source; no macros or include handler;
		// the out-parameters are valid `Option<ID3DBlob>` slots.
		let result = unsafe {
			(self.compile)(
				hlsl.source.as_ptr().cast(),
				hlsl.source.len(),
				PCSTR::null(),
				std::ptr::null(),
				std::ptr::null_mut(),
				PCSTR(entry.as_ptr().cast()),
				PCSTR(profile.as_ptr().cast()),
				FLAGS,
				0,
				&raw mut code,
				&raw mut errors,
			)
		};
		match (result.ok(), code) {
			(Ok(()), Some(code)) => Ok(bytes(&code).to_vec()),
			(result, _) => {
				let message = errors.as_ref().map_or_else(String::new, |errors| {
					String::from_utf8_lossy(bytes(errors))
						.trim_end_matches('\0')
						.to_owned()
				});
				let code = result.err().map_or_else(String::new, |e| e.to_string());
				Err(format!("FXC: {code} {message}"))
			},
		}
	}
}

/// The bytes `blob` holds.
fn bytes(blob: &ID3DBlob) -> &[u8] {
	// SAFETY: a blob owns `GetBufferSize` bytes at `GetBufferPointer` for
	// as long as it lives, which the borrow ties the slice to.
	unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) }
}

/// What tells this compiler from another: its file's path, size and date.
fn identity(module: HMODULE) -> String {
	let mut path = [0_u16; 1024];
	// SAFETY: `module` is loaded; the call writes at most `path.len()`
	// UTF-16 units and returns how many.
	let len = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
	let path = String::from_utf16_lossy(&path[..len.min(path.len())]);
	match std::fs::metadata(&path) {
		Ok(meta) => format!("{path} {} {:?}", meta.len(), meta.modified().ok()),
		Err(_) => path,
	}
}

/// A stage's bytecode once compiled, shared by every pipeline using it.
type Compiled = Arc<OnceLock<Result<Arc<[u8]>, String>>>;

/// Compiles stages once per process and once per cache folder: pipelines
/// built at once on several threads that share a stage wait for one
/// compile of it.
#[derive(Debug, Default)]
pub(super) struct Compiler {
	fxc:      OnceLock<Result<Fxc, String>>,
	compiled: Mutex<FxHashMap<Key, Compiled>>,
}

impl Compiler {
	/// The DXBC of `hlsl` for `profile`, from memory, the cache folder
	/// ([`crate::set_shader_cache`]) or FXC.
	pub(super) fn bytecode(&self, hlsl: &Hlsl, profile: &str) -> Result<Arc<[u8]>, String> {
		let fxc = self
			.fxc
			.get_or_init(Fxc::load)
			.as_ref()
			.map_err(Clone::clone)?;
		let key = cache::key(&hlsl.source, &hlsl.entry, profile, FLAGS, &fxc.identity);
		let cell = Arc::clone(self.compiled.lock().entry(key).or_default());
		cell
			.get_or_init(|| {
				let dir = crate::gpu::cache::dir();
				if let Some(code) = dir.and_then(|dir| cache::load(key, dir)) {
					return Ok(code.into());
				}
				let _span = tracing::debug_span!("fxc", entry = %hlsl.entry, profile).entered();
				let code = fxc.compile(hlsl, profile)?;
				if let Some(dir) = dir {
					key.store(dir, &code);
				}
				Ok(code.into())
			})
			.clone()
	}
}
