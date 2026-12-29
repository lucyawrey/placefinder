use bevy::prelude::*;
use std::f32::consts::TAU;

/// Steadies a direction with a One Euro filter: a still hand's shake is smoothed away, and a fast
/// turn is followed closely.
#[derive(Component, Default)]
pub struct Steady {
    rotation: Option<Quat>,
    /// In radians per second about each axis.
    speed: Vec3,
}

/// SteamVR's defaults for its own laser. The cutoffs are in Hz.
const MIN_CUTOFF: f32 = 1.0;
const BETA: f32 = 5.0;
const SPEED_CUTOFF: f32 = 5.0;

impl Steady {
    pub fn follow(&mut self, to: Quat, seconds: f32) -> Quat {
        let Some(from) = self.rotation.filter(|_| seconds > 0.0) else {
            return *self.rotation.insert(to);
        };
        let mut turn = to * from.inverse();
        if turn.w < 0.0 {
            turn = -turn;
        }
        let turn = turn.to_scaled_axis();
        self.speed = self
            .speed
            .lerp(turn / seconds, share(SPEED_CUTOFF, seconds));
        let cutoff = MIN_CUTOFF + BETA * self.speed.length();
        let step = Quat::from_scaled_axis(turn * share(cutoff, seconds));
        *self.rotation.insert((step * from).normalize())
    }
}

/// How much of the way to a new value a low-pass filter goes in one step.
fn share(cutoff: f32, seconds: f32) -> f32 {
    let step = TAU * cutoff * seconds;
    step / (step + 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f32 = 1.0 / 90.0;

    #[test]
    fn a_still_hands_shake_is_smoothed_away() {
        let mut steady = Steady::default();
        let shake = 0.002;
        let farthest = (0..180)
            .map(|frame| {
                let angle = if frame % 2 == 0 { shake } else { -shake };
                let shown = steady.follow(Quat::from_rotation_y(angle), FRAME);
                (frame, shown.to_scaled_axis().length())
            })
            .filter(|(frame, _)| *frame > 90)
            .fold(0.0, |most, (_, angle)| angle.max(most));
        assert!(farthest < shake / 3.0, "{farthest}");
    }

    #[test]
    fn a_fast_turn_is_followed_closely() {
        let mut steady = Steady::default();
        let mut behind = 0.0;
        for frame in 0..45 {
            let hand = Quat::from_rotation_y(4.0 * frame as f32 * FRAME);
            behind = steady.follow(hand, FRAME).angle_between(hand);
        }
        assert!(behind < 0.05, "{behind}");
    }
}
