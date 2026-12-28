use std::process::Command;
use std::sync::mpsc::Sender;

use bevy::prelude::*;

/// Closes the app and starts it again in VR, which can only be turned on as it starts.
#[derive(Resource)]
pub struct Restart {
    /// `main` starts the app again with what's sent, once this one has closed.
    pub send: Sender<Vec<String>>,
    pub mcp_port: Option<u16>,
}

impl Restart {
    /// `address` is where to start, or else it's where the app starts by itself.
    pub fn in_vr(&self, address: Option<String>, exit: &mut MessageWriter<AppExit>) {
        let mut args = vec!["--vr".to_string()];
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

pub fn start(args: Vec<String>) -> std::io::Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.args(args);
    // In the same process, so a terminal or an AppImage that's waiting on this one keeps going.
    #[cfg(unix)]
    return Err(std::os::unix::process::CommandExt::exec(&mut command));
    #[cfg(not(unix))]
    command.spawn().map(|_| ())
}
