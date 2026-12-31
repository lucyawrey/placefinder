use std::process::Command;
use std::sync::mpsc::Sender;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_mod_xr::session::XrState;
use ui::IconName;

use crate::headset::Connected;

/// Closes the app and starts it again, since VR can only be turned on or off as it starts.
#[derive(Resource)]
pub struct Restart {
    /// `main` starts the app again with what's sent, once this one has closed.
    pub send: Sender<Vec<String>>,
    pub mcp_port: Option<u16>,
}

impl Restart {
    /// `address` is where to start, or else it's where the app starts by itself.
    pub fn restart(&self, vr: bool, address: Option<String>, exit: &mut MessageWriter<AppExit>) {
        let mut args = Vec::new();
        if vr {
            args.push("--vr".to_string());
        }
        if let Some(port) = self.mcp_port {
            args.extend(["--mcp".into(), port.to_string()]);
        }
        if let Some(address) = address {
            args.extend(["open".into(), address]);
        }
        // `main` holds the other end for as long as the app runs.
        _ = self.send.send(args);
        exit.write(AppExit::Success);
    }
}

/// Whether the app started in VR and found a headset, in use or not.
pub fn in_vr(headset: Option<Res<XrState>>) -> bool {
    headset.is_some_and(|state| *state != XrState::Unavailable)
}

/// What the button that restarts in or out of VR does now.
#[derive(SystemParam)]
pub struct SwitchVr<'w> {
    headset: Option<Res<'w, XrState>>,
    connected: Option<Res<'w, Connected>>,
}

impl SwitchVr<'_> {
    pub fn leaves(&self) -> bool {
        in_vr(self.headset.as_ref().map(Res::clone))
    }

    pub fn shows(&self) -> bool {
        self.leaves() || self.connected.as_ref().is_some_and(|c| c.0)
    }

    pub fn icon(&self) -> IconName {
        match self.leaves() {
            true => IconName::Monitor,
            false => IconName::RectangleGoggles,
        }
    }
}

pub fn start(args: Vec<String>) -> std::io::Result<()> {
    let app = std::env::current_exe()?;
    // What Linux adds once an update has replaced the app's file.
    let app = match app.to_string_lossy().strip_suffix(" (deleted)") {
        Some(updated) => updated.into(),
        None => app,
    };
    let mut command = Command::new(app);
    command.args(args);
    // In the same process, so a terminal or an AppImage that's waiting on this one keeps going.
    #[cfg(unix)]
    return Err(std::os::unix::process::CommandExt::exec(&mut command));
    #[cfg(not(unix))]
    command.spawn().map(|_| ())
}
