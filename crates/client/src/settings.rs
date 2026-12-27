use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::Path;

use bevy::log::error;
use bevy::prelude::{KeyCode, Resource};
use check_core::modules::MemFiles;
use place::Address;
use serde::Deserialize;

pub const OFFICIAL_HOME: &str = "place://lucyawrey.github.io/placefinder";

const CLASS: &str = include_str!("settings.check");

#[derive(Deserialize, Default)]
struct File {
    home: Option<String>,
    menu_panel_width: Option<f32>,
    menu_panel_distance: Option<f32>,
    ui_place_panel_width: Option<f32>,
    ui_place_panel_distance: Option<f32>,
    fly_key: Option<String>,
    noclip_key: Option<String>,
}

/// The address the Home button goes to.
#[derive(Resource)]
pub struct Home(pub String);

impl Default for Home {
    fn default() -> Self {
        Home(OFFICIAL_HOME.into())
    }
}

pub struct Settings {
    pub home: String,
    pub panels: PanelSizes,
    pub fly_keys: FlyKeys,
}

/// The VR panel's size and distance from the head: the menu panel in Places with a scene, and
/// the big panel UI-only Places show on.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct PanelSizes {
    pub menu: PanelSize,
    pub ui_place: PanelSize,
}

impl Default for PanelSizes {
    fn default() -> Self {
        PanelSizes {
            menu: PanelSize {
                width: 1.2,
                distance: 1.0,
            },
            ui_place: PanelSize {
                width: 3.2,
                distance: 2.2,
            },
        }
    }
}

/// In meters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelSize {
    pub width: f32,
    pub distance: f32,
}

/// The keys that turn flying on and off, and noclip while flying.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct FlyKeys {
    pub fly: KeyCode,
    pub noclip: KeyCode,
}

impl Default for FlyKeys {
    fn default() -> Self {
        FlyKeys {
            fly: KeyCode::KeyF,
            noclip: KeyCode::KeyV,
        }
    }
}

/// The settings in `settings.con` in the OS's config folder. Anything unset, or broken, is the
/// default, and the home is then the official one.
pub fn read() -> Settings {
    match crate::folders::config() {
        Some(folder) => read_from(&folder.join("settings.con")),
        None => from_file(File::default(), Path::new("")),
    }
}

fn read_from(path: &Path) -> Settings {
    let file = match std::fs::read_to_string(path) {
        Ok(text) => parse(path, &text),
        Err(e) if e.kind() == ErrorKind::NotFound => File::default(),
        Err(e) => {
            error!("couldn't read {}: {e}", path.display());
            File::default()
        }
    };
    from_file(file, path)
}

fn parse(path: &Path, text: &str) -> File {
    let files = MemFiles(HashMap::from([(
        "settings/settings.check".into(),
        CLASS.into(),
    )]));
    match check_serde::from_str_with_class::<File>(
        &files,
        "settings/",
        "settings",
        &path.display().to_string(),
        text,
        "settings.Settings",
    ) {
        Ok((file, _)) => file,
        Err(e) => {
            error!("invalid {}: {e}", path.display());
            File::default()
        }
    }
}

fn from_file(file: File, path: &Path) -> Settings {
    let home = match file.home.map(|home| Address::parse(&home)) {
        None => OFFICIAL_HOME.into(),
        Some(Ok(address)) => address.to_string(),
        Some(Err(e)) => {
            error!("invalid home address in {}: {e}", path.display());
            OFFICIAL_HOME.into()
        }
    };
    let default = PanelSizes::default();
    let length = |name: &str, value: Option<f32>, default: f32| match value {
        Some(v) if v > 0.0 => v,
        Some(v) => {
            error!("{name} in {} must be above zero, not {v}", path.display());
            default
        }
        None => default,
    };
    let size = |name: &str, width, distance, default: PanelSize| PanelSize {
        width: length(&format!("{name}_width"), width, default.width),
        distance: length(&format!("{name}_distance"), distance, default.distance),
    };
    Settings {
        home,
        fly_keys: fly_keys(file.fly_key, file.noclip_key, path),
        panels: PanelSizes {
            menu: size(
                "menu_panel",
                file.menu_panel_width,
                file.menu_panel_distance,
                default.menu,
            ),
            ui_place: size(
                "ui_place_panel",
                file.ui_place_panel_width,
                file.ui_place_panel_distance,
                default.ui_place,
            ),
        },
    }
}

fn fly_keys(fly: Option<String>, noclip: Option<String>, path: &Path) -> FlyKeys {
    let default = FlyKeys::default();
    let key = |name: &str, letter: Option<String>, default| match letter {
        Some(letter) => free_key(&letter).unwrap_or_else(|| {
            error!(
                "{name} in {} must be a letter other than W, A, S or D, not {letter:?}",
                path.display()
            );
            default
        }),
        None => default,
    };
    let keys = FlyKeys {
        fly: key("fly_key", fly, default.fly),
        noclip: key("noclip_key", noclip, default.noclip),
    };
    if keys.fly == keys.noclip {
        error!("fly_key and noclip_key in {} are the same", path.display());
        return default;
    }
    keys
}

/// The key for a letter that walking doesn't use.
fn free_key(letter: &str) -> Option<KeyCode> {
    use KeyCode::*;
    let free = [
        KeyB, KeyC, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO, KeyP, KeyQ,
        KeyR, KeyT, KeyU, KeyV, KeyX, KeyY, KeyZ,
    ];
    let name = format!("Key{}", letter.to_ascii_uppercase());
    free.into_iter().find(|key| format!("{key:?}") == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_text(name: &str, text: Option<&str>) -> Settings {
        let dir = std::env::temp_dir().join(format!("placefinder-settings-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.con");
        if let Some(text) = text {
            std::fs::write(&path, text).unwrap();
        }
        read_from(&path)
    }

    fn home_from(name: &str, text: Option<&str>) -> String {
        read_text(name, text).home
    }

    #[test]
    fn without_a_file_home_is_the_official_one() {
        assert_eq!(home_from("missing", None), OFFICIAL_HOME);
        assert_eq!(home_from("empty", Some("")), OFFICIAL_HOME);
    }

    #[test]
    fn a_set_home_is_used() {
        let home = home_from("set", Some("home = \"place://a.com/x\""));
        assert_eq!(home, "place://a.com/x");
    }

    #[test]
    fn a_broken_file_or_address_falls_back_to_the_official_home() {
        assert_eq!(home_from("invalid", Some("home = 3")), OFFICIAL_HOME);
        assert_eq!(
            home_from("address", Some("home = \"place://\"")),
            OFFICIAL_HOME
        );
    }

    #[test]
    fn flying_uses_the_letters_set_or_its_own_when_they_cant_be_used() {
        let keys = |text: &str| {
            let keys = read_text("fly-keys", Some(text)).fly_keys;
            (keys.fly, keys.noclip)
        };
        let default = (KeyCode::KeyF, KeyCode::KeyV);
        assert_eq!(keys(""), default);
        let set = keys("fly_key = \"g\"\nnoclip_key = \"N\"");
        assert_eq!(set, (KeyCode::KeyG, KeyCode::KeyN));
        for bad in ["W", "FF", "", "1"] {
            let text = format!("fly_key = {bad:?}\nnoclip_key = \"N\"");
            assert_eq!(keys(&text), (KeyCode::KeyF, KeyCode::KeyN), "{bad}");
        }
        assert_eq!(keys("fly_key = \"V\""), default);
    }

    #[test]
    fn panel_sizes_default_unless_set_above_zero() {
        let panels = read_text(
            "panels",
            Some("menu_panel_width = 2.0\nui_place_panel_distance = -1.0"),
        )
        .panels;
        let default = PanelSizes::default();
        assert_eq!(panels.menu.width, 2.0);
        assert_eq!(panels.menu.distance, default.menu.distance);
        assert_eq!(panels.ui_place, default.ui_place);
    }
}
