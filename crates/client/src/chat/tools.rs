//! Gives the agent Placefinder's tools, as two MCP servers over the pipe it already has: one for the
//! person's window, and one for a Placefinder without a window, which starts when it's first used.

use std::collections::HashMap;
use std::process::Stdio;
use std::time::Duration;

use agent_client_protocol::v1::Responder;
use agent_client_protocol::v1::schema::{
    McpError, McpServer, McpServerAcp, MessageMcpRequest, MessageMcpResponse,
};
use place::Text;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::serde_json::{Value, from_str, json, to_value};
use rmcp::service::serve_directly;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::connection::Said;
use crate::mcp::Tools;

pub const WINDOW: &str = "placefinder_window";
const TEST: &str = "placefinder_test";
/// How long the Placefinder without a window stays after its last use.
const IDLE: Duration = Duration::from_secs(300);
/// The tools that only look.
const LOOKING: [&str; 6] = [
    "inspect_scene",
    "list_places",
    "list_ui",
    "read_formats",
    "read_logs",
    "screenshot",
];
/// The tools that take an address, which can carry what the agent read to whoever runs the site.
const GOING: [&str; 2] = ["load_place", "open_portal"];
/// The tools that don't work in the person's window while they're in a headset.
const NOT_IN_HEADSET: [&str; 5] = ["move_player", "walk_to", "press", "scroll", "type_text"];

pub fn servers() -> Vec<McpServer> {
    [WINDOW, TEST]
        .map(|name| McpServer::Acp(McpServerAcp::new(name, name)))
        .into()
}

/// The names of all the tools, for Claude Code not to ask about: the chat does.
pub fn all() -> [String; 2] {
    [WINDOW, TEST].map(|name| format!("mcp__{name}"))
}

/// A step's title with only the short name of the server its tool is from.
pub fn title(title: &str) -> &str {
    title.strip_prefix("placefinder_").unwrap_or(title)
}

/// A tool the agent wants to use, until the chat says whether it may. Dropping it refuses.
#[derive(Debug)]
pub struct Act {
    pub tool: String,
    pub arguments: Value,
    pub in_window: bool,
    reply: oneshot::Sender<Result<(), Text>>,
}

impl Act {
    pub fn allow(self) {
        // It fails only once the agent is gone.
        _ = self.reply.send(Ok(()));
    }

    pub fn works_in_headset(&self) -> bool {
        !self.in_window || !NOT_IN_HEADSET.contains(&self.tool.as_str())
    }

    pub fn refuse_in_headset(self) {
        _ = self.reply.send(Err(Text::mcp_headset));
    }

    /// The address it goes to, if it goes to one.
    pub fn address(&self) -> Option<&str> {
        GOING
            .contains(&self.tool.as_str())
            .then(|| self.arguments["address"].as_str())?
    }
}

type Asked = (MessageMcpRequest, Responder<MessageMcpResponse>);

#[derive(Clone)]
pub struct Served {
    window: mpsc::UnboundedSender<Asked>,
    test: mpsc::UnboundedSender<Asked>,
    say: mpsc::UnboundedSender<Said>,
}

impl Served {
    /// Serves the tools on the runtime it's called in.
    pub fn new(tools: Tools, say: mpsc::UnboundedSender<Said>) -> Self {
        let (window, asked) = mpsc::unbounded_channel();
        tokio::spawn(carry(asked, None, move || {
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            let server = serve_directly(tools.clone(), theirs, None);
            let (from, to) = tokio::io::split(ours);
            Ok(Pipes::new(from, to, server))
        }));
        let (test, asked) = mpsc::unbounded_channel();
        tokio::spawn(carry(asked, Some(IDLE), || {
            // On Linux, `current_exe` names no file once an update has replaced the app's.
            let app = match cfg!(target_os = "linux") {
                true => "/proc/self/exe".into(),
                false => std::env::current_exe()?,
            };
            let mut child = Command::new(app)
                .arg("headless")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            let (to, from) = (child.stdin.take(), child.stdout.take());
            let pipes = from.zip(to).expect("they're piped");
            Ok(Pipes::new(pipes.0, pipes.1, child))
        }));
        Served { window, test, say }
    }

    /// Answers a request of the agent's, once the chat allows it if it does something.
    pub fn answer(&self, request: MessageMcpRequest, responder: Responder<MessageMcpResponse>) {
        let in_window = request.server_id.0.as_ref() == WINDOW;
        let to = if in_window { &self.window } else { &self.test }.clone();
        let named = |name| request.params.as_ref()?.get(name).cloned();
        let tool = named("name").and_then(|name| Some(name.as_str()?.to_string()));
        let tool = tool.filter(|tool| match in_window {
            true => !LOOKING.contains(&tool.as_str()),
            false => GOING.contains(&tool.as_str()),
        });
        let (Some(tool), "tools/call") = (tool, request.method.as_str()) else {
            _ = to.send((request, responder));
            return;
        };
        let (reply, allowed) = oneshot::channel();
        _ = self.say.send(Said::Acts(Act {
            tool,
            arguments: named("arguments").unwrap_or_default(),
            in_window,
            reply,
        }));
        tokio::spawn(async move {
            let why = match allowed.await {
                Ok(Ok(())) => {
                    _ = to.send((request, responder));
                    return;
                }
                Ok(Err(why)) => why,
                Err(_) => Text::mcp_refused,
            };
            let no = ContentBlock::text(why.get());
            let no = to_value(CallToolResult::error(vec![no])).expect("it's JSON");
            _ = responder.respond(MessageMcpResponse::success(no));
        });
    }
}

/// A server's input and output, which last as long as `_server`.
struct Pipes {
    from: Box<dyn AsyncRead + Send + Unpin>,
    to: Box<dyn AsyncWrite + Send + Unpin>,
    _server: Box<dyn Send>,
}

impl Pipes {
    fn new(
        from: impl AsyncRead + Send + Unpin + 'static,
        to: impl AsyncWrite + Send + Unpin + 'static,
        server: impl Send + 'static,
    ) -> Self {
        Pipes {
            from: Box::new(from),
            to: Box::new(to),
            _server: Box::new(server),
        }
    }
}

/// Passes requests on to a server and its answers back. The server starts with the first request,
/// and again with the next one after it ended or was `idle` for that long.
async fn carry(
    mut asked: mpsc::UnboundedReceiver<Asked>,
    idle: Option<Duration>,
    start: impl Fn() -> std::io::Result<Pipes>,
) {
    let failed = |responder: Responder<_>, why: String| {
        const INTERNAL_ERROR: i32 = -32603;
        let error = McpError::new(INTERNAL_ERROR, why);
        _ = responder.respond(MessageMcpResponse::error(error));
    };
    while let Some(first) = asked.recv().await {
        let mut pipes = match start() {
            Ok(pipes) => pipes,
            Err(e) => {
                failed(first.1, e.to_string());
                continue;
            }
        };
        let mut lines = BufReader::new(pipes.from).lines();
        let mut waiting = HashMap::new();
        let mut number = 0u64;
        let mut next = Some(first);
        loop {
            if let Some((request, responder)) = next.take() {
                number += 1;
                waiting.insert(number, responder);
                let message = json!({
                    "jsonrpc": "2.0",
                    "id": number,
                    "method": request.method,
                    "params": request.params.unwrap_or_default(),
                });
                let line = format!("{message}\n");
                if pipes.to.write_all(line.as_bytes()).await.is_err()
                    || pipes.to.flush().await.is_err()
                {
                    break;
                }
            }
            let resting = idle.filter(|_| waiting.is_empty());
            tokio::select! {
                it = asked.recv() => match it {
                    Some(it) => next = Some(it),
                    None => return,
                },
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { break };
                    let mut message: Value = from_str(&line).unwrap_or_default();
                    let id = message["id"].as_u64();
                    let Some(responder) = id.and_then(|id| waiting.remove(&id)) else {
                        continue;
                    };
                    match message["error"].take() {
                        Value::Null => {
                            let result = message["result"].take();
                            _ = responder.respond(MessageMcpResponse::success(result));
                        }
                        error => {
                            let why = error["message"].as_str().unwrap_or_default();
                            failed(responder, why.into());
                        }
                    }
                }
                () = tokio::time::sleep(resting.unwrap_or_default()), if resting.is_some() => break,
            }
        }
        for responder in waiting.into_values() {
            failed(responder, Text::mcp_closed.get().into());
        }
    }
}
