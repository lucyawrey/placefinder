use std::collections::HashMap;
use std::time::Duration;

use bevy::app::{HierarchyPropagatePlugin, Propagate, PropagateSet};
use bevy::asset::{LoadState, RecursiveDependencyLoadState};
use bevy::camera::visibility::{RenderLayers, VisibilitySystems};
use bevy::gltf::{Gltf, GltfLoaderSettings};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use bevy::world_serialization::WorldAssetRoot;
use place::fetch::FetchError;
use place::{Address, Base, Manifest};
use ui::{FollowLink, ReadError, Tree, UiRoot};

use crate::player::{Player, Showing, Solids, Staying};
use crate::portals::{Crossing, Portal};
use crate::ready::{Drawable, Ready};
use crate::settings::{PortalDistances, PortalDoorways, PortalFrame};
use crate::source::{Bases, Files, SOURCE, apart};

/// Loads Places and moves between them. Travel only swaps Places once the new one has fully
/// loaded; a failed load leaves the current Place as it was. The destinations of nearby Portals
/// load in the background, so travel to them is instant. Loading the current Place again, as
/// saving one of its files does, swaps in the new version around the player.
pub struct PlacesPlugin;

impl Plugin for PlacesPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Travel>()
            .add_message::<Stop>()
            .add_message::<DropPlaces>()
            .add_message::<Arrived>()
            .add_message::<Spawned>()
            .init_resource::<Status>()
            .init_resource::<PortalDistances>()
            .init_resource::<PortalFrame>()
            .init_resource::<PortalDoorways>()
            .init_resource::<Failed>()
            .init_resource::<Unseen>()
            .init_resource::<Held>()
            .add_plugins(HierarchyPropagatePlugin::<RenderLayers>::new(PostUpdate))
            // A Place's scene would show in every view for a frame before it has its layer.
            .configure_sets(
                PostUpdate,
                PropagateSet::<RenderLayers>::default().before(VisibilitySystems::CheckVisibility),
            )
            .add_systems(
                Update,
                (
                    follow_links,
                    // Before anything arrives this frame, which is in the version then current.
                    swap,
                    drop_places,
                    start_travel,
                    stop,
                    watch,
                    fetch_manifest,
                    finish_travel,
                )
                    .chain()
                    .in_set(Traveling),
            )
            // It goes by where the player is, which an arrival changes, and despawns Places other
            // systems may be adding to.
            .add_systems(
                Update,
                prefetch.in_set(Prefetching).after(Traveling).after(Showing),
            )
            // A way back copies the Portal the player came through.
            .add_systems(Update, give_up_reload.after(Prefetching));
    }
}

/// Where a UI-only Place's page is among the window's UI.
const PAGE_LAYER: i32 = -2;
/// Render layer 0 holds everything outside a Place.
const FIRST_PLACE_LAYER: usize = 1;
/// A destination is dropped at this many times its Portal's load distance. A placeholder.
const UNLOAD: f32 = 1.5;
/// The time between dropping one Place and the next. Dropping many at once, as when a crossing
/// leaves a Place with many Portals, makes for a slow frame, which shows as a jump in a headset.
const DROP_GAP: Duration = Duration::from_millis(500);
/// How long a failed destination waits before it's tried again. A placeholder.
const RETRY: Duration = Duration::from_secs(30);
/// How often the files of loaded Places are checked for changes. One is read again once it's the
/// same in two checks in a row, so that it's whole.
const CHECK: Duration = Duration::from_millis(250);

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
    /// The entry in `History` this goes back or forward to.
    pub entry: Option<usize>,
    /// Whether an agent asked for it.
    pub agent: bool,
}

impl Travel {
    /// To a typed address.
    pub fn to(target: impl Into<String>) -> Travel {
        Travel {
            target: target.into(),
            from_portal: false,
            crossing: None,
            entry: None,
            agent: false,
        }
    }

    /// Back or forward to an entry in `History`.
    pub fn step(address: &Address, entry: usize) -> Travel {
        Travel {
            entry: Some(entry),
            ..Travel::to(address.to_string())
        }
    }

    /// Whether it opens the address the player is at, which loads it again as a browser does.
    pub fn reloads(&self, status: &Status) -> bool {
        let here = status.current.as_ref().map(|c| &c.address);
        !self.from_portal
            && self.entry.is_none()
            && here.is_some_and(|here| Address::parse(&self.target).as_ref() == Ok(here))
    }
}

/// A request to drop Places loaded beside the current one.
#[derive(Message, PartialEq)]
pub enum DropPlaces {
    All,
    /// Those the current one's Portals lead to.
    LedTo,
}

/// A request to stop the travel underway and stay in the current Place.
#[derive(Message)]
pub struct Stop;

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
    /// The entry in `History` the player went back or forward to.
    pub entry: Option<usize>,
}

/// The current Place and what's happening to it, for the top bar to show.
#[derive(Resource, Default)]
pub struct Status {
    pub current: Option<Current>,
    pub loading: Option<String>,
    /// The Place that's loading again around the player, without a fragment.
    pub reloading: Option<Address>,
    /// Why the last travel or reload failed.
    pub error: Option<String>,
    /// Where the last travel or reload was to, if it failed.
    pub failed: Option<String>,
    /// Where the last travel was to, if it was stopped with no Place to stay in.
    pub stopped: Option<String>,
    /// Where the last Portal opened was to, if there was no room for it.
    pub no_room: Option<String>,
}

impl Status {
    pub fn clear_problems(&mut self) {
        (self.error, self.failed, self.no_room) = (None, None, None);
        self.stopped = None;
    }

    fn is_at(&self, place: &Address) -> bool {
        (self.current.as_ref()).is_some_and(|c| c.address.without_fragment() == *place)
    }

    /// Whether the current Place is explored with the mouse captured.
    pub fn captures_mouse(&self) -> bool {
        (self.current.as_ref()).is_some_and(|c| c.manifest.capture_mouse)
    }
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

/// On the root of the current Place's newer version, until it can take its place.
#[derive(Component)]
pub struct Waiting(By);

/// On a child of a Place's root that stays when the Place is loaded again.
#[derive(Component, Default)]
pub struct Stays;

/// Destinations that failed to load beside the current Place, and so stay unloaded for `RETRY`, or
/// until the player has left the load distance of every Portal to them.
#[derive(Resource, Default)]
pub struct Failed(Vec<(Address, Timer)>);

impl Failed {
    pub fn contains(&self, address: &Address) -> bool {
        self.0.iter().any(|(a, _)| a == address)
    }

    fn note(&mut self, address: Address) {
        self.0.push((address, Timer::new(RETRY, TimerMode::Once)));
    }

    /// Lets the destination be tried again right away.
    pub fn clear(&mut self, address: &Address) {
        self.0.retain(|(a, _)| a != address);
    }
}

/// The Places last found to refuse seamless visits, which never show through other Places' Portals.
#[derive(Resource, Default)]
pub struct Unseen(Vec<Address>);

impl Unseen {
    /// Notes whether the Place at `address` refuses them.
    pub fn note(&mut self, address: &Address, manifest: &Manifest) {
        self.0.retain(|a| a != address);
        if !manifest.seamless_visits {
            self.0.push(address.clone());
        }
    }

    pub fn contains(&self, address: &Address) -> bool {
        self.0.contains(address)
    }
}

/// The sites on the web that loaded Places were on or led to before a reload the player didn't ask for. Until
/// they reload or go somewhere, no other loads by itself: an agent could write a Portal whose
/// address carries what it has read.
#[derive(Resource, Default)]
pub struct Held(Option<Vec<String>>);

impl Held {
    pub fn holds(&self, address: &Address) -> bool {
        (self.0.as_ref().zip(site(address))).is_some_and(|(known, site)| !known.contains(&site))
    }

    /// Lets its site load: someone asked for it.
    pub fn allow(&mut self, address: &Address) {
        if let Some(known) = &mut self.0 {
            known.extend(site(address));
        }
    }

    fn hold(&mut self, places: &Query<(Entity, &Place)>, portals: &Query<(&Portal, &ChildOf)>) {
        self.0.get_or_insert_with(|| {
            let led_to = portals.iter().filter_map(|(portal, parent)| {
                let (_, place) = places.get(parent.parent()).ok()?;
                place.address.resolve(&portal.target).ok()
            });
            let own = places.iter().map(|(_, place)| place.address.clone());
            led_to.chain(own).filter_map(|it| site(&it)).collect()
        });
    }
}

/// The site an address is on, unless it's this computer.
pub fn site(address: &Address) -> Option<String> {
    let Base::Http(url) = address.base() else {
        return None;
    };
    let host = url.split('/').nth(2)?.to_string();
    let name = host
        .rsplit_once(':')
        .map_or(host.as_str(), |(name, _)| name);
    (!["localhost", "127.0.0.1", "[::1]"].contains(&name)).then_some(host)
}

/// The only sites on the web that Places load from, where it's there. An address can carry what an
/// agent read to whoever runs its site, also from a Portal in a Place the agent wrote.
#[derive(Resource, Default)]
pub struct Sites(Vec<String>);

impl Sites {
    pub fn allow(&mut self, address: &Address) {
        self.0.extend(site(address));
    }

    pub fn has(&self, address: &Address) -> bool {
        site(address).is_none_or(|site| self.0.contains(&site))
    }
}

/// A UI-only Place's tree comes with its manifest. Beside it are the files read, also for an error.
type Loaded = (Result<(Base, Manifest, Option<Tree>), String>, Files);

/// Who asked for a reload.
#[derive(Clone, Copy, PartialEq)]
enum By {
    Player,
    Agent,
    SavedFile,
}

#[derive(Clone, Copy)]
enum Purpose {
    Travel {
        crossing: Option<Crossing>,
        entry: Option<usize>,
    },
    /// Loading beside the current Place.
    Prefetch,
    /// Loading the current Place again, to swap around the player.
    Reload(By),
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
            from_portal: true,
            ..Travel::to(link.target.clone())
        });
    }
}

fn start_travel(
    mut commands: Commands,
    mut requests: MessageReader<Travel>,
    mut status: ResMut<Status>,
    mut arrived: MessageWriter<Arrived>,
    mut fetching: Query<(Entity, &mut Fetching)>,
    mut pending: Query<(Entity, &mut Pending)>,
    places: Query<(Entity, &Place)>,
    waiting: Query<Entity, With<Waiting>>,
    portals: Query<(&Portal, &ChildOf)>,
    bases: Res<Bases>,
    sites: Option<Res<Sites>>,
    mut held: ResMut<Held>,
) {
    let Some(request) = requests.read().last() else {
        return;
    };
    let Travel {
        target,
        from_portal,
        crossing,
        entry,
        agent,
    } = request;
    let address = match (&status.current, from_portal) {
        (Some(current), true) => current.address.resolve(target),
        _ => Address::parse(target),
    };
    let address = match address {
        Ok(a) => a,
        Err(e) => {
            status.clear_problems();
            status.error = Some(e.to_string());
            status.failed = Some(target.clone());
            return;
        }
    };
    let key = address.without_fragment();
    let reload = request.reloads(&status);
    status.clear_problems();
    match (*agent, reload) {
        (true, true) => held.hold(&places, &portals),
        (true, false) => held.allow(&address),
        (false, _) if reload || !status.is_at(&key) => held.0 = None,
        _ => {}
    }
    let purpose = match reload {
        true => Purpose::Reload(if *agent { By::Agent } else { By::Player }),
        false => Purpose::Travel {
            crossing: *crossing,
            entry: *entry,
        },
    };
    // A reload starts over, since it may have read files from before they changed. Going somewhere
    // leaves one alone, until the player is there.
    let keeps = |other| match other {
        Purpose::Reload(_) => !reload,
        Purpose::Prefetch => reload,
        Purpose::Travel { .. } => false,
    };
    let mut underway = false;
    for (entity, mut fetch) in &mut fetching {
        if keeps(fetch.purpose) {
            continue;
        }
        if !reload && fetch.address.without_fragment() == key {
            (fetch.address, fetch.purpose) = (address.clone(), purpose);
            underway = true;
        } else {
            commands.entity(entity).despawn();
        }
    }
    for (entity, mut place) in &mut pending {
        let visit = &mut place.visit;
        if keeps(visit.purpose) {
            continue;
        }
        if !reload && visit.address.without_fragment() == key {
            (visit.address, visit.purpose) = (address.clone(), purpose);
            underway = true;
        } else {
            commands.entity(entity).despawn();
            bases.remove(visit.number);
        }
    }
    if reload {
        for root in &waiting {
            commands.entity(root).despawn();
            bases.remove(places.get(root).expect("it's a Place").1.number);
        }
        status.loading = None;
        status.reloading = Some(key);
        commands.spawn(fetch(address, purpose, sites.as_deref()));
        return;
    }
    let found = (places.iter()).find(|(root, p)| p.address == key && !waiting.contains(*root));
    if let Some((root, place)) = found {
        let visit = Visit {
            address,
            number: place.number,
            manifest: place.manifest.clone(),
            purpose,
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
    if !underway {
        commands.spawn(fetch(address, purpose, sites.as_deref()));
    }
}

/// Drops the Places loaded beside the current one, and what's known of those that aren't, so each loads
/// again from its files.
fn drop_places(
    mut commands: Commands,
    mut asked: MessageReader<DropPlaces>,
    status: Res<Status>,
    portals: Query<(&Portal, &ChildOf)>,
    places: Query<(Entity, &Place), Without<Waiting>>,
    fetching: Query<(Entity, &Fetching)>,
    pending: Query<(Entity, &Pending)>,
    mut failed: ResMut<Failed>,
    mut unseen: ResMut<Unseen>,
    bases: Res<Bases>,
) {
    let (all, asked) = asked.read().fold((false, false), |(all, _), asked| {
        (all || *asked == DropPlaces::All, true)
    });
    let Some(current) = status.current.as_ref().filter(|_| asked) else {
        return;
    };
    let led_to: Vec<Address> = (portals.iter())
        .filter(|(_, parent)| parent.parent() == current.root)
        .filter_map(|(portal, _)| current.address.resolve(&portal.target).ok())
        .map(|address| address.without_fragment())
        .collect();
    let drops = |address: &Address| all || led_to.contains(&address.without_fragment());
    failed.0.retain(|(address, _)| !drops(address));
    unseen.0.retain(|address| !drops(address));
    for (root, place) in &places {
        if root != current.root && drops(&place.address) {
            commands.entity(root).despawn();
            bases.remove(place.number);
        }
    }
    for (entity, fetch) in &fetching {
        if matches!(fetch.purpose, Purpose::Prefetch) && drops(&fetch.address) {
            commands.entity(entity).despawn();
        }
    }
    for (entity, Pending { visit, .. }) in &pending {
        if matches!(visit.purpose, Purpose::Prefetch) && drops(&visit.address) {
            commands.entity(entity).despawn();
            bases.remove(visit.number);
        }
    }
}

fn stop(
    mut commands: Commands,
    mut stops: MessageReader<Stop>,
    mut status: ResMut<Status>,
    fetching: Query<(Entity, &Fetching)>,
    pending: Query<(Entity, &Pending)>,
    waiting: Query<(Entity, &Place), With<Waiting>>,
    bases: Res<Bases>,
) {
    if stops.read().count() == 0 {
        return;
    }
    // So that what's changed by now doesn't start it again.
    if status.reloading.take().is_some()
        && let Some(current) = &status.current
        && let Some(files) = bases.changed().remove(&current.number)
    {
        bases.update(current.number, files);
    }
    for (root, place) in &waiting {
        commands.entity(root).despawn();
        bases.remove(place.number);
    }
    let stopped = status.loading.take();
    if status.current.is_none() {
        status.stopped = stopped;
    }
    for (entity, fetch) in &fetching {
        if !matches!(fetch.purpose, Purpose::Prefetch) {
            commands.entity(entity).despawn();
        }
    }
    for (entity, Pending { visit, .. }) in &pending {
        if !matches!(visit.purpose, Purpose::Prefetch) {
            commands.entity(entity).despawn();
            bases.remove(visit.number);
        }
    }
}

/// Gives up loading a Place again once the player is in another. The old version goes too, so it
/// isn't what they see when they look back.
fn give_up_reload(
    mut commands: Commands,
    mut status: ResMut<Status>,
    fetching: Query<(Entity, &Fetching)>,
    pending: Query<(Entity, &Pending)>,
    places: Query<(Entity, &Place)>,
    bases: Res<Bases>,
) {
    let Some(left) = (status.reloading.clone()).filter(|place| !status.is_at(place)) else {
        return;
    };
    status.reloading = None;
    for (entity, fetch) in &fetching {
        if let Purpose::Reload(_) = fetch.purpose {
            commands.entity(entity).despawn();
        }
    }
    for (entity, Pending { visit, .. }) in &pending {
        if let Purpose::Reload(_) = visit.purpose {
            commands.entity(entity).despawn();
            bases.remove(visit.number);
        }
    }
    for (root, place) in &places {
        if place.address == left {
            commands.entity(root).despawn();
            bases.remove(place.number);
        }
    }
}

/// Loads the current Place again when a file it was read from changes, and drops a Place beside it
/// whose files do. Only Places in folders can tell.
fn watch(
    mut commands: Commands,
    mut status: ResMut<Status>,
    mut held: ResMut<Held>,
    places: Query<(Entity, &Place)>,
    portals: Query<(&Portal, &ChildOf)>,
    bases: Res<Bases>,
    sites: Option<Res<Sites>>,
    time: Res<Time<Real>>,
    mut since: Local<Duration>,
    mut check: Local<Option<Task<HashMap<u32, Files>>>>,
    mut last: Local<HashMap<u32, Files>>,
) {
    *since += time.delta();
    let Some(task) = &mut *check else {
        if *since >= CHECK {
            *since = Duration::ZERO;
            let bases = bases.clone();
            *check = Some(AsyncComputeTaskPool::get().spawn(async move { bases.changed() }));
        }
        return;
    };
    let Some(changed) = block_on(poll_once(task)) else {
        return;
    };
    *check = None;
    let last = std::mem::replace(&mut *last, changed.clone());
    if status.loading.is_some() || status.reloading.is_some() {
        return;
    }
    for (number, files) in changed {
        if last.get(&number) != Some(&files) {
            continue;
        }
        let current = status.current.as_ref().filter(|c| c.number == number);
        if let Some(address) = current.map(|c| c.address.clone()) {
            held.hold(&places, &portals);
            bases.update(number, files);
            status.clear_problems();
            status.reloading = Some(address.without_fragment());
            let purpose = Purpose::Reload(By::SavedFile);
            commands.spawn(fetch(address, purpose, sites.as_deref()));
        } else if let Some((root, _)) = places.iter().find(|(_, p)| p.number == number) {
            held.hold(&places, &portals);
            commands.entity(root).despawn();
            bases.remove(number);
        }
    }
}

fn fetch(address: Address, purpose: Purpose, sites: Option<&Sites>) -> Fetching {
    let loading = address.clone();
    let allowed = sites.is_none_or(|sites| sites.has(&address));
    Fetching {
        task: apart(move || match allowed {
            true => load(&loading),
            false => (
                Err(place::Text::mcp_new_site.get().into()),
                Files::default(),
            ),
        }),
        address,
        purpose,
    }
}

fn load(address: &Address) -> Loaded {
    let mut files = Files::default();
    (read(address, &mut files), files)
}

fn read(address: &Address, files: &mut Files) -> Result<(Base, Manifest, Option<Tree>), String> {
    let base = address.base();
    match address.manifest() {
        Some(name) => files.note(&base, name),
        None => [place::MANIFEST, place::MANIFEST_JSON]
            .iter()
            .for_each(|name| files.note(&base, name)),
    }
    let (base, manifest) = place::load(address).map_err(|e| e.to_string())?;
    let Some(path) = &manifest.ui else {
        return Ok((base, manifest, None));
    };
    files.note(&base, path);
    let bytes = base.fetch(path).map_err(|e| e.to_string())?;
    let text = String::from_utf8(bytes).map_err(|_| place::Text::page_not_text.get())?;
    let folder = path.rfind('/').map_or("", |end| &path[..=end]);
    let tree = ui::read_with(path, &text, |name| {
        let file = format!("{folder}{name}.cmlx");
        files.note(&base, &file);
        let bytes = match base.fetch(&file) {
            Ok(bytes) => bytes,
            Err(FetchError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(ReadError::Invalid(e.to_string())),
        };
        String::from_utf8(bytes).map(Some).map_err(|_| {
            ReadError::Invalid(format!("{name}.cmlx: {}", place::Text::page_not_text.get()))
        })
    })
    .map_err(|e| match e {
        ReadError::Invalid(e) => e,
        ReadError::Misplaced(kind) => {
            place::Text::element_misplaced.fill(&[("element", &format!("{kind:?}"))])
        }
        ReadError::OutsidePlace(src) => place::Text::file_outside_place.fill(&[("path", &src)]),
        ReadError::DuplicateId(id) => place::Text::duplicate_element_id.fill(&[("id", &id)]),
        ReadError::UnknownTag { name, file } => {
            place::Text::unknown_element.fill(&[("name", &name), ("file", &file)])
        }
        ReadError::NoScript(name) => place::Text::component_without_script.fill(&[("name", &name)]),
        ReadError::HoldsItself(name) => {
            place::Text::component_holds_itself.fill(&[("name", &name)])
        }
        ReadError::ComponentInDefault(name) => {
            place::Text::component_in_default.fill(&[("name", &name)])
        }
        ReadError::TooManyComponents(most) => {
            place::Text::too_many_components.fill(&[("most", &most)])
        }
        ReadError::TooManyElements(most) => place::Text::too_many_elements.fill(&[("most", &most)]),
        ReadError::NestedTooDeep(most) => place::Text::nested_too_deep.fill(&[("most", &most)]),
    })?;
    Ok((base, manifest, Some(tree)))
}

fn fetch_manifest(
    mut commands: Commands,
    mut fetching: Query<(Entity, &mut Fetching)>,
    mut status: ResMut<Status>,
    mut failed: ResMut<Failed>,
    mut unseen: ResMut<Unseen>,
    mut next_number: Local<u32>,
    mut arrived: MessageWriter<Arrived>,
    mut spawned: MessageWriter<Spawned>,
    bases: Res<Bases>,
    assets: Res<AssetServer>,
) {
    for (entity, mut fetch) in &mut fetching {
        let Some((result, files)) = block_on(poll_once(&mut fetch.task)) else {
            continue;
        };
        commands.entity(entity).despawn();
        let (address, purpose) = (fetch.address.clone(), fetch.purpose);
        if matches!(purpose, Purpose::Reload(_)) && !status.is_at(&address.without_fragment()) {
            continue;
        }
        let (base, manifest, tree) = match result {
            Ok(loaded) => loaded,
            Err(e) => {
                fail(&mut status, &mut failed, purpose, &address, e);
                watch_also(&status, &bases, purpose, files);
                continue;
            }
        };
        unseen.note(&address.without_fragment(), &manifest);
        if !manifest.seamless_visits && matches!(purpose, Purpose::Prefetch) {
            continue;
        }
        *next_number += 1;
        bases.insert(*next_number, base, files);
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
                        theme: ui::Theme::default(),
                        assets: place_files,
                        tab_group: 0,
                        see_through: false,
                    },
                    // The top bar sets its padding.
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        right: px(0),
                        top: px(0),
                        bottom: px(0),
                        ..default()
                    },
                    // Under the top bar and the loading screen.
                    GlobalZIndex(PAGE_LAYER),
                ))
                .id();
            spawned.write(Spawned {
                root,
                address: visit.address.without_fragment(),
                manifest: visit.manifest.clone(),
            });
            let current = status.current.as_ref();
            if let Purpose::Reload(_) = purpose
                && let Some(current) = current.filter(|c| c.manifest.ui.is_some())
            {
                commands.entity(current.root).despawn();
                replace(&mut status, &bases, root, &visit);
                continue;
            }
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
    mut failed: ResMut<Failed>,
    mut arrived: MessageWriter<Arrived>,
    mut spawned: MessageWriter<Spawned>,
    bases: Res<Bases>,
    assets: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
) {
    let mut layers: Vec<usize> = places.iter().map(|p| p.layer).collect();
    for (entity, Pending { visit, gltf }) in &pending {
        let reloads = matches!(visit.purpose, Purpose::Reload(_));
        if reloads && !status.is_at(&visit.address.without_fragment()) {
            continue;
        }
        let error = match (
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
        let Some(scene) = scene.filter(|_| error.is_none()) else {
            commands.entity(entity).despawn();
            let files = bases.remove(visit.number);
            watch_also(&status, &bases, visit.purpose, files);
            fail(
                &mut status,
                &mut failed,
                visit.purpose,
                &visit.address,
                error.unwrap_or_else(|| {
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
        let was_page = (status.current.as_ref()).is_some_and(|c| c.manifest.ui.is_some());
        match visit.purpose {
            Purpose::Prefetch => {}
            Purpose::Reload(by) if !was_page => _ = commands.entity(root).insert(Waiting(by)),
            _ => arrive(
                &mut commands,
                &mut status,
                &mut arrived,
                &bases,
                root,
                visit,
            ),
        }
    }
}

/// Puts the newer version of the current Place around the player once it's solid and can be drawn.
fn swap(
    mut commands: Commands,
    newer: Option<Single<(Entity, &Place, &Waiting), (With<Solids>, With<Drawable>)>>,
    stays: Query<(Entity, &ChildOf), With<Stays>>,
    mut staying: Staying,
    mut status: ResMut<Status>,
    mut arrived: MessageWriter<Arrived>,
    mut drop: MessageWriter<DropPlaces>,
    bases: Res<Bases>,
) {
    let (Some(newer), Some(current)) = (newer, &status.current) else {
        return;
    };
    let (root, place, &Waiting(by)) = *newer;
    if !status.is_at(&place.address) {
        return;
    }
    let old = current.root;
    let visit = Visit {
        address: current.address.clone(),
        number: place.number,
        manifest: place.manifest.clone(),
        purpose: Purpose::Reload(by),
    };
    (commands.entity(root))
        .remove::<(Waiting, Drawable)>()
        .insert(Ready);
    for (entity, parent) in &stays {
        if parent.parent() == old {
            commands.entity(entity).try_insert(ChildOf(root));
        }
    }
    if staying.stay(old, root, &current.manifest, &place.manifest) {
        commands.entity(old).despawn();
        replace(&mut status, &bases, root, &visit);
    } else {
        arrive(
            &mut commands,
            &mut status,
            &mut arrived,
            &bases,
            root,
            &visit,
        );
    }
    // The Places beside a saved one haven't changed.
    if by != By::SavedFile {
        drop.write(DropPlaces::LedTo);
    }
}

/// Makes the newer version of the current Place the current one, with the player where they are.
fn replace(status: &mut Status, bases: &Bases, root: Entity, visit: &Visit) {
    let current = status.current.as_mut().expect("it's loaded again");
    bases.remove(current.number);
    (current.number, current.root) = (visit.number, root);
    current.manifest = visit.manifest.clone();
    status.reloading = None;
    info!("loaded {} again", visit.address);
}

/// Watches the files of a reload that failed, so that fixing one tries again.
fn watch_also(status: &Status, bases: &Bases, purpose: Purpose, files: Files) {
    if let (Purpose::Reload(_), Some(current)) = (purpose, &status.current) {
        bases.update(current.number, files);
    }
}

/// Where one of the current Place's Portals leads, and how far it is from the player.
pub struct Way {
    pub address: Address,
    pub distance: f32,
    load_distance: f32,
    seamless: bool,
}

/// The ways out of `current`, nearest first. None without a player.
pub fn ways(
    current: &Current,
    player: Option<&Transform>,
    portals: &Query<(&Portal, &Transform, &ChildOf)>,
    distances: &PortalDistances,
) -> Vec<Way> {
    let Some(player) = player else {
        return Vec::new();
    };
    // Place roots stay at the origin, so a Portal's Transform is where it is in the world.
    let mut ways: Vec<Way> = portals
        .iter()
        .filter(|(.., parent)| parent.parent() == current.root)
        .filter_map(|(portal, transform, _)| {
            Some(Way {
                address: current
                    .address
                    .resolve(&portal.target)
                    .ok()?
                    .without_fragment(),
                distance: portal.distance(transform, player.translation),
                load_distance: portal.load_distance.unwrap_or(distances.load),
                seamless: portal.seamless,
            })
        })
        .collect();
    ways.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    ways
}

/// Loads the nearest unloaded destination of the current Place's Portals within their load
/// distance, and drops loaded Places the player is far from every Portal to. They load one at a
/// time, but a near one doesn't wait for a far one. Without a player, nothing is near.
fn prefetch(
    mut commands: Commands,
    status: Res<Status>,
    mut failed: ResMut<Failed>,
    (unseen, held): (Res<Unseen>, Res<Held>),
    player: Option<Single<&Transform, With<Player>>>,
    portals: Query<(&Portal, &Transform, &ChildOf)>,
    places: Query<(Entity, &Place), Without<Waiting>>,
    fetching: Query<(Entity, &Fetching)>,
    pending: Query<(Entity, &Pending)>,
    bases: Res<Bases>,
    distances: Res<PortalDistances>,
    sites: Option<Res<Sites>>,
    time: Res<Time>,
    mut until_drop: Local<Duration>,
) {
    let Some(current) = &status.current else {
        return;
    };
    let ways = ways(current, player.as_deref().copied(), &portals, &distances);
    let within = |address: &Address, times: f32| {
        ways.iter()
            .any(|w| w.address == *address && w.distance <= w.load_distance * times)
    };
    *until_drop = until_drop.saturating_sub(time.delta());
    if until_drop.is_zero()
        && let Some((root, place)) = places
            .iter()
            .find(|(root, place)| *root != current.root && !within(&place.address, UNLOAD))
    {
        commands.entity(root).despawn();
        bases.remove(place.number);
        *until_drop = DROP_GAP;
    }
    let mut underway = Vec::new();
    for (entity, fetch) in &fetching {
        let address = fetch.address.without_fragment();
        if let Purpose::Prefetch = fetch.purpose
            && !within(&address, UNLOAD)
        {
            commands.entity(entity).despawn();
        }
        underway.push(address);
    }
    for (entity, Pending { visit, .. }) in &pending {
        let address = visit.address.without_fragment();
        if let Purpose::Prefetch = visit.purpose
            && !within(&address, UNLOAD)
        {
            commands.entity(entity).despawn();
            bases.remove(visit.number);
        }
        underway.push(address);
    }
    failed
        .0
        .retain_mut(|(a, wait)| !wait.tick(time.delta()).is_finished() && within(a, 1.0));
    // A Portal within the player's own load distance doesn't wait for the load of one beyond it.
    let near = distances.load;
    let far_only = !ways
        .iter()
        .any(|w| w.distance <= near && underway.contains(&w.address));
    let free = status.loading.is_none()
        && match underway.len() {
            0 => true,
            1 => far_only,
            _ => false,
        };
    if !free {
        return;
    }
    let loaded = |address: &Address| places.iter().any(|(_, p)| p.address == *address);
    let next = ways.iter().find(|w| {
        w.seamless
            && w.distance <= w.load_distance
            && (underway.is_empty() || w.distance <= near)
            && !underway.contains(&w.address)
            && !loaded(&w.address)
            && !failed.contains(&w.address)
            && !unseen.contains(&w.address)
            && !held.holds(&w.address)
    });
    if let Some(way) = next {
        commands.spawn(fetch(
            way.address.clone(),
            Purpose::Prefetch,
            sites.as_deref(),
        ));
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
    // A Place with a scene stays loaded beside the new one, until the player is far from it,
    // unless the new one is the same Place loaded again.
    if let Some(old) = status.current.take()
        && old.root != root
        && (old.manifest.ui.is_some()
            || old.address.without_fragment() == visit.address.without_fragment())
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
    let (crossing, entry) = match visit.purpose {
        Purpose::Travel { crossing, entry } => {
            status.loading = None;
            (crossing, entry)
        }
        _ => {
            status.reloading = None;
            (None, None)
        }
    };
    arrived.write(Arrived {
        root,
        manifest: visit.manifest.clone(),
        crossing,
        entry,
    });
}

fn fail(
    status: &mut Status,
    failed: &mut Failed,
    purpose: Purpose,
    address: &Address,
    reason: String,
) {
    match purpose {
        Purpose::Travel { .. } | Purpose::Reload(_) => {
            warn!("failed to load a Place: {reason}");
            match purpose {
                Purpose::Reload(_) => status.reloading = None,
                _ => status.loading = None,
            }
            status.error = Some(reason);
            status.failed = Some(address.to_string());
        }
        Purpose::Prefetch => {
            warn!("failed to load {address} beside the current Place: {reason}");
            failed.note(address.without_fragment());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};

    use bevy::asset::AssetMetaCheck;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::input::ButtonState;
    use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
    use bevy::render::RenderPlugin;
    use bevy::render::settings::WgpuSettings;
    use bevy::time::TimeUpdateStrategy;
    use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
    use bevy::winit::WinitPlugin;
    use bevy_mod_xr::session::XrState;

    use super::*;
    use crate::faces::{Face, FaceMaterial};
    use crate::loading::Loading;
    use crate::player::{Collision, Mode, Movement, Solids};
    use crate::ready::Ready;
    use crate::waiting::until;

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
        .add_plugins((
            PlacesPlugin,
            crate::faces::FacesPlugin,
            crate::loading::LoadingPlugin,
            crate::sky::SkyPlugin,
            ui::UiPlugin,
        ));
        setup(&mut app);
        app.finish();
        app.cleanup();
        app
    }

    /// One of the Places kept for tests, or else of the repo's own.
    pub(crate) fn example(name: &str) -> String {
        let client = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut path = client.join("test-places").join(name);
        if !path.exists() {
            path = client.join("../../places").join(name);
        }
        Address::parse(&path.display().to_string())
            .unwrap()
            .to_string()
    }

    /// A Place folder in a temp dir holding the given files.
    pub(crate) fn temp_place(name: &str, files: &[(&str, &str)]) -> String {
        let dir: PathBuf = std::env::temp_dir().join(format!("placefinder-client-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        dir.display().to_string()
    }

    /// Travels to `target` and runs the app until the load finishes.
    #[track_caller]
    pub(crate) fn travel(app: &mut App, target: &str) {
        app.world_mut().write_message(Travel::to(target));
        run_until_loaded(app);
    }

    #[track_caller]
    pub(crate) fn run_until_loaded(app: &mut App) {
        app.update();
        until(app, |app| {
            app.world().resource::<Status>().loading.is_none()
        });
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

    #[test]
    fn every_place_in_the_repo_loads() {
        let mut app = app();
        let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("../../places")];
        let mut places = 0;
        while let Some(folder) = folders.pop() {
            let files = std::fs::read_dir(&folder).unwrap().map(|f| f.unwrap());
            folders.extend(files.map(|f| f.path()).filter(|path| path.is_dir()));
            if ["place.con", "place.json"]
                .iter()
                .any(|file| folder.join(file).exists())
            {
                travel(&mut app, folder.to_str().unwrap());
                let error = &app.world().resource::<Status>().error;
                assert_eq!(*error, None, "{}", folder.display());
                places += 1;
            }
        }
        assert!(places > 1);
    }

    pub(crate) fn count<C: Component>(app: &mut App) -> usize {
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
    fn where_only_some_sites_are_allowed_others_dont_load() {
        let mut app = app_with(|app| {
            app.init_resource::<Sites>();
        });
        let refused = |app: &mut App, target: &str| {
            travel(app, target);
            let error = &app.world().resource::<Status>().error;
            error.as_deref() == Some(place::Text::mcp_new_site.get())
        };
        assert!(!refused(&mut app, &example("meadow")));
        let web = "place://example.invalid/x";
        assert!(refused(&mut app, web));
        let mut sites = app.world_mut().resource_mut::<Sites>();
        sites.allow(&Address::parse(web).unwrap());
        assert!(!refused(&mut app, web));
        assert!(refused(&mut app, "place://other.invalid/x"));
    }

    #[test]
    fn a_link_travels_to_its_target_from_the_current_place() {
        let mut app = app();
        travel(&mut app, &example("ui-test"));
        app.world_mut().write_message(FollowLink {
            target: "../meadow".into(),
        });
        app.update();
        let here = Address::parse(&example("ui-test")).unwrap();
        let there = here.resolve("../meadow").unwrap().to_string();
        until(&mut app, |app| current(app) == there);
    }

    #[test]
    fn a_missing_or_invalid_ui_fails_like_a_missing_scene() {
        let manifest = "version = \"0.7.0\"\nname = \"A\"\nui = \"page.cml\"";
        let failing = [
            temp_place("missing-ui", &[("place.con", manifest)]),
            temp_place(
                "invalid-ui",
                &[
                    ("place.con", manifest),
                    ("page.cml", "<Box colour=Accent/>"),
                ],
            ),
            temp_place(
                "missing-component",
                &[("place.con", manifest), ("page.cml", "<Box><Card/></Box>")],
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
    fn a_page_uses_the_components_in_its_folder() {
        let manifest = "version = \"0.7.0\"\nname = \"A\"\nui = \"ui/page.cml\"";
        let card = "<Script>class Card: Element { let title: String }</Script>\n\
                    <Box><Title text={title}/></Box>";
        let title =
            "<Script>class Title: Element { let text: String }</Script>\n<Text>{text}</Text>";
        let place = temp_place(
            "components",
            &[
                ("place.con", manifest),
                ("ui/page.cml", "<Card title=\"Hello\"/>"),
                ("ui/Card.cmlx", card),
                ("ui/Title.cmlx", title),
            ],
        );
        let mut app = app();
        travel(&mut app, &place);
        assert_eq!(app.world().resource::<Status>().error, None);
        let tree = &app
            .world_mut()
            .query::<&UiRoot>()
            .single(app.world())
            .unwrap()
            .tree;
        assert_eq!(tree.element(tree.children(tree.root())[0]).text, "Hello");
    }

    #[test]
    fn a_failed_load_keeps_the_current_place() {
        let manifest = "version = \"0.7.0\"\nname = \"A\"\nscene = \"s.gltf\"\nspawn = (center = (0.0, 0.0, 0.0))";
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

    /// Keeps `make_ready` from saying even the current one is.
    #[derive(Resource)]
    pub(crate) struct NoneReady;

    /// Whether every loaded Place counts as ready to draw, or only the current one.
    #[derive(Resource)]
    pub(crate) struct AllReady(pub bool);

    fn make_ready(
        all: Res<AllReady>,
        status: Res<Status>,
        unready: Query<(Entity, Has<Waiting>), (With<Place>, Without<Ready>)>,
        mut commands: Commands,
    ) {
        for (root, waiting) in &unready {
            if all.0 && waiting {
                commands.entity(root).insert(Drawable);
            } else if all.0 || status.current.as_ref().is_some_and(|c| c.root == root) {
                commands.entity(root).insert(Ready);
            }
        }
    }

    /// An app that walks the player among Portals. Nothing draws, so `make_ready` says what's
    /// ready.
    fn walking_app() -> App {
        app_with(add_walking)
    }

    pub(crate) fn add_walking(app: &mut App) {
        app.add_plugins((crate::player::PlayerPlugin, crate::portals::PortalsPlugin))
            .insert_resource(AllReady(true))
            .add_systems(
                Update,
                make_ready
                    .run_if(not(resource_exists::<NoneReady>))
                    .after(Traveling)
                    .before(Prefetching),
            );
    }

    /// Puts the player's feet at `feet`, at rest.
    pub(crate) fn stand(app: &mut App, feet: Vec3) {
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
    pub(crate) fn loaded(app: &mut App, name: &str) -> Option<Entity> {
        let address = Address::parse(&example(name)).unwrap();
        let mut query = app.world_mut().query::<(Entity, &Place)>();
        query
            .iter(app.world())
            .find(|(_, p)| p.address == address)
            .map(|(e, _)| e)
    }

    /// Runs the app until `done`, standing the player at `feet` each frame.
    #[track_caller]
    pub(crate) fn run_until(app: &mut App, feet: Vec3, mut done: impl FnMut(&mut App) -> bool) {
        until(app, |app| {
            let done = done(app);
            if !done {
                stand(app, feet);
            }
            done
        });
    }

    /// Sets how near a Portal without its own distance loads.
    pub(crate) fn load_within(app: &mut App, metres: f32) {
        app.world_mut().resource_mut::<PortalDistances>().load = metres;
    }

    // Home's Portal to the Meadow is at (0, 1, -8), and its spawn over 11 m from it.
    pub(crate) const NEAR_THE_MEADOW: Vec3 = Vec3::new(0.0, 0.0, -3.0);
    pub(crate) const FAR_AWAY: Vec3 = Vec3::new(0.0, 0.0, 30.0);
    const BEFORE_THE_MEADOW_PORTAL: Vec3 = Vec3::new(0.0, 0.0, -7.9);
    const PAST_THE_MEADOW_PORTAL: Vec3 = Vec3::new(0.0, 0.0, -8.1);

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
        load_within(&mut app, 10.0);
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
    fn places_loaded_beside_the_current_one_load_again_after_a_reload_or_when_all_are_dropped() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        load_within(&mut app, 5.0);
        run_until(&mut app, NEAR_THE_MEADOW, |app| {
            loaded(app, "meadow").is_some()
        });
        for reload in [true, false] {
            let before = loaded(&mut app, "meadow").unwrap();
            if reload {
                reload_here(&mut app);
            } else {
                app.world_mut().write_message(DropPlaces::All);
            }
            app.update();
            assert_eq!(loaded(&mut app, "meadow"), None);
            run_until(&mut app, NEAR_THE_MEADOW, |app| {
                loaded(app, "meadow").is_some_and(|now| now != before)
            });
        }
    }

    /// Loads the current Place again as its button does, until it has.
    fn reload_here(app: &mut App) {
        let here = current(app);
        app.world_mut().write_message(Travel::to(here));
        app.update();
        until_reloaded(app);
    }

    fn until_reloaded(app: &mut App) {
        until(app, |app| {
            app.world().resource::<Status>().reloading.is_none()
        });
    }

    pub(crate) type Block = [[f32; 3]; 2];
    const FLOOR: Block = [[-20.0, -1.0, -20.0], [20.0, 0.0, 20.0]];

    /// A scene of solid blocks, each between two corners.
    fn blocks(blocks: &[Block]) -> String {
        use base64::Engine;
        let corners = (0..8u8).flat_map(|i| [i & 1, i >> 1 & 1, i >> 2 & 1]);
        let corners = corners.flat_map(|c| f32::from(c).to_le_bytes());
        // Counter-clockwise from outside.
        let sides = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        let corners: Vec<u8> = (corners)
            .chain((sides.into_iter()).flat_map(|[a, b, c, d]| [a, b, c, a, c, d]))
            .collect();
        let nodes = blocks.iter().map(|[from, to]| {
            let size: Vec<f32> = from.iter().zip(to).map(|(from, to)| to - from).collect();
            format!(r#"{{"mesh": 0, "translation": {from:?}, "scale": {size:?}}}"#)
        });
        format!(
            r#"{{"asset": {{"version": "2.0"}}, "scene": 0, "scenes": [{{"nodes": {:?}}}],
            "nodes": [{}],
            "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0}}, "indices": 1}}]}}],
            "accessors": [{{"bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3",
                "min": [0, 0, 0], "max": [1, 1, 1]}},
                {{"bufferView": 1, "componentType": 5121, "count": 36, "type": "SCALAR"}}],
            "bufferViews": [{{"buffer": 0, "byteLength": 96}},
                {{"buffer": 0, "byteOffset": 96, "byteLength": 36}}],
            "buffers": [{{"byteLength": 132,
                "uri": "data:application/octet-stream;base64,{}"}}]}}"#,
            (0..blocks.len()).collect::<Vec<_>>(),
            nodes.collect::<Vec<_>>().join(", "),
            base64::engine::general_purpose::STANDARD.encode(corners),
        )
    }

    /// The manifest of a Place of blocks, with `more` in it. Its spawn is at (0, 0, 5).
    fn manifest(more: &str) -> String {
        format!(
            "version = \"0.7.0\"\nname = \"A\"\nscene = \"s.gltf\"\n\
             spawn = (center = (0.0, 0.0, 5.0))\n{more}"
        )
    }

    /// A Place of blocks on a floor.
    pub(crate) fn place_of(name: &str, more: &str, others: &[Block]) -> String {
        let scene = blocks(&[&[FLOOR], others].concat());
        temp_place(name, &[("place.con", &manifest(more)), ("s.gltf", &scene)])
    }

    /// An app with the player in the Place, standing at the start of the world, without a watch
    /// over its files.
    fn standing_in(place: &str) -> App {
        let mut app = walking_app();
        travel(&mut app, place);
        assert_eq!(app.world().resource::<Status>().error, None);
        run_until_solid(&mut app);
        stand(&mut app, Vec3::ZERO);
        app
    }

    fn save(place: &str, file: &str, text: &str) {
        std::fs::write(Path::new(place).join(file), text).unwrap();
    }

    fn root(app: &App) -> Entity {
        (app.world().resource::<Status>().current.as_ref())
            .unwrap()
            .root
    }

    #[test]
    fn a_reload_leaves_the_player_as_they_are_with_the_old_version_until_the_new_one_is_ready() {
        let place = place_of("reload-stays", "", &[]);
        let mut app = standing_in(&place);
        put(&mut app, Vec3::new(1.0, 2.0, -3.0), Mode::Flying);
        let mut players = app.world_mut().query::<(&mut Transform, &mut Player)>();
        let (mut transform, mut player_now) = players.single_mut(app.world_mut()).unwrap();
        player_now.face(&mut transform, 1.0);
        let old = root(&app);
        app.insert_resource(NoneReady);
        app.world_mut().write_message(Travel::to(place.clone()));
        until(&mut app, |app| {
            assert_eq!(root(app), old);
            assert!(!app.world().resource::<Loading>().0);
            let mut newer = (app.world_mut()).query_filtered::<(), (With<Waiting>, With<Solids>)>();
            newer.iter(app.world()).count() == 1
        });
        app.update();
        assert_eq!(root(&app), old);
        app.world_mut().remove_resource::<NoneReady>();
        until(&mut app, |app| {
            assert!(!app.world().resource::<Loading>().0);
            root(app) != old
        });
        assert_eq!(
            (count::<Place>(&mut app), count::<Waiting>(&mut app)),
            (1, 0)
        );
        app.update();
        assert!(!app.world().resource::<Loading>().0);
        let stays = (Mode::Flying, Vec3::new(1.0, 2.0, -3.0));
        assert_eq!(player(&mut app), stays);
        let (_, player) = players.single(app.world()).unwrap();
        assert_eq!(player.yaw(), 1.0);
    }

    #[test]
    fn stopping_or_going_elsewhere_leaves_no_newer_version() {
        let place = place_of("reload-leaves", "", &[]);
        let other = place_of("reload-left-for", "", &[]);
        for waits in [false, true] {
            for elsewhere in [false, true] {
                let mut app = standing_in(&place);
                let old = root(&app);
                app.insert_resource(NoneReady);
                app.world_mut().write_message(Travel::to(place.clone()));
                app.update();
                if waits {
                    until(&mut app, |app| count::<Waiting>(app) == 1);
                }
                if elsewhere {
                    travel(&mut app, &other);
                    app.update();
                    assert!(app.world().get_entity(old).is_err(), "it's out of date");
                } else {
                    app.world_mut().write_message(Stop);
                    app.update();
                    assert_eq!(root(&app), old);
                }
                for _ in 0..20 {
                    std::thread::sleep(Duration::from_millis(5));
                    app.update();
                }
                assert_eq!(app.world().resource::<Status>().reloading, None);
                assert_eq!(count::<Place>(&mut app), 1);
                assert_eq!(count::<Fetching>(&mut app) + count::<Pending>(&mut app), 0);
            }
        }
    }

    #[test]
    fn moving_within_a_place_goes_on_in_the_old_version_while_it_reloads() {
        let portal = "portals = [(name = \"p\", target = \"#p\", center = (9.0, 1.0, 0.0), size = (1.0, 2.0))]";
        let place = place_of("reload-within", portal, &[]);
        let mut app = standing_in(&place);
        let old = root(&app);
        app.insert_resource(NoneReady);
        app.world_mut().write_message(Travel::to(place.clone()));
        until(&mut app, |app| count::<Waiting>(app) == 1);
        let there = format!("{place}#p");
        app.world_mut().write_message(Travel {
            from_portal: true,
            ..Travel::to("#p")
        });
        app.update();
        assert_eq!((root(&app), current(&app)), (old, there.clone()));
        app.world_mut().remove_resource::<NoneReady>();
        until_reloaded(&mut app);
        assert_ne!(root(&app), old);
        assert_eq!(current(&app), there);
    }

    #[test]
    fn a_reload_that_leaves_no_room_moves_the_player_aside_or_else_to_the_spawn() {
        let bench = [[-5.0, 0.0, -5.0], [-0.2, 3.0, 5.0]];
        let hill = [[-19.0, 0.0, -19.0], [19.0, 30.0, 4.0]];
        let start = Vec3::new(0.0, 0.01, 0.0);
        for (name, block, mode, far) in [
            ("bench", bench, Mode::Walking, 0.01..0.3),
            ("hill", hill, Mode::Walking, 4.9..5.1),
            ("noclip", hill, Mode::Noclip, 0.0..0.001),
        ] {
            let place = place_of(&format!("reload-{name}"), "", &[]);
            let mut app = standing_in(&place);
            put(&mut app, start, mode);
            save(&place, "s.gltf", &blocks(&[FLOOR, block]));
            reload_here(&mut app);
            let moved = player(&mut app).1.xz().distance(start.xz());
            assert!(far.contains(&moved), "{name}: {moved}");
        }
    }

    #[test]
    fn a_reload_into_a_lock_ends_flying() {
        let place = place_of("reload-lock", "", &[]);
        let mut app = standing_in(&place);
        put(&mut app, Vec3::Y, Mode::Flying);
        save(
            &place,
            "place.con",
            &manifest("movement = (lock = Locked, speed = 2.0)"),
        );
        reload_here(&mut app);
        assert_eq!(player(&mut app).0, Mode::Walking);
        assert_eq!(app.world().resource::<Movement>().0.speed, 2.0);
    }

    #[test]
    fn saving_a_file_of_a_place_in_a_folder_loads_it_again() {
        let place = place_of("watch", "", &[]);
        let mut app = standing_in(&place);
        for (file, text) in [
            (
                "s.gltf",
                blocks(&[FLOOR, [[3.0, 0.0, 3.0], [4.0, 1.0, 4.0]]]),
            ),
            ("place.con", manifest("sky = None")),
        ] {
            let old = root(&app);
            save(&place, file, &text);
            until(&mut app, |app| root(app) != old);
        }
        let status = app.world().resource::<Status>();
        assert_eq!(
            status.current.as_ref().unwrap().manifest.sky,
            place::Sky::None
        );

        save(&place, "place.con", "version = ");
        until(&mut app, |app| {
            app.world().resource::<Status>().error.is_some()
        });
        let old = root(&app);
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(5));
            app.update();
            let status = app.world().resource::<Status>();
            assert!(status.error.is_some() && status.reloading.is_none());
        }
        assert_eq!(root(&app), old);
        save(&place, "place.con", &manifest(""));
        until(&mut app, |app| root(app) != old);
        assert_eq!(app.world().resource::<Status>().error, None);
    }

    #[test]
    fn a_stopped_reload_doesnt_start_again_until_the_next_change() {
        let place = place_of("watch-stopped", "", &[]);
        let mut app = standing_in(&place);
        let old = root(&app);
        for (more, asked) in [("sky = None", false), ("cross_early = true", true)] {
            save(&place, "place.con", &manifest(more));
            if asked {
                app.world_mut().write_message(Travel::to(place.clone()));
            }
            until(&mut app, |app| {
                app.world().resource::<Status>().reloading.is_some()
            });
            app.world_mut().write_message(Stop);
            app.update();
            for _ in 0..200 {
                std::thread::sleep(Duration::from_millis(5));
                app.update();
                let status = app.world().resource::<Status>();
                assert_eq!((&status.reloading, &status.error), (&None, &None));
            }
        }
        assert_eq!(root(&app), old);
    }

    #[test]
    fn saving_a_pages_component_loads_it_again_without_arriving() {
        let text = |text| format!("<Text>{text}</Text>");
        let place = temp_place(
            "watch-page",
            &[
                (
                    "place.con",
                    "version = \"0.7.0\"\nname = \"A\"\nui = \"page.cml\"",
                ),
                ("page.cml", "<Box><Card/></Box>"),
                (
                    "Card.cmlx",
                    &format!("<Script>class Card: Element {{}}</Script>\n{}", text("a")),
                ),
            ],
        );
        let mut app = walking_app();
        travel(&mut app, &place);
        assert_eq!(app.world().resource::<Status>().error, None);
        app.update();
        app.update();
        let old = root(&app);
        let card = format!("<Script>class Card: Element {{}}</Script>\n{}", text("b"));
        save(&place, "Card.cmlx", &card);
        until(&mut app, |app| root(app) != old);
        assert!(app.world().resource::<Messages<Arrived>>().is_empty());
        app.update();
        assert_eq!(count::<UiRoot>(&mut app), 1);
    }

    #[test]
    fn saving_a_file_of_a_place_beside_the_current_one_loads_only_that_one_again() {
        let there = place_of("watch-beside", "", &[]);
        let portal = format!(
            "portals = [(target = {there:?}, center = (0.0, 1.0, -3.0), size = (1.0, 2.0))]"
        );
        let place = place_of("watch-from", &portal, &[]);
        let mut app = standing_in(&place);
        let beside = |app: &mut App| {
            let mut places = app.world_mut().query::<(Entity, &Place)>();
            (places.iter(app.world()))
                .find(|(_, p)| p.address.to_string() == there)
                .map(|(root, _)| root)
        };
        until(&mut app, |app| beside(app).is_some());
        let (here, old) = (root(&app), beside(&mut app));
        save(&there, "place.con", &manifest("sky = None"));
        until(&mut app, |app| {
            beside(app).is_some_and(|new| Some(new) != old)
        });
        assert_eq!(root(&app), here);
    }

    #[test]
    fn a_save_leaves_going_elsewhere_alone() {
        let place = place_of("watch-leaving", "", &[]);
        let mut app = standing_in(&place);
        save(&place, "place.con", &manifest("sky = None"));
        let mut status = app.world_mut().resource_mut::<Status>();
        status.loading = Some("somewhere".into());
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(5));
            app.update();
            assert_eq!(app.world().resource::<Status>().reloading, None);
        }
        app.world_mut().resource_mut::<Status>().loading = None;
        until(&mut app, |app| {
            app.world().resource::<Status>().reloading.is_some()
        });
    }

    #[test]
    fn a_site_first_led_to_by_a_save_isnt_loaded_until_the_player_reloads() {
        let to = |site: &str| {
            manifest(&format!(
                "portals = [(target = \"place://{site}/x\", center = (0.0, 1.0, -3.0), size = (1.0, 2.0))]"
            ))
        };
        let place = place_of("watch-sites", "", &[]);
        save(&place, "place.con", &to("old.invalid"));
        let mut app = standing_in(&place);
        let held = |app: &App, site: &str| {
            let address = Address::parse(&format!("place://{site}/y")).unwrap();
            app.world().resource::<Held>().holds(&address)
        };
        assert!(!held(&app, "new.invalid"));
        for _ in 0..2 {
            let old = root(&app);
            save(&place, "place.con", &(to("new.invalid") + "\n"));
            until(&mut app, |app| root(app) != old);
            assert!(held(&app, "new.invalid") && !held(&app, "old.invalid"));
            let old = root(&app);
            save(&place, "place.con", &to("new.invalid"));
            until(&mut app, |app| root(app) != old);
        }
        run_until(&mut app, Vec3::ZERO, |app| {
            app.world().resource::<Status>().reloading.is_none()
        });
        let fetched = app
            .world_mut()
            .query::<&Fetching>()
            .iter(app.world())
            .count();
        assert_eq!(fetched, 0);
        assert!(
            !app.world()
                .resource::<Failed>()
                .contains(&Address::parse("place://new.invalid/x").unwrap())
        );
        reload_here(&mut app);
        assert!(!held(&app, "new.invalid"));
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

    /// What each Portal shows, in order along z.
    fn shown(app: &mut App) -> Vec<Face> {
        let mut query = app
            .world_mut()
            .query::<(&MeshMaterial3d<FaceMaterial>, &GlobalTransform)>();
        let mut panels: Vec<_> = query.iter(app.world()).collect();
        panels.sort_by(|a, b| a.1.translation().z.total_cmp(&b.1.translation().z));
        let faces = app.world().resource::<Assets<FaceMaterial>>();
        let face = |m: &MeshMaterial3d<FaceMaterial>| faces.get(&m.0).unwrap().face;
        panels.iter().map(|(m, _)| face(m)).collect()
    }

    #[test]
    fn a_closed_portal_shows_whether_its_destination_is_loading_failed_or_ui_only() {
        let ui = "version = \"0.7.0\"\nname = \"A\"\nui = \"page.cml\"";
        let ui = temp_place(
            "look-ui",
            &[("place.con", ui), ("page.cml", "<Text>A</Text>")],
        );
        let missing = temp_place("look-missing", &[]);
        let portal = |target: &str, z: f32| {
            format!("(target = {target:?}, center = (0.0, 1.0, {z:?}), size = (1.0, 2.0))")
        };
        let from = format!(
            "version = \"0.7.0\"\nname = \"A\"\nscene = \"scene.glb\"\nspawn = (center = (0.0, 0.0, 0.0))\nportals = [{}, {}]",
            portal(&ui, -3.0),
            portal(&missing, 3.0)
        );
        let from = temp_place("look-from", &[("place.con", &from)]);
        let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-places/meadow/scene.glb");
        std::fs::copy(scene, Path::new(&from).join("scene.glb")).unwrap();

        let mut app = walking_app();
        travel(&mut app, &from);
        run_until(&mut app, Vec3::ZERO, |app| {
            shown(app) == [Face::Open, Face::Failed]
        });
        // A failed one gets another chance once the player has been away.
        run_until(&mut app, FAR_AWAY, |app| {
            shown(app) == [Face::Open, Face::Far]
        });
        stand(&mut app, Vec3::ZERO);
        app.update();
        assert_eq!(shown(&mut app), [Face::Open, Face::Loading]);
    }

    #[test]
    fn a_portal_that_isnt_seamless_shows_an_error_once_walking_in_fails() {
        let missing = temp_place("look-dead-end", &[]);
        let portal = format!(
            "(target = {missing:?}, center = (0.0, 1.0, -3.0), size = (1.0, 2.0), seamless = false)"
        );
        let from = format!(
            "version = \"0.7.0\"\nname = \"A\"\nscene = \"scene.glb\"\nspawn = (center = (0.0, 0.0, 0.0))\nportals = [{portal}]"
        );
        let from = temp_place("look-not-seamless", &[("place.con", &from)]);
        let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-places/meadow/scene.glb");
        std::fs::copy(scene, Path::new(&from).join("scene.glb")).unwrap();
        let mut app = walking_app();
        travel(&mut app, &from);
        until(&mut app, |app| shown(app) == [Face::Open]);
        app.world_mut().write_message(Travel {
            from_portal: true,
            ..Travel::to(missing)
        });
        until(&mut app, |app| shown(app) == [Face::Failed]);
        reload_here(&mut app);
        until(&mut app, |app| shown(app) == [Face::Open]);
    }

    #[test]
    fn the_place_just_left_stays_loaded() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        let home = loaded(&mut app, "");
        // Home's Portal to Far is at 8, more than the unload distance from Far's own.
        let [before, past] = [7.9, 8.1].map(|x| Vec3::new(x, 0.0, 8.0));
        run_until(&mut app, before, |app| loaded(app, "far").is_some());
        for feet in [before, past] {
            stand(&mut app, feet);
            app.update();
        }
        assert!(current(&app).ends_with("far#home"));
        app.update();
        assert_eq!(loaded(&mut app, ""), home);
    }

    #[test]
    fn the_slightest_step_back_through_a_portal_crosses_again() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        // Home's Portal to Far is at 8 and faces -X.
        let [before, at] = [7.9, 8.0].map(|x| Vec3::new(x, 0.0, 8.0));
        run_until(&mut app, before, |app| loaded(app, "far").is_some());
        for feet in [before, at] {
            stand(&mut app, feet);
            app.update();
        }
        assert!(current(&app).ends_with("far#home"));
        // Far's own is at 19.78 and faces -Z.
        let arrived = player(&mut app).1;
        assert!(arrived.z < 19.78, "{arrived}");
        stand(&mut app, arrived.with_z(19.781));
        app.update();
        assert!(!current(&app).contains("far#home"), "{}", current(&app));
    }

    #[test]
    fn a_leaning_head_brings_the_body_through_a_portal() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        let mut eyes =
            (app.world_mut()).query_filtered::<&mut Transform, With<crate::player::Eye>>();
        // Home's Portal to Far is at 8 and faces -X.
        eyes.single_mut(app.world_mut()).unwrap().translation.x = 0.2;
        let [before, past] = [7.7, 7.9].map(|x| Vec3::new(x, 0.0, 8.0));
        run_until(&mut app, before, |app| loaded(app, "far").is_some());
        for feet in [before, past] {
            stand(&mut app, feet);
            app.update();
        }
        assert!(current(&app).ends_with("far#home"));
        let place = app
            .world()
            .resource::<Status>()
            .current
            .as_ref()
            .unwrap()
            .root;
        let feet = player(&mut app).1;
        let mut portals = app
            .world_mut()
            .query::<(&crate::portals::Portal, &Transform, &ChildOf)>();
        let (_, at, _) = portals
            .iter(app.world())
            .find(|(portal, _, parent)| {
                parent.parent() == place && portal.name.as_deref() == Some("home")
            })
            .unwrap();
        assert_eq!(crate::portals::side(at, feet), 1.0, "{feet} at {at:?}");
    }

    /// Home, loading the Meadow through a Portal that isn't ready to open.
    fn at_a_shut_portal() -> App {
        let mut app = walking_app();
        app.insert_resource(AllReady(false));
        travel(&mut app, &example(""));
        run_until(&mut app, NEAR_THE_MEADOW, |app| {
            loaded(app, "meadow").is_some()
        });
        app
    }

    #[test]
    fn a_portal_stays_shut_until_its_destination_is_ready() {
        let mut app = at_a_shut_portal();
        walk_through_to_the_meadow(&mut app);
        assert_eq!(current(&app), example(""));
        app.insert_resource(AllReady(true));
        app.update();
        walk_through_to_the_meadow(&mut app);
        assert_eq!(current(&app), format!("{}#home", example("meadow")));
    }

    #[test]
    fn a_portal_whose_destination_is_waiting_its_turn_stays_shut() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        run_until(&mut app, FAR_AWAY, |app| loaded(app, "meadow").is_none());
        walk_through_to_the_meadow(&mut app);
        assert_eq!(app.world().resource::<Status>().loading, None);
        assert_eq!(current(&app), example(""));
    }

    /// A Place whose one Portal, 3 m ahead of its spawn, leads to the Meadow and has `portal`
    /// besides, with `place` among the Place's own fields.
    pub(crate) fn to_the_meadow(name: &str, place: &str, portal: &str) -> String {
        let meadow = example("meadow");
        let manifest = format!(
            "version = \"0.7.0\"\nname = \"A\"\nscene = \"scene.glb\"\n{place}\nspawn = (center = (0.0, 0.0, 0.0))\nportals = [(target = {meadow:?}, center = (0.0, 1.0, -3.0), size = (1.5, 2.0){portal})]"
        );
        let folder = temp_place(name, &[("place.con", &manifest)]);
        let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("test-places/meadow/scene.glb");
        std::fs::copy(scene, Path::new(&folder).join("scene.glb")).unwrap();
        folder
    }

    /// Such a Place with `rules` for how players move.
    pub(crate) fn ruled(name: &str, rules: &str) -> String {
        to_the_meadow(name, &format!("movement = ({rules})"), "")
    }

    /// Holds `key` down with the mouse captured.
    pub(crate) fn hold_key(app: &mut App, key: KeyCode) {
        let mut cursor = app.world_mut().query::<&mut CursorOptions>();
        cursor.single_mut(app.world_mut()).unwrap().grab_mode = CursorGrabMode::Locked;
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
    }

    /// Presses `key` and lets go within a frame, with the mouse captured.
    pub(crate) fn tap(app: &mut App, key: KeyCode) {
        let mut cursor = app.world_mut().query::<&mut CursorOptions>();
        cursor.single_mut(app.world_mut()).unwrap().grab_mode = CursorGrabMode::Locked;
        press_and_release(app, key, Key::Unidentified(NativeKey::Unidentified));
    }

    pub(crate) fn press_and_release(app: &mut App, key: KeyCode, name: Key) {
        let mut window = app
            .world_mut()
            .query_filtered::<Entity, With<PrimaryWindow>>();
        let window = window.single(app.world()).unwrap();
        for state in [ButtonState::Pressed, ButtonState::Released] {
            app.world_mut().write_message(KeyboardInput {
                key_code: key,
                logical_key: name.clone(),
                state,
                text: None,
                repeat: false,
                window,
            });
        }
        app.update();
    }

    /// Runs the app until the current Place's collision world is built.
    #[track_caller]
    pub(crate) fn run_until_solid(app: &mut App) {
        until(app, |app| {
            matches!(app.world().resource::<Collision>(), Collision::Built(_))
        });
    }

    /// Runs `ticks` ticks of the player's movement, one a frame, once there's ground to walk on.
    /// Returns where their feet were after each.
    pub(crate) fn ticks(app: &mut App, ticks: usize) -> Vec<Vec3> {
        run_until_solid(app);
        let tick = Time::<Fixed>::default().timestep();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(tick));
        let mut player = app.world_mut().query::<&Player>();
        let mut feet = |app: &mut App| {
            app.update();
            player.single(app.world()).unwrap().feet()
        };
        (0..ticks).map(|_| feet(app)).collect()
    }

    /// Travels to `place` and returns how far the player walks there in a second.
    fn walks(app: &mut App, place: &str) -> f32 {
        travel(app, place);
        ticks(app, 10);
        hold_key(app, KeyCode::KeyA);
        let walked = ticks(app, 65);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::KeyA);
        walked[0].distance(walked[64])
    }

    #[test]
    fn players_move_by_the_rules_of_the_place_theyre_in() {
        let museum = ruled("museum", "speed = 1.5, jump_height = 0.0, lock = Locked");
        let mut app = walking_app();
        let near = |a: f32, b: f32| (a - b).abs() < 0.05;
        assert!(near(walks(&mut app, &museum), 1.5));
        tap(&mut app, KeyCode::Space);
        let feet = ticks(&mut app, 30);
        assert!(feet.iter().all(|f| near(f.y, feet[0].y)), "{feet:?}");
        assert!(near(walks(&mut app, &example("meadow")), 4.0));
        travel(&mut app, &museum);
        travel(&mut app, &example("ui-test"));
        assert_eq!(app.world().resource::<Movement>().0.speed, 4.0);
    }

    pub(crate) fn player(app: &mut App) -> (Mode, Vec3) {
        let mut player = app.world_mut().query::<&Player>();
        let player = player.single(app.world()).unwrap();
        (player.mode(), player.feet())
    }

    /// Puts the player's feet at `feet` in `mode`.
    pub(crate) fn put(app: &mut App, feet: Vec3, mode: Mode) {
        let mut players = app.world_mut().query::<(&mut Transform, &mut Player)>();
        players.single_mut(app.world_mut()).unwrap().1.fly(false);
        match mode {
            Mode::Walking => {}
            Mode::Flying => tap(app, KeyCode::KeyF),
            Mode::Noclip => tap(app, KeyCode::KeyV),
        }
        let (mut transform, mut player) = players.single_mut(app.world_mut()).unwrap();
        assert_eq!(player.mode(), mode);
        player.put(&mut transform, feet);
    }

    #[test]
    fn a_player_flies_where_they_look_and_falls_when_they_stop() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        ticks(&mut app, 10);
        put(&mut app, Vec3::new(0.0, 0.1, 4.0), Mode::Flying);
        let mut eyes = app
            .world_mut()
            .query_filtered::<&mut Transform, (With<Camera3d>, Without<Player>)>();
        let mut eye = *eyes.iter(app.world()).next().unwrap();
        let mut players = app.world_mut().query::<(&mut Transform, &mut Player)>();
        let (mut transform, mut looking) = players.single_mut(app.world_mut()).unwrap();
        // 45 degrees up.
        let at = looking.feet() + Vec3::new(0.0, 1.6 + 10.0, -10.0);
        looking.look_at(&mut transform, &mut eye, at);
        hold_key(&mut app, KeyCode::KeyW);
        let feet = ticks(&mut app, 65);
        let flown = feet[64] - feet[0];
        let near = |a: f32, b: f32| (a - b).abs() < 0.1;
        assert!(
            near(flown.length(), 8.0) && near(flown.y, -flown.z),
            "{flown}"
        );
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::KeyW);
        let still = ticks(&mut app, 30);
        assert_eq!(still[0], still[29]);
        tap(&mut app, KeyCode::Space);
        tap(&mut app, KeyCode::KeyF);
        let feet = ticks(&mut app, 128);
        assert!(feet.iter().all(|f| f.y <= still[29].y), "{feet:?}");
        assert!(near(feet[127].y, 0.0), "{feet:?}");
    }

    #[test]
    fn noclip_goes_back_to_what_it_was_turned_on_from() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        ticks(&mut app, 1);
        for before in [Mode::Walking, Mode::Flying] {
            put(&mut app, Vec3::new(0.0, 0.1, 4.0), before);
            tap(&mut app, KeyCode::KeyV);
            assert_eq!(player(&mut app).0, Mode::Noclip);
            tap(&mut app, KeyCode::KeyV);
            assert_eq!(player(&mut app).0, before);
        }
    }

    #[test]
    fn walls_stop_a_flying_player_unless_in_noclip() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        ticks(&mut app, 1);
        // Home's crate is a metre wide, centred at (-3, 0.5, -3).
        let beside = Vec3::new(-2.0, 0.1, -3.0);
        hold_key(&mut app, KeyCode::KeyA);
        put(&mut app, beside, Mode::Flying);
        assert!(ticks(&mut app, 16)[15].x > -2.3);
        put(&mut app, beside, Mode::Noclip);
        assert!(ticks(&mut app, 16)[15].x < -3.5);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::KeyA);
        put(&mut app, Vec3::new(-2.4, 0.1, -3.0), Mode::Flying);
        (0..2).for_each(|_| tap(&mut app, KeyCode::KeyV));
        assert_eq!(player(&mut app).0, Mode::Flying);
        assert_eq!(ticks(&mut app, 2)[1].x, -2.4);
        tap(&mut app, KeyCode::KeyF);
        assert!(ticks(&mut app, 2)[1].x > -2.25);
        put(&mut app, Vec3::new(0.0, -99.0, 4.0), Mode::Noclip);
        assert!(ticks(&mut app, 30)[29].y < -98.0);
        tap(&mut app, KeyCode::KeyF);
        let feet = ticks(&mut app, 64)[63];
        let status = app.world().resource::<Status>();
        let spawn = status.current.as_ref().unwrap().manifest.spawn.as_ref();
        let spawn = Vec3::from_array(spawn.unwrap().center.unwrap().map(|v| v as f32));
        assert!(feet.distance(spawn) < 0.05, "{feet}");
    }

    #[test]
    fn flying_goes_up_and_down_by_key() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        ticks(&mut app, 1);
        tap(&mut app, KeyCode::KeyF);
        for (key, way) in [(KeyCode::Space, 1.0), (KeyCode::KeyC, -1.0)] {
            hold_key(&mut app, key);
            let feet = ticks(&mut app, 20);
            assert!((feet[19].y - feet[0].y) * way > 0.1, "{key:?}");
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(key);
        }
    }

    #[test]
    fn nobody_flies_in_a_locked_place() {
        let mut app = walking_app();
        travel(&mut app, &ruled("no-flying", "lock = Locked"));
        ticks(&mut app, 1);
        for key in [KeyCode::KeyF, KeyCode::KeyV] {
            tap(&mut app, key);
            assert_eq!(player(&mut app).0, Mode::Walking);
        }
    }

    #[test]
    fn flying_goes_on_through_a_portal_only_where_a_control_can_stop_it() {
        let through = |name: &str, place: &str, end, mode, height: f32, headset| {
            let there = to_the_meadow(name, place, ", name = \"gate\"") + end;
            let mut app = walking_app();
            travel(&mut app, &example(""));
            ticks(&mut app, 1);
            put(&mut app, Vec3::new(0.0, height, 0.0), mode);
            if headset {
                app.insert_resource(XrState::Running);
            }
            app.world_mut().write_message(Travel {
                target: there.clone(),
                from_portal: false,
                crossing: Some(Crossing {
                    half_size: Vec2::new(0.75, 1.0),
                    offset: Vec3::Y * height,
                    yaw: 0.0,
                    velocity: Vec3::Y * 8.0,
                    ..default()
                }),
                entry: None,
                agent: false,
            });
            app.update();
            run_until_loaded(&mut app);
            let (mode, _) = player(&mut app);
            (mode, ticks(&mut app, 1)[0].y)
        };
        let captured = "capture_mouse = true";
        let open = through("fly-open", captured, "", Mode::Noclip, 0.9, false);
        assert_eq!(open, (Mode::Noclip, 1.9));
        let in_headset = through("fly-headset", "", "", Mode::Noclip, 0.9, true);
        assert_eq!(in_headset, open);
        let locked = "capture_mouse = true\nmovement = (lock = Locked)";
        // Under the floor, only a named Portal could let someone in.
        for (name, place, end) in [
            ("fly-locked", locked, ""),
            ("fly-to-a-name", locked, "#gate"),
            ("fly-uncaptured", "", "#gate"),
        ] {
            for height in [0.9, -2.5] {
                let (mode, y) = through(name, place, end, Mode::Noclip, height, false);
                assert_eq!(mode, Mode::Walking);
                assert!(y.abs() < 0.05, "{name}: {y}");
            }
        }
        // Someone who stopped flying just before the Portal falls from no higher than a jump.
        let (_, y) = through("fall-locked", locked, "#gate", Mode::Walking, 0.9, false);
        assert!((y - 1.0).abs() < 0.05, "{y}");
    }

    #[test]
    fn the_body_follows_the_head_while_flying_and_through_walls_in_noclip() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        ticks(&mut app, 1);
        for (mode, by) in [(Mode::Flying, 0.5), (Mode::Noclip, 50.0)] {
            put(&mut app, Vec3::Y, mode);
            let moved = app.world_mut().run_system_once(
                move |mut player: Single<&mut Player>,
                      collision: Res<Collision>,
                      movement: Res<Movement>| {
                    let Collision::Built(world) = &*collision else {
                        panic!("Home has a collision world");
                    };
                    player.follow(world, &movement.0, Vec3::X * by)
                },
            );
            assert!((moved.unwrap().x - by).abs() < 0.05, "{mode:?}");
        }
    }

    #[test]
    fn opening_an_address_ends_flying() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        ticks(&mut app, 1);
        put(&mut app, Vec3::Y, Mode::Flying);
        travel(&mut app, &example("meadow"));
        assert_eq!(player(&mut app).0, Mode::Walking);
    }

    #[test]
    fn flying_through_an_open_portal_crosses_at_any_frame_rate() {
        for (name, frame) in [("fly-fast", 16), ("fly-slow", 200)] {
            let mut app = slow_app(name);
            app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                frame,
            )));
            put(&mut app, Vec3::Y * 0.5, Mode::Flying);
            hold_key(&mut app, KeyCode::KeyW);
            for _ in 0..600 / frame {
                app.update();
            }
            assert_eq!(current(&app), example("meadow"));
            assert_eq!(player(&mut app).0, Mode::Flying);
        }
    }

    #[test]
    fn falling_returns_to_the_front_of_the_portal_a_place_spawns_at() {
        let place = to_the_meadow("spawn-gate", "", ", name = \"gate\"");
        let file = Path::new(&place).join("place.con");
        let position = "spawn = (center = (0.0, 0.0, 0.0))";
        let manifest = std::fs::read_to_string(&file).unwrap();
        assert!(manifest.contains(position));
        std::fs::write(
            &file,
            manifest.replace(position, "spawn = (portal = \"gate\")"),
        )
        .unwrap();
        let mut app = walking_app();
        travel(&mut app, &place);
        // The gate is at (0, 1, -3) and faces +Z.
        let gate = Vec3::new(0.0, 0.0, -2.7);
        let arrived = ticks(&mut app, 10)[9];
        assert!(arrived.distance(gate) < 0.05, "{arrived}");
        put(&mut app, Vec3::new(40.0, -99.0, -40.0), Mode::Walking);
        let fallen = ticks(&mut app, 64)[63];
        assert!(fallen.distance(gate) < 0.05, "{fallen}");
        assert_eq!(current(&app), place);
    }

    #[test]
    fn a_jump_through_a_portal_rises_no_higher_than_one_begun_there() {
        let museum = ruled("museum-jump", "jump_height = 0.0");
        let mut app = walking_app();
        travel(&mut app, &example(""));
        app.world_mut().write_message(Travel {
            target: museum.clone(),
            from_portal: false,
            crossing: Some(Crossing {
                half_size: Vec2::new(0.75, 1.0),
                offset: Vec3::ZERO,
                yaw: 0.0,
                velocity: Vec3::Y * 6.0,
                ..default()
            }),
            entry: None,
            agent: false,
        });
        run_until_loaded(&mut app);
        let feet = ticks(&mut app, 30);
        assert!(feet.iter().all(|f| f.y <= 1.0), "{feet:?}");
        assert!(feet[29].y < 0.1, "{feet:?}");
    }

    /// An app at 4 frames a second whose player is at the spawn, 3 m from an open Portal to the
    /// Meadow that has no distance limit.
    fn slow_app(name: &str) -> App {
        let mut app = walking_app();
        travel(
            &mut app,
            &to_the_meadow(name, "", ", load_distance = Unlimited"),
        );
        run_until(&mut app, Vec3::ZERO, |app| {
            loaded(app, "meadow").is_some() && count::<Solids>(app) == 2
        });
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            250,
        )));
        app
    }

    #[test]
    fn walking_through_a_portal_crosses_at_a_low_frame_rate() {
        let mut app = slow_app("slow-walk");
        hold_key(&mut app, KeyCode::KeyW);
        for _ in 0..8 {
            app.update();
        }
        assert_eq!(current(&app), example("meadow"));
    }

    #[test]
    fn walking_through_a_portal_never_pauses() {
        let mut app = slow_app("steady-walk");
        // Faster than the ticks, so the player is drawn between them.
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(7)));
        hold_key(&mut app, KeyCode::KeyW);
        let mut drawn = app.world_mut().query_filtered::<&Transform, With<Player>>();
        let mut last = None;
        let mut crossed = 0;
        for frame in 0..200 {
            app.update();
            let at = drawn.single(app.world()).unwrap().translation;
            let place = current(&app);
            if let Some((was, from)) = last.replace((at, place.clone()))
                && frame > 20
            {
                let gone: Vec3 = at - was;
                if from == place {
                    assert!(
                        (gone.with_y(0.0).length() - 0.028).abs() < 0.003,
                        "{frame}: {gone}"
                    );
                } else {
                    crossed = frame;
                }
            }
        }
        assert!((1..190).contains(&crossed));
    }

    #[test]
    fn respawning_on_the_other_side_of_a_portal_doesnt_cross_at_a_low_frame_rate() {
        let mut app = slow_app("slow-respawn");
        let start = current(&app);
        let mut query = app.world_mut().query::<(&mut Transform, &mut Player)>();
        let (mut transform, mut player) = query.single_mut(app.world_mut()).unwrap();
        let pose = crate::portals::Pose {
            // So far back that the frame drawn partway to the spawn is still behind the Portal.
            feet: Vec3::new(0.0, -90.0, -300.0),
            yaw: 0.0,
            velocity: Vec3::ZERO,
        };
        player.arrive(&mut transform, &pose, Vec3::ZERO);
        for _ in 0..8 {
            app.update();
        }
        let (_, player) = query.single(app.world()).unwrap();
        assert!(player.feet().length() < 0.1);
        assert_eq!(current(&app), start);
    }

    /// Whether walking through the Portal of `from` crosses before the Meadow is ready.
    fn crosses_early(from: &str) -> bool {
        let mut app = walking_app();
        app.insert_resource(AllReady(false));
        travel(&mut app, from);
        for z in [-2.9, -3.1] {
            stand(&mut app, Vec3::new(0.0, 0.0, z));
            app.update();
        }
        let status = app.world().resource::<Status>();
        status.loading.is_some() || current(&app).ends_with("meadow")
    }

    #[test]
    fn cross_early_lets_players_through_and_a_portals_own_wins_over_its_places() {
        let place = |name, place, portal| crosses_early(&to_the_meadow(name, place, portal));
        assert!(!place("early-neither", "", ""));
        assert!(place("early-portal", "", ", cross_early = true"));
        assert!(place("early-place", "cross_early = true", ""));
        assert!(!place(
            "early-not-this",
            "cross_early = true",
            ", cross_early = false"
        ));
    }

    #[test]
    fn a_portal_that_isnt_seamless_doesnt_load_ahead_but_crosses() {
        let from = to_the_meadow("not-seamless-portal", "", ", seamless = false");
        let mut app = walking_app();
        travel(&mut app, &from);
        for _ in 0..20 {
            stand(&mut app, Vec3::ZERO);
            std::thread::sleep(Duration::from_millis(5));
            app.update();
        }
        assert_eq!(loaded(&mut app, "meadow"), None);
        assert_eq!(
            app.world_mut()
                .query::<&Fetching>()
                .iter(app.world())
                .count(),
            0
        );
        assert!(crosses_early(&from));
    }

    /// Whether the Meadow loads with the player at `z`, its Portal at -3 m having `portal`.
    fn loads_ahead(name: &str, portal: &str, z: f32) -> bool {
        let mut app = walking_app();
        travel(&mut app, &to_the_meadow(name, "", portal));
        // From far away first, as a Place that already loaded near the spawn is kept for longer.
        for at in [FAR_AWAY, Vec3::new(0.0, 0.0, z)] {
            for _ in 0..3 {
                stand(&mut app, at);
                app.update();
            }
        }
        let mut fetching = app.world_mut().query::<&Fetching>();
        let fetching = fetching.iter(app.world()).next().is_some();
        let mut pending = app.world_mut().query::<&Pending>();
        let pending = pending.iter(app.world()).next().is_some();
        fetching || pending || loaded(&mut app, "meadow").is_some()
    }

    #[test]
    fn a_portal_loads_ahead_within_its_own_distance() {
        let edge = PortalDistances::default().load - 3.0;
        assert!(loads_ahead("distance-default", "", edge - 0.5));
        assert!(!loads_ahead("distance-default", "", edge + 0.5));
        let two = ", load_distance = Within(2.0)";
        assert!(loads_ahead("distance-two", two, -1.5));
        assert!(!loads_ahead("distance-two", two, 0.0));
        let unlimited = ", load_distance = Unlimited";
        assert!(loads_ahead("distance-unlimited", unlimited, 5000.0));
    }

    /// Where a player standing at `z` is after a tick, by a Portal at -3 m with this `back`.
    fn held_at(back: &str, ready: bool, z: f32) -> f32 {
        let mut app = walking_app();
        travel(
            &mut app,
            &to_the_meadow(
                &format!("back-{back}"),
                "",
                &format!(", back = Back.{back}"),
            ),
        );
        run_until(&mut app, Vec3::ZERO, |app| {
            let collision = app.world().resource::<Collision>();
            matches!(collision, Collision::Built(_))
                && !app.world().resource::<Loading>().0
                && loaded(app, "meadow").is_some()
        });
        if !ready {
            app.insert_resource(AllReady(false));
            let meadow = loaded(&mut app, "meadow").unwrap();
            app.world_mut().entity_mut(meadow).remove::<Ready>();
        }
        stand(&mut app, Vec3::new(0.0, 0.0, z));
        app.world_mut().run_schedule(FixedUpdate);
        let mut query = app.world_mut().query::<&Player>();
        query.single(app.world()).unwrap().feet().z
    }

    #[test]
    fn a_solid_back_blocks_from_behind_and_from_the_front_only_while_shut() {
        // The body's radius is 0.3 m.
        let near = |a: f32, b: f32| (a - b).abs() < 0.02;
        assert!(near(held_at("Solid", true, -3.1), -3.3));
        assert!(near(held_at("Solid", true, -2.9), -2.9));
        assert!(near(held_at("Solid", false, -2.9), -2.7));
        assert!(near(held_at("None", true, -3.1), -3.1));
    }

    #[test]
    fn opening_the_current_address_loads_the_place_again() {
        let mut app = walking_app();
        let folder = to_the_meadow("reload", "", "");
        travel(&mut app, &folder);
        let old = loaded_as(&app);
        let file = Path::new(&folder).join("place.con");
        let edited = std::fs::read_to_string(&file)
            .unwrap()
            .replace("name = \"A\"", "name = \"B\"");
        std::fs::write(&file, edited).unwrap();
        reload_here(&mut app);
        let new = loaded_as(&app);
        assert_eq!((old.1.as_str(), new.1.as_str()), ("A", "B"));
        assert!(app.world().get_entity(old.0).is_err());
    }

    /// The current Place's root and name.
    fn loaded_as(app: &App) -> (Entity, String) {
        let current = app.world().resource::<Status>().current.as_ref().unwrap();
        (current.root, current.manifest.name.clone())
    }

    #[test]
    fn a_failed_destination_is_tried_again_after_a_while() {
        let mut app = walking_app();
        travel(
            &mut app,
            &to_the_meadow("retry", "", ", load_distance = Unlimited"),
        );
        let meadow = Address::parse(&example("meadow")).unwrap();
        run_until(&mut app, Vec3::ZERO, |app| loaded(app, "meadow").is_some());
        let root = loaded(&mut app, "meadow").unwrap();
        app.world_mut().entity_mut(root).despawn();
        app.world_mut().resource_mut::<Failed>().note(meadow);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(loaded(&mut app, "meadow"), None);
        app.world_mut().resource_mut::<Failed>().0[0].1.finish();
        run_until(&mut app, Vec3::ZERO, |app| loaded(app, "meadow").is_some());
    }

    #[test]
    fn a_near_portal_doesnt_wait_for_a_far_one_to_load() {
        let mut app = walking_app();
        load_within(&mut app, 10.0);
        travel(&mut app, &example(""));
        let loading = |app: &mut App| {
            let mut fetching = app.world_mut().query::<&Fetching>();
            fetching.iter(app.world()).count()
        };
        run_until(&mut app, FAR_AWAY, |app| {
            loading(app) == 0 && loaded(app, "meadow").is_none() && loaded(app, "far").is_none()
        });
        let root = app
            .world()
            .resource::<Status>()
            .current
            .as_ref()
            .unwrap()
            .root;
        let mut portals = app.world_mut().query::<(&mut Portal, &ChildOf)>();
        for (mut portal, parent) in portals.iter_mut(app.world_mut()) {
            if parent.parent() == root && portal.target.contains("far") {
                portal.load_distance = Some(f32::INFINITY);
            }
        }
        // A load that never ends.
        let far = Address::parse(&example("far")).unwrap();
        app.world_mut().spawn(Fetching {
            task: AsyncComputeTaskPool::get().spawn(std::future::pending()),
            address: far,
            purpose: Purpose::Prefetch,
        });
        stand(&mut app, FAR_AWAY);
        app.update();
        assert_eq!(loading(&mut app), 1);
        run_until(&mut app, NEAR_THE_MEADOW, |app| {
            loaded(app, "meadow").is_some()
        });
    }

    #[test]
    fn servers_that_never_answer_dont_hold_up_other_places() {
        let mut app = walking_app();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let silent = format!("place://{}", server.local_addr().unwrap());
        for _ in 0..32 {
            let fetch = fetch(Address::parse(&silent).unwrap(), Purpose::Prefetch, None);
            app.world_mut().spawn(fetch);
        }
        travel(&mut app, &example(""));
    }

    #[test]
    fn traveling_to_a_place_already_loading_takes_over_its_load() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        run_until(&mut app, NEAR_THE_MEADOW, |app| {
            let mut fetching = app.world_mut().query::<&Fetching>();
            fetching.iter(app.world()).next().is_some()
        });
        let load = |app: &mut App| {
            let mut fetching = app.world_mut().query::<(Entity, &Fetching)>();
            let (entity, fetch) = fetching.single(app.world()).unwrap();
            (entity, fetch.address.without_fragment().to_string())
        };
        let ahead = load(&mut app);
        app.world_mut().write_message(Travel::to(ahead.1.clone()));
        // Only starting the travel, before the load can finish.
        use bevy::ecs::system::RunSystemOnce;
        app.world_mut().run_system_once(start_travel).unwrap();
        assert_eq!(load(&mut app), ahead);
        assert_eq!(app.world().resource::<Status>().loading, Some(ahead.1));
    }

    #[test]
    fn the_loading_screen_shows_from_opening_a_place_until_its_ready() {
        let up = |app: &App| app.world().resource::<Loading>().0;
        let mut app = app();
        travel(&mut app, &example(""));
        app.update();
        assert!(up(&app));
        let root = loaded(&mut app, "").unwrap();
        app.world_mut().entity_mut(root).insert(Ready);
        app.update();
        assert!(!up(&app));
        app.world_mut()
            .write_message(Travel::to(temp_place("loading-missing", &[])));
        until(&mut app, |app| {
            app.world().resource::<Status>().error.is_some()
        });
        app.update();
        assert!(!up(&app));
    }

    #[test]
    fn crossing_an_open_portal_never_shows_the_loading_screen() {
        let mut app = walking_app();
        travel(&mut app, &example(""));
        run_until(&mut app, NEAR_THE_MEADOW, |app| {
            loaded(app, "meadow").is_some()
        });
        for feet in [BEFORE_THE_MEADOW_PORTAL, PAST_THE_MEADOW_PORTAL] {
            stand(&mut app, feet);
            app.update();
            assert!(!app.world().resource::<Loading>().0);
        }
        assert!(current(&app).ends_with("meadow#home"));
    }
}
