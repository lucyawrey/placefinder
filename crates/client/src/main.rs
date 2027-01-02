// Bevy systems take many parameters, often long query types.
#![allow(clippy::type_complexity, clippy::too_many_arguments)]
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod added_portals;
mod bookmarks;
mod bookmarks_screen;
mod bridge;
#[cfg(feature = "agent-chat")]
mod chat;
mod choices;
mod controllers;
mod cuts;
mod faces;
mod folders;
mod frame;
mod frames;
mod headset;
mod history;
mod keybinds;
mod keyboard;
mod labels;
mod last_place;
mod loading;
mod log_file;
mod mcp;
mod menu;
mod mouse_capture;
mod nav;
mod occlusion;
mod panels;
mod places;
mod player;
mod portals;
mod reach;
mod ready;
mod recents;
mod reorder;
mod restart;
mod settings;
mod settings_screen;
mod sheets;
mod sky;
mod source;
mod steady;
mod suggestions;
mod teleport;
mod theme;
mod toasts;
mod top_bar;
mod unpack;
mod views;
mod vr;
mod vr_toasts;
mod vr_ui;
#[cfg(test)]
mod waiting;
mod window_mode;

use bevy::asset::AssetMetaCheck;
use bevy::audio::AudioPlugin;
use bevy::gilrs::GilrsPlugin;
use bevy::log::{DEFAULT_FILTER, LogPlugin};
use bevy::prelude::*;
use bevy::window::PresentMode;
use bevy::winit::WinitPlugin;
use bevy_mod_xr::session::XrState;

/// `placefinder [--vr] [--mcp [port]] [--chat <id>] [open <address> | mcp [port] | headless]`. With no command, opens the
/// Placefinder prototype at the home Place, or `open` at the address, in a headset if `--vr` is
/// given, serving the developer MCP if `--mcp` is, and with one of the saved agent chats open if
/// `--chat` is. `mcp` runs the stdio bridge to a client's
/// developer MCP instead. `headless` runs a client without a window that keeps nothing, with its
/// developer MCP on its stdio, for agents to try Places in.
fn main() {
    let launch = parse(std::env::args().skip(1)).unwrap_or_else(|e| {
        #[cfg(all(windows, not(debug_assertions)))]
        attach_console();
        eprintln!("{e}");
        std::process::exit(1);
    });
    let headless = launch == Launch::Headless;
    #[cfg_attr(not(feature = "agent-chat"), expect(unused_variables))]
    let (address, mcp_port, vr, chat) = match launch {
        // Without attaching a console: the agent's pipes are its stdio, and attaching could
        // replace them.
        Launch::Bridge { port, vr } => return bridge::run(port, vr),
        Launch::Client {
            address,
            mcp_port,
            vr,
            chat,
        } => (address, mcp_port, vr || settings::starts_in_vr(), chat),
        Launch::Headless => (None, None, false, None),
    };
    #[cfg(all(windows, not(debug_assertions)))]
    if !headless {
        attach_console();
    }

    let mut app = App::new();
    source::register(&mut app);
    #[cfg(feature = "agent-chat")]
    chat::picture::register(&mut app);
    let has_mcp = mcp_port.is_some() || headless || cfg!(feature = "agent-chat");
    if has_mcp {
        // Before `LogPlugin`, whose `custom_layer` reads it.
        app.init_resource::<mcp::Logs>();
    }
    let plugins = if vr {
        bevy_mod_openxr::add_xr_plugins(DefaultPlugins)
    } else if headless {
        DefaultPlugins
            .build()
            .disable::<WinitPlugin>()
            .disable::<AudioPlugin>()
            .disable::<GilrsPlugin>()
    } else {
        DefaultPlugins.build()
    };
    app.add_plugins(
        plugins
            .set(AssetPlugin {
                meta_check: AssetMetaCheck::Never,
                ..default()
            })
            .set(WindowPlugin {
                // The AppImage's desktop file name, so Wayland desktops show its icon.
                primary_window: Some(Window {
                    name: Some("placefinder".into()),
                    // The headset paces frames; waiting on the monitor's vsync too caps them
                    // at its refresh rate, below the headset's.
                    present_mode: if vr {
                        PresentMode::AutoNoVsync
                    } else {
                        PresentMode::default()
                    },
                    ..frame::window()
                }),
                ..default()
            })
            .set(LogPlugin {
                filter: format!("{DEFAULT_FILTER}rmcp=warn"),
                custom_layer: if headless {
                    mcp::log_layer
                } else {
                    log_file::layers
                },
                ..default()
            }),
    )
    .add_plugins((
        places::PlacesPlugin,
        player::PlayerPlugin,
        history::HistoryPlugin,
        last_place::LastPlacePlugin,
        (
            faces::FacesPlugin,
            portals::PortalsPlugin,
            added_portals::AddedPortalsPlugin,
        ),
        ready::ReadyPlugin,
        loading::LoadingPlugin,
        (views::ViewsPlugin, reach::ReachPlugin),
        labels::LabelsPlugin,
        sky::SkyPlugin,
        top_bar::TopBarPlugin,
        sheets::SheetsPlugin,
        frame::FramePlugin,
        mouse_capture::MouseCapturePlugin,
        ui::UiPlugin,
    ));
    if vr {
        app.add_plugins(vr::VrPlugin);
    }
    app.add_plugins(headset::HeadsetPlugin);
    #[cfg(feature = "agent-chat")]
    if !headless {
        app.add_plugins(chat::ChatPlugin);
    }
    if has_mcp {
        app.add_plugins(mcp::McpPlugin { port: mcp_port });
    }
    if headless {
        app.insert_resource(settings::ChatOn(false))
            .add_plugins(mcp::HeadlessPlugin)
            .run();
        return;
    }
    // After `LogPlugin`, so a broken settings file is logged.
    let mut settings = settings::read();
    if vr {
        let headset = app.world().resource::<XrState>() != &XrState::Unavailable;
        if headset != settings.vr {
            settings.saving.flag("vr", headset);
        }
    }
    app.insert_resource(history::History::read());
    app.insert_resource(bookmarks::Bookmarks::read());
    #[cfg(feature = "agent-chat")]
    app.insert_resource(chat::saved::Chats::read())
        .insert_resource(chat::Reopen(chat));
    app.insert_resource(settings.panels);
    app.insert_resource(settings.portals);
    app.insert_resource(settings.keybinds);
    app.insert_resource(settings.look_speed);
    app.insert_resource(settings.chat_folder);
    app.insert_resource(settings.chat_mode);
    app.insert_resource(settings.chat_expanded);
    app.insert_resource(settings.chat_on);
    if settings.external_mcp {
        app.world_mut().resource_mut::<mcp::Server>().on = true;
    }
    app.insert_resource(settings.saving);
    app.insert_resource(settings.enter);
    app.insert_resource(settings.immersive);
    app.insert_resource(settings.vr_preview);
    app.insert_resource(settings.vr_movement);
    app.insert_resource(settings.smooth_turning);
    app.insert_resource(settings.seated);
    app.insert_resource(settings.portal_frame);
    app.insert_resource(settings.portal_doorways);
    let mut last = last_place::LastPlace::read(settings.start_at_last_place);
    let target = match address {
        Some(address) => {
            last.forget_start();
            address
        }
        None => last.address().unwrap_or_else(|| settings.home.clone()),
    };
    app.insert_resource(last);
    app.insert_resource(settings::Home(settings.home));
    app.world_mut().write_message(places::Travel::to(target));
    let (send, restart) = std::sync::mpsc::channel();
    app.insert_resource(restart::Restart { send, mcp_port });
    app.run();
    if let Ok(args) = restart.try_recv()
        && let Err(e) = restart::start(args)
    {
        eprintln!("couldn't restart: {e}");
    }
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Launch {
    /// The client, at the address or else the home Place, in a headset if `vr`, serving the
    /// developer MCP on `mcp_port` if there is one.
    Client {
        address: Option<String>,
        mcp_port: Option<u16>,
        vr: bool,
        /// The agent's name for the saved chat to open.
        chat: Option<String>,
    },
    /// The stdio bridge to the developer MCP on `port`.
    Bridge { port: u16, vr: bool },
    /// A client without a window.
    Headless,
}

/// Reads the arguments after the program's name. Flags can come anywhere; the first other word
/// is the command.
fn parse(args: impl IntoIterator<Item = String>) -> Result<Launch, String> {
    let mut args = args.into_iter().peekable();
    let (mut mcp_port, mut vr, mut chat, mut words) = (None, false, None, Vec::new());
    while let Some(arg) = args.next() {
        if arg == "--vr" {
            vr = true;
        } else if arg == "--mcp" {
            let port = args.next_if(|a| is_port(a));
            mcp_port = Some(port.map_or(Ok(mcp::PORT), |p| port_number(&p))?);
        } else if arg == "--chat" {
            chat = Some(args.next().ok_or_else(|| unknown(&arg))?);
        } else if arg.starts_with("-psn_") {
            // macOS passes a process serial number on some launches of a downloaded app.
        } else if arg.starts_with("--") {
            return Err(unknown(&arg));
        } else {
            words.push(arg);
        }
    }
    let mut words = words.into_iter();
    let launch = match words.next().as_deref() {
        None => Launch::Client {
            address: None,
            mcp_port,
            vr,
            chat,
        },
        Some("open") => Launch::Client {
            address: Some(
                words
                    .next()
                    .ok_or_else(|| place::Text::open_without_address.get().to_string())?,
            ),
            mcp_port,
            vr,
            chat,
        },
        Some("mcp") => Launch::Bridge {
            port: match words.next() {
                Some(port) if is_port(&port) => port_number(&port)?,
                Some(other) => return Err(unknown(&other)),
                // `placefinder --mcp 7500 mcp` reaches the client that `--mcp 7500` serves.
                None => mcp_port.unwrap_or(mcp::PORT),
            },
            vr,
        },
        Some("headless") => Launch::Headless,
        Some(other) => return Err(unknown(other)),
    };
    match words.next() {
        Some(extra) => Err(unknown(&extra)),
        None => Ok(launch),
    }
}

fn is_port(arg: &str) -> bool {
    !arg.is_empty() && arg.bytes().all(|b| b.is_ascii_digit())
}

fn port_number(port: &str) -> Result<u16, String> {
    port.parse()
        .map_err(|_| place::Text::port_too_large.fill(&[("port", &port)]))
}

fn unknown(argument: &str) -> String {
    place::Text::unknown_argument.fill(&[("argument", &argument)])
}

/// Without a console of its own, the client prints to the terminal it was started from, if any.
#[cfg(all(windows, not(debug_assertions)))]
fn attach_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // Fails when there's no parent terminal, which is fine.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &str) -> Result<Launch, String> {
        parse(args.split_whitespace().map(String::from))
    }

    fn client(address: Option<&str>, mcp_port: Option<u16>) -> Result<Launch, String> {
        Ok(Launch::Client {
            address: address.map(String::from),
            mcp_port,
            vr: false,
            chat: None,
        })
    }

    #[test]
    fn opens_home_or_the_address_given_with_open() {
        assert_eq!(parsed(""), client(None, None));
        assert_eq!(parsed("open places"), client(Some("places"), None));
        assert_eq!(
            parsed("open place://localhost:8080"),
            client(Some("place://localhost:8080"), None)
        );
    }

    #[test]
    fn flags_can_come_before_or_after_the_command() {
        let meadow = client(Some("places/meadow"), Some(mcp::PORT));
        assert_eq!(parsed("--mcp open places/meadow"), meadow);
        assert_eq!(parsed("open places/meadow --mcp"), meadow);
        assert_eq!(
            parsed("open --mcp 7500 places"),
            client(Some("places"), Some(7500))
        );
        assert_eq!(parsed("--mcp 7500"), client(None, Some(7500)));
        let vr = Ok(Launch::Client {
            address: Some("places".into()),
            mcp_port: None,
            vr: true,
            chat: None,
        });
        assert_eq!(parsed("--vr open places"), vr);
        assert_eq!(parsed("open places --vr"), vr);
        assert_eq!(parsed("-psn_0_1234 --vr open places"), vr);
        let chat = Ok(Launch::Client {
            address: Some("places".into()),
            mcp_port: None,
            vr: false,
            chat: Some("a-1".into()),
        });
        assert_eq!(parsed("--chat a-1 open places"), chat);
        assert_eq!(parsed("open places --chat"), Err(unknown("--chat")));
    }

    #[test]
    fn mcp_runs_the_bridge_on_the_port_given() {
        let bridge = |port, vr| Ok(Launch::Bridge { port, vr });
        assert_eq!(parsed("mcp"), bridge(mcp::PORT, false));
        assert_eq!(parsed("mcp 7500"), bridge(7500, false));
        assert_eq!(parsed("--mcp 7600 mcp"), bridge(7600, false));
        assert_eq!(parsed("--vr mcp"), bridge(mcp::PORT, true));
    }

    #[test]
    fn refuses_what_it_doesnt_know() {
        assert_eq!(parsed("places"), Err(unknown("places")));
        assert_eq!(parsed("--fly"), Err(unknown("--fly")));
        assert_eq!(parsed("open a b"), Err(unknown("b")));
        assert_eq!(parsed("mcp here"), Err(unknown("here")));
        assert_eq!(
            parsed("open"),
            Err(place::Text::open_without_address.get().into())
        );
        assert_eq!(
            parsed("mcp 70000"),
            Err(place::Text::port_too_large.fill(&[("port", &"70000")]))
        );
    }
}
