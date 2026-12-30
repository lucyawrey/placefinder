use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use bevy::prelude::*;
use rmcp::serde_json::{Value, from_str};

use crate::restart::in_vr;

/// Notices a headset that's connected while the app isn't in VR.
pub struct HeadsetPlugin;

impl Plugin for HeadsetPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Connected>()
            .add_systems(Startup, watch.run_if(not(in_vr)))
            .add_systems(Update, note.run_if(resource_exists::<Watching>));
    }
}

/// Whether a headset is connected, which is only looked for outside VR.
#[derive(Resource, Default)]
pub struct Connected(pub bool);

#[derive(Resource)]
struct Watching(Mutex<Receiver<bool>>);

const CHECK_EVERY: Duration = Duration::from_secs(3);

/// Asks on its own thread, since SteamVR takes about a tenth of a second to answer.
fn watch(mut commands: Commands) {
    let Some(library) = paths_file().and_then(|file| library(&std::fs::read_to_string(file).ok()?))
    else {
        return;
    };
    let (send, answers) = channel();
    std::thread::spawn(move || {
        // SteamVR can be missing for a moment, as while it updates.
        while send.send(is_connected(&library).unwrap_or(false)).is_ok() {
            std::thread::sleep(CHECK_EVERY);
        }
    });
    commands.insert_resource(Watching(Mutex::new(answers)));
}

fn note(watching: Res<Watching>, mut connected: ResMut<Connected>) {
    if let Some(now) = watching.0.lock().unwrap().try_iter().last()
        && now != connected.0
    {
        connected.0 = now;
    }
}

/// The file that says where SteamVR is.
fn paths_file() -> Option<PathBuf> {
    let folder = if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(std::env::home_dir()?.join(".config")))?
    };
    Some(folder.join("openvr/openvrpaths.vrpath"))
}

/// SteamVR's OpenVR library, from what `paths_file` holds.
fn library(paths: &str) -> Option<PathBuf> {
    let paths: Value = from_str(paths).ok()?;
    let runtime = Path::new(paths["runtime"][0].as_str()?);
    Some(runtime.join(match cfg!(windows) {
        true => "bin/win64/openvr_api.dll",
        false => "bin/linux64/libopenvr_api.so",
    }))
}

/// `None` if the library can't be asked.
fn is_connected(library: &Path) -> Option<bool> {
    // SAFETY: OpenVR's header declares it as taking nothing and returning a C++ bool, and it may be
    // called without starting OpenVR.
    unsafe {
        let library = libloading::Library::new(library).ok()?;
        let is_present = library
            .get::<unsafe extern "C" fn() -> bool>(b"VR_IsHmdPresent")
            .ok()?;
        Some(is_present())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_steamvrs_library_and_gives_up_without_one() {
        let found = library(r#"{"runtime": ["/games/SteamVR"], "version": 1}"#).unwrap();
        assert!(found.starts_with("/games/SteamVR/bin"), "{found:?}");
        assert_eq!(is_connected(&found), None);
        for broken in ["", "{}", r#"{"runtime": []}"#] {
            assert_eq!(library(broken), None);
        }
    }
}
