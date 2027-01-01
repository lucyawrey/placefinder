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

use crate::places::{Place, Prefetching, Status, Traveling, Waiting, ways};
use crate::player::Player;
use crate::portals::Portal;
use crate::settings::PortalDistances;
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

/// On the root of a `Waiting` Place, in place of `Ready`.
#[derive(Component)]
pub struct Drawable;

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
pub struct Compiling(Arc<AtomicUsize>);

impl Compiling {
    pub fn any(&self) -> bool {
        self.0.load(Ordering::Relaxed) > 0
    }
}

/// A new camera's shaders are asked for a few frames after it's spawned.
pub const QUIET: u32 = 5;
/// How long a Place gets before it's shown with whatever can be drawn.
const PATIENCE: Duration = Duration::from_secs(10);

fn count(cache: Res<PipelineCache>, compiling: Res<Compiling>) {
    let waiting = cache.waiting_pipelines().count();
    compiling.0.store(waiting, Ordering::Relaxed);
}

/// Works on one Place at a time, the current one first, then its newer version, and then the nearest.
/// Those two take over from any other, and one behind a near Portal from a far one.
fn rehearse(
    status: Res<Status>,
    time: Res<Time<Real>>,
    rehearsing: Query<(Entity, &Rehearsal)>,
    places: Query<(Entity, &Place), (Without<Ready>, Without<Drawable>)>,
    waiting: Query<(), With<Waiting>>,
    player: Option<Single<&Transform, With<Player>>>,
    portals: Query<(&Portal, &Transform, &ChildOf)>,
    viewers: Query<&Msaa, With<Viewer>>,
    gradient: Res<Gradient>,
    distances: Res<PortalDistances>,
    mut images: ResMut<Assets<Image>>,
    mut commands: Commands,
) {
    let Some(current) = &status.current else {
        return;
    };
    let ways = ways(current, player.as_deref().copied(), &portals, &distances);
    let distance = |root, place: &Place| {
        if root == current.root {
            return -2.0;
        }
        if waiting.contains(root) {
            return -1.0;
        }
        let way = ways.iter().find(|w| w.address == place.address);
        way.map_or(f32::INFINITY, |w| w.distance)
    };
    let next = places
        .iter()
        .map(|(root, place)| (distance(root, place), root, place))
        .min_by(|a, b| a.0.total_cmp(&b.0));
    let (Some((nearest, root, place)), Some(msaa)) = (next, viewers.iter().next()) else {
        return;
    };
    if let Some((busy, rehearsal)) = rehearsing.iter().next() {
        let busy_at = places
            .get(busy)
            .map_or(f32::INFINITY, |(root, place)| distance(root, place));
        let near = distances.load;
        let takes_over = nearest < 0.0 || (nearest <= near && busy_at > near);
        if busy == root || !takes_over {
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
    mut places: Query<(Entity, &Place, &mut Rehearsal, Has<Waiting>)>,
    lit: Query<(), With<EnvironmentMapLight>>,
    compiling: Res<Compiling>,
    mut commands: Commands,
) {
    for (root, place, mut rehearsal, waiting) in &mut places {
        // The sky's light changes the shaders too, and can come some frames later.
        let lit = place.manifest.sky == Sky::None || lit.contains(rehearsal.camera);
        if !lit || compiling.any() {
            rehearsal.quiet = 0;
        } else {
            rehearsal.quiet += 1;
        }
        if rehearsal.quiet > QUIET || time.elapsed() - rehearsal.started > PATIENCE {
            commands.entity(rehearsal.camera).despawn();
            let mut root = commands.entity(root);
            root.remove::<Rehearsal>();
            match waiting {
                true => root.insert(Drawable),
                false => root.insert(Ready),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::time::TimeUpdateStrategy;

    use super::*;
    use crate::places::tests::{
        FAR_AWAY, NEAR_THE_MEADOW, app_with, example, load_within, loaded, run_until, travel,
    };
    use crate::player::PlayerPlugin;
    use crate::portals::PortalsPlugin;

    #[test]
    fn a_place_behind_a_near_portal_takes_over_from_a_far_one() {
        let mut app = app_with(|app| {
            app.add_plugins((PlayerPlugin, PortalsPlugin, ReadyPlugin));
        });
        load_within(&mut app, 10.0);
        app.world_mut().spawn((Viewer, Msaa::Off));
        travel(&mut app, &example(""));
        let home = loaded(&mut app, "").unwrap();
        app.world_mut()
            .entity_mut(home)
            .remove::<Rehearsal>()
            .insert(Ready);
        let mut portals = app.world_mut().query::<(&mut Portal, &ChildOf)>();
        for (mut portal, parent) in portals.iter_mut(app.world_mut()) {
            if parent.parent() == home && portal.target.contains("far") {
                portal.load_distance = Some(f32::INFINITY);
            }
        }
        // Without a renderer the sky's light never comes, so a rehearsal lasts while time stands still.
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        let rehearsing = |app: &mut App, name| {
            loaded(app, name).is_some_and(|root| app.world().get::<Rehearsal>(root).is_some())
        };
        run_until(&mut app, FAR_AWAY, |app| rehearsing(app, "far"));
        run_until(&mut app, NEAR_THE_MEADOW, |app| rehearsing(app, "meadow"));
        let waiting = loaded(&mut app, "far").unwrap();
        assert!(app.world().get::<Ready>(waiting).is_none(), "it waited");
        assert!(!rehearsing(&mut app, "far"));
    }
}
