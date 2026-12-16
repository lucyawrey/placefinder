//! `placefinder mcp [port]`: the developer MCP over stdio, for agents that only start stdio
//! servers. Each JSON-RPC message on stdin is posted to the client's HTTP endpoint on the port and
//! its answer written to stdout as one line, starting a client first if none answers.

use std::io::{BufRead, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use place::Text;
use rmcp::serde_json::{Value, json};

/// How long a client the bridge started has to answer on the port.
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// Longer than the client's own 30 seconds, so a slow tool's answer comes from the client.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(40);
/// How much of an answer it can't read the bridge quotes in its error.
const QUOTED: usize = 500;

/// Relays stdin to the client's developer MCP on `port` until stdin closes. A client it starts
/// runs in a headset if `vr`.
pub fn run(port: u16, vr: bool) {
    // Inside an AppImage the executable is on its temporary mount, which goes away when the
    // bridge exits, so a client started from there would lose its files.
    let client = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| std::env::args_os().next().unwrap_or_default().into());
    let bridge = Bridge {
        port,
        vr,
        client,
        starting: Mutex::new(()),
    };
    bridge.relay(std::io::stdin().lock(), std::io::stdout());
}

struct Bridge {
    port: u16,
    vr: bool,
    /// The executable started, with `--mcp <port>`, when no client answers.
    client: PathBuf,
    /// Held while looking for a client and starting one, so requests in parallel start one.
    starting: Mutex<()>,
}

impl Bridge {
    /// Relays each line of `input` on its own thread, so a long `load_place` holds up no other
    /// request, writing each answer to `output` whole. Returns once `input` closes and every
    /// request has its answer.
    fn relay(&self, input: impl BufRead, output: impl Write + Send) {
        let output = Mutex::new(output);
        std::thread::scope(|scope| {
            for line in input.lines() {
                let Ok(message) = line else { break };
                if message.trim().is_empty() {
                    continue;
                }
                let output = &output;
                scope.spawn(move || {
                    if let Some(answer) = self.answer(&message) {
                        let mut output = output.lock().unwrap();
                        // With stdout closed, there's no one left to tell.
                        _ = writeln!(output, "{answer}").and_then(|_| output.flush());
                    }
                });
            }
        });
    }

    /// The line to write for one message: the client's answer, none for a notification, or a
    /// JSON-RPC error.
    fn answer(&self, message: &str) -> Option<String> {
        // A line that isn't JSON may still have been meant as a request, so it gets an error.
        let id = match rmcp::serde_json::from_str::<Value>(message) {
            Ok(message) => message.get("id").cloned(),
            Err(_) => Some(Value::Null),
        };
        match (self.post(message), id) {
            (Ok(answer), _) => answer.map(|a| a.to_string()),
            (Err(error), Some(id)) => Some(
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32603, "message": error },
                })
                .to_string(),
            ),
            // A notification gets no answer, so the error goes to the agent's log.
            (Err(error), None) => {
                eprintln!("{error}");
                None
            }
        }
    }

    /// Posts `message` to the client and returns its answer, `None` for a notification's.
    fn post(&self, message: &str) -> Result<Option<Value>, String> {
        let mut stream = self.connect()?;
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{message}",
            self.port,
            message.len()
        );
        let failed = |e: std::io::Error| Text::bridge_send_failed.fill(&[("error", &e)]);
        stream
            .set_write_timeout(Some(ANSWER_TIMEOUT))
            .map_err(failed)?;
        stream.write_all(request.as_bytes()).map_err(failed)?;
        read_answer(&read_to_end(&mut stream)?)
    }

    /// Connects to the client, starting one if none answers.
    fn connect(&self) -> Result<TcpStream, String> {
        let connect = || TcpStream::connect(("127.0.0.1", self.port)).ok();
        if let Some(stream) = connect() {
            return Ok(stream);
        }
        let _starting = self.starting.lock().unwrap();
        // Another request may have started one while this one waited.
        if let Some(stream) = connect() {
            return Ok(stream);
        }
        let mut child = self.start()?;
        let started = Instant::now();
        loop {
            if let Some(stream) = connect() {
                // Reaped when it exits, which may be after the bridge does.
                std::thread::spawn(move || child.wait());
                return Ok(stream);
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(Text::bridge_start_failed.fill(&[("error", &status)]));
            }
            if started.elapsed() > START_TIMEOUT {
                return Err(Text::bridge_no_client.fill(&[("port", &self.port)]));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Starts a client serving the developer MCP on the port, at the home Place. Its output is
    /// dropped, since stdout carries the MCP messages; it logs to its log file as usual.
    fn start(&self) -> Result<Child, String> {
        let mut command = Command::new(&self.client);
        command
            .args(["--mcp", &self.port.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if self.vr {
            command.arg("--vr");
        }
        spawn_detached(&mut command).map_err(|e| Text::bridge_start_failed.fill(&[("error", &e)]))
    }
}

/// Keeps the client open after the bridge: closing the agent, which ends the bridge and its
/// process group, leaves the client for the next session.
#[cfg(unix)]
fn spawn_detached(command: &mut Command) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt;
    command.process_group(0).spawn()
}

/// Agents started through libuv, such as Claude Code, run their servers in a job object that
/// kills every process in it when the agent closes, so the client breaks away from it. A job
/// that doesn't allow that refuses the start, and the client then starts inside it.
#[cfg(windows)]
fn spawn_detached(command: &mut Command) -> std::io::Result<Child> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    command
        .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
        .or_else(|_| command.creation_flags(flags).spawn())
}

/// Reads the response until the client closes the connection, giving up after
/// `ANSWER_TIMEOUT`, so a client that stops answering can't hang a request.
fn read_to_end(stream: &mut TcpStream) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    let timed_out = || Text::bridge_timed_out.get().to_string();
    let (mut response, mut buffer) = (Vec::new(), [0; 16 * 1024]);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(timed_out());
        }
        stream
            .set_read_timeout(Some(left))
            .map_err(|e| Text::bridge_send_failed.fill(&[("error", &e)]))?;
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(response),
            Ok(read) => response.extend_from_slice(&buffer[..read]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err(timed_out());
            }
            Err(e) => return Err(Text::bridge_send_failed.fill(&[("error", &e)])),
        }
    }
}

/// The JSON-RPC message in an HTTP response: a 200's JSON body, or `None` for a 202, the
/// answer to a notification. Anything else, an SSE stream among it, is an error, since with
/// JSON answers on the client only streams after a tool's own notification, and none sends one.
fn read_answer(response: &[u8]) -> Result<Option<Value>, String> {
    let text = String::from_utf8_lossy(response);
    let unreadable = || {
        let quoted: String = text.chars().take(QUOTED).collect();
        Text::bridge_bad_answer.fill(&[("answer", &quoted)])
    };
    let (head, body) = text.split_once("\r\n\r\n").ok_or_else(unreadable)?;
    match head.split(' ').nth(1) {
        Some("202") => Ok(None),
        Some("200") => rmcp::serde_json::from_str(body)
            .map(Some)
            .map_err(|_| unreadable()),
        _ => Err(unreadable()),
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use bevy::prelude::*;

    use super::*;
    use crate::mcp::tests::mcp_app;
    use crate::places::tests::{current, example};

    /// Relays `messages` through a bridge to the MCP on `port`, which starts `client` if nothing
    /// answers there, running `app` until every request has its answer. Returns the lines
    /// written, in the order written.
    fn relay(app: Option<&mut App>, port: u16, client: &str, messages: &[Value]) -> Vec<Value> {
        let input: String = messages.iter().map(|m| format!("{m}\n")).collect();
        let bridge = Bridge {
            port,
            vr: false,
            client: client.into(),
            starting: Mutex::new(()),
        };
        let relayed = std::thread::spawn(move || {
            let mut output = Vec::new();
            bridge.relay(input.as_bytes(), &mut output);
            output
        });
        if let Some(app) = app {
            let start = Instant::now();
            while !relayed.is_finished() {
                assert!(start.elapsed() < Duration::from_secs(60), "no answer");
                app.update();
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let output = String::from_utf8(relayed.join().unwrap()).unwrap();
        output
            .lines()
            .map(|line| rmcp::serde_json::from_str(line).unwrap())
            .collect()
    }

    fn request(id: u64, method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }

    fn initialize() -> Value {
        request(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" },
            }),
        )
    }

    fn call(id: u64, tool: &str, arguments: Value) -> Value {
        request(
            id,
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        )
    }

    #[test]
    fn relays_each_request_and_its_answer_as_one_line() {
        let (mut app, port) = mcp_app();
        let messages = [
            initialize(),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            call(2, "inspect_scene", json!({})),
        ];
        let mut written = relay(Some(&mut app), port, "unused", &messages);
        // The notification's answer is empty, so it writes nothing.
        assert_eq!(written.len(), 2, "{written:?}");
        written.sort_by_key(|answer| answer["id"].as_u64());
        assert!(
            written[0]["result"]["serverInfo"].is_object(),
            "{written:?}"
        );
        let scene = &written[1]["result"]["structuredContent"];
        assert!(scene["nodes"].is_array(), "{written:?}");
    }

    #[test]
    fn a_long_request_holds_up_no_other() {
        let (mut app, port) = mcp_app();
        let messages = [
            call(1, "load_place", json!({ "address": example("meadow") })),
            request(2, "tools/list", json!({})),
        ];
        let written = relay(Some(&mut app), port, "unused", &messages);
        assert_eq!(written.len(), 2, "{written:?}");
        // The list needs nothing from the app, so its answer comes before the load's.
        assert_eq!(written[0]["id"], 2, "{written:?}");
        assert!(written[0]["result"]["tools"].is_array(), "{written:?}");
        assert_eq!(written[1]["id"], 1);
        let loaded = &written[1]["result"];
        assert_eq!(loaded["content"][0]["text"], current(&app), "{written:?}");
    }

    #[test]
    fn a_client_that_cant_start_answers_with_an_error() {
        // A port nothing listens on.
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let missing = std::env::temp_dir().join("placefinder-bridge-test-no-such-client");
        let written = relay(None, port, &missing.display().to_string(), &[initialize()]);
        assert_eq!(written.len(), 1, "{written:?}");
        assert_eq!(written[0]["id"], 1);
        let message = written[0]["error"]["message"].as_str().unwrap();
        let before_error = place::Text::bridge_start_failed
            .get()
            .split("{error}")
            .next();
        assert!(message.starts_with(before_error.unwrap()), "{message}");
    }

    #[test]
    fn reads_json_answers_and_empty_notification_answers() {
        let json = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"id\":1}";
        assert_eq!(read_answer(json), Ok(Some(json!({ "id": 1 }))));
        assert_eq!(read_answer(b"HTTP/1.1 202 Accepted\r\n\r\n"), Ok(None));
        let stream = b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: {}\n\n";
        assert!(read_answer(stream).is_err());
        assert!(read_answer(b"HTTP/1.1 500 Internal Server Error\r\n\r\n").is_err());
        assert!(read_answer(b"").is_err());
    }
}
