use bevy::light::NotShadowCaster;
use bevy::pbr::ScreenSpaceTransmission;
use bevy::prelude::*;
use bevy_mod_openxr::action_binding::{OxrSendActionBindings, OxrSuggestActionBinding};
use bevy_mod_openxr::action_set_attaching::OxrAttachActionSet;
use bevy_mod_openxr::action_set_syncing::{OxrActionSetSyncSet, OxrSyncActionSet};
use bevy_mod_openxr::openxr_session_running;
use bevy_mod_openxr::resources::OxrInstance;
use bevy_mod_openxr::session::OxrSession;
use bevy_mod_openxr::spaces::OxrSpaceLocationFlags;
use bevy_mod_xr::camera::XrCamera;
use bevy_mod_xr::session::{XrSessionCreated, XrTracker, XrTrackingRoot, session_available};
use openxr::{Action, ActionSet, Path, Posef, ReferenceSpaceType, Vector2f};
use std::f32::consts::{FRAC_PI_2, PI};

use crate::places::{Arrived, Status};
use crate::player::{Arriving, Collision, Eye, Movement, Player, Showing, Walking};
use crate::sky::{self, Gradient};

/// Plays in a headset through OpenXR: the headset's floor follows the player's feet and yaw.
pub struct VrPlugin;

impl Plugin for VrPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Recenter(true))
            .init_resource::<SnapTurn>()
            .init_resource::<Room>()
            .init_resource::<Veil>()
            .add_systems(Startup, unavailable.run_if(not(session_available)))
            .add_systems(Startup, create_actions.run_if(session_available))
            .add_systems(PostStartup, follow_player)
            .add_systems(OxrSendActionBindings, suggest_bindings)
            .add_systems(XrSessionCreated, start)
            .add_systems(
                PreUpdate,
                sync_actions
                    .before(OxrActionSetSyncSet)
                    .run_if(openxr_session_running),
            )
            .add_systems(
                Update,
                (
                    arrive,
                    (recenter, turn, walk, show_room, mirror).run_if(openxr_session_running),
                )
                    .chain()
                    .after(Arriving)
                    .before(Showing),
            )
            .add_systems(
                FixedUpdate,
                follow_head.after(Walking).run_if(openxr_session_running),
            )
            .add_systems(Update, fade.after(Showing).run_if(openxr_session_running))
            .add_observer(camera_added);
    }
}

/// The head lands on the player's feet and yaw once it's tracked, after the session starts and
/// after arrivals that don't come through a linked Portal.
#[derive(Resource)]
struct Recenter(bool);

/// The tracking root's offset from the feet, in the player's frame, at the last two ticks.
#[derive(Resource, Default)]
struct Room {
    previous: Vec3,
    now: Vec3,
}

/// Whether the turn stick has come back to the middle since the last snap turn.
#[derive(Resource)]
struct SnapTurn(bool);

impl Default for SnapTurn {
    fn default() -> Self {
        SnapTurn(true)
    }
}

const SNAP: f32 = PI / 6.0;
/// How far, in meters, the head goes from the body before pulling it along.
const LEASH: f32 = 0.25;
/// The XR cameras' near plane, in meters: bevy_mod_xr's default.
const NEAR: f32 = 0.1;
/// How near, in meters, what each eye sees up to its near plane comes to a wall before the view
/// starts to darken. It is black once they touch, before the wall is cut away.
const FADE: f32 = 0.1;
/// A turn needs the stick pushed past `PUSH`, and back inside `RELEASE` before the next.
const PUSH: f32 = 0.7;
const RELEASE: f32 = 0.3;

#[derive(Resource)]
struct Actions {
    set: ActionSet,
    walk: Action<Vector2f>,
    turn: Action<Vector2f>,
    aim: Action<Posef>,
    /// Left, then right.
    grips: [Action<Posef>; 2],
}

#[derive(Component)]
struct Head;

#[derive(Component)]
struct LeftAim;

/// A black square just past each camera's near plane, covering its whole view, that `fade` shows
/// when the head is in a wall. A shape around the head would be cut off at the edges of a
/// headset's wide view, where it comes nearer than the near plane.
#[derive(Resource)]
struct Veil {
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
}

impl FromWorld for Veil {
    fn from_world(world: &mut World) -> Self {
        let mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(Rectangle::new(4.0, 4.0));
        let material = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::BLACK.with_alpha(0.0),
                alpha_mode: AlphaMode::Blend,
                unlit: true,
                ..default()
            });
        Veil { mesh, material }
    }
}

impl Veil {
    fn bundle(&self) -> impl Bundle {
        (
            Mesh3d(self.mesh.clone()),
            MeshMaterial3d(self.material.clone()),
            NotShadowCaster,
            // As close to the near plane as can be: what lies between them draws over the veil.
            Transform::from_xyz(0.0, 0.0, -NEAR - 0.0005),
        )
    }
}

fn unavailable() {
    error!("{}", place::Text::vr_unavailable.get());
}

fn create_actions(instance: Res<OxrInstance>, mut commands: Commands) {
    let set = instance
        .create_action_set("player", "Player", 0)
        .expect("valid action set name");
    let actions = Actions {
        walk: set
            .create_action("walk", "Walk", &[])
            .expect("valid action"),
        turn: set
            .create_action("turn", "Turn", &[])
            .expect("valid action"),
        aim: set.create_action("aim", "Aim", &[]).expect("valid action"),
        grips: [("left_grip", "Left grip"), ("right_grip", "Right grip")]
            .map(|(name, label)| set.create_action(name, label, &[]).expect("valid action")),
        set,
    };
    commands.insert_resource(actions);
}

fn suggest_bindings(actions: Res<Actions>, mut bindings: MessageWriter<OxrSuggestActionBinding>) {
    // Vive wands have trackpads where the others have thumbsticks.
    for (profile, stick) in [
        (
            "/interaction_profiles/oculus/touch_controller",
            "thumbstick",
        ),
        ("/interaction_profiles/valve/index_controller", "thumbstick"),
        (
            "/interaction_profiles/microsoft/motion_controller",
            "thumbstick",
        ),
        ("/interaction_profiles/htc/vive_controller", "trackpad"),
    ] {
        for (action, path) in [
            (
                actions.walk.as_raw(),
                format!("/user/hand/left/input/{stick}"),
            ),
            (
                actions.turn.as_raw(),
                format!("/user/hand/right/input/{stick}"),
            ),
            (
                actions.aim.as_raw(),
                "/user/hand/left/input/aim/pose".into(),
            ),
            (
                actions.grips[0].as_raw(),
                "/user/hand/left/input/grip/pose".into(),
            ),
            (
                actions.grips[1].as_raw(),
                "/user/hand/right/input/grip/pose".into(),
            ),
        ] {
            bindings.write(OxrSuggestActionBinding {
                action,
                interaction_profile: profile.into(),
                bindings: vec![path.into()],
            });
        }
    }
}

fn follow_player(
    root: Single<Entity, With<XrTrackingRoot>>,
    player: Single<Entity, With<Player>>,
    eye: Single<Entity, With<Eye>>,
    veil: Res<Veil>,
    mut commands: Commands,
) {
    commands.entity(*player).add_child(*root);
    commands.entity(*eye).with_child(veil.bundle());
}

fn start(
    actions: Res<Actions>,
    session: Res<OxrSession>,
    mut attach: MessageWriter<OxrAttachActionSet>,
    mut recenter: ResMut<Recenter>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut commands: Commands,
) {
    attach.write(OxrAttachActionSet(actions.set.clone()));
    let head = session
        .create_reference_space(ReferenceSpaceType::VIEW, Isometry3d::IDENTITY)
        .expect("every runtime has a view space");
    let aim = session
        .create_action_space(&actions.aim, Path::NULL, Isometry3d::IDENTITY)
        .expect("aim is a pose action");
    commands.spawn((head.0, Head, XrTracker));
    commands.spawn((aim, LeftAim, XrTracker));
    // A stand-in controller, lying along the grip's Z axis, which runs through the fist.
    let mesh = meshes.add(Capsule3d::new(0.02, 0.1));
    let material = materials.add(Color::srgb(0.2, 0.2, 0.22));
    for grip in &actions.grips {
        let grip = session
            .create_action_space(grip, Path::NULL, Isometry3d::IDENTITY)
            .expect("grip is a pose action");
        commands.spawn((grip, XrTracker, Visibility::default())).with_child((
            Mesh3d(mesh.clone()),
            MeshMaterial3d(material.clone()),
            Transform::from_rotation(Quat::from_rotation_x(FRAC_PI_2)),
        ));
    }
    recenter.0 = true;
}

/// Shows the headset's view in the desktop window: `Eye` and the tracking root are both
/// children of the player.
fn mirror(
    head: Single<&Transform, With<Head>>,
    root: Single<&Transform, With<XrTrackingRoot>>,
    mut eye: Single<&mut Transform, (With<Eye>, Without<Head>, Without<XrTrackingRoot>)>,
) {
    **eye = root.mul_transform(**head);
}

fn sync_actions(actions: Res<Actions>, mut sync: MessageWriter<OxrSyncActionSet>) {
    sync.write(OxrSyncActionSet(actions.set.clone()));
}

/// Gives a headset camera the same sky and transmission as the desktop camera.
fn camera_added(
    added: On<Add<XrCamera>>,
    status: Res<Status>,
    gradient: Res<Gradient>,
    veil: Res<Veil>,
    mut commands: Commands,
) {
    let mut camera = commands.entity(added.entity);
    camera
        .insert((sky::camera(), ScreenSpaceTransmission::default()))
        .with_child(veil.bundle());
    if let Some(current) = &status.current {
        sky::show(&mut camera, current.manifest.sky, &gradient);
    }
}

fn arrive(
    mut arrived: MessageReader<Arrived>,
    cameras: Query<Entity, With<XrCamera>>,
    gradient: Res<Gradient>,
    mut recenter: ResMut<Recenter>,
    mut commands: Commands,
) {
    let Some(arrived) = arrived.read().last() else {
        return;
    };
    for camera in &cameras {
        sky::show(
            &mut commands.entity(camera),
            arrived.manifest.sky,
            &gradient,
        );
    }
    // A crossing carries the whole floor through the Portal, so the head already lands right.
    recenter.0 = arrived.crossing.is_none();
}

fn recenter(
    mut recenter: ResMut<Recenter>,
    mut room: ResMut<Room>,
    head: Single<(&Transform, &OxrSpaceLocationFlags), With<Head>>,
    mut player: Single<(&mut Transform, &mut Player), Without<Head>>,
) {
    let (head, flags) = *head;
    if !recenter.0 || !flags.pos_valid() || !flags.rot_valid() {
        return;
    }
    let (transform, player) = &mut *player;
    let (feet, yaw) = (player.feet(), player.yaw() - yaw_of(head.rotation));
    player.teleport(transform, feet, yaw);
    room.now = -flat(head.translation);
    room.previous = room.now;
    recenter.0 = false;
}

/// Pulls the body after the head as the player walks in their room, as far as walls let it.
/// Leaning, within `LEASH` of the body, doesn't move it. The room stays put in the world; only
/// the stick, turns and arrivals move it.
fn follow_head(
    head: Single<&Transform, With<Head>>,
    collision: Res<Collision>,
    movement: Res<Movement>,
    mut room: ResMut<Room>,
    mut player: Single<&mut Player>,
) {
    room.previous = room.now;
    let Collision::Built(world) = &*collision else {
        return;
    };
    let offset = room.now + flat(head.translation);
    let pull = offset.length() - LEASH;
    if pull <= 0.0 {
        return;
    }
    let turn = Quat::from_rotation_y(player.yaw());
    let moved = player.shift(world, &movement.0, turn * offset.normalize() * pull);
    room.now -= turn.inverse() * flat(moved);
}

/// Darkens the view as either eye nears a wall, and keeps it black while the head is in one the
/// body couldn't follow it through.
fn fade(
    collision: Res<Collision>,
    head: Single<&Transform, With<Head>>,
    eyes: Query<(&Transform, &Projection), With<XrCamera>>,
    root: Single<&Transform, With<XrTrackingRoot>>,
    player: Single<&Transform, With<Player>>,
    veil: Res<Veil>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let dark = match &*collision {
        Collision::Built(world) => {
            let room = player.mul_transform(**root);
            let seen = room.transform_point(head.translation);
            let body = player.translation + Vec3::Y * head.translation.y;
            let clearance = eyes
                .iter()
                .map(|(eye, projection)| {
                    let eye = room.mul_transform(*eye);
                    let corners = &projection.get_frustum_corners(-NEAR, -NEAR)[..4];
                    let points: Vec<Vec3> = std::iter::once(eye.translation)
                        .chain(corners.iter().map(|&c| eye.transform_point(c.into())))
                        .collect();
                    world.clearance(&points)
                })
                .fold(f32::INFINITY, f32::min);
            if world.blocked(body, seen) > 0.0 {
                1.0
            } else {
                1.0 - (clearance / FADE).min(1.0)
            }
        }
        _ => 0.0,
    };
    if let Some(mut material) = materials.get_mut(&veil.material) {
        material.base_color.set_alpha(dark);
    }
}

/// Draws the room between its last two ticks, as `show` draws the feet.
fn show_room(
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    mut root: Single<&mut Transform, With<XrTrackingRoot>>,
) {
    root.translation = room.previous.lerp(room.now, time.overstep_fraction());
}

fn turn(
    actions: Res<Actions>,
    session: Res<OxrSession>,
    mut armed: ResMut<SnapTurn>,
    mut room: ResMut<Room>,
    head: Single<&Transform, With<Head>>,
    mut player: Single<(&mut Transform, &mut Player), Without<Head>>,
) {
    let Ok(stick) = actions.turn.state(&session, Path::NULL) else {
        return;
    };
    let x = stick.current_state.x;
    if x.abs() < RELEASE {
        armed.0 = true;
    }
    if !armed.0 || x.abs() < PUSH {
        return;
    }
    armed.0 = false;
    let (transform, player) = &mut *player;
    let angle = SNAP * x.signum();
    let (feet, yaw) = (player.feet(), player.yaw() - angle);
    player.teleport(transform, feet, yaw);
    // The room turns about the head, which can be up to `LEASH` from the feet.
    let head = flat(head.translation);
    room.now = Quat::from_rotation_y(angle) * (room.now + head) - head;
    room.previous = room.now;
}

fn walk(
    actions: Res<Actions>,
    session: Res<OxrSession>,
    aim: Single<&GlobalTransform, With<LeftAim>>,
    mut player: Single<&mut Player>,
) {
    let Ok(stick) = actions.walk.state(&session, Path::NULL) else {
        return;
    };
    let Vector2f { x, y } = stick.current_state;
    let forward = flat(*aim.forward()).normalize_or_zero();
    let right = Vec3::new(-forward.z, 0.0, forward.x);
    player.wish((forward * y + right * x).clamp_length_max(1.0));
}

fn flat(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

/// Radians about the vertical axis, 0 facing -Z, as `Player::yaw`.
fn yaw_of(rotation: Quat) -> f32 {
    let forward = rotation * Vec3::NEG_Z;
    (-forward.x).atan2(-forward.z)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heads_yaw_ignores_its_pitch() {
        let rotation = Quat::from_rotation_y(0.5) * Quat::from_rotation_x(-0.4);
        assert!((yaw_of(rotation) - 0.5).abs() < 1e-5);
    }
}
