use bevy::prelude::*;
use motor::{Settings, World};
use place::manifest::{self, Doorway};
use place::{Address, Back, LoadDistance, Sides};

use crate::frames::{Unframed, WIDTH};
use crate::places::{Arrived, Failed, Held, Place, Prefetching, Status, Stays, Traveling};
use crate::player::{Collision, Eye, Mode, Movement, Player, Showing};
use crate::portals::{ABOVE, Builder, Portal, at_spawn, standing, turned};
use crate::settings::{PortalDistances, PortalDoorways, PortalFrame};
use crate::toasts::Toast;
use crate::views::Viewer;

/// Portals that no manifest has: the one the player opens near them, and the way back that
/// stands for a moment at the spawn of a Place they walked into.
pub struct AddedPortalsPlugin;

impl Plugin for AddedPortalsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenPortal>()
            .add_message::<Toast>()
            .add_systems(
                Update,
                (add_way_back, remove, open)
                    .chain()
                    .after(Traveling)
                    .after(Showing)
                    .before(Prefetching),
            );
    }
}

/// A request to open a Portal to a typed address, in a Doorway near the player or in front of them.
#[derive(Message)]
pub struct OpenPortal(pub String);

/// The Portal the player opened. Another one replaces it.
#[derive(Component)]
#[require(Stays)]
pub struct Opened;

/// Leads back to the Portal the player came through.
#[derive(Component)]
#[require(Stays)]
struct WayBack(Entity);

/// How far from it the player is when a way back goes, in metres.
const BEHIND: f32 = 3.0;
/// The width and height of an opened Portal, in metres.
const SIZE: Vec2 = Vec2::new(1.5, 2.0);
/// The parts of the player's distance for an opened Portal to try, for when there's no room.
const NEARER: [f32; 3] = [1.0, 0.8, 0.6];
/// The nearest one opens to the player, in metres.
const NEAREST: f32 = 1.5;
/// The farthest a Doorway can be from the player's eyes for a Portal to open in it, in metres.
const REACH: f32 = 10.0;
/// How far it turns away from the front each time there's no room, in degrees.
const TURN: f32 = 30.0;

/// Stands a Portal behind a player who walked in seamlessly at the spawn.
fn add_way_back(
    mut arrived: MessageReader<Arrived>,
    status: Res<Status>,
    portals: Query<(&Portal, &Transform, &ChildOf)>,
    places: Query<&Place>,
    old: Query<Entity, With<WayBack>>,
    mut builder: Builder,
) {
    let (Some(arrived), Some(current)) = (arrived.read().last(), &status.current) else {
        return;
    };
    for way_back in &old {
        builder.commands.entity(way_back).despawn();
    }
    let Some(crossing) = arrived.crossing.filter(|c| c.out.is_none()) else {
        return;
    };
    let Some((entered, (portal, at, parent))) =
        (crossing.seen_through).and_then(|entered| Some((entered, portals.get(entered).ok()?)))
    else {
        return;
    };
    let Ok(left) = places.get(parent.parent()) else {
        return;
    };
    let fragment = current.address.fragment();
    if !left.manifest.seamless_visits || !at_spawn(&arrived.manifest, fragment) {
        return;
    }
    let stands = turned(portal.exit(&arrived.manifest, fragment));
    let way_back = manifest::Portal {
        back: portal.back,
        frame: portal.framed,
        ..to(&left.address, portal.half_size * 2.0, &stands)
    };
    let here = current.address.without_fragment();
    let entity = builder.add(
        arrived.root,
        &here,
        &way_back,
        false,
        Some(turned(*at)),
        ABOVE,
    );
    builder.commands.entity(entity).insert(WayBack(entered));
}

/// Removes a way back the player has moved away from, and an opened Portal once they've left its
/// Place for good.
fn remove(
    status: Res<Status>,
    player: Single<&Transform, With<Player>>,
    ways_back: Query<(Entity, &WayBack, &Portal, &Transform, &ChildOf)>,
    opened: Query<(Entity, &ChildOf), With<Opened>>,
    mut commands: Commands,
) {
    let current = status.current.as_ref().map(|c| c.root);
    let mut led_to = Vec::new();
    for (entity, way_back, portal, at, parent) in &ways_back {
        if current == Some(parent.parent()) && portal.distance(at, player.translation) < BEHIND {
            led_to.push(way_back.0);
        } else {
            commands.entity(entity).despawn();
        }
    }
    for (entity, parent) in &opened {
        if current != Some(parent.parent()) && !led_to.contains(&entity) {
            commands.entity(entity).despawn();
        }
    }
}

fn open(
    mut asked: MessageReader<OpenPortal>,
    mut arrived: MessageReader<Arrived>,
    mut waiting: Local<Option<String>>,
    mut status: ResMut<Status>,
    (mut failed, mut held): (ResMut<Failed>, ResMut<Held>),
    player: Single<(&Transform, &Player)>,
    eye: Single<&GlobalTransform, With<Eye>>,
    (collision, unframed): (Res<Collision>, Query<&Unframed>),
    movement: Res<Movement>,
    portals: Query<(Entity, &Portal, &Transform, &ChildOf, Has<Opened>)>,
    (distances, frame, doorways): (Res<PortalDistances>, Res<PortalFrame>, Res<PortalDoorways>),
    viewers: Query<(&Camera, &GlobalTransform), With<Viewer>>,
    mut toasts: MessageWriter<Toast>,
    mut builder: Builder,
) {
    if arrived.read().count() > 0 {
        *waiting = None;
    }
    if let Some(OpenPortal(target)) = asked.read().last() {
        *waiting = Some(target.clone());
    }
    // A Place's collision world takes a moment to build.
    let (Collision::Built(world), Some(current)) = (&*collision, &status.current) else {
        return;
    };
    let Some(target) = waiting.take() else {
        return;
    };
    let address = match Address::parse(&target) {
        Ok(address) => address,
        Err(e) => {
            status.clear_problems();
            (status.error, status.failed) = (Some(e.to_string()), Some(target));
            return;
        }
    };
    let (root, here) = (current.root, current.address.without_fragment());
    // The frame of the one this replaces isn't in the way, and `others` keeps it off the rest.
    let world = unframed.get(root).map_or(world, |u| &u.world);
    let doorway = (doorways.0)
        .then(|| doorway(world, &current.manifest.doorways, eye.translation()))
        .flatten();
    let (transform, player) = *player;
    let others: Vec<(&Portal, &Transform)> = (portals.iter())
        .filter(|(.., parent, opened)| parent.parent() == root && !opened)
        .map(|(_, portal, at, ..)| (portal, at))
        .collect();
    let (yaw, ..) = eye.rotation().to_euler(EulerRot::YXZ);
    let flying = player.mode() != Mode::Walking;
    let in_front = || {
        let feet = transform.translation;
        let at = spot(
            world,
            &movement.0,
            feet,
            yaw,
            flying,
            distances.opened,
            &others,
        )?;
        let portal = manifest::Portal {
            frame: frame.0,
            ..to(&address, SIZE, &at)
        };
        Some((portal, ABOVE))
    };
    let Some((portal, label)) = (doorway.map(|d| filling(d, &address))).or_else(in_front) else {
        status.clear_problems();
        status.no_room = Some(target);
        return;
    };
    let sees = |(camera, eye): (&Camera, &GlobalTransform)| {
        let middle = Vec3::from_array(portal.center.map(|v| v as f32));
        let on_screen = (camera.is_active).then(|| camera.world_to_ndc(eye, middle));
        (on_screen.flatten()).is_some_and(|at| at.z > 0.0 && at.xy().abs().max_element() < 1.0)
    };
    if doorway.is_some() && !viewers.iter().any(sees) {
        toasts.write(Toast::InDoorway);
    }
    status.clear_problems();
    failed.clear(&address.without_fragment());
    held.allow(&address);
    for (old, .., parent, opened) in &portals {
        if opened && parent.parent() == root {
            builder.commands.entity(old).despawn();
        }
    }
    let entity = builder.add(root, &here, &portal, false, None, label);
    builder.commands.entity(entity).insert(Opened);
    builder.fetch_names(root, &here, &[portal]);
}

/// A Portal to `address`, seen through from both sides, whose front faces `at`'s +Z.
fn to(address: &Address, size: Vec2, at: &Transform) -> manifest::Portal {
    let (yaw, ..) = at.rotation.to_euler(EulerRot::YXZ);
    manifest::Portal {
        target: address.to_string(),
        center: at.translation.to_array().map(f64::from),
        size: size.to_array().map(f64::from),
        name: None,
        yaw: yaw.to_degrees().into(),
        show_label: Sides::Both,
        seamless: true,
        cross_early: None,
        back: Back::Portal,
        load_distance: Some(LoadDistance::Unlimited),
        frame: false,
    }
}

/// The nearest Doorway in reach of `eye` with nothing solid in between.
fn doorway<'a>(world: &World, doorways: &'a [Doorway], eye: Vec3) -> Option<&'a Doorway> {
    let middle = |doorway: &Doorway| Vec3::from_array(doorway.center.map(|v| v as f32));
    (doorways.iter())
        .map(|doorway| (doorway, middle(doorway).distance(eye)))
        .filter(|(doorway, away)| *away <= REACH && world.blocked(eye, middle(doorway)) == 0.0)
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(doorway, _)| doorway)
}

/// A Portal to `address` in a Doorway, and where its label goes.
fn filling(doorway: &Doorway, address: &Address) -> (manifest::Portal, Vec2) {
    let size = Vec2::from_array(doorway.size.map(|v| v as f32));
    let portal = manifest::Portal {
        show_label: Sides::Front,
        ..to(address, size, &standing(doorway.center, doorway.yaw))
    };
    (portal, Vec2::from_array(doorway.label.map(|v| v as f32)))
}

/// Where a Portal has room near a player standing at `feet` and facing `yaw`, in radians: in front
/// of them, or else nearer, or else the least turned away. It faces them, on ground they can walk
/// to it over, or level with their feet if they're flying.
fn spot(
    world: &World,
    settings: &Settings,
    feet: Vec3,
    yaw: f32,
    flying: bool,
    distance: f32,
    others: &[(&Portal, &Transform)],
) -> Option<Transform> {
    let turns = (0..=6).flat_map(|n| [n as f32 * TURN, n as f32 * -TURN]);
    turns
        .flat_map(|turn| NEARER.map(|part| (turn, (distance * part).max(NEAREST))))
        .find_map(|(turn, ahead)| {
            let facing = Quat::from_rotation_y(yaw + turn.to_radians());
            let across = facing * Vec3::NEG_Z * ahead;
            let foot = if flying {
                let state = motor::State::at(feet);
                let end = motor::fly(Some(world), settings, state, across, 1.0).feet;
                Some(end).filter(|end| end.distance(feet + across) < 0.02)
            } else {
                motor::path(world, settings, feet, across)
            }?;
            let at =
                Transform::from_translation(foot + Vec3::Y * SIZE.y / 2.0).with_rotation(facing);
            let clear = world.clearance(&room(&at, settings)) > 0.0;
            let apart = others.iter().all(|(portal, other)| {
                portal.distance(other, at.translation) > SIZE.length() / 2.0
                    && !portal.cuts(other, feet + Vec3::Y, at.translation)
            });
            (clear && apart).then_some(at)
        })
}

/// The corners of the space a Portal at `at` needs: its opening and a frame, as deep as a player's
/// body, above what they'd step over.
fn room(at: &Transform, settings: &Settings) -> [Vec3; 8] {
    let bottom = -SIZE.y / 2.0 + settings.step_height;
    let half = SIZE / 2.0 + WIDTH;
    let mut corners = [Vec3::ZERO; 8];
    for (i, corner) in corners.iter_mut().enumerate() {
        let side = |bit: usize| if i & bit == 0 { -1.0 } else { 1.0 };
        let y = if i & 2 == 0 { bottom } else { half.y };
        *corner = at.transform_point(Vec3::new(side(1) * half.x, y, side(4) * settings.radius));
    }
    corners
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::SystemState;

    use super::*;
    use crate::places::tests::{
        NoneReady, add_walking, app_with, current, example, loaded, run_until, run_until_loaded,
        stand, to_the_meadow, travel,
    };
    use crate::places::{Travel, Unseen};
    use crate::portals::{Gate, Gates};

    fn app() -> App {
        app_with(|app| {
            add_walking(app);
            app.add_plugins(AddedPortalsPlugin);
        })
    }

    /// Runs the app until a while after its Place is solid, standing the player at `feet`.
    fn wait(app: &mut App, feet: Vec3) {
        let mut frames = 0;
        run_until(app, feet, |app| {
            if matches!(app.world().resource::<Collision>(), Collision::Built(_)) {
                frames += 1;
            }
            frames > 20
        });
    }

    fn feet(app: &mut App) -> Vec3 {
        let mut players = app.world_mut().query_filtered::<&Transform, With<Player>>();
        players.single(app.world()).unwrap().translation
    }

    /// Each Portal with `C`: the Place it's in, where it leads and where it is.
    fn added<C: Component>(app: &mut App) -> Vec<(Entity, String, Transform)> {
        let mut query =
            (app.world_mut()).query_filtered::<(&ChildOf, &Portal, &Transform), With<C>>();
        let portals = query.iter(app.world());
        portals
            .map(|(parent, portal, at)| (parent.parent(), portal.target.clone(), *at))
            .collect()
    }

    fn open(app: &mut App, target: &str) {
        let target = OpenPortal(target.into());
        app.world_mut().write_message(target);
    }

    #[test]
    fn an_opened_portal_faces_the_player_until_another_replaces_it_or_they_leave() {
        let mut app = app();
        travel(&mut app, &example(""));
        let spot = Vec3::new(0.0, 0.0, 3.0);
        let home = loaded(&mut app, "").unwrap();
        for name in ["meadow", "far"] {
            open(&mut app, &example(name));
            wait(&mut app, spot);
            let [(place, target, at)] = &added::<Opened>(&mut app)[..] else {
                panic!("one Portal is open");
            };
            assert_eq!((*place, target), (home, &example(name)));
            let ahead = Vec3::new(0.0, SIZE.y / 2.0, -PortalDistances::default().opened);
            assert!(at.translation.distance(spot + ahead) < 0.05, "{at:?}");
            assert!((at.rotation * Vec3::Z).distance(Vec3::Z) < 1e-3);
        }
        travel(&mut app, &example("meadow"));
        app.update();
        assert!(added::<Opened>(&mut app).is_empty());
    }

    #[test]
    fn an_opened_portal_stands_as_far_away_as_the_player_set() {
        let mut app = app();
        app.world_mut().resource_mut::<PortalDistances>().opened = 4.0;
        travel(&mut app, &example(""));
        open(&mut app, &example("meadow"));
        wait(&mut app, Vec3::new(0.0, 0.0, 3.0));
        let [(.., at)] = &added::<Opened>(&mut app)[..] else {
            panic!("one Portal is open");
        };
        assert!((at.translation.z + 1.0).abs() < 0.05, "{at:?}");
    }

    #[test]
    fn an_opened_portals_frame_is_solid_around_its_opening_unless_turned_off() {
        let mut app = app();
        travel(&mut app, &example(""));
        let spot = Vec3::new(0.0, 0.0, 3.0);
        for framed in [true, false, true] {
            app.world_mut().resource_mut::<PortalFrame>().0 = framed;
            open(&mut app, &example("meadow"));
            wait(&mut app, spot);
            let Collision::Built(world) = app.world().resource::<Collision>() else {
                panic!("no collision world");
            };
            let across = Vec3::Z * -4.0;
            let blocked = |x, y| {
                let from = spot + Vec3::new(x, y, 0.0);
                world.blocked(from, from + across) > 0.0
            };
            let (post, top) = (SIZE.x / 2.0 + WIDTH / 2.0, SIZE.y + WIDTH / 2.0);
            for (x, y) in [(-post, 1.0), (post, 1.0), (0.0, top)] {
                assert_eq!(blocked(x, y), framed, "{x}, {y}");
            }
            let walks = |x| motor::path(world, &Settings::default(), spot + Vec3::X * x, across);
            assert!(walks(0.0).is_some());
            assert_eq!(walks(post).is_none(), framed);
        }
    }

    #[test]
    fn a_portal_opens_in_a_doorway_nearby_without_a_frame_unless_doorways_are_off() {
        let mut app = app();
        let doorways = "doorways = [(center = (4.0, 1.25, 1.0), yaw = 90.0, size = (1.0, 2.5))]";
        travel(&mut app, &to_the_meadow("doorway", doorways, ""));
        let spot = Vec3::new(0.0, 0.0, 3.0);
        let mut opened = app
            .world_mut()
            .query_filtered::<(&Portal, &Transform), With<Opened>>();
        for (on, feet) in [(true, spot), (false, spot), (true, spot + Vec3::X * -REACH)] {
            app.world_mut().resource_mut::<PortalDoorways>().0 = on;
            wait(&mut app, feet);
            open(&mut app, &example("meadow"));
            wait(&mut app, feet);
            let (portal, at) = opened.single(app.world()).unwrap();
            let in_doorway = on && feet == spot;
            assert_eq!(portal.framed, !in_doorway);
            let middle = Vec3::new(4.0, 1.25, 1.0);
            assert_eq!(at.translation == middle, in_doorway, "{at:?}");
            if in_doorway {
                assert_eq!(portal.half_size, Vec2::new(0.5, 1.25));
                assert!((at.rotation * Vec3::Z).distance(Vec3::X) < 1e-5);
            }
        }
    }

    #[test]
    fn a_way_back_has_a_frame_if_the_portal_walked_into_does() {
        for framed in [true, false] {
            let mut app = app();
            app.world_mut().resource_mut::<PortalFrame>().0 = framed;
            travel(&mut app, &example(""));
            let spot = Vec3::new(0.5, 0.0, 3.0);
            let there = to_the_meadow(&format!("way-back-frame-{framed}"), "", "");
            open(&mut app, &there);
            run_until(&mut app, spot, |app| {
                let mut places = app.world_mut().query::<&Place>();
                (places.iter(app.world())).any(|p| p.address.to_string() == there)
            });
            let entrance = spot + Vec3::Z * -PortalDistances::default().opened;
            for z in [0.1, -0.1] {
                stand(&mut app, entrance + Vec3::Z * z);
                app.update();
            }
            let mut ways_back = app.world_mut().query_filtered::<&Portal, With<WayBack>>();
            assert_eq!(ways_back.single(app.world()).unwrap().framed, framed);
        }
    }

    #[test]
    fn walking_in_at_the_spawn_leaves_a_way_back_that_goes_once_the_player_has() {
        let mut app = app();
        travel(&mut app, &example(""));
        let spot = Vec3::new(0.5, 0.0, 3.0);
        let there = to_the_meadow("way-back", "", "");
        open(&mut app, &there);
        run_until(&mut app, spot, |app| {
            let mut places = app.world_mut().query::<&Place>();
            let mut places = places.iter(app.world());
            places.any(|p| p.address.to_string() == there)
        });
        let through = |app: &mut App, plane: Vec3, step: Vec3| {
            for feet in [plane - step, plane + step] {
                stand(app, feet);
                app.update();
            }
        };
        let step = Vec3::Z * -0.1;
        let entrance = spot + Vec3::Z * -PortalDistances::default().opened;
        through(&mut app, entrance, step);
        assert_eq!(current(&app), there);
        let [(_, target, _)] = &added::<WayBack>(&mut app)[..] else {
            panic!("there's a way back");
        };
        assert_eq!(*target, example(""));
        assert_eq!(added::<Opened>(&mut app).len(), 1, "it can lead back to it");

        through(&mut app, Vec3::ZERO, -step);
        assert_eq!(current(&app), example(""));
        assert!(feet(&mut app).distance(entrance - step) < 0.05);
        app.update();
        assert!(added::<WayBack>(&mut app).is_empty());

        through(&mut app, entrance, step);
        assert_eq!(current(&app), there);
        wait(&mut app, Vec3::Z * -2.5);
        assert_eq!(added::<WayBack>(&mut app).len(), 1);
        wait(&mut app, Vec3::Z * -3.5);
        assert!(added::<WayBack>(&mut app).is_empty());
        assert!(added::<Opened>(&mut app).is_empty());
    }

    #[test]
    fn walking_out_while_the_place_loads_again_still_leaves_a_way_back() {
        let mut app = app();
        travel(&mut app, &example(""));
        let spot = Vec3::new(0.5, 0.0, 3.0);
        let there = to_the_meadow("way-back-reload", "", "");
        open(&mut app, &there);
        run_until(&mut app, spot, |app| {
            let mut places = app.world_mut().query::<&Place>();
            let mut places = places.iter(app.world());
            places.any(|p| p.address.to_string() == there)
        });
        let entrance = spot + Vec3::Z * -PortalDistances::default().opened;
        stand(&mut app, entrance + Vec3::Z * 0.1);
        app.update();
        app.insert_resource(NoneReady);
        app.world_mut().write_message(Travel::to(example("")));
        app.update();
        stand(&mut app, entrance + Vec3::Z * -0.1);
        app.update();
        assert_eq!(current(&app), there);
        app.update();
        let [(_, target, _)] = &added::<WayBack>(&mut app)[..] else {
            panic!("there's a way back");
        };
        assert_eq!(*target, example(""));
        assert_eq!(app.world().resource::<Status>().reloading, None);
    }

    #[test]
    fn an_opened_portal_stays_when_the_place_is_loaded_again() {
        let mut app = app();
        travel(&mut app, &example(""));
        open(&mut app, &example("meadow"));
        wait(&mut app, Vec3::new(0.0, 0.0, 3.0));
        let before = added::<Opened>(&mut app);
        app.world_mut().write_message(Travel::to(example("")));
        app.update();
        run_until(&mut app, Vec3::new(0.0, 0.0, 3.0), |app| {
            app.world().resource::<Status>().reloading.is_none()
        });
        app.update();
        let after = added::<Opened>(&mut app);
        assert_eq!(after.len(), 1);
        assert_ne!(after[0].0, before[0].0, "it's in the new version");
        assert_eq!(after[0].2, before[0].2);
    }

    #[test]
    fn a_portal_opened_to_the_same_place_leads_to_its_spawn() {
        let mut app = app();
        travel(&mut app, &example(""));
        let spot = Vec3::new(0.0, 0.0, 0.0);
        open(&mut app, &example(""));
        wait(&mut app, spot);
        let entrance = spot + Vec3::Z * -PortalDistances::default().opened;
        for step in [0.1, -0.1] {
            stand(&mut app, entrance + Vec3::Z * step);
            app.update();
        }
        assert_eq!(current(&app), example(""));
        let spawn = Vec3::new(0.0, 0.0, 3.5);
        assert!(feet(&mut app).distance(spawn) < 0.2, "{}", feet(&mut app));
    }

    #[test]
    fn a_place_that_refuses_seamless_visits_loads_only_once_a_player_walks_in() {
        let mut app = app();
        travel(&mut app, &example(""));
        let spot = Vec3::new(0.0, 0.0, 3.0);
        let there = to_the_meadow("no-seamless-visits", "seamless_visits = false", "");
        open(&mut app, &there);
        let address = Address::parse(&there).unwrap();
        run_until(&mut app, spot, |app| {
            app.world().resource::<Unseen>().contains(&address)
        });
        wait(&mut app, spot);
        let mut places = app.world_mut().query::<&Place>();
        assert!(places.iter(app.world()).all(|p| p.address != address));
        for z in [0.6, 0.4] {
            stand(&mut app, Vec3::Z * z);
            app.update();
        }
        run_until_loaded(&mut app);
        assert_eq!(current(&app), there);
        assert!(added::<WayBack>(&mut app).is_empty());

        // Its own Portals from one spot to another still show what's there.
        open(&mut app, "#portal");
        run_until(&mut app, Vec3::Z * 3.0, |app| {
            let mut state: SystemState<(Gates, Query<(&Portal, &Transform), With<Opened>>)> =
                SystemState::new(app.world_mut());
            let (gates, opened) = state.get(app.world()).unwrap();
            (opened.iter())
                .any(|(portal, at)| gates.gate(portal, at, at.translation, &address) == Gate::Open)
        });
    }

    #[test]
    fn a_failed_destination_is_tried_again_when_a_portal_opens_to_it() {
        let mut app = app();
        travel(&mut app, &example(""));
        let spot = Vec3::new(0.0, 0.0, 3.0);
        let address = Address::parse(&example("nowhere")).unwrap();
        let failed = |app: &mut App| app.world().resource::<Failed>().contains(&address);
        open(&mut app, &example("nowhere"));
        run_until(&mut app, spot, failed);
        open(&mut app, &example("nowhere"));
        stand(&mut app, spot);
        app.update();
        assert!(!failed(&mut app));
        run_until(&mut app, spot, failed);
    }

    /// A floor at 0, 10 m to each side, and walls as tall as a room from one corner to another.
    fn walled(walls: &[[Vec2; 2]]) -> World {
        let quad = |corners: [Vec3; 4]| motor::Solid {
            points: corners.to_vec(),
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            exact: false,
        };
        let floor = [(-10.0, -10.0), (-10.0, 10.0), (10.0, 10.0), (10.0, -10.0)];
        let walls = walls.iter().map(|[a, b]| {
            let corner = |at: &Vec2, y| Vec3::new(at.x, y, at.y);
            quad([
                corner(a, 0.0),
                corner(b, 0.0),
                corner(b, 3.0),
                corner(a, 3.0),
            ])
        });
        World::new(walls.chain([quad(floor.map(|(x, z)| Vec3::new(x, 0.0, z)))]))
    }

    #[test]
    fn the_nearest_doorway_that_no_wall_hides_is_used() {
        let doorways = [-3.0, -6.0, -9.0, -12.0].map(|z| Doorway {
            center: [0.0, 1.0, z],
            size: [1.5, 2.0],
            yaw: 0.0,
            label: [0.0; 2],
        });
        let eye = Vec3::Y * 1.6;
        let found = |walls: &[[Vec2; 2]], doorways: &[Doorway]| {
            doorway(&walled(walls), doorways, eye).map(|d| d.center[2])
        };
        assert_eq!(found(&[], &doorways), Some(-3.0));
        assert_eq!(found(&[], &doorways[3..]), None);
        // A wall from the left hides the nearest, and stops short of the line to the others.
        let wall = [Vec2::new(-10.0, -2.0), Vec2::new(10.0, -2.0)];
        assert_eq!(found(&[wall], &doorways[..1]), None);
        let mut aside = doorways[1].clone();
        aside.center[0] = 5.0;
        let short = [Vec2::new(-10.0, -2.0), Vec2::new(1.0, -2.0)];
        assert_eq!(found(&[short], &[doorways[0].clone(), aside]), Some(-6.0));
    }

    #[test]
    fn a_portal_by_a_wall_comes_nearer_or_turns_and_none_fits_in_a_closet() {
        let spot = |world: &World, others: &[(&Portal, &Transform)]| {
            super::spot(
                world,
                &Settings::default(),
                Vec3::ZERO,
                0.0,
                false,
                2.5,
                others,
            )
        };
        let wall = |z| walled(&[[Vec2::new(-10.0, z), Vec2::new(10.0, z)]]);
        let nearer = spot(&wall(-2.5), &[]).unwrap();
        assert!((nearer.translation.z + 2.0).abs() < 0.05, "{nearer:?}");
        let turned = spot(&wall(-0.5), &[]).unwrap();
        assert!(turned.translation.z > -0.5 && turned.translation.x.abs() > 1.0);
        let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(Vec2::from);
        let closet: Vec<_> = (0..4).map(|i| [corners[i], corners[(i + 1) % 4]]).collect();
        assert_eq!(spot(&walled(&closet), &[]), None);
    }
}
