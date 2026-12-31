//! Requests to Stencil's services, from any native target.
//!
//! The HTTP client ([`http_agent`], [`build_http_agent`]), the build
//! service's origin ([`build_url`]: a distribution of one's own has its own),
//! this build's name there ([`target`]), whether this build reports to it
//! ([`reports`]) and what its answer to a report means for the copy kept here
//! ([`keep`]).

use std::time::Duration;

use crate::dist::{CONFIG, Config, PRODUCT};

mod tcp;

/// Environment variable naming another build service origin (a local one
/// in development).
pub const BUILD_URL_ENV: &str = "TERN_BUILD_URL";

/// The build service when [`BUILD_URL_ENV`] is unset.
pub const DEFAULT_BUILD_URL: &str = "https://build.stencil.so";

/// How long a service may take to start answering.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

/// The HTTP agent for Stencil: rustls with the platform's trust store,
/// connecting within 10 s, non-2xx statuses as responses, redirects not
/// followed, over TCP connections that read an answer the server reset
/// after rather than fail ([`tcp`]). `total` bounds each request, headers
/// and body (`None`: only the body, within an hour: a download).
pub(crate) fn http_agent(total: Option<Duration>) -> ureq::Agent {
	http_agent_with(total, None)
}

/// The build and account services' agent for `url`, falling back to macOS proxy
/// settings only when the process has no proxy environment overrides.
pub(crate) fn build_http_agent(url: &str, total: Option<Duration>) -> ureq::Agent {
	let proxy = stencil_net::infra::system_proxy_for(url)
		.and_then(|proxy| ureq::Proxy::new(proxy.as_str()).ok());
	http_agent_with(total, proxy)
}

/// Shares the Stencil transport, keeping ureq's environment proxy unless
/// a system proxy has been selected for this request.
fn http_agent_with(total: Option<Duration>, system_proxy: Option<ureq::Proxy>) -> ureq::Agent {
	let config = stencil_thread::ureq::config()
		.timeout_global(total)
		.timeout_connect(Some(Duration::from_secs(10)))
		.timeout_recv_response(Some(RESPONSE_TIMEOUT))
		.timeout_recv_body(total.is_none().then_some(Duration::from_hours(1)))
		.http_status_as_error(false)
		.max_redirects(0)
		.user_agent(format!("Tern/{}", crate::VERSION));
	let config = if let Some(proxy) = system_proxy {
		config.proxy(Some(proxy))
	} else {
		config
	};
	ureq::Agent::with_parts(config.build(), tcp::connector(), stencil_thread::ureq::Resolver)
}

/// The build service Tern comes from: [`BUILD_URL_ENV`] when set, else the
/// distribution's origin ([`crate::dist`]) or [`DEFAULT_BUILD_URL`]; without
/// a trailing slash. Wherever it is, a build counts only signed.
pub fn build_url() -> String {
	product_url(PRODUCT)
}

/// The build service `product` (Tern, or a tool it manages) comes from.
pub(crate) fn product_url(product: &str) -> String {
	origin_of(CONFIG, product, std::env::var(BUILD_URL_ENV).ok())
}

/// [`product_url`] for a Tern of `config` with [`BUILD_URL_ENV`] `named`. In
/// a distribution of one's own that names where Tern comes from alone: the
/// other products stay Stencil's.
fn origin_of(config: Config<'_>, product: &str, named: Option<String>) -> String {
	named
		.filter(|_| !config.custom() || product == PRODUCT)
		.map(|v| v.trim().trim_end_matches('/').to_owned())
		.filter(|v| !v.is_empty())
		.unwrap_or_else(|| config.origin(product).to_owned())
}

/// `text`, which names build.stencil.so as where Tern comes from, naming
/// the distribution's host in one of one's own.
#[cfg(desktop)]
pub(crate) fn naming_source(text: &str) -> String {
	let host = |url: &str| {
		url.split_once("://")
			.map_or(url, |(_, rest)| rest)
			.to_owned()
	};
	text.replace(&host(DEFAULT_BUILD_URL), &host(CONFIG.origin(PRODUCT)))
}

/// This build's target on the build service (`{platform}-{arch}`).
pub const fn target() -> &'static str {
	if cfg!(target_os = "macos") {
		if cfg!(target_arch = "aarch64") {
			"macos-arm64"
		} else {
			"macos-x86_64"
		}
	} else if cfg!(target_os = "windows") {
		if cfg!(target_arch = "aarch64") {
			"windows-arm64"
		} else {
			"windows-x86_64"
		}
	} else if cfg!(target_os = "android") {
		if cfg!(target_arch = "aarch64") {
			"android-arm64"
		} else {
			"android-x86_64"
		}
	} else if cfg!(target_os = "ios") {
		"ios-arm64"
	} else if cfg!(target_env = "musl") {
		if cfg!(target_arch = "aarch64") {
			"linux-musl-arm64"
		} else {
			"linux-musl-x86_64"
		}
	} else if cfg!(target_arch = "aarch64") {
		"linux-arm64"
	} else {
		"linux-x86_64"
	}
}

/// Whether this build sends its reports unless told otherwise ([`forced`]):
/// one its maker packaged, which names its commit. A copy its user compiled
/// with the shipping profile, as the Nix package is, only saves them: what it
/// was made from may be a distribution's source.
pub(crate) fn reports() -> bool {
	cfg!(stencil_shipping) && crate::commit().is_some()
}

/// Whether a report the build service answered `status` for (`None`: it
/// was not reached) stays for a later run: rate limits, server errors and
/// the network pass; anything else (taken, malformed, too large, unknown
/// product) won't change.
pub(crate) const fn keep(status: Option<u16>) -> bool {
	match status {
		None => true,
		Some(status) => matches!(status, 408 | 429 | 500..=599),
	}
}

/// A `0`-or-`1` environment override's verdict (`TERN_REPORTS`,
/// `TERN_CRASH_REPORTS`): `Some` for `0` or `1`.
pub(crate) fn forced(value: Option<&str>) -> Option<bool> {
	match value?.trim() {
		"0" => Some(false),
		"1" => Some(true),
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn taken_or_refused_reports_go_and_unreachable_or_busy_ones_stay() {
		for status in [202, 200, 400, 404, 413] {
			assert!(!keep(Some(status)), "{status} deletes");
		}
		for status in [None, Some(429), Some(500), Some(502), Some(503), Some(408)] {
			assert!(keep(status), "{status:?} keeps");
		}
	}

	#[test]
	fn the_variable_forces_either_way_and_anything_else_defers() {
		assert_eq!(forced(Some("0")), Some(false));
		assert_eq!(forced(Some(" 1 ")), Some(true));
		assert_eq!(forced(Some("yes")), None);
		assert_eq!(forced(None), None);
	}

	/// The addresses Tern and what it manages come from, by whose Tern it is
	/// and what [`BUILD_URL_ENV`] names.
	#[test]
	fn only_a_distributions_tern_comes_from_its_origin() {
		use crate::dist::tests::{OWN, STENCIL};
		let local = || Some(String::from(" http://127.0.0.1:8080/ "));
		assert_eq!(origin_of(OWN, "tern", None), "https://dist.example/tern");
		assert_eq!(origin_of(OWN, "tern", local()), "http://127.0.0.1:8080");
		assert_eq!(origin_of(OWN, "tern", Some(String::new())), "https://dist.example/tern");
		assert_eq!(origin_of(OWN, "omp", local()), DEFAULT_BUILD_URL);
		for product in ["tern", "omp"] {
			assert_eq!(origin_of(STENCIL, product, None), DEFAULT_BUILD_URL);
			assert_eq!(origin_of(STENCIL, product, local()), "http://127.0.0.1:8080");
		}
	}
}
