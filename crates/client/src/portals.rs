use std::f32::consts::PI;

use bevy::ecs::system::SystemParam;
use bevy::math::Affine3A;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use motor::Settings;
use place::{Address, Back, LoadDistance, Manifest, Sides, manifest};

use crate::faces::{Face, FaceMaterial};
use crate::frames::{self, FrameMesh};
use crate::labels::PortalLabel;
use crate::loading::Loading;
use crate::places::{
    Arrived, Current, Failed, Held, Place, Prefetching, Sites, Spawned, Status, Stays, Travel,
    Traveling, Unseen,
};
use crate::player::{Collision, Eye, Movement, Placing, Player, Showing, Walking};
use crate::ready::Ready;
use crate::settings::PortalDistances;

/// Shows each Portal in the manifest as a glowing panel and travels when the player walks through.
pub struct PortalsPlugin;

impl Plugin for PortalsPlugin {
    fn build(&self, app: &mut App) {
        // A Portal's GlobalTransform is only right after PostUpdate, so `enter` must never see
        // one spawned this frame. It's before `Traveling` so a crossing into a loaded Place
        // arrives the same frame.
        app.init_resource::<PlaceNames>()
            .init_resource::<LastEye>()
            .init_resource::<DeadEnds>()
            .add_systems(FixedUpdate, hold_off.after(Walking))
            .add_systems(
                Update,
                (
                    enter.after(Placing).before(spawn_portals).before(Traveling),
                    spawn_portals.after(Traveling).before(Prefetching),
                    arrive_eye.after(Showing),
                    (note_dead_ends, look).chain().after(Prefetching),
                    fetch_names.before(Prefetching),
                ),
            );
    }
}

#[derive(Component, Clone)]
pub struct Portal {
    pub name: Option<String>,
    /// Relative to the Place the Portal is in.
    pub target: String,
    pub half_size: Vec2,
    pub seamless: bool,
    cross_early: bool,
    pub back: Back,
    /// In metres, infinite for no limit, and `None` for the player's setting.
    pub load_distance: Option<f32>,
    /// Where it leads out of, in place of what `exit` gives.
    pub out: Option<Transform>,
    pub framed: bool,
}

impl Portal {
    /// From `point` to the nearest point of the opening of this Portal, at `at`.
    pub fn distance(&self, at: &Transform, point: Vec3) -> f32 {
        let point = at.compute_affine().inverse().transform_point3(point);
        let half_size = self.half_size.extend(0.0);
        point.distance(point.clamp(-half_size, half_size))
    }

    /// Whether `point` is within its load distance.
    pub fn near(&self, at: &Transform, point: Vec3, distances: &PortalDistances) -> bool {
        self.distance(at, point) <= self.load_distance.unwrap_or(distances.load)
    }

    /// Whether the straight line between two points passes through its opening.
    pub fn cuts(&self, at: &Transform, from: Vec3, to: Vec3) -> bool {
        let to_portal = at.compute_affine().inverse();
        let [from, to] = [from, to].map(|point| to_portal.transform_point3(point));
        let through = from.lerp(to, from.z / (from.z - to.z)).truncate();
        (from.z < 0.0) != (to.z < 0.0) && through.abs().cmple(self.half_size).all()
    }

    /// The frame it leads out of in `place`.
    pub fn exit(&self, place: &Manifest, fragment: Option<&str>) -> Transform {
        self.out
            .unwrap_or_else(|| exit(place, fragment, self.half_size))
    }
}

/// A Portal's face, which walking collision skips.
#[derive(Component)]
pub struct PortalPanel;

#[derive(Component)]
pub struct PortalBack;

/// Where the player's eye was drawn last frame, `None` when it can't be compared with this one.
#[derive(Resource, Default)]
pub struct LastEye(pub Option<Vec3>);

/// The farthest the eye goes in a frame beyond where the player's walking and falling can take it,
/// in metres. Anything more is a jump, such as a respawn or a headset finding its place again, and
/// doesn't cross Portals on its way.
const LONGEST_STEP: f32 = 0.5;
/// The least a crossing goes past the Portal, in metres.
const BARELY: f32 = 1e-4;

/// The player's feet, facing and velocity in the frame of the Portal they stepped into.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Crossing {
    /// Half the Portal's width and height.
    pub half_size: Vec2,
    pub offset: Vec3,
    pub yaw: f32,
    pub velocity: Vec3,
    /// The Portal's own `out`.
    pub out: Option<Transform>,
    /// The Portal, if its destination showed through it.
    pub seen_through: Option<Entity>,
    /// Where the feet land in the destination, for a teleport through the Portal.
    pub landing: Option<Vec3>,
}

/// Where and how the player stands on arrival.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub feet: Vec3,
    /// Radians about the vertical axis; at 0 the player faces -Z.
    pub yaw: f32,
    pub velocity: Vec3,
}

/// Where a Portal to `place` with this `fragment` leads out of: the frame of the Portal the
/// fragment or else the spawn names, or one standing at the spawn's position, facing its yaw. The
/// entered Portal's size is `half_size`, and their bottom edges line up.
pub fn exit(place: &Manifest, fragment: Option<&str>, half_size: Vec2) -> Transform {
    let mut out = match way(place, fragment) {
        Way::Portal(portal) => {
            let mut out = way_out(portal);
            out.translation.y -= portal.size[1] as f32 / 2.0;
            out
        }
        Way::Position(feet, yaw) => {
            Transform::from_translation(feet).with_rotation(Quat::from_rotation_y(yaw))
        }
    };
    out.translation.y += half_size.y;
    out
}

/// Which side of the Portal at `at` the point is on: 1 for its front, and -1 for its back.
pub fn side(at: &Transform, point: Vec3) -> f32 {
    let z = (at.compute_affine().inverse().transform_point3(point)).z;
    if z > 0.0 { 1.0 } else { -1.0 }
}

/// Carries a pose that is in front of the Portal at `from` to the matching pose at `to`, as a
/// crossing does.
pub fn through(from: &Transform, to: &Transform) -> Affine3A {
    to.compute_affine() * from.compute_affine().inverse()
}

/// A Portal's centre and turn, in which its front faces +Z.
fn frame(portal: &manifest::Portal) -> Transform {
    Transform::from_translation(Vec3::from_array(portal.center.map(|v| v as f32)))
        .with_rotation(Quat::from_rotation_y((portal.yaw as f32).to_radians()))
}

/// The frame a crossing comes out in, turned half way round so walking into a front comes out of
/// a front.
fn way_out(portal: &manifest::Portal) -> Transform {
    turned(frame(portal))
}

/// Turned half way round.
pub fn turned(mut frame: Transform) -> Transform {
    frame.rotate_local_y(PI);
    frame
}

/// Whether an eye that moved from `last` to `eye` went through the Portal at `portal`, with any of
/// a body `height` tall, now standing at `feet`, within the opening as it did. Walking and falling
/// can have moved the body by `reach`.
fn crosses(
    portal: &Transform,
    half_size: Vec2,
    back: Back,
    [last, eye]: [Vec3; 2],
    feet: Vec3,
    height: f32,
    reach: f32,
) -> bool {
    let to_portal = portal.compute_affine().inverse();
    let [from, to, feet] = [last, eye, feet].map(|p| to_portal.transform_point3(p));
    let behind = from.z <= 0.0;
    if behind == (to.z <= 0.0)
        || (behind && back != Back::Portal)
        || from.distance(to) > LONGEST_STEP + reach
    {
        return false;
    }
    let at = from.lerp(to, from.z / (from.z - to.z));
    let feet = feet.y + at.y - to.y;
    at.x.abs() <= half_size.x && feet <= half_size.y && feet + height >= -half_size.y
}

/// How far a body `height` tall standing at `feet` has to move to be `radius` from the Portal at
/// `portal`, as from a wall of its size.
fn push(portal: &Transform, half_size: Vec2, feet: Vec3, height: f32, radius: f32) -> Vec3 {
    let feet = portal.compute_affine().inverse().transform_point3(feet);
    if feet.y >= half_size.y || feet.y + height <= -half_size.y {
        return Vec3::ZERO;
    }
    let beside = feet.x - feet.x.clamp(-half_size.x, half_size.x);
    let off = Vec3::new(beside, 0.0, feet.z);
    let away = off.try_normalize().unwrap_or(Vec3::NEG_Z);
    portal.rotation * away * (radius - off.length()).max(0.0)
}

/// A body's feet, facing and velocity in the frame of the Portal at `portal`.
fn crossing(portal: &Transform, half_size: Vec2, feet: Vec3, yaw: f32, velocity: Vec3) -> Crossing {
    let to_portal = portal.compute_affine().inverse();
    Crossing {
        half_size,
        offset: to_portal.transform_point3(feet),
        yaw: yaw - portal.rotation.to_euler(EulerRot::YXZ).0,
        velocity: to_portal.transform_vector3(velocity),
        ..default()
    }
}

/// What someone arriving in a Place comes out of.
enum Way<'a> {
    Portal(&'a manifest::Portal),
    /// The spawn's feet and yaw, in radians.
    Position(Vec3, f32),
}

fn way<'a>(place: &'a Manifest, fragment: Option<&str>) -> Way<'a> {
    let spawn = place
        .spawn
        .as_ref()
        .expect("only Places with a scene, and so a spawn, are arrived in");
    if let Some(portal) = named(place, fragment).or_else(|| named(place, spawn.portal.as_deref())) {
        return Way::Portal(portal);
    }
    let center = spawn
        .center
        .expect("a spawn without a position names a Portal");
    Way::Position(
        Vec3::from_array(center.map(|v| v as f32)),
        (spawn.yaw as f32).to_radians(),
    )
}

/// Whether an arrival at `fragment` comes out at the spawn's position, not of a Portal.
pub fn at_spawn(place: &Manifest, fragment: Option<&str>) -> bool {
    matches!(way(place, fragment), Way::Position(..))
}

fn named<'a>(manifest: &'a Manifest, name: Option<&str>) -> Option<&'a manifest::Portal> {
    name.and_then(|name| {
        manifest
            .portals
            .iter()
            .find(|p| p.name.as_deref() == Some(name))
    })
}

/// Arriving as the player crossed into the Portal they left, out of what `exit` gives. With no
/// crossing, just in front of the Portal named `name` facing away, as if they had walked through,
/// or at the spawn when the Place has no Portal by that name, which can be another Portal.
pub fn arrival(
    manifest: &Manifest,
    name: Option<&str>,
    crossing: Option<Crossing>,
    body_radius: f32,
) -> Pose {
    if let Some((crossing, out)) = crossing.and_then(|c| Some((c, c.out?))) {
        return Pose {
            feet: out.transform_point(crossing.offset),
            yaw: out.rotation.to_euler(EulerRot::YXZ).0 + crossing.yaw,
            velocity: out.rotation * crossing.velocity,
        };
    }
    let (yaw, half_size, ahead) = match way(manifest, name) {
        Way::Portal(portal) => (
            (portal.yaw as f32).to_radians() + PI,
            Vec2::from_array(portal.size.map(|v| v as f32 / 2.0)),
            body_radius,
        ),
        Way::Position(_, yaw) => (yaw, Vec2::ZERO, 0.0),
    };
    let at_spawn = named(manifest, name).is_none();
    let crossing = crossing.unwrap_or_else(|| Crossing {
        half_size,
        offset: Vec3::new(0.0, -half_size.y, -ahead),
        ..default()
    });
    let out = exit(manifest, name, crossing.half_size);
    let mut feet = out.transform_point(crossing.offset);
    if at_spawn {
        // The entered Portal may hang above its floor, which would put the feet under the spawn's.
        feet.y = feet.y.max(out.translation.y - crossing.half_size.y);
    }
    Pose {
        feet,
        yaw: yaw + crossing.yaw,
        velocity: out.rotation * crossing.velocity,
    }
}

/// A sign that shows the target Place's name. Until a name is known it has no `PortalLabel`, so
/// it draws nothing rather than the target, which the name would replace moments later.
#[derive(Component)]
#[require(Transform, Visibility)]
struct TakesName {
    address: Address,
    /// What the sign shows if the name can't be fetched.
    fallback: String,
    sides: Sides,
}

/// `look` sets what depends on how the Portal stands.
fn portal_sign(text: &str, sides: Sides) -> PortalLabel {
    PortalLabel {
        name: text.into(),
        address: None,
        state: Face::Far,
        two_sided: sides == Sides::Both,
    }
}

/// Stands in for the name of a Place that has none yet.
fn last_part(target: &str) -> &str {
    let mut parts = target.split(['/', '\\']).rev();
    parts.find(|part| !part.is_empty()).unwrap_or(target)
}

/// An address as a label shows it. A long one loses its middle, never the site's name or the last
/// part.
fn shorten(address: &str) -> String {
    let address = address.strip_prefix("place://").unwrap_or(address);
    let slash = |c| c == '/' || c == '\\';
    let (Some(first), Some(last)) = (address.find(slash), address.rfind(slash)) else {
        return address.into();
    };
    let middle = &address[first..last];
    let over = address.chars().count().saturating_sub(LONGEST_ADDRESS);
    if over == 0 || middle.is_empty() {
        return address.into();
    }
    let kept = middle.chars().count().saturating_sub(over + 1);
    let kept: String = middle.chars().take(kept).collect();
    format!("{}{kept}…{}", &address[..first], &address[last..])
}

/// The names of Places seen this session, so signs show them as soon as they spawn.
#[derive(Resource, Default)]
pub struct PlaceNames(Vec<(Address, String)>);

impl PlaceNames {
    /// `address` has no fragment.
    pub fn get(&self, address: &Address) -> Option<&str> {
        self.0
            .iter()
            .find(|(a, _)| a == address)
            .map(|(_, name)| name.as_str())
    }

    fn insert(&mut self, address: Address, name: String) {
        match self.0.iter_mut().find(|(a, _)| *a == address) {
            Some((_, old)) => *old = name,
            None => self.0.push((address, name)),
        }
    }
}

/// Fetches a Portal target's manifest for its name.
#[derive(Component)]
#[require(Stays)]
struct NameFetch {
    address: Address,
    task: Option<Task<Option<Manifest>>>,
}

/// Between a Portal's opening and its label, in metres.
const LABEL_GAP: f32 = 0.06;
/// How near the player is to the nearest Portal for its label to show its address, in metres.
const CLOSE: f32 = 4.0;
/// How many characters of an address fit on a label.
const LONGEST_ADDRESS: usize = 40;
const MAX_NAME_FETCHES: usize = 4;

/// What a Portal's sign shows, and whether it shows the target Place's name in its place.
fn first_label(portal: &manifest::Portal) -> Option<(&str, bool)> {
    if portal.show_label == Sides::None {
        return None;
    }
    Some(match &portal.label {
        Some(label) => (label, false),
        None => (&portal.target, true),
    })
}

/// The address a sign takes its name from, if it takes one and its target resolves.
fn name_source(portal: &manifest::Portal, here: &Address) -> Option<Address> {
    let (_, takes_name) = first_label(portal)?;
    takes_name
        .then(|| here.resolve(&portal.target).ok())?
        .map(|address| address.without_fragment())
}

/// Each address other than `here` whose name a sign needs, once.
fn names_to_fetch(portals: &[manifest::Portal], here: &Address) -> Vec<Address> {
    let mut addresses = Vec::new();
    for address in portals.iter().filter_map(|p| name_source(p, here)) {
        if address != *here && !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    addresses
}

/// The addresses that failed to load since the player last arrived somewhere, for the Portals that
/// only load their destination once walked into.
#[derive(Resource, Default)]
struct DeadEnds(Vec<Address>);

fn note_dead_ends(
    status: Res<Status>,
    mut dead_ends: ResMut<DeadEnds>,
    mut place: Local<Option<Entity>>,
) {
    let now = status.current.as_ref().map(|c| c.root);
    if *place != now {
        *place = now;
        dead_ends.0.clear();
    }
    let failed = status.failed.as_ref();
    if let Some(Ok(address)) = failed.map(|a| Address::parse(a)) {
        let address = address.without_fragment();
        if !dead_ends.0.contains(&address) {
            dead_ends.0.push(address);
        }
    }
}

/// Shows how each Portal stands on its label, and on its face if it has no view.
fn look(
    status: Res<Status>,
    gates: Gates,
    dead_ends: Res<DeadEnds>,
    player: Single<&Transform, With<Player>>,
    portals: Query<(&Portal, &Transform, &ChildOf)>,
    panels: Query<(&ChildOf, &MeshMaterial3d<FaceMaterial>), With<PortalPanel>>,
    mut labels: Query<(&ChildOf, &mut PortalLabel)>,
    mut materials: ResMut<Assets<FaceMaterial>>,
) {
    let gate = |portal: &Portal, at: &Transform, place: &ChildOf| {
        let current = (status.current.as_ref()).filter(|c| c.root == place.parent())?;
        let gate = gates.gate(portal, at, player.translation, &current.address);
        Some((gate, current))
    };
    let stands = |portal: &Portal, gate: Option<(Gate, &Current)>| match gate {
        Some((Gate::NeverOpens, current)) => match current.address.resolve(&portal.target) {
            Ok(address) if !dead_ends.0.contains(&address.without_fragment()) => Face::Open,
            _ => Face::Failed,
        },
        Some((Gate::Failed | Gate::BadTarget, _)) => Face::Failed,
        Some((Gate::Open, _)) => Face::Open,
        Some((Gate::Loading, _)) => Face::Loading,
        None if !portal.seamless => Face::Open,
        Some((Gate::TooFar, _)) | None => Face::Far,
    };
    let root = status.current.as_ref().map(|c| c.root);
    let nearest = (labels.iter())
        .filter_map(|(label_of, _)| {
            let (portal, at, place) = portals.get(label_of.parent()).ok()?;
            let distance = portal.distance(at, player.translation);
            (Some(place.parent()) == root && distance < CLOSE)
                .then_some((label_of.parent(), distance))
        })
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(portal, _)| portal);
    for (label_of, mut label) in &mut labels {
        let Ok((portal, at, place)) = portals.get(label_of.parent()) else {
            continue;
        };
        let address = (status.current.as_ref())
            .filter(|_| nearest == Some(label_of.parent()))
            .map(|c| match c.address.resolve(&portal.target) {
                Ok(address) => shorten(&address.to_string()),
                Err(_) => shorten(&portal.target),
            });
        let now = PortalLabel {
            address,
            state: stands(portal, gate(portal, at, place)),
            ..label.clone()
        };
        label.set_if_neq(now);
    }
    for (panel, material) in &panels {
        let Ok((portal, at, place)) = portals.get(panel.parent()) else {
            continue;
        };
        let face = match gate(portal, at, place) {
            // Its panel is hidden once the view shows.
            Some((Gate::Open, _)) => Face::Loading,
            gate => stands(portal, gate),
        };
        if materials.get(&material.0).is_some_and(|m| m.face != face) {
            materials.get_mut(&material.0).unwrap().face = face;
        }
    }
}

/// Adds Portals to Places.
#[derive(SystemParam)]
pub struct Builder<'w, 's> {
    pub commands: Commands<'w, 's>,
    names: ResMut<'w, PlaceNames>,
    meshes: ResMut<'w, Assets<Mesh>>,
    faces: ResMut<'w, Assets<FaceMaterial>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
}

impl Builder<'_, '_> {
    /// Stands the Portal in the Place at `root`, whose address is `here`.
    pub fn add(
        &mut self,
        root: Entity,
        here: &Address,
        portal: &manifest::Portal,
        cross_early: bool,
        out: Option<Transform>,
    ) -> Entity {
        let size = Vec2::from_array(portal.size.map(|v| v as f32));
        // The panels' materials draw only the front of a face.
        let mut panel = Rectangle::from_size(size).mesh().build();
        let back = panel.clone().rotated_by(Quat::from_rotation_y(PI));
        if portal.back == Back::Portal {
            panel.merge(&back).expect("both have the same attributes");
        }
        let entity = self
            .commands
            .spawn((
                Portal {
                    name: portal.name.clone(),
                    target: portal.target.clone(),
                    half_size: size / 2.0,
                    seamless: portal.seamless,
                    cross_early: portal.cross_early.unwrap_or(cross_early),
                    back: portal.back,
                    load_distance: portal.load_distance.map(LoadDistance::metres),
                    out,
                    framed: portal.frame,
                },
                frame(portal),
                Visibility::default(),
                ChildOf(root),
            ))
            .with_child((
                PortalPanel,
                Mesh3d(self.meshes.add(panel)),
                MeshMaterial3d(self.faces.add(FaceMaterial {
                    face: Face::Far,
                    size,
                })),
            ))
            .id();
        if portal.back == Back::Solid {
            self.commands.entity(entity).with_child((
                PortalBack,
                Mesh3d(self.meshes.add(back)),
                MeshMaterial3d(self.materials.add(Color::srgb(0.12, 0.14, 0.18))),
            ));
        }
        if portal.frame {
            for (mesh, material) in frames::meshes(size / 2.0) {
                self.commands.entity(entity).with_child((
                    FrameMesh,
                    Mesh3d(self.meshes.add(mesh)),
                    MeshMaterial3d(self.materials.add(material)),
                ));
            }
        }
        let Some((text, _)) = first_label(portal) else {
            return entity;
        };
        let at = Transform::from_xyz(0.0, size.y / 2.0 + LABEL_GAP, 0.0);
        let mut sign = self.commands.spawn((at, ChildOf(entity)));
        match name_source(portal, here) {
            Some(address) => {
                if let Some(name) = self.names.get(&address) {
                    sign.insert(portal_sign(name, portal.show_label));
                }
                sign.insert(TakesName {
                    address,
                    fallback: last_part(text).into(),
                    sides: portal.show_label,
                });
            }
            None => {
                sign.insert(portal_sign(text, portal.show_label));
            }
        }
        entity
    }

    /// Fetches the names these Portals' signs need.
    pub fn fetch_names(&mut self, root: Entity, here: &Address, portals: &[manifest::Portal]) {
        for address in names_to_fetch(portals, here) {
            self.commands.entity(root).with_child(NameFetch {
                address,
                task: None,
            });
        }
    }
}

fn spawn_portals(mut spawned: MessageReader<Spawned>, mut builder: Builder) {
    for Spawned {
        root,
        address,
        manifest,
    } in spawned.read()
    {
        // So a sign back to this Place already knows its name.
        let names = &mut builder.names;
        names.insert(address.clone(), manifest.name.clone());
        for portal in &manifest.portals {
            builder.add(*root, address, portal, manifest.cross_early, None);
        }
        builder.fetch_names(*root, address, &manifest.portals);
    }
}

/// An arrival moves the eye without walking there. After a crossing it's just past the Portal,
/// and the slightest move back in the next frame has to cross again.
fn arrive_eye(
    mut arrived: MessageReader<Arrived>,
    player: Single<&Transform, With<Player>>,
    eye: Single<&Transform, With<Eye>>,
    mut last: ResMut<LastEye>,
) {
    if let Some(arrived) = arrived.read().last() {
        let eye = player.transform_point(eye.translation);
        last.0 = arrived.crossing.map(|_| eye);
    }
}

fn fetch_names(
    mut commands: Commands,
    mut fetches: Query<(Entity, &mut NameFetch, &ChildOf)>,
    mut signs: Query<(Entity, &TakesName, Option<&mut PortalLabel>)>,
    mut names: ResMut<PlaceNames>,
    mut unseen: ResMut<Unseen>,
    (held, sites): (Res<Held>, Option<Res<Sites>>),
) {
    let mut running = fetches.iter().filter(|(_, f, _)| f.task.is_some()).count();
    let mut asked = Vec::new();
    for (entity, mut fetch, parent) in &mut fetches {
        // The version of a Place before a reload may have left one too.
        let asks = (parent.parent(), fetch.address.clone());
        if asked.contains(&asks) {
            running -= usize::from(fetch.task.is_some());
            commands.entity(entity).despawn();
            continue;
        }
        asked.push(asks);
        let Some(task) = &mut fetch.task else {
            let refused = sites
                .as_ref()
                .is_some_and(|sites| !sites.has(&fetch.address));
            if refused || held.holds(&fetch.address) {
                for (sign, takes_name, text) in &signs {
                    if takes_name.address == fetch.address && text.is_none() {
                        (commands.entity(sign))
                            .insert(portal_sign(&takes_name.fallback, takes_name.sides));
                    }
                }
                continue;
            }
            if running < MAX_NAME_FETCHES {
                let address = fetch.address.clone();
                fetch.task = Some(AsyncComputeTaskPool::get().spawn(async move {
                    place::load(&address).ok().map(|(_, manifest)| manifest)
                }));
                running += 1;
            }
            continue;
        };
        let Some(manifest) = block_on(poll_once(task)) else {
            continue;
        };
        commands.entity(entity).despawn();
        running -= 1;
        if let Some(manifest) = &manifest {
            names.insert(fetch.address.clone(), manifest.name.clone());
            unseen.note(&fetch.address, manifest);
        }
        let name = manifest.map(|m| m.name);
        for (sign, takes_name, text) in &mut signs {
            if takes_name.address != fetch.address {
                continue;
            }
            match (text, &name) {
                // Only a real change touches the text, since any write redraws and resizes the sign.
                (Some(mut text), Some(name)) if text.name != *name => text.name = name.clone(),
                (Some(_), _) => {}
                // A failed fetch keeps a known name, and otherwise shows the target.
                (None, name) => {
                    let text = name.as_ref().unwrap_or(&takes_name.fallback);
                    commands
                        .entity(sign)
                        .insert(portal_sign(text, takes_name.sides));
                }
            }
        }
    }
}

/// How a Portal of the current Place stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gate {
    /// Its destination shows through it.
    Open,
    Loading,
    Failed,
    /// Farther from the player than its load distance.
    TooFar,
    /// It isn't seamless, or its destination refuses seamless visits or is `Held`.
    NeverOpens,
    /// Its target isn't an address.
    BadTarget,
}

/// What decides how the current Place's Portals stand.
#[derive(SystemParam)]
pub struct Gates<'w, 's> {
    ready: Query<'w, 's, &'static Place, With<Ready>>,
    failed: Res<'w, Failed>,
    unseen: Res<'w, Unseen>,
    held: Res<'w, Held>,
    distances: Res<'w, PortalDistances>,
}

impl Gates<'_, '_> {
    fn is_ready(&self, address: &Address) -> bool {
        self.ready.iter().any(|p| p.address == *address)
    }

    /// Whether the Place at `address` never shows through Portals of `current`. It does through its
    /// own.
    fn refuses(&self, address: &Address, current: &Address) -> bool {
        *address != current.without_fragment()
            && (self.unseen.contains(address) || self.held.holds(address))
    }

    /// Whether walking into `portal` crosses: once its destination is ready, or if waiting
    /// wouldn't open it.
    pub fn lets_through(&self, portal: &Portal, current: &Address) -> bool {
        let Ok(address) = current.resolve(&portal.target) else {
            return true;
        };
        let address = address.without_fragment();
        portal.cross_early
            || !portal.seamless
            || self.failed.contains(&address)
            || self.refuses(&address, current)
            || self.is_ready(&address)
    }

    /// How `portal`, at `at`, stands for a player at `player`.
    pub fn gate(&self, portal: &Portal, at: &Transform, player: Vec3, current: &Address) -> Gate {
        if !portal.seamless {
            return Gate::NeverOpens;
        }
        let Ok(address) = current.resolve(&portal.target) else {
            return Gate::BadTarget;
        };
        let address = address.without_fragment();
        let near = portal.near(at, player, &self.distances);
        if self.refuses(&address, current) {
            Gate::NeverOpens
        } else if near && self.is_ready(&address) {
            Gate::Open
        } else if self.failed.contains(&address) {
            Gate::Failed
        } else if near {
            Gate::Loading
        } else {
            Gate::TooFar
        }
    }
}

/// Keeps the body off each solid back: from behind, and from the front while the Portal is shut.
fn hold_off(
    loading: Res<Loading>,
    gates: Gates,
    portals: Query<(&Portal, &Transform, &ChildOf), Without<Player>>,
    status: Res<Status>,
    mut player: Single<(&Transform, &mut Player)>,
    collision: Res<Collision>,
    movement: Res<Movement>,
) {
    let (Some(current), Collision::Built(world), false) = (&status.current, &*collision, loading.0)
    else {
        return;
    };
    let (drawn, player) = &mut *player;
    for (portal, at, parent) in &portals {
        if portal.back != Back::Solid || parent.parent() != current.root {
            continue;
        }
        // Where the body was last drawn, since `enter` compares that: a tick may already be past
        // the Portal of a player who is about to cross it.
        let behind = (at.rotation.inverse() * (drawn.translation - at.translation)).z <= 0.0;
        if behind || !gates.lets_through(portal, &current.address) {
            let Settings { height, radius, .. } = movement.0;
            let by = push(at, portal.half_size, player.feet(), height, radius);
            player.shift(world, &movement.0, by);
        }
    }
}

fn into(portal: &Portal, crossing: Crossing) -> Travel {
    Travel {
        from_portal: true,
        crossing: Some(Crossing {
            out: portal.out,
            ..crossing
        }),
        ..Travel::to(portal.target.clone())
    }
}

/// A teleport through a Portal from `from`'s side: to `landing`, or as if stepping in at `point`.
pub fn teleport(
    portal: &Portal,
    at: &Transform,
    [from, point]: [Vec3; 2],
    yaw: f32,
    landing: Option<Vec3>,
) -> Travel {
    let mut crossing = crossing(at, portal.half_size, point, yaw, Vec3::ZERO);
    crossing.offset.y = -portal.half_size.y;
    crossing.offset.z = BARELY * -side(at, from);
    into(
        portal,
        Crossing {
            landing,
            ..crossing
        },
    )
}

fn enter(
    loading: Res<Loading>,
    gates: Gates,
    portals: Query<(Entity, &Portal, &GlobalTransform, &ChildOf)>,
    status: Res<Status>,
    mut player: Single<(&Transform, &mut Player)>,
    eye: Single<&Transform, With<Eye>>,
    movement: Res<Movement>,
    mut last: ResMut<LastEye>,
    mut travel: MessageWriter<Travel>,
) {
    let (transform, player) = &mut *player;
    let reach = player.take_reach();
    let eye = transform.transform_point(eye.translation);
    let (Some(last), Some(current), false) = (last.0.replace(eye), &status.current, loading.0)
    else {
        return;
    };
    for (entity, portal, global, parent) in &portals {
        let entrance = global.compute_transform();
        let feet = transform.translation;
        if parent.parent() == current.root
            && crosses(
                &entrance,
                portal.half_size,
                portal.back,
                [last, eye],
                feet,
                movement.0.height,
                reach,
            )
            && gates.lets_through(portal, &current.address)
        {
            let gate = gates.gate(portal, &entrance, feet, &current.address);
            let (yaw, velocity) = (player.yaw(), player.velocity());
            // A head in a headset can lean away from the body, which would be left behind.
            let feet = eye.with_y(feet.y);
            let mut crossing = crossing(&entrance, portal.half_size, feet, yaw, velocity);
            // Rounding mustn't leave an eye that barely crossed on the side it came from.
            crossing.offset.z = crossing.offset.z.abs().max(BARELY) * -side(&entrance, last);
            crossing.seen_through = (gate == Gate::Open).then_some(entity);
            travel.write(into(portal, crossing));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::tests::{app_with, example, travel};
    use crate::waiting::{until, wait_for};

    fn portal(target: &str, label: Option<&str>, show_label: Sides) -> manifest::Portal {
        manifest::Portal {
            target: target.into(),
            center: [0.0; 3],
            size: [1.0; 2],
            name: None,
            yaw: 0.0,
            label: label.map(Into::into),
            show_label,
            seamless: true,
            cross_early: None,
            back: Back::Portal,
            load_distance: Some(LoadDistance::Unlimited),
            frame: false,
        }
    }

    #[test]
    fn a_sign_shows_its_label_else_the_target_or_its_name() {
        assert_eq!(
            first_label(&portal("a", Some("To A"), Sides::Both)),
            Some(("To A", false))
        );
        assert_eq!(
            first_label(&portal("a", None, Sides::Both)),
            Some(("a", true))
        );
        assert_eq!(first_label(&portal("a", Some("To A"), Sides::None)), None);
    }

    #[test]
    fn fetches_each_needed_name_once() {
        let here = Address::folder("/places/home");
        let portals = [
            portal("a", None, Sides::Both),
            portal("./a", None, Sides::Both),
            portal("b", Some("To B"), Sides::Both),
            portal("c", None, Sides::None),
            portal("d", None, Sides::Both),
            portal("#e", None, Sides::Both),
        ];
        let expected = ["a", "d"].map(|t| here.resolve(t).unwrap());
        assert_eq!(names_to_fetch(&portals, &here), expected);
    }

    /// A manifest with one Portal named `gate` at `center`, turned `yaw` degrees.
    fn linked(center: [f64; 3], yaw: f64) -> Manifest {
        let mut gate = portal("x", None, Sides::Both);
        gate.name = Some("gate".into());
        gate.center = center;
        gate.size = [1.5, 2.0];
        gate.yaw = yaw;
        Manifest {
            version: manifest::VERSION.into(),
            name: "A".into(),
            scene: Some("s.gltf".into()),
            parts: vec![],
            spawn: Some(manifest::Spawn {
                center: Some([0.0; 3]),
                yaw: 0.0,
                portal: None,
            }),
            ui: None,
            portals: vec![gate],
            labels: vec![],
            capture_mouse: false,
            cross_early: false,
            seamless_visits: true,
            sky: place::Sky::None,
            movement: default(),
        }
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        a.distance(b) < 1e-5
    }

    #[test]
    fn a_crossing_comes_out_of_the_linked_portal_turned_with_it() {
        let crossing = Crossing {
            half_size: Vec2::new(0.75, 1.0),
            offset: Vec3::new(0.2, -1.0, 0.1),
            yaw: 0.3,
            velocity: Vec3::new(0.0, 0.0, -2.0),
            ..default()
        };
        let pose = arrival(
            &linked([10.0, 1.0, 0.0], 90.0),
            Some("gate"),
            Some(crossing),
            0.3,
        );
        // Turned a quarter counter-clockwise, the Portal's front (the way out) is world +X.
        assert!(
            close(pose.feet, Vec3::new(9.9, 0.0, 0.2)),
            "{:?}",
            pose.feet
        );
        assert!((pose.yaw - (1.5 * PI + 0.3)).abs() < 1e-5);
        assert!(close(pose.velocity, Vec3::new(2.0, 0.0, 0.0)));
    }

    #[test]
    fn a_typed_name_arrives_just_in_front_facing_away() {
        let pose = arrival(&linked([0.0, 1.0, 5.0], 0.0), Some("gate"), None, 0.3);
        assert!(
            close(pose.feet, Vec3::new(0.0, 0.0, 5.3)),
            "{:?}",
            pose.feet
        );
        assert_eq!((pose.yaw, pose.velocity), (PI, Vec3::ZERO));
    }

    #[test]
    fn an_unknown_or_missing_name_arrives_at_the_spawn_facing_its_yaw() {
        let mut place = linked([0.0; 3], 0.0);
        place.spawn = Some(manifest::Spawn {
            center: Some([1.0, 0.0, 2.0]),
            yaw: 180.0,
            portal: None,
        });
        for name in [Some("other"), None] {
            let pose = arrival(&place, name, None, 0.3);
            assert_eq!(
                (pose.feet, pose.velocity),
                (Vec3::new(1.0, 0.0, 2.0), Vec3::ZERO)
            );
            assert!((pose.yaw - std::f32::consts::PI).abs() < 1e-5);
        }
    }

    #[test]
    fn a_view_shows_the_place_from_where_crossing_arrives() {
        let from = linked([0.0, 1.0, 0.0], 0.0);
        let mut to = linked([10.0, 1.0, 0.0], 90.0);
        to.spawn = Some(manifest::Spawn {
            center: Some([1.0, 0.0, 2.0]),
            yaw: 30.0,
            portal: None,
        });
        // A gate 3 m tall, on the floor.
        let mut to_a_gate = spawning_at_the_gate([10.0, 1.5, 0.0], 90.0);
        to_a_gate.portals[0].size[1] = 3.0;
        let entrance = frame(&from.portals[0]);
        let half_size = Vec2::new(0.75, 1.0);
        let feet = Vec3::new(0.2, 0.0, -0.1);
        let facing = |yaw| Quat::from_rotation_y(yaw) * Vec3::NEG_Z;
        for (to, name) in [
            (&to, Some("gate")),
            (&to, None),
            (&to_a_gate, Some("gate")),
            (&to_a_gate, None),
        ] {
            let view = through(&entrance, &exit(to, name, half_size));
            // Walking in the front, and in the back.
            for yaw in [0.3, PI] {
                let entered = crossing(&entrance, half_size, feet, yaw, Vec3::ZERO);
                let pose = arrival(to, name, Some(entered), 0.3);
                assert!(close(view.transform_point3(feet), pose.feet));
                assert!(close(view.transform_vector3(facing(yaw)), facing(pose.yaw)));
                assert!(pose.feet.y.abs() < 1e-5, "{}", pose.feet);
            }
        }
    }

    /// Such a manifest whose spawn is that Portal.
    fn spawning_at_the_gate(center: [f64; 3], yaw: f64) -> Manifest {
        let mut place = linked(center, yaw);
        place.spawn = Some(manifest::Spawn {
            center: None,
            yaw: 0.0,
            portal: Some("gate".into()),
        });
        place
    }

    #[test]
    fn a_spawn_at_a_portal_arrives_as_its_name_does() {
        let mut place = spawning_at_the_gate([5.0, 1.0, 5.0], 90.0);
        let mut door = place.portals[0].clone();
        door.name = Some("door".into());
        door.center = [-5.0, 1.0, 0.0];
        place.portals.push(door);
        let entered = |height| Crossing {
            half_size: Vec2::new(0.75, 1.0),
            offset: Vec3::new(0.2, height, 0.1),
            yaw: 0.3,
            velocity: Vec3::NEG_Z,
            ..default()
        };
        let arrives = |name, crossing| arrival(&place, name, crossing, 0.3);
        for crossing in [None, Some(entered(-1.0))] {
            for name in [None, Some("other")] {
                assert_eq!(arrives(name, crossing), arrives(Some("gate"), crossing));
            }
        }
        assert!(arrives(Some("door"), None).feet.x < 0.0);
        // Someone who walks in below their Portal's edge isn't put under the gate's.
        assert!(arrives(None, Some(entered(-1.5))).feet.y.abs() < 1e-5);
    }

    /// Whether a player 1.8 m tall, their eye 1.6 m up, crosses a Portal 1.5 m wide and 2 m tall
    /// standing on the ground at the origin, as their feet go from `from` to `to`.
    fn walks_through(back: Back, from: Vec3, to: Vec3) -> bool {
        let gate = frame(&linked([0.0, 1.0, 0.0], 0.0).portals[0]);
        let eyes = [from, to].map(|feet| feet + Vec3::Y * 1.6);
        crosses(&gate, Vec2::new(0.75, 1.0), back, eyes, to, 1.8, 0.0)
    }

    #[test]
    fn walking_through_crosses_from_either_side() {
        let (front, behind) = (Vec3::new(0.7, 0.0, 0.05), Vec3::new(0.7, 0.0, -0.05));
        assert!(walks_through(Back::Portal, front, behind));
        assert!(walks_through(Back::Portal, behind, front));
        assert!(!walks_through(Back::Portal, front, front * 0.5));
    }

    #[test]
    fn a_portal_with_a_solid_back_or_none_crosses_only_from_the_front() {
        let (front, behind) = (Vec3::new(0.7, 0.0, 0.05), Vec3::new(0.7, 0.0, -0.05));
        for back in [Back::Solid, Back::None] {
            assert!(walks_through(back, front, behind));
            assert!(!walks_through(back, behind, front));
        }
    }

    #[test]
    fn passing_beside_or_over_doesnt_cross_but_jumping_through_does() {
        let step =
            |x, y| walks_through(Back::Portal, Vec3::new(x, y, 0.05), Vec3::new(x, y, -0.05));
        assert!(!step(0.8, 0.0));
        assert!(!step(0.0, 2.1));
        assert!(step(0.0, 1.0));
        let (over, below_the_top) = (Vec3::new(0.0, 2.25, 0.2), Vec3::new(0.0, 1.95, -0.15));
        assert!(!walks_through(Back::Portal, over, below_the_top));
    }

    #[test]
    fn a_sudden_jump_across_doesnt_cross() {
        assert!(!walks_through(
            Back::Portal,
            Vec3::new(0.0, 0.0, 0.4),
            Vec3::new(0.0, 0.0, -0.4)
        ));
    }

    #[test]
    fn an_eye_in_front_of_a_portal_is_carried_behind_its_link() {
        let half_size = Vec2::new(0.75, 1.0);
        let from = frame(&linked([0.0, 1.0, 0.0], 0.0).portals[0]);
        let to = exit(&linked([10.0, 1.0, 0.0], 90.0), Some("gate"), half_size);
        let carried = through(&from, &to);
        // 2 m in front of the first, so 2 m behind the second, whose front is world +X.
        assert!(close(
            carried.transform_point3(Vec3::new(0.0, 1.6, 2.0)),
            Vec3::new(8.0, 1.6, 0.0)
        ));
        assert!(close(carried.transform_vector3(Vec3::NEG_Z), Vec3::X));
    }

    #[test]
    fn a_portal_without_a_named_link_leads_out_of_the_spawn_at_its_own_height() {
        let mut place = linked([0.0; 3], 0.0);
        place.spawn = Some(manifest::Spawn {
            center: Some([1.0, 0.0, 2.0]),
            yaw: 180.0,
            portal: None,
        });
        let half_size = Vec2::new(0.75, 1.0);
        for name in [Some("other"), None] {
            let out = exit(&place, name, half_size);
            assert!(close(out.translation, Vec3::new(1.0, 1.0, 2.0)));
            assert!(close(out.forward().into(), Vec3::Z));
        }
    }

    #[test]
    fn a_long_address_keeps_its_site_and_its_last_part() {
        for (address, shown) in [
            ("place://example.com/meadow", "example.com/meadow"),
            ("place://localhost:8080", "localhost:8080"),
            (
                "place://example.com/a/long/way/down/to/the/far/meadow#pond",
                "example.com/a/long/way/down…/meadow#pond",
            ),
            (
                "place://a-site-with-a-very-long-name.example.com/x/meadow",
                "a-site-with-a-very-long-name.example.com…/meadow",
            ),
        ] {
            assert_eq!(shorten(address), shown);
        }
    }

    #[test]
    fn a_label_shows_how_its_portal_stands_and_close_to_it_the_address() {
        let mut app = app_with(crate::places::tests::add_walking);
        travel(&mut app, &example(""));
        let mut labels = app.world_mut().query::<(&PortalLabel, &ChildOf)>();
        let mut portals = app.world_mut().query::<(&Portal, &Transform)>();
        until(&mut app, |app| {
            (labels.iter(app.world())).any(|(label, _)| label.name == "Meadow")
        });
        let mut label_from = |app: &mut App, metres: f32| {
            let (_, entity) = (labels.iter(app.world()))
                .find(|(label, _)| label.name == "Meadow")
                .unwrap();
            let (_, at) = portals.get(app.world(), entity.parent()).unwrap();
            let feet = at.transform_point(Vec3::new(0.0, -1.0, metres));
            crate::places::tests::stand(app, feet);
            app.update();
            let close = labels
                .iter(app.world())
                .filter(|(l, _)| l.address.is_some());
            assert!(close.count() <= 1);
            let (label, _) = (labels.iter(app.world()))
                .find(|(label, _)| label.name == "Meadow")
                .unwrap();
            label.clone()
        };
        assert_eq!(label_from(&mut app, CLOSE + 0.5).address, None);
        let close = label_from(&mut app, CLOSE - 0.5).address.unwrap();
        assert!(close.ends_with("/meadow#home"), "{close}");
        assert_eq!(label_from(&mut app, 500.0).state, Face::Far);
    }

    /// Each sign in the arrival that takes a name, and the text it draws, once they exist.
    fn signs_on_arrival(app: &mut App, target: &str) -> Vec<(String, Option<String>)> {
        travel(app, target);
        let root = app
            .world()
            .resource::<Status>()
            .current
            .as_ref()
            .unwrap()
            .root;
        let mut query = app
            .world_mut()
            .query::<(Entity, &TakesName, Option<&PortalLabel>)>();
        let mut parents = app.world_mut().query::<&ChildOf>();
        wait_for(|| {
            let parents = parents.query(app.world());
            let signs: Vec<_> = query
                .iter(app.world())
                .filter(|(sign, ..)| parents.root_ancestor(*sign) == root)
                .map(|(_, t, text)| (t.fallback.clone(), text.map(|t| t.name.clone())))
                .collect();
            if signs.is_empty() {
                app.update();
                return None;
            }
            Some(signs)
        })
    }

    #[test]
    fn a_sign_draws_nothing_until_it_has_its_name_then_has_it_on_later_arrivals() {
        let mut app = app_with(|app| _ = app.add_plugins(PortalsPlugin));
        let back_home = |text| vec![("..#meadow".to_string(), text)];
        assert_eq!(
            signs_on_arrival(&mut app, &example("meadow")),
            back_home(None)
        );
        let mut texts = app.world_mut().query::<&PortalLabel>();
        until(&mut app, |app| texts.iter(app.world()).next().is_some());
        assert_eq!(texts.iter(app.world()).next().unwrap().name, "Home");
        // Home's sign to the Meadow knows its name from the visit just made.
        let home = signs_on_arrival(&mut app, &example(""));
        let to_meadow = home.iter().find(|(target, _)| target == "meadow#home");
        assert_eq!(to_meadow.unwrap().1.as_deref(), Some("Meadow"));
        assert_eq!(
            signs_on_arrival(&mut app, &example("meadow")),
            back_home(Some("Home".into()))
        );
    }
}
