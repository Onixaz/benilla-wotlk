use crate::{StartTime, Tween, Value, info::Info, parameter::Parameter, sound::PlaybackState};

/// A playback fade's level: a linear amplitude, 1 at full.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FadeLevel(f32);

impl FadeLevel {
	pub fn as_amplitude(self) -> f32 {
		self.0
	}
}

pub(crate) struct PlaybackStateManager {
	state: State,
	/// The fade's level, linear in amplitude from 0 to 1.
	volume_fade: Parameter<f64>,
}

impl PlaybackStateManager {
	pub fn new(fade_in_tween: Option<Tween>) -> Self {
		Self {
			state: State::Playing,
			volume_fade: fade_in_tween
				.map(|tween| {
					let mut parameter = Parameter::new(Value::Fixed(0.0), 0.0);
					parameter.set(Value::Fixed(1.0), tween);
					parameter
				})
				.unwrap_or_else(|| Parameter::new(Value::Fixed(1.0), 1.0)),
		}
	}

	/// Fade to `level` at the tween's rate: its duration is the whole way between silence and full,
	/// so a fade from partway takes that share of it, and one already under way keeps its course.
	fn fade_to(&mut self, level: f64, mut tween: Tween) {
		let way = (level - self.volume_fade.value()).abs().min(1.0);
		tween.duration = tween.duration.mul_f64(way);
		self.volume_fade.set(Value::Fixed(level), tween);
	}

	pub fn interpolated_fade_volume(&self, amount: f64) -> FadeLevel {
		FadeLevel(self.volume_fade.interpolated_value(amount) as f32)
	}

	pub fn playback_state(&self) -> PlaybackState {
		match self.state {
			State::Playing => PlaybackState::Playing,
			State::Pausing => PlaybackState::Pausing,
			State::Paused => PlaybackState::Paused,
			State::WaitingToResume { .. } => PlaybackState::WaitingToResume,
			State::Resuming => PlaybackState::Resuming,
			State::Stopping => PlaybackState::Stopping,
			State::Stopped => PlaybackState::Stopped,
		}
	}

	pub fn pause(&mut self, fade_out_tween: Tween) {
		if let State::Stopped = &self.state {
			return;
		}
		self.state = State::Pausing;
		self.fade_to(0.0, fade_out_tween);
	}

	pub fn resume(&mut self, start_time: StartTime, fade_in_tween: Tween) {
		if let State::Stopped = &self.state {
			return;
		}
		if let StartTime::Immediate = start_time {
			self.state = State::Resuming;
			self.fade_to(1.0, fade_in_tween);
		} else {
			self.state = State::WaitingToResume {
				start_time,
				fade_in_tween,
			};
		}
	}

	pub fn stop(&mut self, fade_out_tween: Tween) {
		if let State::Stopped = &self.state {
			return;
		}
		self.state = State::Stopping;
		self.fade_to(0.0, fade_out_tween);
	}

	pub fn mark_as_stopped(&mut self) {
		self.state = State::Stopped;
	}

	pub fn update(&mut self, dt: f64, info: &Info) -> ChangedPlaybackState {
		let finished = self.volume_fade.update(dt, info);
		match &mut self.state {
			State::Playing => {}
			State::Pausing => {
				if finished {
					self.state = State::Paused;
					return true;
				}
			}
			State::Paused => {}
			State::WaitingToResume {
				start_time,
				fade_in_tween,
			} => {
				let will_never_start = start_time.update(dt, info);
				if will_never_start {
					self.state = State::Stopped;
					return true;
				}
				if *start_time == StartTime::Immediate {
					let fade_in_tween = *fade_in_tween;
					self.resume(StartTime::Immediate, fade_in_tween);
					return true;
				}
			}
			State::Resuming => {
				if finished {
					self.state = State::Playing;
					return true;
				}
			}
			State::Stopping => {
				if finished {
					self.state = State::Stopped;
					return true;
				}
			}
			State::Stopped => {}
		}
		false
	}
}

pub type ChangedPlaybackState = bool;

enum State {
	Playing,
	Pausing,
	Paused,
	WaitingToResume {
		start_time: StartTime,
		fade_in_tween: Tween,
	},
	Resuming,
	Stopping,
	Stopped,
}
