// The activity in the Dynamic Island: compact, minimal and expanded. The
// island is black in either appearance, so these take the dark palette.
import SwiftUI
import WidgetKit

/// Tern's mark in the phase's colour: the compact presentation's leading
/// side, and all of the minimal one.
struct IslandMark: View {
	/// What to show.
	let scene: ActivityScene

	var body: some View {
		let palette = TernPalette(.dark)
		TernMark()
			.fill(scene.isStale ? Color.gray : palette.tone(scene.phase))
			.frame(width: 22, height: 16)
			.accessibilityElement()
			.accessibilityLabel(scene.spoken)
	}
}

/// The compact presentation's trailing side: elapsed time while agents work
/// (the word alone when the text did not open, since the time beside the
/// seal is not the host's to vouch for), the question while one waits, how
/// the last one ended. Where the island has little width to give, a symbol
/// says the phase instead.
struct IslandCompactTrailing: View {
	/// What to show.
	let scene: ActivityScene

	var body: some View {
		if #available(iOS 27.0, *) {
			Adaptive(scene: scene)
		} else {
			IslandStatus(scene: scene, narrow: false)
		}
	}

	@available(iOS 27.0, *)
	private struct Adaptive: View {
		let scene: ActivityScene

		@Environment(\.isDynamicIslandLimitedInWidth) private var narrow

		var body: some View {
			IslandStatus(scene: scene, narrow: narrow)
		}
	}
}

private struct IslandStatus: View {
	let scene: ActivityScene
	let narrow: Bool

	var body: some View {
		let palette = TernPalette(.dark)
		Group {
			if scene.isStale {
				Text("--:--").foregroundStyle(.gray)
			} else if narrow {
				Image(systemName: symbol).foregroundStyle(palette.tone(scene.phase))
			} else {
				switch scene.phase {
				case .working:
					if let since = scene.timer {
						Elapsed(since: since).foregroundStyle(palette.tone(.working))
					} else {
						Text("Working").foregroundStyle(palette.tone(.working))
					}
				case .waiting:
					Text(scene.ask == nil ? "Waiting" : "Allow?").foregroundStyle(palette.tone(.waiting))
				case .finished:
					Text("Done").foregroundStyle(palette.tone(.finished))
				case .failed:
					Text("Failed").foregroundStyle(palette.tone(.failed))
				}
			}
		}
		.font(.subheadline.weight(.semibold))
		.lineLimit(1)
		.dynamicTypeSize(...DynamicTypeSize.large)
		.accessibilityLabel(scene.isStale ? "Not responding" : scene.isOpen ? scene.status : scene.message)
	}

	private var symbol: String {
		switch scene.phase {
		case .working: "ellipsis"
		case .waiting: "questionmark"
		case .finished: "checkmark"
		case .failed: "exclamationmark"
		}
	}
}

/// The expanded presentation's top left, beside the camera: the mark and the
/// phase's chip.
struct IslandExpandedLeading: View {
	/// What to show.
	let scene: ActivityScene

	var body: some View {
		let palette = TernPalette(.dark)
		HStack(spacing: 8) {
			TernMark()
				.fill(scene.isStale ? Color.gray : palette.tone(scene.phase))
				.frame(width: 22, height: 16)
			if !scene.isStale, scene.isOpen {
				StatusChip(text: scene.status, phase: scene.phase, palette: palette)
			}
		}
		.padding(.leading, 4)
		.dynamicTypeSize(...DynamicTypeSize.large)
		.accessibilityElement(children: .ignore)
		.accessibilityLabel(scene.spoken)
	}
}

/// The expanded presentation's top right: the timer, or the agents still
/// working when no time is counted.
struct IslandExpandedTrailing: View {
	/// What to show.
	let scene: ActivityScene

	var body: some View {
		let palette = TernPalette(.dark)
		Group {
			if let since = scene.timer {
				Elapsed(since: since)
					.font(.subheadline.weight(.semibold))
					.foregroundStyle(palette.tone(scene.phase))
			} else if let also = scene.alsoWorking, !scene.isStale {
				Text(also).font(.caption).foregroundStyle(.secondary).lineLimit(1)
			}
		}
		.padding(.trailing, 4)
		.dynamicTypeSize(...DynamicTypeSize.large)
		.accessibilityHidden(true)
	}
}

/// The expanded presentation below the camera: who, what the agent is doing
/// or asking, and Deny and Allow while an approval can be answered. A
/// question that needs both its lines above the buttons takes the line that
/// says who. VoiceOver hears the words from the leading region, and here
/// the buttons.
@available(iOS 17.2, *)
struct IslandExpandedBottom: View {
	/// What to show.
	let scene: ActivityScene

	var body: some View {
		ViewThatFits(in: .vertical) {
			if scene.label != nil || scene.host != nil {
				content(who: true)
			}
			content(who: false)
		}
		.opacity(scene.isStale ? 0.7 : 1)
		.padding(.horizontal, 4)
		.padding(.bottom, 2)
		.dynamicTypeSize(...(scene.ask == nil ? DynamicTypeSize.xxLarge : .large))
		.accessibilityElement(children: .contain)
	}

	private func content(who: Bool) -> some View {
		VStack(alignment: .leading, spacing: 0) {
			if who || scene.isStale {
				WhoRow(scene: scene, note: scene.timer == nil ? nil : scene.alsoWorking) {
					EmptyView()
				} tail: {
					if scene.isStale {
						LastSeen(date: scene.lastSeen)
							.font(.caption)
							.foregroundStyle(.secondary)
							.fixedSize()
					}
				}
				.padding(.bottom, 2)
				.accessibilityHidden(true)
			}
			MessageText(scene: scene)
				.accessibilityHidden(true)
			if let ask = scene.ask {
				AnswerButtons(grant: scene.grant, ask: ask, palette: TernPalette(.dark), height: 40)
					.padding(.top, 10)
			}
		}
	}
}
