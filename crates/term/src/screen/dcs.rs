//! DCS strings: DECRQSS, XTGETTCAP, synchronized-update BSU/ESU, kitty's
//! remote-control framing and `kitten ssh`'s requests.

use super::Screen;

impl Screen {
	/// A DCS string (every byte after `ESC P`, without the `ESC \`).
	pub(super) fn dcs_dispatch(&mut self, data: &[u8]) {
		if data.len() < 2 {
			return;
		}
		match (data[0], data[1]) {
			// DECRQSS (`DCS $ q …`) and XTGETTCAP (`DCS + q …`).
			(b'$', b'q') => self.decrqss(&data[2..]),
			(b'+', b'q') => {
				let mut info = self.config.query.clone();
				info.with_screen(super::reports::KITTY_VERSION, &self.palette, &self.config);
				let reply = crate::terminfo::xtgettcap(&data[2..], &info);
				self.replies.extend_from_slice(&reply);
			},
			// BSU / ESU: mode 2026 as a DCS string.
			(b'=', b'1' | b'2') if data.len() > 2 && data[2] == b's' => {
				self.modes.synchronized = data[1] == b'1';
			},
			_ => {
				if let Some(request) = crate::kitten::Request::parse(data) {
					self.kitten_request(request);
				} else if let Some(command) = data.strip_prefix(b"@kitty-cmd") {
					self.remote_control(command);
				}
			},
		}
	}
}
