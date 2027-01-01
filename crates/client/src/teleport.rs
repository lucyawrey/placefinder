use std::sync::Arc;

use bevy::camera::visibility::RenderLayers;
use bevy::ecs::system::SystemParam;
use bevy::math::Affine3A;
use bevy::prelude::*;
use motor::{Settings, State, Way, World};
use place::{Back, Lock};

use crate::places::{Current, Place, Status, Travel};
use crate::player::{Collision, Movement, Player, Solids, rules};
use crate::portals::{self, Gate, Gates, Portal};
use crate::ready::Ready;

/// How fast an arc leaves the hand, in meters per second, and falls, in meters per second squared.
/// Held level it lands about 3 meters away, and at most about 5. Placeholders.
const SPEED: f32 = 6.5;
const FALL: f32 = 9.8;
/// Seconds between an arc's points, and the most points it has.
const TICK: f32 = 0.04;
const POINTS: usize = 60;
/// How far past a Portal an arc goes on from, in meters, so it doesn't meet it again.
const PAST: f32 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goal {
    /// Where the feet land.
    Here(Vec3),
    /// Through a Portal, to where the feet land there, or as if stepping in.
    Through(Entity, Option<Vec3>),
}

/// An arc from a hand, and where it leads.
#[derive(Default)]
pub struct Aimed {
    here: Vec<Vec3>,
    /// In the Place through an open Portal, with that Place's root.
    beyond: Option<(Entity, Affine3A, Vec<Vec3>)>,
    pub goal: Option<Goal>,
    /// Where the mark for landing shows, in the current Place, or in the one with that root.
    spots: Vec<(Option<Entity>, Vec3)>,
}

impl Aimed {
    /// Where it ends in the current Place.
    pub fn end(&self) -> Vec3 {
        self.here.last().copied().unwrap_or_default()
    }
}

type Stands<'a> = (Entity, &'a Portal, &'a Transform);

/// The first thing between two points.
enum Met<'a> {
    Solid,
    Portal(Stands<'a>),
}

/// Whether part of a mark at `feet` is on each side of `portal`'s opening.
fn splits(portal: &Portal, at: &Transform, feet: Vec3) -> bool {
    let feet = at.compute_affine().inverse().transform_point3(feet);
    let reach = portal.half_size + SPOT_RADIUS;
    feet.z.abs() < SPOT_RADIUS && feet.truncate().abs().cmple(reach).all()
}

/// Whether the player passes `portal`'s opening from this side without anything happening.
fn is_open_air(portal: &Portal, at: &Transform, from: Vec3) -> bool {
    portal.back == Back::None && portals::side(at, from) < 0.0
}

fn meet<'a>(
    world: &World,
    portals: &[Stands<'a>],
    from: Vec3,
    to: Vec3,
) -> Option<(Vec3, Met<'a>)> {
    let past = world.blocked(from, to);
    let solid = (past > 0.0).then(|| (from.distance(to) - past, Met::Solid));
    let portals = portals
        .iter()
        .filter(|(_, portal, at)| portal.cuts(at, from, to) && !is_open_air(portal, at, from))
        .map(|&(entity, portal, at)| {
            let [near, far] = [from, to].map(|p| (at.rotation.inverse() * (p - at.translation)).z);
            let distance = from.distance(to) * near / (near - far);
            (distance, Met::Portal((entity, portal, at)))
        });
    let (distance, met) = solid
        .into_iter()
        .chain(portals)
        .min_by(|(a, _), (b, _)| a.total_cmp(b))?;
    Some((from + (to - from).normalize_or_zero() * distance, met))
}

/// Whether a teleport is allowed.
pub enum Verdict {
    Known(bool),
    /// Simulates a walk, which can take longer than a frame.
    Walk(Box<dyn FnOnce() -> bool + Send>),
}

/// What a walk in a Place needs.
struct Ground {
    world: Arc<World>,
    settings: Settings,
    portals: Vec<(Entity, Portal, Transform)>,
}

impl Ground {
    /// How someone is after walking to `to`, or into the Portal `into`, if they get there.
    fn walk(&self, from: State, to: Vec3, into: Option<Entity>) -> Option<State> {
        let middle = Vec3::Y * self.settings.height / 2.0;
        motor::walk_to(&self.world, &self.settings, from, to, |a, b| {
            let (a, b) = (a.feet + middle, b.feet + middle);
            let met =
                (self.portals.iter()).find(|(_, p, at)| p.cuts(at, a, b) && !is_open_air(p, at, a));
            match met {
                None => Way::Clear,
                Some((entity, ..)) if Some(*entity) == into => Way::There,
                Some(_) => Way::Blocked,
            }
        })
    }
}

/// Works out where teleporting leads.
#[derive(SystemParam)]
pub struct Aimer<'w, 's> {
    status: Res<'w, Status>,
    collision: Res<'w, Collision>,
    movement: Res<'w, Movement>,
    gates: Gates<'w, 's>,
    portals: Query<
        'w,
        's,
        (
            Entity,
            &'static Portal,
            &'static Transform,
            &'static ChildOf,
        ),
        Without<Player>,
    >,
    places: Query<'w, 's, (Entity, &'static Place, &'static Solids), With<Ready>>,
}

impl Aimer<'_, '_> {
    fn portals_of(&self, root: Entity) -> Vec<Stands<'_>> {
        self.portals
            .iter()
            .filter(|(.., parent)| parent.parent() == root)
            .map(|(entity, portal, at, _)| (entity, portal, at))
            .collect()
    }

    /// The Place that shows through `portal`, where someone may land, and the way there.
    fn beyond(
        &self,
        current: &Current,
        portal: &Portal,
        at: &Transform,
        feet: Vec3,
    ) -> Option<(Entity, &Place, &World, Affine3A)> {
        if self.gates.gate(portal, at, feet, &current.address) != Gate::Open {
            return None;
        }
        let address = current.address.resolve(&portal.target).ok()?;
        let key = address.without_fragment();
        let (root, place, solids) = self.places.iter().find(|(_, p, _)| p.address == key)?;
        if place.manifest.movement.lock == Lock::Strict {
            return None;
        }
        let exit = portal.exit(&place.manifest, address.fragment());
        Some((root, place, &solids.0, portals::through(at, &exit)))
    }

    /// The arc thrown from `hand`, for a player whose eyes are at `eye`.
    pub fn aim(&self, player: &Player, eye: Vec3, hand: &Transform) -> Aimed {
        let mut aimed = Aimed::default();
        let (Some(current), Collision::Built(world)) = (&self.status.current, &*self.collision)
        else {
            return aimed;
        };
        let mut world: &World = world;
        let mut settings = self.movement.0.clone();
        let mut portals = self.portals_of(current.root);
        // From the eyes first, so a hand through a wall doesn't aim from its other side.
        let (mut from, mut to) = (eye, hand.translation);
        let mut velocity = hand.forward() * SPEED;
        let mut through = None;
        for n in 0..POINTS {
            let points = match &mut aimed.beyond {
                Some((.., points)) => points,
                None => &mut aimed.here,
            };
            let Some((point, met)) = meet(world, &portals, from, to) else {
                points.push(to);
                from = to;
                to += velocity * TICK;
                velocity.y -= FALL * TICK;
                continue;
            };
            if n == 0 && matches!(met, Met::Solid) {
                break;
            }
            points.push(point);
            let Met::Portal((entity, portal, at)) = met else {
                let Some(feet) = motor::stand(world, &settings, point) else {
                    break;
                };
                // Each Place only shows on its own side of a Portal, so a mark across one is
                // drawn in both.
                if let (Some((entity, portal, at)), Some((root, way, _))) = (through, &aimed.beyond)
                {
                    aimed.goal = Some(Goal::Through(entity, Some(feet)));
                    aimed.spots.push((Some(*root), feet));
                    let here = way.inverse().transform_point3(feet);
                    if splits(portal, at, here) {
                        aimed.spots.push((None, here));
                    }
                } else {
                    aimed.goal = Some(Goal::Here(feet));
                    aimed.spots.push((None, feet));
                    let split = portals
                        .iter()
                        .filter(|(_, portal, at)| splits(portal, at, feet));
                    aimed.spots.extend(split.filter_map(|(_, portal, at)| {
                        let (root, _, _, way) = self.beyond(current, portal, at, player.feet())?;
                        Some((Some(root), way.transform_point3(feet)))
                    }));
                }
                break;
            };
            let enters = portal.back == Back::Portal || portals::side(at, from) > 0.0;
            if through.is_some() || !enters {
                break;
            }
            let Some((root, place, there, way)) = self.beyond(current, portal, at, player.feet())
            else {
                if self.gates.lets_through(portal, &current.address) {
                    aimed.goal = Some(Goal::Through(entity, None));
                }
                break;
            };
            through = Some((entity, portal, at));
            let on = (to - from).normalize_or_zero() * PAST;
            (from, to) = (way.transform_point3(point + on), way.transform_point3(to));
            velocity = way.transform_vector3(velocity);
            (world, settings) = (there, rules(&place.manifest.movement));
            portals = self.portals_of(root);
            // The way from the eyes to the hand isn't part of the arc.
            let start = if n == 0 { vec![] } else { vec![from] };
            aimed.beyond = Some((root, way, start));
        }
        aimed
    }

    /// Whether the Places' rules let the player teleport there: where movement is locked, only as
    /// far as they could walk and jump in a straight line.
    pub fn allows(&self, player: &Player, aimed: &Aimed) -> bool {
        match self.judge(player, aimed) {
            Verdict::Known(allowed) => allowed,
            Verdict::Walk(walk) => walk(),
        }
    }

    /// What `allows` says, or the walk that finds out.
    pub fn judge(&self, player: &Player, aimed: &Aimed) -> Verdict {
        let (Some(goal), Some(current), Collision::Built(world)) =
            (aimed.goal, &self.status.current, &*self.collision)
        else {
            return Verdict::Known(false);
        };
        let there = (aimed.beyond.as_ref())
            .and_then(|(root, way, _)| Some((self.places.get(*root).ok()?, *way)));
        let locked = current.manifest.movement.locked()
            || there.is_some_and(|((_, place, _), _)| place.manifest.movement.locked());
        if !locked {
            return Verdict::Known(true);
        }
        let from = State {
            standing: player.standing(),
            ..State::at(player.feet())
        };
        let ground = |world: &Arc<World>, settings, root| Ground {
            world: world.clone(),
            settings,
            portals: (self.portals_of(root).into_iter())
                .map(|(entity, portal, at)| (entity, portal.clone(), *at))
                .collect(),
        };
        let here = ground(world, self.movement.0.clone(), current.root);
        Verdict::Walk(match (goal, there) {
            (Goal::Here(feet), _) => Box::new(move || here.walk(from, feet, None).is_some()),
            (Goal::Through(portal, Some(feet)), Some(((root, place, solids), way))) => {
                let there = ground(&solids.0, rules(&place.manifest.movement), root);
                Box::new(move || {
                    let seen_at = way.inverse().transform_point3(feet);
                    let entered = here.walk(from, seen_at, Some(portal));
                    entered.is_some_and(|state| {
                        let from = State {
                            velocity: way.transform_vector3(state.velocity),
                            standing: state.standing,
                            ..State::at(way.transform_point3(state.feet))
                        };
                        there.walk(from, feet, None).is_some()
                    })
                })
            }
            (Goal::Through(portal, _), _) => {
                // Past the Portal, so the walk goes into it.
                let ahead = (aimed.end() - player.feet())
                    .with_y(0.0)
                    .normalize_or_zero();
                let goal = aimed.end() + ahead;
                Box::new(move || {
                    here.walk(from, goal, Some(portal)).is_some_and(|state| {
                        let to = goal - state.feet;
                        to.with_y(0.0).length() > ahead.length() / 2.0
                    })
                })
            }
        })
    }

    /// The travel through `portal` of a teleport that met it at `point`.
    pub fn enter(
        &self,
        player: &Player,
        portal: Entity,
        eye: Vec3,
        point: Vec3,
        landing: Option<Vec3>,
    ) -> Option<Travel> {
        let (_, portal, at, _) = self.portals.get(portal).ok()?;
        Some(portals::teleport(
            portal,
            at,
            [eye, point],
            player.yaw(),
            landing,
        ))
    }
}

/// What shows where a teleport leads. It's drawn anew each frame.
#[derive(Component)]
pub struct Drawn;

#[derive(Resource)]
struct Looks {
    line: Handle<Mesh>,
    spot: Handle<Mesh>,
    goes: Handle<StandardMaterial>,
    /// Somewhere a teleport can't go.
    stays: Handle<StandardMaterial>,
}

/// Meters.
const LINE_WIDTH: f32 = 0.008;
const SPOT_RADIUS: f32 = 0.25;
const SPOT_HEIGHT: f32 = 0.01;
const GOES: Color = Color::srgb(0.5, 0.7, 1.0);
const STAYS: Color = Color::srgb(0.9, 0.35, 0.3);

pub fn make_looks(
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut commands: Commands,
) {
    let mut plain = |color| {
        materials.add(StandardMaterial {
            base_color: color,
            unlit: true,
            ..default()
        })
    };
    commands.insert_resource(Looks {
        line: meshes.add(Cuboid::new(LINE_WIDTH, LINE_WIDTH, 1.0)),
        spot: meshes.add(Cylinder::new(SPOT_RADIUS, SPOT_HEIGHT)),
        goes: plain(GOES),
        stays: plain(STAYS),
    });
}

#[derive(SystemParam)]
pub struct Painter<'w, 's> {
    looks: Res<'w, Looks>,
    drawn: Query<'w, 's, Entity, With<Drawn>>,
    places: Query<'w, 's, &'static Place>,
    commands: Commands<'w, 's>,
}

impl Painter<'_, '_> {
    pub fn clear(&mut self) {
        for entity in &self.drawn {
            self.commands.entity(entity).despawn();
        }
    }

    pub fn draw(&mut self, aimed: &Aimed, allowed: bool) {
        let material = match allowed {
            true => self.looks.goes.clone(),
            false => self.looks.stays.clone(),
        };
        let mut add = |mesh: &Handle<Mesh>, at: Transform, layer: usize| {
            self.commands.spawn((
                Drawn,
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material.clone()),
                at,
                RenderLayers::layer(layer),
            ));
        };
        let beyond = (aimed.beyond.as_ref())
            .and_then(|(root, _, points)| Some((points, self.places.get(*root).ok()?.layer)));
        for (points, layer) in [(&aimed.here, 0)].into_iter().chain(beyond) {
            for pair in points.windows(2) {
                let long = pair[0].distance(pair[1]);
                if long > 0.0 {
                    let at = Transform::from_translation(pair[0].midpoint(pair[1]))
                        .looking_at(pair[1], Vec3::Y)
                        .with_scale(Vec3::new(1.0, 1.0, long));
                    add(&self.looks.line, at, layer);
                }
            }
        }
        for (root, feet) in aimed.spots.iter().filter(|_| allowed) {
            let layer = match root {
                Some(root) => self.places.get(*root).map(|place| place.layer),
                None => Ok(0),
            };
            if let Ok(layer) = layer {
                add(&self.looks.spot, Transform::from_translation(*feet), layer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::places::tests::{
        add_walking, app_with, count, current, example, player, put, run_until, run_until_loaded,
        ticks, to_the_meadow, travel,
    };
    use crate::player::Mode;

    /// An app in a Place whose Portal, 3 m ahead of the player, has `portal` besides and leads to
    /// the Meadow, which has loaded if it ever shows through.
    fn at_a_portal(name: &str, place: &str, portal: &str) -> App {
        let mut app = app_with(add_walking);
        let places = if portal.contains("seamless = false") {
            1
        } else {
            2
        };
        let portal = format!(", load_distance = Unlimited{portal}");
        travel(&mut app, &to_the_meadow(name, place, &portal));
        run_until(&mut app, Vec3::ZERO, |app| count::<Solids>(app) == places);
        app
    }

    /// Where an arc leads for a player at `feet` with a level hand turned by `yaw`, whether they
    /// may go, and the travel it takes.
    fn throw(app: &mut App, feet: Vec3, yaw: f32) -> (Option<Goal>, bool, Option<Travel>) {
        ticks(app, 1);
        put(app, feet, Mode::Walking);
        ticks(app, 2);
        let aim = move |aimer: Aimer, player: Single<&Player>| {
            let eye = player.feet() + Vec3::Y * 1.6;
            let turn = Quat::from_rotation_y(yaw);
            let hand = Transform::from_translation(eye + turn * Vec3::new(0.2, -0.3, -0.3))
                .with_rotation(turn * Quat::from_rotation_x(0.2));
            let aimed = aimer.aim(&player, eye, &hand);
            let travel = match aimed.goal {
                Some(Goal::Through(portal, landing)) => {
                    aimer.enter(&player, portal, eye, aimed.end(), landing)
                }
                _ => None,
            };
            (aimed.goal, aimer.allows(&player, &aimed), travel)
        };
        app.world_mut().run_system_once(aim).unwrap()
    }

    const BACKWARD: f32 = std::f32::consts::PI;

    #[test]
    fn a_teleport_lands_on_the_ground_a_few_meters_away() {
        let mut app = at_a_portal("teleport-ground", "", "");
        let (goal, allowed, _) = throw(&mut app, Vec3::ZERO, BACKWARD);
        let Some(Goal::Here(feet)) = goal else {
            panic!("{goal:?}");
        };
        assert!(allowed && feet.y.abs() < 0.05, "{feet}");
        assert!((3.0..5.5).contains(&feet.z), "{feet}");
    }

    #[test]
    fn a_teleport_goes_through_an_open_portal_onto_the_ground_beyond() {
        for (name, place) in [
            ("teleport-through", ""),
            ("teleport-locked", "movement = (lock = Locked)"),
        ] {
            let mut app = at_a_portal(name, place, "");
            let (goal, allowed, travel) = throw(&mut app, Vec3::ZERO, 0.0);
            let Some(Goal::Through(_, Some(landing))) = goal else {
                panic!("{goal:?}");
            };
            assert!(allowed);
            app.world_mut().write_message(travel.unwrap());
            run_until_loaded(&mut app);
            let (_, feet) = player(&mut app);
            assert_eq!(current(&app), example("meadow"));
            assert!(feet.distance(landing) < 0.05, "{feet} {landing}");
        }
    }

    #[test]
    fn a_places_own_frame_stops_a_teleport_that_its_opening_lets_through() {
        let mut app = at_a_portal("teleport-frame", "", ", frame = true");
        ticks(&mut app, 2);
        let goes_through = |app: &mut App, x| {
            let (goal, ..) = throw(app, Vec3::new(x, 0.0, 0.0), 0.0);
            matches!(goal, Some(Goal::Through(..)))
        };
        assert!(goes_through(&mut app, 0.0));
        let mut portals = app.world_mut().query::<(&Portal, &ChildOf)>();
        let half = portals.iter(app.world()).next().unwrap().0.half_size.x;
        // The hand is 0.2 m to the right.
        let post = half + crate::frames::WIDTH / 2.0;
        assert!(!goes_through(&mut app, post - 0.2));
        let Collision::Built(world) = app.world().resource::<Collision>() else {
            panic!("no collision world");
        };
        let from = Vec3::new(post, 1.0, 0.0);
        assert!(world.blocked(from, from + Vec3::Z * -4.0) > 0.0);
    }

    #[test]
    fn an_arc_from_a_hand_through_a_portal_starts_at_the_hand() {
        let mut app = at_a_portal("teleport-hand-through", "", "");
        ticks(&mut app, 1);
        put(&mut app, Vec3::new(0.0, 0.0, -2.8), Mode::Walking);
        ticks(&mut app, 2);
        let aim = |aimer: Aimer, player: Single<&Player>| {
            let eye = player.feet() + Vec3::Y * 1.6;
            let hand = Transform::from_translation(eye + Vec3::new(0.2, -0.3, -0.5));
            let (_, way, points) = aimer.aim(&player, eye, &hand).beyond.unwrap();
            points[0].distance(way.transform_point3(hand.translation))
        };
        assert!(app.world_mut().run_system_once(aim).unwrap() < 0.01);
    }

    #[test]
    fn a_mark_across_a_portal_shows_in_both_places() {
        let mut app = at_a_portal("teleport-mark", "", "");
        // From far enough back to land in front of it, then ever closer, to land beyond it.
        let mut seen = [false; 2];
        for step in 0..40 {
            let feet = Vec3::new(0.0, 0.0, 2.0 - step as f32 * 0.05);
            ticks(&mut app, 1);
            put(&mut app, feet, Mode::Walking);
            ticks(&mut app, 2);
            let aim = |aimer: Aimer, player: Single<&Player>| {
                let hand = Transform::from_translation(player.feet() + Vec3::new(0.2, 1.3, -0.3))
                    .with_rotation(Quat::from_rotation_x(0.2));
                let aimed = aimer.aim(&player, player.feet() + Vec3::Y * 1.6, &hand);
                (aimed.goal, aimed.spots)
            };
            let (goal, spots) = app.world_mut().run_system_once(aim).unwrap();
            let here = spots.iter().find(|(root, _)| root.is_none());
            let across = here.is_some_and(|(_, at)| (at.z + 3.0).abs() < SPOT_RADIUS);
            assert_eq!(
                spots.len(),
                if across { 2 } else { 1 },
                "{goal:?} {spots:?}"
            );
            if across {
                seen[matches!(goal, Some(Goal::Through(..))) as usize] = true;
            }
        }
        assert_eq!(seen, [true; 2]);
    }

    #[test]
    fn a_teleport_steps_into_a_portal_that_never_opens_and_stops_at_a_solid_back() {
        let mut app = at_a_portal("teleport-never-opens", "", ", seamless = false");
        let (goal, allowed, _) = throw(&mut app, Vec3::ZERO, 0.0);
        assert!(
            allowed && matches!(goal, Some(Goal::Through(_, None))),
            "{goal:?}"
        );
        let mut app = at_a_portal("teleport-solid", "", ", back = Solid");
        let behind = Vec3::new(0.0, 0.0, -5.0);
        let (goal, allowed, _) = throw(&mut app, behind, BACKWARD);
        assert!(!allowed && goal.is_none(), "{goal:?}");
    }

    #[test]
    fn a_locked_place_lets_a_teleport_go_only_where_walking_does() {
        let rules = "movement = (lock = Locked)";
        let mut app = at_a_portal("teleport-around", rules, ", back = None");
        // Out of the back of a Portal's frame.
        assert!(throw(&mut app, Vec3::new(0.0, 0.0, -5.0), BACKWARD).1);
        ticks(&mut app, 1);
        // Too slow to get there in the time a walk is given.
        app.world_mut().resource_mut::<Movement>().0.speed = 0.1;
        assert!(!throw(&mut app, Vec3::ZERO, BACKWARD).1);
    }
}
