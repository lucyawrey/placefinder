use std::path::{Path, PathBuf};

use place::fetch::FetchError;
use place::manifest::ManifestError;
use place::{Address, Back, LoadDistance, LoadError, Lock, Movement, Sides, load};

fn example(name: &str) -> Address {
    Address::folder(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../places")
            .join(name),
    )
}

/// A Place folder in a temp dir holding the given files.
fn temp_place(name: &str, files: &[(&str, &str)]) -> Address {
    let dir: PathBuf = std::env::temp_dir().join(format!("placefinder-test-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, text) in files {
        std::fs::write(dir.join(file), text).unwrap();
    }
    Address::folder(dir)
}

#[test]
fn every_example_portal_leads_to_a_place_that_loads_and_a_portal_it_names() {
    let materials = [
        "anisotropy",
        "clearcoat",
        "emissive-strength",
        "ior",
        "lights-punctual",
        "specular",
        "texture-transform",
        "transmission",
        "unlit",
        "volume",
    ]
    .map(|m| format!("materials/{m}"));
    for name in ["", "meadow", "collision-test", "round-the-year"]
        .into_iter()
        .chain(materials.iter().map(String::as_str))
    {
        let place = example(name);
        let (_, manifest) = load(&place).unwrap();
        assert!(!manifest.portals.is_empty(), "{name:?} has no portals");
        for portal in &manifest.portals {
            let target = place.resolve(&portal.target).unwrap();
            let (_, there) =
                load(&target).unwrap_or_else(|e| panic!("{name:?} → {}: {e}", portal.target));
            let linked = |link| {
                there
                    .portals
                    .iter()
                    .any(|p| p.name.as_deref() == Some(link))
            };
            assert!(
                target.fragment().is_none_or(linked),
                "{name:?} → {}",
                portal.target
            );
        }
    }
}

#[test]
fn a_missing_manifest_is_not_found() {
    let address = temp_place("empty", &[]);
    assert!(matches!(
        load(&address),
        Err(LoadError::Fetch(FetchError::NotFound(_)))
    ));
}

#[test]
fn an_invalid_manifest_is_refused() {
    let address = temp_place("invalid", &[("place.con", "name = 3")]);
    assert!(matches!(
        load(&address),
        Err(LoadError::Manifest(ManifestError::Invalid(_)))
    ));
}

/// A manifest with the given version and otherwise the least it needs.
fn versioned(version: &str) -> String {
    format!(
        "version = {version}\nname = \"A\"\nscene = \"s.gltf\"\nspawn = (center = (0.0, 0.0, 0.0))"
    )
}

#[test]
fn refuses_other_manifest_versions_but_reads_any_patch() {
    for version in ["\"0.1.0\"", "\"1.2.0\"", "0"] {
        let address = temp_place("version", &[("place.con", &versioned(version))]);
        assert!(
            matches!(
                load(&address),
                Err(LoadError::Manifest(ManifestError::Version(_)))
            ),
            "{version}"
        );
    }
    let address = temp_place("patch", &[("place.con", &versioned("\"0.7.7\""))]);
    assert!(load(&address).is_ok());
}

#[test]
fn refuses_two_portals_with_one_name() {
    let portal = "(target = \"b\", center = (0.0, 1.0, 0.0), size = (1.0, 2.0), name = \"gate\")";
    let manifest = format!("{}\nportals = [{portal}, {portal}]", versioned("\"0.7.0\""));
    let address = temp_place("duplicate", &[("place.con", &manifest)]);
    assert!(matches!(
        load(&address),
        Err(LoadError::Manifest(ManifestError::DuplicatePortal(name))) if name == "gate"
    ));
}

#[test]
fn a_ui_only_place_loads_and_ignores_capture_mouse() {
    let manifest = "version = \"0.7.0\"\nname = \"A\"\nui = \"page.cml\"\ncapture_mouse = true";
    let (_, manifest) = load(&temp_place("ui", &[("place.con", manifest)])).unwrap();
    assert_eq!(manifest.ui.as_deref(), Some("page.cml"));
    assert!(!manifest.capture_mouse);
}

#[test]
fn refuses_both_or_neither_of_scene_and_ui_and_scene_fields_with_ui() {
    let ui = "version = \"0.7.0\"\nname = \"A\"\nui = \"page.cml\"";
    let portal = "(target = \"b\", center = (0.0, 1.0, 0.0), size = (1.0, 2.0))";
    let cases = [
        (
            format!("{}\nui = \"page.cml\"", versioned("\"0.7.0\"")),
            "both",
        ),
        ("version = \"0.7.0\"\nname = \"A\"".into(), "neither"),
        (
            "version = \"0.7.0\"\nname = \"A\"\nscene = \"s.gltf\"".into(),
            "no spawn",
        ),
        (format!("{ui}\nspawn = (center = (0.0, 0.0, 0.0))"), "spawn"),
        (format!("{ui}\nparts = [(name = \"leaves\")]"), "parts"),
        (format!("{ui}\nportals = [{portal}]"), "portals"),
        (
            format!("{ui}\ndoorways = [(center = (0.0, 1.0, 0.0), size = (1.0, 2.0))]"),
            "doorways",
        ),
        (
            format!("{ui}\nlabels = [(text = \"Hi\", center = (0.0, 0.0, 0.0))]"),
            "labels",
        ),
        (format!("{ui}\nmovement = (speed = 2.0)"), "movement"),
    ];
    for (manifest, case) in cases {
        let error = match load(&temp_place("refused", &[("place.con", &manifest)])) {
            Err(LoadError::Manifest(e)) => e,
            other => panic!("{case}: {:?}", other.map(|_| ())),
        };
        let expected = match case {
            "both" => matches!(error, ManifestError::SceneAndUi),
            "neither" => matches!(error, ManifestError::NoSceneOrUi),
            "no spawn" => matches!(error, ManifestError::NoSpawn),
            field => matches!(error, ManifestError::NeedsScene(f) if f == field),
        };
        assert!(expected, "{case}: {error:?}");
    }
}

#[test]
fn a_parts_name_can_only_end_with_a_star() {
    let read = |name: &str| {
        let manifest = format!("{}\nparts = [(name = {name:?})]", versioned("\"0.7.0\""));
        load(&temp_place("parts", &[("place.con", &manifest)]))
    };
    let part = |name: &str| read(name).unwrap().1.parts[0].clone();
    assert!(part("leaves*").names("leaves_2") && !part("leaves*").names("fallen_leaves"));
    assert!(part("wall").names("wall") && !part("wall").names("wall_2"));
    assert!(part("*").names("anything") && part("café").names("café"));
    for name in ["", "*_leaves", "old*wall", "**"] {
        assert!(
            matches!(
                read(name),
                Err(LoadError::Manifest(ManifestError::PartName(_)))
            ),
            "{name:?}"
        );
    }
}

#[test]
fn refuses_files_outside_the_place_on_every_platform() {
    let base = example("").base();
    for path in ["../../x.gltf", "..\\..\\x.gltf", "C:/x.gltf", "a/C:x.gltf"] {
        assert!(
            matches!(base.fetch(path), Err(FetchError::OutsidePlace(_))),
            "{path}"
        );
    }
}

const JSON: &str =
    r#"{"version": "0.7.0", "name": "J", "scene": "s.gltf", "spawn": {"center": [0, 1, 0]}}"#;

#[test]
fn a_folder_without_place_con_loads_place_json_with_defaults() {
    let (_, manifest) = load(&temp_place("json", &[("place.json", JSON)])).unwrap();
    assert_eq!(
        (manifest.name.as_str(), manifest.spawn.unwrap().center),
        ("J", Some([0.0, 1.0, 0.0]))
    );
    assert_eq!(manifest.portals, []);
}

#[test]
fn place_con_wins_over_place_json() {
    let address = temp_place(
        "both",
        &[("place.con", &versioned("\"0.7.0\"")), ("place.json", JSON)],
    );
    assert_eq!(load(&address).unwrap().1.name, "A");
}

#[test]
fn reads_json_as_exporters_write_it_and_refuses_it_like_con() {
    let portal = r#"{"version": "0.7.0", "name": "J", "scene": "s.gltf", "spawn": {"center": [0, 0, 0]},
        "portals": [{"target": "../b", "center": [1, 2, 3], "size": [1, 2]}]}"#;
    let folder = temp_place(
        "json-named",
        &[
            ("lobby.place.json", portal),
            ("plain.json", JSON),
            ("wrong.place.json", &JSON.replace("[0, 1, 0]", "\"up\"")),
            ("newer.place.json", &JSON.replace("0.7.0", "0.8.0")),
        ],
    );
    let named = |file: &str| load(&folder.resolve(file).unwrap());
    assert_eq!(
        named("lobby.place.json").unwrap().1.portals[0].center,
        [1.0, 2.0, 3.0]
    );
    assert!(matches!(named("plain.json"), Err(LoadError::NotAPlace(_))));
    assert!(matches!(
        named("wrong.place.json"),
        Err(LoadError::Manifest(ManifestError::Invalid(_)))
    ));
    assert!(matches!(
        named("newer.place.json"),
        Err(LoadError::Manifest(ManifestError::Version(_)))
    ));
}

#[test]
fn loads_a_named_manifest_only_if_marked_as_a_place() {
    let fields =
        "version = \"0.7.0\", name = \"A\", scene = \"s.gltf\", spawn = (center = (0.0, 0.0, 0.0))";
    let (written, plain) = (format!("Place({fields})"), format!("({fields})"));
    let folder = temp_place(
        "named",
        &[
            ("s.gltf", ""),
            ("written.con", &written),
            ("lobby.place.con", &plain),
            ("plain.con", &plain),
        ],
    );
    let named = |file: &str| folder.resolve(file).unwrap();
    assert_eq!(load(&named("written.con")).unwrap().1.name, "A");
    assert_eq!(load(&named("lobby.place.con")).unwrap().1.name, "A");
    assert!(matches!(
        load(&named("plain.con")),
        Err(LoadError::NotAPlace(_))
    ));
}

#[test]
fn reads_labels_and_portal_signs() {
    let manifest = r#"version = "0.7.0"
name = "A"
scene = "s.gltf"
spawn = (center = (0.0, 0.0, 0.0))
portals = [
    (target = "b", center = (0.0, 1.0, 0.0), size = (1.0, 2.0))
    (target = "c", center = (2.0, 1.0, 0.0), size = (1.0, 2.0), show_label = Sides.Front, back = Back.Solid)
]
labels = [(text = "Hello", center = (0.0, 2.0, 0.0), yaw = 90.0)]"#;
    let (_, place) = load(&temp_place("labels", &[("place.con", manifest)])).unwrap();
    assert_eq!(place.portals[0].show_label, Sides::Both);
    assert_eq!(place.portals[0].back, Back::Portal);
    assert_eq!(place.portals[1].show_label, Sides::Front);
    assert_eq!(place.portals[1].back, Back::Solid);
    assert_eq!(place.labels[0].text, "Hello");
    assert_eq!((place.labels[0].yaw, place.labels[0].height), (90.0, 0.25));
}

#[test]
fn a_portal_can_have_its_own_load_distance_or_no_limit_but_not_zero() {
    let con = |distance: &str| {
        let portal =
            format!("(target = \"b\", center = (0.0, 1.0, 0.0), size = (1.0, 2.0){distance})");
        let manifest = format!("{}\nportals = [{portal}]", versioned("\"0.7.0\""));
        load(&temp_place("load-distance", &[("place.con", &manifest)]))
            .map(|(_, manifest)| manifest.portals[0].load_distance)
    };
    assert_eq!(con("").unwrap(), None);
    assert_eq!(
        con(", load_distance = Within(2.5)").unwrap(),
        Some(LoadDistance::Within { metres: 2.5 })
    );
    assert_eq!(
        con(", load_distance = Unlimited").unwrap(),
        Some(LoadDistance::Unlimited)
    );
    assert!(matches!(
        con(", load_distance = Within(0.0)"),
        Err(LoadError::Manifest(ManifestError::LoadDistance(_)))
    ));
    let json = r#"{"version": "0.7.0", "name": "J", "scene": "s.gltf", "spawn": {"center": [0, 0, 0]},
        "portals": [{"target": "../b", "center": [1, 2, 3], "size": [1, 2], "load_distance": "Unlimited"},
            {"target": "../c", "center": [1, 2, 3], "size": [1, 2], "load_distance": {"type": "Within", "metres": 20}}]}"#;
    let (_, manifest) = load(&temp_place("load-distance-json", &[("place.json", json)])).unwrap();
    assert_eq!(
        manifest.portals[0].load_distance,
        Some(LoadDistance::Unlimited)
    );
    assert_eq!(
        manifest.portals[1].load_distance,
        Some(LoadDistance::Within { metres: 20.0 })
    );
}

#[test]
fn a_portal_and_a_doorway_need_a_size_above_zero() {
    for size in ["-1.5, 2.0", "1.5, 0.0"] {
        for field in ["portals = [(target = \"b\",", "doorways = [("] {
            let field = format!("{field} center = (0.0, 1.0, 0.0), size = ({size}))]");
            let manifest = format!("{}\n{field}", versioned("\"0.7.0\""));
            assert!(matches!(
                load(&temp_place("portal-size", &[("place.con", &manifest)])),
                Err(LoadError::Manifest(ManifestError::PortalSize(_)))
            ));
        }
    }
}

#[test]
fn a_label_is_over_its_opening_unless_the_portal_or_doorway_says_where() {
    let openings = "portals = [
        (target = \"b\", center = (0.0, 1.0, 0.0), size = (1.0, 2.0))
        (target = \"b\", center = (2.0, 1.0, 0.0), size = (1.0, 2.0), label = (0.1, 0.2))
    ]
    doorways = [
        (center = (2.0, 1.0, -3.0), yaw = 90.0, size = (1.5, 2.0))
        (center = (4.0, 1.0, -3.0), size = (1.5, 2.0), label = (0.3, 0.4))
    ]";
    let manifest = format!("{}\n{openings}", versioned("\"0.7.0\""));
    let (_, place) = load(&temp_place("doorways", &[("place.con", &manifest)])).unwrap();
    let labels: Vec<_> = place.portals.iter().map(|p| p.label).collect();
    assert_eq!(labels, [[0.06, 0.0], [0.1, 0.2]]);
    let [first, second] = &place.doorways[..] else {
        panic!("there are two");
    };
    assert_eq!((first.yaw, first.size), (90.0, [1.5, 2.0]));
    assert_eq!((first.label, second.label), ([0.06, 0.15], [0.3, 0.4]));
}

#[test]
fn a_place_can_set_and_lock_how_players_move() {
    let con = |rest: &str| {
        let manifest = format!("{}\n{rest}", versioned("\"0.7.0\""));
        load(&temp_place("movement", &[("place.con", &manifest)])).map(|(_, m)| m.movement)
    };
    let museum = Movement {
        speed: Some(1.5),
        gravity: None,
        jump_height: Some(0.0),
        lock: Lock::Locked,
    };
    assert_eq!(con("").unwrap(), Movement::default());
    assert_eq!(
        con("movement = (speed = 1.5, jump_height = 0.0, lock = Locked)").unwrap(),
        museum
    );
    let json = r#"{"version": "0.7.0", "name": "J", "scene": "s.gltf", "spawn": {"center": [0, 0, 0]},
        "movement": {"speed": 1.5, "jump_height": 0, "lock": "Locked"}}"#;
    let (_, manifest) = load(&temp_place("movement-json", &[("place.json", json)])).unwrap();
    assert_eq!(manifest.movement, museum);
    for (field, value) in [
        ("speed", "0.0"),
        ("speed", "15.5"),
        ("gravity", "0.0"),
        ("gravity", "101.0"),
        ("jump_height", "-1.0"),
        ("jump_height", "101.0"),
    ] {
        let error = con(&format!("movement = ({field} = {value})")).unwrap_err();
        assert!(
            matches!(&error, LoadError::Manifest(ManifestError::Movement { field: f, .. }) if *f == field),
            "{field} = {value}: {error:?}"
        );
    }
}

#[test]
fn a_spawn_is_a_position_or_a_portal_of_the_place() {
    let con = |spawn: &str| {
        let manifest = format!(
            r#"version = "0.7.0"
name = "A"
scene = "s.gltf"
spawn = ({spawn})
portals = [(target = "b", name = "gate", center = (0.0, 1.0, 0.0), size = (1.0, 2.0))]"#
        );
        load(&temp_place("spawn", &[("place.con", &manifest)])).map(|(_, m)| m.spawn.unwrap())
    };
    let gate = con(r#"portal = "gate""#).unwrap();
    assert_eq!((gate.center, gate.portal.as_deref()), (None, Some("gate")));
    let json = r#"{"version": "0.7.0", "name": "J", "scene": "s.gltf", "spawn": {"portal": "gate"},
        "portals": [{"target": "b", "name": "gate", "center": [0, 1, 0], "size": [1, 2]}]}"#;
    let (_, manifest) = load(&temp_place("spawn-json", &[("place.json", json)])).unwrap();
    assert_eq!(manifest.spawn, Some(gate));
    for bad in [
        "",
        r#"center = (0.0, 0.0, 0.0), portal = "gate""#,
        r#"portal = "gate", yaw = 90.0"#,
    ] {
        assert!(
            matches!(con(bad), Err(LoadError::Manifest(ManifestError::BadSpawn))),
            "{bad}"
        );
    }
    assert!(matches!(
        con(r#"portal = "door""#),
        Err(LoadError::Manifest(ManifestError::SpawnPortal(name))) if name == "door"
    ));
}
