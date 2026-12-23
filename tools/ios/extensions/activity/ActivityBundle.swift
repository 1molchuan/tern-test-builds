// The WidgetKit extension TernActivity.appex: Tern's Live Activity on the
// Lock Screen and in the Dynamic Island. Its executable's entry point is
// Foundation's `NSExtensionMain` (linked with `-e _NSExtensionMain`), and
// WidgetKit finds the bundle below by its `@main`.
import ActivityKit
import SwiftUI
import WidgetKit

/// The extension's widgets: the one Live Activity.
@main
struct TernActivityBundle: WidgetBundle {
	var body: some Widget {
		TernLiveActivity()
	}
}

extension ActivityScene {
	/// The scene of an activity as the system hands it to a view, its text
	/// opened with what the app stored for the activity's grant.
	init(_ context: ActivityViewContext<TernActivityAttributes>) {
		let grant = context.attributes.grant
		self.init(state: context.state, grant: grant, isStale: context.isStale, key: TernActivityText.stored(grant: grant))
	}
}

/// What a host's agents are doing, for `TernActivityAttributes`.
struct TernLiveActivity: Widget {
	var body: some WidgetConfiguration {
		ActivityConfiguration(for: TernActivityAttributes.self) { context in
			LockScreenView(scene: ActivityScene(context))
		} dynamicIsland: { context in
			let scene = ActivityScene(context)
			return DynamicIsland {
				DynamicIslandExpandedRegion(.leading) {
					IslandExpandedLeading(scene: scene)
				}
				DynamicIslandExpandedRegion(.trailing) {
					IslandExpandedTrailing(scene: scene)
				}
				DynamicIslandExpandedRegion(.bottom) {
					IslandExpandedBottom(scene: scene)
				}
			} compactLeading: {
				IslandCompactLeading(scene: scene)
			} compactTrailing: {
				IslandCompactTrailing(scene: scene)
			} minimal: {
				IslandMinimal(scene: scene)
			}
			.keylineTint(scene.isStale ? .gray : TernPalette(.dark).tone(scene.phase))
		}
	}
}
