//! The built-in agent chat: runs Claude Code through its adapter, `claude-agent-acp`, and speaks the
//! Agent Client Protocol with it.

use std::path::PathBuf;
use std::thread::JoinHandle;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    CancelNotification, ClientCapabilities, ContentBlock, CreateElicitationRequest,
    CreateElicitationResponse, CurrentModeUpdate, DeleteSessionRequest, ElicitationAction,
    ElicitationCapabilities, ElicitationFormCapabilities, ElicitationMode, ElicitationSchema,
    InitializeRequest, LoadSessionRequest, McpServer, MessageMcpRequest, NewSessionRequest,
    PermissionOptionId, PromptRequest, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, ResumeSessionRequest, SelectedPermissionOutcome, SessionConfigId,
    SessionConfigOption, SessionId, SessionMode, SessionModeId, SessionUpdate,
    SetSessionConfigOptionRequest, SetSessionModeRequest, StopReason,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{
    Agent, Client, ConnectTo, Error, ErrorCode, Handled, UntypedMessage, on_receive_notification,
    on_receive_request,
};
use rmcp::serde_json::{Value, from_value, json};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};

use super::tools::{self, Act, Served};
use crate::mcp::Tools;

/// The mode in place of one that can't be used: files in its folder change freely, and most commands
/// ask first.
const FALLBACK_MODE: &str = "acceptEdits";

/// What people call the agent that `claude` runs.
pub const NAME: &str = "Claude";

/// What an agent is started for.
pub enum Begin {
    New,
    /// To carry on a conversation, after saying again everything that was said in it.
    Load(String),
    /// To carry on a conversation whose messages are still here.
    Resume(String),
    /// Only to delete a conversation.
    Delete(String),
}

#[derive(Debug)]
pub enum Said {
    /// The conversation can go on, under this name and in any of these modes.
    Ready(String, Vec<SessionMode>),
    /// What else can be chosen, such as the model, and what is.
    Options(Vec<SessionConfigOption>),
    Update(SessionUpdate),
    Task(TaskUpdate),
    /// How much of each of the plan's limits is used, in percent.
    Usage(Vec<(String, f64)>),
    Asks(Approval),
    Questions(Form),
    /// The agent wants to use a tool of Placefinder's that does something.
    Acts(Act),
    /// The agent took a message that was added, or gives it back since it has no prompt to add it to.
    Added(Result<(), String>),
    /// The answer to a prompt is complete.
    Done(StopReason),
    /// The prompt wasn't answered, since the person has to sign in first.
    SignedOut,
    /// The prompt wasn't answered, and why.
    Failed(String),
    /// The agent is gone, and why.
    Ended(String),
}

/// News of what the agent runs in the background: the adapter's own addition to the protocol.
#[derive(Debug, Deserialize)]
#[serde(tag = "sessionUpdate", rename_all_fields = "camelCase")]
pub enum TaskUpdate {
    #[serde(rename = "async_task_spawned")]
    Spawned {
        async_task_id: String,
        /// `turn` when it's the agent itself, working without a prompt.
        task_type: String,
        description: String,
    },
    #[serde(rename = "async_task_progress")]
    Progress {
        async_task_id: String,
        description: Option<String>,
    },
    #[serde(rename = "async_task_state_update")]
    State {
        async_task_id: String,
        state: TaskState,
        summary: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Paused,
    Completed,
    Failed,
    Stopped,
}

/// Something the agent may only do once the person allows it. Dropping it refuses, without an answer.
#[derive(Debug)]
pub struct Approval {
    pub request: RequestPermissionRequest,
    responder: Option<Responder<RequestPermissionResponse>>,
}

impl Approval {
    /// Answers with one of the request's options.
    pub fn answer(mut self, option: PermissionOptionId) {
        self.send(RequestPermissionOutcome::Selected(
            SelectedPermissionOutcome::new(option),
        ));
    }

    fn send(&mut self, outcome: RequestPermissionOutcome) {
        if let Some(responder) = self.responder.take() {
            // It fails only once the agent is gone, which `Said::Ended` tells.
            _ = responder.respond(RequestPermissionResponse::new(outcome));
        }
    }
}

impl Drop for Approval {
    fn drop(&mut self) {
        self.send(RequestPermissionOutcome::Cancelled);
    }
}

/// Questions of the agent's. Dropping it cancels them, without an answer.
#[derive(Debug)]
pub struct Form {
    pub message: String,
    pub schema: ElicitationSchema,
    responder: Option<Responder<CreateElicitationResponse>>,
}

impl Form {
    pub fn answer(mut self, action: ElicitationAction) {
        self.send(action);
    }

    fn send(&mut self, action: ElicitationAction) {
        if let Some(responder) = self.responder.take() {
            _ = responder.respond(CreateElicitationResponse::new(action));
        }
    }
}

impl Drop for Form {
    fn drop(&mut self) {
        self.send(ElicitationAction::Cancel);
    }
}

enum Ask {
    Prompt(String),
    Add(String),
    Mode(SessionModeId),
    Option(SessionConfigId, String),
    Stop,
    StopTask(String),
}

/// A conversation with an agent running on its own thread. Dropping it ends the agent, and waits
/// until it and the commands it runs are gone.
pub struct Chat {
    asks: mpsc::UnboundedSender<Ask>,
    said: mpsc::UnboundedReceiver<Said>,
    close: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Chat {
    /// Starts the agent in `folder`, which has to exist. It can also work in the `place` the person
    /// is in.
    pub fn start(
        agent: impl ConnectTo<Client> + 'static,
        folder: PathBuf,
        mode: SessionModeId,
        begin: Begin,
        place: Option<PathBuf>,
        tools: Option<Tools>,
    ) -> Chat {
        let (asks, asked) = mpsc::unbounded_channel();
        let (say, said) = mpsc::unbounded_channel();
        let (close, closed) = oneshot::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            if let Err(e) = runtime.block_on(connect(
                agent,
                folder,
                mode,
                begin,
                place,
                tools,
                asked,
                say.clone(),
                closed,
            )) {
                _ = say.send(Said::Ended(why(&e)));
            }
        });
        Chat {
            asks,
            said,
            close: Some(close),
            thread: Some(thread),
        }
    }

    pub fn prompt(&self, text: impl Into<String>) {
        _ = self.asks.send(Ask::Prompt(text.into()));
    }

    /// Sends a message while the agent works on a prompt. It reads it at its next step.
    pub fn add(&self, text: impl Into<String>) {
        _ = self.asks.send(Ask::Add(text.into()));
    }

    pub fn set_mode(&self, mode: SessionModeId) {
        _ = self.asks.send(Ask::Mode(mode));
    }

    pub fn set_option(&self, option: SessionConfigId, value: String) {
        _ = self.asks.send(Ask::Option(option, value));
    }

    /// Ends the turn that's running, which then says it's done. An approval it waits for has to be
    /// dropped too.
    pub fn stop(&self) {
        _ = self.asks.send(Ask::Stop);
    }

    pub fn stop_task(&self, id: String) {
        _ = self.asks.send(Ask::StopTask(id));
    }

    /// Waits until the agent ends by itself, as after `Begin::Delete`.
    pub fn wait(mut self) {
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }

    /// What the agent said since the last call, one at a time.
    pub fn next(&mut self) -> Option<Said> {
        self.said.try_recv().ok()
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        drop(self.close.take());
        // Closing its input lets the agent end its own commands, which are out of reach once it's
        // killed. The connection gives it at most three seconds.
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

/// What went wrong, in the agent's own words.
fn why(e: &Error) -> String {
    let message = e.message.trim_start_matches("Internal error");
    match (message.trim_start_matches(": "), &e.data) {
        ("", Some(data)) => match data.as_str().or(data["details"].as_str()) {
            Some(details) => details.into(),
            None => data.to_string(),
        },
        ("", None) => e.message.clone(),
        (message, _) => message.into(),
    }
}

/// What a `session/update` says, or nothing if it's of a kind that isn't known here.
fn read_update(params: &Value) -> Option<Said> {
    let update = &params["update"];
    if let Ok(task) = TaskUpdate::deserialize(update) {
        return Some(Said::Task(task));
    }
    // The chat says this itself.
    let text = update["content"]["text"].as_str().unwrap_or_default();
    if text.trim_start().starts_with("> **Task stopped by user:**") {
        return None;
    }
    from_value(update.clone()).ok().map(Said::Update)
}

async fn connect(
    agent: impl ConnectTo<Client> + 'static,
    folder: PathBuf,
    mode: SessionModeId,
    begin: Begin,
    place: Option<PathBuf>,
    tools: Option<Tools>,
    asked: mpsc::UnboundedReceiver<Ask>,
    say: mpsc::UnboundedSender<Said>,
    closed: oneshot::Receiver<()>,
) -> Result<(), Error> {
    let (updates, asks, questions) = (say.clone(), say.clone(), say.clone());
    let tools = tools.map(|tools| Served::new(tools, say.clone()));
    let servers = tools.as_ref().map(|_| tools::servers());
    let servers = servers.unwrap_or_default();
    Client
        .v1()
        .on_receive_notification(
            async move |it: UntypedMessage, to: ConnectionTo<Agent>| {
                if it.method != "session/update" {
                    return Ok(Handled::No {
                        message: (it, to),
                        retry: false,
                    });
                }
                if let Some(said) = read_update(&it.params) {
                    _ = updates.send(said);
                }
                Ok(Handled::Yes)
            },
            on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _| {
                _ = asks.send(Said::Asks(Approval {
                    request,
                    responder: Some(responder),
                }));
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |request: CreateElicitationRequest, responder, _| {
                let ElicitationMode::Form(form) = request.mode else {
                    return responder.respond_with_error(Error::invalid_params());
                };
                _ = questions.send(Said::Questions(Form {
                    message: request.message,
                    schema: form.requested_schema,
                    responder: Some(responder),
                }));
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |request: MessageMcpRequest, responder, _| {
                match &tools {
                    Some(tools) => tools.answer(request, responder),
                    None => responder.respond_with_error(Error::method_not_found())?,
                }
                Ok(())
            },
            on_receive_request!(),
        )
        .connect_with(agent, async move |to| {
            tokio::select! {
                ended = converse(&to, folder, mode, begin, place, servers, asked, say) => ended,
                () = to.incoming_closed() => {
                    Err(Error::internal_error().data("the agent stopped by itself"))
                }
                _ = closed => Ok(()),
            }
        })
        .await
}

/// What the agent is told besides its own instructions.
const GUIDE: &str = "\
You are the agent built into Placefinder, a browser for 3D Places. The person talks to you in a \
chat over the Place they're in.

A Place is a folder with a `place.con` file, and a glTF scene, a `.cml` page, or both. Portals in \
its scene lead to other Places. Call `read_formats` before you write a `place.con` or `.cml` file. \
Unless you're told otherwise, make each new Place in a new folder of its own, directly in your \
working directory.

When they talk about this Place, or about changing something without saying where, they mean the \
one they're in now. `inspect_scene` of `placefinder_window` tells which that is. If it's a folder on \
this computer, you can change it there, wherever your working directory is.

You have two sets of Placefinder's tools, with the same names:
- `placefinder_test` is a separate Placefinder that nobody sees. Try Places there: load the folder \
with `load_place`, look at it with `screenshot`, find problems with `inspect_scene` and \
`read_logs`, walk around, and fix what's wrong before you show it. After changing files, load the \
Place again.
- `placefinder_window` is the person's own window. Look there when they ask about what they see. \
Going somewhere, moving them, pressing and typing there ask the person first, once per chat, and \
they can take over at any time. While they're in a VR headset you can't move them, or press, \
scroll or type there: open a Portal for them to walk through instead. Don't use it to test.

When you've made a Place and it works, open a Portal to it in the person's window with \
`open_portal`, without asking. If they're already in the Place you changed, load it again there \
instead. A new Place has no address on the web: it's opened by its folder's path.";

async fn converse(
    to: &ConnectionTo<Agent>,
    folder: PathBuf,
    mode: SessionModeId,
    begin: Begin,
    place: Option<PathBuf>,
    servers: Vec<McpServer>,
    mut asked: mpsc::UnboundedReceiver<Ask>,
    say: mpsc::UnboundedSender<Said>,
) -> Result<(), Error> {
    // Without forms, Claude can't ask questions.
    let forms = ElicitationCapabilities::new().form(ElicitationFormCapabilities::new());
    // The adapter reports background tasks only to a client that says it's JetBrains' own.
    let tasks = json!({ "air": { "version": 1, "capabilities": ["asyncTasks"] } });
    let able = ClientCapabilities::new()
        .elicitation(forms)
        .meta(json!({ "jetbrains": tasks }).as_object().cloned());
    to.send_request(InitializeRequest::new(ProtocolVersion::V1).client_capabilities(able))
        .block_task()
        .await?;
    // Without this, Claude Code runs the commands that settings in the folder name, and a Place's
    // folder may be someone else's.
    let mut guide = GUIDE.to_string();
    if let Some(place) = &place {
        let place = place.display();
        guide += &format!("\n\nWhen you were started, the person was in the Place at {place}.");
    }
    let places: Vec<PathBuf> = place.into_iter().collect();
    let options = json!({
        "claudeCode": { "options": {
            "settingSources": ["user"],
            "allowedTools": tools::all(),
        } },
        "systemPrompt": { "append": guide },
    });
    let options = options.as_object().cloned();
    let (id, modes, options) = match begin {
        Begin::New => {
            let request = NewSessionRequest::new(folder)
                .mcp_servers(servers)
                .additional_directories(places)
                .meta(options);
            let it = to.send_request(request).block_task().await?;
            (it.session_id, it.modes, it.config_options)
        }
        Begin::Load(id) => {
            let request = LoadSessionRequest::new(id.clone(), folder)
                .mcp_servers(servers)
                .additional_directories(places)
                .meta(options);
            let it = to.send_request(request).block_task().await?;
            (SessionId::new(id), it.modes, it.config_options)
        }
        Begin::Resume(id) => {
            let request = ResumeSessionRequest::new(id.clone(), folder)
                .mcp_servers(servers)
                .additional_directories(places)
                .meta(options);
            let it = to.send_request(request).block_task().await?;
            (SessionId::new(id), it.modes, it.config_options)
        }
        Begin::Delete(id) => {
            let request = DeleteSessionRequest::new(id);
            to.send_request(request).block_task().await?;
            return Ok(());
        }
    };
    let set = SetSessionModeRequest::new(id.clone(), mode);
    // Claude's settings can turn Auto off.
    if to.send_request(set).block_task().await.is_err() {
        to.send_request(SetSessionModeRequest::new(id.clone(), FALLBACK_MODE))
            .block_task()
            .await?;
        let update = CurrentModeUpdate::new(FALLBACK_MODE);
        _ = say.send(Said::Update(SessionUpdate::CurrentModeUpdate(update)));
    }
    let modes = modes.map(|modes| modes.available_modes);
    _ = say.send(Said::Ready(id.to_string(), modes.unwrap_or_default()));
    _ = say.send(Said::Options(options.unwrap_or_default()));
    ask_usage(to, &say)?;
    while let Some(ask) = asked.recv().await {
        match ask {
            Ask::Prompt(text) => {
                let say = say.clone();
                let agent = to.clone();
                to.send_request(PromptRequest::new(
                    id.clone(),
                    vec![ContentBlock::from(text)],
                ))
                .on_receiving_result(async move |answer| {
                    _ = say.send(match answer {
                        Ok(answer) => Said::Done(answer.stop_reason),
                        Err(e) if e.code == ErrorCode::AUTH_REQUIRED => Said::SignedOut,
                        Err(e) => Said::Failed(why(&e)),
                    });
                    ask_usage(&agent, &say)
                })?;
            }
            Ask::Add(text) => {
                let say = say.clone();
                // The adapter's own addition to the protocol.
                to.send_request(UntypedMessage::new(
                    "_session/steering",
                    json!({
                        "sessionId": id,
                        "prompt": [{ "type": "text", "text": text }],
                        "_meta": { "steering": { "idleBehavior": "promptRequired" } },
                    }),
                )?)
                .on_receiving_result(async move |answer| {
                    let taken = answer.is_ok_and(|answer| answer["outcome"] == "injected");
                    _ = say.send(Said::Added(if taken { Ok(()) } else { Err(text) }));
                    Ok(())
                })?;
            }
            Ask::Mode(mode) => {
                to.send_request(SetSessionModeRequest::new(id.clone(), mode))
                    .on_receiving_result(async |_| Ok(()))?;
            }
            Ask::Option(option, value) => {
                let say = say.clone();
                to.send_request(SetSessionConfigOptionRequest::new(
                    id.clone(),
                    option,
                    value.as_str(),
                ))
                .on_receiving_result(async move |answer| {
                    if let Ok(answer) = answer {
                        _ = say.send(Said::Options(answer.config_options));
                    }
                    Ok(())
                })?;
            }
            Ask::Stop => to.send_notification(CancelNotification::new(id.clone()))?,
            Ask::StopTask(task) => {
                to.send_request(UntypedMessage::new(
                    "_session/async_task/stop",
                    json!({ "sessionId": id, "asyncTaskId": task }),
                )?)
                .on_receiving_result(async |_| Ok(()))?;
            }
        }
    }
    Ok(())
}

fn ask_usage(to: &ConnectionTo<Agent>, say: &mpsc::UnboundedSender<Said>) -> Result<(), Error> {
    let say = say.clone();
    to.send_request(UntypedMessage::new("quota/status", json!({}))?)
        .on_receiving_result(async move |answer| {
            // An account without a plan has no limits to say.
            if let Ok(answer) = answer {
                _ = say.send(Said::Usage(limits(&answer)));
            }
            Ok(())
        })
}

fn limits(quota: &Value) -> Vec<(String, f64)> {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let mut limits = Vec::new();
    for pool in list(&quota["pools"]) {
        // The other pools each hold one limit, which only the pool's name tells apart.
        let plan = pool["poolId"] == "plan";
        for meter in list(&pool["meters"]) {
            let label = if plan {
                &meter["label"]
            } else {
                &pool["label"]
            };
            if let (Some(label), Some(used)) = (label.as_str(), meter["usedPercent"].as_f64()) {
                limits.push((label.into(), used));
            }
        }
    }
    limits
}

#[cfg(test)]
pub mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use agent_client_protocol::Channel;
    use agent_client_protocol::v1::schema::{
        ContentChunk, DeleteSessionResponse, InitializeResponse, LoadSessionResponse,
        MessageMcpResponse, NewSessionResponse, PermissionOption, PermissionOptionKind,
        PromptResponse, ResumeSessionResponse, SessionConfigOptionCategory,
        SessionConfigSelectOption, SessionNotification, SetSessionConfigOptionResponse,
        SetSessionModeResponse, ToolCallUpdate, ToolCallUpdateFields,
    };

    use rmcp::serde_json::{Value, from_str, to_value};

    use super::*;
    use crate::chat::claude;
    use crate::chat::tools::WINDOW;

    /// The next thing the agent says.
    fn next(chat: &mut Chat) -> Said {
        wait_for(chat, Duration::from_secs(10))
    }

    fn wait_for(chat: &mut Chat, time: Duration) -> Said {
        let start = Instant::now();
        loop {
            if let Some(said) = chat.next() {
                return said;
            }
            assert!(start.elapsed() < time, "the agent said nothing");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn says(text: &str) -> SessionUpdate {
        SessionUpdate::AgentMessageChunk(ContentChunk::new(text.into()))
    }

    /// A stand-in for Claude Code. It repeats a prompt, except for "run", which asks to run a
    /// command and says what was answered, "ask" and "ask more", which ask questions and do the same,
    /// "wait", which goes on until it's stopped, "task", which starts a task that does, "sign in"
    /// and "limit", which fail, and "quit", which ends it. It takes every message that's added but
    /// "late". "use" and a tool's name and arguments uses it, and says what came out.
    pub fn agent() -> impl ConnectTo<Client> + 'static {
        let (ours, theirs) = Channel::duplex();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            runtime.block_on(serve(ours))
        });
        theirs
    }

    fn models(now: &str) -> Vec<SessionConfigOption> {
        let models = ["big", "small"].map(|id| SessionConfigSelectOption::new(id, id));
        let option =
            SessionConfigOption::select("model", "Model", now.to_string(), models.to_vec());
        vec![option.category(SessionConfigOptionCategory::Model)]
    }

    /// An update that the crate has no type for.
    fn update(update: Value) -> UntypedMessage {
        let params = json!({ "sessionId": "", "update": update });
        UntypedMessage::new("session/update", params).unwrap()
    }

    async fn serve(channel: Channel) {
        let (stop, mut stopped) = mpsc::unbounded_channel();
        let (prompts, mut prompted) = mpsc::unbounded_channel();
        _ = Agent
            .v1()
            .on_receive_request(
                async |it: InitializeRequest, to, _| {
                    to.respond(InitializeResponse::new(it.protocol_version))
                },
                on_receive_request!(),
            )
            .on_receive_request(
                async |it: NewSessionRequest, to, _| {
                    let sources = &it.meta.unwrap()["claudeCode"]["options"]["settingSources"];
                    assert_eq!(sources, &json!(["user"]));
                    static COUNT: AtomicUsize = AtomicUsize::new(0);
                    let name = format!("session {}", COUNT.fetch_add(1, Ordering::Relaxed));
                    to.respond(NewSessionResponse::new(name).config_options(models("big")))
                },
                on_receive_request!(),
            )
            .on_receive_request(
                async |it: LoadSessionRequest, to, client| {
                    if it.session_id.0.as_ref() == "gone" {
                        return to.respond_with_error(Error::invalid_params());
                    }
                    for update in [
                        SessionUpdate::UserMessageChunk(ContentChunk::new("asked".into())),
                        says("said"),
                    ] {
                        let id = it.session_id.clone();
                        client.send_notification(SessionNotification::new(id, update))?;
                    }
                    to.respond(LoadSessionResponse::new())
                },
                on_receive_request!(),
            )
            .on_receive_request(
                async |_: DeleteSessionRequest, to, _| to.respond(DeleteSessionResponse::new()),
                on_receive_request!(),
            )
            .on_receive_request(
                async |_: ResumeSessionRequest, to, _| to.respond(ResumeSessionResponse::new()),
                on_receive_request!(),
            )
            .on_receive_request(
                async |it: SetSessionModeRequest, to, _| match it.mode_id.0.as_ref() {
                    "off" => to.respond_with_error(Error::invalid_params()),
                    _ => to.respond(SetSessionModeResponse::new()),
                },
                on_receive_request!(),
            )
            .on_receive_request(
                async |it: SetSessionConfigOptionRequest, to, _| {
                    let model = it.value.as_value_id().unwrap().to_string();
                    to.respond(SetSessionConfigOptionResponse::new(models(&model)))
                },
                on_receive_request!(),
            )
            .on_receive_request(
                async move |it: PromptRequest, to, _| {
                    _ = prompts.send((it, to));
                    Ok(())
                },
                on_receive_request!(),
            )
            .on_receive_request(
                async |it: UntypedMessage, to, client| {
                    if it.method == "quota/status" {
                        return to.respond_with_error(Error::method_not_found());
                    }
                    if it.method == "_session/async_task/stop" {
                        let task = &it.params["asyncTaskId"];
                        client.send_notification(update(json!({
                            "sessionUpdate": "async_task_state_update",
                            "asyncTaskId": task, "state": "stopped" })))?;
                        client.send_notification(update(json!({
                            "sessionUpdate": "agent_message_chunk", "content": { "type": "text",
                                "text": "\n\n> **Task stopped by user:** bake.\n\n" } })))?;
                        return to.respond(json!({ "stopped": true }));
                    }
                    assert_eq!(it.method, "_session/steering");
                    to.respond(match it.params["prompt"][0]["text"] == "late" {
                        true => json!({ "outcome": "promptRequired" }),
                        false => json!({ "outcome": "injected" }),
                    })
                },
                on_receive_request!(),
            )
            .on_receive_notification(
                async move |_: CancelNotification, _| {
                    _ = stop.send(());
                    Ok(())
                },
                on_receive_notification!(),
            )
            .connect_with(channel, async move |client| {
                while let Some((it, to)) = tokio::select! {
                    it = prompted.recv() => it,
                    () = client.incoming_closed() => None,
                } {
                    let ContentBlock::Text(text) = &it.prompt[0] else {
                        panic!("only text is sent");
                    };
                    let mut said = text.text.clone();
                    let mut reason = StopReason::EndTurn;
                    if let Some(tool) = said.strip_prefix("use ") {
                        let (tool, arguments) = tool.split_once(' ').unwrap();
                        let arguments: Value = from_str(arguments).unwrap();
                        let params = json!({ "name": tool, "arguments": arguments });
                        let request = MessageMcpRequest::new(WINDOW, "1", "tools/call")
                            .params(params.as_object().cloned());
                        let answer = client.send_request(request).block_task().await?;
                        let MessageMcpResponse::Result { result, .. } = answer else {
                            panic!("{answer:?}");
                        };
                        said = result["content"][0]["text"].as_str().unwrap().into();
                    }
                    match said.as_str() {
                        "run" => {
                            let options = [
                                ("yes", PermissionOptionKind::AllowOnce),
                                ("no", PermissionOptionKind::RejectOnce),
                            ];
                            let request = RequestPermissionRequest::new(
                                it.session_id.clone(),
                                ToolCallUpdate::new("call", ToolCallUpdateFields::new()),
                                options
                                    .map(|(id, kind)| PermissionOption::new(id, id, kind))
                                    .into(),
                            );
                            let answer = client.send_request(request).block_task().await?;
                            said = match answer.outcome {
                                RequestPermissionOutcome::Selected(it) => it.option_id.to_string(),
                                _ => "unanswered".into(),
                            };
                        }
                        "ask" | "ask more" => {
                            let mut form = json!({ "type": "object", "properties": {
                                "question_0": { "type": "string", "description": "Which?",
                                    "oneOf": [{ "const": "a", "title": "a" },
                                        { "const": "b", "title": "b", "description": "It's b." }] },
                                "question_0_custom": { "type": "string" },
                                "question_1": { "type": "array", "description": "What else?",
                                    "items": { "anyOf": [{ "const": "c", "title": "c" },
                                        { "const": "d", "title": "d" }] } },
                                "question_1_custom": { "type": "string" },
                            } });
                            if said == "ask more" {
                                form["properties"]["count"] = json!({ "type": "integer" });
                            }
                            let request = from_value(json!({ "mode": "form", "message": "",
                                "sessionId": it.session_id, "requestedSchema": form }));
                            let request: CreateElicitationRequest = request.unwrap();
                            let answer = client.send_request(request).block_task().await?;
                            said = to_value(answer.action).unwrap().to_string();
                        }
                        "wait" => {
                            stopped.recv().await;
                            reason = StopReason::Cancelled;
                        }
                        "task" => {
                            client.send_notification(update(json!({
                                "sessionUpdate": "not_known_yet" })))?;
                            client.send_notification(update(json!({
                                "sessionUpdate": "async_task_spawned", "asyncTaskId": "1",
                                "name": "bake", "taskType": "shell", "description": "bake" })))?;
                        }
                        "sign in" => {
                            to.respond_with_error(Error::auth_required())?;
                            continue;
                        }
                        "limit" => {
                            to.respond_with_error(Error::new(-32603, "Internal error: limit"))?;
                            continue;
                        }
                        "quit" => return Ok(()),
                        _ => {}
                    }
                    client
                        .send_notification(SessionNotification::new(it.session_id, says(&said)))?;
                    to.respond(PromptResponse::new(reason))?;
                }
                Ok(())
            })
            .await;
    }

    /// A chat with the stand-in, ready for a prompt.
    fn chat() -> Chat {
        let mut chat = Chat::start(
            agent(),
            std::env::temp_dir(),
            FALLBACK_MODE.into(),
            Begin::New,
            None,
            None,
        );
        assert!(matches!(next(&mut chat), Said::Ready(..)));
        assert!(matches!(next(&mut chat), Said::Options(_)));
        chat
    }

    #[test]
    fn each_limit_goes_by_the_name_that_tells_it_apart() {
        let quota = json!({ "pools": [
            { "poolId": "plan", "label": "Plan usage", "meters": [
                { "label": "5-hour limit", "usedPercent": 12.5 },
                { "label": "Weekly limit" },
            ] },
            { "poolId": "seven_day_opus", "label": "Opus weekly", "meters": [
                { "label": "Weekly limit", "usedPercent": 40 },
            ] },
        ] });
        let expected = [("5-hour limit".into(), 12.5), ("Opus weekly".into(), 40.0)];
        assert_eq!(limits(&quota), expected);
    }

    #[test]
    fn a_mode_that_cant_be_used_is_replaced() {
        let folder = std::env::temp_dir();
        let mut chat = Chat::start(agent(), folder, "off".into(), Begin::New, None, None);
        let Said::Update(SessionUpdate::CurrentModeUpdate(now)) = next(&mut chat) else {
            panic!("the agent says which mode it's in");
        };
        assert_eq!(now.current_mode_id.0.as_ref(), FALLBACK_MODE);
        assert!(matches!(next(&mut chat), Said::Ready(..)));
    }

    #[test]
    fn a_model_that_was_picked_is_the_one_in_use() {
        let mut chat = chat();
        chat.set_option("model".into(), "small".into());
        let Said::Options(options) = next(&mut chat) else {
            panic!("the agent says what's in use");
        };
        assert_eq!(options, models("small"));
    }

    /// Checks that the turn ends with the agent having said `text`.
    fn answers(chat: &mut Chat, text: &str, reason: StopReason) {
        let said = next(chat);
        assert!(
            matches!(&said, Said::Update(it) if *it == says(text)),
            "{said:?}"
        );
        let said = next(chat);
        assert!(matches!(&said, Said::Done(it) if *it == reason), "{said:?}");
    }

    #[test]
    fn answers_one_prompt_after_another() {
        let mut chat = chat();
        for text in ["hello", "again"] {
            chat.prompt(text);
            answers(&mut chat, text, StopReason::EndTurn);
        }
    }

    #[test]
    fn an_approval_waits_for_the_answer_and_dropping_it_refuses() {
        let mut chat = chat();
        for (option, said) in [
            (Some("yes"), "yes"),
            (Some("no"), "no"),
            (None, "unanswered"),
        ] {
            chat.prompt("run");
            let Said::Asks(approval) = next(&mut chat) else {
                panic!("it didn't ask");
            };
            std::thread::sleep(Duration::from_millis(50));
            assert!(chat.next().is_none());
            match option {
                Some(option) => approval.answer(option.into()),
                None => drop(approval),
            }
            answers(&mut chat, said, StopReason::EndTurn);
        }
    }

    #[test]
    fn stopping_ends_the_turn_and_not_the_chat() {
        let mut chat = chat();
        chat.prompt("wait");
        chat.stop();
        answers(&mut chat, "wait", StopReason::Cancelled);
        chat.prompt("hello");
        answers(&mut chat, "hello", StopReason::EndTurn);
    }

    #[test]
    fn a_failed_prompt_leaves_the_chat_going() {
        let mut chat = chat();
        chat.prompt("sign in");
        assert!(matches!(next(&mut chat), Said::SignedOut));
        chat.prompt("limit");
        assert!(matches!(next(&mut chat), Said::Failed(e) if e == "limit"));
        chat.prompt("hello");
        answers(&mut chat, "hello", StopReason::EndTurn);
    }

    #[test]
    fn says_when_the_agent_is_gone() {
        let mut chat = chat();
        chat.prompt("quit");
        let said = [next(&mut chat), next(&mut chat)];
        let [Said::Failed(_), Said::Ended(why)] = &said else {
            panic!("{said:?}");
        };
        assert!(why.contains("stopped by itself"));
    }

    #[test]
    fn says_when_the_agent_is_missing() {
        let mut chat = Chat::start(
            claude::agent_at("no/such/agent".into()),
            std::env::temp_dir(),
            FALLBACK_MODE.into(),
            Begin::New,
            None,
            None,
        );
        assert!(matches!(next(&mut chat), Said::Ended(_)));
    }

    #[cfg(unix)]
    #[test]
    fn dropping_the_chat_ends_the_agent_and_what_it_started() {
        use agent_client_protocol::{AcpAgent, AcpAgentConfig};

        let folder = std::env::temp_dir().join(format!("placefinder-chat-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let started = folder.join("started");
        // It never answers, and ends once its input closes, but its child wouldn't.
        let script = format!(
            "sleep 60 & echo $! > '{}'; cat > /dev/null",
            started.display()
        );
        let agent = AcpAgent::new(AcpAgentConfig::new("sh").args(["-c", &script]));
        let chat = Chat::start(
            agent,
            folder.clone(),
            FALLBACK_MODE.into(),
            Begin::New,
            None,
            None,
        );
        let start = Instant::now();
        let child = loop {
            let text = std::fs::read_to_string(&started).unwrap_or_default();
            if text.ends_with('\n') {
                break text.trim().to_string();
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        };
        let runs = || {
            let mut ps = std::process::Command::new("ps");
            let state = ps
                .args(["-o", "stat=", "-p", &child])
                .output()
                .unwrap()
                .stdout;
            // One that ended stays listed as Z until its parent looks.
            !state.is_empty() && !state.starts_with(b"Z")
        };
        assert!(runs());
        drop(chat);
        assert!(!runs());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Talks to the real Claude Code, as whoever is signed in to it on this computer, and uses a
    /// little of their plan:
    /// `cargo test -p client --features agent-chat real_claude -- --ignored --nocapture`
    #[test]
    #[ignore = "needs Claude Code, signed in"]
    fn talks_to_the_real_claude() {
        let folder = std::env::temp_dir().join("placefinder-real-claude");
        std::fs::create_dir_all(&folder).unwrap();
        let mut chat = Chat::start(
            claude::agent().expect("claude-agent-acp"),
            folder.clone(),
            FALLBACK_MODE.into(),
            Begin::New,
            None,
            None,
        );
        let long = Duration::from_secs(120);
        // Its list of commands can come first.
        let said = loop {
            match wait_for(&mut chat, long) {
                Said::Update(_) => {}
                said => break said,
            }
        };
        assert!(matches!(said, Said::Ready(..)), "{said:?}");
        // Goes on until the turn is done, answering each approval with the first option of a kind.
        let finish = |chat: &mut Chat, kind: PermissionOptionKind| {
            let mut asked = 0;
            loop {
                match wait_for(chat, long) {
                    Said::Update(it) => println!("{it:?}"),
                    Said::Options(it) => println!("{it:?}"),
                    Said::Asks(approval) => {
                        println!("asks: {:?}", approval.request);
                        asked += 1;
                        let options = &approval.request.options;
                        let option = options.iter().find(|o| o.kind == kind).unwrap();
                        let option = option.option_id.clone();
                        approval.answer(option);
                    }
                    Said::Done(reason) => return (asked, reason),
                    said => panic!("{said:?}"),
                }
            }
        };
        let run = "Run exactly this shell command and nothing else, once: ";
        for (file, kind) in [
            ("denied", PermissionOptionKind::RejectOnce),
            ("allowed", PermissionOptionKind::AllowOnce),
        ] {
            let path = folder.join(file);
            _ = std::fs::remove_file(&path);
            chat.prompt(format!("{run}`node -e \"fs.writeFileSync('{file}', '')\"`"));
            let (asked, _) = finish(&mut chat, kind);
            assert!(asked > 0, "it didn't ask before the command");
            assert_eq!(path.exists(), file == "allowed");
        }
        chat.prompt("Count from 1 to 2000 in words, without any tools.");
        std::thread::sleep(Duration::from_secs(5));
        chat.stop();
        let (_, reason) = finish(&mut chat, PermissionOptionKind::RejectOnce);
        assert_eq!(reason, StopReason::Cancelled);
        drop(chat);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
