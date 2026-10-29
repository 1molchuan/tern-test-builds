//! GPU errors without panics.
//!
//! wgpu panics on an error nothing handles: a window that ran out of GPU
//! memory as it opened took the whole app down. An [`ErrorScope`] catches
//! the out-of-memory and validation errors of a stretch of work on the
//! calling thread (a window's setup), so its caller can give up on that work
//! alone; every other error reaches the device's
//! uncaptured-error handler ([`Uncaptured`]), which logs it.

use std::sync::{
	Arc,
	atomic::{AtomicU64, Ordering},
};

use crate::{Error, Gpu};

/// Catches the device's out-of-memory and validation errors on this thread
/// from [`Gpu::error_scope`] until [`Self::end`], which returns the first
/// one.
///
/// Scopes nest: an error goes to the innermost, and dropping one
/// without ending it drops its errors. The browser reports scopes' errors
/// asynchronously, so there it catches none.
#[must_use = "an error scope reports its errors only when ended"]
#[derive(Debug)]
pub struct ErrorScope {
	/// Catches validation errors. Pushed after `memory`, so declared (and
	/// dropped) before it: wgpu panics when scopes pop out of order.
	#[cfg(not(target_arch = "wasm32"))]
	validation: wgpu::ErrorScopeGuard,
	/// Catches out-of-memory errors.
	#[cfg(not(target_arch = "wasm32"))]
	memory:     wgpu::ErrorScopeGuard,
	/// The device's uncaptured errors.
	uncaptured: Arc<Uncaptured>,
	/// Their out-of-memory count as the scope began.
	before:     u64,
}

impl Gpu {
	/// Begins catching the device's out-of-memory and validation errors on
	/// this thread ([`ErrorScope`]).
	pub fn error_scope(&self) -> ErrorScope {
		#[cfg(not(target_arch = "wasm32"))]
		let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
		#[cfg(not(target_arch = "wasm32"))]
		let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
		ErrorScope {
			#[cfg(not(target_arch = "wasm32"))]
			validation,
			#[cfg(not(target_arch = "wasm32"))]
			memory,
			uncaptured: Arc::clone(&self.uncaptured),
			before: self.uncaptured.out_of_memory.load(Ordering::Relaxed),
		}
	}
}

impl ErrorScope {
	/// Stops catching and returns the first error caught:
	/// [`Error::OutOfMemory`] before [`Error::Gpu`] (validation). Work on
	/// other threads meanwhile (the pipelines a renderer builds in
	/// parallel) is outside the scope: their errors are logged, and running
	/// out of memory there counts here too.
	///
	/// # Errors
	/// The error caught.
	pub fn end(self) -> Result<(), Error> {
		#[cfg(not(target_arch = "wasm32"))]
		{
			let validation = resolved(self.validation.pop());
			let memory = resolved(self.memory.pop());
			if let Some(error) = memory.or(validation) {
				return Err(caught(error));
			}
		}
		if self.uncaptured.out_of_memory.load(Ordering::Relaxed) > self.before {
			return Err(Error::OutOfMemory("on another thread (logged)".to_owned()));
		}
		Ok(())
	}
}

/// What a popped scope caught: wgpu-core answers natively at once, so one
/// poll resolves it.
#[cfg(not(target_arch = "wasm32"))]
fn resolved(pop: impl Future<Output = Option<wgpu::Error>>) -> Option<wgpu::Error> {
	let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
	match std::pin::pin!(pop).poll(&mut cx) {
		std::task::Poll::Ready(error) => error,
		std::task::Poll::Pending => None,
	}
}

/// `error` as this crate reports it.
fn caught(error: wgpu::Error) -> Error {
	match error {
		wgpu::Error::OutOfMemory { source } => Error::OutOfMemory(source.to_string()),
		wgpu::Error::Validation { description, .. } | wgpu::Error::Internal { description, .. } => {
			Error::Gpu(description)
		},
	}
}

/// The state of the device's uncaptured-error handler: wgpu calls
/// [`Self::log`] for every error no [`ErrorScope`] caught, on the thread
/// that raised it.
#[derive(Debug, Default)]
pub struct Uncaptured {
	/// Out-of-memory errors so far ([`ErrorScope::end`] reads them).
	out_of_memory: AtomicU64,
	/// The last error logged, and how many times in a row it came.
	last:          parking_lot::Mutex<(String, u64)>,
}

impl Uncaptured {
	/// Logs `error` where wgpu would panic. One that repeats (a resource
	/// that failed to allocate, used again every frame) is logged as it
	/// first comes and then at each power of two of its run.
	pub(crate) fn log(&self, error: wgpu::Error) {
		let error = caught(error);
		if matches!(error, Error::OutOfMemory(_)) {
			self.out_of_memory.fetch_add(1, Ordering::Relaxed);
		}
		let message = error.to_string();
		let mut last = self.last.lock();
		if last.0 == message {
			last.1 += 1;
		} else {
			*last = (message, 1);
		}
		if last.1.is_power_of_two() {
			tracing::error!(repeats = last.1, error = %last.0, "uncaptured gpu error");
		}
	}
}

#[cfg(test)]
mod tests {
	use crate::{Error, Gpu};

	/// A buffer no usage allows: a validation error as it is created.
	fn invalid_buffer(gpu: &Gpu) -> wgpu::Buffer {
		gpu.device.create_buffer(&wgpu::BufferDescriptor {
			label:              Some("no usage"),
			size:               4,
			usage:              wgpu::BufferUsages::empty(),
			mapped_at_creation: false,
		})
	}

	#[test]
	fn a_scope_returns_the_errors_of_its_own_work_only() {
		let gpu = Gpu::new().unwrap();
		let outer = gpu.error_scope();
		let inner = gpu.error_scope();
		let _invalid = invalid_buffer(&gpu);
		assert!(matches!(inner.end(), Err(Error::Gpu(_))));
		// A window opened during another's setup fails alone.
		assert!(outer.end().is_ok());
		let clean = gpu.error_scope();
		let _valid = gpu.device.create_buffer(&wgpu::BufferDescriptor {
			label:              Some("valid"),
			size:               4,
			usage:              wgpu::BufferUsages::COPY_DST,
			mapped_at_creation: false,
		});
		assert!(clean.end().is_ok());
	}

	#[test]
	fn a_dropped_scope_drops_its_errors_and_pops_in_order() {
		let gpu = Gpu::new().unwrap();
		let outer = gpu.error_scope();
		{
			let _dropped = gpu.error_scope();
			let _invalid = invalid_buffer(&gpu);
		}
		assert!(outer.end().is_ok());
	}

	#[test]
	fn uncaptured_errors_are_logged_instead_of_panicking() {
		let gpu = Gpu::new().unwrap();
		for _ in 0..3 {
			let _invalid = invalid_buffer(&gpu);
		}
		gpu.wait_idle();
	}
}
