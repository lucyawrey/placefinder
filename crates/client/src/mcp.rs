mod hands;
mod headless;
mod moves;
mod scene;
mod screenshot;

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::Engine;
use bevy::ecs::system::SystemParam;
use bevy::log::BoxedLayer;
use bevy::log::tracing::field::{Field, Visit};
use bevy::log::tracing::{Event, Subscriber};
use bevy::log::tracing_subscriber::Layer;
use bevy::log::tracing_subscriber::layer::Context;
use bevy::prelude::*;
use bevy::winit::WinitSettings;
use place::{Address, Text};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::JsonSchema;
use rmcp::serde::Deserialize;
use rmcp::serde_json::{Value, json};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{tool, tool_router};
use tokio::sync::oneshot;

use crate::added_portals::{OpenPortal, Opened};
use crate::bookmarks::Bookmarks;
use crate::history::{History, Named};
use crate::loading::Loading;
use crate::places::{DropPlaces, Sites, Status, Travel, Traveling};
use crate::portals::Portal;
use crate::settings::Home;
pub use hands::Hands;
use hands::HandsPlugin;
pub use headless::{Headless, HeadlessPlugin};
use moves::{MovesPlugin, Target};
use scene::Scene;
use screenshot::View;

pub const PORT: u16 = 7414;
const KEPT_LINES: usize = 1000;
const TIMEOUT: Duration = Duration::from_secs(30);

/// Serves the developer MCP on `127.0.0.1` while `Server` is on.
pub struct McpPlugin {
    /// The port to serve it on from the start; 0 picks a free one. `None` leaves it off.
    pub port: Option<u16>,
}

/// The developer MCP's server.
#[derive(Resource)]
pub struct Server {
    pub on: bool,
    /// Why it couldn't start last.
    pub problem: Option<String>,
    port: u16,
    tools: Tools,
    running: Option<Running>,
}

struct Running {
    port: u16,
    stop: oneshot::Sender<()>,
    thread: JoinHandle<()>,
    /// How the app ran without an agent.
    before: WinitSettings,
}

impl Server {
    /// Where agents reach it while it runs.
    pub fn address(&self) -> Option<String> {
        let port = self.running.as_ref()?.port;
        Some(format!("http://127.0.0.1:{port}/mcp"))
    }

    /// The tools for the chat's own agent, which leave the app's own UI alone.
    #[cfg(feature = "agent-chat")]
    pub fn for_chat(&self) -> Tools {
        Tools {
            chat: true,
            ..self.tools.clone()
        }
    }

    fn start(&mut self, winit: &mut WinitSettings) -> Result<(), String> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", self.port))
            .and_then(|l| l.set_nonblocking(true).map(|_| l))
            .map_err(|e| {
                let slots: [(&str, &dyn std::fmt::Display); 2] =
                    [("port", &self.port), ("error", &e)];
                Text::mcp_listen_failed.fill(&slots)
            })?;
        let port = listener.local_addr().unwrap().port();
        let (stop, stopped) = oneshot::channel();
        let tools = self.tools.clone();
        let thread = std::thread::spawn(move || serve_http(listener, port, tools, stopped));
        // Agents drive the client from another window, so it keeps running unfocused.
        let before = std::mem::replace(winit, WinitSettings::continuous());
        self.running = Some(Running {
            port,
            stop,
            thread,
            before,
        });
        info!("serving the developer MCP at http://127.0.0.1:{port}/mcp");
        Ok(())
    }
}

/// Starts or stops the server when it's turned on or off.
fn serve(mut server: ResMut<Server>, mut winit: ResMut<WinitSettings>) {
    if server.on == server.running.is_some() {
        return;
    }
    if let Some(running) = server.running.take() {
        _ = running.stop.send(());
        // Its port is free again once it ends.
        _ = running.thread.join();
        *winit = running.before;
    } else {
        server.problem = server.start(&mut winit).err();
        server.on = server.problem.is_none();
    }
}

impl Plugin for McpPlugin {
    fn build(&self, app: &mut App) {
        let tools = Tools {
            requests: channel(app),
            moves: channel(app),
            hands: channel(app),
            chat: false,
            logs: app.world_mut().get_resource_or_init::<Logs>().clone(),
        };
        let mut server = Server {
            on: self.port.is_some(),
            problem: None,
            port: self.port.unwrap_or(PORT),
            tools,
            running: None,
        };
        let mut winit = app.world_mut().get_resource_or_init::<WinitSettings>();
        // A taken port stops a client launched with the MCP, instead of failing silently.
        if server.on
            && let Err(e) = server.start(&mut winit)
        {
            eprintln!("{e}");
            std::process::exit(1);
        }
        app.insert_resource(server)
            .add_plugins((MovesPlugin, HandsPlugin))
            .add_systems(Update, (serve, answer.before(Traveling)));
    }
}

/// Puts an `Inbox` in the app and returns what sends to it.
fn channel<T: Send + 'static>(app: &mut App) -> mpsc::Sender<T> {
    let (sender, inbox) = mpsc::channel();
    app.insert_resource(Inbox(Mutex::new(inbox)));
    sender
}

fn serve_http(
    listener: std::net::TcpListener,
    port: u16,
    tools: Tools,
    stopped: oneshot::Receiver<()>,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut config = StreamableHttpServerConfig::default();
        config.legacy_session_mode = false;
        config.json_response = true;
        let config = config.with_allowed_origins([
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ]);
        let service = StreamableHttpService::<Tools, LocalSessionManager>::new(
            move || Ok(tools.clone()),
            Default::default(),
            config,
        );
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let served = axum::serve(listener, axum::Router::new().nest_service("/mcp", service));
        tokio::select! {
            ended = served => ended.unwrap(),
            _ = stopped => {}
        }
    });
}

/// Where a tool's answer goes, or why it couldn't do what was asked.
type Reply<T> = oneshot::Sender<Result<T, String>>;

enum Request {
    Load(String, Reply<String>),
    Portal(String, Reply<String>),
    Drop(Reply<Value>),
    Places(Reply<Value>),
    Inspect(Reply<Value>),
    Screenshot(Shot),
}

/// A screenshot someone waits for.
pub struct Shot {
    /// Whether to leave out the chat, while it's open.
    chat: bool,
    reply: Reply<Vec<u8>>,
}

#[derive(Resource)]
struct Inbox<T: Send + 'static>(Mutex<mpsc::Receiver<T>>);

#[derive(Clone)]
pub struct Tools {
    requests: mpsc::Sender<Request>,
    moves: mpsc::Sender<(moves::Request, Reply<Value>)>,
    hands: mpsc::Sender<hands::Asked>,
    /// Whether they're for the chat's own agent.
    chat: bool,
    logs: Logs,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
struct AnAddress {
    /// A Place's absolute folder path, a `.con` or `.json` manifest path, or a `place://` address.
    address: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
struct ReadLogs {
    /// Only return lines numbered after this one: the `last` of a previous call.
    since: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
struct MovePlayer {
    /// Where to put the player's feet: x, y, z in metres in world space, y up.
    position: Option<[f32; 3]>,
    /// The point to turn the player's eyes toward, which are 1.6 metres above their feet.
    look_at: Option<[f32; 3]>,
    /// Whether the player flies: true starts it, false drops them, and null changes nothing. Flying,
    /// they stay where they are, even inside something, until they move.
    fly: Option<bool>,
    /// Whether to do it even if the Place's `movement` has a `lock`, which otherwise refuses
    /// `position` and starting to fly. Visitors can't.
    #[serde(default)]
    ignore_lock: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
struct WalkTo {
    /// The point to walk to: x, y, z in metres in world space. Its height doesn't matter.
    position: Option<[f32; 3]>,
    /// The Portal to walk through: its name, or its index in `inspect_scene`'s `portals`.
    portal: Option<WhichPortal>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde", untagged)]
#[schemars(crate = "rmcp::schemars")]
enum WhichPortal {
    Number(usize),
    Name(String),
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
struct Press {
    /// In a screenshot's pixels, from its left edge.
    x: f32,
    /// In a screenshot's pixels, from its top edge.
    y: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
struct Scroll {
    /// In a screenshot's pixels, from its left edge.
    x: f32,
    /// In a screenshot's pixels, from its top edge.
    y: f32,
    /// How many pixels further down to scroll, or up if it's negative.
    by: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
struct TypeText {
    /// Replaces what the text input holds.
    text: String,
    /// Whether to press Enter afterward.
    #[serde(default)]
    submit: bool,
}

#[tool_router(server_handler)]
impl Tools {
    #[tool(
        description = "Travel to a Place and wait until it has loaded and can be seen. Returns the Place's address, or why it failed to load; on failure the current Place stays. The current Place's own address loads it again from its files around the player, who stays where they are, and so do the Places its Portals lead to. A Place opened from a folder does that by itself when one of its files is saved."
    )]
    async fn load_place(
        &self,
        Parameters(AnAddress { address }): Parameters<AnAddress>,
    ) -> CallToolResult {
        match self
            .ask(&self.requests, |reply| Request::Load(address, reply))
            .await
        {
            Ok(address) => CallToolResult::success(vec![ContentBlock::text(address)]),
            Err(e) => failure(e),
        }
    }

    #[tool(
        description = "Open a Portal to a Place in front of the player, who can look through it and walk in. It replaces the last one opened this way. Returns the Place's address, or why there's no Portal, such as no room for one. Doesn't wait for the Place to load: `inspect_scene` tells how that goes."
    )]
    async fn open_portal(
        &self,
        Parameters(AnAddress { address }): Parameters<AnAddress>,
    ) -> CallToolResult {
        match self
            .ask(&self.requests, |reply| Request::Portal(address, reply))
            .await
        {
            Ok(address) => CallToolResult::success(vec![ContentBlock::text(address)]),
            Err(e) => failure(e),
        }
    }

    #[tool(
        description = "Drop every Place that's loaded beside the current one, so each loads again from its files when it's next near or visited."
    )]
    async fn drop_loaded_places(&self) -> CallToolResult {
        structured(self.ask(&self.requests, Request::Drop).await)
    }

    #[tool(
        description = "List the Places the person knows, each with its address and name: `home`, their `bookmarks` in their own order, and the `recent` ones, latest first. There's no wider directory of Places."
    )]
    async fn list_places(&self) -> CallToolResult {
        structured(self.ask(&self.requests, Request::Places).await)
    }

    #[tool(
        description = "Read the schemas of the files a Place is made of, for the version of Placefinder that's running: `place.con`, and the `.cml` file of a page. Read them before writing either."
    )]
    async fn read_formats(&self) -> CallToolResult {
        let place = include_str!("../../place/src/place.check");
        let page = include_str!("../../ui/src/ui.check");
        let theme = include_str!("../../ui/src/theme.check");
        let text = format!("# place.con\n{place}\n# A page's .cml\n{page}\n# Its theme\n{theme}");
        CallToolResult::success(vec![ContentBlock::text(text)])
    }

    #[tool(
        description = "Read the client's recent log lines (the last 1000 are kept), oldest first, each with a number. Pass `since` to get only newer lines."
    )]
    async fn read_logs(
        &self,
        Parameters(ReadLogs { since }): Parameters<ReadLogs>,
    ) -> CallToolResult {
        let lines = self.logs.0.lock().unwrap();
        let kept: Vec<Value> = lines
            .kept
            .iter()
            .filter(|(number, _)| since.is_none_or(|since| *number > since))
            .map(|(number, text)| json!({ "number": number, "text": text }))
            .collect();
        CallToolResult::structured(json!({ "lines": kept, "last": lines.next - 1 }))
    }

    #[tool(
        description = "Describe the current Place: its address and manifest; the named nodes of its scene with their world transforms (rotation as an x, y, z, w quaternion), each one's parent (its index in the list, or null) and the world-space box around its meshes (null without any); its Portals, with the center of each, how far it is from the player, its state (open, loading, failed, too_far_to_load, never_opens or bad_target) and whether walking into it goes through now; and the player's position (at their feet), facing direction and mode (walking, flying, or noclip, which is flying through everything). The manifest's `parts` go by the names of objects, not by those of the meshes under them (named mesh or mesh.material) or of the whole glTF scene at the top. Lengths are in metres. `loading` says whether the loading screen is up, and `error` why the last travel failed. Address and manifest are null when no Place is loaded."
    )]
    async fn inspect_scene(&self) -> CallToolResult {
        structured(self.ask(&self.requests, Request::Inspect).await)
    }

    #[tool(
        description = "Take a screenshot of the client's window (the player's view, with the address bar and any UI) as a PNG image."
    )]
    async fn screenshot(&self) -> CallToolResult {
        let shot = |reply| {
            let chat = self.chat;
            Request::Screenshot(Shot { chat, reply })
        };
        match self.ask(&self.requests, shot).await {
            Ok(png) => CallToolResult::success(vec![ContentBlock::image(
                base64::engine::general_purpose::STANDARD.encode(png),
                "image/png",
            )]),
            Err(e) => failure(e),
        }
    }

    #[tool(
        description = "Put the player's feet at a point, turn their eyes toward a point, start or stop them flying, or any of these, at once and without checking for walls. Put in the air, they fall unless they fly. Doesn't go through Portals. Returns where the player is."
    )]
    async fn move_player(
        &self,
        Parameters(MovePlayer {
            position,
            look_at,
            fly,
            ignore_lock,
        }): Parameters<MovePlayer>,
    ) -> CallToolResult {
        if position.is_none() && look_at.is_none() && fly.is_none() {
            return failure(Text::mcp_move_nowhere.get().into());
        }
        let points = position.map(reachable).transpose();
        match points.and_then(|p| Ok((p, look_at.map(reachable).transpose()?))) {
            Ok((position, look_at)) => {
                self.moves(moves::Request::Move {
                    position,
                    look_at,
                    fly,
                    ignore_lock,
                })
                .await
            }
            Err(e) => failure(e),
        }
    }

    #[tool(
        description = "Walk the player in a straight line to a point or through a Portal, as if with the keys: they stop flying, walls stop them, they climb steps and fall off edges. Give either `position` or `portal`. Waits in front of a Portal until it lets them through. Returns where the player is, in which Place, and why they `stopped`: arrived (within 20 cm across the ground), went_through_portal, passed_portal (walked past where the Portal is without going through), travel_failed (with the `error`), blocked (no longer getting nearer), player_took_over, moved (another travel or `move_player` moved them), replaced (by another walk) or out_of_time (after 25 seconds)."
    )]
    async fn walk_to(
        &self,
        Parameters(WalkTo { position, portal }): Parameters<WalkTo>,
    ) -> CallToolResult {
        let target = match (position, portal) {
            (Some(position), None) => match reachable(position) {
                Ok(point) => Target::Point(point),
                Err(e) => return failure(e),
            },
            (None, Some(WhichPortal::Name(name))) => Target::Portal(name),
            (None, Some(WhichPortal::Number(number))) => Target::PortalNumber(number),
            _ => return failure(Text::mcp_walk_where.get().into()),
        };
        self.moves(moves::Request::WalkTo(target)).await
    }

    #[tool(
        description = "List what the UI shows: the address bar's elements, then the Place's own if it has a page. Each has its id (or null), role, words, value (what a control is set to), whether it's disabled or focused, the areas it covers in a screenshot's pixels, and `press_at`, the middle of it, or null if a press there wouldn't reach it now: it's off the screen, covered, disabled or not a control. Links inside a sentence come after it."
    )]
    async fn list_ui(&self) -> CallToolResult {
        self.hands(hands::Request::List).await
    }

    #[tool(
        description = "Press the UI at a point on a screenshot, as a click does. Returns the element it `hit`, as it was before the press, or null. If the press travels to another Place, `inspect_scene` tells how that goes."
    )]
    async fn press(&self, Parameters(Press { x, y }): Parameters<Press>) -> CallToolResult {
        self.hands(hands::Request::Press(Vec2::new(x, y))).await
    }

    #[tool(
        description = "Scroll the UI at a point on a screenshot, as a mouse wheel does. Returns the element that was at the point, or null."
    )]
    async fn scroll(&self, Parameters(Scroll { x, y, by }): Parameters<Scroll>) -> CallToolResult {
        let at = Vec2::new(x, y);
        self.hands(hands::Request::Scroll { at, by }).await
    }

    #[tool(
        description = "Replace the text in the focused text input, and press Enter if `submit` is true. `press` a text input to focus it. If that travels to another Place, `inspect_scene` tells how it goes."
    )]
    async fn type_text(
        &self,
        Parameters(TypeText { text, submit }): Parameters<TypeText>,
    ) -> CallToolResult {
        self.hands(hands::Request::Type { text, submit }).await
    }
}

impl Tools {
    async fn moves(&self, request: moves::Request) -> CallToolResult {
        structured(self.ask(&self.moves, |reply| (request, reply)).await)
    }

    async fn hands(&self, request: hands::Request) -> CallToolResult {
        let chat = self.chat;
        let asked = |reply| hands::Asked {
            request,
            chat,
            reply,
        };
        structured(self.ask(&self.hands, asked).await)
    }

    /// Sends a request to the Bevy app and waits for its answer.
    async fn ask<R, T>(
        &self,
        to: &mpsc::Sender<R>,
        request: impl FnOnce(Reply<T>) -> R,
    ) -> Result<T, String> {
        let (reply, answer) = oneshot::channel();
        to.send(request(reply))
            .map_err(|_| Text::mcp_closed.get().to_string())?;
        match tokio::time::timeout(TIMEOUT, answer).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(Text::mcp_closed.get().into()),
            Err(_) => Err(Text::mcp_timed_out.get().into()),
        }
    }
}

fn structured(answer: Result<Value, String>) -> CallToolResult {
    answer.map_or_else(failure, CallToolResult::structured)
}

/// The farthest a point can be along each axis, in metres.
const FARTHEST: f32 = 1e6;

/// A point an agent gave, unless it's too far away to move to.
fn reachable(point: [f32; 3]) -> Result<Vec3, String> {
    let point = Vec3::from(point);
    let too_large = || Text::mcp_bad_position.get().into();
    (point.abs().max_element() <= FARTHEST)
        .then_some(point)
        .ok_or_else(too_large)
}

fn failure(e: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(e)])
}

fn answer(
    mut commands: Commands,
    inbox: Res<Inbox<Request>>,
    mut loads: Local<Vec<(String, Option<Entity>, Reply<String>)>>,
    mut opens: Local<Vec<(String, Reply<String>)>>,
    mut screenshots: Local<VecDeque<Shot>>,
    status: Res<Status>,
    loading: Res<Loading>,
    (mut travel, mut open, mut drop, mut sites): (
        MessageWriter<Travel>,
        MessageWriter<OpenPortal>,
        MessageWriter<DropPlaces>,
        Option<ResMut<Sites>>,
    ),
    opened: Query<&Portal, Added<Opened>>,
    known: Known,
    scene: Scene,
    hands: Res<Hands>,
    mut view: View,
) {
    for (address, old, reply) in std::mem::take(&mut *loads) {
        match outcome(&status, loading.0, &address, old) {
            Some(result) => _ = reply.send(result),
            None => loads.push((address, old, reply)),
        }
    }
    for (target, reply) in std::mem::take(&mut *opens) {
        match opening(&status, &opened, &target) {
            Some(result) => _ = reply.send(result),
            None => opens.push((target, reply)),
        }
    }
    for request in inbox.0.lock().unwrap().try_iter() {
        match request {
            Request::Load(target, reply) => match Address::parse(&target) {
                Ok(address) => {
                    // The chat has asked by now, where it has to.
                    if let Some(sites) = &mut sites {
                        sites.allow(&address);
                    }
                    let go = Travel {
                        agent: true,
                        ..Travel::to(target)
                    };
                    let current = status.current.as_ref().filter(|_| go.reloads(&status));
                    if current.is_some() && status.loading.is_some() {
                        // The player is going somewhere.
                        _ = reply.send(Err(Text::mcp_replaced.get().into()));
                        continue;
                    }
                    loads.push((address.to_string(), current.map(|c| c.root), reply));
                    travel.write(go);
                }
                Err(e) => _ = reply.send(Err(e.to_string())),
            },
            Request::Portal(target, reply) => match &status.current {
                Some(current) if current.manifest.spawn.is_some() => {
                    if let Some(sites) = &mut sites
                        && let Ok(address) = current.address.resolve(&target)
                    {
                        sites.allow(&address);
                    }
                    open.write(OpenPortal(target.clone()));
                    opens.push((target, reply));
                }
                _ => _ = reply.send(Err(Text::mcp_no_portals_here.get().into())),
            },
            Request::Drop(reply) => {
                drop.write(DropPlaces::All);
                _ = reply.send(Ok(json!({})));
            }
            Request::Places(reply) => _ = reply.send(Ok(known.list())),
            Request::Inspect(reply) => _ = reply.send(Ok(scene.inspect(&status))),
            Request::Screenshot(shot) => screenshots.push_back(shot),
        }
    }
    view.screenshot(&mut commands, &mut screenshots, &scene, hands.busy());
}

/// The Places the person knows.
#[derive(SystemParam)]
pub struct Known<'w> {
    home: Option<Res<'w, Home>>,
    bookmarks: Option<Res<'w, Bookmarks>>,
    history: Option<Res<'w, History>>,
}

impl Known<'_> {
    fn list(&self) -> Value {
        let named = |it: &Named| json!({ "address": it.address.to_string(), "name": it.name });
        json!({
            "home": self.home.as_ref().map(|home| &home.0),
            "bookmarks": self.bookmarks().iter().map(named).collect::<Vec<_>>(),
            "recent": self.recent().iter().map(named).collect::<Vec<_>>(),
        })
    }

    fn bookmarks(&self) -> &[Named] {
        self.bookmarks.as_ref().map_or(&[], |it| it.list())
    }

    fn recent(&self) -> &[Named] {
        self.history.as_ref().map_or(&[], |it| it.recent())
    }

    #[cfg(feature = "agent-chat")]
    pub fn has(&self, address: &Address) -> bool {
        let same = |other: &Address| other.without_fragment() == address.without_fragment();
        let home = self.home.as_ref().and_then(|h| Address::parse(&h.0).ok());
        home.is_some_and(|home| same(&home))
            || (self.bookmarks().iter().chain(self.recent())).any(|it| same(&it.address))
    }
}

/// How opening a Portal ended, checked from the frame after it was asked for. `None` until then.
fn opening(
    status: &Status,
    opened: &Query<&Portal, Added<Opened>>,
    target: &str,
) -> Option<Result<String, String>> {
    if status.no_room.as_deref() == Some(target) {
        return Some(Err(Text::mcp_no_room.get().into()));
    }
    let address = match Address::parse(target) {
        Ok(address) => address.to_string(),
        Err(e) => return Some(Err(e.to_string())),
    };
    (opened.iter())
        .any(|portal| portal.target == address)
        .then_some(Ok(address))
}

/// How a load the MCP asked for ended, checked after the travel systems have seen its
/// `Travel`. `None` until the Place shows. For a reload, `old` is the version there was.
fn outcome(
    status: &Status,
    hidden: bool,
    address: &str,
    old: Option<Entity>,
) -> Option<Result<String, String>> {
    if old.is_some() && status.reloading.is_some() {
        return None;
    }
    match (&status.loading, &status.error, &status.current) {
        (Some(loading), _, _) if loading == address => None,
        (None, Some(error), _) => Some(Err(error.clone())),
        (None, None, Some(current))
            if current.address.to_string() == address && Some(current.root) != old =>
        {
            (!hidden).then(|| Ok(address.into()))
        }
        _ => Some(Err(Text::mcp_replaced.get().into())),
    }
}

/// The client's recent log lines, kept for `read_logs`.
#[derive(Resource, Clone, Default)]
pub struct Logs(Arc<Mutex<Lines>>);

struct Lines {
    /// The number the next line gets; lines are numbered from 1.
    next: u64,
    kept: VecDeque<(u64, String)>,
}

impl Default for Lines {
    fn default() -> Self {
        Lines {
            next: 1,
            kept: VecDeque::new(),
        }
    }
}

/// For `LogPlugin::custom_layer`: keeps log lines when the app has `Logs`.
pub fn log_layer(app: &mut App) -> Option<BoxedLayer> {
    let logs = app.world().get_resource::<Logs>()?.clone();
    Some(Box::new(logs))
}

impl<S: Subscriber> Layer<S> for Logs {
    fn on_event(&self, event: &Event, _: Context<S>) {
        let meta = event.metadata();
        let mut text = format!("{} {}:", meta.level(), meta.target());
        event.record(&mut Fields(&mut text));
        let mut lines = self.0.lock().unwrap();
        let number = lines.next;
        lines.next += 1;
        if lines.kept.len() == KEPT_LINES {
            lines.kept.pop_front();
        }
        lines.kept.push_back((number, text));
    }
}

struct Fields<'a>(&'a mut String);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => _ = write!(self.0, " {value:?}"),
            name => _ = write!(self.0, " {name}={value:?}"),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::OnceLock;
    use std::time::Instant;

    use bevy::log::tracing_subscriber::Registry;
    use bevy::log::tracing_subscriber::filter::Targets;
    use bevy::log::tracing_subscriber::layer::SubscriberExt;
    use bevy::log::{Level, tracing};

    use bevy::time::TimeUpdateStrategy;
    use bevy_mod_xr::session::XrState;

    use super::*;
    use crate::frame::FramePlugin;
    use crate::history::HistoryPlugin;
    use crate::places::tests::{
        NoneReady, add_walking, app_with, current, example, load_within, run_until_loaded,
    };
    use crate::top_bar::TopBarPlugin;

    /// The test app with the MCP on a free port, keeping logs in the one global subscriber a
    /// test binary can have.
    pub(crate) fn mcp_app() -> (App, u16) {
        static LOGS: OnceLock<Logs> = OnceLock::new();
        let logs = LOGS.get_or_init(|| {
            let logs = Logs::default();
            // As in the app. The server's own lines repeat its answers, so each `read_logs` would
            // make the next many times longer.
            let kept = Targets::new()
                .with_default(Level::INFO)
                .with_target("rmcp", Level::WARN);
            let layer = logs.clone().with_filter(kept);
            tracing::subscriber::set_global_default(Registry::default().with(layer)).unwrap();
            logs
        });
        let app = app_with(|app| {
            add_walking(app);
            // A tick a frame, however long frames take.
            let tick = Time::<Fixed>::default().timestep();
            app.insert_resource(logs.clone())
                .insert_resource(TimeUpdateStrategy::ManualDuration(tick))
                .add_plugins((
                    HistoryPlugin,
                    TopBarPlugin,
                    FramePlugin,
                    McpPlugin { port: Some(0) },
                ));
        });
        let port = app
            .world()
            .resource::<Server>()
            .running
            .as_ref()
            .unwrap()
            .port;
        (app, port)
    }

    /// Posts a JSON-RPC message to the MCP endpoint, for `wait` to answer.
    fn post(port: u16, host: &str, origin: Option<&str>, body: Value) -> JoinHandle<String> {
        let body = body.to_string();
        let origin = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\n{origin}Content-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        );
        std::thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.write_all(request.as_bytes()).unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        })
    }

    /// Runs the app until the response comes, calling `each_frame` before every update.
    fn wait(
        app: &mut App,
        response: JoinHandle<String>,
        mut each_frame: impl FnMut(&mut App),
    ) -> String {
        let start = Instant::now();
        while !response.is_finished() {
            assert!(start.elapsed() < Duration::from_secs(40), "no response");
            each_frame(app);
            app.update();
            std::thread::sleep(Duration::from_millis(5));
        }
        response.join().unwrap()
    }

    /// Calls a tool and returns its result.
    pub(crate) fn call(app: &mut App, port: u16, tool: &str, arguments: Value) -> Value {
        call_each_frame(app, port, tool, arguments, |_| {})
    }

    /// Calls a tool without running the app for its answer.
    fn begin(port: u16, tool: &str, arguments: Value) -> JoinHandle<String> {
        let message = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        });
        post(port, &format!("127.0.0.1:{port}"), None, message)
    }

    pub(crate) fn call_each_frame(
        app: &mut App,
        port: u16,
        tool: &str,
        arguments: Value,
        each_frame: impl FnMut(&mut App),
    ) -> Value {
        let response = wait(app, begin(port, tool, arguments), each_frame);
        let body = &response[response.find("\r\n\r\n").unwrap() + 4..];
        let message: Value = rmcp::serde_json::from_str(body)
            .unwrap_or_else(|e| panic!("{e} in the response: {response}"));
        message["result"].clone()
    }

    /// Goes there once nothing else is loading.
    pub(crate) fn load(app: &mut App, port: u16, name: &str) {
        run_until_loaded(app, name);
        let loaded = call(app, port, "load_place", json!({ "address": example(name) }));
        assert_eq!(loaded["isError"], false, "{loaded}");
    }

    pub(crate) fn text(result: &Value) -> &str {
        result["content"][0]["text"].as_str().unwrap()
    }

    #[test]
    fn load_place_answers_with_the_place_or_why_it_failed() {
        let (mut app, port) = mcp_app();
        let loaded = call(
            &mut app,
            port,
            "load_place",
            json!({ "address": example("meadow") }),
        );
        assert_eq!(loaded["isError"], false, "{loaded}");
        let meadow = current(&app);
        assert_eq!(text(&loaded), meadow);

        let missing = json!({ "address": example("missing") });
        assert_eq!(call(&mut app, port, "load_place", missing)["isError"], true);
        assert_eq!(current(&app), meadow);

        let unparsable = call(
            &mut app,
            port,
            "load_place",
            json!({ "address": "place:///x" }),
        );
        assert_eq!(
            text(&unparsable),
            Address::parse("place:///x").unwrap_err().to_string()
        );
    }

    #[test]
    fn turning_the_server_off_frees_its_port_and_a_taken_port_keeps_it_off() {
        let (mut app, port) = mcp_app();
        let turn = |app: &mut App, on: bool| {
            let mut server = app.world_mut().resource_mut::<Server>();
            (server.on, server.port) = (on, port);
            app.update();
            let server = app.world().resource::<Server>();
            (server.on, server.problem.is_some())
        };
        assert_eq!(turn(&mut app, false), (false, false));
        let taken = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        assert_eq!(turn(&mut app, true), (false, true));
        drop(taken);
        assert_eq!(turn(&mut app, true), (true, false));
        let scene = call(&mut app, port, "inspect_scene", json!({}));
        assert_eq!(scene["isError"], false);
    }

    #[test]
    fn a_load_replaced_by_another_travel_says_so() {
        let (mut app, port) = mcp_app();
        let home = example("");
        let replaced = call_each_frame(
            &mut app,
            port,
            "load_place",
            json!({ "address": example("meadow") }),
            |app| {
                let status = app.world().resource::<Status>();
                if status
                    .loading
                    .as_ref()
                    .is_some_and(|l| l.contains("meadow"))
                {
                    app.world_mut().write_message(Travel::to(home.clone()));
                }
            },
        );
        assert_eq!(text(&replaced), place::Text::mcp_replaced.get());
    }

    #[test]
    fn loading_the_current_place_again_answers_once_it_has_or_that_it_was_stopped() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "meadow");
        let root = |app: &App| {
            let status = app.world().resource::<Status>();
            status.current.as_ref().unwrap().root
        };
        let old = root(&app);
        load(&mut app, port, "meadow");
        let new = root(&app);
        assert_ne!(new, old);
        let here = json!({ "address": example("meadow") });
        let stopped = call_each_frame(&mut app, port, "load_place", here, |app| {
            if app.world().resource::<Status>().reloading.is_some() {
                app.world_mut().write_message(crate::places::Stop);
            }
        });
        assert_eq!(text(&stopped), place::Text::mcp_replaced.get());
        assert_eq!(root(&app), new);
    }

    #[test]
    fn loading_the_current_place_again_leaves_the_player_going_elsewhere_alone() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "meadow");
        app.world_mut().resource_mut::<Status>().loading = Some("/nowhere".into());
        let here = json!({ "address": example("meadow") });
        let refused = call(&mut app, port, "load_place", here);
        assert_eq!(text(&refused), place::Text::mcp_replaced.get());
    }

    #[test]
    fn inspect_scene_lists_the_manifest_and_named_nodes() {
        let (mut app, port) = mcp_app();
        load_within(&mut app, 5.0);
        let empty = call(&mut app, port, "inspect_scene", json!({}));
        assert_eq!(empty["structuredContent"]["manifest"], Value::Null);

        call(
            &mut app,
            port,
            "load_place",
            json!({ "address": example("") }),
        );
        let scene = call(&mut app, port, "inspect_scene", json!({}));
        let scene = &scene["structuredContent"];
        assert_eq!(scene["address"], current(&app));
        assert_eq!(scene["manifest"]["name"], "Home");
        assert_eq!(scene["manifest"]["portals"][0]["target"], "meadow#home");
        let nodes = scene["nodes"].as_array().unwrap();
        let bounds = &nodes.iter().find(|n| n["name"] == "crate").unwrap()["bounds"];
        assert_eq!(bounds["min"], json!([-3.5, 0.0, -3.5]));
        assert_eq!(bounds["max"], json!([-2.5, 1.0, -2.5]));
        let mut meshes = nodes.iter().filter(|n| n["name"] == "Mesh").peekable();
        assert!(meshes.peek().is_some(), "{scene}");
        assert!(meshes.all(|n| n["parent"].is_u64()), "{scene}");
        assert_eq!(scene["portals"][1]["state"], "too_far_to_load");
        assert_eq!(scene["portals"][1]["lets_through"], false);
    }

    #[test]
    fn a_manifest_shown_to_an_agent_reads_as_place_json() {
        let portal = "target = \"b\", center = (0.0, 1.0, 0.0), size = (1.0, 2.0)";
        let con = format!(
            "version = \"0.6.0\"\nname = \"A\"\nscene = \"s.gltf\"\nspawn = (center = (0.0, 0.0, 0.0))\n\
             portals = [({portal}), ({portal}, load_distance = Unlimited)]"
        );
        let (manifest, _) = place::manifest::read("place.con", &con).unwrap();
        let shown = json!(manifest).to_string();
        let (read, _) = place::manifest::read("place.json", &shown).unwrap();
        assert_eq!(read, manifest);
    }

    #[test]
    fn read_logs_returns_the_lines_after_since() {
        let (mut app, port) = mcp_app();
        let before = call(&mut app, port, "read_logs", json!({}));
        let before = before["structuredContent"]["last"].clone();
        call(
            &mut app,
            port,
            "load_place",
            json!({ "address": example("meadow") }),
        );
        let logs = call(&mut app, port, "read_logs", json!({ "since": before }));
        let logs = &logs["structuredContent"];
        let lines = logs["lines"].as_array().unwrap();
        let arrived = format!("arrived at {}", current(&app));
        assert!(
            lines
                .iter()
                .any(|l| l["text"].as_str().unwrap().contains(&arrived)),
            "{logs}"
        );
        assert!(lines.iter().all(|l| l["number"].as_u64() > before.as_u64()));
    }

    #[test]
    fn refuses_requests_from_other_origins_and_hosts() {
        let (mut app, port) = mcp_app();
        let host = format!("127.0.0.1:{port}");
        let local = format!("http://localhost:{port}");
        let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let mut status = |host: &str, origin: Option<&str>| {
            let response = post(port, host, origin, list.clone());
            let response = wait(&mut app, response, |_| {});
            response.split(' ').nth(1).unwrap().to_string()
        };
        assert_eq!(status(&host, None), "200");
        assert_eq!(status(&host, Some(&local)), "200");
        assert_ne!(status(&host, Some("http://example.com")), "200");
        assert_ne!(status("example.com", None), "200");
    }

    #[test]
    fn load_place_waits_for_the_loading_screen() {
        let (mut app, port) = mcp_app();
        let mut frames = 0;
        app.insert_resource(NoneReady);
        let meadow = json!({ "address": example("meadow") });
        call_each_frame(&mut app, port, "load_place", meadow, |app| {
            frames += u32::from(app.world().resource::<Status>().current.is_some());
            if frames == 50 {
                app.world_mut().remove_resource::<NoneReady>();
            }
        });
        assert!(frames >= 50);
    }

    #[test]
    fn a_headset_session_refuses_moving_and_the_ui() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "");
        app.insert_resource(XrState::Running);
        for (tool, arguments) in [
            ("move_player", json!({ "position": [0, 0, 0] })),
            ("walk_to", json!({ "portal": 0 })),
            ("list_ui", json!({})),
            ("press", json!({ "x": 10, "y": 10 })),
            ("scroll", json!({ "x": 10, "y": 10, "by": 10 })),
            ("type_text", json!({ "text": "a" })),
        ] {
            let refused = call(&mut app, port, tool, arguments);
            assert_eq!(text(&refused), Text::mcp_headset.get(), "{tool}");
        }
    }
}
