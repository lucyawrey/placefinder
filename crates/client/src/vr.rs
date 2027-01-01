use bevy::input_focus::InputFocus;
use bevy::picking::pointer::{PointerButton, PointerInput};
use bevy::prelude::*;
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::{ColorGrading, ExtractedView};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp};
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use bevy_mod_openxr::action_binding::{OxrSendActionBindings, OxrSuggestActionBinding};
use bevy_mod_openxr::action_set_attaching::OxrAttachActionSet;
use bevy_mod_openxr::action_set_syncing::{OxrActionSetSyncSet, OxrSyncActionSet};
use bevy_mod_openxr::openxr_session_running;
use bevy_mod_openxr::poll_events::{OxrEventHandlerExt, OxrEventIn};
use bevy_mod_openxr::render::update_views_render_world;
use bevy_mod_openxr::resources::{OxrInstance, Pipelined};
use bevy_mod_openxr::session::OxrSession;
use bevy_mod_openxr::spaces::OxrSpaceLocationFlags;
use bevy_mod_xr::camera::XrCamera;
use bevy_mod_xr::session::{
    XrPreDestroySession, XrRenderSystems, XrSessionCreated, XrState, XrTracker, XrTrackingRoot,
    session_available,
};
use bevy_mod_xr::spaces::XrSpaceSyncSet;
use openxr::{Action, ActionSet, Path, Posef, ReferenceSpaceType, SessionState, Vector2f};
use place::Lock;
use std::f32::consts::PI;
use std::sync::Arc;
use ui::{Event, EventKind, UiRoot};

use crate::controllers::{Controller, ControllersPlugin, INDEX, MOTION, Names, TOUCH, VIVE};
use crate::loading::{Loading, loading};
use crate::panels::{self, Panel};
use crate::places::{Arrived, Status, Travel};
use crate::player::{
    Arriving, Collision, EYE, Eye, Mode, Movement, Placing, Player, Showing, Walking,
};
use crate::portals::{LastEye, Looks, Portal, Pose};
use crate::settings::{PanelSizes, Seated, SmoothTurning, VrMovement};
use crate::sky;
use crate::steady::Steady;
use crate::teleport::{self, Aimer, Goal, Painter, Verdict};
use crate::toasts::Toast;
use crate::views::{self, Exit, View, Viewer};
use crate::vr_toasts::{self, ToastQuad};
use crate::vr_ui::{GoBack, VrScreen, VrUiPlugin, has_page};
use crate::window_mode;

/// Plays in a headset through OpenXR: the headset's floor follows the player's feet and yaw.
pub struct VrPlugin;

impl Plugin for VrPlugin {
    fn build(&self, app: &mut App) {
        // With it, bevy_mod_openxr places the hands a frame later than the time the frame is
        // shown at, which the eyes use, so guessing further ahead makes them shake.
        app.world_mut().remove_resource::<Pipelined>();
        app.add_plugins((VrUiPlugin, ControllersPlugin))
            .init_resource::<Recenter>()
            .init_resource::<SnapTurn>()
            .init_resource::<Aiming>()
            .init_resource::<Room>()
            .add_systems(Startup, teleport::make_looks)
            .add_systems(Startup, unavailable.run_if(not(session_available)))
            .init_resource::<Laser>()
            .init_resource::<Focused>()
            .add_oxr_event_handler(note_focus)
            .add_systems(Startup, create_actions.run_if(session_available))
            .add_systems(PostStartup, follow_player)
            .add_systems(Update, ask_recenter.after(window_mode::act))
            .add_systems(OxrSendActionBindings, suggest_bindings)
            .add_systems(XrSessionCreated, start)
            .add_systems(XrPreDestroySession, (end, panels::give_back_roots))
            .add_systems(
                PreUpdate,
                sync_actions
                    .before(OxrActionSetSyncSet)
                    .run_if(openxr_session_running),
            )
            .add_systems(
                PreUpdate,
                steady_aims
                    .after(XrSpaceSyncSet)
                    .run_if(openxr_session_running),
            )
            .add_systems(
                Update,
                (show_room, mirror, hold_crossing)
                    .chain()
                    .in_set(Placing)
                    .run_if(openxr_session_running),
            )
            .add_systems(
                Update,
                (
                    arrive,
                    stand_under_head.run_if(openxr_session_running),
                    (
                        recenter,
                        point,
                        summon,
                        resize_panel.run_if(resource_changed::<PanelSizes>),
                        scroll,
                        note_arrival,
                        (teleport, turn).chain().run_if(not(loading)),
                        walk,
                        press,
                        show_room,
                        black_out,
                        mirror,
                        panels::take_roots,
                    )
                        .chain()
                        .run_if(openxr_session_running),
                )
                    .chain()
                    .after(Arriving)
                    .before(Showing),
            )
            .add_systems(
                FixedUpdate,
                follow_head
                    .after(Walking)
                    .run_if(openxr_session_running.and_then(not(loading))),
            )
            .add_systems(
                Update,
                (
                    (
                        show_arc.after(Showing).before(views::update_views),
                        fade.after(views::update_views),
                    ),
                    (hold_controllers, remind).chain(),
                    show_controllers,
                    vr_toasts::follow::<Head>,
                )
                    .run_if(openxr_session_running),
            )
            .add_observer(camera_added);
        app.sub_app_mut(RenderApp)
            .add_systems(ExtractSchedule, extract_eye_views)
            .add_systems(
                Render,
                follow_eyes
                    .in_set(XrRenderSystems::PreRender)
                    .after(update_views_render_world),
            );
    }
}

/// In the render world, a Portal view's camera made for a headset eye.
#[derive(Component)]
struct EyeView {
    eye: Entity,
    exit: Exit,
}

fn extract_eye_views(
    views: Extract<Query<(RenderEntity, &View)>>,
    eyes: Extract<Query<RenderEntity, With<XrCamera>>>,
    mut commands: Commands,
) {
    for (entity, view) in &views {
        if let Ok(eye) = eyes.get(view.viewer) {
            commands.entity(entity).insert(EyeView {
                eye,
                exit: view.exit,
            });
        }
    }
}

/// OpenXR moves the eyes once more just before rendering, so each eye's views move with it, or
/// they'd swim against the Portals they show through.
fn follow_eyes(
    mut views: Query<(&EyeView, &mut ExtractedView)>,
    eyes: Query<&ExtractedView, Without<EyeView>>,
) {
    for (view, mut extracted) in &mut views {
        let Ok(eye) = eyes.get(view.eye) else {
            continue;
        };
        let (camera, clip_from_view) =
            views::carry(&view.exit, eye.world_from_view.affine(), eye.clip_from_view);
        extracted.world_from_view = camera.into();
        extracted.clip_from_view = clip_from_view;
        extracted.clip_from_world = None;
    }
}

/// The head lands on the player's feet and yaw once it's tracked, after the session starts and
/// after arrivals that don't come through a linked Portal.
#[derive(Resource, Default)]
struct Recenter(bool);

/// Recenters from the window's button.
fn ask_recenter(
    mut events: MessageReader<Event>,
    screen: Single<(Entity, &UiRoot), With<VrScreen>>,
    mut recenter: ResMut<Recenter>,
) {
    let (root, ui) = *screen;
    let asked = events.read().any(|e| {
        e.root == root
            && e.kind == EventKind::Activate
            && ui.tree.element(e.element).id == "recenter"
    });
    if asked {
        recenter.0 = true;
    }
}

/// The tracking root's offset from the feet, in the player's frame, at the last two ticks.
#[derive(Resource, Default)]
struct Room {
    previous: Vec3,
    now: Vec3,
    /// How far up, in meters, it's moved for someone seated.
    lift: f32,
}

/// Whether the turn stick has come back to the middle since the last snap turn.
#[derive(Resource)]
struct SnapTurn(bool);

/// The hand a teleport is being aimed with, while its stick is pushed.
#[derive(Resource, Default)]
struct Aiming(Option<usize>);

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
const FADE: f32 = 0.07;
/// How far from an eye, in meters, a wall can darken its view.
const REACH: f32 = 0.25;
/// A turn needs the stick pushed past `PUSH`, and back inside `RELEASE` before the next.
const PUSH: f32 = 0.7;
const RELEASE: f32 = 0.3;
/// Radians per second at a full push, when turning smoothly. A placeholder.
const SMOOTH: f32 = PI * 2.0 / 3.0;
/// How far the laser reaches when nothing is in its way, in meters. A placeholder.
const LASER_REACH: f32 = 50.0;
const LASER_WIDTH: f32 = 0.003;
/// The radius of the dot where the laser lands, for each meter to it, so it looks as big from
/// anywhere. A placeholder.
const DOT: f32 = 0.005;
const LASER_COLOR: Color = Color::srgb(0.5, 0.7, 1.0);
const FLOOR_COLOR: Color = Color::srgb(0.35, 0.35, 0.38);
/// Half the width of the room for UI-only Places, in meters. A placeholder.
const ROOM: f32 = 10.0;

#[derive(Resource)]
struct Actions {
    set: ActionSet,
    walk: Action<Vector2f>,
    turn: Action<Vector2f>,
    /// The left hand's aim, which also steers walking. The right one's steers flying.
    aim: Action<Posef>,
    right_aim: Action<Posef>,
    /// Left, then right, as for each pair below.
    grips: [Action<Posef>; 2],
    /// Opens and closes the panel.
    menu: Action<bool>,
    back: Action<bool>,
    /// Not on Vive wands, where it's the middle of the right trackpad.
    jump: Action<bool>,
    /// The triggers.
    select: [Action<bool>; 2],
    /// The grips' buttons, which are the laser's right button.
    squeeze: [Action<bool>; 2],
    /// Vive trackpad clicks, which a Vive trackpad needs held to scroll or turn smoothly. The right
    /// one jumps.
    pad_click: [Action<bool>; 2],
    hands: [Path; 2],
    vive: Path,
}

/// Which hand the laser comes from (0 left, 1 right), the one whose trigger was pressed last,
/// and whether it's on the panel.
#[derive(Resource)]
struct Laser {
    hand: usize,
    on_panel: bool,
}

impl Default for Laser {
    fn default() -> Self {
        Laser {
            hand: 1,
            on_panel: false,
        }
    }
}

/// Whether the player's hands are the app's. While the runtime's own menu is open they're the
/// menu's, which draws its own controllers and laser.
#[derive(Resource, Default)]
struct Focused(bool);

/// A hand's aim, 0 left and 1 right, with its laser beam.
#[derive(Component)]
struct Aim(usize);

#[derive(Component)]
struct Beam;

/// The dot where the laser lands.
#[derive(Component)]
struct Dot;

/// The floor of the room a UI-only Place shows in.
#[derive(Component)]
struct UiRoom;

#[derive(Component)]
struct Head;

/// A hand's grip, 0 left and 1 right.
#[derive(Component)]
struct Grip(usize);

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
        right_aim: set
            .create_action("right_aim", "Right aim", &[])
            .expect("valid action"),
        grips: [("left_grip", "Left grip"), ("right_grip", "Right grip")]
            .map(|(name, label)| set.create_action(name, label, &[]).expect("valid action")),
        menu: set
            .create_action("menu", "Menu", &[])
            .expect("valid action"),
        back: set
            .create_action("back", "Back", &[])
            .expect("valid action"),
        jump: set
            .create_action("jump", "Jump", &[])
            .expect("valid action"),
        select: [
            ("left_select", "Left select"),
            ("right_select", "Right select"),
        ]
        .map(|(name, label)| set.create_action(name, label, &[]).expect("valid action")),
        squeeze: [
            ("left_squeeze", "Left squeeze"),
            ("right_squeeze", "Right squeeze"),
        ]
        .map(|(name, label)| set.create_action(name, label, &[]).expect("valid action")),
        pad_click: [
            ("left_pad", "Left pad click"),
            ("right_pad", "Right pad click"),
        ]
        .map(|(name, label)| set.create_action(name, label, &[]).expect("valid action")),
        hands: ["/user/hand/left", "/user/hand/right"]
            .map(|hand| instance.string_to_path(hand).expect("valid path")),
        vive: instance.string_to_path(VIVE).expect("valid path"),
        set,
    };
    commands.insert_resource(actions);
}

fn suggest_bindings(actions: Res<Actions>, mut bindings: MessageWriter<OxrSuggestActionBinding>) {
    // Vive wands have trackpads where the others have thumbsticks. Index has no menu button, so
    // the right B opens the panel there. Triggers bind to their value, which the runtime
    // thresholds for a bool action, since Touch controllers have no trigger click. Holding an
    // Index controller already gives its squeeze a value, so there it's bound to the force.
    for (profile, stick, menu, back, jump, squeeze) in [
        (
            TOUCH,
            "thumbstick",
            "left/input/menu",
            "right/input/b",
            Some("a"),
            "value",
        ),
        (
            INDEX,
            "thumbstick",
            "right/input/b",
            "left/input/b",
            Some("a"),
            "force",
        ),
        (
            MOTION,
            "thumbstick",
            "left/input/menu",
            "right/input/menu",
            Some("thumbstick"),
            "click",
        ),
        (
            VIVE,
            "trackpad",
            "left/input/menu",
            "right/input/menu",
            None,
            "click",
        ),
    ] {
        let mut paths = vec![
            (actions.menu.as_raw(), format!("/user/hand/{menu}/click")),
            (actions.back.as_raw(), format!("/user/hand/{back}/click")),
            (
                actions.right_aim.as_raw(),
                "/user/hand/right/input/aim/pose".into(),
            ),
        ];
        if let Some(jump) = jump {
            paths.push((
                actions.jump.as_raw(),
                format!("/user/hand/right/input/{jump}/click"),
            ));
        }
        for (hand, side) in ["left", "right"].into_iter().enumerate() {
            paths.push((
                actions.select[hand].as_raw(),
                format!("/user/hand/{side}/input/trigger/value"),
            ));
            paths.push((
                actions.squeeze[hand].as_raw(),
                format!("/user/hand/{side}/input/squeeze/{squeeze}"),
            ));
            if profile == VIVE {
                paths.push((
                    actions.pad_click[hand].as_raw(),
                    format!("/user/hand/{side}/input/trackpad/click"),
                ));
            }
        }
        for (action, path) in paths.into_iter().chain([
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
        ]) {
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
    toasts: Single<Entity, With<ToastQuad>>,
    mut commands: Commands,
) {
    commands.entity(*player).add_child(*root);
    commands.entity(*root).add_child(*toasts);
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
    commands.spawn((head.0, Head, XrTracker));
    let beam = meshes.add(Cuboid::new(LASER_WIDTH, LASER_WIDTH, 1.0));
    let dot = meshes.add(Sphere::new(1.0));
    let beam_material = materials.add(StandardMaterial {
        base_color: LASER_COLOR,
        unlit: true,
        ..default()
    });
    for (hand, action) in [&actions.aim, &actions.right_aim].into_iter().enumerate() {
        let aim = session
            .create_action_space(action, Path::NULL, Isometry3d::IDENTITY)
            .expect("aim is a pose action");
        let mut aim = commands.spawn((
            aim,
            Aim(hand),
            Steady::default(),
            XrTracker,
            Visibility::default(),
        ));
        aim.with_child((
            Beam,
            Mesh3d(beam.clone()),
            MeshMaterial3d(beam_material.clone()),
            Transform::default(),
            Visibility::Hidden,
        ));
        aim.with_child((
            Dot,
            Mesh3d(dot.clone()),
            MeshMaterial3d(beam_material.clone()),
            Transform::default(),
            Visibility::Hidden,
        ));
    }
    for (hand, grip) in actions.grips.iter().enumerate() {
        let grip = session
            .create_action_space(grip, Path::NULL, Isometry3d::IDENTITY)
            .expect("grip is a pose action");
        commands.spawn((
            grip,
            Grip(hand),
            Controller::default(),
            XrTracker,
            Visibility::default(),
        ));
    }
    recenter.0 = true;
}

fn note_focus(event: OxrEventIn, mut focused: ResMut<Focused>) {
    if let openxr::Event::SessionStateChanged(change) = *event {
        focused.0 = change.state() == SessionState::FOCUSED;
    }
}

fn show_controllers(focused: Res<Focused>, mut grips: Query<&mut Visibility, With<Grip>>) {
    for mut grip in &mut grips {
        grip.set_if_neq(if focused.0 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}

/// Runtimes give the profile once a controller is on, and it changes when another is picked up.
fn hold_controllers(
    actions: Res<Actions>,
    instance: Res<OxrInstance>,
    session: Res<OxrSession>,
    mut grips: Query<(&Grip, &mut Controller)>,
) {
    for (grip, mut controller) in &mut grips {
        let profile = session
            .current_interaction_profile(actions.hands[grip.0])
            .ok()
            .filter(|profile| *profile != Path::NULL)
            .and_then(|profile| instance.path_to_string(profile).ok());
        controller.set_if_neq(Controller::new(&profile.unwrap_or_default(), grip.0));
    }
}

/// A session that restarts, as when a headset's stream drops, runs `start` again.
fn end(
    spaces: Query<Entity, Or<(With<Head>, With<Aim>, With<Grip>, With<UiRoom>)>>,
    mut panel: ResMut<Panel>,
    mut pointer: MessageWriter<PointerInput>,
    mut collision: ResMut<Collision>,
    rooms: Query<(), With<UiRoom>>,
    mut commands: Commands,
) {
    for space in &spaces {
        commands.entity(space).despawn();
    }
    if !rooms.is_empty() {
        *collision = Collision::None;
    }
    panel.close(&mut pointer);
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
fn camera_added(added: On<Add<XrCamera>>, mut commands: Commands) {
    commands
        .entity(added.entity)
        .insert((sky::camera(default()), Viewer));
}

fn arrive(
    mut arrived: MessageReader<Arrived>,
    sizes: Res<PanelSizes>,
    mut recenter: ResMut<Recenter>,
    mut panel: ResMut<Panel>,
    mut pointer: MessageWriter<PointerInput>,
    mut collision: ResMut<Collision>,
    rooms: Query<Entity, With<UiRoom>>,
    status: Option<Res<XrState>>,
    session: Option<Res<OxrSession>>,
    mut player: Single<(&mut Transform, &mut Player)>,
    mut transforms: Query<&mut Transform, Without<Player>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut commands: Commands,
) {
    let Some(arrived) = arrived.read().last() else {
        return;
    };
    for room in &rooms {
        commands.entity(room).despawn();
    }
    // A UI-only Place has no scene or spawn, and leaves the sky as it was. In a running session
    // it shows on a big panel in a plain room, which the player arrives in as at a spawn.
    if arrived.manifest.spawn.is_none() {
        if !openxr_session_running(status, session) {
            return;
        }
        commands.spawn((
            UiRoom,
            Mesh3d(meshes.add(Plane3d::new(Vec3::Y, Vec2::splat(ROOM)))),
            MeshMaterial3d(materials.add(FLOOR_COLOR)),
        ));
        *collision = Collision::Built(Arc::new(room_world()));
        let (transform, player) = &mut *player;
        let pose = Pose {
            feet: Vec3::ZERO,
            yaw: 0.0,
            velocity: Vec3::ZERO,
        };
        player.arrive(transform, &pose, Vec3::ZERO);
        panel.size = sizes.ui_place;
        panel.turn_to(true, &mut pointer);
        panel.place(Vec3::Y * EYE, Vec3::NEG_Z, &mut transforms);
    } else {
        panel.size = sizes.menu;
        panel.turn_to(false, &mut pointer);
        panel.close(&mut pointer);
    }
    // A crossing carries the whole floor through the Portal, so the head already lands right.
    recenter.0 |= arrived.crossing.is_none();
}

/// A crossing brings the feet to where the head was over the floor, so the room moves back by as
/// much and the head stays put.
fn stand_under_head(
    mut arrived: MessageReader<Arrived>,
    head: Single<&Transform, With<Head>>,
    root: Single<&Transform, With<XrTrackingRoot>>,
    mut room: ResMut<Room>,
) {
    if arrived.read().last().is_some_and(|a| a.crossing.is_some()) {
        let lean = flat(root.transform_point(head.translation));
        room.now -= lean;
        room.previous -= lean;
    }
}

/// The room's floor, to walk on.
fn room_world() -> motor::World {
    let corners = [(-1.0, -1.0), (-1.0, 1.0), (1.0, 1.0), (1.0, -1.0)];
    let points = corners.map(|(x, z)| Vec3::new(x, 0.0, z) * ROOM).to_vec();
    // Counter-clockwise from above, so the floor faces up.
    motor::World::new([motor::Solid {
        points,
        triangles: vec![[0, 1, 2], [0, 2, 3]],
        exact: false,
    }])
}

fn recenter(
    mut recenter: ResMut<Recenter>,
    seated: Res<Seated>,
    mut lifted: Local<bool>,
    mut room: ResMut<Room>,
    head: Single<(&Transform, &OxrSpaceLocationFlags), With<Head>>,
    mut player: Single<(&mut Transform, &mut Player), Without<Head>>,
) {
    let (head, flags) = *head;
    let asked = recenter.0 || seated.0 != *lifted;
    if !asked || !flags.pos_valid() || !flags.rot_valid() {
        return;
    }
    *lifted = seated.0;
    room.lift = if seated.0 {
        EYE - head.translation.y
    } else {
        0.0
    };
    if !recenter.0 {
        return;
    }
    let (transform, player) = &mut *player;
    let yaw;
    (yaw, room.now) = recentered(player.yaw(), head);
    player.face(transform, yaw);
    room.previous = room.now;
    recenter.0 = false;
}

/// Until a recenter, the head can be anywhere, so its moves don't cross Portals.
fn hold_crossing(recenter: Res<Recenter>, mut last: ResMut<LastEye>) {
    if recenter.0 {
        last.0 = None;
    }
}

/// The player's yaw and the room's offset that put the head over the feet, facing `yaw`.
fn recentered(yaw: f32, head: &Transform) -> (f32, Vec3) {
    (yaw - yaw_of(head.rotation), -flat(head.translation))
}

/// Pulls the body after the head as the player walks in their room, as far as walls let it.
/// Leaning, within `LEASH` of the body, doesn't move it. The room stays put in the world; only
/// the stick, turns and arrivals move it.
fn follow_head(
    head: Single<&Transform, With<Head>>,
    recenter: Res<Recenter>,
    collision: Res<Collision>,
    movement: Res<Movement>,
    mut room: ResMut<Room>,
    mut player: Single<&mut Player>,
) {
    room.previous = room.now;
    let Collision::Built(world) = &*collision else {
        return;
    };
    // Until the recenter, the head's offset is where the player stands in their room.
    if recenter.0 {
        return;
    }
    let offset = room.now + flat(head.translation);
    let pull = offset.length() - LEASH;
    if pull <= 0.0 {
        return;
    }
    let turn = Quat::from_rotation_y(player.yaw());
    let moved = player.follow(world, &movement.0, turn * offset.normalize() * pull);
    room.now -= turn.inverse() * flat(moved);
}

/// Darkens the view as either eye nears a wall, and keeps it black while the head is in one the
/// body couldn't follow it through. What's behind an open Portal isn't in an eye's way.
fn fade(
    collision: Res<Collision>,
    loading: Res<Loading>,
    head: Single<&Transform, With<Head>>,
    mut eyes: Query<(Entity, &Transform, &Projection, &mut ColorGrading), With<XrCamera>>,
    views: Query<&View>,
    portals: Query<(&Portal, &GlobalTransform)>,
    root: Single<&Transform, With<XrTrackingRoot>>,
    player: Single<(&Transform, &Player)>,
) {
    let (player, mode) = (player.0, player.1.mode());
    let dark = match &*collision {
        Collision::Built(world) if !loading.0 && mode != Mode::Noclip => {
            let room = player.mul_transform(**root);
            let seen = room.transform_point(head.translation);
            let body = player.translation + Vec3::Y * head.translation.y;
            let clearance = eyes
                .iter()
                .map(|(entity, eye, projection, _)| {
                    let eye = room.mul_transform(*eye);
                    let at_a_portal = views.iter().filter(|v| v.viewer == entity).any(|view| {
                        portals.get(view.portal).is_ok_and(|(portal, at)| {
                            let into = at.affine().inverse().transform_point3(eye.translation);
                            into.xy().abs().cmple(portal.half_size).all() && into.z.abs() < REACH
                        })
                    });
                    if at_a_portal {
                        return f32::INFINITY;
                    }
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
    for (.., mut grading) in &mut eyes {
        grading.global.exposure = (1.0 - dark).log2().max(-30.0);
    }
}

/// Draws the room between its last two ticks, as `show` draws the feet.
fn show_room(
    time: Res<Time<Fixed>>,
    room: Res<Room>,
    mut root: Single<&mut Transform, With<XrTrackingRoot>>,
) {
    let across = room.previous.lerp(room.now, time.overstep_fraction());
    root.translation = across + Vec3::Y * room.lift;
}

/// The loading screen's rectangle, standing in the black space.
#[derive(Component)]
struct LoadingPortal;

/// In meters.
const RECTANGLE: Vec2 = Vec2::new(0.75, 1.0);
/// How far from the eyes it stands.
const AWAY: f32 = 2.5;

/// Stands the rectangle in front of the player when the loading screen comes up, and again when
/// an arrival or a recenter moves them, and hides the UI-only Place's room.
fn black_out(
    loading: Res<Loading>,
    looks: Res<Looks>,
    recenter: Res<Recenter>,
    mut arrived: MessageReader<Arrived>,
    old: Query<Entity, With<LoadingPortal>>,
    mut rooms: Query<&mut Visibility, With<UiRoom>>,
    head: Single<&Transform, With<Head>>,
    root: Single<&Transform, With<XrTrackingRoot>>,
    player: Single<&Transform, With<Player>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut commands: Commands,
) {
    let moved = arrived.read().count() > 0 || recenter.is_changed();
    for mut room in &mut rooms {
        room.set_if_neq(if loading.0 {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        });
    }
    if loading.0 && !moved && !old.is_empty() {
        return;
    }
    for rectangle in &old {
        commands.entity(rectangle).despawn();
    }
    if !loading.0 {
        return;
    }
    let head = player.mul_transform(**root).mul_transform(**head);
    let forward = flat(*head.forward()).normalize_or(Vec3::NEG_Z);
    commands.spawn((
        LoadingPortal,
        Mesh3d(meshes.add(Rectangle::from_size(RECTANGLE))),
        MeshMaterial3d(looks.loading.clone()),
        Transform::from_translation(head.translation + forward * AWAY).looking_to(forward, Vec3::Y),
    ));
}

fn turn(
    actions: Res<Actions>,
    session: Res<OxrSession>,
    laser: Res<Laser>,
    aiming: Res<Aiming>,
    time: Res<Time>,
    smooth: Res<SmoothTurning>,
    mut armed: ResMut<SnapTurn>,
    mut room: ResMut<Room>,
    head: Single<&Transform, With<Head>>,
    mut player: Single<(&mut Transform, &mut Player), Without<Head>>,
) {
    let Ok(stick) = actions.turn.state(&session, Path::NULL) else {
        return;
    };
    let busy = laser.on_panel && laser.hand == 1
        || aiming.0 == Some(1)
        || smooth.0 && rests(&actions, &session, 1);
    let seconds = smooth.0.then(|| time.delta_secs());
    let angle = turn_by(&mut armed.0, stick.current_state.x, busy, seconds);
    if angle == 0.0 {
        return;
    }
    let (transform, player) = &mut *player;
    let head = flat(head.translation);
    let Room { previous, now, .. } = &mut *room;
    *now = turned(*now, head, angle);
    if smooth.0 {
        player.turn(transform, -angle);
        // Both, so what's drawn between ticks carries on.
        *previous = turned(*previous, head, angle);
    } else {
        let yaw = player.yaw() - angle;
        player.face(transform, yaw);
        *previous = *now;
    }
}

/// How far a stick pushed `x` to the side turns the player: smoothly over `seconds`, or else in
/// steps, one each time it comes from the middle. While the stick is `busy` it turns nothing.
fn turn_by(armed: &mut bool, x: f32, busy: bool, seconds: Option<f32>) -> f32 {
    if x.abs() < RELEASE {
        *armed = true;
        return 0.0;
    }
    if busy {
        return 0.0;
    }
    if let Some(seconds) = seconds {
        let push = (x.abs() - RELEASE) / (1.0 - RELEASE);
        return SMOOTH * push * x.signum() * seconds;
    }
    if !*armed || x.abs() < PUSH {
        return 0.0;
    }
    *armed = false;
    SNAP * x.signum()
}

/// The room's offset after the player turns by `angle`, which keeps the head where it was: the
/// room turns about the head, which can be up to `LEASH` from the feet.
fn turned(room: Vec3, head: Vec3, angle: f32) -> Vec3 {
    Quat::from_rotation_y(angle) * (room + head) - head
}

fn walk(
    actions: Res<Actions>,
    session: Res<OxrSession>,
    laser: Res<Laser>,
    loading: Res<Loading>,
    scheme: Res<VrMovement>,
    status: Res<Status>,
    aims: Query<(&Transform, &Aim)>,
    root: Single<&Transform, With<XrTrackingRoot>>,
    mut player: Single<(&Transform, &mut Player)>,
) {
    let (transform, player) = &mut *player;
    let teleports = teleport_hand(*scheme, player.mode(), strict(&status)) == Some(0);
    if loading.0 || teleports || (laser.on_panel && laser.hand == 0) {
        player.wish(Vec3::ZERO);
        return;
    }
    let Ok(stick) = actions.walk.state(&session, Path::NULL) else {
        return;
    };
    let Vector2f { x, y } = stick.current_state;
    let steers = if player.mode() == Mode::Walking { 0 } else { 1 };
    let Some((aim, _)) = aims.iter().find(|(_, aim)| aim.0 == steers) else {
        return;
    };
    // Its `GlobalTransform` is last frame's, from before a Portal turned the player.
    let aim = transform.mul_transform(**root).mul_transform(*aim);
    let forward = match player.mode() {
        Mode::Walking => flat(*aim.forward()).normalize_or_zero(),
        Mode::Flying | Mode::Noclip => *aim.forward(),
    };
    let ahead = flat(forward).normalize_or_zero();
    let right = Vec3::new(-ahead.z, 0.0, ahead.x);
    player.wish((forward * y + right * x).clamp_length_max(1.0));
}

/// How far from a Vive trackpad's middle a click still jumps, from 0 to 1.
const PAD_MIDDLE: f32 = 0.5;

/// Whether the current Place lets nobody teleport.
fn strict(status: &Status) -> bool {
    (status.current.as_ref()).is_some_and(|c| c.manifest.movement.lock == Lock::Strict)
}

/// The hand whose stick teleports. A stick that has to walk or fly doesn't.
fn teleport_hand(scheme: VrMovement, mode: Mode, strict: bool) -> Option<usize> {
    match scheme {
        VrMovement::Walk => None,
        VrMovement::Teleport => (mode == Mode::Walking && !strict).then_some(0),
        VrMovement::Both => Some(1),
    }
}

/// Whether a stick is pushed forward, and not to the side as for turning.
fn forward(stick: Vec2) -> bool {
    stick.y > PUSH && stick.x.abs() < stick.y / 2.0
}

/// Whether a hand's stick starts aiming. The right one doesn't on its way back from a snap turn.
fn starts(hand: usize, stick: Vec2, armed: bool) -> bool {
    forward(stick) && (hand == 0 || armed)
}

/// Starts aiming once `hand`'s stick is pushed forward, and stops once it's let go, which it
/// returns.
fn lets_go(aiming: &mut Option<usize>, hand: usize, stick: Vec2, armed: bool) -> bool {
    if aiming.is_none() {
        *aiming = starts(hand, stick, armed).then_some(hand);
        return false;
    }
    let let_go = stick.length() <= RELEASE;
    if let_go {
        *aiming = None;
    }
    let_go
}

/// Stops aiming on arrival, and says why someone who only teleports walks in a strict Place, once
/// they can see it.
fn note_arrival(
    mut arrived: MessageReader<Arrived>,
    loading: Res<Loading>,
    status: Res<Status>,
    scheme: Res<VrMovement>,
    mut aiming: ResMut<Aiming>,
    mut due: Local<bool>,
    mut toasts: MessageWriter<Toast>,
) {
    if arrived.read().count() > 0 {
        aiming.0 = None;
        *due = true;
    }
    if !loading.0 && std::mem::take(&mut *due) && strict(&status) && *scheme == VrMovement::Teleport
    {
        toasts.write(Toast::TeleportingLocked);
    }
}

/// Aims while the stick is pushed forward, and teleports once it's let go.
fn teleport(
    (actions, session): (Res<Actions>, Res<OxrSession>),
    laser: Res<Laser>,
    scheme: Res<VrMovement>,
    status: Res<Status>,
    armed: Res<SnapTurn>,
    aimer: Aimer,
    aims: Query<(&Aim, &Transform)>,
    head: Single<&Transform, With<Head>>,
    root: Single<&Transform, With<XrTrackingRoot>>,
    mut aiming: ResMut<Aiming>,
    mut refused: Local<bool>,
    mut room: ResMut<Room>,
    mut last: ResMut<LastEye>,
    mut player: Single<
        (&mut Transform, &mut Player),
        (Without<Aim>, Without<Head>, Without<XrTrackingRoot>),
    >,
    (mut toasts, mut travel): (MessageWriter<Toast>, MessageWriter<Travel>),
) {
    let strict = strict(&status);
    let (transform, player) = &mut *player;
    let hand = teleport_hand(*scheme, player.mode(), strict)
        .filter(|hand| !(laser.on_panel && laser.hand == *hand));
    let stick = hand.and_then(|hand| {
        let stick = [&actions.walk, &actions.turn][hand].state(&session, Path::NULL);
        let stick = stick.ok().filter(|stick| stick.is_active)?.current_state;
        Some(Vec2::new(stick.x, stick.y))
    });
    let (Some(hand), Some(mut stick)) = (hand, stick) else {
        aiming.0 = None;
        return;
    };
    if rests(&actions, &session, hand) {
        stick = Vec2::ZERO;
    }
    if strict {
        let pushed = starts(hand, stick, armed.0);
        if pushed && !*refused {
            toasts.write(Toast::TeleportingLocked);
        }
        *refused = pushed || (*refused && stick.length() > RELEASE);
        return;
    }
    if !lets_go(&mut aiming.0, hand, stick, armed.0) {
        return;
    }
    let Some((_, aim)) = aims.iter().find(|(aim, _)| aim.0 == hand) else {
        return;
    };
    let room_now = transform.mul_transform(**root);
    let eye = room_now.transform_point(head.translation);
    let arc = aimer.aim(player, eye, &room_now.mul_transform(*aim));
    let Some(goal) = arc.goal.filter(|_| aimer.allows(player, &arc)) else {
        return;
    };
    match goal {
        Goal::Here(feet) => {
            player.put(transform, feet);
            room.now = -flat(head.translation);
            room.previous = room.now;
            // A jump past a Portal isn't walking through it.
            last.0 = None;
        }
        Goal::Through(portal, landing) => {
            if let Some(into) = aimer.enter(player, portal, eye, arc.end(), landing) {
                travel.write(into);
            }
        }
    }
}

/// How often what's reached by walking is worked out again while aiming, in seconds.
const RETHINK: f32 = 0.1;

/// Whether the teleport being aimed is allowed, which is worked out beside the frames.
#[derive(Default)]
struct Thinking {
    asked: f32,
    task: Option<Task<bool>>,
    allowed: Option<bool>,
}

fn show_arc(
    aiming: Res<Aiming>,
    time: Res<Time<Real>>,
    aimer: Aimer,
    aims: Query<(&Aim, &Transform)>,
    head: Single<&Transform, With<Head>>,
    root: Single<&Transform, With<XrTrackingRoot>>,
    player: Single<(&Transform, &Player)>,
    mut painter: Painter,
    mut thinking: Local<Thinking>,
) {
    painter.clear();
    let aim = aims.iter().find(|(aim, _)| Some(aim.0) == aiming.0);
    let Some((_, aim)) = aim else {
        *thinking = default();
        return;
    };
    let (transform, player) = *player;
    let room = transform.mul_transform(**root);
    let eye = room.transform_point(head.translation);
    let arc = aimer.aim(player, eye, &room.mul_transform(*aim));
    let now = time.elapsed_secs();
    let Thinking {
        asked,
        task,
        allowed,
    } = &mut *thinking;
    if let Some(answer) = task.as_mut().and_then(|task| block_on(poll_once(task))) {
        (*task, *allowed) = (None, Some(answer));
    }
    if task.is_none() && (allowed.is_none() || now - *asked >= RETHINK) {
        *asked = now;
        match aimer.judge(player, &arc) {
            Verdict::Known(answer) => *allowed = Some(answer),
            Verdict::Walk(walk) => {
                *task = Some(AsyncComputeTaskPool::get().spawn(async move { walk() }));
            }
        }
    }
    if let Some(allowed) = *allowed {
        painter.draw(&arc, allowed);
    }
}

fn press(
    actions: Res<Actions>,
    session: Res<OxrSession>,
    laser: Res<Laser>,
    loading: Res<Loading>,
    mut player: Single<&mut Player>,
    mut back: MessageWriter<GoBack>,
) {
    if pressed(&actions.back, &session) {
        back.write(GoBack);
    }
    let scrolls = laser.on_panel && laser.hand == 1;
    let in_middle = || {
        let pad = actions.turn.state(&session, Path::NULL);
        pad.is_ok_and(|pad| {
            let Vector2f { x, y } = pad.current_state;
            Vec2::new(x, y).length() < PAD_MIDDLE
        })
    };
    let on_pad = !scrolls && pressed(&actions.pad_click[1], &session) && in_middle();
    if !loading.0 && (on_pad || pressed(&actions.jump, &session)) {
        player.jump();
    }
}

/// Says which button opens the menu, once the player is in a Place and uses a stick or a trigger, as
/// the headset may not be on their head before that.
fn remind(
    actions: Res<Actions>,
    session: Res<OxrSession>,
    focused: Res<Focused>,
    loading: Res<Loading>,
    status: Res<Status>,
    panel: Res<Panel>,
    controllers: Query<&Controller>,
    mut said: Local<bool>,
    mut toasts: MessageWriter<Toast>,
) {
    if *said || !focused.0 || loading.0 || status.current.is_none() {
        return;
    }
    if panel.shows_menu() {
        *said = true;
        return;
    }
    let pushed = [&actions.walk, &actions.turn].iter().any(|stick| {
        let stick = stick.state(&session, Path::NULL);
        stick.is_ok_and(|s| Vec2::new(s.current_state.x, s.current_state.y).length() > PUSH)
    });
    if !pushed && !actions.select.iter().any(|s| pressed(s, &session)) {
        return;
    }
    if let Some(profile) = controllers.iter().find_map(Controller::profile) {
        *said = true;
        toasts.write(Toast::OpenPanel(Names::new(profile).menu));
    }
}

/// Whether a bool action went down since the last sync.
fn pressed(action: &Action<bool>, session: &OxrSession) -> bool {
    action
        .state(session, Path::NULL)
        .is_ok_and(|s| s.changed_since_last_sync && s.current_state)
}

fn held(action: &Action<bool>, session: &OxrSession) -> bool {
    action
        .state(session, Path::NULL)
        .is_ok_and(|s| s.current_state)
}

/// The menu button opens the panel in front of the head, or closes it. In a Place that's only a
/// page, it turns the panel to the menu and back.
fn summon(
    actions: Res<Actions>,
    session: Res<OxrSession>,
    head: Single<&GlobalTransform, With<Head>>,
    status: Res<Status>,
    mut panel: ResMut<Panel>,
    mut pointer: MessageWriter<PointerInput>,
    mut transforms: Query<&mut Transform>,
) {
    if !pressed(&actions.menu, &session) {
        return;
    }
    let has_page = has_page(&status);
    if !panel.open {
        panel.turn_to(has_page, &mut pointer);
        panel.open(&head, &mut transforms);
    } else if has_page {
        let page = !panel.page;
        panel.turn_to(page, &mut pointer);
    } else {
        panel.close(&mut pointer);
    }
}

/// Shows the open menu panel at the size and distance just set.
fn resize_panel(
    sizes: Res<PanelSizes>,
    status: Res<Status>,
    head: Single<&GlobalTransform, With<Head>>,
    mut panel: ResMut<Panel>,
    mut transforms: Query<&mut Transform>,
) {
    let has_scene = (status.current.as_ref()).is_some_and(|c| c.manifest.spawn.is_some());
    if has_scene {
        panel.size = sizes.menu;
        if panel.open {
            panel.open(&head, &mut transforms);
        }
    }
}

fn steady_aims(time: Res<Time<Real>>, mut aims: Query<(&mut Transform, &mut Steady)>) {
    for (mut aim, mut steady) in &mut aims {
        aim.rotation = steady.follow(aim.rotation, time.delta_secs());
    }
}

/// Points the laser from the hand whose trigger was pressed last. Its trigger presses, and its
/// grip is the right button.
fn point(
    actions: Res<Actions>,
    session: Res<OxrSession>,
    focused: Res<Focused>,
    mut laser: ResMut<Laser>,
    mut panel: ResMut<Panel>,
    mut pointer: MessageWriter<PointerInput>,
    showing: panels::Showing,
    mut focus: ResMut<InputFocus>,
    collision: Res<Collision>,
    player: Single<&Transform, With<Player>>,
    root: Single<&Transform, With<XrTrackingRoot>>,
    aims: Query<(&Transform, &Aim, &Children)>,
    quads: Query<&GlobalTransform>,
    mut beams: Query<
        (&mut Transform, &mut Visibility, Has<Dot>),
        (
            Or<(With<Beam>, With<Dot>)>,
            Without<Aim>,
            Without<Player>,
            Without<XrTrackingRoot>,
        ),
    >,
) {
    for (hand, select) in actions.select.iter().enumerate() {
        if pressed(select, &session) && hand != laser.hand {
            panel.release(&mut pointer);
            laser.hand = hand;
        }
    }
    let mut hit = None;
    for (aim, Aim(hand), children) in &aims {
        let active = *hand == laser.hand && panel.open && focused.0;
        let mut reach = LASER_REACH;
        if active {
            // Its `GlobalTransform` is last frame's.
            let aim = player.mul_transform(**root).mul_transform(*aim);
            hit = quads
                .get(panel.quad)
                .ok()
                .and_then(|quad| panels::hit(quad, aim.translation, *aim.forward()))
                // A drag goes on past the edge of what it began on.
                .filter(|(pixel, _)| panel.pressed().is_some() || showing.at(&panel, *pixel));
            if let Some((_, distance)) = hit {
                reach = distance;
            } else if let Collision::Built(world) = &*collision {
                let end = aim.translation + aim.forward() * LASER_REACH;
                reach -= world.blocked(aim.translation, end);
            }
        }
        for child in children {
            if let Ok((mut transform, mut visibility, dot)) = beams.get_mut(*child) {
                *visibility = if active && (!dot || reach < LASER_REACH) {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                };
                // The beam runs along the aim's -Z, from the hand to where it lands.
                if dot {
                    transform.translation = Vec3::NEG_Z * reach;
                    transform.scale = Vec3::splat(DOT * reach);
                } else {
                    transform.translation = Vec3::NEG_Z * reach / 2.0;
                    transform.scale = Vec3::new(1.0, 1.0, reach);
                }
            }
        }
    }
    laser.on_panel = hit.is_some();
    panel.point(hit.map(|(pixel, _)| pixel), &mut pointer);
    // Only a trigger pulled on the panel presses, not one held while sweeping onto it.
    let (select, squeeze) = (&actions.select[laser.hand], &actions.squeeze[laser.hand]);
    if pressed(select, &session) {
        panel.press(PointerButton::Primary, &mut pointer);
        if panel.open && !laser.on_panel {
            // As a click beside it does in the window, this closes a right-click menu.
            focus.clear();
        }
    } else if pressed(squeeze, &session) {
        panel.press(PointerButton::Secondary, &mut pointer);
    } else if !held(
        if panel.pressed() == Some(PointerButton::Primary) {
            select
        } else {
            squeeze
        },
        &session,
    ) {
        panel.release(&mut pointer);
    }
}

/// Whether the hand has a Vive trackpad that isn't clicked, where a thumb may only be resting.
fn rests(actions: &Actions, session: &OxrSession, hand: usize) -> bool {
    let vive = session
        .current_interaction_profile(actions.hands[hand])
        .is_ok_and(|profile| profile == actions.vive);
    vive && !held(&actions.pad_click[hand], session)
}

/// The laser hand's stick scrolls what the laser is on.
fn scroll(
    time: Res<Time>,
    actions: Res<Actions>,
    session: Res<OxrSession>,
    laser: Res<Laser>,
    panel: Res<Panel>,
    mut pointer: MessageWriter<PointerInput>,
) {
    if !laser.on_panel {
        return;
    }
    let hand = laser.hand;
    if rests(&actions, &session, hand) {
        return;
    }
    let stick = if hand == 0 {
        &actions.walk
    } else {
        &actions.turn
    };
    let Ok(stick) = stick.state(&session, Path::NULL) else {
        return;
    };
    let push = stick.current_state.y;
    if push.abs() > 0.1 {
        panel.scroll(push, time.delta_secs(), &mut pointer);
    }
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

    /// Where the head is from the feet, in the world, for a player's yaw and room offset.
    fn head_from_feet(yaw: f32, room: Vec3, head: Vec3) -> Vec3 {
        Quat::from_rotation_y(yaw) * (room + head)
    }

    #[test]
    fn a_stick_back_in_the_middle_teleports_again_after_a_snap_turn() {
        let ahead = Vec2::new(0.0, 0.9);
        let (mut armed, mut aiming) = (true, None);
        assert_eq!(turn_by(&mut armed, 0.9, false, None), SNAP);
        assert_eq!(turn_by(&mut armed, 0.9, false, None), 0.0);
        lets_go(&mut aiming, 1, ahead, armed);
        assert_eq!(aiming, None, "rolled forward from the turn");
        // On the menu's panel, where smooth turning is then picked.
        assert_eq!(turn_by(&mut armed, 0.0, true, None), 0.0);
        assert_eq!(turn_by(&mut armed, 0.9, true, Some(0.1)), 0.0);
        assert!(turn_by(&mut armed, -0.9, false, Some(0.1)) < 0.0);
        assert!(!lets_go(&mut aiming, 1, ahead, armed));
        assert_eq!(aiming, Some(1));
        assert!(!lets_go(&mut aiming, 1, ahead / 2.0, armed));
        assert!(lets_go(&mut aiming, 1, Vec2::ZERO, armed));
        assert_eq!(aiming, None);
    }

    #[test]
    fn a_strict_place_says_why_teleporting_is_off_once_its_loading_screen_is_gone() {
        use crate::places::tests::{app_with, to_the_meadow, travel};
        let mut app = app_with(|app| {
            app.add_message::<Toast>()
                .init_resource::<Aiming>()
                .insert_resource(VrMovement::Teleport)
                .insert_resource(Loading(true))
                .add_systems(Update, note_arrival);
        });
        let strict = to_the_meadow("strict-toast", "movement = (lock = Strict)", "");
        travel(&mut app, &strict);
        (0..5).for_each(|_| app.update());
        let told = |app: &App| !app.world().resource::<Messages<Toast>>().is_empty();
        assert!(!told(&app));
        app.insert_resource(Loading(false));
        app.update();
        assert!(told(&app));
    }

    #[test]
    fn a_slight_forward_push_while_turning_doesnt_teleport() {
        for (stick, teleports) in [
            ((0.0, 0.9), true),
            ((0.3, 0.9), true),
            ((0.9, 0.3), false),
            ((0.7, 0.71), false),
            ((0.0, 0.5), false),
            ((0.0, -1.0), false),
        ] {
            assert_eq!(forward(Vec2::from(stick)), teleports, "{stick:?}");
        }
    }

    #[test]
    fn someone_who_only_teleports_walks_in_a_strict_place_and_teleports_again_after() {
        let hand = |strict| teleport_hand(VrMovement::Teleport, Mode::Walking, strict);
        assert_eq!([true, false].map(hand), [None, Some(0)]);
    }

    #[test]
    fn a_snap_turn_keeps_the_heads_place() {
        let (room, head) = (Vec3::new(0.4, 0.0, -1.1), Vec3::new(0.2, 1.6, 0.1));
        let before = head_from_feet(0.3, room, head);
        let after = head_from_feet(0.3 - 0.5, turned(room, flat(head), 0.5), head);
        assert!(before.distance(after) < 1e-5, "{before} {after}");
    }

    #[test]
    fn recentering_puts_the_head_over_the_feet_facing_the_players_yaw() {
        let head = Transform::from_xyz(0.7, 1.6, -0.4).with_rotation(Quat::from_rotation_y(1.2));
        let (yaw, room) = recentered(0.3, &head);
        assert!(flat(head_from_feet(yaw, room, head.translation)).length() < 1e-5);
        assert!((yaw + yaw_of(head.rotation) - 0.3).abs() < 1e-5);
    }
}
