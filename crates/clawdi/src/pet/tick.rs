//! The frame tick (port of `ClawdiController.frameTick` and the controller's
//! motion drivers): every frame folds input, time and the behavior models
//! into the [`RenderState`] the compositor and chrome draw, and picks the
//! frame-rate tier.

use std::f64::consts::PI;

use stencil_math::{DRect, DVec2};

use crate::{
	agents::reaction::{AgentReaction, Animation, ReactionSpeech, Sound as ReactionSound},
	motion::{
		CuriosityModel, CursorTracking, EditPopSpawner, FrameRateTier, HeatModel, Hunting,
		JumpSequence, KneadMotion, PoseControl, PurrState, ReactionMotion, ReleaseBlockers,
		ShakeDetector, SleepModel, SleepTransition, StretchChain, StretchFrame, StretchSequence,
		TierInputs, frame_rate_tier, is_near_window, is_stretch_pose,
		layout::{CatHitTester, WindowGeometry},
		mouse_moved,
	},
	pet::{Pet, SoundPlayer, place},
	state::{PetPose, RenderState, SpeechKind},
};

/// Seconds a reaction's bubble stays up.
const REACTION_SPEECH: f64 = 4.0;
/// A bubble this short never preempts a showing one.
const SHORT_SPEECH: f64 = 1.5;

/// The behavior models and the controller state between frames.
pub struct Motion {
	/// Cursor following.
	pub tracking:               CursorTracking,
	/// Typing heat and the green stretch tint.
	pub heat:                   HeatModel,
	/// The mochi lift.
	pub chain:                  StretchChain,
	/// Purring under the cursor.
	pub purr:                   PurrState,
	/// Napping.
	pub sleep:                  SleepModel,
	/// Curious head tilt.
	pub curiosity:              CuriosityModel,
	/// Thinking-time kneading.
	pub knead:                  KneadMotion,
	/// Typing paws, the scroll unroll and the pose release.
	pub pose:                   PoseControl,
	/// The hunting crouch.
	pub hunting:                Hunting,
	/// The completion jump.
	pub jump:                   JumpSequence,
	/// Tilt, pop and shake reactions.
	pub reaction:               ReactionMotion,
	/// The scheduled stretch.
	pub stretch:                StretchSequence,
	/// The last stretch sample (pose envelope, tint target).
	pub stretch_frame:          StretchFrame,
	/// Mouse-shake detection.
	pub shake:                  ShakeDetector,
	/// Edit-pop spawning.
	pub pops:                   EditPopSpawner,
	/// The cursor is over the head.
	pub hover_head:             bool,
	/// The cursor at the previous frame (screen points).
	pub last_mouse:             Option<DVec2>,
	/// Last input (cursor movement, key, scroll).
	pub last_input_at:          f64,
	/// Last cursor movement within tracking range.
	pub last_nearby_mouse_at:   f64,
	/// The previous frame's time.
	pub last_frame_at:          Option<f64>,
	/// A transient bubble shows until this time.
	pub speech_until:           f64,
	/// The source of an agent bubble, retained for locale changes.
	pub(super) reaction_speech: Option<ReactionSpeech>,
	/// Real input woke the cat: stretch after this frame.
	pub pending_wake_stretch:   bool,
	/// The frame-rate tier picked by the last frame.
	pub tier:                   FrameRateTier,
}

impl Motion {
	/// Models at rest; edit-pop angles from `seed`.
	pub fn new(seed: u64) -> Self {
		Self {
			tracking:             CursorTracking::default(),
			heat:                 HeatModel::default(),
			chain:                StretchChain::default(),
			purr:                 PurrState::default(),
			sleep:                SleepModel::default(),
			curiosity:            CuriosityModel::default(),
			knead:                KneadMotion::default(),
			pose:                 PoseControl::default(),
			hunting:              Hunting::default(),
			jump:                 JumpSequence::default(),
			reaction:             ReactionMotion::default(),
			stretch:              StretchSequence::default(),
			stretch_frame:        StretchFrame::default(),
			shake:                ShakeDetector::default(),
			pops:                 EditPopSpawner::new(seed),
			hover_head:           false,
			last_mouse:           None,
			last_input_at:        0.0,
			last_nearby_mouse_at: f64::NEG_INFINITY,
			last_frame_at:        None,
			speech_until:         0.0,
			reaction_speech:      None,
			pending_wake_stretch: false,
			tier:                 FrameRateTier::Interactive,
		}
	}

	/// A stretch runs: the scheduled sequence, a live chain, or the mochi
	/// morph still showing in `state`.
	pub fn stretch_active(&self, state: &RenderState) -> bool {
		self.stretch.in_progress() || self.chain.activity() > 0.01 || state.mochi_stretch_active
	}
}

impl Pet {
	/// One frame of the controller at `self.now`.
	pub(super) fn frame_tick(&mut self) {
		let now = self.now;
		self.step_stretch(now);
		let elapsed = self
			.motion
			.last_frame_at
			.map_or(CursorTracking::REFERENCE_TICK, |last| now - last);
		self.motion.last_frame_at = Some(now);
		self.stroke_cursor(now);
		let mouse = self.mouse;
		let moved = mouse_moved(self.motion.last_mouse, mouse);
		self.motion.last_mouse = Some(mouse);
		let center = center(self.frame);
		if moved {
			self.motion.last_input_at = now;
			if is_near_window(mouse, center) {
				self.motion.last_nearby_mouse_at = now;
			}
		}
		let cat_rect = self.cat_rect();
		let view_mouse = self.to_view(mouse);
		if self.motion.stretch_active(&self.state) {
			self.motion.hover_head = false;
		} else {
			self.motion.hover_head = CatHitTester::is_head(view_mouse, cat_rect);
			if self.motion.shake.step(mouse, now) {
				self.mouse_shake_detected();
			}
		}

		self.state.time = now;
		self.state.yawn = self.demo.yawn_amount(now);
		if now >= self.motion.speech_until {
			self.clear_speech();
		}

		let m = &mut self.motion;
		let s = &mut self.state;
		m.chain.step();
		let chain_activity = m.chain.activity();
		s.stretch_progress = chain_activity;
		s.mochi_stretch_active = chain_activity > 0.01;
		s.stretch_t = m.chain.lift_morph_t();
		m.chain.segment_dx(&mut s.stretch_segment_dx);
		s.stretch_pose_progress = m.stretch_frame.pose_progress;

		let hunt = m.hunting.sample(now);
		s.hunting = hunt.hunting;
		s.hunting_return = hunt.returning;
		s.hunting_enter = hunt.enter;
		s.hunting_return_progress = hunt.return_progress;

		s.pose = m.pose.release(now, s.pose, ReleaseBlockers {
			hunting: s.hunting || s.hunting_return,
			jumping: m.jump.is_running(),
			stretch_in_progress: m.stretch.in_progress(),
			chain_activity,
		});
		s.scroll_progress = m.pose.scroll_progress(now, s.pose);

		self.update_sleep(now);
		let m = &mut self.motion;
		let s = &mut self.state;
		// A sleeping cat doesn't watch the cursor: ease the rig back to neutral.
		let target = if m.sleep.sleeping() { center } else { mouse };
		s.tracking = m.tracking.step(target, center, elapsed);
		m.heat.stretching_target = m.stretch_frame.heat_target;
		s.heat = m.heat.step(now);
		s.stretching_heat = m.heat.stretching_heat();
		self.update_jump(now);
		self.update_reaction(now);
		EditPopSpawner::prune(&mut self.state.edit_pops, now);
		self.update_purr(now, moved, view_mouse, cat_rect);
		self.update_curiosity(now, mouse, center, moved);
		self.update_knead(now);
		if self.motion.pending_wake_stretch {
			self.motion.pending_wake_stretch = false;
			self.run_stretch_sequence();
		}

		let m = &self.motion;
		let s = &self.state;
		self.motion.tier = frame_rate_tier(&TierInputs {
			now,
			last_nearby_mouse_at: m.last_nearby_mouse_at,
			tracking: moved || m.tracking.settling(),
			jumping: m.jump.is_running(),
			reacting: m.reaction.is_running(),
			popping: !s.edit_pops.is_empty(),
			stretch_in_progress: m.stretch.in_progress(),
			hunting: s.hunting,
			hunting_return: s.hunting_return,
			pose: s.pose,
			unrolling: s.pose == PetPose::Scroll && s.scroll_progress < 1.0,
			dragging: self.drag.is_some(),
			mochi_stretch_active: s.mochi_stretch_active,
			chain_activity: m.chain.activity(),
			sleeping: m.sleep.sleeping(),
		});
	}

	/// The scheduled stretch sequence (Swift's timer): the stretch pose
	/// begins and the window restores when due.
	fn step_stretch(&mut self, now: f64) {
		let frame = self.motion.stretch.sample(now);
		if frame.begin_pose {
			self.state.pose = PetPose::StretchDefault;
			self.state.stretch_pose_progress = 0.0;
		}
		if frame.finished {
			self.restore_after_sequence();
			self.state.pose = PetPose::Idle;
			self.state.stretch_pose_progress = 0.0;
		}
		self.motion.stretch_frame = frame;
	}

	/// Doze off after a long input lull; wake with the stretch only when real
	/// input ends the nap. An agent reaction interrupts the nap quietly and
	/// the stale input clock puts the cat back to sleep once it passes.
	fn update_sleep(&mut self, now: f64) {
		let m = &mut self.motion;
		let s = &mut self.state;
		let pose_blocks = s.pose != PetPose::Idle && s.pose != PetPose::SleepCurl;
		let blocked = pose_blocks
			|| s.thinking
			|| s.hunting
			|| s.hunting_return
			|| s.purring
			|| m.hover_head
			|| m.jump.is_running()
			|| m.reaction.is_running()
			|| m.stretch_active(s)
			|| now < m.speech_until;
		match m.sleep.step(now, m.last_input_at, blocked) {
			SleepTransition::WokeByInput => {
				s.sleeping = false;
				if s.pose == PetPose::SleepCurl {
					s.pose = PetPose::Idle;
				}
				m.pending_wake_stretch = true;
			},
			SleepTransition::Interrupted => {
				s.sleeping = false;
				if s.pose == PetPose::SleepCurl {
					s.pose = PetPose::Idle;
				}
			},
			SleepTransition::FellAsleep => {
				s.sleeping = true;
				s.pose = PetPose::SleepCurl;
			},
			SleepTransition::None => {
				s.sleeping = m.sleep.sleeping();
				// Re-assert each frame: the pose release resets to idle.
				if s.sleeping && s.pose == PetPose::Idle {
					s.pose = PetPose::SleepCurl;
				}
			},
		}
	}

	/// The completion jump's pose and offsets; a stretch cancels it.
	fn update_jump(&mut self, now: f64) {
		let m = &mut self.motion;
		let s = &mut self.state;
		if !m.jump.is_running() || m.stretch_active(s) {
			m.jump.cancel();
			s.jump_y = 0.0;
			s.bubble_jump_y = 0.0;
			s.jump_phase = 0.0;
			return;
		}
		let frame = m.jump.sample(now, self.screen_height);
		s.jump_y = frame.jump_y;
		s.bubble_jump_y = frame.bubble_jump_y;
		s.jump_phase = frame.phase;
		if let Some(pose) = frame.pose {
			s.pose = pose;
		}
	}

	/// The running reaction's motion, badge and flourish.
	fn update_reaction(&mut self, now: f64) {
		let frame = self.motion.reaction.sample(now);
		let s = &mut self.state;
		s.shake_x = frame.shake_x;
		s.tilt_angle = frame.tilt_angle;
		s.pop_scale = frame.pop_scale;
		s.reaction_badge = frame.badge;
		s.reaction_badge_phase = frame.badge_phase;
		s.flourish = frame.flourish;
		s.flourish_phase = frame.flourish_phase;
	}

	/// Purring while the cursor pets the head of an idle cat. Only movement
	/// over the cat counts as a stroke: the cursor at work elsewhere lets the
	/// purr end.
	fn update_purr(&mut self, now: f64, moved: bool, view_mouse: DVec2, cat_rect: DRect) {
		let s = &mut self.state;
		let can_purr = s.pose == PetPose::Idle && !s.hunting && !s.hunting_return;
		let purring = if can_purr {
			let stroked = moved && cat_rect.contains(view_mouse);
			self.motion.purr.step(self.motion.hover_head, stroked, now)
		} else {
			self.motion.purr = PurrState::default();
			false
		};
		s.purring = purring;
		s.purr_face_offset = if purring {
			CatHitTester::purr_face_offset(view_mouse, cat_rect)
		} else {
			DVec2::default()
		};
		if purring {
			self.sound.start_purring(&mut self.system);
		} else {
			self.sound.stop_purring(&mut self.system);
		}
	}

	/// Cock the head toward a cursor lingering near (not on) the cat, unless
	/// a reaction owns the tilt.
	fn update_curiosity(&mut self, now: f64, mouse: DVec2, center: DVec2, moved: bool) {
		let m = &mut self.motion;
		let s = &mut self.state;
		let nearby = CuriosityModel::is_nearby(mouse, center, self.frame.w);
		let engaged = s.pose != PetPose::Idle
			|| s.hunting
			|| s.hunting_return
			|| s.purring
			|| s.sleeping
			|| m.hover_head
			|| m.reaction.is_running()
			|| m.jump.is_running()
			|| m.stretch_active(s);
		let tilt = m
			.curiosity
			.step(now, nearby, moved, mouse.x - center.x, engaged);
		if !m.reaction.is_running() {
			s.tilt_angle = tilt;
		}
	}

	/// Thinking-time kneading while an agent works and the user isn't typing.
	fn update_knead(&mut self, now: f64) {
		let m = &mut self.motion;
		let s = &self.state;
		let quiet = s.thinking && now - m.last_input_at > KneadMotion::TYPING_GRACE;
		let eligible = (quiet || self.demo.kneading(now))
			&& !s.sleeping
			&& !s.purring
			&& !s.hunting
			&& !s.hunting_return
			&& !m.reaction.is_running()
			&& !m.jump.is_running()
			&& !m.stretch_active(s)
			&& !m.stretch.in_progress()
			&& s.pose == PetPose::Idle;
		self.state.knead_phase = m.knead.step(now, eligible);
	}

	/// Hides the bubble once no transient speech shows.
	fn clear_speech(&mut self) {
		self.motion.reaction_speech = None;
		self.state.speech = None;
		self.state.speech_kind = SpeechKind::Notice;
	}

	/// Shows `text` for `seconds`; a short line never replaces a showing one.
	pub fn speak(&mut self, text: String, seconds: f64, kind: SpeechKind) {
		let now = self.now;
		if now < self.motion.speech_until && seconds <= SHORT_SPEECH {
			return;
		}
		self.state.speech = Some(text);
		self.state.speech_kind = kind;
		self.motion.reaction_speech = None;
		self.motion.speech_until = now + seconds;
	}

	/// Plays a reaction's sound, animation and bubble.
	pub fn apply_reaction(&mut self, reaction: AgentReaction) {
		let volume = self.shared.borrow().settings().task_complete_sound_volume;
		match reaction.sound {
			ReactionSound::Completion => SoundPlayer::play_completion(&mut self.system, volume),
			ReactionSound::Alert => {
				SoundPlayer::play_alert(&mut self.system, volume);
			},
			ReactionSound::None => {},
		}
		match reaction.animation {
			Animation::Jump => self.run_jump_sequence(),
			animation => self.start_reaction(animation),
		}
		self.speak(reaction.speech.text(), REACTION_SPEECH, reaction.bubble_kind);
		self.motion.reaction_speech = Some(reaction.speech);
	}

	/// Starts a tilt, pop, shake or attention reaction.
	pub const fn start_reaction(&mut self, animation: Animation) {
		self.motion.reaction.start(self.now, animation);
	}

	/// The completion jump, unless a stretch owns the cat.
	pub fn run_jump_sequence(&mut self) {
		let now = self.now;
		let m = &mut self.motion;
		let s = &mut self.state;
		if m.stretch_active(s) || is_stretch_pose(s.pose) {
			return;
		}
		m.jump.start(now);
		m.pose.reset_scroll();
		m.reaction.cancel();
		s.scroll_progress = 0.0;
		s.jump_y = 0.0;
		s.bubble_jump_y = 0.0;
		s.pose = PetPose::JumpStart;
		m.pose.hold_until(now + JumpSequence::TOTAL_DURATION);
	}

	/// The scheduled stretch: the window expands to a large square, the cat
	/// stretches and the window restores after 3.6 s.
	pub fn run_stretch_sequence(&mut self) {
		let now = self.now;
		if !self.motion.stretch.start(now) {
			return;
		}
		let m = &mut self.motion;
		let s = &mut self.state;
		m.hunting.cancel();
		m.pose.reset_scroll();
		m.jump.cancel();
		m.chain.end_drag();
		s.hunting = false;
		s.hunting_return = false;
		s.hunting_enter = 0.0;
		s.hunting_return_progress = 0.0;
		s.scroll_progress = 0.0;
		s.jump_y = 0.0;
		s.bubble_jump_y = 0.0;
		s.pose = PetPose::StretchDefault;
		s.stretch_pose_progress = 0.0;
		m.pose.hold_until(now + StretchSequence::RESTORE_DELAY);
		self.expand_for_sequence();
	}

	/// Expands the window to the stretch's square, remembering the frame to
	/// restore; the cat fills it.
	fn expand_for_sequence(&mut self) {
		let expanded = WindowGeometry::expanded_sequence_frame(self.work_area);
		self.restore_frame = Some(self.pending_frame.unwrap_or(self.frame));
		self.request_frame(expanded);
		self.resting_height = expanded.h;
		self.sky_room = 0.0;
	}

	/// Restores the window and resting layout after a sequence.
	fn restore_after_sequence(&mut self) {
		if let Some(frame) = self.restore_frame.take() {
			self.request_frame(frame);
		}
		self.apply_resting_layout();
	}

	/// A global key press: input, heat and the next typing paw.
	pub fn key_down(&mut self) {
		let now = self.now;
		let m = &mut self.motion;
		m.last_input_at = now;
		m.heat.record_key(now);
		let stretch_active = m.stretch_active(&self.state);
		if let Some(pose) = m.pose.key_down(now, self.state.pose, stretch_active) {
			self.state.pose = pose;
		}
	}

	/// A global scroll: input and the toilet-paper unroll.
	pub fn scroll(&mut self) {
		let now = self.now;
		let m = &mut self.motion;
		m.last_input_at = now;
		let stretch_active = m.stretch_active(&self.state);
		if let Some(pose) = m.pose.scroll(now, self.state.pose, stretch_active) {
			if self.state.pose != PetPose::Scroll {
				self.state.scroll_progress = 0.0;
			}
			self.state.pose = pose;
		}
	}

	/// A mouse shake: the hunting crouch, which ends any purr.
	pub fn mouse_shake_detected(&mut self) {
		let stretch_active = self.motion.stretch_active(&self.state);
		if !self
			.motion
			.hunting
			.try_start(self.now, self.state.pose, stretch_active)
		{
			return;
		}
		self.end_purr();
	}

	/// Ends the purr at once: its loop, latch and face lean.
	pub(super) fn end_purr(&mut self) {
		self.sound.stop_purring(&mut self.system);
		self.motion.purr = PurrState::default();
		self.state.purring = false;
		self.state.purr_face_offset = DVec2::default();
	}

	/// An upward drag on the cat drives the mochi lift (`up` points pulled
	/// up, `side` points sideways); `ended` lets it spring back.
	pub fn stretch_drag(&mut self, up: f64, side: f64, ended: bool) {
		let m = &mut self.motion;
		let s = &mut self.state;
		if ended {
			m.chain.end_drag();
		} else {
			if m.stretch.in_progress() {
				return;
			}
			m.chain.begin_drag();
			m.chain.drag(up, side);
			s.pose = PetPose::StretchEnd;
		}
		s.mochi_stretch_active = m.chain.activity() > 0.01;
		s.stretch_t = m.chain.lift_morph_t();
		m.chain.segment_dx(&mut s.stretch_segment_dx);
	}

	/// Headless petting (`pet SECONDS`): circles the cursor over the head.
	fn stroke_cursor(&mut self, now: f64) {
		if now >= self.stroke_until {
			return;
		}
		let cat = self.cat_rect();
		let angle = now * 2.0 * PI * 1.5;
		let head = DVec2::new(
			cat.x + cat.w * (0.40 + 0.06 * angle.cos()),
			cat.y + cat.h * (0.33 + 0.05 * angle.sin()),
		);
		self.mouse = self.to_screen(head);
	}

	/// The resting cat square inside the view (points, top-left).
	pub fn cat_rect(&self) -> DRect {
		crate::motion::layout::CatLayout::cat_draw_rect(
			self.view_size(),
			self.resting_height,
			self.sky_room,
		)
	}

	/// Resting height and sky room for the current pet size.
	pub(super) fn apply_resting_layout(&mut self) {
		let size = place::pet_size_points(self.shared.borrow().settings().pet_size);
		self.resting_height = WindowGeometry::resting_height(size);
		self.sky_room = WindowGeometry::sky_room(size);
	}
}

/// The center of `rect`.
pub fn center(rect: DRect) -> DVec2 {
	rect.center()
}
