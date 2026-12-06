//! ureq agents whose name lookups start their threads through this crate.
//!
//! ureq's own resolver looks a name up on a fresh `std::thread` whenever a
//! request has a deadline, and panics when the OS refuses that thread (out of
//! memory or thread slots). [`Resolver`] starts it with [`Builder`] instead,
//! so a refused thread fails that one request with an I/O error.

use std::io;

use ureq::{
	Agent,
	config::Config,
	http::Uri,
	unversioned::{
		resolver::{self, DefaultResolver, ResolvedSocketAddrs},
		transport::{DefaultConnector, NextTimeout, time::Duration},
	},
};

use crate::{Builder, Qos};

/// An agent with ureq's own connector (TCP, proxies, TLS) and [`Resolver`].
pub fn agent(config: Config) -> Agent {
	Agent::with_parts(config, DefaultConnector::default(), Resolver)
}

/// ureq's [`DefaultResolver`], with the lookup a deadline bounds run on a
/// [`Builder`] thread.
#[derive(Clone, Copy, Debug, Default)]
pub struct Resolver;

impl resolver::Resolver for Resolver {
	fn resolve(
		&self,
		uri: &Uri,
		config: &Config,
		timeout: NextTimeout,
	) -> Result<ResolvedSocketAddrs, ureq::Error> {
		// Without a deadline ureq looks up on the calling thread.
		if timeout.after.is_not_happening() {
			return DefaultResolver::default().resolve(uri, config, timeout);
		}
		let (uri, config) = (uri.clone(), config.clone());
		let unbounded = NextTimeout { after: Duration::NotHappening, ..timeout };
		let (sender, receiver) = flume::bounded(1);
		Builder::new("stencil-resolve", Qos::User).spawn(move || {
			// The caller gave up at its deadline when the receiver is gone.
			let _ = sender.send(DefaultResolver::default().resolve(&uri, &config, unbounded));
		})?;
		match receiver.recv_timeout(*timeout.after) {
			Ok(resolved) => resolved,
			Err(flume::RecvTimeoutError::Timeout) => Err(ureq::Error::Timeout(timeout.reason)),
			Err(flume::RecvTimeoutError::Disconnected) => {
				Err(io::Error::other("the name lookup thread ended without an answer").into())
			}
		}
	}
}
