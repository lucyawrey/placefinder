use std::time::Duration;

use bevy::app::ScheduleRunnerPlugin;
use bevy::prelude::*;

use super::Server;
use crate::places::Sites;

/// Runs the app without a window, for an agent to try Places in, and serves the developer MCP on its
/// input and output. It ends when its input does.
pub struct HeadlessPlugin;

/// There while the app has no window. Its `Window` only says how large screenshots are.
#[derive(Resource)]
pub struct Headless;

const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);

impl Plugin for HeadlessPlugin {
    fn build(&self, app: &mut App) {
        let tools = app.world().resource::<Server>().tools.clone();
        app.insert_resource(Headless)
            .init_resource::<Sites>()
            .add_plugins(ScheduleRunnerPlugin::run_loop(FRAME));
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let pipes = (tokio::io::stdin(), tokio::io::stdout());
                _ = rmcp::service::serve_directly(tools, pipes, None)
                    .waiting()
                    .await;
            });
            std::process::exit(0);
        });
    }
}
