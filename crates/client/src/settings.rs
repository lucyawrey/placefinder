use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use bevy::log::{error, warn};
use bevy::prelude::Resource;
use check_core::modules::MemFiles;
use place::Address;
use serde::Deserialize;

use crate::keybinds::{Action, Keybinds, read_binds};

pub const OFFICIAL_HOME: &str = "place://lucyawrey.github.io/placefinder";

const CLASS: &str = include_str!("settings.check");

#[derive(Deserialize)]
struct File {
    home: Option<String>,
    start_at_last_place: bool,
    enter_opens_portals: bool,
    vr: bool,
    immersive: bool,
    vr_preview: bool,
    vr_movement: VrMovement,
    smooth_turning: bool,
    seated: bool,
    portal_load_distance: Option<f32>,
    opened_portal_distance: Option<f32>,
    portal_frame: bool,
    portal_doorways: bool,
    menu_panel_width: Option<f32>,
    menu_panel_distance: Option<f32>,
    ui_place_panel_width: Option<f32>,
    ui_place_panel_distance: Option<f32>,
    look_speed: Option<f32>,
    walk_forward_key: Option<String>,
    walk_back_key: Option<String>,
    walk_left_key: Option<String>,
    walk_right_key: Option<String>,
    jump_key: Option<String>,
    fly_up_key: Option<String>,
    fly_down_key: Option<String>,
    fly_key: Option<String>,
    noclip_key: Option<String>,
    back_key: Option<String>,
    forward_key: Option<String>,
    reload_key: Option<String>,
    address_key: Option<String>,
    home_key: Option<String>,
    settings_key: Option<String>,
    immersive_key: Option<String>,
    fullscreen_key: Option<String>,
    chat_key: Option<String>,
    chat_folder: Option<PathBuf>,
    chat_mode: ChatMode,
    chat_expanded: bool,
    ai_chat: bool,
    external_mcp: bool,
}

/// Whether the agent chat grows with the window.
#[derive(Resource, Default)]
pub struct ChatExpanded(pub bool);

/// Whether the agent chat is on. It never is in a build without it.
#[derive(Resource)]
pub struct ChatOn(pub bool);

#[cfg_attr(not(feature = "agent-chat"), expect(clippy::derivable_impls))]
impl Default for ChatOn {
    fn default() -> Self {
        ChatOn(cfg!(feature = "agent-chat"))
    }
}

/// The folder that holds the person's own Places, where the agent chat works.
#[derive(Resource, Debug, PartialEq)]
pub struct ChatFolder(pub PathBuf);

impl Default for ChatFolder {
    fn default() -> Self {
        ChatFolder(home_folder().join("Placefinder"))
    }
}

/// What the agent may do without asking, in a conversation that's opened.
#[derive(Resource, Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub enum ChatMode {
    Manual,
    AcceptEdits,
    Plan,
    #[default]
    Auto,
}

impl ChatMode {
    /// Each with its name in the settings file and the agent's own name for it.
    pub const ALL: [(&str, &str, ChatMode); 4] = [
        ("Manual", "default", ChatMode::Manual),
        ("AcceptEdits", "acceptEdits", ChatMode::AcceptEdits),
        ("Plan", "plan", ChatMode::Plan),
        ("Auto", "auto", ChatMode::Auto),
    ];

    pub fn id(self) -> &'static str {
        ChatMode::ALL.iter().find(|(.., m)| *m == self).unwrap().1
    }
}

fn home_folder() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

/// The folder a typed path means: `~` is the home folder, and nothing is `ChatFolder`'s default.
/// `None` if it isn't there.
pub fn typed_folder(text: &str) -> Option<PathBuf> {
    let default = ChatFolder::default().0;
    let text = text.trim();
    let path = match text.strip_prefix('~') {
        _ if text.is_empty() => return Some(default),
        Some("") => home_folder(),
        Some(rest) if rest.starts_with(std::path::is_separator) => home_folder().join(&rest[1..]),
        _ => text.into(),
    };
    (path.is_absolute() && (path.is_dir() || path == default)).then_some(path)
}

/// The folder's path, from the home folder if it's in it.
pub fn shown_folder(folder: &Path) -> String {
    let path = match folder.strip_prefix(home_folder()) {
        Ok(inside) => Path::new("~").join(inside),
        Err(_) => folder.into(),
    };
    path.display().to_string()
}

/// The address the Home button goes to.
#[derive(Resource)]
pub struct Home(pub String);

impl Default for Home {
    fn default() -> Self {
        Home(OFFICIAL_HOME.into())
    }
}

/// Whether Enter in the address opens a Portal and Shift+Enter goes there, not the other way around.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct EnterOpens(pub bool);

impl EnterOpens {
    pub fn turn(&mut self, on: bool, saving: &mut Saving) {
        self.0 = on;
        saving.flag("enter_opens_portals", on);
    }
}

/// Whether the window shows only the Place, without the top bar.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct Immersive(pub bool);

impl Immersive {
    pub fn turn(&mut self, on: bool, saving: &mut Saving) {
        self.0 = on;
        saving.flag("immersive", on);
    }
}

/// Whether the window shows the headset's view in VR. That's drawn once more for it, so it's off
/// unless asked for.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct VrPreview(pub bool);

/// What the sticks do in VR, besides turning.
#[derive(Resource, Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub enum VrMovement {
    Walk,
    /// With the left stick, in place of walking.
    Teleport,
    /// The left stick walks, and the right one teleports.
    #[default]
    Both,
}

impl VrMovement {
    pub const ALL: [(&str, VrMovement); 3] = [
        ("Walk", VrMovement::Walk),
        ("Teleport", VrMovement::Teleport),
        ("Both", VrMovement::Both),
    ];
}

/// Whether the stick turns the player smoothly in VR, not in steps.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct SmoothTurning(pub bool);

/// Whether the view in VR is raised to standing height.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct Seated(pub bool);

/// How far the view turns with the mouse, as a multiple of the usual.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct LookSpeed(pub f32);

impl Default for LookSpeed {
    fn default() -> Self {
        LookSpeed(1.0)
    }
}

/// In metres.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct PortalDistances {
    /// How near the player comes to a Portal that sets no `load_distance` before its destination
    /// loads.
    pub load: f32,
    /// How far from the player a Portal they open stands.
    pub opened: f32,
}

impl Default for PortalDistances {
    fn default() -> Self {
        PortalDistances {
            load: 20.0,
            opened: 2.5,
        }
    }
}

/// Whether the Portals people open have a frame.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct PortalFrame(pub bool);

impl Default for PortalFrame {
    fn default() -> Self {
        PortalFrame(true)
    }
}

/// Whether the Portals people open go in a Place's Doorways.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct PortalDoorways(pub bool);

impl Default for PortalDoorways {
    fn default() -> Self {
        PortalDoorways(true)
    }
}

pub struct Settings {
    pub home: String,
    pub start_at_last_place: bool,
    pub enter: EnterOpens,
    /// Whether the last launch in VR found a headset.
    pub vr: bool,
    pub immersive: Immersive,
    pub vr_preview: VrPreview,
    pub vr_movement: VrMovement,
    pub smooth_turning: SmoothTurning,
    pub seated: Seated,
    pub portals: PortalDistances,
    pub portal_frame: PortalFrame,
    pub portal_doorways: PortalDoorways,
    pub panels: PanelSizes,
    pub keybinds: Keybinds,
    pub look_speed: LookSpeed,
    pub chat_folder: ChatFolder,
    pub chat_mode: ChatMode,
    pub chat_expanded: ChatExpanded,
    pub chat_on: ChatOn,
    /// Whether to serve the developer MCP without being launched with it.
    pub external_mcp: bool,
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

    pub fn flag(&mut self, field: &str, value: bool) {
        self.save(field, &value.to_string());
    }

    /// One of an enum's values.
    pub fn choice(&mut self, field: &str, value: &str) {
        self.save(field, value);
    }

    /// Keeps one decimal.
    pub fn number(&mut self, field: &str, value: f32) {
        self.save(field, &format!("{value:.1}"));
    }

    fn save(&mut self, field: &str, value: &str) {
        self.change(|old| with_field(old, field, value));
    }

    /// Goes back to the fields' defaults.
    pub fn forget(&mut self, fields: &[&str]) {
        self.change(|old| without_fields(old, fields));
    }

    fn change(&mut self, change: impl Fn(&str) -> String) {
        if let Some(path) = &self.path {
            self.problem = write(path, change).err();
        }
    }
}

/// Changes the file, and leaves it alone if it's broken or would be.
fn write(path: &Path, change: impl Fn(&str) -> String) -> Result<(), String> {
    // Renaming onto a link would replace the link instead of the file it leads to.
    let path = &path.canonicalize().unwrap_or_else(|_| path.into());
    let old = read_text(path)?;
    parse(path, &old)?;
    let new = change(&old);
    parse(path, &new)?;
    replace(path, &new).map_err(|e| e.to_string())
}

/// Writes a file in one step, so it's never left half written.
pub fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    let written = path.with_added_extension("new");
    std::fs::create_dir_all(path.parent().expect("a file is in a folder"))?;
    std::fs::write(&written, text)?;
    std::fs::rename(&written, path)
}

/// What comes after `field =`, if that's what the line has.
fn value_on<'a>(line: &'a str, field: &str) -> Option<&'a str> {
    let rest = line.trim_start().strip_prefix(field)?;
    rest.trim_start().strip_prefix('=').map(str::trim_start)
}

fn without_fields(text: &str, fields: &[&str]) -> String {
    (text.split_inclusive('\n'))
        .filter(|line| fields.iter().all(|field| value_on(line, field).is_none()))
        .collect()
}

/// `text` with the field's value replaced on its line, or with a line for it added.
fn with_field(text: &str, field: &str, value: &str) -> String {
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        if let Some(old) = value_on(line, field) {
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

/// The settings in `settings.con` in the OS's config folder. Anything unset, or broken, is the
/// default, and the home is then the official one.
pub fn read() -> Settings {
    match crate::folders::config() {
        Some(folder) => read_from(&folder.join("settings.con")),
        None => from_file(defaults(), Path::new("")),
    }
}

/// Whether to start in VR without being asked to. The rest is read once the log is set up, which
/// VR has to be decided before.
pub fn starts_in_vr() -> bool {
    let path = crate::folders::config().map(|folder| folder.join("settings.con"));
    path.is_some_and(|path| {
        let file = read_text(&path).and_then(|text| parse(&path, &text));
        file.is_ok_and(|file| file.vr)
    })
}

fn defaults() -> File {
    parse(Path::new("settings.con"), "").expect("every setting has a default")
}

fn read_from(path: &Path) -> Settings {
    let read = read_text(path).and_then(|text| Ok((parse(path, &text)?, text)));
    let (file, problem) = match read {
        Ok((file, text)) => {
            for field in text.lines().filter_map(unknown) {
                warn!(
                    "{} has a setting this version doesn't: {field}",
                    path.display()
                );
            }
            (file, None)
        }
        Err(e) => {
            error!("couldn't read {}: {e}", path.display());
            (defaults(), Some(e))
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

/// The setting a line sets, if this version doesn't have it. Another version may have saved it.
fn unknown(line: &str) -> Option<&str> {
    let (field, _) = line.split_once('=')?;
    let field = field.trim();
    let named = !field.is_empty() && field.chars().all(|c| c.is_alphanumeric() || c == '_');
    let known = || {
        CLASS
            .lines()
            .any(|l| l.trim().split(':').next() == Some(field))
    };
    (named && !known()).then_some(field)
}

/// Reads the file without the settings `unknown` finds, whose lines stay as empty ones so errors
/// name the right line.
fn parse(path: &Path, text: &str) -> Result<File, String> {
    let lines = text.lines().map(|line| match unknown(line) {
        Some(_) => "",
        None => line,
    });
    let text = lines.collect::<Vec<_>>().join("\n");
    let files = MemFiles(HashMap::from([(
        "settings/settings.check".into(),
        CLASS.into(),
    )]));
    check_serde::from_str_with_class::<File>(
        &files,
        "settings/",
        "settings",
        &path.display().to_string(),
        &text,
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
    let portals = PortalDistances::default();
    let size = |name: &str, width, distance, default: PanelSize| PanelSize {
        width: length(&format!("{name}_width"), width, default.width),
        distance: length(&format!("{name}_distance"), distance, default.distance),
    };
    Settings {
        home,
        start_at_last_place: file.start_at_last_place,
        enter: EnterOpens(file.enter_opens_portals),
        vr: file.vr,
        immersive: Immersive(file.immersive),
        vr_preview: VrPreview(file.vr_preview),
        chat_folder: file
            .chat_folder
            .map_or_else(ChatFolder::default, ChatFolder),
        chat_mode: file.chat_mode,
        chat_expanded: ChatExpanded(file.chat_expanded),
        chat_on: ChatOn(file.ai_chat && cfg!(feature = "agent-chat")),
        external_mcp: file.external_mcp && cfg!(feature = "agent-chat"),
        vr_movement: file.vr_movement,
        smooth_turning: SmoothTurning(file.smooth_turning),
        seated: Seated(file.seated),
        portal_frame: PortalFrame(file.portal_frame),
        portal_doorways: PortalDoorways(file.portal_doorways),
        saving: Saving::default(),
        look_speed: LookSpeed(length("look_speed", file.look_speed, 1.0)),
        keybinds: keybinds(
            [
                file.walk_forward_key,
                file.walk_back_key,
                file.walk_left_key,
                file.walk_right_key,
                file.jump_key,
                file.fly_up_key,
                file.fly_down_key,
                file.fly_key,
                file.noclip_key,
                file.back_key,
                file.forward_key,
                file.reload_key,
                file.address_key,
                file.home_key,
                file.settings_key,
                file.immersive_key,
                file.fullscreen_key,
                file.chat_key,
            ],
            path,
        ),
        portals: PortalDistances {
            load: length(
                "portal_load_distance",
                file.portal_load_distance,
                portals.load,
            ),
            opened: length(
                "opened_portal_distance",
                file.opened_portal_distance,
                portals.opened,
            ),
        },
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

/// The defaults, with what the file sets in place of them.
fn keybinds(set: [Option<String>; Action::ALL.len()], path: &Path) -> Keybinds {
    let read = |action: Action| read_binds(action, set[action as usize].as_ref()?);
    let binds = Keybinds::with(Action::ALL.map(read));
    for (action, text) in Action::ALL.into_iter().zip(&set) {
        let Some(text) = text else { continue };
        if read_binds(action, text) != Some(binds.get(action)) {
            error!(
                "{} in {} can't be used, or another control has it: {text:?}",
                action.field(),
                path.display()
            );
        }
    }
    binds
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
    fn keys_are_the_ones_set_or_the_usual_ones_when_they_cant_be_used() {
        let keys = |text: &str| {
            let binds = settings_from("keys", Some(text)).keybinds;
            [Action::Fly, Action::Noclip].map(|action| binds.text(action))
        };
        assert_eq!(keys(""), ["F", "V"]);
        assert_eq!(
            keys("fly_key = \"g\"\nnoclip_key = \"Ctrl+N\""),
            ["G", "Ctrl+N"]
        );
        for bad in ["W", "FF", ""] {
            let text = format!("fly_key = {bad:?}\nnoclip_key = \"N\"");
            assert_eq!(keys(&text), ["F", "N"], "{bad}");
        }
        assert_eq!(keys("fly_key = \"V\""), ["F", "V"]);
        assert_eq!(
            keys("fly_key = \"Ctrl+,, MouseMiddle\"\nsettings_key = \"P\""),
            ["Ctrl+,, MouseMiddle", "V"]
        );
        // Each has the other's default, or one does.
        for [fly, noclip] in [["V", "F"], ["V", "N"]] {
            let text = format!("fly_key = {fly:?}\nnoclip_key = {noclip:?}");
            assert_eq!(keys(&text), [fly, noclip]);
        }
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
    fn portal_distances_default_unless_set_above_zero() {
        let text = "portal_load_distance = 35.0\nopened_portal_distance = -1.0\n";
        let portals = settings_from("portal-distances", Some(text)).portals;
        let default = PortalDistances::default();
        assert_eq!((portals.load, portals.opened), (35.0, default.opened));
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
    fn the_chats_mode_is_auto_until_another_is_saved() {
        let mut saving = settings_from("chat-mode", None).saving;
        assert_eq!(settings_from("chat-auto", None).chat_mode, ChatMode::Auto);
        for (name, _, mode) in ChatMode::ALL {
            saving.choice("chat_mode", name);
            assert_eq!(saving.problem, None);
            assert_eq!(read_from(saving.path.as_ref().unwrap()).chat_mode, mode);
        }
    }

    #[test]
    fn how_to_move_in_vr_is_saved_and_read_back() {
        let mut saving = settings_from("vr-movement", None).saving;
        assert_eq!(settings_from("vr-both", None).vr_movement, VrMovement::Both);
        for (name, movement) in VrMovement::ALL {
            saving.choice("vr_movement", name);
            assert_eq!(saving.problem, None);
            let read = read_from(saving.path.as_ref().unwrap());
            assert_eq!(read.vr_movement, movement);
        }
    }

    #[test]
    fn forgetting_fields_keeps_the_rest_of_the_file() {
        let text = "// Mine\nhome_key = \"G\"\nhome = \"place://a.com\"\nvr = true";
        let mut saving = settings_from("forget", Some(text)).saving;
        saving.forget(&["home", "vr", "immersive"]);
        assert_eq!(saving.problem, None);
        let text = std::fs::read_to_string(saving.path.unwrap()).unwrap();
        assert_eq!(text, "// Mine\nhome_key = \"G\"\n");
    }

    #[test]
    fn a_setting_from_another_version_is_skipped_and_kept() {
        let text = "newer = \"a = b\"\nvr = true\n";
        let mut settings = settings_from("newer", Some(text));
        assert_eq!(settings.saving.problem, None);
        assert!(settings.vr);
        settings.saving.flag("seated", true);
        assert_eq!(settings.saving.problem, None);
        let saved = std::fs::read_to_string(settings.saving.path.unwrap()).unwrap();
        assert_eq!(saved, format!("{text}seated = true\n"));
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
