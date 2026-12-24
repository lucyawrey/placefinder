use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::camera::visibility::{NoCpuCulling, RenderLayers};
use bevy::light::EnvironmentMapLight;
use bevy::prelude::*;
use bevy::render::render_resource::{PipelineCache, TextureFormat};
use bevy::render::{Render, RenderApp, RenderSystems};
use place::Sky;

use crate::places::{Place, Prefetching, Status, Traveling};
use crate::sky::{self, Gradient};
use crate::views::Viewer;

/// Compiles the shaders each loaded Place needs before a Portal opens onto it, since Bevy leaves
/// out whatever is still waiting for its shaders.
pub struct ReadyPlugin;

impl Plugin for ReadyPlugin {
    fn build(&self, app: &mut App) {
        let compiling = Compiling::default();
        app.insert_resource(compiling.clone()).add_systems(
            Update,
            (rehearse, finish)
                .chain()
                .after(Traveling)
                .before(Prefetching),
        );
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .insert_resource(compiling)
                .add_systems(Render, count.in_set(RenderSystems::Cleanup));
        }
    }
}

/// On a Place's root: everything in it can be drawn.
#[derive(Component)]
pub struct Ready;

/// On a Place's root, the camera that draws all of it out of sight.
#[derive(Component)]
struct Rehearsal {
    camera: Entity,
    started: Duration,
    /// Frames in a row with nothing compiling.
    quiet: u32,
}

/// How many shader pipelines were still compiling at the end of the last frame rendered.
#[derive(Resource, Clone, Default)]
struct Compiling(Arc<AtomicUsize>);

/// A new camera's shaders are asked for a few frames after it's spawned.
const QUIET: u32 = 5;
/// How long a Place gets before it's shown with whatever can be drawn.
const PATIENCE: Duration = Duration::from_secs(10);

fn count(cache: Res<PipelineCache>, compiling: Res<Compiling>) {
    let waiting = cache.waiting_pipelines().count();
    compiling.0.store(waiting, Ordering::Relaxed);
}

/// Works on one Place at a time, the current one at once, so its shaders don't wait for others'.
fn rehearse(
    status: Res<Status>,
    time: Res<Time<Real>>,
    rehearsing: Query<(Entity, &Rehearsal)>,
    places: Query<(Entity, &Place), Without<Ready>>,
    viewers: Query<&Msaa, With<Viewer>>,
    gradient: Res<Gradient>,
    mut images: ResMut<Assets<Image>>,
    mut commands: Commands,
) {
    let current = status.current.as_ref().map(|c| c.root);
    let next = places.iter().min_by_key(|(root, _)| Some(*root) != current);
    let (Some((root, place)), Some(msaa)) = (next, viewers.iter().next()) else {
        return;
    };
    if let Some((busy, rehearsal)) = rehearsing.iter().next() {
        if busy == root || Some(root) != current {
            return;
        }
        commands.entity(rehearsal.camera).despawn();
        commands.entity(busy).remove::<Rehearsal>();
    }
    let format = TextureFormat::Rgba8UnormSrgb;
    let image = images.add(Image::new_target_texture(64, 64, format, None));
    let mut camera = commands.spawn((
        sky::camera(default()),
        // The same kind as every viewer's, which the shaders depend on.
        Projection::custom(PerspectiveProjection::default()),
        RenderTarget::from(image),
        *msaa,
        RenderLayers::layer(place.layer),
        NoCpuCulling,
        ChildOf(root),
    ));
    sky::show(&mut camera, place.manifest.sky, &gradient);
    let camera = camera.id();
    commands.entity(root).insert(Rehearsal {
        camera,
        started: time.elapsed(),
        quiet: 0,
    });
}

fn finish(
    time: Res<Time<Real>>,
    mut places: Query<(Entity, &Place, &mut Rehearsal)>,
    lit: Query<(), With<EnvironmentMapLight>>,
    compiling: Res<Compiling>,
    mut commands: Commands,
) {
    for (root, place, mut rehearsal) in &mut places {
        // The sky's light changes the shaders too, and can come some frames later.
        let lit = place.manifest.sky == Sky::None || lit.contains(rehearsal.camera);
        if !lit || compiling.0.load(Ordering::Relaxed) > 0 {
            rehearsal.quiet = 0;
        } else {
            rehearsal.quiet += 1;
        }
        if rehearsal.quiet > QUIET || time.elapsed() - rehearsal.started > PATIENCE {
            commands.entity(rehearsal.camera).despawn();
            commands.entity(root).remove::<Rehearsal>().insert(Ready);
        }
    }
}
