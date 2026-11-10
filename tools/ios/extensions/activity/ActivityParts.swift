// The pieces the activity's presentations share: the timer, the status chip,
// the stale note and the answer buttons.
import AppIntents
import SwiftUI
import WidgetKit

/// Time elapsed since a date, ticking on its own: the system redraws it, no
/// update is pushed for it. It takes the width of its widest reading and
/// stays right-aligned in it, so its neighbours do not move as it counts.
struct Elapsed: View {
	/// When the count began.
	let since: Date

	/// Whether the reading has, or soon gains, an hours field: ten minutes of
	/// margin for a view drawn before the hour and still on screen after it.
	static func showsHours(since: Date) -> Bool {
		Date().timeIntervalSince(since) > 50 * 60
	}

	var body: some View {
		Text(Self.showsHours(since: since) ? "0:00:00" : "00:00")
			.hidden()
			.overlay(alignment: .trailing) {
				Text(timerInterval: since...since.addingTimeInterval(86_400), countsDown: false)
					.multilineTextAlignment(.trailing)
					.lineLimit(1)
					.minimumScaleFactor(0.7)
			}
			.monospacedDigit()
	}
}

/// The phase and its count as a capsule in the phase's colour; filled when an
/// agent waits, the one state the eye must not miss.
struct StatusChip: View {
	/// What it says, such as `2 working`.
	let text: String
	/// The phase it colours for.
	let phase: TernActivityPhase
	/// The appearance's colours.
	let palette: TernPalette

	var body: some View {
		let tone = palette.tone(phase)
		Text(text)
			.font(.caption.weight(.semibold))
			.lineLimit(1)
			.foregroundStyle(phase == .waiting ? Color.black.opacity(0.85) : palette.ink(phase))
			.padding(.horizontal, 8)
			.padding(.vertical, 3)
			.background(phase == .waiting ? tone : tone.opacity(0.18), in: Capsule())
			.fixedSize()
	}
}

/// One line that says who: the agent's label and its host, between a leading
/// view and a trailing one. What does not fit goes in this order: the note,
/// the host, then whole words from the label's end, so nothing is cut inside
/// a word while a word boundary is left to cut at.
struct WhoRow<Lead: View, Tail: View>: View {
	/// What to show.
	let scene: ActivityScene
	/// A note before the trailing view, the first thing to go.
	var note: String?
	/// What stands before the name, such as the mark.
	@ViewBuilder var lead: Lead
	/// What stands at the trailing edge, such as the status chip.
	@ViewBuilder var tail: Tail

	var body: some View {
		let name = scene.label ?? scene.host ?? "Tern"
		let place = scene.label == nil ? nil : scene.host
		let cuts = wordCuts(name)
		ViewThatFits(in: .horizontal) {
			if let place, let note {
				row(named(name, on: place).fixedSize(), note: note)
			}
			if let place {
				row(named(name, on: place).fixedSize(), note: nil)
			}
			row(named(name, on: nil).fixedSize(), note: nil)
			ForEach(cuts, id: \.self) { cut in
				row(named(cut, on: nil).fixedSize(), note: nil)
			}
			row(named(name, on: nil), note: nil)
		}
		.font(.footnote)
		.lineLimit(1)
	}

	private func named(_ name: String, on place: String?) -> Text {
		let name = Text(name).fontWeight(.semibold)
		guard let place else {
			return name
		}
		return Text("\(name)\(Text(" on \(place)").foregroundStyle(.secondary))")
	}

	private func row(_ name: some View, note: String?) -> some View {
		HStack(spacing: 6) {
			lead
			name
			Spacer(minLength: 8)
			if let note {
				Text(note).font(.caption).foregroundStyle(.secondary).fixedSize()
			}
			tail
		}
	}
}

/// What the agent is doing or asking, on at most two lines. Text that needs
/// more is cut after a whole word; a single word longer than both lines is
/// left to the system's truncation. The text as the system would cut it
/// takes the place, one line or two, and the longest cut that fits there is
/// drawn over it.
struct MessageText: View {
	/// What to show.
	let scene: ActivityScene

	/// More characters than two lines hold at any size the activity uses: a
	/// longer cut is not worth offering.
	private static let longestCut = 110

	var body: some View {
		let text = collapsed(scene.message)
		Text(text)
			.lineLimit(2)
			.frame(maxWidth: .infinity, alignment: .leading)
			.hidden()
			.overlay(alignment: .topLeading) {
				ViewThatFits(in: .vertical) {
					Text(text)
					ForEach(wordCuts(text, longest: Self.longestCut), id: \.self) { cut in
						Text(cut)
					}
					Text(text).lineLimit(2)
				}
			}
			.font(.callout.weight(scene.phase == .waiting ? .medium : .regular))
			.foregroundStyle(scene.phase == .working ? .secondary : .primary)
	}
}

/// How long ago the host last said anything, for a stale activity. The
/// reading keeps itself current; like the timer it asks for all the width
/// there is, so its reading as of now, with room for a digit more, holds its
/// place.
struct LastSeen: View {
	/// When the host produced the state shown, if it said.
	let date: Date?

	var body: some View {
		if let date {
			Text("Last seen \(date.formatted(.relative(presentation: .numeric, unitsStyle: .wide)))0")
				.hidden()
				.overlay(alignment: .trailing) {
					Group {
						if #available(iOS 18.0, *) {
							Text("Last seen \(Text(.currentDate, format: .reference(to: date, allowedFields: [.day, .hour, .minute], maxFieldCount: 1)))")
						} else {
							Text("Last seen \(date, style: .relative) ago")
						}
					}
					.multilineTextAlignment(.trailing)
					.minimumScaleFactor(0.7)
				}
		} else {
			Text("Not responding")
		}
	}
}

/// Deny and Allow for an approval. Deny performs on a locked device; Allow
/// has the system ask for an unlock first.
@available(iOS 17.2, *)
struct AnswerButtons: View {
	/// The grant of the host that asked.
	let grant: String
	/// The approval to answer.
	let ask: TernActivityText.Ask
	/// The appearance's colours.
	let palette: TernPalette
	/// The buttons' height.
	var height: CGFloat = 44

	var body: some View {
		HStack(spacing: 10) {
			Button(intent: TernDenyIntent(grant: grant, ask: ask.id)) {
				Text("Deny")
			}
			.buttonStyle(AnswerButtonStyle(fill: palette.bad.opacity(0.26), ink: palette.ink(.failed), height: height))
			.accessibilityHint("Denies the agent's request")
			Button(intent: TernAnswerIntent(grant: grant, ask: ask.id, answer: "allow-once")) {
				Text("Allow")
			}
			.buttonStyle(AnswerButtonStyle(fill: palette.okFill, ink: .white, height: height))
			.accessibilityHint("Allows the agent's request once")
		}
	}
}

/// A full-width capsule that dims while pressed.
private struct AnswerButtonStyle: ButtonStyle {
	let fill: Color
	let ink: Color
	let height: CGFloat

	func makeBody(configuration: Configuration) -> some View {
		configuration.label
			.font(.subheadline.weight(.semibold))
			.foregroundStyle(ink)
			.lineLimit(1)
			.frame(maxWidth: .infinity, minHeight: height)
			.background(fill, in: Capsule())
			.contentShape(Capsule())
			.opacity(configuration.isPressed ? 0.6 : 1)
	}
}
