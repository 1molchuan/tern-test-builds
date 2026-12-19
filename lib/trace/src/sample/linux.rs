//! Linux and Android: each thread that ran since the last turn is sent a
//! signal (`SIGPROF`, `tgkill`). Its handler hands the interrupted
//! registers over and parks the thread on a futex while the sampler walks
//! its frame-pointer chain, with reads that report failure instead of
//! faulting (`process_vm_readv` on this process), then lets it go. The
//! workspace builds Linux code with frame pointers (`.cargo/config.toml`);
//! system libraries built without them end a walk early.
//!
//! The handler does only what is async-signal-safe: atomics, `gettid` and
//! futex calls. While a thread is parked the sampler calls nothing that
//! could wait on it (no allocation, lock or log): only the futex and
//! `process_vm_readv` system calls, into buffers it owns.
//!
//! Which threads ran: each thread's CPU-time clock (`clock_gettime` on
//! `MAKE_THREAD_CPUCLOCK(tid)`), one system call a thread a turn, no file
//! opened. The thread list and names come from `/proc/self/task`, read
//! again every few turns.

use std::{
	ffi::{c_int, c_void},
	fs, io,
	mem::MaybeUninit,
	sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
	time::{Duration, Instant},
};

use libc::pid_t;

use super::{MAX_DEPTH, Samples, Symbol};

/// The signal that stops a thread: the profiling signal, which nothing else
/// in the process uses.
const SIGNAL: c_int = libc::SIGPROF;

/// How many turns the thread list stays before it is read again.
const REFRESH: u32 = 16;

/// How long the sampler waits for a signalled thread to park: one that
/// does not (it blocks the signal, or did not get a CPU in time) is skipped.
const ANSWER: Duration = Duration::from_millis(2);

/// How long [`Target::capture`] waits instead: it takes the one stack a
/// report needs, such as a frozen thread's, so it rides out a busy CPU's
/// scheduling delay rather than skip the thread.
const CAPTURE_ANSWER: Duration = Duration::from_millis(250);

/// How long a parked thread waits for the sampler at most (in futex waits
/// of a millisecond), so that a sampler gone wrong cannot hold it forever.
const PARK_ROUNDS: u32 = 100;

/// The CPU time (ns) a thread must use since it was last sampled to be
/// sampled again: being sampled costs it a few microseconds of handler,
/// which alone must not count as running.
const RAN: u64 = 50_000;

/// One read of a stack through `process_vm_readv`: a page's worth, aligned,
/// so a read never straddles a page that is mapped and one that is not.
const WINDOW: usize = 4096;

/// Return addresses saved by arm64 code built with pointer authentication
/// carry its code above the address bits: masked off.
#[cfg(target_arch = "aarch64")]
const ADDRESS_BITS: usize = (1 << 48) - 1;
#[cfg(not(target_arch = "aarch64"))]
const ADDRESS_BITS: usize = usize::MAX;

/// The request the sampler made: its number in the high half, the thread
/// to stop in the low half; the thread id 0 once the request is answered
/// or withdrawn. Numbers keep a late handler (its request withdrawn) from
/// taking another request for its own.
static REQUEST: AtomicU64 = AtomicU64::new(0);
/// The number of the last request whose thread parked (a futex word).
static PARKED: AtomicU32 = AtomicU32::new(0);
/// The number of the last request let go (a futex word).
static RELEASED: AtomicU32 = AtomicU32::new(0);
/// The last request's number, across samplers (0 is never used).
static NUMBER: AtomicU32 = AtomicU32::new(0);
/// The parked thread's registers, written before [`PARKED`].
static PC: AtomicUsize = AtomicUsize::new(0);
static SP: AtomicUsize = AtomicUsize::new(0);
static FP: AtomicUsize = AtomicUsize::new(0);
/// The previous signal action and its current users; also serializes stack
/// walks.
static SIGNAL_STATE: parking_lot::Mutex<Option<(libc::sigaction, usize)>> =
	parking_lot::Mutex::new(None);

/// The calling thread's system id, including on glibc before its `gettid`
/// wrapper.
fn thread_id() -> pid_t {
	// SAFETY: the gettid system call takes no arguments and returns a pid_t.
	pid_t::try_from(unsafe { libc::syscall(libc::SYS_gettid) }).unwrap_or_default()
}

/// The calling thread's system id (`gettid`).
pub fn current_tid() -> u64 {
	u64::try_from(thread_id()).unwrap_or_default()
}

/// The registers a walk starts from.
struct Regs {
	pc: usize,
	sp: usize,
	fp: usize,
}

/// The interrupted registers in a signal handler's `context`.
///
/// # Safety
/// `context` is the `ucontext_t` the kernel passed the handler.
#[cfg(target_arch = "x86_64")]
const unsafe fn interrupted(context: *const c_void) -> Regs {
	// SAFETY: the caller passes the handler's context.
	let gregs = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs };
	Regs {
		pc: gregs[libc::REG_RIP as usize] as usize,
		sp: gregs[libc::REG_RSP as usize] as usize,
		fp: gregs[libc::REG_RBP as usize] as usize,
	}
}

/// The interrupted registers in a signal handler's `context` (x29 is the
/// frame pointer).
///
/// # Safety
/// `context` is the `ucontext_t` the kernel passed the handler.
#[cfg(target_arch = "aarch64")]
const unsafe fn interrupted(context: *const c_void) -> Regs {
	// SAFETY: the caller passes the handler's context.
	let mcontext = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext };
	Regs { pc: mcontext.pc as usize, sp: mcontext.sp as usize, fp: mcontext.regs[29] as usize }
}

/// Other architectures: no registers, so no stacks.
///
/// # Safety
/// None needed.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const unsafe fn interrupted(_context: *const c_void) -> Regs {
	Regs { pc: 0, sp: 0, fp: 0 }
}

/// The signal's handler: when the request is for the calling thread, hands
/// its interrupted registers over and parks until the sampler lets it go.
/// Async-signal-safe: atomics and system calls only.
extern "C" fn on_signal(_signal: c_int, _info: *mut libc::siginfo_t, context: *mut c_void) {
	let errno = errno();
	// SAFETY: reading the thread-local `errno` this thread owns.
	let saved = unsafe { *errno };
	let request = REQUEST.load(Ordering::Acquire);
	let number = (request >> 32) as u32;
	let tid = request as u32 as pid_t;
	if tid != 0
		&& tid == thread_id()
		// Taken: a second signal, or the sampler withdrawing it, cannot.
		&& REQUEST
			.compare_exchange(request, u64::from(number) << 32, Ordering::AcqRel, Ordering::Relaxed)
			.is_ok()
	{
		// SAFETY: the kernel passed the handler its context.
		let regs = unsafe { interrupted(context) };
		PC.store(regs.pc, Ordering::Relaxed);
		SP.store(regs.sp, Ordering::Relaxed);
		FP.store(regs.fp, Ordering::Relaxed);
		PARKED.store(number, Ordering::Release);
		futex_wake(&PARKED);
		for _ in 0..PARK_ROUNDS {
			let released = RELEASED.load(Ordering::Acquire);
			if released == number {
				break;
			}
			futex_wait(&RELEASED, released, Duration::from_millis(1));
		}
	}
	// SAFETY: as above; the handler must leave `errno` as it found it.
	unsafe { *errno = saved };
}

/// The calling thread's `errno`.
fn errno() -> *mut c_int {
	#[cfg(target_os = "android")]
	use libc::__errno as location;
	#[cfg(not(target_os = "android"))]
	use libc::__errno_location as location;
	// SAFETY: no preconditions; the pointer is the calling thread's.
	unsafe { location() }
}

/// Waits (`FUTEX_WAIT`) while `word` holds `expected`, at most `timeout`.
/// Async-signal-safe.
fn futex_wait(word: &AtomicU32, expected: u32, timeout: Duration) {
	let timeout = libc::timespec {
		tv_sec:  timeout.as_secs() as libc::time_t,
		tv_nsec: timeout.subsec_nanos() as libc::c_long,
	};
	// SAFETY: `word` is a live, aligned futex word of this process and
	// `timeout` a valid relative time; the kernel only reads both.
	unsafe {
		libc::syscall(
			libc::SYS_futex,
			word.as_ptr(),
			libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG,
			expected,
			&raw const timeout,
		);
	}
}

/// Wakes the threads waiting on `word`. Async-signal-safe.
fn futex_wake(word: &AtomicU32) {
	// SAFETY: `word` is a live, aligned futex word of this process.
	unsafe {
		libc::syscall(
			libc::SYS_futex,
			word.as_ptr(),
			libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG,
			c_int::MAX,
		);
	}
}

/// Waits until `word` holds `value`, at most `timeout`: whether it did.
fn wait_for(word: &AtomicU32, value: u32, timeout: Duration) -> bool {
	let deadline = Instant::now() + timeout;
	loop {
		let now = word.load(Ordering::Acquire);
		if now == value {
			return true;
		}
		let Some(left) = deadline.checked_duration_since(Instant::now()) else {
			return false;
		};
		futex_wait(word, now, left);
	}
}

/// Thread `tid`'s CPU time (ns, user and system); `None` once it ended.
fn cpu_ns(tid: pid_t) -> Option<u64> {
	// The kernel's `MAKE_THREAD_CPUCLOCK(tid, CPUCLOCK_SCHED)`.
	let clock: libc::clockid_t = (!tid << 3) | 6;
	let mut time = MaybeUninit::<libc::timespec>::uninit();
	// SAFETY: `time` is writable; the kernel fills it when the clock exists.
	if unsafe { libc::clock_gettime(clock, time.as_mut_ptr()) } != 0 {
		return None;
	}
	// SAFETY: filled just above.
	let time = unsafe { time.assume_init() };
	Some(
		(time.tv_sec as u64)
			.saturating_mul(1_000_000_000)
			.saturating_add(time.tv_nsec as u64),
	)
}

/// Whether thread `tid` blocks [`SIGNAL`] (its `SigBlk` in
/// `/proc/self/task/<tid>/status`): signalling it would be in vain.
fn blocks_signal(tid: pid_t) -> bool {
	let Ok(status) = fs::read_to_string(format!("/proc/self/task/{tid}/status")) else {
		return false;
	};
	status
		.lines()
		.find_map(|line| line.strip_prefix("SigBlk:"))
		.and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
		.is_some_and(|mask| mask & (1 << (SIGNAL - 1)) != 0)
}

/// A thread the sampler knows.
struct Thread {
	/// Its system id.
	tid:  pid_t,
	/// Its CPU time (ns) when it was last sampled (or first seen).
	cpu:  u64,
	/// Whether it blocks the signal: skipped until a later thread list
	/// shows it no longer does.
	deaf: bool,
	/// Whether the last thread list named it.
	seen: bool,
}

/// A stack read through `process_vm_readv`, a [`WINDOW`] at a time.
struct Window {
	/// The window's address; `usize::MAX` for none.
	base:  usize,
	/// How many of its bytes were read (0 when it is not mapped).
	len:   usize,
	/// Its words.
	words: [usize; WINDOW / size_of::<usize>()],
}

/// A single thread to sample on demand, even when it has not run.
#[cfg(target_os = "linux")]
pub(crate) struct Target(pid_t);

#[cfg(target_os = "linux")]
impl Target {
	/// Records the calling thread's Linux thread id.
	pub(crate) fn current() -> Self {
		Self(thread_id())
	}

	/// Samples this thread from another thread, returning the number of frames.
	pub(crate) fn capture(&self, frames: &mut [usize; MAX_DEPTH]) -> usize {
		if blocks_signal(self.0) {
			return 0;
		}
		let Ok(mut sampler) = Sampler::new() else {
			return 0;
		};
		stop_and_walk(sampler.pid, self.0, &mut sampler.window, frames, CAPTURE_ANSWER)
			.unwrap_or_default()
	}
}

/// The sampler of this process's threads.
pub(super) struct Sampler {
	/// The threads known.
	threads: Vec<Thread>,
	/// Turns until the thread list is read again.
	refresh: u32,
	/// This process's id.
	pid:     pid_t,
	/// One walk's frames.
	frames:  [usize; MAX_DEPTH],
	/// The stack being walked.
	window:  Window,
}

impl Sampler {
	/// A sampler of this process's threads, sharing the signal handler.
	///
	/// # Errors
	/// The system refused the handler.
	pub(super) fn new() -> io::Result<Self> {
		let mut state = SIGNAL_STATE.lock();
		if let Some((_, users)) = &mut *state {
			*users += 1;
		} else {
			*state = Some((install_signal()?, 1));
		}
		Ok(Self {
			threads: Vec::new(),
			refresh: 0,
			// SAFETY: `getpid` has no preconditions.
			pid:     unsafe { libc::getpid() },
			frames:  [0; MAX_DEPTH],
			window:  Window { base: usize::MAX, len: 0, words: [0; WINDOW / size_of::<usize>()] },
		})
	}

	/// Takes the stack of every thread but the caller that ran since the
	/// last turn into `out`, naming threads seen for the first time.
	pub(super) fn sample(&mut self, out: &mut Samples) {
		if self.refresh == 0 {
			self.refresh = REFRESH;
			self.list(out);
		}
		self.refresh -= 1;
		let me = thread_id();
		for i in 0..self.threads.len() {
			let thread = &mut self.threads[i];
			if thread.tid == me || thread.deaf {
				continue;
			}
			let Some(cpu) = cpu_ns(thread.tid) else {
				continue;
			};
			if cpu.saturating_sub(thread.cpu) <= RAN {
				continue;
			}
			thread.cpu = cpu;
			let tid = thread.tid;
			if let Some(depth) =
				stop_and_walk(self.pid, tid, &mut self.window, &mut self.frames, ANSWER)
			{
				out.push(tid as u64, &self.frames[..depth]);
			} else {
				// Not scheduled in time, or it blocks the signal: then it is
				// skipped until it no longer does.
				self.threads[i].deaf = blocks_signal(tid);
			}
		}
	}

	/// Reads the thread list: new threads are added (named in `out`), gone
	/// ones dropped, deaf ones heard again unless they block the signal.
	fn list(&mut self, out: &mut Samples) {
		let Ok(entries) = fs::read_dir("/proc/self/task") else {
			return;
		};
		for thread in &mut self.threads {
			thread.seen = false;
		}
		for entry in entries.flatten() {
			let Some(tid) = entry
				.file_name()
				.to_str()
				.and_then(|name| name.parse::<pid_t>().ok())
			else {
				continue;
			};
			if let Some(known) = self.threads.iter_mut().find(|t| t.tid == tid) {
				known.seen = true;
				if known.deaf {
					known.deaf = blocks_signal(tid);
				}
				continue;
			}
			let Some(cpu) = cpu_ns(tid) else {
				continue;
			};
			self
				.threads
				.push(Thread { tid, cpu, deaf: blocks_signal(tid), seen: true });
			if let Ok(name) = fs::read_to_string(format!("/proc/self/task/{tid}/comm")) {
				let name = name.trim_end();
				if !name.is_empty() {
					out.name(tid as u64, name.to_owned());
				}
			}
		}
		self.threads.retain(|thread| thread.seen);
	}
}

impl Drop for Sampler {
	fn drop(&mut self) {
		let mut state = SIGNAL_STATE.lock();
		let (previous, users) = state.as_mut().unwrap();
		*users -= 1;
		if *users != 0 {
			return;
		}
		// A signal still pending for a thread that never answered would meet
		// the default action, which ends the process: ignoring the signal
		// discards it first.
		if previous.sa_sigaction == libc::SIG_DFL {
			// SAFETY: `sigaction` is plain data, valid zeroed.
			let mut ignore: libc::sigaction = unsafe { std::mem::zeroed() };
			ignore.sa_sigaction = libc::SIG_IGN;
			// SAFETY: `ignore` is a valid action.
			unsafe { libc::sigaction(SIGNAL, &raw const ignore, std::ptr::null_mut()) };
		}
		// SAFETY: `previous` is the action `sigaction` reported at installation.
		unsafe { libc::sigaction(SIGNAL, previous, std::ptr::null_mut()) };
		*state = None;
	}
}

fn install_signal() -> io::Result<libc::sigaction> {
	// SAFETY: `sigaction` is plain data, valid zeroed.
	let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
	let handler: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) = on_signal;
	action.sa_sigaction = handler as libc::sighandler_t;
	action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART | libc::SA_ONSTACK;
	// SAFETY: as `action`.
	let mut previous: libc::sigaction = unsafe { std::mem::zeroed() };
	// SAFETY: `sa_mask` is writable; the handler is async-signal-safe and
	// `previous` writable.
	let installed = unsafe {
		libc::sigemptyset(&raw mut action.sa_mask);
		libc::sigaction(SIGNAL, &raw const action, &raw mut previous)
	};
	if installed == 0 {
		Ok(previous)
	} else {
		Err(io::Error::last_os_error())
	}
}

/// Walks `tid` while it is parked in the signal handler and then releases it.
/// `None` when the thread did not park within `answer`, `Some(0)` when
/// sending failed.
fn stop_and_walk(
	pid: pid_t,
	tid: pid_t,
	window: &mut Window,
	frames: &mut [usize; MAX_DEPTH],
	answer: Duration,
) -> Option<usize> {
	// Profiling and on-demand snapshots share one signal and register exchange.
	let _exchange = SIGNAL_STATE.lock();
	let number = match NUMBER.fetch_add(1, Ordering::Relaxed).wrapping_add(1) {
		0 => NUMBER.fetch_add(1, Ordering::Relaxed).wrapping_add(1),
		number => number,
	};
	let request = (u64::from(number) << 32) | u64::from(tid as u32);
	REQUEST.store(request, Ordering::Release);
	// SAFETY: plain system call; `tid` names a thread of this process or
	// none (then it fails).
	if unsafe { libc::syscall(libc::SYS_tgkill, pid, tid, SIGNAL) } != 0 {
		REQUEST.store(0, Ordering::Relaxed);
		return Some(0);
	}
	let parked = wait_for(&PARKED, number, answer)
		// Withdrawn unless the handler took it just now: then it parks
		// within a few instructions.
		|| (REQUEST.compare_exchange(request, 0, Ordering::AcqRel, Ordering::Acquire).is_err()
			&& wait_for(&PARKED, number, answer));
	// From here until the release, nothing allocates, locks or logs.
	let depth = parked.then(|| {
		let regs = Regs {
			pc: PC.load(Ordering::Relaxed),
			sp: SP.load(Ordering::Relaxed),
			fp: FP.load(Ordering::Relaxed),
		};
		walk(&regs, pid, window, frames)
	});
	RELEASED.store(number, Ordering::Release);
	futex_wake(&RELEASED);
	depth
}

impl Window {
	/// The word at `address` (aligned) of process `pid`; `None` where it is
	/// not mapped.
	fn word(&mut self, pid: pid_t, address: usize) -> Option<usize> {
		let base = address & !(WINDOW - 1);
		if base != self.base {
			let local = libc::iovec { iov_base: self.words.as_mut_ptr().cast(), iov_len: WINDOW };
			let remote =
				libc::iovec { iov_base: std::ptr::without_provenance_mut(base), iov_len: WINDOW };
			// SAFETY: `local` is this window's buffer, `WINDOW` bytes; the
			// kernel reports an unmapped `remote` as a failure, never a fault.
			let read =
				unsafe { libc::process_vm_readv(pid, &raw const local, 1, &raw const remote, 1, 0) };
			self.base = base;
			self.len = usize::try_from(read).unwrap_or(0);
		}
		let offset = address - base;
		(offset + size_of::<usize>() <= self.len).then(|| self.words[offset / size_of::<usize>()])
	}
}

/// The frames from `regs`: the interrupted instruction, then each frame
/// record's return address while the chain climbs from the stack pointer
/// and its reads succeed (a stack ends where its mapping does).
fn walk(regs: &Regs, pid: pid_t, window: &mut Window, frames: &mut [usize; MAX_DEPTH]) -> usize {
	if regs.pc == 0 {
		return 0;
	}
	// Another thread's stack, or this one's since changed.
	window.base = usize::MAX;
	frames[0] = regs.pc & ADDRESS_BITS;
	let mut depth = 1;
	let mut fp = regs.fp;
	while depth < MAX_DEPTH && fp >= regs.sp && fp.is_multiple_of(align_of::<usize>()) {
		let Some(next) = window.word(pid, fp) else {
			break;
		};
		let Some(ret) = fp
			.checked_add(size_of::<usize>())
			.and_then(|at| window.word(pid, at))
		else {
			break;
		};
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

/// [`super::symbol`] for Linux and Android: the module and offset by
/// `dladdr`; the name from the executable's own symbol table where it has
/// one, else the loader's symbol only where `address` lies inside it
/// (`dladdr1`'s symbol size; Android's loader gives none, so its nearest
/// symbol stands).
pub(super) fn symbol(address: usize) -> Option<Symbol> {
	let symbol = super::dladdr_symbol(address)?;
	cfg_select! {
		all(target_os = "linux", target_env = "gnu") => {
			Some(Symbol { name: executable::name(address).or_else(|| sized_name(address)), ..symbol })
		},
		_ => Some(symbol),
	}
}

/// The name of the loader's symbol containing `address` (`dladdr1` with
/// the symbol's table entry, for its size).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn sized_name(address: usize) -> Option<String> {
	/// `RTLD_DL_SYMENT`: `dladdr1`'s extra answer is the symbol's entry.
	const SYMENT: c_int = 1;
	#[cfg(target_pointer_width = "64")]
	type Sym = libc::Elf64_Sym;
	#[cfg(not(target_pointer_width = "64"))]
	type Sym = libc::Elf32_Sym;

	let mut info = MaybeUninit::<libc::Dl_info>::zeroed();
	let mut entry: *mut c_void = std::ptr::null_mut();
	// SAFETY: `info` and `entry` are writable; `dladdr1` only reads the
	// loader's tables and fills them.
	let found = unsafe {
		libc::dladdr1(
			std::ptr::without_provenance(address),
			info.as_mut_ptr(),
			&raw mut entry,
			SYMENT,
		)
	};
	if found == 0 || entry.is_null() {
		return None;
	}
	// SAFETY: `dladdr1` succeeded, so it filled `info`.
	let info = unsafe { info.assume_init() };
	// SAFETY: `entry` points at the symbol's table entry, in the module's
	// mapping, which stays while the module is loaded.
	let size = unsafe { (*entry.cast::<Sym>()).st_size } as usize;
	let start = info.dli_saddr.addr();
	if info.dli_sname.is_null() || !(start..start.saturating_add(size)).contains(&address) {
		return None;
	}
	// SAFETY: `dli_sname` is the symbol's name, a C string the loader keeps
	// while the module is loaded.
	Some(
		unsafe { std::ffi::CStr::from_ptr(info.dli_sname) }
			.to_string_lossy()
			.into_owned(),
	)
}

/// The executable's own symbol table (`.symtab`, from `/proc/self/exe`):
/// the loader's tables name only the few symbols it exports. A shipped
/// executable has none.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod executable {
	use std::{fs::File, os::unix::fs::FileExt, sync::LazyLock};

	/// `PT_LOAD`.
	const LOAD: u32 = 1;
	/// `PT_PHDR`.
	const PHDR: u32 = 6;
	/// `SHT_SYMTAB`.
	const SYMTAB: u32 = 2;
	/// `STT_FUNC`.
	const FUNC: u8 = 2;
	/// The size of an `Elf64_Sym`.
	const SYM_SIZE: usize = 24;

	/// A function of the table: link-time addresses.
	struct Function {
		start: usize,
		end:   usize,
		/// Its name's offset in the string table.
		name:  u32,
	}

	/// The executable's functions, read once.
	struct Executable {
		/// The file, to read names from as they are asked for.
		file:      File,
		/// Run-time address minus link-time address.
		bias:      usize,
		/// The link-time extent of its loaded segments.
		extent:    (usize, usize),
		/// Its sized functions, by start.
		functions: Vec<Function>,
		/// The string table's file offset and size.
		names:     (u64, u64),
	}

	/// The table, read at the first name asked for.
	static EXECUTABLE: LazyLock<Option<Executable>> = LazyLock::new(Executable::read);

	/// The name of the executable's function containing `address`; `None`
	/// outside the executable or its sized functions, or in a shipped build.
	pub(super) fn name(address: usize) -> Option<String> {
		if cfg!(stencil_shipping) {
			return None;
		}
		EXECUTABLE.as_ref()?.name(address)
	}

	/// `N` bytes of `bytes` at `at`.
	fn bytes<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
		bytes.get(at..at.checked_add(N)?)?.try_into().ok()
	}

	fn u16_at(data: &[u8], at: usize) -> Option<u16> {
		bytes(data, at).map(u16::from_le_bytes)
	}

	fn u32_at(data: &[u8], at: usize) -> Option<u32> {
		bytes(data, at).map(u32::from_le_bytes)
	}

	fn u64_at(data: &[u8], at: usize) -> Option<usize> {
		bytes(data, at)
			.map(u64::from_le_bytes)
			.map(|value| value as usize)
	}

	/// `len` bytes of `file` at `offset`.
	fn read_at(file: &File, offset: usize, len: usize) -> Option<Vec<u8>> {
		let mut data = vec![0; len];
		file.read_exact_at(&mut data, offset as u64).ok()?;
		Some(data)
	}

	impl Executable {
		/// Reads `/proc/self/exe`'s headers and symbol table (ELF64,
		/// little-endian); `None` when it has no symbol table.
		fn read() -> Option<Self> {
			let file = File::open("/proc/self/exe").ok()?;
			let header = read_at(&file, 0, 64)?;
			if header[..4] != *b"\x7fELF" || header[4] != 2 || header[5] != 1 {
				return None;
			}
			let (phoff, shoff) = (u64_at(&header, 0x20)?, u64_at(&header, 0x28)?);
			let (phentsize, phnum) =
				(u16_at(&header, 0x36)? as usize, u16_at(&header, 0x38)? as usize);
			let (shentsize, shnum) =
				(u16_at(&header, 0x3a)? as usize, u16_at(&header, 0x3c)? as usize);

			// Where the program headers are at run time (the auxiliary
			// vector) against where they are linked: the load bias.
			let programs = read_at(&file, phoff, phentsize.checked_mul(phnum)?)?;
			let mut extent = (usize::MAX, 0);
			let (mut phdr, mut loaded_phdr) = (None, None);
			for program in programs.chunks_exact(phentsize) {
				let (kind, offset) = (u32_at(program, 0)?, u64_at(program, 8)?);
				let (vaddr, filesz, memsz) =
					(u64_at(program, 16)?, u64_at(program, 32)?, u64_at(program, 40)?);
				match kind {
					LOAD => {
						extent = (extent.0.min(vaddr), extent.1.max(vaddr.saturating_add(memsz)));
						if (offset..offset.saturating_add(filesz)).contains(&phoff) {
							loaded_phdr = Some(vaddr + (phoff - offset));
						}
					},
					PHDR => phdr = Some(vaddr),
					_ => {},
				}
			}
			// SAFETY: `getauxval` only reads the auxiliary vector.
			let at_phdr = unsafe { libc::getauxval(libc::AT_PHDR) } as usize;
			if at_phdr == 0 {
				return None;
			}
			let bias = at_phdr.wrapping_sub(phdr.or(loaded_phdr)?);

			// Many sections count in section 0's size instead.
			let shnum = match shnum {
				0 => u64_at(&read_at(&file, shoff, shentsize)?, 32)?,
				n => n,
			};
			let sections = read_at(&file, shoff, shentsize.checked_mul(shnum)?)?;
			let section = |index: usize| sections.get(index * shentsize..(index + 1) * shentsize);
			let symtab = sections
				.chunks_exact(shentsize)
				.find(|section| u32_at(section, 4) == Some(SYMTAB))?;
			let strtab = section(u32_at(symtab, 40)? as usize)?;
			let names = (u64_at(strtab, 24)? as u64, u64_at(strtab, 32)? as u64);
			let entsize = u64_at(symtab, 56)?.max(SYM_SIZE);
			let symbols = read_at(&file, u64_at(symtab, 24)?, u64_at(symtab, 32)?)?;
			let mut functions: Vec<Function> = symbols
				.chunks_exact(entsize)
				.filter_map(|sym| {
					let (info, shndx) = (sym[4], u16_at(sym, 6)?);
					let (start, size) = (u64_at(sym, 8)?, u64_at(sym, 16)?);
					(info & 0xf == FUNC && shndx != 0 && size != 0).then(|| Function {
						start,
						end: start.saturating_add(size),
						name: u32_at(sym, 0).unwrap_or_default(),
					})
				})
				.collect();
			functions.sort_unstable_by_key(|function| function.start);
			Some(Self { file, bias, extent, functions, names })
		}

		/// The name of the function containing run-time `address`.
		fn name(&self, address: usize) -> Option<String> {
			let address = address.wrapping_sub(self.bias);
			if !(self.extent.0..self.extent.1).contains(&address) {
				return None;
			}
			let index = self
				.functions
				.partition_point(|f| f.start <= address)
				.checked_sub(1)?;
			let function = &self.functions[index];
			(address < function.end).then(|| self.string(function.name))?
		}

		/// The NUL-terminated string at `offset` of the string table.
		fn string(&self, offset: u32) -> Option<String> {
			let (table, size) = self.names;
			let mut name = Vec::new();
			let mut at = u64::from(offset);
			let mut chunk = [0_u8; 256];
			loop {
				let len = size
					.checked_sub(at)
					.filter(|&left| left > 0)?
					.min(chunk.len() as u64) as usize;
				self
					.file
					.read_exact_at(&mut chunk[..len], table + at)
					.ok()?;
				if let Some(end) = chunk[..len].iter().position(|&byte| byte == 0) {
					name.extend_from_slice(&chunk[..end]);
					return String::from_utf8(name).ok();
				}
				name.extend_from_slice(&chunk[..len]);
				at += len as u64;
			}
		}
	}
}
