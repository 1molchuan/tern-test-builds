//! This host's network interfaces, as `getifaddrs` (Windows:
//! `GetAdaptersAddresses`) lists them, and (macOS) the HTTPS proxy its
//! network settings name.
//!
//! [`addresses`] reads every IPv4 and IPv6 address of every interface, in the
//! system's order, with the interface's name and whether it is up.
//! `system_https_proxy` reads System Settings' "Secure web proxy (HTTPS)".

#[cfg(unix)]
use std::ffi::CStr;
use std::{
	io,
	net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

/// An IP address of one of this host's network interfaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
	/// The interface's name (`en0`, `eth0`, `tailscale0`, `utun3`; on
	/// Windows the adapter's friendly name: `Ethernet`, `Wi-Fi`,
	/// `Tailscale`).
	pub interface: String,
	/// The address.
	pub ip:        IpAddr,
	/// Whether the interface is up (`IFF_UP`; on Windows, its operational
	/// status is up).
	pub up:        bool,
}

/// Every IPv4 and IPv6 address of this host's interfaces, in the system's
/// order (as `ifconfig` lists them); an interface with several addresses
/// appears once for each.
///
/// # Errors
/// When `getifaddrs` fails (out of memory or descriptors).
#[cfg(unix)]
pub fn addresses() -> io::Result<Vec<Address>> {
	let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
	// SAFETY: getifaddrs stores a list this function owns until freeifaddrs.
	if unsafe { libc::getifaddrs(&raw mut list) } != 0 {
		return Err(io::Error::last_os_error());
	}
	let mut out = Vec::new();
	let mut cursor = list;
	while !cursor.is_null() {
		// SAFETY: `cursor` is a node of the list getifaddrs returned, alive
		// until freeifaddrs.
		let ifa = unsafe { &*cursor };
		cursor = ifa.ifa_next;
		if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
			continue;
		}
		// SAFETY: a non-null `ifa_addr` points at a sockaddr whose family
		// says its layout.
		let ip = unsafe {
			match i32::from((*ifa.ifa_addr).sa_family) {
				libc::AF_INET => {
					let sin = &*ifa.ifa_addr.cast::<libc::sockaddr_in>();
					IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
				},
				libc::AF_INET6 => {
					let sin6 = &*ifa.ifa_addr.cast::<libc::sockaddr_in6>();
					IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.s6_addr))
				},
				_ => continue,
			}
		};
		// SAFETY: a non-null `ifa_name` is a NUL-terminated string owned by
		// the list.
		let interface = unsafe { CStr::from_ptr(ifa.ifa_name) }
			.to_string_lossy()
			.into_owned();
		let up = ifa.ifa_flags & libc::IFF_UP as libc::c_uint != 0;
		out.push(Address { interface, ip, up });
	}
	// SAFETY: `list` came from getifaddrs and is freed once; no reference into
	// it survives.
	unsafe { libc::freeifaddrs(list) };
	Ok(out)
}

/// Every unicast IPv4 and IPv6 address of this host's adapters.
///
/// In the system's order (as `ipconfig` lists them), each with its adapter's
/// friendly name; an adapter with several addresses appears once for each.
///
/// # Errors
/// When `GetAdaptersAddresses` fails.
#[cfg(windows)]
pub fn addresses() -> io::Result<Vec<Address>> {
	use windows_sys::Win32::{
		Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR},
		NetworkManagement::{
			IpHelper::{
				GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
				GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
			},
			Ndis::IfOperStatusUp,
		},
		Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6},
	};
	/// Tries at most: an adapter may come between asking the size and
	/// filling it in.
	const ATTEMPTS: usize = 4;
	let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
	// What Microsoft suggests starting with; the call says when it needs more.
	let mut size: u32 = 15 * 1024;
	// `u64`s: the adapters' records are 8-byte aligned.
	let mut buffer: Vec<u64> = Vec::new();
	let mut attempt = 0;
	loop {
		buffer.resize((size as usize).div_ceil(size_of::<u64>()), 0);
		// SAFETY: `buffer` holds at least `size` writable bytes, aligned for
		// the records written there.
		let status = unsafe {
			GetAdaptersAddresses(
				u32::from(AF_UNSPEC),
				flags,
				std::ptr::null(),
				buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
				&raw mut size,
			)
		};
		attempt += 1;
		match status {
			NO_ERROR => break,
			ERROR_NO_DATA => return Ok(Vec::new()),
			ERROR_BUFFER_OVERFLOW if attempt < ATTEMPTS => {},
			error => return Err(io::Error::from_raw_os_error(error.cast_signed())),
		}
	}
	let mut out = Vec::new();
	let mut adapter = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
	while !adapter.is_null() {
		// SAFETY: `adapter` is a record of the list GetAdaptersAddresses wrote
		// into `buffer`, alive until it drops.
		let record = unsafe { &*adapter };
		adapter = record.Next.cast_const();
		let interface = if record.FriendlyName.is_null() {
			String::new()
		} else {
			// SAFETY: a non-null `FriendlyName` is a NUL-terminated UTF-16
			// string in `buffer`.
			let name = unsafe {
				let mut len = 0;
				while *record.FriendlyName.add(len) != 0 {
					len += 1;
				}
				std::slice::from_raw_parts(record.FriendlyName, len)
			};
			String::from_utf16_lossy(name)
		};
		let up = record.OperStatus == IfOperStatusUp;
		let mut unicast = record.FirstUnicastAddress;
		while !unicast.is_null() {
			// SAFETY: `unicast` is a node of the adapter's list, in `buffer`.
			let entry = unsafe { &*unicast };
			unicast = entry.Next;
			let sockaddr = entry.Address.lpSockaddr;
			if sockaddr.is_null() {
				continue;
			}
			// SAFETY: a non-null `lpSockaddr` points at a socket address
			// whose family says its layout.
			let ip = unsafe {
				match (*sockaddr).sa_family {
					AF_INET => {
						let sin = &*sockaddr.cast::<SOCKADDR_IN>();
						IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr)))
					},
					AF_INET6 => {
						let sin6 = &*sockaddr.cast::<SOCKADDR_IN6>();
						IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.u.Byte))
					},
					_ => continue,
				}
			};
			out.push(Address { interface: interface.clone(), ip, up });
		}
	}
	Ok(out)
}

/// The HTTPS proxy that macOS network settings turn on.
///
/// The HTTPS proxy the macOS network settings turn on (System Settings ›
/// Network › Details › Proxies › Secure web proxy (HTTPS)), which a process
/// launchd or the Dock started finds in no environment variable: its
/// `http://host:port`, and the hosts it bypasses ("Bypass proxy settings
/// for these hosts & domains") as a `NO_PROXY` list (`*.corp` as `corp`,
/// which takes its subdomains too).
/// `None` when none is on, or only an automatic configuration (a PAC file,
/// WPAD) is, which takes a JavaScript engine to evaluate.
#[cfg(target_os = "macos")]
#[must_use]
pub fn system_https_proxy() -> Option<(String, String)> {
	use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
	use objc2_system_configuration::SCDynamicStore;
	let proxies = SCDynamicStore::proxies(None)?;
	// SAFETY: the proxy settings map `CFString` keys (`kSCPropNetProxies…`)
	// to CF values.
	let proxies = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(proxies) };
	let get = |key: &'static str| proxies.get(&CFString::from_static_str(key));
	let number = |key: &'static str| {
		get(key)
			.and_then(|value| value.downcast::<CFNumber>().ok())
			.and_then(|n| n.as_i64())
	};
	if number("HTTPSEnable").is_none_or(|on| on == 0) {
		return None;
	}
	let host = get("HTTPSProxy")?.downcast::<CFString>().ok()?.to_string();
	let host = host.trim();
	if host.is_empty() {
		return None;
	}
	let proxy = match number("HTTPSPort").filter(|&port| port > 0) {
		Some(port) => format!("http://{host}:{port}"),
		None => format!("http://{host}"),
	};
	let bypass = get("ExceptionsList")
		.and_then(|value| value.downcast::<CFArray>().ok())
		.map_or_else(Default::default, |list| {
			// SAFETY: the exceptions are an array of CF values (strings).
			let list = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(list) };
			list
				.iter()
				.filter_map(|entry| entry.downcast::<CFString>().ok())
				.map(|entry| {
					let entry = entry.to_string();
					entry
						.strip_prefix("*.")
						.map_or_else(|| entry.clone(), str::to_owned)
				})
				.collect::<Vec<_>>()
				.join(",")
		});
	Some((proxy, bypass))
}
