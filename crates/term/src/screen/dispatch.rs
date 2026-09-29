//! Routes parsed input into the screen: the [`Handler`] side of [`Screen`].
//! Each kind of sequence is handled in its topic module.

use super::Screen;
use crate::parser::{Csi, Handler, Osc};

impl Handler for Screen {
	fn print(&mut self, text: &str) {
		self.print_text(text);
	}

	fn execute(&mut self, byte: u8) {
		self.control(byte);
	}

	fn csi(&mut self, csi: &Csi<'_>) {
		self.csi_dispatch(csi);
	}

	fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
		self.esc_dispatch(intermediates, final_byte);
	}

	fn osc(&mut self, osc: &Osc<'_>) {
		self.osc_dispatch(osc);
	}

	fn dcs(&mut self, data: &[u8]) {
		self.dcs_dispatch(data);
	}

	/// TSP messages (`tsp;`) go to the surfaces, prompt bars (`npp;`) to the
	/// prompt's rows, the rest to the graphics protocol.
	fn apc(&mut self, data: &[u8]) {
		if let Some(inner) = data.strip_prefix(crate::surface::wire::PREFIX) {
			self.surface_apc(inner);
		} else if let Some(inner) = data.strip_prefix(crate::prompt_bar::PREFIX) {
			self.prompt_bar_apc(inner);
		} else {
			self.apc_dispatch(data);
		}
	}

	/// kitty ignores privacy messages.
	fn pm(&mut self, _data: &[u8]) {}

	/// kitty ignores start-of-string payloads.
	fn sos(&mut self, _data: &[u8]) {}
}
