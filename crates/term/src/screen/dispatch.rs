//! Routes parsed input into the screen: the [`Handler`] side of [`Screen`].
//! Each kind of sequence is handled in its topic module. While a command
//! lens captures, what it takes goes to its block instead (`screen/lens.rs`).

use super::Screen;
use crate::parser::{Chunk, Csi, Handler, IMAGE_REF, Osc};

impl Handler for Screen {
	fn print(&mut self, text: &str) {
		if self.shell.lens.is_some() {
			self.lens_print(text);
			return;
		}
		self.print_text(text, false);
	}

	fn print_ascii(&mut self, text: &str) {
		if self.shell.lens.is_some() {
			self.lens_print(text);
			return;
		}
		self.print_text(text, true);
	}

	fn execute(&mut self, byte: u8) {
		self.reach();
		if self.shell.lens.is_some() {
			self.lens_execute(byte);
			return;
		}
		self.control(byte);
	}

	fn csi(&mut self, csi: &Csi<'_>) {
		self.reach();
		if self.shell.lens.is_some() && self.lens_csi(csi) {
			return;
		}
		self.csi_dispatch(csi);
	}

	fn csi_scalar(&mut self, final_byte: u8, param: Option<u32>) -> bool {
		if self.shell.lens.is_some() {
			return false;
		}
		self.reach();
		let n = param.unwrap_or(0);
		if final_byte == b'm' {
			// Missing SGR is SGR 0. A single scalar cannot consume a
			// following color component or a colon sub-parameter.
			if n == 0 {
				self.cursor.style = crate::cell::Style::DEFAULT;
				return true;
			}
			super::sgr::apply_sgr_groups(
				&mut self.cursor.style,
				std::iter::once(std::slice::from_ref(&n)),
			);
			return true;
		}
		self.csi_cursor_edit(final_byte, n)
	}

	fn csi_private_mode(&mut self, mode: u32, on: bool) -> bool {
		if self.shell.lens.is_some() {
			return false;
		}
		self.reach();
		self.set_private_mode(mode, on);
		true
	}

	fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
		self.reach();
		if self.shell.lens.is_some() && self.lens_esc(intermediates, final_byte) {
			return;
		}
		self.esc_dispatch(intermediates, final_byte);
	}

	fn osc(&mut self, osc: &Osc<'_>) {
		self.reach();
		if self.shell.lens.is_some() && self.lens_osc(osc) {
			return;
		}
		self.osc_dispatch(osc);
	}

	fn dcs(&mut self, data: &[u8]) {
		self.reach();
		if self.shell.lens.is_some() {
			self.lens_abort();
		}
		self.dcs_dispatch(data);
	}

	/// TSP messages (`tsp;`) go to the surfaces, shell-bridge messages
	/// (`tbr;`) to the native prompt,
	/// [`Event::BridgeReady`](crate::Event::BridgeReady)
	/// and [`Event::BridgeAccept`](crate::Event::BridgeAccept), completion
	/// requests (`cmp;`) to the host as
	/// [`Event::Completion`](crate::Event::Completion) (their ends as
	/// [`Event::CompletionEnded`](crate::Event::CompletionEnded), what a
	/// filter found as
	/// [`Event::CompletionFound`](crate::Event::CompletionFound)), references
	/// to relayed images (`tern;img;`) to the images, the rest to the
	/// graphics protocol.
	fn apc(&mut self, data: &[u8]) -> Chunk {
		self.reach();
		if self.shell.lens.is_some() {
			self.lens_abort();
		}
		if let Some(inner) = data.strip_prefix(crate::surface::wire::PREFIX) {
			self.surface_apc(inner);
		} else if let Some(inner) = data.strip_prefix(crate::bridge::APC_PREFIX) {
			if !self.alt_screen()
				&& let Some(msg) = crate::bridge::parse_apc(inner)
			{
				match msg {
					crate::bridge::BridgeMessage::Starting(shell) => self.shell_starting(shell),
					crate::bridge::BridgeMessage::Ready(ready) => {
						self.take_bridge_report(&ready);
						self.events.push(crate::Event::BridgeReady(ready));
					},
					crate::bridge::BridgeMessage::Legacy(shell) => self.bridge_legacy(shell),
					crate::bridge::BridgeMessage::Accept(accept) => self.bridge_accept(accept.line),
					crate::bridge::BridgeMessage::Quit => self.bridge_quit(),
				}
			}
		} else if let Some(inner) = data.strip_prefix(crate::completion::PREFIX) {
			if let Some(request) = crate::completion::Request::parse_message(inner) {
				self.events.push(crate::Event::Completion(request));
			} else if let Some(found) = crate::completion::Found::parse_message(inner) {
				self.events.push(crate::Event::CompletionFound(found));
			} else if let Some(id) = crate::completion::Request::parse_end(inner) {
				self.events.push(crate::Event::CompletionEnded(id));
			}
		} else if let Some(serial) = data.strip_prefix(IMAGE_REF) {
			self.image_ref_apc(serial);
		} else {
			return self.apc_dispatch(data);
		}
		Chunk::None
	}

	/// kitty ignores privacy messages.
	fn pm(&mut self, _data: &[u8]) {}

	/// kitty ignores start-of-string payloads.
	fn sos(&mut self, _data: &[u8]) {}
}

impl Screen {
	/// Counts the cursor's row in [`Screen::used_rows`] before an event that
	/// may move the cursor up. Text only moves it right and down, so every
	/// event but text records the row it stands on.
	fn reach(&mut self) {
		self.scroll.reached = self.scroll.reached.max(self.cursor.row + 1);
	}
}
