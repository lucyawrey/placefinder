use std::sync::Arc;

use bevy::ecs::system::SystemParam;
use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::mesh::PrimitiveTopology;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use bevy::window::{CursorGrabMode, CursorOptions};
use bevy::world_serialization::WorldInstanceReady;
use bevy_mod_xr::session::{XrState, session_running};
use motor::{Input, Settings, State};
use place::{Manifest, manifest};

use crate::frames::{FrameMesh, Unframed, add_frames};
use crate::history::History;
use crate::keybinds::{Action, Keybinds, Pressed};
use crate::labels::TextQuad;
use crate::last_place::LastPlace;
use crate::loading::{Loading, loading};
use crate::places::{Arrived, Place, Status, Traveling};
use crate::portals::{self, LastEye, PortalBack, PortalPanel, Pose};
use crate::settings::LookSpeed;
use crate::sky;
use crate::toasts::Toast;
use crate::views::Viewer;

/// A first-person player that walks on and bumps into the current Place's meshes.
pub struct PlayerPlugin;

impl Plugin for PlayerPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Toast>()
            .init_resource::<Movement>()
            .init_resource::<Collision>()
            .init_resource::<Keybinds>()
            .init_resource::<LookSpeed>()
            .add_systems(Startup, spawn)
            .add_systems(Update, show.in_set(Placing).before(Traveling))
            .add_systems(
                Update,
                // Same frame as arrival, before the scene spawns and marks itself ready.
                (
                    place_on_arrival.in_set(Arriving),
                    (build_world, finish_world, add_frames).chain(),
                    (look.run_if(not(loading)), read_input).run_if(not(session_running)),
                    show.in_set(Showing),
                )
                    .chain()
                    .after(Traveling),
            )
            .add_systems(FixedUpdate, walk.in_set(Walking))
            .add_observer(scene_ready);
    }
}

/// The player's `Transform` is at their feet.
#[derive(Component)]
pub struct Player {
    yaw: f32,
    pitch: f32,
    state: State,
    /// Where the feet were before the last tick, for drawing between ticks.
    previous: Vec3,
    input: Input,
    reach: f32,
    mode: Mode,
    /// Whether noclip was turned on while flying.
    flew: bool,
    /// The usual arrival point, for a player put back where they left from until it's known
    /// whether there's still room for them there.
    otherwise: Option<Pose>,
}

/// How the player moves.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    Walking,
    /// Where they look, free of gravity.
    Flying,
    /// Flying through everything.
    Noclip,
}

impl Player {
    /// Radians about the vertical axis; at 0 the player faces -Z.
    pub fn yaw(&self) -> f32 {
        self.yaw
    }

    pub fn feet(&self) -> Vec3 {
        self.state.feet
    }

    pub fn velocity(&self) -> Vec3 {
        self.state.velocity
    }

    /// How far moving and falling can have taken the feet since this was last asked, in meters,
    /// leaving out respawns and the height gained or lost on slopes and steps.
    pub fn take_reach(&mut self) -> f32 {
        std::mem::take(&mut self.reach)
    }

    /// Whether the player's own keys are moving them.
    pub fn moving(&self) -> bool {
        self.input.wish != Vec3::ZERO || self.input.jump
    }

    /// Where the eyes look.
    pub fn facing(&self) -> Vec3 {
        self.gaze() * Vec3::NEG_Z
    }

    fn gaze(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Starts flying, or stops, which drops the player from rest.
    pub fn fly(&mut self, on: bool) {
        match (self.mode, on) {
            (Mode::Walking, true) => self.mode = Mode::Flying,
            (Mode::Flying | Mode::Noclip, false) => {
                self.mode = Mode::Walking;
                self.state.velocity = Vec3::ZERO;
            }
            _ => {}
        }
    }

    /// Turns the player at once, with no slide drawn from the last tick.
    pub fn face(&mut self, transform: &mut Transform, yaw: f32) {
        self.previous = self.state.feet;
        self.yaw = yaw;
        transform.rotation = Quat::from_rotation_y(yaw);
    }

    /// Turns the player to the left by `angle`.
    pub fn turn(&mut self, transform: &mut Transform, angle: f32) {
        self.yaw += angle;
        transform.rotation = Quat::from_rotation_y(self.yaw);
    }

    /// Turns the player and their eyes toward `at`.
    pub fn look_at(&mut self, transform: &mut Transform, eye: &mut Transform, at: Vec3) {
        let to = at - self.state.feet - Vec3::Y * EYE;
        let across = to.xz().length();
        if across > 0.0 {
            self.face(transform, (-to.x).atan2(-to.z));
        }
        self.pitch = to.y.atan2(across).clamp(-STEEPEST, STEEPEST);
        eye.rotation = Quat::from_rotation_x(self.pitch);
    }

    /// Turns noclip on, or off to go back to walking or flying, whichever it was turned on from.
    pub fn noclip(&mut self, on: bool) {
        match (self.mode, on) {
            (Mode::Walking | Mode::Flying, true) => {
                self.flew = self.mode == Mode::Flying;
                self.mode = Mode::Noclip;
            }
            (Mode::Noclip, false) if self.flew => self.mode = Mode::Flying,
            (Mode::Noclip, false) => self.fly(false),
            _ => {}
        }
    }

    pub fn standing(&self) -> bool {
        self.state.standing
    }

    /// Puts the feet at `feet`, at rest.
    pub fn put(&mut self, transform: &mut Transform, feet: Vec3) {
        transform.translation = feet;
        self.state = State {
            feet,
            ..State::at(self.state.spawn)
        };
        self.previous = feet;
        self.reach = 0.0;
    }

    /// Puts the feet at `pose`; falling respawns at `spawn`.
    pub fn arrive(&mut self, transform: &mut Transform, pose: &Pose, spawn: Vec3) {
        transform.translation = pose.feet;
        transform.rotation = Quat::from_rotation_y(pose.yaw);
        self.yaw = pose.yaw;
        self.state = State {
            feet: pose.feet,
            velocity: pose.velocity,
            ..State::at(spawn)
        };
        self.previous = pose.feet;
    }

    /// Jumps in the next tick, if walking.
    pub fn jump(&mut self) {
        self.input.jump |= self.mode == Mode::Walking;
    }

    /// The direction for the next tick, at most 1 long.
    pub fn wish(&mut self, wish: Vec3) {
        self.input.wish = wish;
    }

    /// Moves the feet across the ground by `by`, colliding as walking does, and returns how far
    /// they went.
    pub fn shift(&mut self, world: &motor::World, settings: &Settings, by: Vec3) -> Vec3 {
        let hovering = self.mode == Mode::Flying && self.input.wish == Vec3::ZERO;
        if hovering || self.mode == Mode::Noclip {
            return Vec3::ZERO;
        }
        self.follow(world, settings, by)
    }

    /// Moves the feet as `shift` does, also while hovering, and through everything in noclip.
    pub fn follow(&mut self, world: &motor::World, settings: &Settings, by: Vec3) -> Vec3 {
        if self.mode == Mode::Noclip {
            self.state.feet += by;
            return by;
        }
        let from = self.state.feet;
        self.state = motor::shift(world, settings, self.state, by);
        self.state.feet - from
    }
}

/// Where `place_on_arrival` runs: the player is on the arrival point after it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Arriving;

/// Where `walk` runs, in `FixedUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Walking;

/// Puts the player where they're drawn this frame, before anything travels, so walking through a
/// Portal arrives in the same frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Placing;

/// Where `show` runs again, for a player who arrived this frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Showing;

#[derive(Resource, Default)]
pub struct Movement(pub Settings);

/// The current Place's collision world, `None` until its scene has spawned.
#[derive(Resource, Default)]
pub enum Collision {
    #[default]
    None,
    Built(Arc<motor::World>),
}

/// On a Place's root: its scene has spawned, and its world transforms are ready next frame.
#[derive(Component)]
struct SceneSpawned;

/// On a Place's root: its collision world, kept while it's loaded.
#[derive(Component)]
pub struct Solids(pub Arc<motor::World>);

#[derive(Component)]
pub struct Eye;

/// The camera's height above the feet.
pub const EYE: f32 = 1.6;
const SENSITIVITY: f32 = 0.002;
/// The farthest the eyes look up or down, in radians.
const STEEPEST: f32 = 1.5;
/// How many times faster than walking the player flies.
const FLIGHT: f32 = 2.0;
/// Meters per second, as fast as a Place can have players walk: a longer tick could carry them past
/// a shut Portal with a solid back.
const FASTEST_FLIGHT: f32 = 15.0;

fn spawn(mut commands: Commands) {
    commands
        .spawn((
            Player {
                yaw: 0.0,
                pitch: 0.0,
                state: State::at(Vec3::ZERO),
                previous: Vec3::ZERO,
                input: Input::default(),
                reach: 0.0,
                mode: Mode::default(),
                flew: false,
                otherwise: None,
            },
            Transform::default(),
            Visibility::default(),
        ))
        .with_child((
            Eye,
            Viewer,
            sky::camera(default()),
            Projection::custom(PerspectiveProjection::default()),
            Transform::from_xyz(0.0, EYE, 0.0),
        ));
}

/// Arrives through the Portal the address's fragment names, else at the spawn. Only turns the
/// player about the vertical axis and keeps their pitch, as VR must. A UI-only Place has no
/// spawn, and the player waits without a collision world.
fn place_on_arrival(
    mut arrived: MessageReader<Arrived>,
    status: Res<Status>,
    mut player: Single<(&mut Transform, &mut Player)>,
    mut collision: ResMut<Collision>,
    solids: Query<&Solids>,
    mut movement: ResMut<Movement>,
    history: Option<Res<History>>,
    last: Option<ResMut<LastPlace>>,
    headset: Option<Res<XrState>>,
) {
    let Some(arrived) = arrived.read().last() else {
        return;
    };
    *collision = Collision::None;
    movement.0 = rules(&arrived.manifest.movement);
    let (transform, player) = &mut *player;
    // Without the mouse captured or a headset, no control could stop it.
    let locked = arrived.manifest.movement.locked();
    let steers = arrived.manifest.capture_mouse || session_running(headset);
    let flies_on = arrived.crossing.is_some() && steers && !locked;
    let lands = player.mode != Mode::Walking && !flies_on;
    if lands {
        player.fly(false);
    }
    let started = last
        .zip(status.current.as_ref())
        .and_then(|(mut last, current)| last.arrive(&current.address));
    if arrived.manifest.spawn.is_none() {
        return;
    }
    // Back where the player stood when they left.
    let left = history
        .filter(|_| arrived.entry.is_some())
        .and_then(|h| h.get(arrived.entry?)?.left);
    let left = left.or(started);
    let fragment = status.current.as_ref().and_then(|c| c.address.fragment());
    let arrival =
        |name, crossing| portals::arrival(&arrived.manifest, name, crossing, movement.0.radius);
    let mut pose = arrival(fragment, arrived.crossing);
    // A jump begun under another Place's rules rises no higher than one begun here.
    pose.velocity.y = pose.velocity.y.min(movement.0.jump_speed());
    // Someone who flew, or fell from flying, could otherwise come out past a ceiling or floor.
    let out = arrived.crossing.and_then(|c| Some((c.out?, c.half_size)));
    let foot = out.map_or_else(
        || arrival(fragment, None).feet.y,
        |(out, half_size)| out.translation.y - half_size.y,
    );
    player.otherwise = left.map(|_| arrival(fragment, None));
    if let Some(left) = left {
        pose = left;
    } else if lands {
        pose.feet.y = foot;
        pose.velocity = Vec3::ZERO;
    } else if locked {
        pose.feet.y = pose.feet.y.clamp(foot, foot + movement.0.jump_height);
        pose.velocity.y = pose.velocity.y.min(0.0);
    }
    let landing = arrived.crossing.and_then(|c| c.landing);
    if let Some(landing) = landing {
        pose.feet = landing;
    }
    // Drawn partway through a tick, which a crossing carries on with.
    let turn = Quat::from_rotation_y(pose.yaw - player.yaw);
    let tick = [player.previous, player.state.feet].map(|at| turn * (at - transform.translation));
    player.arrive(transform, &pose, arrival(None, None).feet);
    if let Ok(Solids(world)) = solids.get(arrived.root) {
        if arrived.crossing.is_some() && !lands && landing.is_none() {
            player.previous += tick[0];
            player.state.feet += tick[1];
        }
        land(transform, player, world, &movement.0);
        *collision = Collision::Built(world.clone());
    }
}

/// For keeping the player where they are while the current Place is loaded again.
#[derive(SystemParam)]
pub struct Staying<'w, 's> {
    player: Option<Single<'w, 's, (&'static mut Transform, &'static mut Player)>>,
    solids: Query<'w, 's, &'static Solids>,
    collision: Option<ResMut<'w, Collision>>,
    movement: Option<ResMut<'w, Movement>>,
    last_eye: Option<ResMut<'w, LastEye>>,
    headset: Option<Res<'w, XrState>>,
}

impl Staying<'_, '_> {
    /// Puts the version of the Place at `new` around the player, in place of the one at `old`. They
    /// move a little if that left no room for them. Returns whether there's room near enough, and
    /// does nothing if not.
    pub fn stay(&mut self, old: Entity, new: Entity, was: &Manifest, now: &Manifest) -> bool {
        let (Some(player), Some(collision), Some(movement)) =
            (&mut self.player, &mut self.collision, &mut self.movement)
        else {
            return true;
        };
        let (Ok(Solids(world)), before) = (self.solids.get(new), self.solids.get(old)) else {
            return true;
        };
        let (transform, player) = &mut **player;
        let settings = rules(&now.movement);
        let headset = session_running(self.headset.take());
        let locks = now.movement.locked() && !was.movement.locked();
        // No control could stop it then.
        let lets_go = was.capture_mouse && !now.capture_mouse && !headset;
        let lands = player.mode != Mode::Walking && (locks || lets_go);
        if player.mode != Mode::Noclip || lands {
            let before = before.ok().filter(|_| player.mode != Mode::Noclip);
            let before = before.map(|solids| &*solids.0);
            let feet = player.state.feet;
            let Some(room) = motor::make_room(world, before, &settings, feet) else {
                return false;
            };
            if room != feet {
                player.state.feet = room;
                player.previous += room - feet;
                transform.translation += room - feet;
                if let Some(last_eye) = &mut self.last_eye {
                    last_eye.0 = None;
                }
            }
        }
        if lands {
            player.fly(false);
        }
        player.state.spawn = portals::arrival(now, None, None, settings.radius).feet;
        movement.0 = settings;
        **collision = Collision::Built(world.clone());
        true
    }
}

/// The usual settings, with a Place's own values in place of them.
pub fn rules(own: &manifest::Movement) -> Settings {
    let usual = Settings::default();
    let or = |own: Option<f64>, usual| own.map_or(usual, |v| v as f32);
    Settings {
        speed: or(own.speed, usual.speed),
        gravity: or(own.gravity, usual.gravity),
        jump_height: or(own.jump_height, usual.jump_height),
        ..usual
    }
}

/// Puts the feet on the ground beneath them, unless they're flying. A player put back where they
/// left from goes to the usual arrival point if there's no room for them there now.
fn land(transform: &mut Transform, player: &mut Player, world: &motor::World, settings: &Settings) {
    if let Some(usual) = player.otherwise.take()
        && !motor::fits(world, settings, player.state.feet)
    {
        player.arrive(transform, &usual, player.state.spawn);
    }
    if player.mode != Mode::Walking {
        return;
    }
    let lifted = motor::lift(world, player.state.feet);
    player.previous += lifted - player.state.feet;
    player.state.feet = lifted;
}

/// How a mesh that one of its Place's `parts` names collides.
#[derive(Component)]
struct Solidity(manifest::Collision);

/// The meshes in `scene` that `parts` name, each with its part. Warns of parts that name none.
fn named_parts<'a>(
    parts: &'a [manifest::Part],
    scene: Entity,
    meshes: impl Iterator<Item = Entity>,
    parents: &Query<&ChildOf>,
    names: &Query<&Name>,
) -> Vec<(Entity, &'a manifest::Part)> {
    if parts.is_empty() {
        return Vec::new();
    }
    let mut named = vec![false; parts.len()];
    let mut found = Vec::new();
    for mesh in meshes {
        // Above the objects is an entity for the whole glTF scene, with a name of its own.
        let objects: Vec<&str> = parents
            .iter_ancestors(mesh)
            .take_while(|&e| parents.get(e).is_ok_and(|p| p.parent() != scene))
            .filter_map(|e| names.get(e).ok().map(Name::as_str))
            .collect();
        let mut first = None;
        for (part, named) in parts.iter().zip(&mut named) {
            if objects.iter().any(|name| part.names(name)) {
                *named = true;
                first = first.or(Some(part));
            }
        }
        found.extend(first.map(|part| (mesh, part)));
    }
    for (part, _) in parts.iter().zip(named).filter(|(_, named)| !named) {
        warn!(
            "no mesh's object is named {:?}, as one of the Place's parts is",
            part.name
        );
    }
    found
}

/// Applies the Place's `parts` to a scene that spawned, and lights one that brings no lights of
/// its own with a sun, which leaves with the Place.
fn scene_ready(
    ready: On<WorldInstanceReady>,
    places: Query<&Place>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    meshes: Query<(), With<Mesh3d>>,
    names: Query<&Name>,
    lights: Query<(), Or<(With<DirectionalLight>, With<PointLight>, With<SpotLight>)>>,
    mut commands: Commands,
) {
    let Some(root) = parents.get(ready.entity).ok().map(|p| p.parent()) else {
        return;
    };
    let Ok(place) = places.get(root) else {
        return;
    };
    commands.entity(root).insert(SceneSpawned);
    let meshes = children
        .iter_descendants(ready.entity)
        .filter(|&e| meshes.contains(e));
    for (mesh, part) in named_parts(
        &place.manifest.parts,
        ready.entity,
        meshes,
        &parents,
        &names,
    ) {
        commands.entity(mesh).insert(Solidity(part.solid));
        if !part.visible {
            commands.entity(mesh).insert(Visibility::Hidden);
        }
    }
    if !children
        .iter_descendants(ready.entity)
        .any(|e| lights.contains(e))
    {
        commands.entity(root).with_child((
            DirectionalLight::default(),
            Transform::from_xyz(2.0, 6.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
        ));
    }
}

/// A Place's collision world while it's built in the background, since a detailed one takes
/// longer than a frame.
#[derive(Component)]
struct Building(Task<motor::World>);

/// Starts building the collision world of each Place whose scene spawned last frame.
fn build_world(
    spawned: Query<Entity, With<SceneSpawned>>,
    meshes: Res<Assets<Mesh>>,
    solids: Query<
        (Entity, &Mesh3d, &GlobalTransform, Option<&Solidity>),
        (
            Without<PortalPanel>,
            Without<PortalBack>,
            Without<FrameMesh>,
            Without<TextQuad>,
        ),
    >,
    parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    for root in &spawned {
        let mut parts = Vec::new();
        for (entity, handle, global, solidity) in &solids {
            let solidity = solidity.map_or_else(default, |s| s.0);
            if solidity == manifest::Collision::None {
                continue;
            }
            if !parents.iter_ancestors(entity).any(|a| a == root) {
                continue;
            }
            if let Some(mesh) = meshes.get(handle) {
                parts.extend(
                    triangles(mesh, global).map(|(points, triangles)| motor::Solid {
                        points,
                        triangles,
                        exact: solidity == manifest::Collision::Exact,
                    }),
                );
            }
        }
        let task = AsyncComputeTaskPool::get().spawn(async move { motor::World::new(parts) });
        commands
            .entity(root)
            .remove::<SceneSpawned>()
            .insert(Building(task));
    }
}

/// Keeps each collision world once it's built, and walks on it at once if it's the current
/// Place's.
fn finish_world(
    mut collision: ResMut<Collision>,
    player: Single<(&mut Transform, &mut Player)>,
    settings: Res<Movement>,
    status: Res<Status>,
    mut building: Query<(Entity, &mut Building)>,
    mut commands: Commands,
) {
    let (mut transform, mut player) = player.into_inner();
    for (root, mut task) in &mut building {
        let Some(world) = block_on(poll_once(&mut task.0)) else {
            continue;
        };
        let world = Arc::new(world);
        if status.current.as_ref().is_some_and(|c| c.root == root) {
            land(&mut transform, &mut player, &world, &settings.0);
            *collision = Collision::Built(world.clone());
        }
        commands.entity(root).remove::<Building>().insert((
            Solids(world.clone()),
            Unframed {
                world,
                framed: Vec::new(),
            },
        ));
    }
}

/// A mesh's points, in world space, and triangles, for the collision world being built.
fn triangles(mesh: &Mesh, global: &GlobalTransform) -> Option<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let strip = match mesh.primitive_topology() {
        PrimitiveTopology::TriangleList => false,
        PrimitiveTopology::TriangleStrip => true,
        _ => return None,
    };
    let Some(positions) = mesh
        .try_attribute_option(Mesh::ATTRIBUTE_POSITION)
        .ok()
        .flatten()
        .and_then(|p| p.as_float3())
    else {
        warn!("no collision for a mesh without 32-bit float positions");
        return None;
    };
    let affine = global.affine();
    let points = positions
        .iter()
        .map(|&p| affine.transform_point3(p.into()))
        .collect();
    let indices: Vec<u32> = match mesh.indices() {
        Some(indices) => indices.iter().map(|i| i as u32).collect(),
        None => (0..positions.len() as u32).collect(),
    };
    let mirrored = affine.matrix3.determinant() < 0.0;
    let mut triangles: Vec<[u32; 3]> = match strip {
        false => indices.as_chunks::<3>().0.to_vec(),
        // Every other triangle runs the other way around. Ones that repeat a point only join up
        // separate strips.
        true => (indices.array_windows::<3>().enumerate())
            .map(|(i, &[a, b, c])| if i % 2 == 0 { [a, b, c] } else { [a, c, b] })
            .filter(|[a, b, c]| a != b && b != c && a != c)
            .collect(),
    };
    if mirrored {
        triangles.iter_mut().for_each(|t| t.swap(1, 2));
    }
    Some((points, triangles))
}

fn look(
    motion: Res<AccumulatedMouseMotion>,
    speed: Res<LookSpeed>,
    cursor: Single<&CursorOptions>,
    mut player: Single<(&mut Transform, &mut Player, &Children)>,
    mut cameras: Query<&mut Transform, (With<Camera3d>, Without<Player>)>,
) {
    if cursor.grab_mode == CursorGrabMode::None {
        return;
    }
    let (transform, state, children) = &mut *player;
    let turn = motion.delta * SENSITIVITY * speed.0;
    state.turn(transform, -turn.x);
    state.pitch = (state.pitch - turn.y).clamp(-STEEPEST, STEEPEST);
    for child in children.iter() {
        if let Ok(mut camera) = cameras.get_mut(child) {
            camera.rotation = Quat::from_rotation_x(state.pitch);
        }
    }
}

/// Reads input each frame for the next tick: the direction from the keys and facing now, a jump
/// press kept until a tick uses it, and whether the player flies.
fn read_input(
    loading: Res<Loading>,
    pressed: Pressed,
    cursor: Single<&CursorOptions>,
    status: Res<Status>,
    mut player: Single<&mut Player>,
    mut toasts: MessageWriter<Toast>,
) {
    let mut wish = Vec3::ZERO;
    let mut rise = 0.0;
    if cursor.grab_mode != CursorGrabMode::None && !loading.0 {
        for (action, dir) in [
            (Action::WalkForward, -Vec3::Z),
            (Action::WalkBack, Vec3::Z),
            (Action::WalkLeft, -Vec3::X),
            (Action::WalkRight, Vec3::X),
        ] {
            if pressed.held(action) {
                wish += dir;
            }
        }
        let locked = status
            .current
            .as_ref()
            .is_some_and(|c| c.manifest.movement.locked());
        if locked && (pressed.just(Action::Fly) || pressed.just(Action::Noclip)) {
            toasts.write(Toast::MovementLocked);
        }
        if pressed.just(Action::Fly) {
            let on = player.mode == Mode::Walking && !locked;
            player.fly(on);
        }
        if pressed.just(Action::Noclip) {
            let on = player.mode != Mode::Noclip && !locked;
            player.noclip(on);
        }
        if pressed.just(Action::Jump) {
            player.jump();
        }
        if player.mode != Mode::Walking {
            rise =
                f32::from(pressed.held(Action::FlyUp)) - f32::from(pressed.held(Action::FlyDown));
        }
    }
    let facing = match player.mode {
        Mode::Walking => Quat::from_rotation_y(player.yaw),
        Mode::Flying | Mode::Noclip => player.gaze(),
    };
    player.input.wish = (facing * wish.normalize_or_zero() + Vec3::Y * rise).normalize_or_zero();
}

fn walk(
    time: Res<Time>,
    settings: Res<Movement>,
    collision: Res<Collision>,
    mut player: Single<&mut Player>,
) {
    let Collision::Built(world) = &*collision else {
        return;
    };
    let (settings, dt) = (&settings.0, time.delta_secs());
    let flight = player.input.wish * (settings.speed * FLIGHT).min(FASTEST_FLIGHT);
    player.previous = player.state.feet;
    player.state = match player.mode {
        Mode::Walking => motor::step(world, settings, player.state, player.input, dt),
        Mode::Flying => motor::fly(Some(world), settings, player.state, flight, dt),
        Mode::Noclip => motor::fly(None, settings, player.state, flight, dt),
    };
    player.input.jump = false;
    player.reach += player.state.velocity.length() * dt;
}

/// Draws the player between their last two ticks, so movement is smooth at any frame rate.
fn show(time: Res<Time<Fixed>>, mut player: Single<(&mut Transform, &Player)>) {
    let (transform, player) = &mut *player;
    let t = time.overstep_fraction();
    transform.translation = player.previous.lerp(player.state.feet, t);
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use super::*;
    use crate::places::tests::{app_with, example, run_until_solid, temp_place, travel};

    /// Where a body dropped at `x`, `z` from above comes to rest.
    fn rest_height(world: &motor::World, x: f32, z: f32) -> f32 {
        let settings = Settings::default();
        let mut state = State::at(Vec3::new(x, 4.0, z));
        for _ in 0..256 {
            state = motor::step(world, &settings, state, Input::default(), 1.0 / 64.0);
        }
        state.feet.y
    }

    #[test]
    fn builds_collision_from_the_scene_in_world_space() {
        let mut app = app_with(|app| _ = app.add_plugins(PlayerPlugin));
        travel(&mut app, &example("collision-test"));
        run_until_solid(&mut app);
        let Collision::Built(world) = app.world().resource::<Collision>() else {
            panic!("no collision world");
        };
        // The platform's top.
        assert!((rest_height(world, 0.0, -1.5) - 1.25).abs() < 0.05);
        // The rotated, scaled box under a parent at (8, 0, 2): its top is 2 m up, its long axis
        // runs from the center toward +x, -z, and its bounds reach 1.7 m past its +x, +z face.
        let half = 1.8 / 2f32.sqrt();
        assert!((rest_height(world, 8.0 + half, 2.0 - half) - 2.0).abs() < 0.05);
        assert!(rest_height(world, 9.9, 3.9).abs() < 0.05);
    }

    #[test]
    fn a_strips_triangles_all_face_the_same_way() {
        let points = vec![
            [0f32, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 1.0],
        ];
        let mesh = Mesh::new(PrimitiveTopology::TriangleStrip, default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points);
        for scale in [Vec3::ONE, Vec3::new(-1.0, 1.0, 1.0)] {
            let global = GlobalTransform::from_scale(scale);
            let (points, triangles) = triangles(&mesh, &global).unwrap();
            assert_eq!(triangles.len(), 2);
            for [a, b, c] in triangles.into_iter().map(|t| t.map(|i| points[i as usize])) {
                assert!((b - a).cross(c - a).y > 0.0, "{scale}");
            }
        }
    }

    /// 4 m wide walls stored as triangle strips, facing the spawn from 2, 4 and 6 m away: `leaves_1`,
    /// `Cube` under `col_walls`, which has a light too, and `trunk`. An `arch` 1.6 m wide, of 78
    /// triangles, stands 10 m to the right.
    const WALLS: &str = r#"{"asset": {"version": "2.0"}, "scene": 0,
        "scenes": [{"name": "leaves", "nodes": [0, 1, 3, 5]}],
        "nodes": [
            {"name": "leaves_1", "mesh": 0, "translation": [0, 0, -2]},
            {"name": "col_walls", "children": [2, 4]},
            {"name": "Cube", "mesh": 0, "translation": [0, 0, -4]},
            {"name": "trunk", "mesh": 0, "translation": [0, 0, -6]},
            {"name": "lamp", "extensions": {"KHR_lights_punctual": {"light": 0}}},
            {"name": "arch", "mesh": 1, "translation": [10, 0, 0]}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "mode": 5}]},
            {"primitives": [{"attributes": {"POSITION": 1}, "mode": 5}]}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
            "min": [-2, 0, 0], "max": [2, 3, 0]},
            {"bufferView": 1, "componentType": 5126, "count": 80, "type": "VEC3",
            "min": [-0.8, 0, -0.3], "max": [0.8, 0.8, 0.3]}],
        "bufferViews": [{"buffer": 0, "byteLength": 48},
            {"buffer": 0, "byteOffset": 48, "byteLength": 960}],
        "buffers": [{"byteLength": 1008, "uri": "data:application/octet-stream;base64,POINTS"}],
        "extensionsUsed": ["KHR_lights_punctual"],
        "extensions": {"KHR_lights_punctual": {"lights": [{"type": "point"}]}}}"#;

    #[test]
    fn parts_choose_which_meshes_are_solid_and_show() {
        let corners = [
            [-2f32, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [-2.0, 3.0, 0.0],
            [2.0, 3.0, 0.0],
        ];
        let arch = (0..80).map(|i| {
            let (y, x) = (std::f32::consts::PI * (i / 2) as f32 / 39.0).sin_cos();
            [x * 0.8, y * 0.8, if i % 2 == 0 { -0.3 } else { 0.3 }]
        });
        let bytes: Vec<u8> = (corners.into_iter().chain(arch))
            .flatten()
            .flat_map(|c| c.to_le_bytes())
            .collect();
        let scene = WALLS.replace("POINTS", &STANDARD.encode(bytes));
        let cases = [
            ("", [true, true, true, true], 0),
            (
                "(name = \"arch\", solid = Exact)",
                [true, true, true, false],
                0,
            ),
            (
                "(name = \"leaves*\", solid = None)",
                [false, true, true, true],
                0,
            ),
            // The first that names a mesh, or an object it's under, wins.
            (
                "(name = \"col_*\", visible = false), (name = \"*\", solid = None)",
                [false, true, false, false],
                1,
            ),
            (
                "(name = \"nothing\", solid = None)",
                [true, true, true, true],
                0,
            ),
        ];
        let mut app = app_with(|app| _ = app.add_plugins(PlayerPlugin));
        for (i, (parts, solid, hidden)) in cases.into_iter().enumerate() {
            let manifest = format!(
                "version = \"0.7.0\"\nname = \"A\"\nscene = \"s.gltf\"\nparts = [{parts}]\n\
                 spawn = (center = (0.0, 0.0, 0.0))"
            );
            let files = [("place.con", manifest.as_str()), ("s.gltf", scene.as_str())];
            travel(&mut app, &temp_place(&format!("parts-{i}"), &files));
            run_until_solid(&mut app);
            let Collision::Built(world) = app.world().resource::<Collision>() else {
                panic!("no collision world");
            };
            let blocks = [(0.0, -2.0), (0.0, -4.0), (0.0, -6.0), (10.0, 0.0)].map(|(x, z)| {
                let at = |z| Vec3::new(x, 0.4, z);
                world.blocked(at(z + 1.0), at(z - 1.0)) > 0.0
            });
            assert_eq!(blocks, solid, "{parts}");
            let root = app
                .world()
                .resource::<Status>()
                .current
                .as_ref()
                .unwrap()
                .root;
            let mut all = app
                .world_mut()
                .query::<(Entity, &Visibility, Has<Mesh3d>)>();
            let mut above = app.world_mut().query::<&ChildOf>();
            let world = app.world();
            let above = above.query(world);
            let unseen: Vec<bool> = all
                .iter(world)
                .filter(|(e, v, _)| {
                    **v == Visibility::Hidden && above.iter_ancestors(*e).any(|a| a == root)
                })
                .map(|(.., mesh)| mesh)
                .collect();
            assert_eq!(unseen, vec![true; hidden], "{parts}");
        }
    }
}
