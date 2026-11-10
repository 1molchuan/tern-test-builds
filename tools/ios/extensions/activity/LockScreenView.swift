// The activity on the Lock Screen, and as a banner on devices without a
// Dynamic Island.
import SwiftUI
import WidgetKit

/// Who and where on the first line with the phase's chip; below it what the
/// agent is doing or asking beside the timer; then Deny and Allow while an
/// approval can be answered. At most 160 pt tall, the system's limit.
@available(iOS 17.2, *)
struct LockScreenView: View {
	/// What to show.
	let scene: ActivityScene

	@Environment(\.colorScheme) private var scheme

	var body: some View {
		let palette = TernPalette(scheme)
		VStack(alignment: .leading, spacing: 0) {
			header(palette)
				.accessibilityElement(children: .ignore)
				.accessibilityLabel(scene.spoken)
			HStack(alignment: .center, spacing: 12) {
				MessageText(scene: scene)
				if let since = scene.timer {
					Elapsed(since: since)
						.font((Elapsed.showsHours(since: since) ? Font.title3 : .title2).weight(.medium))
						.foregroundStyle(palette.ink(scene.phase))
				}
			}
			.padding(.top, 6)
			.accessibilityHidden(true)
			if let ask = scene.ask {
				AnswerButtons(grant: scene.grant, ask: ask, palette: palette)
					.padding(.top, 10)
			}
		}
		.opacity(scene.isStale ? 0.7 : 1)
		.padding(.horizontal, 16)
		.padding(.vertical, 14)
		// Two lines of message above the buttons fill the height at the
		// default size; larger text has only the room the buttons leave.
		.dynamicTypeSize(...(scene.ask == nil ? DynamicTypeSize.xxxLarge : .xLarge))
	}

	private func header(_ palette: TernPalette) -> some View {
		WhoRow(scene: scene, note: scene.isStale ? nil : scene.alsoWorking) {
			TernMark()
				.fill(scene.isStale ? AnyShapeStyle(.secondary) : AnyShapeStyle(palette.ink(scene.phase)))
				.frame(width: 22, height: 16)
		} tail: {
			if scene.isStale {
				LastSeen(date: scene.lastSeen)
					.font(.caption)
					.foregroundStyle(.secondary)
					.fixedSize()
			} else if scene.isOpen {
				StatusChip(text: scene.status, phase: scene.phase, palette: palette)
			}
		}
	}
}
