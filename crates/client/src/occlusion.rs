use std::collections::HashMap;
use std::ops::Range;

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::core_3d::{
    CORE_3D_DEPTH_FORMAT, main_opaque_pass_3d, main_transparent_pass_3d,
};
use bevy::core_pipeline::{Core3d, Core3dSystems};
use bevy::mesh::VertexBufferLayout;
use bevy::prelude::*;
use bevy::render::render_resource::{
    Buffer, BufferDescriptor, BufferUsages, CachedRenderPipelineId, CompareFunction,
    DepthStencilState, MapMode, MultisampleState, PipelineCache, RawBufferVec,
    RenderPassDescriptor, RenderPipelineDescriptor, SpecializedRenderPipeline,
    SpecializedRenderPipelines, StoreOp, VertexFormat, VertexState, VertexStepMode,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::{ExtractedView, ViewDepthStencilTexture};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use wgpu::{QuerySet, QuerySetDescriptor, QueryType};

use crate::views::Viewer;

/// Asks the graphics card which Portals are behind something, so that their destinations needn't
/// be drawn.
pub struct OcclusionPlugin;

impl Plugin for OcclusionPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "portal_probe.wesl");
        let (sender, receiver) = unbounded_channel();
        app.init_resource::<Occluded>()
            .insert_resource(Answers(receiver))
            .add_systems(PreUpdate, hear);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<SpecializedRenderPipelines<ProbePipeline>>()
            .insert_resource(Vertices(RawBufferVec::new(BufferUsages::VERTEX)))
            .insert_resource(Answer(sender))
            .add_systems(RenderStartup, start)
            .add_systems(ExtractSchedule, extract)
            // After the headset's eyes have moved for the last time.
            .add_systems(Render, prepare.in_set(RenderSystems::PrepareResources))
            .add_systems(
                Core3d,
                draw.in_set(Core3dSystems::MainPass)
                    .after(main_opaque_pass_3d)
                    .before(main_transparent_pass_3d),
            );
    }
}

/// A Portal, and the corners in order of what's tested for it.
pub type Probe = (Entity, [Vec3; 4]);

/// The Portals a viewer asks about this frame.
#[derive(Component)]
pub struct Probes(pub Vec<Probe>);

/// How many answers in a row have to say a Portal is hidden. They come a few frames late.
const ANSWERS: u32 = 3;

/// For each viewer and each Portal it asks about, how many answers in a row said it's hidden.
#[derive(Resource, Default)]
pub struct Occluded(HashMap<(Entity, Entity), u32>);

impl Occluded {
    /// Whether the Portal is hidden from every viewer that asks about it.
    pub fn hides(&self, portal: Entity) -> bool {
        let answers = (self.0.iter()).filter(|((_, asked), _)| *asked == portal);
        (answers.map(|(_, hidden)| *hidden).min()).is_some_and(|least| least >= ANSWERS)
    }

    /// Starts over for the Portals that the viewer didn't ask about last frame.
    pub fn ask(&mut self, viewer: Entity, probes: &[Probe]) {
        let asks = |portal| probes.iter().any(|(asked, _)| *asked == portal);
        self.0
            .retain(|(v, portal), _| *v != viewer || asks(*portal));
        for (portal, _) in probes {
            self.0.entry((viewer, *portal)).or_default();
        }
    }

    fn hear(&mut self, viewer: Entity, portal: Entity, hidden: bool) {
        if let Some(answers) = self.0.get_mut(&(viewer, portal)) {
            *answers = if hidden { *answers + 1 } else { 0 };
        }
    }
}

/// From the viewer, for each Portal it asked about, whether it's hidden.
type Heard = (Entity, Vec<(Entity, bool)>);

#[derive(Resource)]
struct Answers(UnboundedReceiver<Heard>);

#[derive(Resource)]
struct Answer(UnboundedSender<Heard>);

fn hear(
    mut answers: ResMut<Answers>,
    mut occluded: ResMut<Occluded>,
    viewers: Query<(), With<Viewer>>,
) {
    (occluded.0).retain(|(viewer, _), _| viewers.contains(*viewer));
    while let Ok((viewer, heard)) = answers.0.try_recv() {
        for (portal, hidden) in heard {
            occluded.hear(viewer, portal, hidden);
        }
    }
}

/// How many viewers can ask, and about how many Portals each. What's over that counts as showing.
const VIEWERS: u32 = 4;
const MOST: u32 = 32;
/// The room for one viewer's answers, in bytes, where each has to start at a multiple of 256.
const ROOM: u64 = MOST as u64 * 8;

/// How much nearer to the eye than the Portal it's tested, in metres, so that what's drawn in the
/// Portal itself doesn't hide it.
const NEARER: f32 = 0.01;

#[derive(Resource)]
struct Queries {
    set: QuerySet,
    answers: Buffer,
}

#[derive(Resource)]
struct ProbePipeline(Handle<Shader>);

/// In clip space.
#[derive(Resource)]
struct Vertices(RawBufferVec<Vec4>);

#[derive(Component)]
struct ExtractedProbes {
    viewer: Entity,
    probes: Vec<Probe>,
}

#[derive(Component)]
struct DrawnProbes {
    pipeline: CachedRenderPipelineId,
    /// Of the queries.
    first: u32,
    probes: Vec<(Entity, Range<u32>)>,
}

impl SpecializedRenderPipeline for ProbePipeline {
    type Key = u32;

    fn specialize(&self, samples: u32) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("portal_probe_pipeline".into()),
            vertex: VertexState {
                shader: self.0.clone(),
                buffers: vec![VertexBufferLayout::from_vertex_formats(
                    VertexStepMode::Vertex,
                    [VertexFormat::Float32x4],
                )],
                ..default()
            },
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::GreaterEqual),
                stencil: default(),
                bias: default(),
            }),
            multisample: MultisampleState {
                count: samples,
                ..default()
            },
            ..default()
        }
    }
}

fn start(assets: Res<AssetServer>, device: Res<RenderDevice>, mut commands: Commands) {
    commands.insert_resource(ProbePipeline(load_embedded_asset!(
        &*assets,
        "portal_probe.wesl"
    )));
    commands.insert_resource(Queries {
        set: device.wgpu_device().create_query_set(&QuerySetDescriptor {
            label: Some("portal_probes"),
            ty: QueryType::Occlusion,
            count: VIEWERS * MOST,
        }),
        answers: device.create_buffer(&BufferDescriptor {
            label: Some("portal_probe_answers"),
            size: VIEWERS as u64 * ROOM,
            usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        }),
    });
}

fn extract(
    viewers: Extract<Query<(Entity, RenderEntity, Option<&Probes>), With<Camera3d>>>,
    mut commands: Commands,
) {
    for (viewer, entity, probes) in &viewers {
        let mut camera = commands.entity(entity);
        match probes.filter(|probes| !probes.0.is_empty()) {
            Some(Probes(probes)) => camera.insert(ExtractedProbes {
                viewer,
                probes: probes.clone(),
            }),
            None => camera.remove::<(ExtractedProbes, DrawnProbes)>(),
        };
    }
}

fn prepare(
    viewers: Query<(Entity, &ExtractedProbes, &ExtractedView, &Msaa)>,
    pipeline: Res<ProbePipeline>,
    cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<ProbePipeline>>,
    mut vertices: ResMut<Vertices>,
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    mut commands: Commands,
) {
    vertices.0.clear();
    for (i, (entity, probes, view, msaa)) in (0..VIEWERS).zip(&viewers) {
        let world_from_view = view.world_from_view.affine();
        let clip_from_world = view.clip_from_view * Mat4::from(world_from_view.inverse());
        let eye = view.world_from_view.translation();
        let probes = (probes.probes.iter().take(MOST as usize))
            .map(|(portal, corners)| {
                let front = (corners[1] - corners[0]).cross(corners[3] - corners[0]);
                let front = front.normalize();
                let nearer = front * (eye - corners[0]).dot(front).signum() * NEARER;
                let first = vertices.0.len() as u32;
                for corner in [0, 1, 2, 0, 2, 3].map(|i| corners[i]) {
                    (vertices.0).push(clip_from_world * (corner + nearer).extend(1.0));
                }
                (*portal, first..vertices.0.len() as u32)
            })
            .collect();
        commands.entity(entity).insert(DrawnProbes {
            pipeline: pipelines.specialize(&cache, &pipeline, msaa.samples()),
            first: i * MOST,
            probes,
        });
    }
    vertices.0.write_buffer(&device, &queue);
}

fn draw(
    view: ViewQuery<(&ExtractedProbes, &DrawnProbes, &ViewDepthStencilTexture)>,
    queries: Res<Queries>,
    vertices: Res<Vertices>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    answer: Res<Answer>,
    mut ctx: RenderContext,
) {
    let (asked, drawn, depth) = view.into_inner();
    let (Some(pipeline), Some(buffer)) = (
        cache.get_render_pipeline(drawn.pipeline),
        vertices.0.buffer(),
    ) else {
        return;
    };
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("portal_probes"),
        color_attachments: &[],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: Some(&queries.set),
        multiview_mask: None,
    });
    pass.set_render_pipeline(pipeline);
    pass.set_vertex_buffer(0, buffer.slice(..));
    for (query, (_, vertices)) in (drawn.first..).zip(&drawn.probes) {
        let pass = pass.wgpu_pass();
        pass.begin_occlusion_query(query);
        pass.draw(vertices.clone(), 0..1);
        pass.end_occlusion_query();
    }
    drop(pass);

    let size = drawn.probes.len() as u64 * 8;
    let read = device.create_buffer(&BufferDescriptor {
        label: Some("portal_probe_read"),
        size,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let at = drawn.first as u64 * 8;
    let encoder = ctx.command_encoder();
    let range = drawn.first..drawn.first + drawn.probes.len() as u32;
    encoder.resolve_query_set(&queries.set, range, &queries.answers, at);
    encoder.copy_buffer_to_buffer(&queries.answers, at, &read, 0, size);
    let (viewer, answer) = (asked.viewer, answer.0.clone());
    let portals: Vec<Entity> = drawn.probes.iter().map(|(portal, _)| *portal).collect();
    encoder.map_buffer_on_submit(&read.clone(), MapMode::Read, .., move |mapped| {
        // It fails when the graphics card goes away, as the app closes.
        let Some(samples) = mapped.ok().and_then(|_| read.get_mapped_range(..).ok()) else {
            return;
        };
        let hidden = samples.chunks(8).map(|n| n.iter().all(|byte| *byte == 0));
        _ = answer.send((viewer, portals.into_iter().zip(hidden).collect()));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_portal_is_hidden_once_every_viewer_that_asks_has_been_told_so_several_times() {
        let [left, right, portal] = [1, 2, 3].map(|i| Entity::from_raw_u32(i).unwrap());
        let probes = [(portal, [Vec3::ZERO; 4])];
        let mut occluded = Occluded::default();
        assert!(!occluded.hides(portal));
        for eye in [left, right] {
            occluded.ask(eye, &probes);
            for _ in 0..ANSWERS {
                assert!(!occluded.hides(portal));
                occluded.hear(eye, portal, true);
            }
        }
        assert!(occluded.hides(portal));
        occluded.hear(left, portal, false);
        assert!(!occluded.hides(portal));

        occluded.ask(left, &[]);
        assert!(occluded.hides(portal), "only the right eye asks");
        occluded.ask(right, &[]);
        assert!(!occluded.hides(portal), "nobody asks");
    }
}
