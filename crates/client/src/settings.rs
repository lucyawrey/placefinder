use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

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
    pub saving: Saving,
}

/// Writes changed settings to `settings.con`.
#[derive(Resource, Default)]
pub struct Saving {
    /// `None` saves nothing.
    path: Option<PathBuf>,
    /// Why the file couldn't be read or written last.
    pub problem: Option<String>,
}

impl Saving {
    pub fn text(&mut self, field: &str, value: &str) {
        let value = value.replace('\\', "\\\\").replace('"', "\\\"");
        self.save(field, &format!("\"{value}\""));
    }

    /// Keeps one decimal.
    pub fn number(&mut self, field: &str, value: f32) {
        self.save(field, &format!("{value:.1}"));
    }

    fn save(&mut self, field: &str, value: &str) {
        if let Some(path) = &self.path {
            self.problem = write(path, field, value).err();
        }
    }
}

/// Changes one field, and leaves the file alone if it's broken or would be.
fn write(path: &Path, field: &str, value: &str) -> Result<(), String> {
    // Renaming onto a link would replace the link instead of the file it leads to.
    let path = &path.canonicalize().unwrap_or_else(|_| path.into());
    let old = read_text(path)?;
    parse(path, &old)?;
    let new = with_field(&old, field, value);
    parse(path, &new)?;
    let folder = path.parent().expect("a file is in a folder");
    let written = path.with_extension("con.new");
    std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::write(&written, new))
        .and_then(|()| std::fs::rename(&written, path))
        .map_err(|e| e.to_string())
}

/// `text` with the field's value replaced on its line, or with a line for it added.
fn with_field(text: &str, field: &str, value: &str) -> String {
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let old = (line.trim_start().strip_prefix(field))
            .and_then(|rest| rest.trim_start().strip_prefix('='))
            .map(str::trim_start);
        if let Some(old) = old {
            let at = start + line.len() - old.len();
            return format!("{}{value}{}", &text[..at], &old[value_end(old)..])
                + &text[start + line.len()..];
        }
        start += line.len();
    }
    let gap = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{text}{gap}{field} = {value}\n")
}

/// Where a string or number at the start of `text` ends.
fn value_end(text: &str) -> usize {
    let Some(string) = text.strip_prefix('"') else {
        return text
            .find(|c: char| c.is_whitespace() || c == ',' || c == '/')
            .unwrap_or(text.len());
    };
    let mut escaped = false;
    let end = string.find(|c| {
        let ends = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        ends
    });
    end.map_or(text.len(), |end| end + 2)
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

/// The keys that turn flying and noclip on and off.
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
    let (file, problem) = match read_text(path).and_then(|text| parse(path, &text)) {
        Ok(file) => (file, None),
        Err(e) => {
            error!("couldn't read {}: {e}", path.display());
            (File::default(), Some(e))
        }
    };
    let mut settings = from_file(file, path);
    settings.saving = Saving {
        path: Some(path.into()),
        problem,
    };
    settings
}

/// The file's text, empty if there's no file.
fn read_text(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        read => read.map_err(|e| e.to_string()),
    }
}

fn parse(path: &Path, text: &str) -> Result<File, String> {
    let files = MemFiles(HashMap::from([(
        "settings/settings.check".into(),
        CLASS.into(),
    )]));
    check_serde::from_str_with_class::<File>(
        &files,
        "settings/",
        "settings",
        &path.display().to_string(),
        text,
        "settings.Settings",
    )
    .map(|(file, _)| file)
    .map_err(|e| e.to_string())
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
        saving: Saving::default(),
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

/// The letter on a key, as `settings.con` has it.
pub fn letter(key: KeyCode) -> Option<String> {
    Some(format!("{key:?}").strip_prefix("Key")?.into())
}

/// The key for a letter that walking doesn't use.
pub fn free_key(letter: &str) -> Option<KeyCode> {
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

    fn settings_from(name: &str, text: Option<&str>) -> Settings {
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
        settings_from(name, text).home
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
            let keys = settings_from("fly-keys", Some(text)).fly_keys;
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
        let panels = settings_from(
            "panels",
            Some("menu_panel_width = 2.0\nui_place_panel_distance = -1.0"),
        )
        .panels;
        let default = PanelSizes::default();
        assert_eq!(panels.menu.width, 2.0);
        assert_eq!(panels.menu.distance, default.menu.distance);
        assert_eq!(panels.ui_place, default.ui_place);
    }

    #[test]
    fn saving_a_field_keeps_the_rest_of_the_file() {
        let saved = |name: &str, text: Option<&str>| {
            let mut saving = settings_from(name, text).saving;
            saving.text("home", r"C:\a");
            saving.number("menu_panel_width", 0.9);
            assert_eq!(saving.problem, None);
            std::fs::read_to_string(saving.path.unwrap()).unwrap()
        };
        let new = "home = \"C:\\\\a\"\nmenu_panel_width = 0.9\n";
        assert_eq!(saved("save-new", None), new);
        assert_eq!(
            saved(
                "save-old",
                Some(
                    "// Mine\nfly_key = \"G\"\n  home = \"place://a.com\" // work\nmenu_panel_width = 2"
                )
            ),
            "// Mine\nfly_key = \"G\"\n  home = \"C:\\\\a\" // work\nmenu_panel_width = 0.9"
        );
    }

    #[test]
    fn a_broken_file_isnt_overwritten() {
        let mut saving = settings_from("save-broken", Some("home = 3")).saving;
        assert!(saving.problem.is_some());
        saving.text("fly_key", "G");
        assert!(saving.problem.is_some());
        let text = std::fs::read_to_string(saving.path.unwrap()).unwrap();
        assert_eq!(text, "home = 3");
    }
}
