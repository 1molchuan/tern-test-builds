// What one render of the activity says: what the content state's sealed text
// says when it opens, and the fallback sentence when it does not.
//
// Needs shared/ActivityState.swift and shared/ActivityText.swift.
import Foundation

/// The words and numbers every presentation of the activity draws from.
///
/// A text that opens is the host's, and everything shown is the text's: the
/// phase, the counts, the timer's start, when the host was last seen, the
/// approval. The clear members beside the seal, which the push gateway could
/// have changed, are read only when the text does not open, and then for
/// the fallback sentence alone: no timer, no "last seen", no buttons.
struct ActivityScene {
	/// The grant of the host shown; the answer buttons name it.
	let grant: String
	/// Whether the sealed text opened.
	let isOpen: Bool
	/// What the host's most urgent agent is doing.
	let phase: TernActivityPhase
	/// Whether the stale date passed without news from the host.
	let isStale: Bool
	/// The name the phone knows the host by: the key store's label for the
	/// grant, whatever the text calls the host. Nil when the text did not
	/// open or the label is empty.
	let host: String?
	/// The agent and what it works on; nil when the text did not open or
	/// names none.
	let label: String?
	/// What the agent is doing or asking; without one, the phase in a few
	/// words, and when the text did not open, the fallback sentence.
	let message: String
	/// The approval the buttons answer; nil unless the text opened, says an
	/// agent waits and carries an approval whose time has not passed.
	let ask: TernActivityText.Ask?
	/// How many agents are working and how many wait.
	let working, waiting: Int
	/// When the phase began: the timer's start. Nil when the text did not
	/// open.
	let since: Date?
	/// When the host produced this state, if the text opened and says.
	let lastSeen: Date?

	/// The scene of `state` for the host paired under `grant`, as of `now`,
	/// its text opened with what the key store holds for the grant, if
	/// anything.
	init(state: TernActivityState, grant: String, isStale: Bool, key: PushKey?, now: Date = Date()) {
		self.grant = grant
		self.isStale = isStale
		let text = key.flatMap { TernActivityText.open(sealed: state.sealed, grant: grant, key: $0.key) }
		isOpen = text != nil
		if let text {
			phase = text.phase
			working = max(text.working, 0)
			waiting = max(text.waiting, 0)
			since = Date(timeIntervalSince1970: text.since)
			lastSeen = text.at.map(Date.init(timeIntervalSince1970:))
			host = key.flatMap { $0.host.isEmpty ? nil : $0.host }
			label = text.label.isEmpty ? nil : text.label
			message = text.message.isEmpty ? Self.plain(text.phase) : text.message
			ask = text.answerable(at: now)
		} else {
			phase = state.phase
			working = max(state.working, 0)
			waiting = max(state.waiting, 0)
			since = nil
			lastSeen = nil
			host = nil
			label = nil
			message = Self.fallback(state.phase, working: working, waiting: waiting)
			ask = nil
		}
	}

	/// The sentence that stands for a text that did not open.
	private static func fallback(_ phase: TernActivityPhase, working: Int, waiting: Int) -> String {
		switch phase {
		case .waiting where waiting > 1: "\(waiting) agents need you"
		case .working where working > 1: "\(working) agents working"
		default: phase.fallback
		}
	}

	/// The phase in a few words, for an agent that sent no message.
	private static func plain(_ phase: TernActivityPhase) -> String {
		switch phase {
		case .working: "Working"
		case .waiting: "Waiting for you"
		case .finished: "Finished"
		case .failed: "Stopped with an error"
		}
	}

	/// The phase as a short status: the count of agents in it, or how the
	/// last one ended.
	var status: String {
		switch phase {
		case .working: "\(max(working, 1)) working"
		case .waiting: "\(max(waiting, 1)) waiting"
		case .finished: "Finished"
		case .failed: "Failed"
		}
	}

	/// The agents still working behind a more urgent phase.
	var alsoWorking: String? {
		isOpen && phase != .working && phase != .finished && working > 0 ? "\(working) working" : nil
	}

	/// The timer's start while elapsed time is worth showing: an agent is
	/// under way or waits, and the host is heard from.
	var timer: Date? {
		isStale || (phase != .working && phase != .waiting) ? nil : since
	}

	/// Everything a presentation shows, as one sentence for VoiceOver.
	var spoken: String {
		var parts = ["Tern"]
		if let host {
			parts.append(host)
		}
		if let label {
			parts.append(label)
		}
		parts.append(message)
		if isOpen {
			parts.append(status)
		}
		if let alsoWorking {
			parts.append(alsoWorking)
		}
		if isStale {
			parts.append("not responding")
		}
		return parts.joined(separator: ", ")
	}
}
