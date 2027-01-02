use std::collections::HashMap;
use std::fmt;
use std::ops::RangeInclusive;

use check_core::modules::MemFiles;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use crate::Text;

/// The manifest version this client reads: manifests with the same `x.y` and any `z`.
pub const VERSION: &str = "0.7.0";

const CLASS: &str = include_str!("place.check");

fn class_files() -> MemFiles {
    MemFiles(HashMap::from([("place/place.check".into(), CLASS.into())]))
}

pub type Point = [f64; 3];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Manifest {
    pub version: String,
    pub name: String,
    /// A glTF path relative to the Place. A Place has a scene or a `ui`, never both.
    pub scene: Option<String>,
    /// What's solid and what shows in the scene. The first that names a mesh's object, or one it's
    /// under, applies to it.
    pub parts: Vec<Part>,
    /// Set exactly when `scene` is.
    pub spawn: Option<Spawn>,
    /// A `.cml` path relative to the Place, which the Place shows instead of a scene.
    pub ui: Option<String>,
    pub portals: Vec<Portal>,
    pub doorways: Vec<Doorway>,
    pub labels: Vec<Label>,
    /// Whether clicking the scene captures the mouse, for looking around and walking.
    pub capture_mouse: bool,
    /// Whether players can walk into this Place's Portals before their destinations are ready.
    pub cross_early: bool,
    /// Whether other Places' seamless Portals to this one show it, and players walk straight in.
    /// Never for a Place with only a UI.
    pub seamless_visits: bool,
    pub sky: Sky,
    pub movement: Movement,
}

/// How the meshes of the scene's objects with this name collide, and whether they show.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Part {
    /// An object's name in the glTF, or the start of several objects' names with a `*` after it.
    pub name: String,
    pub solid: Collision,
    pub visible: bool,
}

impl Part {
    pub fn names(&self, object: &str) -> bool {
        match self.name.strip_suffix('*') {
            Some(start) => object.starts_with(start),
            None => object == self.name,
        }
    }
}

/// How a mesh collides.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub enum Collision {
    /// By its triangles, or a simpler shape around them for a small, detailed mesh.
    #[default]
    Auto,
    /// By its triangles.
    Exact,
    None,
}

/// What shows behind a Place's scene and lights it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum Sky {
    /// A planet's sky, with ground below the horizon.
    Atmosphere,
    /// A sky with no ground or horizon.
    Gradient,
    /// A plain background and no light from the sky.
    None,
}

/// Where arrivals that don't come through a linked Portal start, and where falling respawns.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Spawn {
    /// Set exactly when `portal` isn't.
    pub center: Option<Point>,
    /// Degrees about the vertical axis, counter-clockwise from above; at 0 the player faces -Z.
    pub yaw: f64,
    /// The name of one of the Place's Portals, to come out of its front.
    pub portal: Option<String>,
}

/// How players move in the scene. The client's own value applies where one is left out.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Movement {
    /// Metres per second.
    pub speed: Option<f64>,
    /// Metres per second squared.
    pub gravity: Option<f64>,
    /// Metres.
    pub jump_height: Option<f64>,
    pub lock: Lock,
}

impl Movement {
    /// Whether the client keeps visitors to these rules, and from moving in other ways.
    pub fn locked(&self) -> bool {
        self.lock != Lock::Open
    }
}

/// How closely the client keeps visitors to a Place's `Movement`.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub enum Lock {
    #[default]
    Open,
    /// No flying, and teleporting only to where walking and jumping lead.
    Locked,
    /// `Locked`, with no teleporting.
    Strict,
}

/// What a Portal is from behind.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum Back {
    /// Also a Portal, which comes out of the back of the one it links to.
    Portal,
    /// A panel that blocks the player.
    Solid,
    /// Nothing, as for a frame in the scene with its own back.
    None,
}

/// Where a Portal's sign shows.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum Sides {
    Both,
    Front,
    None,
}

/// How near the player comes to a Portal before its destination loads.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub enum LoadDistance {
    Within { metres: f64 },
    Unlimited,
}

impl LoadDistance {
    /// Infinite for no limit.
    pub fn metres(self) -> f32 {
        match self {
            LoadDistance::Within { metres } => metres as f32,
            LoadDistance::Unlimited => f32::INFINITY,
        }
    }
}

/// As `place.json` spells it. Serde's `tag` attribute would do this, but Check can't read into an
/// enum that has one.
impl Serialize for LoadDistance {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            LoadDistance::Within { metres } => {
                let mut within = serializer.serialize_struct("Within", 2)?;
                within.serialize_field("type", "Within")?;
                within.serialize_field("metres", metres)?;
                within.end()
            }
            LoadDistance::Unlimited => serializer.serialize_str("Unlimited"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Portal {
    pub target: String,
    pub center: Point,
    /// Width and height, in metres.
    pub size: [f64; 2],
    /// What other Portals' targets link to, as the fragment in `place#name`, and what the Place's
    /// own spawn can name.
    pub name: Option<String>,
    /// Degrees about the vertical axis, counter-clockwise from above; at 0 the front faces +Z.
    /// Walking into a Portal's front comes out of the front of the one it links to.
    pub yaw: f64,
    pub show_label: Sides,
    /// As a Doorway's.
    pub label: [f64; 2],
    /// Whether the destination loads ahead and shows through the Portal, if it allows seamless
    /// visits.
    pub seamless: bool,
    /// Replaces the Place's own `cross_early`.
    pub cross_early: Option<bool>,
    pub back: Back,
    /// `None` leaves it to the player's setting.
    pub load_distance: Option<LoadDistance>,
    /// Whether a solid frame stands around it.
    pub frame: bool,
}

/// Where the Portals people open nearby go, instead of in front of them.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Doorway {
    pub center: Point,
    /// Width and height, in metres.
    pub size: [f64; 2],
    /// As a Portal's.
    pub yaw: f64,
    /// Where the Portal's label stands: how far up and out from the middle of the opening's top
    /// edge, in metres.
    pub label: [f64; 2],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Label {
    pub text: String,
    pub center: Point,
    /// Degrees about the vertical axis, counter-clockwise from above; at 0 the text's front
    /// faces +Z.
    pub yaw: f64,
    /// The text's line height, in metres.
    pub height: f64,
}

#[derive(Debug)]
pub enum ManifestError {
    Invalid(String),
    Version(String),
    DuplicatePortal(String),
    PortalSize([f64; 2]),
    LoadDistance(f64),
    Movement {
        field: &'static str,
        value: f64,
        range: RangeInclusive<f64>,
    },
    SceneAndUi,
    NoSceneOrUi,
    NoSpawn,
    /// A part's name that's empty or has a `*` before its end.
    PartName(String),
    /// Not exactly one of `center` and `portal`, or a `yaw` with a `portal`.
    BadSpawn,
    /// No Portal has the name the spawn gives.
    SpawnPortal(String),
    /// A field only a Place with a scene can have.
    NeedsScene(&'static str),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ManifestError::Invalid(e) => write!(f, "{e}"),
            ManifestError::Version(v) => {
                let slots: [(&str, &dyn fmt::Display); 2] = [("version", v), ("reads", &VERSION)];
                f.write_str(&Text::unknown_manifest_version.fill(&slots))
            }
            ManifestError::DuplicatePortal(name) => {
                f.write_str(&Text::duplicate_portal_name.fill(&[("name", name)]))
            }
            ManifestError::PortalSize([width, height]) => {
                let slots: [(&str, &dyn fmt::Display); 2] = [("width", width), ("height", height)];
                f.write_str(&Text::bad_portal_size.fill(&slots))
            }
            ManifestError::LoadDistance(distance) => {
                f.write_str(&Text::bad_load_distance.fill(&[("distance", distance)]))
            }
            ManifestError::Movement {
                field,
                value,
                range,
            } => {
                let slots: [(&str, &dyn fmt::Display); 4] = [
                    ("field", field),
                    ("value", value),
                    ("least", range.start()),
                    ("most", range.end()),
                ];
                f.write_str(&Text::bad_movement.fill(&slots))
            }
            ManifestError::PartName(name) => {
                f.write_str(&Text::bad_part_name.fill(&[("name", name)]))
            }
            ManifestError::SceneAndUi => f.write_str(Text::scene_and_ui.get()),
            ManifestError::NoSceneOrUi => f.write_str(Text::no_scene_or_ui.get()),
            ManifestError::NoSpawn => f.write_str(Text::no_spawn.get()),
            ManifestError::BadSpawn => f.write_str(Text::bad_spawn.get()),
            ManifestError::SpawnPortal(name) => {
                f.write_str(&Text::unknown_spawn_portal.fill(&[("name", name)]))
            }
            ManifestError::NeedsScene(field) => {
                f.write_str(&Text::field_needs_scene.fill(&[("field", field)]))
            }
        }
    }
}

/// Also returns whether the file is marked as a Place by writing `Place(...)`.
pub fn read(path: &str, text: &str) -> Result<(Manifest, bool), ManifestError> {
    // Before the checked read, so a newer manifest gets the version message, not a parse error.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Version {
        Text(String),
        /// Manifests before 0.1.0 had an integer version.
        Number(i64),
    }
    #[derive(Deserialize)]
    struct Versioned {
        version: Version,
    }
    let versioned: Versioned = check_serde::from_str_unchecked(path, text)
        .map_err(|e| ManifestError::Invalid(e.to_string()))?;
    match versioned.version {
        Version::Text(v) if same_minor(&v, VERSION) => {}
        Version::Text(v) => return Err(ManifestError::Version(v)),
        Version::Number(n) => return Err(ManifestError::Version(n.to_string())),
    }
    let (mut manifest, class): (Manifest, _) = check_serde::from_str_with_class(
        &class_files(),
        "place/",
        "place",
        path,
        text,
        "place.Place",
    )
    .map_err(|e| ManifestError::Invalid(e.to_string()))?;
    let names = manifest.portals.iter().filter_map(|p| p.name.as_ref());
    for (i, name) in names.clone().enumerate() {
        if names.clone().take(i).any(|n| n == name) {
            return Err(ManifestError::DuplicatePortal(name.clone()));
        }
    }
    if let Some(spawn) = &manifest.spawn {
        match (&spawn.center, &spawn.portal) {
            (Some(_), None) => {}
            (None, Some(name)) if spawn.yaw == 0.0 => {
                if !names.clone().any(|n| n == name) {
                    return Err(ManifestError::SpawnPortal(name.clone()));
                }
            }
            _ => return Err(ManifestError::BadSpawn),
        }
    }
    let mut parts = manifest.parts.iter().map(|p| &p.name);
    if let Some(bad) =
        parts.find(|n| n.is_empty() || n.strip_suffix('*').unwrap_or(n).contains('*'))
    {
        return Err(ManifestError::PartName(bad.clone()));
    }
    let portals = manifest.portals.iter().map(|p| p.size);
    let mut sizes = portals.chain(manifest.doorways.iter().map(|d| d.size));
    if let Some(bad) = sizes.find(|size| size.iter().any(|v| *v <= 0.0)) {
        return Err(ManifestError::PortalSize(bad));
    }
    for portal in &manifest.portals {
        if let Some(LoadDistance::Within { metres }) = portal.load_distance
            && metres <= 0.0
        {
            return Err(ManifestError::LoadDistance(metres));
        }
    }
    let movement = &manifest.movement;
    // Above 19 m/s, a tick could carry the player past a shut Portal with a solid back.
    let ranges = [
        ("speed", movement.speed, 0.1..=15.0),
        ("gravity", movement.gravity, 0.1..=100.0),
        ("jump_height", movement.jump_height, 0.0..=100.0),
    ];
    for (field, value, range) in ranges {
        if let Some(value) = value.filter(|v| !range.contains(v)) {
            return Err(ManifestError::Movement {
                field,
                value,
                range,
            });
        }
    }
    match (&manifest.scene, &manifest.ui) {
        (Some(_), Some(_)) => return Err(ManifestError::SceneAndUi),
        (None, None) => return Err(ManifestError::NoSceneOrUi),
        (Some(_), None) if manifest.spawn.is_none() => return Err(ManifestError::NoSpawn),
        (Some(_), None) => {}
        (None, Some(_)) => {
            let needs_scene = [
                ("parts", !manifest.parts.is_empty()),
                ("spawn", manifest.spawn.is_some()),
                ("portals", !manifest.portals.is_empty()),
                ("doorways", !manifest.doorways.is_empty()),
                ("labels", !manifest.labels.is_empty()),
                ("movement", manifest.movement != Movement::default()),
            ];
            if let Some((field, _)) = needs_scene.iter().find(|(_, set)| *set) {
                return Err(ManifestError::NeedsScene(field));
            }
            manifest.capture_mouse = false;
            manifest.seamless_visits = false;
        }
    }
    Ok((manifest, class.as_deref() == Some("place.Place")))
}

/// Whether two `x.y.z` versions share `x.y`, the part that changes when manifests break.
fn same_minor(a: &str, b: &str) -> bool {
    let minor = |v: &str| v.rsplit_once('.').map(|(xy, _)| xy.to_string());
    minor(a).is_some() && minor(a) == minor(b)
}
