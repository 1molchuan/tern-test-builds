//! The per-frame render state the compositor and chrome draw from.
//!
//! Scalars are `f64` (Swift's `CGFloat`); offsets are in pose (SVG) units,
//! y down, so a negative `y` moves a part up.

use stencil_math::DVec2;

use crate::{agents::AgentProviderCounts, pattern::PatternModel};

/// The pose the pet is drawn in; the value is the pose's name in the pose
/// library.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PetPose {
	/// Sitting upright, following the cursor.
	#[default]
	Idle,
	/// Left paw pressed (typing).
	PressLeft,
	/// Right paw pressed (typing).
	PressRight,
	/// Unrolling the toilet-paper strip (scrolling).
	Scroll,
	/// Crouched before (and between) completion hops.
	JumpStart,
	/// Airborne.
	JumpIng,
	/// Mochi stretch, start of the morph.
	StretchStart,
	/// Mochi stretch, fully pulled.
	StretchEnd,
	/// The resting stretch pose.
	StretchDefault,
	/// Generated nap pose: the idle rig curled into a loaf.
	SleepCurl,
}

impl PetPose {
	/// Every pose.
	pub const ALL: [Self; 10] = [
		Self::Idle,
		Self::PressLeft,
		Self::PressRight,
		Self::Scroll,
		Self::JumpStart,
		Self::JumpIng,
		Self::StretchStart,
		Self::StretchEnd,
		Self::StretchDefault,
		Self::SleepCurl,
	];

	/// The pose's name in the pose library.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Idle => "cat-idle-follow-v2",
			Self::PressLeft => "press-left",
			Self::PressRight => "press-right",
			Self::Scroll => "scroll-unroll",
			Self::JumpStart => "jump-start",
			Self::JumpIng => "jump-ing",
			Self::StretchStart => "stretch-start",
			Self::StretchEnd => "stretch-end",
			Self::StretchDefault => "stretch-pose-default",
			Self::SleepCurl => "sleep-curl",
		}
	}

	/// The pose named `name` in the pose library.
	pub fn from_name(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|pose| pose.name() == name)
	}
}

/// How the speech bubble is styled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SpeechKind {
	/// A transient notice (black on white).
	#[default]
	Notice,
	/// An agent needs the user (black on near-opaque white).
	Alert,
}

/// Floating glyph above the pet for an agent reaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReactionBadge {
	/// No badge.
	#[default]
	None,
	/// The agent asks a question (orange hook).
	Ask,
	/// The agent wants a plan approved (slate clipboard).
	Plan,
	/// The agent hit an error (red `!`).
	Error,
}

/// Body flourish accompanying an agent reaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReactionFlourish {
	/// No flourish.
	#[default]
	None,
	/// An inquisitive ear flick (question).
	AskEars,
	/// Ears pinned back (error).
	ErrorEars,
	/// Tail raised through a plan approval.
	PlanTail,
	/// A quick both-ear perk (generic attention nudge).
	AttentionEars,
}

/// Cursor-follow offsets per rig layer, in pose units (y down).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TrackingOffsets {
	/// Pupils.
	pub pupils: DVec2,
	/// Eyes (sclera and pupils together).
	pub eyes:   DVec2,
	/// The face (eyes, nose, mouth, whiskers).
	pub face:   DVec2,
	/// The whole body.
	pub body:   DVec2,
}

/// One flying `project>file +a -r` stat launched off the pet's head when an
/// agent lands an edit. Its motion derives from `spawned_at` against
/// [`RenderState::time`], so the value never changes after spawn.
#[derive(Clone, Debug, PartialEq)]
pub struct EditPop {
	/// `project>file` label.
	pub label:       String,
	/// Lines added.
	pub added:       u32,
	/// Lines removed.
	pub removed:     u32,
	/// Spawn time, seconds on the render clock.
	pub spawned_at:  f64,
	/// Seconds airborne; the lifetime is `flight_time + FADE_DURATION`.
	pub flight_time: f64,
	/// Launch angle in radians, π/4…3π/4 where π/2 is straight up.
	pub angle:       f64,
	/// Apex height above the launch point as a fraction of the pet square's
	/// height.
	pub rise:        f64,
}

impl EditPop {
	/// Seconds airborne unless a demo event overrides it.
	pub const DEFAULT_FLIGHT: f64 = 1.1;
	/// Landed fade-out appended after the flight.
	pub const FADE_DURATION: f64 = 0.75;
}

/// Everything the compositor and chrome need to draw one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderState {
	/// Current pose.
	pub pose:                    PetPose,
	/// Render clock, seconds.
	pub time:                    f64,
	/// Cursor-follow offsets.
	pub tracking:                TrackingOffsets,
	/// Typing heat 0…1 (red tint).
	pub heat:                    f64,
	/// Resting/stretch heat 0…1 (green tint).
	pub stretching_heat:         f64,
	/// Purring under the cursor (content squint, face bob, tail flick).
	pub purring:                 bool,
	/// Napping (curled, eyes shut, z's).
	pub sleeping:                bool,
	/// Yawn opening, in sixteenths from closed to fully open.
	pub yawn:                    u8,
	/// Hunting crouch (pupils dilate, body grows, tail rises).
	pub hunting:                 bool,
	/// Easing back out of the hunting crouch.
	pub hunting_return:          bool,
	/// An agent is working (thinking dots).
	pub thinking:                bool,
	/// Working sessions by model provider.
	pub provider_counts:         AgentProviderCounts,
	/// Speech bubble text.
	pub speech:                  Option<String>,
	/// Speech bubble style.
	pub speech_kind:             SpeechKind,
	/// Toilet-paper unroll 0…1.
	pub scroll_progress:         f64,
	/// Mochi stretch pull 0…1.
	pub stretch_progress:        f64,
	/// The coat.
	pub pattern:                 PatternModel,
	/// Jump height as a fraction of the pet's height (negative is up).
	pub jump_y:                  f64,
	/// Shake offset as a fraction of the pet's width.
	pub shake_x:                 f64,
	/// Head tilt, radians.
	pub tilt_angle:              f64,
	/// Reaction pop scale (added to 1).
	pub pop_scale:               f64,
	/// Reaction badge.
	pub reaction_badge:          ReactionBadge,
	/// 0…1 over the badge's life.
	pub reaction_badge_phase:    f64,
	/// Jump offset the bubbles follow, as a fraction of the pet's height.
	pub bubble_jump_y:           f64,
	/// Hunting crouch enter progress 0…1.
	pub hunting_enter:           f64,
	/// Hunting crouch return progress 0…1.
	pub hunting_return_progress: f64,
	/// Stretch-pose envelope 0…1.
	pub stretch_pose_progress:   f64,
	/// The mochi stretch morph is live.
	pub mochi_stretch_active:    bool,
	/// Morph position between `stretch-start` and `stretch-end`.
	pub stretch_t:               f64,
	/// Per-segment horizontal offsets of the stretch chain.
	pub stretch_segment_dx:      Vec<f64>,
	/// Face bob while purring, pose units.
	pub purr_face_offset:        DVec2,
	/// 0…1 intensity of the thinking-time kneading.
	pub knead_phase:             f64,
	/// 0…1 over the completion-jump sequence (sparkle bursts).
	pub jump_phase:              f64,
	/// Body flourish of the current reaction.
	pub flourish:                ReactionFlourish,
	/// 0…1 over the badge duration while `flourish` is active.
	pub flourish_phase:          f64,
	/// Live flying diff stats.
	pub edit_pops:               Vec<EditPop>,
}

impl Default for RenderState {
	fn default() -> Self {
		Self {
			pose:                    PetPose::Idle,
			time:                    0.0,
			tracking:                TrackingOffsets::default(),
			heat:                    0.0,
			stretching_heat:         0.0,
			purring:                 false,
			sleeping:                false,
			yawn:                    0,
			hunting:                 false,
			hunting_return:          false,
			thinking:                false,
			provider_counts:         AgentProviderCounts::default(),
			speech:                  None,
			speech_kind:             SpeechKind::Notice,
			scroll_progress:         0.0,
			stretch_progress:        0.0,
			pattern:                 PatternModel::default(),
			jump_y:                  0.0,
			shake_x:                 0.0,
			tilt_angle:              0.0,
			pop_scale:               0.0,
			reaction_badge:          ReactionBadge::None,
			reaction_badge_phase:    0.0,
			bubble_jump_y:           0.0,
			hunting_enter:           0.0,
			hunting_return_progress: 0.0,
			stretch_pose_progress:   0.0,
			mochi_stretch_active:    false,
			stretch_t:               0.0,
			stretch_segment_dx:      Vec::new(),
			purr_face_offset:        DVec2::default(),
			knead_phase:             0.0,
			jump_phase:              0.0,
			flourish:                ReactionFlourish::None,
			flourish_phase:          0.0,
			edit_pops:               Vec::new(),
		}
	}
}

impl RenderState {
	/// Whether the eyes draw shut for a purr, nap or yawn.
	pub const fn eyes_closed(&self) -> bool {
		self.purring || self.sleeping || (matches!(self.pose, PetPose::Idle) && self.yawn != 0)
	}
}
