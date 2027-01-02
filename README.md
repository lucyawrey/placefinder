# Placefinder

An experimental new type of web browser for 3D experiences.

## Download

Builds for Linux (x86_64), Windows (x86_64) and macOS (Apple Silicon) are on the [Releases](https://github.com/lucyawrey/placefinder/releases) page. The client comes as an AppImage on Linux, a `.dmg` on macOS and an installer on Windows. The server (`placefinder-server`) is a zip per platform. Both take the same arguments as the `cargo run` commands below.

- **Linux:** the AppImage needs ALSA, xkbcommon and libwayland-client, which most desktops already have. Make it executable (`chmod +x`) and run it.
- **macOS:** the builds aren't signed, so macOS blocks them at first. After dragging Placefinder to Applications, allow it with `xattr -dr com.apple.quarantine /Applications/Placefinder.app` (for the server, `xattr -d com.apple.quarantine placefinder-server` in the unzipped folder).
- **Windows:** the installer isn't signed, so SmartScreen warns about it: choose "More info", then "Run anyway".
- **Logs:** the client writes its log to `~/.local/state/placefinder/placefinder.log` on Linux (under `$XDG_STATE_HOME` if set), `~/Library/Logs/Placefinder/placefinder.log` on macOS and `%LOCALAPPDATA%\Placefinder\logs\placefinder.log` on Windows, replacing it each run.

## Requirements

- [Rust toolchain](https://rust-lang.org/tools/install)

## Build

```
cargo build
```

## Run

Started without a command, the client opens the home Place, by default the example Places hosted at `place://lucyawrey.github.io/placefinder`. To use another home, change it in the settings, which are saved in `settings.con` in the config folder: `~/.config/placefinder/` on Linux, `~/Library/Application Support/Placefinder/` on macOS, `%APPDATA%\Placefinder\` on Windows.

```
cargo run --release -p client
```

Open a Place from a folder directly:

```
cargo run --release -p client -- open places
```

A Place's folder holds its manifest as `place.con`, or as `place.json` instead.

Play in a VR headset with `--vr`, which needs an OpenXR runtime (such as SteamVR, Monado or WiVRn). Without one, the client runs on the desktop. Once a headset is found, later launches use VR without `--vr`, until one finds no headset or the app is restarted on the desktop from its VR settings.

```
cargo run --release -p client -- --vr open places
```

Serve a folder of Places on a small HTTP server, then open one over HTTP:

```
cargo run -p server -- places 8080
cargo run --release -p client -- open place://localhost:8080
```

In the client, click the scene to look around, move with WASD, and press Esc to release the mouse. In a Place that doesn't lock movement, F starts and stops flying, V does the same for flying through walls, and Space and C fly up and down. Alt+Left and Alt+Right (or the mouse's side buttons) go back and forward, Ctrl+R reloads, Ctrl+L goes to the address, Ctrl+, opens the settings, Alt+Home goes Home, and Ctrl+Shift+F switches to immersive mode and back. On macOS these are Cmd+[, Cmd+], Cmd+R, Cmd+L, Cmd+, Cmd+Shift+H and Cmd+Shift+F. The settings list every key and can change most of them. The button beside the settings also switches to immersive mode, which hides the bar at the top; Esc then opens a menu. F11 switches fullscreen on Windows and Linux. Type an address in the bar at the top and press Enter to go there, or Shift+Enter to open a Portal to it, in front of the player or in a Doorway the Place has nearby.

### Developer MCP

`--mcp` serves an MCP server on `127.0.0.1` (port 7414, or the one given after `--mcp`) with tools to load a Place, read the client's logs, inspect the current Place and take a screenshot. An agent can also move the player to a point or walk them there or through a Portal, and list, press, scroll and type in the UI:

```
cargo run --release -p client -- --mcp open places
claude mcp add --transport http placefinder http://127.0.0.1:7414/mcp
```

For an agent that only starts stdio MCP servers, `placefinder mcp [port]` relays its messages to the client's MCP on that port, starting a client at the home Place if none is running. That client stays open after the agent closes:

```
claude mcp add placefinder -- <path to placefinder> mcp
```

On macOS, the path is `Placefinder.app/Contents/MacOS/placefinder`; built from source, it's `target/debug/placefinder`.

### Agent chat

The built-in chat with Claude Code is only in builds with the `agent-chat` feature. It needs Claude Code's adapter, `claude-agent-acp`, which the chat offers to download on Linux and Windows (x86-64) and on macOS (Apple Silicon). It uses an installed adapter or Claude Code if it finds one. On other systems, install the adapter with [Node.js](https://nodejs.org): `npm install -g @agentclientprotocol/claude-agent-acp`.

```sh
cargo run --release -p client --features agent-chat -- open places
```

`PLACEFINDER_CLAUDE_AGENT` names the path of an adapter that isn't in the `PATH`.

## Tests

```
cargo test --workspace
```

## License

All rights reserved. The source is public, but is not licensed for copying or distribution. See [LICENSE](LICENSE). The project is planned to be open-sourced at a later date.

Contributions are currently not accepted.
