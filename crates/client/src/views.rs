use bevy::asset::embedded_asset;
use bevy::camera::primitives::{Frustum, Sphere};
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraProjection, Hdr, RenderTarget, SubCameraView};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::light::NotShadowCaster;
use bevy::math::{Affine3A, Vec3A};
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{MaterialPipeline, MaterialPipelineKey};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, Extent3d, RenderPipelineDescriptor, SpecializedMeshPipelineError, TextureFormat,
};
use bevy::shader::ShaderRef;
use bevy::transform::helper::TransformHelper;

use crate::places::{PREFETCH_DISTANCE, Place, Status};
use crate::player::{Player, Showing};
use crate::portals::{self, Portal, PortalBox};
use crate::sky::{self, Gradient};

/// Shows, through each open Portal near the player, its destination as seen from where the player
/// looks, like a window.
pub struct ViewsPlugin;

impl Plugin for ViewsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "portal_view.wesl");
        app.add_plugins(MaterialPlugin::<ViewMaterial>::default())
            .add_systems(
                Update,
                (see_current_place, update_views).chain().after(Showing),
            );
    }
}

/// A camera the player sees through, and the render layer of the Portal views made for it.
#[derive(Component)]
pub struct Viewer(pub usize);

/// The desktop window's viewer layer; each VR eye's follows it.
pub const DESKTOP_VIEWER: usize = 1;

/// The fraction of a viewer's resolution a view renders at. A placeholder.
const VIEW_SCALE: f32 = 0.5;

/// The camera showing one Portal's destination to one viewer.
#[derive(Component)]
pub(crate) struct View {
    portal: Entity,
    pub viewer: Entity,
    layer: usize,
    surface: Entity,
    image: Handle<Image>,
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

/// Shows a view's image where it lies on the viewer's screen.
#[derive(Asset, AsBindGroup, TypePath, Clone)]
struct ViewMaterial {
    #[texture(0)]
    #[sampler(1)]
    image: Handle<Image>,
}

impl Material for ViewMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://placefinder/portal_view.wesl".into()
    }

    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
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

/// The player's cameras see the current Place and their own views.
fn see_current_place(
    status: Res<Status>,
    places: Query<&Place>,
    viewers: Query<(Entity, &Viewer, Option<&RenderLayers>)>,
    mut commands: Commands,
) {
    let place = status
        .current
        .as_ref()
        .and_then(|c| places.get(c.root).ok());
    for (entity, viewer, layers) in &viewers {
        let mut wanted = RenderLayers::from_layers(&[0, viewer.0]);
        if let Some(place) = place {
            wanted = wanted.with(place.layer);
        }
        if layers != Some(&wanted) {
            commands.entity(entity).insert(wanted);
        }
    }
}

/// What a view should show this frame.
struct Wanted {
    portal: Entity,
    viewer: Entity,
    viewer_layer: usize,
    place: Entity,
    layer: usize,
    entrance: Transform,
    half_size: Vec3,
    exit: Exit,
    camera: Transform,
    projection: Oblique,
    size: UVec2,
    in_view: bool,
}

/// Spawns, moves and removes the views of the current Place's open Portals: those within the
/// prefetch distance whose destination is loaded. Each viewer gets its own view of each.
fn update_views(
    status: Res<Status>,
    places: Query<(Entity, &Place)>,
    portals: Query<(Entity, &Portal, &Transform, &ChildOf, &Children), Without<View>>,
    mut boxes: Query<&mut Visibility, With<PortalBox>>,
    player: Single<&Transform, (With<Player>, Without<View>)>,
    viewers: Query<(Entity, &Viewer, &Camera, &Projection, &Frustum), Without<View>>,
    // The helper reads every Transform, and only the views' cameras are moved.
    mut transforms: ParamSet<(
        TransformHelper,
        Query<(Entity, &mut View, &mut Transform, &mut Projection, &mut Camera)>,
    )>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ViewMaterial>>,
    gradient: Res<Gradient>,
    mut commands: Commands,
) {
    let mut wanted = Vec::new();
    let mut open = Vec::new();
    for (entity, portal, entrance, parent, _) in &portals {
        let Some(current) = status
            .current
            .as_ref()
            .filter(|c| c.root == parent.parent())
        else {
            continue;
        };
        if entrance.translation.distance(player.translation) > PREFETCH_DISTANCE {
            continue;
        }
        let Ok(address) = current.address.resolve(&portal.target) else {
            continue;
        };
        let key = address.without_fragment();
        let Some((place, destination)) = places.iter().find(|(_, p)| p.address == key) else {
            continue;
        };
        open.push(entity);
        let exit = portals::exit(&destination.manifest, address.fragment(), portal.half_size);
        let through = portals::through(entrance, &exit);
        for (viewer, Viewer(viewer_layer), camera, projection, frustum) in &viewers {
            let Some(size) = camera.physical_target_size().filter(|_| camera.is_active) else {
                continue;
            };
            let Ok(eye) = transforms.p0().compute_global_transform(viewer) else {
                continue;
            };
            // The destination's side of its Portal is the one away from the eye's side of this.
            let side = entrance
                .compute_affine()
                .inverse()
                .transform_point3(eye.translation())
                .z
                .signum();
            let normal = exit.rotation * Vec3::Z * -side;
            let carrying = Exit {
                through,
                // Past the far face of the destination Portal, so its own box doesn't cover the
                // view.
                point: exit.translation + normal * (portal.half_size.z + 0.01),
                normal,
            };
            let viewer_projection = projection.get_clip_from_view();
            let (camera, clip_from_view) = carry(&carrying, eye.affine(), viewer_projection);
            wanted.push(Wanted {
                portal: entity,
                viewer,
                viewer_layer: *viewer_layer,
                place,
                layer: destination.layer,
                entrance: *entrance,
                half_size: portal.half_size,
                exit: carrying,
                camera: Transform::from_matrix(camera.into()),
                projection: Oblique {
                    viewer: viewer_projection,
                    clip_from_view,
                    far: projection.far(),
                },
                size: (size.as_vec2() * VIEW_SCALE).as_uvec2().max(UVec2::ONE),
                in_view: frustum.intersects_sphere(
                    &Sphere {
                        center: entrance.translation.into(),
                        radius: portal.half_size.length(),
                    },
                    true,
                ),
            });
        }
    }
    for (entity, _, _, _, children) in &portals {
        let visibility = if open.contains(&entity) {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        for child in children {
            if let Ok(mut shown) = boxes.get_mut(*child) {
                shown.set_if_neq(visibility);
            }
        }
    }
    for (entity, mut view, mut transform, mut projection, mut camera) in &mut transforms.p1() {
        let Some(index) = wanted
            .iter()
            .position(|w| (w.portal, w.viewer, w.layer) == (view.portal, view.viewer, view.layer))
        else {
            commands.entity(entity).despawn();
            commands.entity(view.surface).despawn();
            continue;
        };
        let w = wanted.swap_remove(index);
        view.exit = w.exit;
        *transform = w.camera;
        if let Projection::Custom(custom) = &mut *projection
            && let Some(oblique) = custom.get_mut::<Oblique>()
        {
            *oblique = w.projection;
        }
        camera.is_active = w.in_view;
        if let Some(image) = images.get(&view.image)
            && image.size() != w.size
        {
            images.get_mut(&view.image).unwrap().resize(Extent3d {
                width: w.size.x,
                height: w.size.y,
                ..default()
            });
        }
    }
    for w in wanted {
        let image = images.add(Image::new_target_texture(
            w.size.x,
            w.size.y,
            TextureFormat::Rgba16Float,
            None,
        ));
        let surface = commands
            .spawn((
                Mesh3d(meshes.add(Rectangle::new(w.half_size.x * 2.0, w.half_size.y * 2.0))),
                MeshMaterial3d(materials.add(ViewMaterial {
                    image: image.clone(),
                })),
                w.entrance,
                RenderLayers::layer(w.viewer_layer),
                NotShadowCaster,
            ))
            .id();
        let (_, destination) = places.get(w.place).unwrap();
        let mut camera = commands.spawn((
            View {
                portal: w.portal,
                viewer: w.viewer,
                layer: w.layer,
                surface,
                image: image.clone(),
                exit: w.exit,
            },
            sky::camera(),
            Camera {
                order: -1,
                is_active: w.in_view,
                ..default()
            },
            RenderTarget::Image(image.into()),
            Projection::custom(w.projection),
            RenderLayers::layer(w.layer),
            // The viewer tonemaps the view along with the rest of its frame.
            Tonemapping::None,
            DebandDither::Disabled,
            w.camera,
        ));
        sky::show(&mut camera, destination.manifest.sky, &gradient);
        camera.insert(Hdr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
