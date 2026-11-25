//! Apple systems: each thread that ran since the last turn is suspended
//! (Mach `thread_suspend`), its registers read (`thread_get_state`) and its
//! frame-pointer chain walked within its stack, then it runs on. Apple's
//! ABIs keep frame pointers on arm64 and x86-64, so the chain covers system
//! code too.
//!
//! While a thread is suspended the sampler calls nothing that could wait on
//! it (no allocation, lock or log): only Mach calls and plain reads of the
//! suspended stack, bounded by the mapped memory around its stack pointer
//! (`mach_vm_region`) within the stack pthreads gave it: the extent pthreads
//! reports alone can reach pages never mapped (the main thread's, sized by
//! the stack limit).

use std::{
	ffi::{CStr, c_int},
	io,
	mem::MaybeUninit,
};

use libc::{kern_return_t, mach_msg_type_number_t, mach_port_t};

use super::{MAX_DEPTH, Samples, Symbol};

unsafe extern "C" {
	fn thread_suspend(thread: mach_port_t) -> kern_return_t;
	fn thread_resume(thread: mach_port_t) -> kern_return_t;
	fn thread_get_state(
		thread: mach_port_t,
		flavor: c_int,
		state: *mut u32,
		count: *mut mach_msg_type_number_t,
	) -> kern_return_t;
	fn mach_port_deallocate(task: mach_port_t, name: mach_port_t) -> kern_return_t;
	fn mach_vm_region(
		task: mach_port_t,
		address: *mut u64,
		size: *mut u64,
		flavor: c_int,
		info: *mut u32,
		count: *mut mach_msg_type_number_t,
		object_name: *mut mach_port_t,
	) -> kern_return_t;
	/// This task's port, set before any code runs and never changed.
	static mach_task_self_: mach_port_t;
}

/// `KERN_SUCCESS`.
const OK: kern_return_t = 0;

/// How many turns the thread list stays before it is read again.
const REFRESH: u32 = 16;

/// Return addresses saved by arm64e system code carry a pointer
/// authentication code above the address bits: masked off.
const ADDRESS_BITS: usize = (1 << 47) - 1;

/// The registers a walk starts from.
struct Regs {
	pc: usize,
	fp: usize,
	sp: usize,
}

/// `ARM_THREAD_STATE64`: x0–x28, fp, lr, sp, pc, cpsr and padding.
#[cfg(target_arch = "aarch64")]
fn regs(thread: mach_port_t) -> Option<Regs> {
	const FLAVOR: c_int = 6;
	let mut state = [0_usize; 34];
	let mut count = 68;
	// SAFETY: `state` holds `count` 32-bit words, the size of the flavor's
	// state, which the kernel fills.
	let kr = unsafe { thread_get_state(thread, FLAVOR, state.as_mut_ptr().cast(), &raw mut count) };
	(kr == OK).then(|| Regs { fp: state[29], sp: state[31], pc: state[32] })
}

/// `x86_THREAD_STATE64`: rax … r15, rip, rflags, cs, fs, gs.
#[cfg(target_arch = "x86_64")]
fn regs(thread: mach_port_t) -> Option<Regs> {
	const FLAVOR: c_int = 4;
	let mut state = [0_usize; 21];
	let mut count = 42;
	// SAFETY: as for arm64: `count` words, the flavor's state.
	let kr = unsafe { thread_get_state(thread, FLAVOR, state.as_mut_ptr().cast(), &raw mut count) };
	(kr == OK).then(|| Regs { fp: state[6], sp: state[7], pc: state[16] })
}

/// The calling thread's system id (`pthread_threadid_np`), which
/// `THREAD_IDENTIFIER_INFO` gives for the sampled ones.
pub fn current_tid() -> u64 {
	let mut tid = 0;
	// SAFETY: a null thread is the calling one; `tid` is writable.
	unsafe { libc::pthread_threadid_np(0, &raw mut tid) };
	tid
}

/// A thread the sampler knows.
struct Thread {
	/// Its port in this task.
	port:  mach_port_t,
	/// Its system id.
	tid:   u64,
	/// Its CPU time (ns) at the last turn.
	cpu:   u64,
	/// Its stack's extent, lowest address first: a walk reads only inside.
	stack: (usize, usize),
	/// Whether the last thread list named it.
	seen:  bool,
}

/// The sampler of this task's threads.
pub(super) struct Sampler {
	/// The threads known, with their ports (one reference each).
	threads: Vec<Thread>,
	/// Turns until the thread list is read again.
	refresh: u32,
	/// One walk's frames.
	frames:  [usize; MAX_DEPTH],
}

impl Sampler {
	/// A sampler of this task's threads.
	///
	/// # Errors
	/// Never on Apple systems.
	#[expect(clippy::unnecessary_wraps, reason = "the backend contract: other systems can fail")]
	pub(super) const fn new() -> io::Result<Self> {
		Ok(Self { threads: Vec::new(), refresh: 0, frames: [0; MAX_DEPTH] })
	}

	/// Takes the stack of every thread but the caller that ran since the
	/// last turn into `out`, naming threads seen for the first time.
	pub(super) fn sample(&mut self, out: &mut Samples) {
		if self.refresh == 0 {
			self.refresh = REFRESH;
			self.list(out);
		}
		self.refresh -= 1;
		let me = current_tid();
		for i in 0..self.threads.len() {
			let thread = &mut self.threads[i];
			if thread.tid == me {
				continue;
			}
			let Some(cpu) = extended(thread.port).map(|info| cpu_ns(&info)) else {
				continue;
			};
			if cpu == thread.cpu {
				continue;
			}
			thread.cpu = cpu;
			let (port, stack, tid) = (thread.port, thread.stack, thread.tid);
			let depth = walk_suspended(port, stack, &mut self.frames);
			out.push(tid, &self.frames[..depth]);
		}
	}

	/// Reads the task's thread list: new threads are added (named in
	/// `out`), gone ones dropped.
	fn list(&mut self, out: &mut Samples) {
		let mut list: libc::thread_act_array_t = std::ptr::null_mut();
		let mut count: mach_msg_type_number_t = 0;
		// SAFETY: `task_threads` fills `list` with `count` ports it allocates
		// in this task; both are writable.
		let kr = unsafe { libc::task_threads(task(), &raw mut list, &raw mut count) };
		if kr != OK || list.is_null() {
			return;
		}
		// SAFETY: the kernel wrote `count` ports at `list`.
		let ports = unsafe { std::slice::from_raw_parts(list, count as usize) };
		for thread in &mut self.threads {
			thread.seen = false;
		}
		for &port in ports {
			if let Some(known) = self.threads.iter_mut().find(|t| t.port == port) {
				known.seen = true;
				// One reference per port is enough.
				deallocate(port);
				continue;
			}
			match describe(port) {
				Some((tid, stack, cpu, name)) => {
					self
						.threads
						.push(Thread { port, tid, cpu, stack, seen: true });
					if !name.is_empty() {
						out.name(tid, name);
					}
				},
				None => deallocate(port),
			}
		}
		self.threads.retain(|thread| {
			if !thread.seen {
				deallocate(thread.port);
			}
			thread.seen
		});
		// SAFETY: `list` is the array `task_threads` allocated, `count` ports
		// long.
		unsafe {
			libc::vm_deallocate(task(), list.addr(), count as usize * size_of::<mach_port_t>());
		}
	}
}

impl Drop for Sampler {
	fn drop(&mut self) {
		for thread in &self.threads {
			deallocate(thread.port);
		}
	}
}

/// This task's port.
fn task() -> mach_port_t {
	// SAFETY: `mach_task_self_` is set before any code runs and never changes.
	unsafe { mach_task_self_ }
}

/// Drops this task's reference to `port`.
fn deallocate(port: mach_port_t) {
	// SAFETY: `port` is a name this task holds a reference to.
	unsafe { mach_port_deallocate(task(), port) };
}

/// Thread `port`'s extended info (CPU times, name); `None` once it ended.
fn extended(port: mach_port_t) -> Option<libc::thread_extended_info> {
	let mut info = MaybeUninit::<libc::thread_extended_info>::zeroed();
	let mut count = libc::THREAD_EXTENDED_INFO_COUNT;
	// SAFETY: `info` holds `count` words, the flavor's size.
	let kr = unsafe {
		libc::thread_info(
			port,
			libc::THREAD_EXTENDED_INFO.cast_unsigned(),
			info.as_mut_ptr().cast(),
			&raw mut count,
		)
	};
	// SAFETY: the kernel filled it.
	(kr == OK).then(|| unsafe { info.assume_init() })
}

/// The CPU time (ns, user and system) `info` reports.
const fn cpu_ns(info: &libc::thread_extended_info) -> u64 {
	info.pth_user_time.saturating_add(info.pth_system_time)
}

/// Thread `port`'s system id, stack extent, CPU time and name; `None` once
/// it ended.
fn describe(port: mach_port_t) -> Option<(u64, (usize, usize), u64, String)> {
	let mut ident = MaybeUninit::<libc::thread_identifier_info>::zeroed();
	let mut count = libc::THREAD_IDENTIFIER_INFO_COUNT;
	// SAFETY: as in `extended`, for the identifier flavor.
	let kr = unsafe {
		libc::thread_info(
			port,
			libc::THREAD_IDENTIFIER_INFO.cast_unsigned(),
			ident.as_mut_ptr().cast(),
			&raw mut count,
		)
	};
	if kr != OK {
		return None;
	}
	// SAFETY: the kernel filled it.
	let tid = unsafe { ident.assume_init() }.thread_id;
	// SAFETY: `port` names a thread of this task; for a thread pthreads did
	// not create, it answers null.
	let pthread = unsafe { libc::pthread_from_mach_thread_np(port) };
	let stack = if pthread == 0 {
		(0, 0)
	} else {
		// SAFETY: `pthread` is a live thread of this process (its port is
		// held); both only read its descriptor.
		let (top, size) = unsafe {
			(libc::pthread_get_stackaddr_np(pthread).addr(), libc::pthread_get_stacksize_np(pthread))
		};
		(top.saturating_sub(size), top)
	};
	let info = extended(port)?;
	// SAFETY: `pth_name` is a NUL-terminated C string the kernel wrote.
	let name = unsafe { CStr::from_ptr(info.pth_name.as_ptr()) }
		.to_string_lossy()
		.into_owned();
	Some((tid, stack, cpu_ns(&info), name))
}

/// Suspends thread `port`, walks its frames within `stack` into `frames`
/// and resumes it: how many frames it wrote (0 when it could not be
/// suspended).
fn walk_suspended(
	port: mach_port_t,
	stack: (usize, usize),
	frames: &mut [usize; MAX_DEPTH],
) -> usize {
	// SAFETY: `port` names a thread of this task. Until it is resumed
	// nothing below allocates, locks or logs.
	if unsafe { thread_suspend(port) } != OK {
		return 0;
	}
	let depth = regs(port).map_or(0, |regs| {
		let mapped = readable(regs.sp);
		let (low, high) = match (mapped, stack) {
			(Some((low, high)), (0, 0)) => (low, high),
			(Some((low, high)), (bottom, top)) => (low.max(bottom), high.min(top)),
			// Not in mapped memory: no frame record can be read.
			(None, _) => (0, 0),
		};
		walk(&regs, (low, high), frames)
	});
	// SAFETY: suspended just above.
	unsafe { thread_resume(port) };
	depth
}

/// The readable mapping holding `address`: its first address and the one
/// past its end. A kernel call: safe while a thread is suspended.
fn readable(address: usize) -> Option<(usize, usize)> {
	/// `VM_REGION_BASIC_INFO_64`, nine words, the protection first.
	const FLAVOR: c_int = 9;
	/// `VM_PROT_READ`.
	const READ: u32 = 1;
	let (mut start, mut size) = (address as u64, 0_u64);
	let mut info = [0_u32; 9];
	let mut count = 9;
	let mut object = 0;
	// SAFETY: every out pointer is writable and `info` holds `count` words.
	let kr = unsafe {
		mach_vm_region(
			task(),
			&raw mut start,
			&raw mut size,
			FLAVOR,
			info.as_mut_ptr(),
			&raw mut count,
			&raw mut object,
		)
	};
	let (start, end) =
		(usize::try_from(start).ok()?, usize::try_from(start.saturating_add(size)).ok()?);
	// The region answered is the first at or above `address`.
	(kr == OK && start <= address && address < end && info[0] & READ != 0).then_some((start, end))
}

/// The frames from `regs`: the interrupted instruction, then each frame
/// record's return address while the chain stays inside `stack` and climbs.
fn walk(regs: &Regs, (low, high): (usize, usize), frames: &mut [usize; MAX_DEPTH]) -> usize {
	frames[0] = regs.pc & ADDRESS_BITS;
	let mut depth = 1;
	let floor = regs.sp.max(low);
	let mut fp = regs.fp;
	while depth < MAX_DEPTH
		&& fp >= floor
		&& fp.is_multiple_of(align_of::<usize>())
		&& fp.saturating_add(2 * size_of::<usize>()) <= high
	{
		let record = std::ptr::with_exposed_provenance::<usize>(fp);
		// SAFETY: the record's two words lie inside the thread's stack, which
		// is mapped while the thread lives (its port is held), and the thread
		// is suspended, so they do not change under the read.
		let (next, ret) = unsafe { (record.read_volatile(), record.add(1).read_volatile()) };
		let ret = ret & ADDRESS_BITS;
		if ret == 0 {
			break;
		}
		frames[depth] = ret;
		depth += 1;
		if next <= fp {
			break;
		}
		fp = next;
	}
	depth
}

/// [`super::symbol`] for Apple systems.
pub(super) fn symbol(address: usize) -> Option<Symbol> {
	super::dladdr_symbol(address)
}
