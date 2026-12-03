use bevy::asset::{LoadState, RecursiveDependencyLoadState};
use bevy::gltf::{Gltf, GltfLoaderSettings};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use bevy::world_serialization::WorldAssetRoot;
use place::{Address, Base, Manifest};
use ui::{FollowLink, Tree, UiRoot};

use crate::address_bar::HEIGHT;
use crate::portals::Crossing;
use crate::source::{Bases, SOURCE};

/// Loads Places and moves between them. Travel only swaps Places once the new one has fully
/// loaded; a failed load leaves the current Place as it was.
pub struct PlacesPlugin;

impl Plugin for PlacesPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Travel>()
            .add_message::<Arrived>()
            .init_resource::<Status>()
            .add_systems(
                Update,
                (follow_links, start_travel, fetch_manifest, finish_travel)
                    .chain()
                    .in_set(Traveling),
            );
    }
}

/// The systems that act on `Travel`.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Traveling;

/// A request to go to an address. Typed addresses stand alone; a Portal's target is relative
/// to the current Place.
#[derive(Message)]
pub struct Travel {
    pub target: String,
    pub from_portal: bool,
    /// How the player stepped into the Portal, for coming out of a linked one.
    pub crossing: Option<Crossing>,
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

/// A UI-only Place's tree comes with its manifest.
type Loaded = Result<(Base, Manifest, Option<Tree>), String>;

#[derive(Component)]
struct Fetching(Task<(Address, Loaded)>, Option<Crossing>);

/// A Place on its way in.
struct Visit {
    address: Address,
    number: u32,
    manifest: Manifest,
    crossing: Option<Crossing>,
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
    fetching: Query<Entity, With<Fetching>>,
    pending: Query<(Entity, &Pending)>,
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
    status.loading = Some(address.to_string());
    status.error = None;
    let task = AsyncComputeTaskPool::get().spawn(async move {
        let result = load(&address);
        (address, result)
    });
    commands.spawn(Fetching(task, *crossing));
}

fn load(address: &Address) -> Loaded {
    let (base, manifest) = place::load(address).map_err(|e| e.to_string())?;
    let Some(path) = &manifest.ui else {
        return Ok((base, manifest, None));
    };
    let bytes = base.fetch(path).map_err(|e| e.to_string())?;
    let text = String::from_utf8(bytes).map_err(|_| place::Text::manifest_not_text.get())?;
    let tree = ui::read(path, &text).map_err(|e| match e {
        ui::ReadError::Invalid(e) => e,
        ui::ReadError::Misplaced(kind) => {
            place::Text::element_misplaced.fill(&[("element", &format!("{kind:?}"))])
        }
        ui::ReadError::OutsidePlace(src) => place::Text::file_outside_place.fill(&[("path", &src)]),
        ui::ReadError::HeadingLevel(level) => {
            place::Text::heading_level.fill(&[("level", &level.to_string())])
        }
    })?;
    Ok((base, manifest, Some(tree)))
}

fn fetch_manifest(
    mut commands: Commands,
    mut fetching: Query<(Entity, &mut Fetching)>,
    mut status: ResMut<Status>,
    mut next_number: Local<u32>,
    mut arrived: MessageWriter<Arrived>,
    bases: Res<Bases>,
    assets: Res<AssetServer>,
) {
    for (entity, mut fetch) in &mut fetching {
        let Some((address, result)) = block_on(poll_once(&mut fetch.0)) else {
            continue;
        };
        commands.entity(entity).despawn();
        let (base, manifest, tree) = match result {
            Ok(loaded) => loaded,
            Err(e) => {
                fail(&mut status, e);
                continue;
            }
        };
        *next_number += 1;
        bases.insert(*next_number, base);
        let visit = Visit {
            address,
            number: *next_number,
            manifest,
            crossing: fetch.1,
        };
        let place_files = format!("{SOURCE}://{}/", *next_number);
        if let Some(tree) = tree {
            let root = commands
                .spawn((
                    Name::new(visit.manifest.name.clone()),
                    UiRoot {
                        tree,
                        assets: place_files,
                    },
                    Node {
                        position_type: PositionType::Absolute,
                        top: px(HEIGHT),
                        left: px(0),
                        right: px(0),
                        bottom: px(0),
                        ..default()
                    },
                    // Under the address bar's status line.
                    GlobalZIndex(-1),
                ))
                .id();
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
    mut status: ResMut<Status>,
    mut arrived: MessageWriter<Arrived>,
    bases: Res<Bases>,
    assets: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
) {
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
                failed.unwrap_or_else(|| {
                    let path = visit.manifest.scene.as_deref().unwrap_or_default();
                    place::Text::scene_without_scene.fill(&[("scene", &path)])
                }),
            );
            continue;
        };
        commands.entity(entity).despawn();
        let root = commands
            .spawn((
                Name::new(visit.manifest.name.clone()),
                Transform::default(),
                Visibility::default(),
            ))
            .with_child(WorldAssetRoot(scene))
            .id();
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

/// Swaps the current Place for the visit, whose root is already spawned.
fn arrive(
    commands: &mut Commands,
    status: &mut Status,
    arrived: &mut MessageWriter<Arrived>,
    bases: &Bases,
    root: Entity,
    visit: &Visit,
) {
    if let Some(old) = status.current.take() {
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
    arrived.write(Arrived {
        root,
        manifest: visit.manifest.clone(),
        crossing: visit.crossing,
    });
}

fn fail(status: &mut Status, reason: String) {
    warn!("failed to load a Place: {reason}");
    status.loading = None;
    status.error = Some(reason);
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
        let manifest = "version = \"0.2.0\"\nname = \"A\"\nui = \"page.cml\"";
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
        let manifest = "version = \"0.2.0\"\nname = \"A\"\nscene = \"s.gltf\"\nspawn = (center = (0.0, 0.0, 0.0))";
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
}
