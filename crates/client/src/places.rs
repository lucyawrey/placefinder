use bevy::app::{HierarchyPropagatePlugin, Propagate, PropagateSet};
use bevy::asset::{LoadState, RecursiveDependencyLoadState};
use bevy::camera::visibility::{RenderLayers, VisibilitySystems};
use bevy::gltf::{Gltf, GltfLoaderSettings};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use bevy::world_serialization::WorldAssetRoot;
use place::{Address, Base, Manifest};
use ui::{FollowLink, Tree, UiRoot};

use crate::player::{Arriving, Player};
use crate::portals::{Crossing, Portal};
use crate::source::{Bases, SOURCE};

/// Loads Places and moves between them. Travel only swaps Places once the new one has fully
/// loaded; a failed load leaves the current Place as it was. The destinations of nearby Portals
/// load in the background, so travel to them is instant.
pub struct PlacesPlugin;

impl Plugin for PlacesPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Travel>()
            .add_message::<Arrived>()
            .add_message::<Spawned>()
            .init_resource::<Status>()
            .init_resource::<Skipped>()
            .add_plugins(HierarchyPropagatePlugin::<RenderLayers>::new(PostUpdate))
            // A Place's scene would show in every view for a frame before it has its layer.
            .configure_sets(
                PostUpdate,
                PropagateSet::<RenderLayers>::default().before(VisibilitySystems::CheckVisibility),
            )
            .add_systems(
                Update,
                (follow_links, start_travel, fetch_manifest, finish_travel)
                    .chain()
                    .in_set(Traveling),
            )
            // It goes by where the player is, which an arrival changes.
            .add_systems(
                Update,
                prefetch
                    .in_set(Prefetching)
                    .after(Traveling)
                    .after(Arriving),
            );
    }
}

/// Render layer 0 holds everything outside a Place.
const FIRST_PLACE_LAYER: usize = 1;
/// In metres from a Portal's centre: a destination starts loading within the first and is dropped
/// beyond the second. Placeholders.
pub const PREFETCH_DISTANCE: f32 = 8.0;
const UNLOAD_DISTANCE: f32 = 12.0;

/// The systems that act on `Travel`.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Traveling;

/// Where Places beside the current one start loading and are dropped.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Prefetching;

/// A request to go to an address. Typed addresses stand alone; a Portal's target is relative
/// to the current Place.
#[derive(Message)]
pub struct Travel {
    pub target: String,
    pub from_portal: bool,
    /// How the player stepped into the Portal, for coming out of a linked one.
    pub crossing: Option<Crossing>,
}

/// A Place's root spawned, whether the player arrives in it now or it loaded beside the current
/// one.
#[derive(Message)]
pub struct Spawned {
    pub root: Entity,
    /// Without a fragment.
    pub address: Address,
    pub manifest: Manifest,
}

/// The current Place changed.
#[derive(Message)]
pub struct Arrived {
    pub root: Entity,
    pub manifest: Manifest,
    pub crossing: Option<Crossing>,
}

/// The current Place and what's happening to it, for the address bar to show.
#[derive(Resource, Default)]
pub struct Status {
    pub current: Option<Current>,
    pub loading: Option<String>,
    pub error: Option<String>,
}

pub struct Current {
    pub address: Address,
    pub manifest: Manifest,
    number: u32,
    pub root: Entity,
}

/// A loaded Place with a scene, drawn on its own render layer: the current one or one beside it.
#[derive(Component)]
pub struct Place {
    /// Without a fragment.
    pub address: Address,
    pub manifest: Manifest,
    number: u32,
    pub layer: usize,
}

/// Destinations that failed to load beside the current Place, or are UI-only, and so stay
/// unloaded until the player has left the prefetch distance of every Portal to them.
#[derive(Resource, Default)]
pub struct Skipped(Vec<(Address, Skip)>);

#[derive(Clone, Copy, PartialEq)]
pub enum Skip {
    UiOnly,
    Failed,
}

impl Skipped {
    pub fn why(&self, address: &Address) -> Option<Skip> {
        let (_, why) = self.0.iter().find(|(a, _)| a == address)?;
        Some(*why)
    }
}

/// A UI-only Place's tree comes with its manifest.
type Loaded = Result<(Base, Manifest, Option<Tree>), String>;

#[derive(Clone, Copy)]
enum Purpose {
    Travel(Option<Crossing>),
    /// Loading beside the current Place.
    Prefetch,
}

#[derive(Component)]
struct Fetching {
    task: Task<Loaded>,
    address: Address,
    purpose: Purpose,
}

/// A Place on its way in.
struct Visit {
    address: Address,
    number: u32,
    manifest: Manifest,
    purpose: Purpose,
}

#[derive(Component)]
struct Pending {
    visit: Visit,
    gltf: Handle<Gltf>,
}

/// Links travel as Portals do, from the current Place.
fn follow_links(mut links: MessageReader<FollowLink>, mut travel: MessageWriter<Travel>) {
    for link in links.read() {
        travel.write(Travel {
            target: link.target.clone(),
            from_portal: true,
            crossing: None,
        });
    }
}

fn start_travel(
    mut commands: Commands,
    mut requests: MessageReader<Travel>,
    mut status: ResMut<Status>,
    mut arrived: MessageWriter<Arrived>,
    fetching: Query<Entity, With<Fetching>>,
    pending: Query<(Entity, &Pending)>,
    places: Query<(Entity, &Place)>,
    bases: Res<Bases>,
) {
    let Some(Travel {
        target,
        from_portal,
        crossing,
    }) = requests.read().last()
    else {
        return;
    };
    let address = match (&status.current, from_portal) {
        (Some(current), true) => current.address.resolve(target),
        _ => Address::parse(target),
    };
    let address = match address {
        Ok(a) => a,
        Err(e) => {
            status.error = Some(e.to_string());
            return;
        }
    };
    for entity in &fetching {
        commands.entity(entity).despawn();
    }
    for (entity, place) in &pending {
        commands.entity(entity).despawn();
        bases.remove(place.visit.number);
    }
    status.error = None;
    let key = address.without_fragment();
    if let Some((root, place)) = places.iter().find(|(_, p)| p.address == key) {
        let visit = Visit {
            address,
            number: place.number,
            manifest: place.manifest.clone(),
            purpose: Purpose::Travel(*crossing),
        };
        arrive(
            &mut commands,
            &mut status,
            &mut arrived,
            &bases,
            root,
            &visit,
        );
        return;
    }
    status.loading = Some(address.to_string());
    commands.spawn(fetch(address, Purpose::Travel(*crossing)));
}

fn fetch(address: Address, purpose: Purpose) -> Fetching {
    let loading = address.clone();
    Fetching {
        task: AsyncComputeTaskPool::get().spawn(async move { load(&loading) }),
        address,
        purpose,
    }
}

fn load(address: &Address) -> Loaded {
    let (base, manifest) = place::load(address).map_err(|e| e.to_string())?;
    let Some(path) = &manifest.ui else {
        return Ok((base, manifest, None));
    };
    let bytes = base.fetch(path).map_err(|e| e.to_string())?;
    let text = String::from_utf8(bytes).map_err(|_| place::Text::page_not_text.get())?;
    let tree = ui::read(path, &text).map_err(|e| match e {
        ui::ReadError::Invalid(e) => e,
        ui::ReadError::Misplaced(kind) => {
            place::Text::element_misplaced.fill(&[("element", &format!("{kind:?}"))])
        }
        ui::ReadError::OutsidePlace(src) => place::Text::file_outside_place.fill(&[("path", &src)]),
        ui::ReadError::DuplicateId(id) => place::Text::duplicate_element_id.fill(&[("id", &id)]),
    })?;
    Ok((base, manifest, Some(tree)))
}

fn fetch_manifest(
    mut commands: Commands,
    mut fetching: Query<(Entity, &mut Fetching)>,
    mut status: ResMut<Status>,
    mut skipped: ResMut<Skipped>,
    mut next_number: Local<u32>,
    mut arrived: MessageWriter<Arrived>,
    mut spawned: MessageWriter<Spawned>,
    bases: Res<Bases>,
    assets: Res<AssetServer>,
) {
    for (entity, mut fetch) in &mut fetching {
        let Some(result) = block_on(poll_once(&mut fetch.task)) else {
            continue;
        };
        commands.entity(entity).despawn();
        let (address, purpose) = (fetch.address.clone(), fetch.purpose);
        let (base, manifest, tree) = match result {
            Ok(loaded) => loaded,
            Err(e) => {
                fail(&mut status, &mut skipped, purpose, &address, e);
                continue;
            }
        };
        if tree.is_some() && matches!(purpose, Purpose::Prefetch) {
            skipped.0.push((address.without_fragment(), Skip::UiOnly));
            continue;
        }
        *next_number += 1;
        bases.insert(*next_number, base);
        let visit = Visit {
            address,
            number: *next_number,
            manifest,
            purpose,
        };
        let place_files = format!("{SOURCE}://{}/", *next_number);
        if let Some(tree) = tree {
            let root = commands
                .spawn((
                    Name::new(visit.manifest.name.clone()),
                    UiRoot {
                        tree,
                        assets: place_files,
                        tab_group: 0,
                    },
                    // The address bar sets `top`.
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        right: px(0),
                        bottom: px(0),
                        ..default()
                    },
                    // Under the address bar's status line.
                    GlobalZIndex(-1),
                ))
                .id();
            spawned.write(Spawned {
                root,
                address: visit.address.without_fragment(),
                manifest: visit.manifest.clone(),
            });
            arrive(
                &mut commands,
                &mut status,
                &mut arrived,
                &bases,
                root,
                &visit,
            );
            continue;
        }
        let scene = visit.manifest.scene.as_deref().unwrap_or_default();
        commands.spawn(Pending {
            gltf: assets
                .load_builder()
                .with_settings(|s: &mut GltfLoaderSettings| s.load_cameras = false)
                .load(format!("{place_files}{scene}")),
            visit,
        });
    }
}

fn finish_travel(
    mut commands: Commands,
    pending: Query<(Entity, &Pending)>,
    places: Query<&Place>,
    mut status: ResMut<Status>,
    mut skipped: ResMut<Skipped>,
    mut arrived: MessageWriter<Arrived>,
    mut spawned: MessageWriter<Spawned>,
    bases: Res<Bases>,
    assets: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
) {
    let mut layers: Vec<usize> = places.iter().map(|p| p.layer).collect();
    for (entity, Pending { visit, gltf }) in &pending {
        let failed = match (
            assets.load_state(gltf),
            assets.recursive_dependency_load_state(gltf),
        ) {
            (LoadState::Failed(e), _) => Some(e.to_string()),
            (_, RecursiveDependencyLoadState::Failed(e)) => Some(e.to_string()),
            (_, RecursiveDependencyLoadState::Loaded) => None,
            _ => continue,
        };
        let scene = gltfs
            .get(gltf)
            .and_then(|g| g.default_scene.clone().or(g.scenes.first().cloned()));
        let Some(scene) = scene.filter(|_| failed.is_none()) else {
            commands.entity(entity).despawn();
            bases.remove(visit.number);
            fail(
                &mut status,
                &mut skipped,
                visit.purpose,
                &visit.address,
                failed.unwrap_or_else(|| {
                    let path = visit.manifest.scene.as_deref().unwrap_or_default();
                    place::Text::scene_without_scene.fill(&[("scene", &path)])
                }),
            );
            continue;
        };
        commands.entity(entity).despawn();
        let layer = (FIRST_PLACE_LAYER..)
            .find(|l| !layers.contains(l))
            .expect("there are more layers than Places");
        layers.push(layer);
        let address = visit.address.without_fragment();
        let root = commands
            .spawn((
                Name::new(visit.manifest.name.clone()),
                Transform::default(),
                Visibility::default(),
                Propagate(RenderLayers::layer(layer)),
                Place {
                    address: address.clone(),
                    manifest: visit.manifest.clone(),
                    number: visit.number,
                    layer,
                },
            ))
            .with_child(WorldAssetRoot(scene))
            .id();
        spawned.write(Spawned {
            root,
            address,
            manifest: visit.manifest.clone(),
        });
        if let Purpose::Travel(_) = visit.purpose {
            arrive(
                &mut commands,
                &mut status,
                &mut arrived,
                &bases,
                root,
                visit,
            );
        }
    }
}

/// Loads the nearest unloaded destination of the current Place's Portals within the prefetch
/// distance, one at a time, and drops loaded Places the player is far from every Portal to.
/// Without a player, nothing is near.
fn prefetch(
    mut commands: Commands,
    status: Res<Status>,
    mut skipped: ResMut<Skipped>,
    player: Option<Single<&Transform, With<Player>>>,
    portals: Query<(&Portal, &Transform, &ChildOf)>,
    places: Query<(Entity, &Place)>,
    fetching: Query<(Entity, &Fetching)>,
    pending: Query<(Entity, &Pending)>,
    bases: Res<Bases>,
) {
    let Some(current) = &status.current else {
        return;
    };
    // Place roots stay at the origin, so a Portal's Transform is where it is in the world.
    let mut near: Vec<(Address, f32)> = Vec::new();
    if let Some(player) = &player {
        for (portal, transform, parent) in &portals {
            if parent.parent() != current.root {
                continue;
            }
            let Ok(address) = current.address.resolve(&portal.target) else {
                continue;
            };
            let distance = transform.translation.distance(player.translation);
            near.push((address.without_fragment(), distance));
        }
    }
    near.sort_by(|a, b| a.1.total_cmp(&b.1));
    let within =
        |address: &Address, limit: f32| near.iter().any(|(a, d)| a == address && *d <= limit);
    for (root, place) in &places {
        if root != current.root && !within(&place.address, UNLOAD_DISTANCE) {
            commands.entity(root).despawn();
            bases.remove(place.number);
        }
    }
    let mut busy = false;
    for (entity, fetch) in &fetching {
        busy = true;
        if let Purpose::Prefetch = fetch.purpose
            && !within(&fetch.address, UNLOAD_DISTANCE)
        {
            commands.entity(entity).despawn();
        }
    }
    for (entity, Pending { visit, .. }) in &pending {
        busy = true;
        if let Purpose::Prefetch = visit.purpose
            && !within(&visit.address, UNLOAD_DISTANCE)
        {
            commands.entity(entity).despawn();
            bases.remove(visit.number);
        }
    }
    skipped.0.retain(|(a, _)| within(a, PREFETCH_DISTANCE));
    if busy {
        return;
    }
    let loaded = |address: &Address| places.iter().any(|(_, p)| p.address == *address);
    let next = near.iter().find(|(address, distance)| {
        *distance <= PREFETCH_DISTANCE && !loaded(address) && skipped.why(address).is_none()
    });
    if let Some((address, _)) = next {
        commands.spawn(fetch(address.clone(), Purpose::Prefetch));
    }
}

/// Swaps the current Place for the visit, whose root is already spawned.
fn arrive(
    commands: &mut Commands,
    status: &mut Status,
    arrived: &mut MessageWriter<Arrived>,
    bases: &Bases,
    root: Entity,
    visit: &Visit,
) {
    // A Place with a scene stays loaded beside the new one, until the player is far from it.
    if let Some(old) = status.current.take()
        && old.root != root
        && old.manifest.ui.is_some()
    {
        commands.entity(old.root).despawn();
        bases.remove(old.number);
    }
    status.current = Some(Current {
        address: visit.address.clone(),
        manifest: visit.manifest.clone(),
        number: visit.number,
        root,
    });
    info!("arrived at {}", visit.address);
    status.loading = None;
    let Purpose::Travel(crossing) = visit.purpose else {
        unreachable!("only travel arrives");
    };
    arrived.write(Arrived {
        root,
        manifest: visit.manifest.clone(),
        crossing,
    });
}

fn fail(
    status: &mut Status,
    skipped: &mut Skipped,
    purpose: Purpose,
    address: &Address,
    reason: String,
) {
    match purpose {
        Purpose::Travel(_) => {
            warn!("failed to load a Place: {reason}");
            status.loading = None;
            status.error = Some(reason);
        }
        Purpose::Prefetch => {
            warn!("failed to load {address} beside the current Place: {reason}");
            skipped.0.push((address.without_fragment(), Skip::Failed));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use bevy::asset::AssetMetaCheck;
    use bevy::render::RenderPlugin;
    use bevy::render::settings::WgpuSettings;
    use bevy::winit::WinitPlugin;

    use super::*;

    /// The client's Place loading with no window or GPU.
    pub(crate) fn app() -> App {
        app_with(|_| {})
    }

    /// Like `app`, running `setup` before the app finishes building.
    pub(crate) fn app_with(setup: impl FnOnce(&mut App)) -> App {
        let mut app = App::new();
        crate::source::register(&mut app);
        app.add_plugins(
            DefaultPlugins
                .set(AssetPlugin {
                    meta_check: AssetMetaCheck::Never,
                    ..default()
                })
                .set(RenderPlugin {
                    render_creation: WgpuSettings {
                        backends: None,
                        ..default()
                    }
                    .into(),
                    ..default()
                })
                .disable::<WinitPlugin>()
                // On Windows, a second app built on the same thread crashes with these on.
                .disable::<bevy::audio::AudioPlugin>()
                .disable::<bevy::gilrs::GilrsPlugin>()
                .disable::<bevy::log::LogPlugin>(),
        )
        .add_plugins((PlacesPlugin, crate::sky::SkyPlugin, ui::UiPlugin));
        setup(&mut app);
        app.finish();
        app.cleanup();
        app
    }

    pub(crate) fn example(name: &str) -> String {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../places");
        let path = dir.join(name).display().to_string();
        Address::parse(&path).unwrap().to_string()
    }

    /// A Place folder in a temp dir holding the given files.
    fn temp_place(name: &str, files: &[(&str, &str)]) -> String {
        let dir: PathBuf = std::env::temp_dir().join(format!("placefinder-client-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        dir.display().to_string()
    }

    /// Travels to `target` and runs the app until the load finishes.
    pub(crate) fn travel(app: &mut App, target: &str) {
        app.world_mut().write_message(Travel {
            target: target.into(),
            from_portal: false,
            crossing: None,
        });
        app.update();
        let start = Instant::now();
        while app.world().resource::<Status>().loading.is_some() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{target} didn't load: {:?}",
                app.world().resource::<Status>().error
            );
            std::thread::sleep(Duration::from_millis(5));
            app.update();
        }
    }

    pub(crate) fn current(app: &App) -> String {
        let status = app.world().resource::<Status>();
        status.current.as_ref().unwrap().address.to_string()
    }

    #[test]
    fn loads_gltf_and_glb_places() {
        let mut app = app();
        for name in ["", "meadow"] {
            travel(&mut app, &example(name));
            assert_eq!(app.world().resource::<Status>().error, None);
            assert_eq!(current(&app), example(name));
        }
    }

    fn count<C: Component>(app: &mut App) -> usize {
        app.world_mut().query::<&C>().iter(app.world()).count()
    }

    #[test]
    fn travel_between_scene_and_ui_places_leaves_only_the_new_one() {
        let mut app = app();
        travel(&mut app, &example("ui-test"));
        assert_eq!(app.world().resource::<Status>().error, None);
        assert_eq!(
            (count::<UiRoot>(&mut app), count::<WorldAssetRoot>(&mut app)),
            (1, 0)
        );
        travel(&mut app, &example(""));
        assert_eq!(
            (count::<UiRoot>(&mut app), count::<WorldAssetRoot>(&mut app)),
            (0, 1)
        );
        travel(&mut app, &example("ui-test"));
        assert_eq!(
            (count::<UiRoot>(&mut app), count::<WorldAssetRoot>(&mut app)),
            (1, 0)
        );
    }

    #[test]
    fn a_link_travels_to_its_target_from_the_current_place() {
        let mut app = app();
        travel(&mut app, &example("ui-test"));
        app.world_mut().write_message(FollowLink {
            target: "../meadow".into(),
        });
        app.update();
        let start = Instant::now();
        while current(&app) != example("meadow") {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the link didn't travel"
            );
            std::thread::sleep(Duration::from_millis(5));
            app.update();
        }
    }

    #[test]
    fn a_missing_or_invalid_ui_fails_like_a_missing_scene() {
        let manifest = "version = \"0.3.0\"\nname = \"A\"\nui = \"page.cml\"";
        let failing = [
            temp_place("missing-ui", &[("place.con", manifest)]),
            temp_place(
                "invalid-ui",
                &[
                    ("place.con", manifest),
                    ("page.cml", "<Box colour=Accent/>"),
                ],
            ),
        ];
        let mut app = app();
        travel(&mut app, &example(""));
        for target in &failing {
            travel(&mut app, target);
            assert!(app.world().resource::<Status>().error.is_some(), "{target}");
            assert_eq!(current(&app), example(""));
        }
    }

    #[test]
    fn a_failed_load_keeps_the_current_place() {
        let manifest = "version = \"0.3.0\"\nname = \"A\"\nscene = \"s.gltf\"\nspawn = (center = (0.0, 0.0, 0.0))";
        let failing = [
            temp_place("missing-scene", &[("place.con", manifest)]),
            temp_place("invalid", &[("place.con", "name = 3")]),
            temp_place("empty", &[]),
        ];
        let mut app = app();
        travel(&mut app, &example(""));
        for target in &failing {
            travel(&mut app, target);
            assert!(app.world().resource::<Status>().error.is_some(), "{target}");
            assert_eq!(current(&app), example(""));
        }
    }

    /// An app that walks the player among Portals.
    fn walking_app() -> App {
        app_with(|app| {
            app.add_plugins((crate::player::PlayerPlugin, crate::portals::PortalsPlugin));
        })
    }

    /// Puts the player's feet at `feet`, at rest.
    fn stand(app: &mut App, feet: Vec3) {
        let mut query = app.world_mut().query::<(&mut Transform, &mut Player)>();
        let (mut transform, mut player) = query.single_mut(app.world_mut()).unwrap();
        let pose = crate::portals::Pose {
            feet,
            yaw: 0.0,
            velocity: Vec3::ZERO,
        };
        player.arrive(&mut transform, &pose, feet);
    }

    /// The root of the loaded Place at `name`, beside the current one or not.
    fn loaded(app: &mut App, name: &str) -> Option<Entity> {
        let address = Address::parse(&example(name)).unwrap();
        let mut query = app.world_mut().query::<(Entity, &Place)>();
        query
            .iter(app.world())
            .find(|(_, p)| p.address == address)
            .map(|(e, _)| e)
    }

    /// Runs the app until `done`, standing the player at `feet` each frame.
    fn run_until(app: &mut App, feet: Vec3, mut done: impl FnMut(&mut App) -> bool) {
        let start = Instant::now();
        while !done(app) {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
            stand(app, feet);
            std::thread::sleep(Duration::from_millis(5));
            app.update();
        }
    }

    // Home's Portal to the Meadow is at (0, 1, -6), and its spawn 10 m from it.
    const NEAR_THE_MEADOW: Vec3 = Vec3::new(0.0, 0.0, -3.0);
    const FAR_AWAY: Vec3 = Vec3::new(0.0, 0.0, 30.0);
    const BEFORE_THE_MEADOW_PORTAL: Vec3 = Vec3::new(0.0, 0.0, -5.9);
    const PAST_THE_MEADOW_PORTAL: Vec3 = Vec3::new(0.0, 0.0, -6.1);

    /// Passes the Portal's plane in the last of two frames.
    fn walk_through_to_the_meadow(app: &mut App) {
        for feet in [BEFORE_THE_MEADOW_PORTAL, PAST_THE_MEADOW_PORTAL] {
            stand(app, feet);
            app.update();
        }
    }

    #[test]
    fn walking_toward_a_portal_loads_its_destination_and_walking_away_drops_it() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        for _ in 0..10 {
            app.update();
        }
        assert_eq!(loaded(&mut app, "meadow"), None);
        run_until(&mut app, NEAR_THE_MEADOW, |app| {
            loaded(app, "meadow").is_some()
        });
        run_until(&mut app, FAR_AWAY, |app| loaded(app, "meadow").is_none());
        assert!(loaded(&mut app, "").is_some());
    }

    #[test]
    fn crossing_an_open_portal_arrives_the_same_frame_without_loading_again() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        run_until(&mut app, NEAR_THE_MEADOW, |app| {
            loaded(app, "meadow").is_some()
        });
        let meadow = loaded(&mut app, "meadow");
        walk_through_to_the_meadow(&mut app);
        let status = app.world().resource::<Status>();
        assert_eq!(status.loading, None);
        assert_eq!(current(&app), format!("{}#home", example("meadow")));
        assert_eq!(
            Some(
                app.world()
                    .resource::<Status>()
                    .current
                    .as_ref()
                    .unwrap()
                    .root
            ),
            meadow
        );
    }

    #[test]
    fn a_closed_portal_shows_whether_its_destination_is_loading_failed_or_ui_only() {
        let ui = "version = \"0.3.0\"\nname = \"A\"\nui = \"page.cml\"";
        let ui = temp_place(
            "look-ui",
            &[("place.con", ui), ("page.cml", "<Text>A</Text>")],
        );
        let missing = temp_place("look-missing", &[]);
        let portal = |target: &str, z: f32| {
            format!("(target = {target:?}, center = (0.0, 1.0, {z:?}), size = (1.0, 2.0))")
        };
        let from = format!(
            "version = \"0.3.0\"\nname = \"A\"\nscene = \"scene.glb\"\nspawn = (center = (0.0, 0.0, 0.0))\nportals = [{}, {}]",
            portal(&ui, -3.0),
            portal(&missing, 3.0)
        );
        let from = temp_place("look-from", &[("place.con", &from)]);
        let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../places/meadow/scene.glb");
        std::fs::copy(scene, Path::new(&from).join("scene.glb")).unwrap();

        /// The UI-only Place's Portal, then the missing one's.
        fn looks(app: &mut App) -> Vec<Handle<StandardMaterial>> {
            let mut query = app.world_mut().query_filtered::<
                (&MeshMaterial3d<StandardMaterial>, &GlobalTransform),
                With<crate::portals::PortalPanel>,
            >();
            let mut panels: Vec<_> = query.iter(app.world()).collect();
            panels.sort_by(|a, b| a.1.translation().z.total_cmp(&b.1.translation().z));
            panels.iter().map(|(m, _)| m.0.clone()).collect()
        }
        let mut app = walking_app();
        travel(&mut app, &from);
        let of = app.world().resource::<crate::portals::Looks>();
        let (closed, loading, failed) = (of.closed.clone(), of.loading.clone(), of.failed.clone());
        run_until(&mut app, FAR_AWAY, |app| {
            looks(app) == [closed.clone(), closed.clone()]
        });
        stand(&mut app, Vec3::ZERO);
        app.update();
        assert_eq!(looks(&mut app), [loading.clone(), loading]);
        run_until(&mut app, Vec3::ZERO, |app| {
            looks(app) == [closed.clone(), failed.clone()]
        });
    }

    #[test]
    fn the_place_just_left_stays_loaded() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        let home = loaded(&mut app, "");
        // Home's Portal to Clearcoat faces +X, more than the unload distance from Clearcoat's own.
        let [before, past] = [-7.9, -8.1].map(|x| Vec3::new(x, 0.0, -1.0));
        run_until(&mut app, before, |app| {
            loaded(app, "materials/clearcoat").is_some()
        });
        for feet in [before, past] {
            stand(&mut app, feet);
            app.update();
        }
        assert!(current(&app).ends_with("clearcoat#home"));
        app.update();
        assert_eq!(loaded(&mut app, ""), home);
    }

    #[test]
    fn a_closed_portal_still_travels() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        run_until(&mut app, FAR_AWAY, |_| true);
        app.update();
        walk_through_to_the_meadow(&mut app);
        assert!(app.world().resource::<Status>().loading.is_some());
        run_until(&mut app, PAST_THE_MEADOW_PORTAL, |app| {
            app.world().resource::<Status>().loading.is_none()
        });
        assert_eq!(current(&app), format!("{}#home", example("meadow")));
    }
}
