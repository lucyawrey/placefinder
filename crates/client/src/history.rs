use bevy::prelude::*;
use place::Address;

use crate::places::{Arrived, Status, Traveling};
use crate::player::{Arriving, Player};
use crate::portals::{Crossing, Pose};

/// Keeps the Places the player has been to, for going back and forward through them.
pub struct HistoryPlugin;

impl Plugin for HistoryPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<History>()
            // The player still stands where they left from.
            .add_systems(Update, record.after(Traveling).before(Arriving));
    }
}

#[derive(Resource, Default)]
pub struct History {
    entries: Vec<Entry>,
    /// The current Place's entry.
    at: usize,
}

pub struct Entry {
    pub address: Address,
    pub name: String,
    /// Where the player was when they last left, if they've left.
    pub left: Option<Pose>,
}

impl History {
    pub fn get(&self, entry: usize) -> Option<&Entry> {
        self.entries.get(entry)
    }

    pub fn back(&self) -> Option<usize> {
        self.at.checked_sub(1)
    }

    pub fn forward(&self) -> Option<usize> {
        (self.at + 1 < self.entries.len()).then_some(self.at + 1)
    }

    /// The Places been to, latest first, each once.
    pub fn recent(&self) -> Vec<&Entry> {
        let mut recent: Vec<&Entry> = Vec::new();
        for entry in self.entries.iter().rev() {
            if recent.iter().all(|r| r.address != entry.address) {
                recent.push(entry);
            }
        }
        recent
    }

    /// Notes a walk through a Portal to somewhere else in the current Place, which isn't a new
    /// entry. Returns whether it was one.
    fn moved_within(&mut self, address: &Address) -> bool {
        let current = self.entries.get_mut(self.at);
        let here = current.filter(|c| c.address.without_fragment() == address.without_fragment());
        here.map(|current| current.address = address.clone())
            .is_some()
    }

    /// Notes an arrival, at an entry the player went back or forward to, or else a new one.
    fn arrive(&mut self, address: &Address, name: &str, entry: Option<usize>, left: Pose) {
        let current = self.entries.get_mut(self.at);
        if entry.is_none() && current.as_ref().is_some_and(|c| c.address == *address) {
            return;
        }
        if let Some(current) = current {
            current.left = Some(left);
        }
        if let Some(entry) = entry {
            self.at = entry;
            return;
        }
        self.entries.truncate(self.at + 1);
        self.entries.push(Entry {
            address: address.clone(),
            name: name.into(),
            left: None,
        });
        self.at = self.entries.len() - 1;
    }
}

/// How far in front of a Portal the player comes back to, in metres.
const IN_FRONT: f32 = 1.0;

fn record(
    mut arrived: MessageReader<Arrived>,
    status: Res<Status>,
    player: Single<(&Transform, &Player)>,
    mut history: ResMut<History>,
) {
    let (Some(arrived), Some(current)) = (arrived.read().last(), &status.current) else {
        return;
    };
    if arrived.crossing.is_some() && history.moved_within(&current.address) {
        return;
    }
    let (transform, player) = *player;
    let left = left(transform.translation, player.yaw(), arrived.crossing);
    let name = &arrived.manifest.name;
    history.arrive(&current.address, name, arrived.entry, left);
}

/// Where the player left from: where they stood, or in front of the Portal they stepped into, on
/// the side they came from.
fn left(feet: Vec3, yaw: f32, crossing: Option<Crossing>) -> Pose {
    let back = crossing.map_or(Vec3::ZERO, |crossing| {
        let side = -crossing.velocity.z.signum();
        let front = Quat::from_rotation_y(yaw - crossing.yaw) * Vec3::Z;
        front * (side * IN_FRONT - crossing.offset.z)
    });
    Pose {
        feet: feet + back,
        yaw,
        velocity: Vec3::ZERO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::tests::{add_walking, app_with, current, example, run_until_loaded, travel};
    use crate::places::{Stop, Travel};

    fn app() -> App {
        app_with(|app| {
            add_walking(app);
            app.add_plugins(HistoryPlugin);
        })
    }

    fn step(app: &mut App, entry: Option<usize>) {
        let entry = entry.expect("there's a Place to go to");
        let address = &app.world().resource::<History>().entries[entry].address;
        let go = Travel::step(address, entry);
        app.world_mut().write_message(go);
        run_until_loaded(app, "an entry in history");
    }

    fn feet(app: &mut App) -> Vec3 {
        let mut player = app.world_mut().query_filtered::<&Transform, With<Player>>();
        player.single(app.world()).unwrap().translation
    }

    #[test]
    fn back_and_forward_return_to_where_the_player_stood() {
        let mut app = app();
        travel(&mut app, &example(""));
        let world = app.world_mut();
        let mut players = world.query::<(&mut Transform, &mut Player)>();
        let (mut transform, mut player) = players.single_mut(world).unwrap();
        let stood = Pose {
            feet: transform.translation + Vec3::new(0.5, 0.0, 0.5),
            yaw: 1.0,
            velocity: Vec3::ZERO,
        };
        let spawn = transform.translation;
        player.arrive(&mut transform, &stood, spawn);

        travel(&mut app, &example("meadow"));
        let back = app.world().resource::<History>().back();
        step(&mut app, back);
        assert_eq!(current(&app), example(""));
        assert!(feet(&mut app).distance(stood.feet) < 0.1);

        let forward = app.world().resource::<History>().forward();
        step(&mut app, forward);
        assert_eq!(current(&app), example("meadow"));
        assert_eq!(app.world().resource::<History>().forward(), None);
    }

    #[test]
    fn going_somewhere_new_drops_what_was_ahead_and_reloading_adds_nothing() {
        let mut app = app();
        for name in ["", "meadow"] {
            travel(&mut app, &example(name));
        }
        step(&mut app, Some(0));
        travel(&mut app, &example(""));
        assert_eq!(app.world().resource::<History>().forward(), Some(1));
        travel(&mut app, &example("ui-test"));
        let history = app.world().resource::<History>();
        let addresses = history.entries.iter().map(|e| e.address.to_string());
        assert_eq!(
            addresses.collect::<Vec<_>>(),
            [example(""), example("ui-test")]
        );
    }

    #[test]
    fn walking_through_a_portal_within_a_place_isnt_a_new_entry() {
        let mut app = app();
        travel(&mut app, &example("meadow"));
        travel(&mut app, &example(""));
        app.world_mut().write_message(Travel {
            from_portal: true,
            crossing: Some(Crossing {
                half_size: Vec2::ONE,
                offset: Vec3::ZERO,
                yaw: 0.0,
                velocity: Vec3::NEG_Z,
            }),
            ..Travel::to("#meadow")
        });
        app.update();
        let there = example("") + "#meadow";
        assert_eq!(current(&app), there);
        // Loading it again there adds nothing either.
        travel(&mut app, &there);
        assert_eq!(app.world().resource::<History>().entries.len(), 2);
    }

    #[test]
    fn a_failed_or_stopped_load_leaves_history_and_the_place_as_they_were() {
        let mut app = app();
        travel(&mut app, &example(""));
        travel(&mut app, &example("nowhere"));
        app.world_mut().write_message(Travel::to(example("meadow")));
        app.world_mut().write_message(Stop);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(app.world().resource::<Status>().loading, None);
        assert_eq!(current(&app), example(""));
        assert_eq!(app.world().resource::<History>().entries.len(), 1);
    }

    #[test]
    fn leaving_through_a_portal_comes_back_in_front_of_it() {
        // Walking towards -Z through a Portal at the origin, a little past it.
        let crossing = Crossing {
            half_size: Vec2::ONE,
            offset: Vec3::new(0.2, 0.0, -0.1),
            yaw: 0.0,
            velocity: Vec3::NEG_Z,
        };
        let pose = left(Vec3::new(0.2, 0.0, -0.1), 0.0, Some(crossing));
        assert!(pose.feet.distance(Vec3::new(0.2, 0.0, IN_FRONT)) < 1e-5);
    }
}
