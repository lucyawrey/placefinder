use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::Core3dSystems;
use bevy::core_pipeline::core_3d::{CORE_3D_DEPTH_FORMAT, main_opaque_pass_3d};
use bevy::core_pipeline::schedule::Core3d;
use bevy::mesh::VertexBufferLayout;
use bevy::prelude::*;
use bevy::render::render_resource::{
    BufferUsages, CachedRenderPipelineId, ColorTargetState, ColorWrites, CompareFunction,
    DepthStencilState, FragmentState, MultisampleState, PipelineCache, PrimitiveState,
    RawBufferVec, RenderPassDescriptor, RenderPipelineDescriptor, SpecializedRenderPipeline,
    SpecializedRenderPipelines, StoreOp, TextureFormat, VertexFormat, VertexState, VertexStepMode,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::{ExtractedView, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use std::ops::Range;

/// Cuts Portals' shapes into cameras' frames, so that a camera which draws a destination before
/// its viewer draws shows only through the Portal.
pub struct CutsPlugin;

impl Plugin for CutsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "portal_cut.wesl");
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<SpecializedRenderPipelines<CutPipeline>>()
            .insert_resource(Vertices(RawBufferVec::new(BufferUsages::VERTEX)))
            .add_systems(
                RenderStartup,
                |assets: Res<AssetServer>, mut commands: Commands| {
                    commands.insert_resource(CutPipeline(load_embedded_asset!(
                        &*assets,
                        "portal_cut.wesl"
                    )));
                },
            )
            .add_systems(ExtractSchedule, extract)
            // After the headset's eyes have moved for the last time.
            .add_systems(Render, prepare.in_set(RenderSystems::PrepareResources))
            .add_systems(
                Core3d,
                draw.in_set(Core3dSystems::MainPass)
                    .before(main_opaque_pass_3d),
            );
    }
}

/// The Portals to cut into a camera's frame before it draws.
#[derive(Component)]
pub struct Cuts {
    /// The camera the Portals are seen from.
    pub viewer: Entity,
    pub kind: Cut,
    pub portals: Vec<Opening>,
}

/// A Portal's shape as one camera sees it.
#[derive(Clone, Copy)]
pub struct Opening {
    /// In order around it.
    pub corners: [Vec3; 4],
    /// The way through it, 1 long.
    pub into: Vec3,
}

/// The nearest a Portal is drawn to a camera, in meters.
const NEAREST: f32 = 0.002;
/// Far enough to the sides to cover all a camera sees past a Portal's edges, in meters.
const WIDE: f32 = 100.0;

/// How far `eye` is past a Portal at `point`, which it goes through along `into`.
pub fn past(eye: Vec3, point: Vec3, into: Vec3) -> f32 {
    (eye - point).dot(into)
}

impl Opening {
    /// The triangles that cover all `eye` sees of the destination. One of a headset's eyes goes
    /// through before the head does and the other after it, and an eye that's through sees the
    /// destination everywhere but back through the opening.
    fn triangles(&self, eye: Vec3) -> Vec<Vec3> {
        let Opening { corners, into } = *self;
        let past = past(eye, corners[0], into);
        if past <= 0.0 {
            let ahead = into * (past + NEAREST).max(0.0);
            return [0, 1, 2, 0, 2, 3].map(|i| corners[i] + ahead).into();
        }
        let center = (corners[0] + corners[2]) / 2.0;
        let wide = corners.map(|c| center + (c - center).normalize() * WIDE);
        let tip = eye + into * NEAREST;
        [(0, 1), (1, 2), (2, 3), (3, 0)]
            .into_iter()
            .flat_map(|(a, b)| {
                let around = [
                    corners[a], corners[b], wide[b], corners[a], wide[b], wide[a],
                ];
                around.into_iter().chain([tip, wide[a], wide[b]])
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cut {
    /// Only the Portals' shapes can be drawn in. The camera must clear its depth to the nearest,
    /// 1.0.
    Window,
    /// The Portals keep what's already drawn in them, and hide what's behind them.
    Hole,
}

#[derive(Component)]
struct ExtractedCuts {
    viewer: Entity,
    kind: Cut,
    portals: Vec<Opening>,
}

#[derive(Component)]
struct DrawnCuts {
    pipeline: CachedRenderPipelineId,
    vertices: Range<u32>,
}

/// Each a position in clip space and a colour.
#[derive(Resource)]
struct Vertices(RawBufferVec<[Vec4; 2]>);

#[derive(Resource)]
struct CutPipeline(Handle<Shader>);

impl SpecializedRenderPipeline for CutPipeline {
    type Key = (Cut, TextureFormat, u32);

    fn specialize(&self, (kind, format, samples): Self::Key) -> RenderPipelineDescriptor {
        let (write_mask, depth_compare) = match kind {
            Cut::Window => (ColorWrites::ALL, CompareFunction::Always),
            Cut::Hole => (ColorWrites::empty(), CompareFunction::GreaterEqual),
        };
        RenderPipelineDescriptor {
            label: Some("portal_cut_pipeline".into()),
            vertex: VertexState {
                shader: self.0.clone(),
                buffers: vec![VertexBufferLayout::from_vertex_formats(
                    VertexStepMode::Vertex,
                    [VertexFormat::Float32x4, VertexFormat::Float32x4],
                )],
                ..default()
            },
            primitive: PrimitiveState {
                // A Portal closer than the near plane still cuts, so crossing it doesn't flash.
                unclipped_depth: true,
                ..default()
            },
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(depth_compare),
                stencil: default(),
                bias: default(),
            }),
            multisample: MultisampleState {
                count: samples,
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.0.clone(),
                targets: vec![Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask,
                })],
                ..default()
            }),
            ..default()
        }
    }
}

fn extract(
    cameras: Extract<Query<(RenderEntity, Option<&Cuts>), With<Camera3d>>>,
    viewers: Extract<Query<RenderEntity, With<Camera3d>>>,
    mut commands: Commands,
) {
    for (entity, cuts) in &cameras {
        let mut camera = commands.entity(entity);
        match cuts.and_then(|cuts| Some((cuts, viewers.get(cuts.viewer).ok()?))) {
            Some((cuts, viewer)) => camera.insert(ExtractedCuts {
                viewer,
                kind: cuts.kind,
                portals: cuts.portals.clone(),
            }),
            None => camera.remove::<(ExtractedCuts, DrawnCuts)>(),
        };
    }
}

fn prepare(
    cameras: Query<(Entity, &ExtractedCuts, &ExtractedView, &Msaa)>,
    viewers: Query<&ExtractedView>,
    clear_color: Res<ClearColor>,
    pipeline: Res<CutPipeline>,
    cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<CutPipeline>>,
    mut vertices: ResMut<Vertices>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut commands: Commands,
) {
    vertices.0.clear();
    let color = clear_color.0.to_linear().to_vec4();
    for (entity, cuts, view, msaa) in &cameras {
        let Ok(viewer) = viewers.get(cuts.viewer) else {
            continue;
        };
        let clip_from_world =
            viewer.clip_from_view * Mat4::from(viewer.world_from_view.affine().inverse());
        let start = vertices.0.len() as u32;
        let eye = viewer.world_from_view.translation();
        for portal in &cuts.portals {
            let through = past(eye, portal.corners[0], portal.into) > 0.0;
            for point in portal.triangles(eye) {
                let mut position = clip_from_world * point.extend(1.0);
                match cuts.kind {
                    // The farthest depth, which everything can be drawn over.
                    Cut::Window => position.z = 0.0,
                    // The nearest, which also hides what's between the eye and the Portal.
                    Cut::Hole if through => position.z = position.w,
                    Cut::Hole => {}
                }
                vertices.0.push([position, color]);
            }
        }
        let key = (cuts.kind, view.target_format, msaa.samples());
        commands.entity(entity).insert(DrawnCuts {
            pipeline: pipelines.specialize(&cache, &pipeline, key),
            vertices: start..vertices.0.len() as u32,
        });
    }
    vertices.0.write_buffer(&device, &queue);
}

fn draw(
    view: ViewQuery<(&DrawnCuts, &ViewTarget, &ViewDepthStencilTexture)>,
    vertices: Res<Vertices>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (cuts, target, depth) = view.into_inner();
    let (Some(pipeline), Some(buffer)) = (
        cache.get_render_pipeline(cuts.pipeline),
        vertices.0.buffer(),
    ) else {
        return;
    };
    // The camera's next pass resolves the samples, which costs a whole frame's worth of pixels.
    let mut color = target.get_color_attachment();
    color.resolve_target = None;
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("portal_cuts"),
        color_attachments: &[Some(color)],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_render_pipeline(pipeline);
    pass.set_vertex_buffer(0, buffer.slice(..));
    pass.draw(cuts.vertices.clone(), 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_eye_that_went_through_first_sees_back_only_through_the_opening() {
        let opening = Opening {
            corners: [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .map(|(x, y)| Vec3::new(x, y, 0.0)),
            into: Vec3::NEG_Z,
        };
        let eye = Vec3::NEG_Z * 0.03;
        let triangles = opening.triangles(eye);
        let covered = |toward: Vec3| {
            triangles.chunks(3).any(|t| {
                let sides = [(0, 1), (1, 2), (2, 0)]
                    .map(|(a, b)| (t[a] - eye).cross(t[b] - eye).dot(toward));
                let ahead = (t[0] - eye).dot((t[1] - t[0]).cross(t[2] - t[0]))
                    * toward.dot((t[1] - t[0]).cross(t[2] - t[0]));
                ahead > 0.0 && (sides.iter().all(|s| *s > 0.0) || sides.iter().all(|s| *s < 0.0))
            })
        };
        for (x, z, destination) in [
            (0.1, -1.0, true),
            (1.0, 0.0, true),
            (1.1, 0.03, true),
            (0.9, 0.03, false),
            (0.1, 1.0, false),
        ] {
            assert_eq!(covered(Vec3::new(x, 0.05, z)), destination, "{x}, {z}");
        }
    }
}
