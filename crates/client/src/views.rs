use bevy::camera::primitives::{Frustum, Sphere};
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{
    Camera3dDepthLoadOp, CameraMainTextureUsages, CameraOutputMode, CameraProjection,
    MsaaWriteback, RenderTarget, SubCameraView,
};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::math::{Affine3A, Vec3A};
use bevy::prelude::*;
use bevy::transform::helper::TransformHelper;
use place::Back;

use crate::cuts::{Cut, Cuts, CutsPlugin, Rect3d};
use crate::loading::Loading;
use crate::places::{Place, Status};
use crate::player::{Player, Showing};
use crate::portals::{self, Portal, PortalPanel};
use crate::ready::Ready;
use crate::settings::PortalDistances;
use crate::sky::{self, Gradient};

/// Shows, through each open Portal near the player, its destination as seen from where the player
/// looks, like a window.
pub struct ViewsPlugin;

impl Plugin for ViewsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(CutsPlugin).add_systems(
            Update,
            (see_current_place, update_views, remove_orphans)
                .chain()
                .after(Showing),
        );
    }
}

/// A camera the player sees through.
#[derive(Component)]
pub struct Viewer;

/// The camera drawing one Portal's destination into one viewer's frame, before the viewer draws.
#[derive(Component)]
pub(crate) struct View {
    portal: Entity,
    pub viewer: Entity,
    layer: usize,
    pub exit: Exit,
}

/// How a view carries its viewer's eye through the Portal pair, and its near plane, in world
/// space with its normal pointing away from the camera.
#[derive(Clone, Copy)]
pub(crate) struct Exit {
    through: Affine3A,
    point: Vec3,
    normal: Vec3,
}

/// Where a view's camera is for an eye at `eye`, and its projection from the eye's.
pub(crate) fn carry(exit: &Exit, eye: Affine3A, eye_projection: Mat4) -> (Affine3A, Mat4) {
    let camera = exit.through * eye;
    let view_from_world = camera.inverse();
    let normal = view_from_world.transform_vector3(exit.normal);
    let point = view_from_world.transform_point3(exit.point);
    let plane = normal.extend(-normal.dot(point));
    (camera, oblique(eye_projection, plane))
}

/// A viewer's projection with its near plane bent onto the destination Portal's plane, so
/// nothing between the camera and that Portal shows.
#[derive(Clone, Copy, Debug)]
struct Oblique {
    viewer: Mat4,
    clip_from_view: Mat4,
    far: f32,
}

impl CameraProjection for Oblique {
    fn get_clip_from_view(&self) -> Mat4 {
        self.clip_from_view
    }

    fn get_clip_from_view_for_sub(&self, _: &SubCameraView) -> Mat4 {
        self.clip_from_view
    }

    fn update(&mut self, _: f32, _: f32) {}

    fn far(&self) -> f32 {
        self.far
    }

    fn get_frustum_corners(&self, z_near: f32, z_far: f32) -> [Vec3A; 8] {
        let view_from_clip = self.viewer.inverse();
        let corners = [(1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0)];
        let at = |z: f32, (x, y): (f32, f32)| {
            let point = view_from_clip.project_point3(Vec3::new(x, y, 1.0));
            Vec3A::from(point * (z / point.z))
        };
        let near = corners.map(|c| at(z_near, c));
        let far = corners.map(|c| at(z_far, c));
        [
            near[0], near[1], near[2], near[3], far[0], far[1], far[2], far[3],
        ]
    }
}

/// `clip_from_view` with its near plane moved onto `plane`, given in view space as a normal
/// pointing away from the camera and `w` = -(normal · any point on it). Lengyel's oblique near
/// plane, for Bevy's reversed depth, as `PerspectiveProjection::near_clip_plane` does it, but
/// for any projection, since a VR eye's isn't a `PerspectiveProjection`.
fn oblique(mut clip_from_view: Mat4, plane: Vec4) -> Mat4 {
    let corner = Vec4::new(plane.x.signum(), plane.y.signum(), 0.0, 1.0);
    let far_corner = clip_from_view.inverse() * corner;
    let w_row = clip_from_view.row(3);
    let depth_row = w_row - plane * (w_row.dot(far_corner) / plane.dot(far_corner));
    clip_from_view.x_axis.z = depth_row.x;
    clip_from_view.y_axis.z = depth_row.y;
    clip_from_view.z_axis.z = depth_row.z;
    clip_from_view.w_axis.z = depth_row.w;
    clip_from_view
}

/// The player's cameras see the current Place, unless the loading screen is up, and what's outside
/// every Place.
fn see_current_place(
    status: Res<Status>,
    loading: Res<Loading>,
    places: Query<&Place>,
    viewers: Query<(Entity, Option<&RenderLayers>), With<Viewer>>,
    mut commands: Commands,
) {
    let place = status
        .current
        .as_ref()
        .filter(|_| !loading.0)
        .and_then(|c| places.get(c.root).ok());
    for (entity, layers) in &viewers {
        let mut wanted = RenderLayers::layer(0);
        if let Some(place) = place {
            wanted = wanted.with(place.layer);
        }
        if layers != Some(&wanted) {
            commands.entity(entity).insert(wanted);
        }
    }
}

/// However far away it is: `bevy_mod_xr` gives a headset's eyes a far plane 0.1 m away.
fn in_view(frustum: &Frustum, bounds: &Sphere) -> bool {
    frustum.intersects_sphere(bounds, false)
}

/// What a view should show this frame.
struct Wanted {
    portal: Entity,
    place: Entity,
    layer: usize,
    distance: f32,
    corners: Rect3d,
    exit: Exit,
    camera: Transform,
    projection: Oblique,
}

/// Spawns, moves and removes the views of the current Place's open Portals: those within the
/// Portal's load distance whose destination is ready. Each viewer gets its own view of each it can
/// see.
fn update_views(
    status: Res<Status>,
    loading: Res<Loading>,
    places: Query<(Entity, &Place), With<Ready>>,
    portals: Query<(Entity, &Portal, &Transform, &ChildOf, &Children), Without<View>>,
    mut panels: Query<&mut Visibility, With<PortalPanel>>,
    player: Single<&Transform, (With<Player>, Without<View>)>,
    mut viewers: Query<
        (
            Entity,
            &mut Camera,
            &Projection,
            &RenderTarget,
            &Msaa,
            &CameraMainTextureUsages,
        ),
        (With<Viewer>, Without<View>),
    >,
    // The helper reads every Transform, and only the views' cameras are moved.
    mut transforms: ParamSet<(
        TransformHelper,
        Query<(
            Entity,
            &mut View,
            &mut Transform,
            &mut Projection,
            &mut Camera,
            &mut Cuts,
        )>,
    )>,
    gradient: Res<Gradient>,
    distances: Res<PortalDistances>,
    mut commands: Commands,
) {
    let mut open = Vec::new();
    for (entity, portal, entrance, parent, children) in &portals {
        let destination = status
            .current
            .as_ref()
            .filter(|c| c.root == parent.parent() && portal.seamless && !loading.0)
            .filter(|_| portal.near(entrance, player.translation, &distances))
            .and_then(|c| Some((c.root, c.address.resolve(&portal.target).ok()?)))
            .and_then(|(current, address)| {
                let key = address.without_fragment();
                let (place, destination) =
                    (places.iter()).find(|(_, place)| place.address == key)?;
                if !destination.manifest.seamless_visits && place != current {
                    return None;
                }
                let exit = portal.exit(&destination.manifest, address.fragment());
                Some((place, destination.layer, exit))
            });
        let visibility = if destination.is_some() {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        for child in children {
            if let Ok(mut shown) = panels.get_mut(*child) {
                shown.set_if_neq(visibility);
            }
        }
        if let Some((place, layer, exit)) = destination {
            open.push((entity, portal, entrance, place, layer, exit));
        }
    }

    for (viewer, mut camera, projection, target, msaa, usages) in &mut viewers {
        let mut wanted = Vec::new();
        if let Ok(eye) = transforms.p0().compute_global_transform(viewer)
            && camera.is_active
        {
            // The camera's own is last frame's, from another Place if the player just arrived.
            let frustum = projection.compute_frustum(&eye);
            for (entity, portal, entrance, place, layer, exit) in &open {
                let bounds = Sphere {
                    center: entrance.translation.into(),
                    radius: portal.half_size.length(),
                };
                if !in_view(&frustum, &bounds) {
                    continue;
                }
                // The destination's side of its Portal is the one away from the eye's side of
                // this.
                let side = entrance
                    .compute_affine()
                    .inverse()
                    .transform_point3(eye.translation())
                    .z
                    .signum();
                if portal.back != Back::Portal && side < 0.0 {
                    continue;
                }
                let normal = exit.rotation * Vec3::Z * -side;
                let exit = Exit {
                    through: portals::through(entrance, exit),
                    // Just past the destination Portal, so its own panel doesn't cover the view.
                    point: exit.translation + normal * 0.001,
                    normal,
                };
                let viewer_projection = projection.get_clip_from_view();
                let (view, clip_from_view) = carry(&exit, eye.affine(), viewer_projection);
                let Vec2 { x, y } = portal.half_size;
                wanted.push(Wanted {
                    portal: *entity,
                    place: *place,
                    layer: *layer,
                    distance: entrance.translation.distance(eye.translation()),
                    corners: [(-x, -y), (x, -y), (x, y), (-x, y)]
                        .map(|(x, y)| entrance.transform_point(Vec3::new(x, y, 0.0))),
                    exit,
                    camera: Transform::from_matrix(view.into()),
                    projection: Oblique {
                        viewer: viewer_projection,
                        clip_from_view,
                        far: projection.far(),
                    },
                });
            }
        }
        // Nearer Portals draw over farther ones.
        wanted.sort_by(|a, b| b.distance.total_cmp(&a.distance));
        let cuts = |kind, portals| Cuts {
            viewer,
            kind,
            portals,
        };
        commands
            .entity(viewer)
            .insert(cuts(Cut::Hole, wanted.iter().map(|w| w.corners).collect()));

        // The first camera to draw clears the frame they share, and the rest draw over it.
        let clear = |first| {
            if first {
                ClearColorConfig::Default
            } else {
                ClearColorConfig::None
            }
        };
        camera.clear_color = if loading.0 {
            ClearColorConfig::Custom(Color::BLACK)
        } else {
            clear(wanted.is_empty())
        };
        camera.msaa_writeback = MsaaWriteback::Off;
        let first_order = camera.order - wanted.len() as isize;

        let mut shown = Vec::new();
        for (entity, mut view, mut transform, mut projection, mut camera, mut cuts) in
            &mut transforms.p1()
        {
            if view.viewer != viewer {
                continue;
            }
            let Some(index) = wanted
                .iter()
                .position(|w| (w.portal, w.layer) == (view.portal, view.layer))
            else {
                commands.entity(entity).despawn();
                continue;
            };
            shown.push(index);
            let w = &wanted[index];
            view.exit = w.exit;
            *transform = w.camera;
            if let Projection::Custom(custom) = &mut *projection
                && let Some(oblique) = custom.get_mut::<Oblique>()
            {
                *oblique = w.projection;
            }
            camera.order = first_order + index as isize;
            camera.clear_color = clear(index == 0);
            cuts.portals = vec![w.corners];
        }
        for (index, w) in wanted.into_iter().enumerate() {
            if shown.contains(&index) {
                continue;
            }
            let (_, destination) = places.get(w.place).unwrap();
            let mut camera = commands.spawn((
                View {
                    portal: w.portal,
                    viewer,
                    layer: w.layer,
                    exit: w.exit,
                },
                cuts(Cut::Window, vec![w.corners]),
                sky::camera(Camera3dDepthLoadOp::Clear(1.0)),
                Camera {
                    order: first_order + index as isize,
                    clear_color: clear(index == 0),
                    msaa_writeback: MsaaWriteback::Off,
                    output_mode: CameraOutputMode::Skip,
                    ..default()
                },
                // Bevy shares the viewer's frame with cameras whose target, samples and usages
                // match its own.
                (target.clone(), *msaa, *usages),
                Projection::custom(w.projection),
                RenderLayers::layer(w.layer),
                // The viewer tonemaps the view along with the rest of its frame.
                Tonemapping::None,
                DebandDither::Disabled,
                w.camera,
            ));
            sky::show(&mut camera, destination.manifest.sky, &gradient);
        }
    }
}

/// Removes the views of viewers that are gone, as when a headset's session ends.
fn remove_orphans(
    views: Query<(Entity, &View)>,
    viewers: Query<(), With<Viewer>>,
    mut commands: Commands,
) {
    for (entity, view) in &views {
        if !viewers.contains(view.viewer) {
            commands.entity(entity).despawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_headsets_eye_sees_a_portal_across_the_room_but_not_behind_it() {
        use bevy_mod_xr::camera::{Fov, XrProjection, calculate_projection};
        let near = 0.1;
        let fov = Fov {
            angle_left: -0.8,
            angle_right: 0.7,
            angle_down: -0.8,
            angle_up: 0.8,
        };
        let eye = Projection::custom(XrProjection {
            projection_matrix: calculate_projection(near, fov),
            near,
        });
        let frustum = eye.compute_frustum(&GlobalTransform::IDENTITY);
        let portal = |z: f32| Sphere {
            center: Vec3A::new(0.0, 0.0, z),
            radius: 1.2,
        };
        assert!(in_view(&frustum, &portal(-10.0)));
        assert!(!in_view(&frustum, &portal(10.0)));
    }

    #[test]
    fn the_near_plane_clips_what_is_in_front_of_the_destination_portal() {
        let viewer = bevy::math::proj::perspective_infinite_reverse(1.0, 1.5, 0.1);
        // A plane 3 m ahead, turned, its normal pointing away from the camera.
        let normal = Vec3::new(0.3, 0.1, -1.0).normalize();
        let on_plane = Vec3::new(0.2, -0.1, -3.0);
        let plane = normal.extend(-normal.dot(on_plane));
        let clip_from_view = oblique(viewer, plane);
        let depth = |point: Vec3| {
            let clip = clip_from_view * point.extend(1.0);
            clip.z / clip.w
        };
        for offset in [-2.0, -0.5, 0.5, 2.0, 50.0] {
            let point = on_plane + normal * offset + normal.any_orthonormal_vector() * 0.3;
            let depth = depth(point);
            if offset < 0.0 {
                assert!(depth > 1.0, "{offset} in front shows at depth {depth}");
            } else {
                assert!(
                    (0.0..1.0).contains(&depth),
                    "{offset} behind is clipped at {depth}"
                );
            }
        }
        // It only bends depth, so the picture lines up with the viewer's.
        let point = on_plane + normal;
        let (a, b) = (
            viewer * point.extend(1.0),
            clip_from_view * point.extend(1.0),
        );
        assert!((a.xy() / a.w - b.xy() / b.w).length() < 1e-5);
    }
}
