//! This host's network interfaces, as `getifaddrs` lists them, and (macOS)
//! the HTTPS proxy its network settings name.
//!
//! [`addresses`] reads every IPv4 and IPv6 address of every interface, in the
//! system's order, with the interface's name and whether it is up.
//! `system_https_proxy` reads System Settings' "Secure web proxy (HTTPS)".

use std::{
	ffi::CStr,
	io,
	net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

/// An IP address of one of this host's network interfaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
	/// The interface's name (`en0`, `eth0`, `tailscale0`, `utun3`).
	pub interface: String,
	/// The address.
	pub ip:        IpAddr,
	/// Whether the interface is up (`IFF_UP`).
	pub up:        bool,
}

/// Every IPv4 and IPv6 address of this host's interfaces, in the system's
/// order (as `ifconfig` lists them); an interface with several addresses
/// appears once for each.
///
/// # Errors
/// When `getifaddrs` fails (out of memory or descriptors).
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
