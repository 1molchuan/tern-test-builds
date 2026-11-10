// The brand's status colours (docs/src/styles/variables.md), for the
// activity's views.
import SwiftUI

/// The kit's status tokens resolved for one appearance.
struct TernPalette {
	/// `--live`: running.
	let live: Color
	/// `--ok`: finished.
	let ok: Color
	/// `--warn`: waiting for the user.
	let warn: Color
	/// `--bad`: failed, and the destructive answer.
	let bad: Color
	/// `--ok-fill`: `--ok` darkened to carry white text.
	let okFill: Color
	/// `--bad-fill`: `--bad` darkened likewise.
	let badFill: Color
	/// `--live-fill`: `--live` darkened likewise.
	let liveFill: Color
	private let dark: Bool

	/// The tokens' values for `scheme`.
	init(_ scheme: ColorScheme) {
		dark = scheme == .dark
		live = Color(hex: 0xA86AF4)
		ok = Color(hex: dark ? 0x3ECF8E : 0x2FAE74)
		warn = Color(hex: dark ? 0xF5A524 : 0xD98A0B)
		bad = Color(hex: dark ? 0xFF6166 : 0xE5484D)
		okFill = Color(hex: dark ? 0x137348 : 0x167A4D)
		badFill = Color(hex: dark ? 0xB52C35 : 0xBF3038)
		liveFill = Color(hex: dark ? 0x6D37B5 : 0x7540BD)
	}

	/// The colour of small text that says `phase`: the tone on a dark
	/// surface, its darker fill on a light one, where the tone is too pale
	/// to read.
	func ink(_ phase: TernActivityPhase) -> Color {
		if dark {
			return tone(phase)
		}
		return switch phase {
		case .working: liveFill
		case .waiting: warn
		case .finished: okFill
		case .failed: badFill
		}
	}

	/// The colour that says `phase`.
	func tone(_ phase: TernActivityPhase) -> Color {
		switch phase {
		case .working: live
		case .waiting: warn
		case .finished: ok
		case .failed: bad
		}
	}
}

private extension Color {
	/// An sRGB colour from `0xRRGGBB`.
	init(hex: UInt32) {
		self.init(
			.sRGB, red: Double(hex >> 16 & 0xFF) / 255, green: Double(hex >> 8 & 0xFF) / 255,
			blue: Double(hex & 0xFF) / 255)
	}
}
