//! Process inspection: open network ports, open file descriptors, process
//! details (nice/priority, ports, descriptors) and file-lock lookups.
//!
//! All data types and synthetic helpers build on every target and serialize
//! with `serde`; live OS inspection exists on desktop targets (`cfg(desktop)`).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Transport protocol and IP family of an inspected socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SocketProto {
	/// IPv4 TCP.
	Tcp,
	/// IPv6 TCP.
	Tcp6,
	/// IPv4 UDP.
	Udp,
	/// IPv6 UDP.
	Udp6,
}

/// Lifecycle state of an inspected socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SocketState {
	/// Listening for incoming connections (or bound unconnected UDP socket).
	Listen,
	/// Active connected socket.
	Established,
	/// Peer closed its write half; waiting for local close.
	CloseWait,
	/// Waiting for delayed packets after close.
	TimeWait,
	/// Outbound connection handshake initiated.
	SynSent,
	/// Local close sent; waiting for peer acknowledgement or FIN.
	FinWait,
	/// Any other protocol state.
	Other,
}

/// One network socket owned by a process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortEntry {
	/// Owning process id.
	pub pid:         u32,
	/// The owner's birth when inspected, or 0 if unverified.
	#[serde(default)]
	pub born:        u64,
	/// Short process name.
	pub proc_name:   String,
	/// Protocol and IP version.
	pub proto:       SocketProto,
	/// Bound local IP address.
	pub local_addr:  String,
	/// Bound local port number.
	pub local_port:  u16,
	/// Connected peer IP address, when connected.
	pub remote_addr: Option<String>,
	/// Connected peer port number, when connected.
	pub remote_port: Option<u16>,
	/// Current socket state.
	pub state:       SocketState,
}

/// Kind of an open file descriptor or handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileKind {
	/// Regular file (or symlink).
	File,
	/// Directory.
	Dir,
	/// Network or Unix domain socket.
	Socket,
	/// Pipe or FIFO.
	Pipe,
	/// Character or block device (e.g. `/dev/null`, TTY).
	Device,
	/// Any other descriptor (kqueue, eventfd, shared memory, etc.).
	Other,
}

/// One open file descriptor or handle held by a process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFile {
	/// File descriptor number on Unix; `None` when not applicable.
	pub fd:   Option<i32>,
	/// Descriptor kind.
	pub kind: FileKind,
	/// Path or descriptive endpoint label.
	pub path: String,
}

/// Detailed inspection of a single process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcDetail {
	/// Process id.
	pub pid:              u32,
	/// Process birth token (0 when unknown).
	pub born:             u64,
	/// Active network ports owned by this process.
	pub ports:            Vec<PortEntry>,
	/// Open descriptors held by this process (capped by caller's `max_files`).
	pub open_files:       Vec<OpenFile>,
	/// Total number of open descriptors before capping.
	pub open_files_total: usize,
	/// Scheduling nice value (or priority class approximation on Windows), when
	/// readable.
	pub nice:             Option<i32>,
}

/// A process holding an open descriptor matching a queried path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLock {
	/// Process id holding the file.
	pub pid:       u32,
	/// The holder's birth when inspected, or 0 if unverified.
	#[serde(default)]
	pub born:      u64,
	/// Short process name.
	pub proc_name: String,
	/// Open descriptor path that matched the query.
	pub path:      String,
}

/// Lists active TCP and UDP sockets across processes on this machine, sorted
/// deterministically (listening first, then established, then by `local_port`
/// and `pid`).
///
/// While [`crate::synthetic`], returns [`synthetic_ports`].
#[cfg(desktop)]
pub fn list_ports() -> Vec<PortEntry> {
	if crate::synthetic() {
		return synthetic_ports();
	}
	let mut ports = platform::list_ports();
	normalize_ports(&mut ports);
	ports
}

/// Inspects `pid` for its network ports, open files (capped at `max_files`,
/// with the full count in [`ProcDetail::open_files_total`]), and nice value.
///
/// When `born != 0` and not [`crate::synthetic`], verifies
/// `stencil_os::process::birth(pid) == Some(born)` and returns `None` if the
/// process exited or its id was reused.
#[cfg(desktop)]
pub fn inspect_process(pid: u32, born: u64, max_files: usize) -> Option<ProcDetail> {
	if crate::synthetic() {
		let mut detail = synthetic_inspect_process(pid, max_files)?;
		detail.born = born;
		return Some(detail);
	}
	let actual_born = stencil_os::process::birth(pid);
	if born != 0 && actual_born != Some(born) {
		return None;
	}
	let mut detail = platform::inspect_process(pid, actual_born, max_files)?;
	if born != 0 {
		detail.born = born;
	}
	normalize_ports(&mut detail.ports);
	Some(detail)
}

/// Finds processes holding open file descriptors or handles matching `path`
/// (exact path match, or any descriptor inside `path` when `path` is a
/// directory).
///
/// While [`crate::synthetic`], returns [`synthetic_find_file_locks`].
#[cfg(desktop)]
pub fn find_file_locks(path: &Path) -> Vec<FileLock> {
	if path.as_os_str().is_empty() {
		return Vec::new();
	}
	if crate::synthetic() {
		return synthetic_find_file_locks(path);
	}
	let canonical = std::fs::canonicalize(path).ok();
	let mut locks = platform::find_file_locks(path, canonical.as_deref());
	normalize_locks(&mut locks);
	locks
}

/// Deterministic synthetic port table matching [`crate::synthetic_snapshot`].
pub fn synthetic_ports() -> Vec<PortEntry> {
	let own_name = crate::synthetic::own_name();
	let mut ports = vec![
		PortEntry {
			pid:         1302,
			born:        0,
			proc_name:   String::from("node"),
			proto:       SocketProto::Tcp,
			local_addr:  String::from("127.0.0.1"),
			local_port:  3000,
			remote_addr: None,
			remote_port: None,
			state:       SocketState::Listen,
		},
		PortEntry {
			pid:         1505,
			born:        0,
			proc_name:   String::from("postgres"),
			proto:       SocketProto::Tcp,
			local_addr:  String::from("127.0.0.1"),
			local_port:  5432,
			remote_addr: None,
			remote_port: None,
			state:       SocketState::Listen,
		},
		PortEntry {
			pid:         1410,
			born:        0,
			proc_name:   String::from("python3"),
			proto:       SocketProto::Tcp,
			local_addr:  String::from("0.0.0.0"),
			local_port:  8000,
			remote_addr: None,
			remote_port: None,
			state:       SocketState::Listen,
		},
		PortEntry {
			pid:         crate::synthetic::OWN,
			born:        0,
			proc_name:   String::from(own_name),
			proto:       SocketProto::Udp,
			local_addr:  String::from("0.0.0.0"),
			local_port:  8376,
			remote_addr: None,
			remote_port: None,
			state:       SocketState::Listen,
		},
		PortEntry {
			pid:         1720,
			born:        0,
			proc_name:   String::from("ssh"),
			proto:       SocketProto::Tcp,
			local_addr:  String::from("192.168.1.42"),
			local_port:  54312,
			remote_addr: Some(String::from("198.51.100.12")),
			remote_port: Some(22),
			state:       SocketState::Established,
		},
		PortEntry {
			pid:         crate::synthetic::OWN,
			born:        0,
			proc_name:   String::from(own_name),
			proto:       SocketProto::Tcp,
			local_addr:  String::from("127.0.0.1"),
			local_port:  54810,
			remote_addr: Some(String::from("127.0.0.1")),
			remote_port: Some(3000),
			state:       SocketState::Established,
		},
		PortEntry {
			pid:         643,
			born:        0,
			proc_name:   String::from("Safari"),
			proto:       SocketProto::Tcp,
			local_addr:  String::from("192.168.1.42"),
			local_port:  54901,
			remote_addr: Some(String::from("93.184.216.34")),
			remote_port: Some(443),
			state:       SocketState::Established,
		},
		PortEntry {
			pid:         812,
			born:        0,
			proc_name:   String::from("Slack"),
			proto:       SocketProto::Tcp,
			local_addr:  String::from("192.168.1.42"),
			local_port:  54920,
			remote_addr: Some(String::from("198.51.100.44")),
			remote_port: Some(443),
			state:       SocketState::Established,
		},
	];
	normalize_ports(&mut ports);
	ports
}

/// Deterministic synthetic process inspection matching
/// [`crate::synthetic_snapshot`].
pub fn synthetic_inspect_process(pid: u32, max_files: usize) -> Option<ProcDetail> {
	let (_, exe, user) = crate::synthetic::row_meta(pid)?;
	let mut open_files = synthetic_files_for(pid, exe, user);
	let open_files_total = open_files.len();
	open_files.truncate(max_files);
	let ports = synthetic_ports()
		.into_iter()
		.filter(|p| p.pid == pid)
		.collect();
	let nice = Some(match pid {
		1290 | 1291 => 4,
		1955 => 10,
		_ => 0,
	});
	Some(ProcDetail { pid, born: 0, ports, open_files, open_files_total, nice })
}

/// Deterministic synthetic file-lock lookup matching
/// [`synthetic_inspect_process`].
pub fn synthetic_find_file_locks(path: &Path) -> Vec<FileLock> {
	if path.as_os_str().is_empty() {
		return Vec::new();
	}
	let mut locks = Vec::new();
	for (pid, name, exe, user) in crate::synthetic::all_rows() {
		for file in synthetic_files_for(pid, exe, user) {
			if !matches!(file.kind, FileKind::File | FileKind::Dir) {
				continue;
			}
			if path_matches(Path::new(&file.path), path, None) {
				locks.push(FileLock { pid, born: 0, proc_name: String::from(name), path: file.path });
			}
		}
	}
	normalize_locks(&mut locks);
	locks
}

fn synthetic_files_for(pid: u32, exe: &str, user: &str) -> Vec<OpenFile> {
	let file = |fd, kind, path: &str| OpenFile { fd: Some(fd), kind, path: String::from(path) };
	match pid {
		crate::synthetic::OWN => {
			let own = crate::synthetic::own_name();
			vec![
				file(0, FileKind::Device, "/dev/null"),
				file(3, FileKind::Dir, "/Users/ada/stencil"),
				OpenFile {
					fd:   Some(4),
					kind: FileKind::File,
					path: format!("/Users/ada/.config/{own}/settings.json"),
				},
				OpenFile {
					fd:   Some(5),
					kind: FileKind::File,
					path: format!("/Users/ada/Library/Logs/{own}.log"),
				},
				file(6, FileKind::Socket, "udp://0.0.0.0:8376"),
				file(7, FileKind::Socket, "tcp://127.0.0.1:54810->127.0.0.1:3000"),
				file(8, FileKind::Pipe, "pipe:[4102]"),
			]
		},
		1240 => vec![
			file(0, FileKind::Device, "/dev/ttys001"),
			file(3, FileKind::Dir, "/Users/ada/stencil"),
			file(4, FileKind::File, "/Users/ada/stencil/src/main.rs"),
			file(5, FileKind::File, "/Users/ada/stencil/.main.rs.swp"),
		],
		1288 => vec![
			file(3, FileKind::Dir, "/Users/ada/stencil"),
			file(4, FileKind::File, "/Users/ada/stencil/Cargo.lock"),
			file(5, FileKind::File, "/Users/ada/stencil/target/.cargo-lock"),
		],
		1290 => vec![
			file(3, FileKind::Dir, "/Users/ada/stencil"),
			file(4, FileKind::File, "/Users/ada/stencil/crates/ui/src/lib.rs"),
			file(5, FileKind::File, "/Users/ada/stencil/target/release/deps/libstencil_ui.rlib"),
			file(6, FileKind::Pipe, "pipe:[4201]"),
		],
		1291 => vec![
			file(3, FileKind::Dir, "/Users/ada/stencil"),
			file(4, FileKind::File, "/Users/ada/stencil/crates/layout/src/lib.rs"),
			file(5, FileKind::File, "/Users/ada/stencil/target/release/deps/libstencil_layout.rlib"),
			file(6, FileKind::Pipe, "pipe:[4202]"),
		],
		1302 => vec![
			file(3, FileKind::Dir, "/Users/ada/web"),
			file(4, FileKind::File, "/Users/ada/web/package.json"),
			file(5, FileKind::File, "/Users/ada/web/vite.config.ts"),
			file(6, FileKind::Socket, "tcp://127.0.0.1:3000"),
		],
		1410 => vec![
			file(3, FileKind::Dir, "/Users/ada/stencil"),
			file(4, FileKind::Socket, "tcp://0.0.0.0:8000"),
		],
		1505 => vec![
			file(3, FileKind::Dir, "/opt/homebrew/var/postgresql@17"),
			file(4, FileKind::File, "/opt/homebrew/var/postgresql@17/postmaster.pid"),
			file(5, FileKind::File, "/opt/homebrew/var/postgresql@17/pg_wal/000000010000000000000001"),
			file(6, FileKind::Socket, "tcp://127.0.0.1:5432"),
		],
		1720 => vec![
			file(0, FileKind::Device, "/dev/ttys001"),
			file(3, FileKind::File, "/Users/ada/.ssh/config"),
			file(4, FileKind::Socket, "tcp://192.168.1.42:54312->198.51.100.12:22"),
		],
		_ => {
			let mut files = vec![file(0, FileKind::Device, "/dev/null"), file(3, FileKind::File, exe)];
			if user == "ada" {
				files.push(file(4, FileKind::Dir, "/Users/ada/stencil"));
			}
			files
		},
	}
}

const fn state_rank(state: SocketState) -> u8 {
	match state {
		SocketState::Listen => 0,
		SocketState::Established => 1,
		SocketState::SynSent => 2,
		SocketState::CloseWait => 3,
		SocketState::FinWait => 4,
		SocketState::TimeWait => 5,
		SocketState::Other => 6,
	}
}

const fn proto_rank(proto: SocketProto) -> u8 {
	match proto {
		SocketProto::Tcp => 0,
		SocketProto::Tcp6 => 1,
		SocketProto::Udp => 2,
		SocketProto::Udp6 => 3,
	}
}

fn normalize_ports(ports: &mut Vec<PortEntry>) {
	ports.sort_by(|a, b| {
		state_rank(a.state)
			.cmp(&state_rank(b.state))
			.then_with(|| a.local_port.cmp(&b.local_port))
			.then_with(|| a.pid.cmp(&b.pid))
			.then_with(|| proto_rank(a.proto).cmp(&proto_rank(b.proto)))
			.then_with(|| a.local_addr.cmp(&b.local_addr))
			.then_with(|| a.remote_addr.cmp(&b.remote_addr))
			.then_with(|| a.remote_port.cmp(&b.remote_port))
	});
	ports.dedup();
}

fn normalize_locks(locks: &mut Vec<FileLock>) {
	locks.sort_by(|a, b| a.pid.cmp(&b.pid).then_with(|| a.path.cmp(&b.path)));
	locks.dedup();
}

/// Whether an open descriptor `candidate` matches the queried `target` (or its
/// canonicalized form), either exactly or as a descendant path under a
/// directory.
fn path_matches(candidate: &Path, target: &Path, canonical_target: Option<&Path>) -> bool {
	if candidate.as_os_str().is_empty() {
		return false;
	}
	if candidate == target || candidate.starts_with(target) {
		return true;
	}
	canonical_target.is_some_and(|canon| candidate == canon || candidate.starts_with(canon))
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn format_socket_label(port: &PortEntry) -> String {
	let scheme = match port.proto {
		SocketProto::Tcp => "tcp",
		SocketProto::Tcp6 => "tcp6",
		SocketProto::Udp => "udp",
		SocketProto::Udp6 => "udp6",
	};
	let v6 = matches!(port.proto, SocketProto::Tcp6 | SocketProto::Udp6);
	let local = if v6 {
		format!("[{}]:{}", port.local_addr, port.local_port)
	} else {
		format!("{}:{}", port.local_addr, port.local_port)
	};
	match (&port.remote_addr, port.remote_port) {
		(Some(raddr), Some(rport)) => {
			if v6 {
				format!("{scheme}://{local}->[{raddr}]:{rport}")
			} else {
				format!("{scheme}://{local}->{raddr}:{rport}")
			}
		},
		_ => format!("{scheme}://{local}"),
	}
}

// ---------------------------------------------------------------------------
// macOS implementation via Darwin `libproc`
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod platform {
	use std::{
		ffi::CStr,
		net::{Ipv4Addr, Ipv6Addr},
		path::Path,
	};

	use super::{
		FileKind, FileLock, OpenFile, PortEntry, ProcDetail, SocketProto, SocketState,
		format_socket_label, path_matches,
	};

	const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;
	const PROC_PIDFDSOCKETINFO: libc::c_int = 3;

	const INI_IPV4: u8 = 0x1;
	const INI_IPV6: u8 = 0x2;

	const SOCKINFO_IN: libc::c_int = 1;
	const SOCKINFO_TCP: libc::c_int = 2;
	const SOCKINFO_UN: libc::c_int = 3;

	const TSI_S_CLOSED: libc::c_int = 0;
	const TSI_S_LISTEN: libc::c_int = 1;
	const TSI_S_SYN_SENT: libc::c_int = 2;
	const TSI_S_ESTABLISHED: libc::c_int = 4;
	const TSI_S_CLOSE_WAIT: libc::c_int = 5;
	const TSI_S_FIN_WAIT_1: libc::c_int = 6;
	const TSI_S_FIN_WAIT_2: libc::c_int = 9;
	const TSI_S_TIME_WAIT: libc::c_int = 10;

	const VREG: libc::c_int = 1;
	const VDIR: libc::c_int = 2;
	const VBLK: libc::c_int = 3;
	const VCHR: libc::c_int = 4;
	const VLNK: libc::c_int = 5;
	const VSOCK: libc::c_int = 6;
	const VFIFO: libc::c_int = 7;

	#[repr(C)]
	#[derive(Clone, Copy)]
	#[expect(clippy::struct_field_names, reason = "matches Darwin sys/proc_info.h struct fields")]
	pub(super) struct ProcFileInfo {
		fi_openflags:  u32,
		fi_status:     u32,
		fi_offset:     libc::off_t,
		fi_type:       i32,
		fi_guardflags: u32,
	}

	#[repr(C)]
	pub(super) struct VnodeFdInfoWithPath {
		pub(super) pfi:  ProcFileInfo,
		pub(super) pvip: libc::vnode_info_path,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	struct In4In6Addr {
		i46a_pad32: [u32; 3],
		i46a_addr4: libc::in_addr,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	union InAddrUnion {
		ina_46: In4In6Addr,
		ina_6:  libc::in6_addr,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	struct InSockInfoV4 {
		in4_tos: libc::c_uchar,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	#[expect(clippy::struct_field_names, reason = "matches Darwin sys/proc_info.h struct fields")]
	struct InSockInfoV6 {
		in6_hlim:    u8,
		in6_cksum:   libc::c_int,
		in6_ifindex: libc::c_ushort,
		in6_hops:    libc::c_short,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	pub(super) struct InSockInfo {
		insi_fport:  libc::c_int,
		insi_lport:  libc::c_int,
		insi_gencnt: u64,
		insi_flags:  u32,
		insi_flow:   u32,
		insi_vflag:  u8,
		insi_ip_ttl: u8,
		rfu_1:       u32,
		insi_faddr:  InAddrUnion,
		insi_laddr:  InAddrUnion,
		insi_v4:     InSockInfoV4,
		insi_v6:     InSockInfoV6,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	pub(super) struct TcpSockInfo {
		tcpsi_ini:   InSockInfo,
		tcpsi_state: libc::c_int,
		tcpsi_timer: [libc::c_int; 4],
		tcpsi_mss:   libc::c_int,
		tcpsi_flags: u32,
		rfu_1:       u32,
		tcpsi_tp:    u64,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	union UnAddrUnion {
		ua_sun:   libc::sockaddr_un,
		ua_dummy: [libc::c_char; 255],
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	#[expect(clippy::struct_field_names, reason = "matches Darwin sys/proc_info.h struct fields")]
	pub(super) struct UnSockInfo {
		unsi_conn_so:  u64,
		unsi_conn_pcb: u64,
		unsi_addr:     UnAddrUnion,
		unsi_caddr:    UnAddrUnion,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	#[expect(clippy::struct_field_names, reason = "matches Darwin sys/proc_info.h struct fields")]
	struct SockBufInfo {
		sbi_cc:    u32,
		sbi_hiwat: u32,
		sbi_mbcnt: u32,
		sbi_mbmax: u32,
		sbi_lowat: u32,
		sbi_flags: libc::c_short,
		sbi_timeo: libc::c_short,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	union SocketProtoUnion {
		pri_in:  InSockInfo,
		pri_tcp: TcpSockInfo,
		pri_un:  UnSockInfo,
	}

	#[repr(C)]
	pub(super) struct SocketInfo {
		soi_stat:     libc::vinfo_stat,
		soi_so:       u64,
		soi_pcb:      u64,
		soi_type:     libc::c_int,
		soi_protocol: libc::c_int,
		soi_family:   libc::c_int,
		soi_options:  libc::c_short,
		soi_linger:   libc::c_short,
		soi_state:    libc::c_short,
		soi_qlen:     libc::c_short,
		soi_incqlen:  libc::c_short,
		soi_qlimit:   libc::c_short,
		soi_timeo:    libc::c_short,
		soi_error:    libc::c_ushort,
		soi_oobmark:  u32,
		soi_rcv:      SockBufInfo,
		soi_snd:      SockBufInfo,
		soi_kind:     libc::c_int,
		rfu_1:        u32,
		soi_proto:    SocketProtoUnion,
	}

	#[repr(C)]
	pub(super) struct SocketFdInfo {
		pub(super) pfi: ProcFileInfo,
		pub(super) psi: SocketInfo,
	}

	pub(super) fn list_ports() -> Vec<PortEntry> {
		let mut ports = Vec::new();
		for pid in list_all_pids() {
			let fds = list_fds(pid);
			if fds.is_empty() {
				continue;
			}
			let born = stencil_os::process::birth(pid).unwrap_or(0);
			let mut name: Option<String> = None;
			for fd in fds {
				if fd.proc_fdtype != libc::PROX_FDTYPE_SOCKET as u32 {
					continue;
				}
				let Some(sock) = read_socket_fdinfo(pid, fd.proc_fd) else {
					continue;
				};
				let proc_name = name.get_or_insert_with(|| read_proc_name(pid));
				if let Some(entry) = socket_to_port_entry(pid, born, proc_name, &sock.psi) {
					ports.push(entry);
				}
			}
		}
		ports
	}

	pub(super) fn inspect_process(
		pid: u32,
		actual_born: Option<u64>,
		max_files: usize,
	) -> Option<ProcDetail> {
		if actual_born.is_none() && !pid_exists(pid) {
			return None;
		}
		let proc_name = read_proc_name(pid);
		let mut fds = list_fds(pid);
		fds.sort_by_key(|f| f.proc_fd);
		let open_files_total = fds.len();
		let mut open_files = Vec::with_capacity(open_files_total.min(max_files));
		let mut ports = Vec::new();

		for fd in fds {
			let need_file = open_files.len() < max_files;
			let fd_num = fd.proc_fd;
			match fd.proc_fdtype as libc::c_int {
				libc::PROX_FDTYPE_SOCKET => {
					if let Some(sock) = read_socket_fdinfo(pid, fd_num) {
						let entry =
							socket_to_port_entry(pid, actual_born.unwrap_or(0), &proc_name, &sock.psi);
						if need_file {
							let label = entry.as_ref().map_or_else(
								|| unix_or_generic_socket_label(&sock.psi),
								format_socket_label,
							);
							open_files.push(OpenFile {
								fd:   Some(fd_num),
								kind: FileKind::Socket,
								path: label,
							});
						}
						if let Some(entry) = entry {
							ports.push(entry);
						}
					} else if need_file {
						open_files.push(OpenFile {
							fd:   Some(fd_num),
							kind: FileKind::Socket,
							path: String::from("socket"),
						});
					}
				},
				libc::PROX_FDTYPE_VNODE if need_file => {
					if let Some(vnode) = read_vnode_fdinfo(pid, fd_num) {
						let path = c_buf_to_string(vnode.pvip.vip_path.as_flattened());
						let kind =
							vnode_kind(vnode.pvip.vip_vi.vi_type, vnode.pvip.vip_vi.vi_stat.vst_mode);
						open_files.push(OpenFile { fd: Some(fd_num), kind, path });
					}
				},
				libc::PROX_FDTYPE_PIPE if need_file => {
					open_files.push(OpenFile {
						fd:   Some(fd_num),
						kind: FileKind::Pipe,
						path: String::from("pipe"),
					});
				},
				other if need_file => {
					let label = match other {
						libc::PROX_FDTYPE_KQUEUE => "kqueue",
						libc::PROX_FDTYPE_FSEVENTS => "fsevents",
						libc::PROX_FDTYPE_PSHM => "pshm",
						libc::PROX_FDTYPE_PSEM => "psem",
						libc::PROX_FDTYPE_CHANNEL => "channel",
						libc::PROX_FDTYPE_NEXUS => "nexus",
						libc::PROX_FDTYPE_NETPOLICY => "netpolicy",
						_ => "fd",
					};
					open_files.push(OpenFile {
						fd:   Some(fd_num),
						kind: FileKind::Other,
						path: String::from(label),
					});
				},
				_ => {},
			}
		}

		Some(ProcDetail {
			pid,
			born: actual_born.unwrap_or(0),
			ports,
			open_files,
			open_files_total,
			nice: read_nice(pid),
		})
	}

	pub(super) fn find_file_locks(target: &Path, canonical_target: Option<&Path>) -> Vec<FileLock> {
		let mut locks = Vec::new();
		for pid in list_all_pids() {
			let fds = list_fds(pid);
			if fds.is_empty() {
				continue;
			}
			let born = stencil_os::process::birth(pid).unwrap_or(0);
			let mut name: Option<String> = None;
			for fd in fds {
				if fd.proc_fdtype != libc::PROX_FDTYPE_VNODE as u32 {
					continue;
				}
				let Some(vnode) = read_vnode_fdinfo(pid, fd.proc_fd) else {
					continue;
				};
				let vpath = c_buf_to_string(vnode.pvip.vip_path.as_flattened());
				if vpath.is_empty() {
					continue;
				}
				if path_matches(Path::new(&vpath), target, canonical_target) {
					let proc_name = name.get_or_insert_with(|| read_proc_name(pid)).clone();
					locks.push(FileLock { pid, born, proc_name, path: vpath });
				}
			}
		}
		locks
	}

	fn pid_exists(pid: u32) -> bool {
		let Ok(pid_t) = libc::pid_t::try_from(pid) else {
			return false;
		};
		if pid_t <= 0 {
			return false;
		}
		// SAFETY: signal 0 checks existence without delivering a signal.
		if unsafe { libc::kill(pid_t, 0) } == 0 {
			return true;
		}
		std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
	}

	fn list_all_pids() -> Vec<u32> {
		// SAFETY: passing null/0 queries the number of running processes.
		let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
		if count <= 0 {
			return Vec::new();
		}
		let cap = (count as usize).saturating_add(64);
		let mut buf = vec![0 as libc::pid_t; cap];
		let bytes = (buf.len() * size_of::<libc::pid_t>()) as libc::c_int;
		// SAFETY: `buf` is valid writable storage for `bytes` bytes.
		let got = unsafe { libc::proc_listallpids(buf.as_mut_ptr().cast(), bytes) };
		if got <= 0 {
			return Vec::new();
		}
		let n = (got as usize).min(buf.len());
		buf[..n]
			.iter()
			.copied()
			.filter(|&p| p > 0)
			.map(|p| p as u32)
			.collect()
	}

	fn list_fds(pid: u32) -> Vec<libc::proc_fdinfo> {
		let Ok(pid_i) = libc::c_int::try_from(pid) else {
			return Vec::new();
		};
		// SAFETY: null buffer queries the required byte size for this pid's fd
		// table.
		let needed =
			unsafe { libc::proc_pidinfo(pid_i, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
		if needed <= 0 {
			return Vec::new();
		}
		let entry_size = size_of::<libc::proc_fdinfo>();
		let cap = (needed as usize / entry_size).saturating_add(16);
		let mut buf: Vec<libc::proc_fdinfo> = Vec::with_capacity(cap);
		let bytes = (cap * entry_size) as libc::c_int;
		// SAFETY: `buf` has capacity for `bytes` bytes of plain `proc_fdinfo`
		// entries.
		let got = unsafe {
			libc::proc_pidinfo(pid_i, libc::PROC_PIDLISTFDS, 0, buf.as_mut_ptr().cast(), bytes)
		};
		if got <= 0 {
			return Vec::new();
		}
		let count = (got as usize / entry_size).min(cap);
		// SAFETY: `proc_pidinfo` initialized `count` `proc_fdinfo` structs.
		unsafe { buf.set_len(count) };
		buf
	}

	fn read_vnode_fdinfo(pid: u32, fd: i32) -> Option<VnodeFdInfoWithPath> {
		let pid_i = libc::c_int::try_from(pid).ok()?;
		// SAFETY: `VnodeFdInfoWithPath` is plain C data, valid zero-initialized.
		let mut info: VnodeFdInfoWithPath = unsafe { std::mem::zeroed() };
		let size = size_of::<VnodeFdInfoWithPath>() as libc::c_int;
		// SAFETY: `info` is valid writable storage of `size` bytes.
		let got = unsafe {
			libc::proc_pidfdinfo(pid_i, fd, PROC_PIDFDVNODEPATHINFO, (&raw mut info).cast(), size)
		};
		(got == size).then_some(info)
	}

	fn read_socket_fdinfo(pid: u32, fd: i32) -> Option<SocketFdInfo> {
		let pid_i = libc::c_int::try_from(pid).ok()?;
		// SAFETY: `SocketFdInfo` is plain C data, valid zero-initialized.
		let mut info: SocketFdInfo = unsafe { std::mem::zeroed() };
		let size = size_of::<SocketFdInfo>() as libc::c_int;
		// SAFETY: `info` is valid writable storage of `size` bytes.
		let got = unsafe {
			libc::proc_pidfdinfo(pid_i, fd, PROC_PIDFDSOCKETINFO, (&raw mut info).cast(), size)
		};
		(got == size).then_some(info)
	}

	fn read_proc_name(pid: u32) -> String {
		let Ok(pid_i) = libc::c_int::try_from(pid) else {
			return String::new();
		};
		let mut buf = [0 as libc::c_char; 256];
		// SAFETY: `buf` is valid writable storage of `buf.len()` bytes.
		let got = unsafe { libc::proc_name(pid_i, buf.as_mut_ptr().cast(), buf.len() as u32) };
		if got <= 0 {
			return String::new();
		}
		c_buf_to_string(&buf)
	}

	fn read_nice(pid: u32) -> Option<i32> {
		// SAFETY: `__error()` returns a valid pointer to this thread's `errno`.
		unsafe { *libc::__error() = 0 };
		// SAFETY: plain POSIX query for `pid`'s scheduling priority.
		let prio = unsafe { libc::getpriority(libc::PRIO_PROCESS, pid) };
		// SAFETY: `__error()` returns a valid pointer to this thread's `errno`.
		let err = unsafe { *libc::__error() };
		if prio != -1 || err == 0 {
			return Some(prio);
		}
		stencil_os::process::bsd_info(pid).map(|info| info.pbi_nice)
	}

	fn c_buf_to_string(buf: &[libc::c_char]) -> String {
		// SAFETY: `c_char` and `u8` have identical size and alignment.
		let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len()) };
		match CStr::from_bytes_until_nul(bytes) {
			Ok(cstr) => cstr.to_string_lossy().into_owned(),
			Err(_) => String::from_utf8_lossy(bytes).into_owned(),
		}
	}

	const fn vnode_kind(vi_type: libc::c_int, mode: u16) -> FileKind {
		match vi_type {
			VREG | VLNK => FileKind::File,
			VDIR => FileKind::Dir,
			VBLK | VCHR => FileKind::Device,
			VSOCK => FileKind::Socket,
			VFIFO => FileKind::Pipe,
			_ => match mode & libc::S_IFMT {
				libc::S_IFREG | libc::S_IFLNK => FileKind::File,
				libc::S_IFDIR => FileKind::Dir,
				libc::S_IFBLK | libc::S_IFCHR => FileKind::Device,
				libc::S_IFSOCK => FileKind::Socket,
				libc::S_IFIFO => FileKind::Pipe,
				_ => FileKind::Other,
			},
		}
	}

	const fn map_tcp_state(state: libc::c_int) -> SocketState {
		match state {
			TSI_S_LISTEN => SocketState::Listen,
			TSI_S_ESTABLISHED => SocketState::Established,
			TSI_S_CLOSE_WAIT => SocketState::CloseWait,
			TSI_S_TIME_WAIT => SocketState::TimeWait,
			TSI_S_SYN_SENT => SocketState::SynSent,
			TSI_S_FIN_WAIT_1 | TSI_S_FIN_WAIT_2 => SocketState::FinWait,
			_ => SocketState::Other,
		}
	}

	fn socket_to_port_entry(
		pid: u32,
		born: u64,
		proc_name: &str,
		psi: &SocketInfo,
	) -> Option<PortEntry> {
		let (is_tcp, insi, tcp_state) = match psi.soi_kind {
			SOCKINFO_TCP => {
				// SAFETY: `soi_kind == SOCKINFO_TCP` selects the `pri_tcp` union
				// variant.
				let tcp = unsafe { psi.soi_proto.pri_tcp };
				(true, tcp.tcpsi_ini, Some(tcp.tcpsi_state))
			},
			SOCKINFO_IN
				if psi.soi_type == libc::SOCK_DGRAM || psi.soi_protocol == libc::IPPROTO_UDP =>
			{
				// SAFETY: `soi_kind == SOCKINFO_IN` selects the `pri_in` union
				// variant.
				let ini = unsafe { psi.soi_proto.pri_in };
				(false, ini, None)
			},
			_ => return None,
		};

		let local_port = u16::from_be(insi.insi_lport as u16);
		let remote_port = u16::from_be(insi.insi_fport as u16);
		if local_port == 0 && remote_port == 0 {
			return None;
		}
		if tcp_state == Some(TSI_S_CLOSED) && remote_port == 0 {
			return None;
		}

		let (proto, local_addr, remote_addr) =
			if psi.soi_family == libc::AF_INET6 && (insi.insi_vflag & INI_IPV6) != 0 {
				// SAFETY: `INI_IPV6` selects the `ina_6` union arm.
				let laddr = Ipv6Addr::from(unsafe { insi.insi_laddr.ina_6.s6_addr }).to_string();
				// SAFETY: `INI_IPV6` selects the `ina_6` union arm.
				let raddr = Ipv6Addr::from(unsafe { insi.insi_faddr.ina_6.s6_addr }).to_string();
				let proto = if is_tcp {
					SocketProto::Tcp6
				} else {
					SocketProto::Udp6
				};
				(proto, laddr, raddr)
			} else if (insi.insi_vflag & INI_IPV4) != 0 {
				// SAFETY: `INI_IPV4` selects the `ina_46` union arm.
				let laddr =
					Ipv4Addr::from(unsafe { insi.insi_laddr.ina_46.i46a_addr4.s_addr }.to_ne_bytes())
						.to_string();
				// SAFETY: `INI_IPV4` selects the `ina_46` union arm.
				let raddr =
					Ipv4Addr::from(unsafe { insi.insi_faddr.ina_46.i46a_addr4.s_addr }.to_ne_bytes())
						.to_string();
				let proto = if is_tcp {
					SocketProto::Tcp
				} else {
					SocketProto::Udp
				};
				(proto, laddr, raddr)
			} else {
				return None;
			};

		let state = match tcp_state {
			Some(s) => map_tcp_state(s),
			None if remote_port > 0 => SocketState::Established,
			None => SocketState::Listen,
		};
		let (remote_addr, remote_port) = if remote_port > 0 {
			(Some(remote_addr), Some(remote_port))
		} else {
			(None, None)
		};

		Some(PortEntry {
			pid,
			born,
			proc_name: proc_name.to_owned(),
			proto,
			local_addr,
			local_port,
			remote_addr,
			remote_port,
			state,
		})
	}

	fn unix_or_generic_socket_label(psi: &SocketInfo) -> String {
		if psi.soi_kind == SOCKINFO_UN {
			// SAFETY: `soi_kind == SOCKINFO_UN` selects the `pri_un` union
			// variant.
			let un = unsafe { psi.soi_proto.pri_un };
			// SAFETY: `ua_sun` is a plain C struct inside the union.
			let local = c_buf_to_string(unsafe { &un.unsi_addr.ua_sun.sun_path });
			if !local.is_empty() {
				return format!("unix://{local}");
			}
			// SAFETY: `ua_sun` is a plain C struct inside the union.
			let peer = c_buf_to_string(unsafe { &un.unsi_caddr.ua_sun.sun_path });
			if !peer.is_empty() {
				return format!("unix://{peer}");
			}
			return String::from("unix");
		}
		String::from("socket")
	}

	#[cfg(test)]
	mod layout_tests {
		use std::mem::offset_of;

		use super::*;

		#[test]
		fn darwin_libproc_struct_layouts_match_sdk() {
			assert_eq!(size_of::<ProcFileInfo>(), 24);
			assert_eq!(size_of::<VnodeFdInfoWithPath>(), 1200);
			assert_eq!(offset_of!(VnodeFdInfoWithPath, pvip), 24);
			assert_eq!(size_of::<InSockInfo>(), 80);
			assert_eq!(offset_of!(InSockInfo, insi_vflag), 24);
			assert_eq!(offset_of!(InSockInfo, insi_faddr), 32);
			assert_eq!(offset_of!(InSockInfo, insi_laddr), 48);
			assert_eq!(size_of::<TcpSockInfo>(), 120);
			assert_eq!(offset_of!(TcpSockInfo, tcpsi_state), 80);
			assert_eq!(size_of::<UnSockInfo>(), 528);
			assert_eq!(size_of::<SocketInfo>(), 768);
			assert_eq!(offset_of!(SocketInfo, soi_type), 152);
			assert_eq!(offset_of!(SocketInfo, soi_family), 160);
			assert_eq!(offset_of!(SocketInfo, soi_kind), 232);
			assert_eq!(offset_of!(SocketInfo, soi_proto), 240);
			assert_eq!(size_of::<SocketFdInfo>(), 792);
			assert_eq!(offset_of!(SocketFdInfo, psi), 24);
		}
	}
}

// ---------------------------------------------------------------------------
// Linux `/proc` pure-Rust parsers (shared with unit tests on every host)
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "linux", test))]
mod procfs_parse {
	use std::net::{Ipv4Addr, Ipv6Addr};

	use super::{SocketProto, SocketState};

	/// One parsed row from `/proc/net/{tcp,tcp6,udp,udp6}`.
	#[derive(Clone, Debug, PartialEq, Eq)]
	pub(super) struct RawNetSocket {
		pub(super) proto:       SocketProto,
		pub(super) local_addr:  String,
		pub(super) local_port:  u16,
		pub(super) remote_addr: Option<String>,
		pub(super) remote_port: Option<u16>,
		pub(super) state:       SocketState,
		pub(super) inode:       u64,
	}

	pub(super) fn parse_proc_net(proto: SocketProto, content: &str) -> Vec<RawNetSocket> {
		let is_v6 = matches!(proto, SocketProto::Tcp6 | SocketProto::Udp6);
		let is_udp = matches!(proto, SocketProto::Udp | SocketProto::Udp6);
		let mut out = Vec::new();
		for line in content.lines().skip(1) {
			let mut cols = line.split_ascii_whitespace();
			let _sl = cols.next();
			let Some(local) = cols.next() else { continue };
			let Some(remote) = cols.next() else { continue };
			let Some(st_hex) = cols.next() else { continue };
			// Skip tx_queue:rx_queue, tr:tm->when, retrnsmt, uid, timeout.
			let Some(inode_str) = cols.nth(5) else {
				continue;
			};
			let Ok(inode) = inode_str.parse::<u64>() else {
				continue;
			};
			if inode == 0 {
				continue;
			}
			let Some((local_addr, local_port)) = parse_hex_endpoint(local, is_v6) else {
				continue;
			};
			let Some((remote_addr, remote_port)) = parse_hex_endpoint(remote, is_v6) else {
				continue;
			};
			if local_port == 0 && remote_port == 0 {
				continue;
			}
			let Ok(st) = u8::from_str_radix(st_hex, 16) else {
				continue;
			};
			let state = if is_udp {
				if remote_port > 0 {
					SocketState::Established
				} else {
					SocketState::Listen
				}
			} else {
				match st {
					0x01 => SocketState::Established,
					0x02 => SocketState::SynSent,
					0x04 | 0x05 => SocketState::FinWait,
					0x06 => SocketState::TimeWait,
					0x08 => SocketState::CloseWait,
					0x0a => SocketState::Listen,
					_ => SocketState::Other,
				}
			};
			let (remote_addr, remote_port) = if remote_port > 0 {
				(Some(remote_addr), Some(remote_port))
			} else {
				(None, None)
			};
			out.push(RawNetSocket {
				proto,
				local_addr,
				local_port,
				remote_addr,
				remote_port,
				state,
				inode,
			});
		}
		out
	}

	fn parse_hex_endpoint(s: &str, is_v6: bool) -> Option<(String, u16)> {
		let (ip_hex, port_hex) = s.split_once(':')?;
		let port = u16::from_str_radix(port_hex, 16).ok()?;
		let ip = if is_v6 {
			if ip_hex.len() != 32 {
				return None;
			}
			let mut octets = [0u8; 16];
			for i in 0..4 {
				let word = u32::from_str_radix(&ip_hex[i * 8..(i + 1) * 8], 16).ok()?;
				octets[i * 4..(i + 1) * 4].copy_from_slice(&word.to_ne_bytes());
			}
			Ipv6Addr::from(octets).to_string()
		} else {
			if ip_hex.len() != 8 {
				return None;
			}
			let word = u32::from_str_radix(ip_hex, 16).ok()?;
			Ipv4Addr::from(word.to_ne_bytes()).to_string()
		};
		Some((ip, port))
	}

	/// Extracts the socket inode from a `/proc/<pid>/fd/*` symlink target like
	/// `"socket:[12345]"`.
	pub(super) fn parse_socket_inode(target: &str) -> Option<u64> {
		target
			.strip_prefix("socket:[")?
			.strip_suffix(']')?
			.parse()
			.ok()
	}

	/// Field 19 (`nice`) of `/proc/<pid>/stat`.
	pub(super) fn parse_stat_nice(stat: &str) -> Option<i32> {
		let rest = &stat[stat.rfind(')')? + 1..];
		// Field 3 (state) is index 0; field 19 (nice) is index 16.
		rest.split_ascii_whitespace().nth(16)?.parse().ok()
	}
}

#[cfg(target_os = "linux")]
mod platform {
	use std::{
		collections::{HashMap, HashSet},
		fs,
		path::Path,
	};

	use super::{
		FileKind, FileLock, OpenFile, PortEntry, ProcDetail, SocketProto, format_socket_label,
		path_matches,
		procfs_parse::{RawNetSocket, parse_proc_net, parse_socket_inode, parse_stat_nice},
	};

	const NET_TABLES: [(&str, SocketProto); 4] = [
		("/proc/net/tcp", SocketProto::Tcp),
		("/proc/net/tcp6", SocketProto::Tcp6),
		("/proc/net/udp", SocketProto::Udp),
		("/proc/net/udp6", SocketProto::Udp6),
	];

	fn read_all_net_sockets() -> Vec<RawNetSocket> {
		let mut sockets = Vec::new();
		for (path, proto) in NET_TABLES {
			if let Ok(text) = fs::read_to_string(path) {
				sockets.extend(parse_proc_net(proto, &text));
			}
		}
		sockets
	}

	fn read_proc_name(pid: u32) -> String {
		fs::read_to_string(format!("/proc/{pid}/comm"))
			.map(|s| s.trim_end_matches(['\n', '\r']).to_owned())
			.unwrap_or_default()
	}

	fn iter_proc_pids() -> Vec<u32> {
		let Ok(entries) = fs::read_dir("/proc") else {
			return Vec::new();
		};
		entries
			.filter_map(Result::ok)
			.filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
			.collect()
	}

	pub(super) fn list_ports() -> Vec<PortEntry> {
		let sockets = read_all_net_sockets();
		if sockets.is_empty() {
			return Vec::new();
		}
		let wanted_inodes: HashSet<u64> = sockets.iter().map(|s| s.inode).collect();
		let mut owners: HashMap<u64, Vec<(crate::Identity, String)>> = HashMap::new();
		for pid in iter_proc_pids() {
			let Ok(fds) = fs::read_dir(format!("/proc/{pid}/fd")) else {
				continue;
			};
			let owner = crate::Identity { pid, born: stencil_os::process::birth(pid).unwrap_or(0) };
			let mut name: Option<String> = None;
			for entry in fds.filter_map(Result::ok) {
				let Ok(target) = fs::read_link(entry.path()) else {
					continue;
				};
				let Some(inode) = target.to_str().and_then(parse_socket_inode) else {
					continue;
				};
				if wanted_inodes.contains(&inode) {
					let proc_name = name.get_or_insert_with(|| read_proc_name(pid)).clone();
					let list = owners.entry(inode).or_default();
					if !list.iter().any(|(p, _)| *p == owner) {
						list.push((owner, proc_name));
					}
				}
			}
		}

		let mut ports = Vec::new();
		for sock in sockets {
			if let Some(list) = owners.get(&sock.inode) {
				for (owner, proc_name) in list {
					ports.push(PortEntry {
						pid:         owner.pid,
						born:        owner.born,
						proc_name:   proc_name.clone(),
						proto:       sock.proto,
						local_addr:  sock.local_addr.clone(),
						local_port:  sock.local_port,
						remote_addr: sock.remote_addr.clone(),
						remote_port: sock.remote_port,
						state:       sock.state,
					});
				}
			}
		}
		ports
	}

	pub(super) fn inspect_process(
		pid: u32,
		actual_born: Option<u64>,
		max_files: usize,
	) -> Option<ProcDetail> {
		let proc_dir = format!("/proc/{pid}");
		if actual_born.is_none() && !Path::new(&proc_dir).exists() {
			return None;
		}
		let proc_name = read_proc_name(pid);
		let nice = fs::read_to_string(format!("{proc_dir}/stat"))
			.ok()
			.and_then(|s| parse_stat_nice(&s));

		let mut raw_fds: Vec<(i32, String)> = Vec::new();
		let mut sock_inodes = HashSet::new();
		if let Ok(entries) = fs::read_dir(format!("{proc_dir}/fd")) {
			for entry in entries.filter_map(Result::ok) {
				let Some(fd) = entry
					.file_name()
					.to_str()
					.and_then(|s| s.parse::<i32>().ok())
				else {
					continue;
				};
				let Ok(target) = fs::read_link(entry.path()) else {
					continue;
				};
				let target_str = target.to_string_lossy().into_owned();
				if let Some(inode) = parse_socket_inode(&target_str) {
					sock_inodes.insert(inode);
				}
				raw_fds.push((fd, target_str));
			}
		}
		raw_fds.sort_by_key(|(fd, _)| *fd);
		let open_files_total = raw_fds.len();

		let mut by_inode: HashMap<u64, PortEntry> = HashMap::new();
		let mut ports = Vec::new();
		if !sock_inodes.is_empty() {
			for sock in read_all_net_sockets() {
				if sock_inodes.contains(&sock.inode) {
					let entry = PortEntry {
						pid,
						born: actual_born.unwrap_or(0),
						proc_name: proc_name.clone(),
						proto: sock.proto,
						local_addr: sock.local_addr,
						local_port: sock.local_port,
						remote_addr: sock.remote_addr,
						remote_port: sock.remote_port,
						state: sock.state,
					};
					by_inode.insert(sock.inode, entry.clone());
					ports.push(entry);
				}
			}
		}

		let mut open_files = Vec::with_capacity(open_files_total.min(max_files));
		for (fd, target) in raw_fds.into_iter().take(max_files) {
			let (kind, path) = if let Some(inode) = parse_socket_inode(&target) {
				let label = by_inode.get(&inode).map_or(target, format_socket_label);
				(FileKind::Socket, label)
			} else if target.starts_with("pipe:[") {
				(FileKind::Pipe, target)
			} else if target.starts_with("anon_inode:") {
				(FileKind::Other, target)
			} else if target.starts_with("/dev/") {
				(FileKind::Device, target)
			} else {
				let clean = target.strip_suffix(" (deleted)").unwrap_or(&target);
				let kind = if Path::new(clean).is_dir() {
					FileKind::Dir
				} else {
					FileKind::File
				};
				(kind, target)
			};
			open_files.push(OpenFile { fd: Some(fd), kind, path });
		}

		Some(ProcDetail {
			pid,
			born: actual_born.unwrap_or(0),
			ports,
			open_files,
			open_files_total,
			nice,
		})
	}

	pub(super) fn find_file_locks(target: &Path, canonical_target: Option<&Path>) -> Vec<FileLock> {
		let mut locks = Vec::new();
		for pid in iter_proc_pids() {
			let Ok(fds) = fs::read_dir(format!("/proc/{pid}/fd")) else {
				continue;
			};
			let born = stencil_os::process::birth(pid).unwrap_or(0);
			let mut name: Option<String> = None;
			for entry in fds.filter_map(Result::ok) {
				let Ok(link) = fs::read_link(entry.path()) else {
					continue;
				};
				let link_str = link.to_string_lossy();
				if link_str.starts_with("socket:[")
					|| link_str.starts_with("pipe:[")
					|| link_str.starts_with("anon_inode:")
				{
					continue;
				}
				let clean = link_str.strip_suffix(" (deleted)").unwrap_or(&link_str);
				if path_matches(Path::new(clean), target, canonical_target) {
					let proc_name = name.get_or_insert_with(|| read_proc_name(pid)).clone();
					locks.push(FileLock { pid, born, proc_name, path: clean.to_owned() });
				}
			}
		}
		locks
	}
}

// ---------------------------------------------------------------------------
// Windows implementation via dynamically loaded `iphlpapi.dll` & `windows-sys`
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
	use std::{
		collections::HashMap,
		ffi::c_void,
		net::{Ipv4Addr, Ipv6Addr},
		path::Path,
	};

	use windows_sys::Win32::{
		Foundation::{
			CloseHandle, ERROR_INSUFFICIENT_BUFFER, FreeLibrary, HMODULE, INVALID_HANDLE_VALUE,
			NO_ERROR,
		},
		System::{
			Diagnostics::ToolHelp::{
				CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
				TH32CS_SNAPPROCESS,
			},
			LibraryLoader::{GetProcAddress, LoadLibraryW},
			Threading::{
				ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass,
				HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
				PROCESS_QUERY_LIMITED_INFORMATION, REALTIME_PRIORITY_CLASS,
			},
		},
	};

	use super::{FileLock, PortEntry, ProcDetail, SocketProto, SocketState};

	const AF_INET: u32 = 2;
	const AF_INET6: u32 = 23;
	const TCP_TABLE_OWNER_PID_ALL: u32 = 5;
	const UDP_TABLE_OWNER_PID: u32 = 1;

	type GetExtendedTableFn = unsafe extern "system" fn(
		table: *mut c_void,
		size: *mut u32,
		order: i32,
		af: u32,
		class: u32,
		reserved: u32,
	) -> u32;

	#[repr(C)]
	#[derive(Clone, Copy)]
	#[expect(clippy::struct_field_names, reason = "matches Win32 iphlpapi.h MIB table layout")]
	struct MibTcpRowOwnerPid {
		dw_state:       u32,
		dw_local_addr:  u32,
		dw_local_port:  u32,
		dw_remote_addr: u32,
		dw_remote_port: u32,
		dw_owning_pid:  u32,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	struct MibTcp6RowOwnerPid {
		uc_local_addr:      [u8; 16],
		dw_local_scope_id:  u32,
		dw_local_port:      u32,
		uc_remote_addr:     [u8; 16],
		dw_remote_scope_id: u32,
		dw_remote_port:     u32,
		dw_state:           u32,
		dw_owning_pid:      u32,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	#[expect(clippy::struct_field_names, reason = "matches Win32 iphlpapi.h MIB table layout")]
	struct MibUdpRowOwnerPid {
		dw_local_addr: u32,
		dw_local_port: u32,
		dw_owning_pid: u32,
	}

	#[repr(C)]
	#[derive(Clone, Copy)]
	struct MibUdp6RowOwnerPid {
		uc_local_addr:     [u8; 16],
		dw_local_scope_id: u32,
		dw_local_port:     u32,
		dw_owning_pid:     u32,
	}

	struct DllGuard(HMODULE);

	impl Drop for DllGuard {
		fn drop(&mut self) {
			if !self.0.is_null() {
				// SAFETY: `self.0` was obtained from `LoadLibraryW`.
				unsafe { FreeLibrary(self.0) };
			}
		}
	}

	const fn map_tcp_state(state: u32) -> SocketState {
		match state {
			2 => SocketState::Listen,
			3 => SocketState::SynSent,
			5 => SocketState::Established,
			6 | 7 => SocketState::FinWait,
			8 => SocketState::CloseWait,
			11 => SocketState::TimeWait,
			_ => SocketState::Other,
		}
	}

	fn proc_owners() -> HashMap<u32, (String, u64)> {
		let mut map = HashMap::new();
		// SAFETY: plain Toolhelp snapshot; closed below.
		let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
		if snap == INVALID_HANDLE_VALUE {
			return map;
		}
		let mut entry =
			PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
		// SAFETY: `snap` is valid and `entry.dwSize` is initialized.
		let mut more = unsafe { Process32FirstW(snap, &mut entry) } != 0;
		while more {
			let end = entry
				.szExeFile
				.iter()
				.position(|&c| c == 0)
				.unwrap_or(entry.szExeFile.len());
			let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
			let born = stencil_os::process::birth(entry.th32ProcessID).unwrap_or(0);
			map.insert(entry.th32ProcessID, (name, born));
			// SAFETY: as above.
			more = unsafe { Process32NextW(snap, &mut entry) } != 0;
		}
		// SAFETY: `snap` is owned by this function.
		unsafe { CloseHandle(snap) };
		map
	}

	fn query_table<T: Copy>(func: GetExtendedTableFn, af: u32, class: u32) -> Vec<T> {
		let mut size: u32 = 0;
		// SAFETY: null buffer probes the required table size.
		let status = unsafe { func(std::ptr::null_mut(), &mut size, 0, af, class, 0) };
		if status != ERROR_INSUFFICIENT_BUFFER || size < 4 {
			return Vec::new();
		}
		// Extra slack for sockets opened between the probe and read.
		let alloc_bytes = (size as usize).saturating_add(size_of::<T>() * 16);
		let mut buf = vec![0u32; alloc_bytes.div_ceil(4)];
		let mut buf_size = (buf.len() * 4) as u32;
		// SAFETY: `buf` is 4-byte aligned writable storage of `buf_size` bytes.
		let status = unsafe { func(buf.as_mut_ptr().cast(), &mut buf_size, 0, af, class, 0) };
		if status != NO_ERROR || buf.is_empty() {
			return Vec::new();
		}
		let count = buf[0] as usize;
		let avail_bytes = (buf_size as usize).min(buf.len() * 4).saturating_sub(4);
		let max_count = avail_bytes / size_of::<T>();
		let n = count.min(max_count);
		let mut rows = Vec::with_capacity(n);
		// SAFETY: entries start immediately after the leading `u32` count, and
		// `n * size_of::<T>() <= avail_bytes`.
		let base = unsafe { buf.as_ptr().cast::<u8>().add(4) };
		for i in 0..n {
			// SAFETY: `i < n` stays within initialized table bytes.
			let row = unsafe { base.add(i * size_of::<T>()).cast::<T>().read_unaligned() };
			rows.push(row);
		}
		rows
	}

	pub(super) fn list_ports() -> Vec<PortEntry> {
		let dll_name: Vec<u16> = "iphlpapi.dll\0".encode_utf16().collect();
		// SAFETY: `dll_name` is a NUL-terminated UTF-16 string.
		let module = unsafe { LoadLibraryW(dll_name.as_ptr()) };
		if module.is_null() {
			return Vec::new();
		}
		let _guard = DllGuard(module);
		let owners = proc_owners();
		let mut ports = Vec::new();

		// SAFETY: `module` is a live loaded library and the proc name is
		// NUL-terminated.
		if let Some(raw_fn) =
			unsafe { GetProcAddress(module, c"GetExtendedTcpTable".as_ptr().cast()) }
		{
			// SAFETY: `GetExtendedTcpTable` matches `GetExtendedTableFn`'s Win32
			// ABI.
			let get_tcp = unsafe {
				std::mem::transmute::<unsafe extern "system" fn() -> isize, GetExtendedTableFn>(raw_fn)
			};
			for row in query_table::<MibTcpRowOwnerPid>(get_tcp, AF_INET, TCP_TABLE_OWNER_PID_ALL) {
				let local_port = u16::from_be(row.dw_local_port as u16);
				let remote_port = u16::from_be(row.dw_remote_port as u16);
				if local_port == 0 && remote_port == 0 {
					continue;
				}
				let state = map_tcp_state(row.dw_state);
				let (remote_addr, remote_port) = if remote_port > 0 && state != SocketState::Listen {
					(
						Some(Ipv4Addr::from(row.dw_remote_addr.to_ne_bytes()).to_string()),
						Some(remote_port),
					)
				} else {
					(None, None)
				};
				let (proc_name, born) = owners.get(&row.dw_owning_pid).cloned().unwrap_or_default();
				ports.push(PortEntry {
					pid: row.dw_owning_pid,
					born,
					proc_name,
					proto: SocketProto::Tcp,
					local_addr: Ipv4Addr::from(row.dw_local_addr.to_ne_bytes()).to_string(),
					local_port,
					remote_addr,
					remote_port,
					state,
				});
			}
			for row in query_table::<MibTcp6RowOwnerPid>(get_tcp, AF_INET6, TCP_TABLE_OWNER_PID_ALL) {
				let local_port = u16::from_be(row.dw_local_port as u16);
				let remote_port = u16::from_be(row.dw_remote_port as u16);
				if local_port == 0 && remote_port == 0 {
					continue;
				}
				let state = map_tcp_state(row.dw_state);
				let (remote_addr, remote_port) = if remote_port > 0 && state != SocketState::Listen {
					(Some(Ipv6Addr::from(row.uc_remote_addr).to_string()), Some(remote_port))
				} else {
					(None, None)
				};
				let (proc_name, born) = owners.get(&row.dw_owning_pid).cloned().unwrap_or_default();
				ports.push(PortEntry {
					pid: row.dw_owning_pid,
					born,
					proc_name,
					proto: SocketProto::Tcp6,
					local_addr: Ipv6Addr::from(row.uc_local_addr).to_string(),
					local_port,
					remote_addr,
					remote_port,
					state,
				});
			}
		}

		// SAFETY: `module` is a live loaded library and the proc name is
		// NUL-terminated.
		if let Some(raw_fn) =
			unsafe { GetProcAddress(module, c"GetExtendedUdpTable".as_ptr().cast()) }
		{
			// SAFETY: `GetExtendedUdpTable` matches `GetExtendedTableFn`'s Win32
			// ABI.
			let get_udp = unsafe {
				std::mem::transmute::<unsafe extern "system" fn() -> isize, GetExtendedTableFn>(raw_fn)
			};
			for row in query_table::<MibUdpRowOwnerPid>(get_udp, AF_INET, UDP_TABLE_OWNER_PID) {
				let local_port = u16::from_be(row.dw_local_port as u16);
				if local_port == 0 {
					continue;
				}
				let (proc_name, born) = owners.get(&row.dw_owning_pid).cloned().unwrap_or_default();
				ports.push(PortEntry {
					pid: row.dw_owning_pid,
					born,
					proc_name,
					proto: SocketProto::Udp,
					local_addr: Ipv4Addr::from(row.dw_local_addr.to_ne_bytes()).to_string(),
					local_port,
					remote_addr: None,
					remote_port: None,
					state: SocketState::Listen,
				});
			}
			for row in query_table::<MibUdp6RowOwnerPid>(get_udp, AF_INET6, UDP_TABLE_OWNER_PID) {
				let local_port = u16::from_be(row.dw_local_port as u16);
				if local_port == 0 {
					continue;
				}
				let (proc_name, born) = owners.get(&row.dw_owning_pid).cloned().unwrap_or_default();
				ports.push(PortEntry {
					pid: row.dw_owning_pid,
					born,
					proc_name,
					proto: SocketProto::Udp6,
					local_addr: Ipv6Addr::from(row.uc_local_addr).to_string(),
					local_port,
					remote_addr: None,
					remote_port: None,
					state: SocketState::Listen,
				});
			}
		}

		ports
	}

	pub(super) fn inspect_process(
		pid: u32,
		actual_born: Option<u64>,
		_max_files: usize,
	) -> Option<ProcDetail> {
		if actual_born.is_none() && !proc_owners().contains_key(&pid) {
			return None;
		}
		let ports = list_ports().into_iter().filter(|p| p.pid == pid).collect();
		let nice = read_nice(pid);
		Some(ProcDetail {
			pid,
			born: actual_born.unwrap_or(0),
			ports,
			open_files: Vec::new(),
			open_files_total: 0,
			nice,
		})
	}

	pub(super) const fn find_file_locks(
		_target: &Path,
		_canonical_target: Option<&Path>,
	) -> Vec<FileLock> {
		Vec::new()
	}

	fn read_nice(pid: u32) -> Option<i32> {
		// SAFETY: opens a query-only handle; closed below.
		let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
		if handle.is_null() {
			return None;
		}
		// SAFETY: `handle` is a live query-permitted process handle.
		let class = unsafe { GetPriorityClass(handle) };
		// SAFETY: `handle` is owned by this function.
		unsafe { CloseHandle(handle) };
		match class {
			IDLE_PRIORITY_CLASS => Some(19),
			BELOW_NORMAL_PRIORITY_CLASS => Some(10),
			NORMAL_PRIORITY_CLASS => Some(0),
			ABOVE_NORMAL_PRIORITY_CLASS => Some(-5),
			HIGH_PRIORITY_CLASS => Some(-10),
			REALTIME_PRIORITY_CLASS => Some(-20),
			_ => None,
		}
	}
}

#[cfg(all(desktop, not(any(target_os = "macos", target_os = "linux", windows))))]
mod platform {
	use std::path::Path;

	use super::{FileLock, PortEntry, ProcDetail};

	pub(super) const fn list_ports() -> Vec<PortEntry> {
		Vec::new()
	}

	pub(super) const fn inspect_process(
		_pid: u32,
		_actual_born: Option<u64>,
		_max_files: usize,
	) -> Option<ProcDetail> {
		None
	}

	pub(super) const fn find_file_locks(
		_target: &Path,
		_canonical_target: Option<&Path>,
	) -> Vec<FileLock> {
		Vec::new()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn synthetic_ports_and_inspect_are_deterministic() {
		let ports = synthetic_ports();
		assert!(
			ports
				.iter()
				.any(|p| p.pid == 1302 && p.local_port == 3000 && p.state == SocketState::Listen)
		);
		assert!(
			ports
				.iter()
				.any(|p| p.pid == 1410 && p.local_port == 8000 && p.state == SocketState::Listen)
		);
		assert!(
			ports
				.iter()
				.any(|p| p.pid == 1505 && p.local_port == 5432 && p.state == SocketState::Listen)
		);
		assert!(ports.iter().any(|p| {
			p.pid == crate::synthetic::OWN && p.proto == SocketProto::Udp && p.local_port == 8376
		}));
		assert!(ports.iter().any(|p| {
			p.pid == 1720
				&& p.state == SocketState::Established
				&& p.remote_addr.as_deref() == Some("198.51.100.12")
				&& p.remote_port == Some(22)
		}));
		// Listening entries come before established entries.
		let first_est = ports
			.iter()
			.position(|p| p.state == SocketState::Established)
			.expect("has established port");
		let last_listen = ports
			.iter()
			.rposition(|p| p.state == SocketState::Listen)
			.expect("has listening port");
		assert!(last_listen < first_est);

		let detail = synthetic_inspect_process(1290, 2).expect("rustc exists");
		assert_eq!(detail.open_files.len(), 2);
		assert!(detail.open_files_total >= 4);
		assert_eq!(detail.nice, Some(4));
		assert!(synthetic_inspect_process(999_999, 16).is_none());

		let locks = synthetic_find_file_locks(Path::new("/Users/ada/stencil/src/main.rs"));
		assert_eq!(locks.len(), 1);
		assert_eq!(locks[0].pid, 1240);
		assert_eq!(locks[0].proc_name, "nvim");

		let dir_locks = synthetic_find_file_locks(Path::new("/opt/homebrew/var/postgresql@17"));
		assert!(
			dir_locks
				.iter()
				.any(|l| l.pid == 1505 && l.proc_name == "postgres")
		);
	}

	#[test]
	fn procfs_net_and_stat_parsers_decode_ipv4_ipv6_and_nice() {
		let tcp4 = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 42001 1 \
		            0000000000000000 100 0 0 10 0
   1: 0100007F:D61A 0100007F:0BB8 01 00000000:00000000 00:00000000 00000000  1000        0 42002 1 \
		            0000000000000000 20 4 30 10 -1
";
		let rows = procfs_parse::parse_proc_net(SocketProto::Tcp, tcp4);
		assert_eq!(rows.len(), 2);
		assert_eq!(rows[0].local_port, 3000);
		assert_eq!(rows[0].state, SocketState::Listen);
		assert_eq!(rows[0].remote_addr, None);
		assert_eq!(rows[0].inode, 42001);
		#[cfg(target_endian = "little")]
		assert_eq!(rows[0].local_addr, "127.0.0.1");
		assert_eq!(rows[1].state, SocketState::Established);
		assert_eq!(rows[1].remote_port, Some(3000));

		let tcp6 = "\
  sl  local_address                         remote_address                        st tx_queue \
		            rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:1F40 00000000000000000000000000000000:0000 0A \
		            00000000:00000000 00:00000000 00000000  1000        0 55001
";
		let rows6 = procfs_parse::parse_proc_net(SocketProto::Tcp6, tcp6);
		assert_eq!(rows6.len(), 1);
		assert_eq!(rows6[0].local_port, 8000);
		assert_eq!(rows6[0].state, SocketState::Listen);
		#[cfg(target_endian = "little")]
		assert_eq!(rows6[0].local_addr, "::1");

		assert_eq!(procfs_parse::parse_socket_inode("socket:[42001]"), Some(42001));
		assert_eq!(procfs_parse::parse_socket_inode("pipe:[123]"), None);

		let stat = "1234 (my (app)) S 1 1234 1234 0 -1 4194304 1 0 0 0 10 5 0 0 25 5 4 0 98765";
		assert_eq!(procfs_parse::parse_stat_nice(stat), Some(5));
	}

	#[cfg(any(target_os = "macos", target_os = "linux"))]
	#[test]
	fn live_inspect_finds_own_listener_open_file_and_checks_birth() {
		use std::{
			fs::OpenOptions,
			net::{TcpListener, UdpSocket},
		};

		let listener = TcpListener::bind("127.0.0.1:0").expect("bind tcp listener");
		let tcp_port = listener.local_addr().unwrap().port();
		let udp = UdpSocket::bind("127.0.0.1:0").expect("bind udp socket");
		let udp_port = udp.local_addr().unwrap().port();

		let tmp_path = std::env::temp_dir().join(format!(
			"stencil_procs_inspect_test_{}_{}.tmp",
			std::process::id(),
			tcp_port
		));
		let held_file = OpenOptions::new()
			.create(true)
			.truncate(true)
			.read(true)
			.write(true)
			.open(&tmp_path)
			.expect("open temp file");

		let pid = std::process::id();
		let born = stencil_os::process::birth(pid).expect("own birth");

		let all_ports = list_ports();
		assert!(
			all_ports.iter().any(|p| {
				p.pid == pid
					&& p.born == born
					&& p.proto == SocketProto::Tcp
					&& p.local_port == tcp_port
					&& p.state == SocketState::Listen
			}),
			"expected tcp listener on {tcp_port} in {all_ports:?}"
		);
		assert!(
			all_ports.iter().any(|p| {
				p.pid == pid
					&& p.born == born
					&& p.proto == SocketProto::Udp
					&& p.local_port == udp_port
					&& p.state == SocketState::Listen
			}),
			"expected udp socket on {udp_port} in {all_ports:?}"
		);

		let detail = inspect_process(pid, born, 512).expect("inspect own process");
		assert_eq!(detail.pid, pid);
		assert_eq!(detail.born, born);
		assert!(detail.nice.is_some());
		assert!(detail.ports.iter().any(|p| p.local_port == tcp_port));
		assert!(detail.open_files_total >= detail.open_files.len());
		let tmp_name = tmp_path.file_name().unwrap().to_str().unwrap();
		assert!(
			detail.open_files.iter().any(|f| f.path.ends_with(tmp_name)),
			"expected temp file {tmp_name} in open_files: {:?}",
			detail.open_files
		);

		// Capping `max_files` keeps the full count in `open_files_total`.
		let capped = inspect_process(pid, born, 2).expect("capped inspect");
		assert!(capped.open_files.len() <= 2);
		assert!(capped.open_files_total >= detail.open_files.len());

		// Wrong birth fails closed.
		assert!(inspect_process(pid, born.wrapping_add(1), 64).is_none());

		// File lock lookup finds our open temp file (even via macOS /var ->
		// /private/var symlink).
		let locks = find_file_locks(&tmp_path);
		assert!(
			locks
				.iter()
				.any(|l| l.pid == pid && l.born == born && l.path.ends_with(tmp_name)),
			"expected lock by pid {pid} on {}, got {locks:?}",
			tmp_path.display()
		);

		drop(held_file);
		drop(listener);
		drop(udp);
		let _ = std::fs::remove_file(&tmp_path);
	}
}
