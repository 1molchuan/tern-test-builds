// What a Live Activity's content state says, which travels sealed: the text
// and, so nobody on the way can change it, the state itself.
//
// Needs ActivityState.swift, KeyStore.swift and Sealed.swift.
import Foundation

/// What a host seals into a content state: its name, the agent's label, what
/// the agent is doing or asking, the approval that can be answered, and the
/// state the clear members beside the seal repeat. Plaintext JSON, read by
/// member name:
/// `{"v":1,"host":"devbox","label":"omp · api","message":"Allow edit to src/main.rs?","ask":{"id":"<ask id>","scopes":false,"expires":1794330600},"state":"waiting","working":1,"waiting":1,"since":1794330000,"at":1794330042,"seq":1794330042000}`.
public struct TernActivityText: Decodable, Sendable {
	/// A structured approval the agent waits on.
	public struct Ask: Decodable, Sendable {
		/// The host's id of this approval; an answer names it.
		public var id: String
		/// Whether the approval also takes an answer for the whole session.
		public var scopes: Bool
		/// When the host stops taking an answer, in Unix seconds.
		public var expires: Double

		private enum CodingKeys: String, CodingKey {
			case id, scopes, expires
		}

		/// Decodes an ask; a missing `scopes` is false.
		public init(from decoder: Decoder) throws {
			let container = try decoder.container(keyedBy: CodingKeys.self)
			id = try container.decode(String.self, forKey: .id)
			scopes = try container.decodeIfPresent(Bool.self, forKey: .scopes) ?? false
			expires = try container.decode(Double.self, forKey: .expires)
		}
	}

	/// What the host calls itself. Views show the name the phone knows the
	/// host by instead, the key store's label (`PushKey.host`), as
	/// notifications do: it does not change with who produced the state.
	public var host: String
	/// The agent and what it works on, such as `omp · api`.
	public var label: String
	/// What the agent is doing or asking; may be empty.
	public var message: String
	/// The approval the agent waits on, while there is one. Whether it can be
	/// answered is ``answerable(at:)``.
	public var ask: Ask?
	/// `working`, `waiting`, `finished` or `failed`: the most urgent of the
	/// host's agents. Read it through ``phase``.
	public var state: String
	/// How many agents on the host are working.
	public var working: Int
	/// How many agents on the host wait for the user.
	public var waiting: Int
	/// When `state` began, in Unix seconds; the timer counts from it.
	public var since: Double
	/// When the host produced this state, in Unix seconds; a stale view
	/// counts "last seen" from it.
	public var at: Double?
	/// Increasing per grant: what decides which of two states is newer.
	public var seq: UInt64

	private enum CodingKeys: String, CodingKey {
		case v, host, label, message, ask, state, working, waiting, since, at, seq
	}

	/// Decodes version 1 of the text; any other version is an error, and so
	/// is a text without the state. A missing `label` or `message` is empty.
	public init(from decoder: Decoder) throws {
		let container = try decoder.container(keyedBy: CodingKeys.self)
		let version = try container.decode(Int.self, forKey: .v)
		guard version == 1 else {
			throw DecodingError.dataCorruptedError(
				forKey: .v, in: container, debugDescription: "unknown version \(version)")
		}
		host = try container.decode(String.self, forKey: .host)
		label = try container.decodeIfPresent(String.self, forKey: .label) ?? ""
		message = try container.decodeIfPresent(String.self, forKey: .message) ?? ""
		ask = try container.decodeIfPresent(Ask.self, forKey: .ask)
		state = try container.decode(String.self, forKey: .state)
		working = try container.decode(Int.self, forKey: .working)
		waiting = try container.decode(Int.self, forKey: .waiting)
		since = try container.decode(Double.self, forKey: .since)
		at = try container.decodeIfPresent(Double.self, forKey: .at)
		seq = try container.decode(UInt64.self, forKey: .seq)
	}

	/// ``state`` as a phase.
	public var phase: TernActivityPhase {
		TernActivityPhase(named: state)
	}

	/// The approval the buttons may answer at `now`: the ask of a state that
	/// is `waiting`, until it expires.
	public func answerable(at now: Date) -> Ask? {
		guard state == TernActivityPhase.waiting.rawValue, let ask, Date(timeIntervalSince1970: ask.expires) > now
		else {
			return nil
		}
		return ask
	}

	/// The text of a content state's `sealed`, which `key` must have sealed
	/// for `grant` under id `<grant>.activity` and kind `activity`; nil when
	/// it does not open or is not a version 1 text with its state.
	public static func open(sealed: String, grant: String, key: Data) -> TernActivityText? {
		guard let plain = try? Sealed.open(sealed, key: key, grant: grant, id: "\(grant).activity", kind: "activity")
		else {
			return nil
		}
		return try? JSONDecoder().decode(TernActivityText.self, from: plain)
	}

	/// What the app stored for `grant` (its key, and the label the phone
	/// knows the host by), for this process (the app or one of its
	/// extensions); nil when it has none.
	static func stored(grant: String) -> PushKey? {
		KeyStore.appIdentifier().flatMap { KeyStore.keys(app: $0)[grant] }
	}
}
