//! The built-in agent chat, in a panel in the middle of the window.

mod account;
mod claude;
mod connection;
mod install;
mod message;
pub mod picture;
mod question;
pub mod saved;
mod tools;

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Instant;

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, ElicitationAction, MessageId, PermissionOption, PermissionOptionId,
    PermissionOptionKind, SessionConfigId, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigSelectOptions, SessionUpdate, StopReason, ToolCall,
    ToolCallContent, ToolCallId, ToolCallStatus, ToolKind,
};
use bevy::clipboard::Clipboard;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;
use place::{Address, Base, Text};
use ui::{
    Align, Color as Token, Direction, Drawn, Element, Event, EventKind, Font, IconName, Id,
    Justify, Kind, Length, Position, Space, TextSize, Tree, UiRoot, Value,
};

use crate::keybinds::is_modifier;
use crate::mcp::{Hands, Known, Server, Tools};
use crate::menu::{self, BelowMenu, Menu, MenuOpen};
use crate::mouse_capture::grab_cursor;
use crate::nav::{EscapeCloses, change, find, read, set_tooltips};
use crate::panels;
use crate::places::{Status, site};
use crate::settings::{
    ChatExpanded, ChatFolder, ChatMode, ChatOn, Saving, shown_folder, typed_folder,
};
use crate::sheets::{self, OpenSheet, Sheet};
use crate::suggestions::short;
use crate::theme::green_islands;
use crate::toasts::{self, Toast, Toasts};
use crate::top_bar::{BOTTOM, Pieces};
use crate::window_mode::{self, Buttons, IsImmersive, show_on};
use claude::SignIn;
use connection::{Approval, Begin, Chat, Form, Said, TaskState, TaskUpdate};
use install::{Install, Source};
use message::{Block, Spans, Style};
use question::Questions;
use saved::{Chats, Saved};
use tools::Act;

pub struct ChatPlugin;

/// The agent's name for the saved chat to open once the app has started.
#[derive(Resource, Default)]
pub struct Reopen(pub Option<String>);

impl Plugin for ChatPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Agent>()
            .init_resource::<ChatFolder>()
            .init_resource::<ChatMode>()
            .init_resource::<Saving>()
            .init_resource::<ChatOn>()
            .init_resource::<Chats>()
            .init_resource::<Reopen>()
            .add_systems(Startup, (spawn, spawn_box, give_tools, install::clean))
            .add_systems(
                Update,
                (
                    act,
                    reopen,
                    turn_off,
                    take_over,
                    listen,
                    let_act,
                    account::act,
                    end_install,
                    sign_in,
                    show,
                    show_list,
                    // In the same frame as the sheet, or the text is squeezed for one.
                    show_size.after(sheets::show),
                    show_box,
                    account::show,
                    follow,
                )
                    .chain()
                    .after(window_mode::act)
                    .after(sheets::close)
                    .before(menu::keep)
                    .before(grab_cursor)
                    .before(toasts::show),
            );
    }
}

#[derive(Resource)]
struct Agent {
    /// Starts it in a folder and a mode. `None` if there's no agent on this computer.
    start: fn(PathBuf, String, Begin, Option<PathBuf>, Option<Tools>) -> Option<Chat>,
    /// The folder of the Place the person is in, which it can work on too.
    place: Option<PathBuf>,
    /// What it can do in Placefinder.
    tools: Option<Tools>,
    /// Starts one of its commands for signing in.
    auth: fn(&[&str]) -> Option<Child>,
    /// Where to download it from, if it isn't on this computer.
    offer: fn() -> Option<Source>,
}

impl Default for Agent {
    fn default() -> Self {
        Agent {
            start: |folder, mode, begin, place, tools| {
                Some(Chat::start(
                    claude::agent()?,
                    folder,
                    mode.into(),
                    begin,
                    place,
                    tools,
                ))
            },
            place: None,
            tools: None,
            auth: claude::auth,
            offer: || install::source().filter(|_| claude::is_missing()),
        }
    }
}

fn give_tools(server: Option<Res<Server>>, mut agent: ResMut<Agent>) {
    agent.tools = server.map(|server| server.for_chat());
}

/// How many characters of a step or the folder fit on their line.
const LONGEST_STEP: usize = 72;
const LONGEST_FOLDER: usize = 40;
/// How many characters of a chat's title fit above the chat.
const LONGEST_TITLE: usize = 40;
/// How many characters of the current step fit beside what the agent is doing.
const LONGEST_NOW: usize = 42;
/// How long each dot is lit while the agent works, in milliseconds.
const DOT: u128 = 400;
/// About how far what shows of a growing message is behind what came in, and how long scrolling to
/// its newest line takes, in seconds.
const BEHIND: f32 = 0.12;
const GLIDE: f32 = 0.06;
/// How long the person has to have typed nothing for the agent to close the chat, in seconds.
const STILL: f32 = 2.0;
/// Frames until the chat is no longer drawn or in the way of a press, once it's closed.
const GONE: u32 = 3;
/// How long an agent is kept after a task of its ends, in seconds: it may start to work on what came
/// out of it.
const AFTER_TASK: u64 = 10;
/// How many characters of the agent's own name for an answer fit on its button.
const LONGEST_NAME: usize = 40;
/// The most lines shown of a file's changes or a command's output.
const MOST_LINES: usize = 200;
/// How long a copy button shows that it copied, in seconds.
const COPIED: f32 = 1.5;
/// How many of a message's blocks share a box. When a box's height changes, Taffy lays out all that's
/// directly in it again, so a long message in one box would slow down as it grows. For the same
/// reason, `messages` is `Absolute` in `chat.cml`: otherwise Taffy asks for its content's own size in
/// more ways than it remembers answers for.
const GROUP: usize = 8;

#[derive(Component)]
struct Panel {
    /// Never empty.
    talks: Vec<Talk>,
    /// The open one.
    at: usize,
    /// The mode that conversations open in.
    default_mode: String,
    /// The folder the person chose for a conversation that hasn't begun yet.
    chosen: Option<PathBuf>,
    /// What they typed as a folder that isn't there.
    missing: Option<String>,
    /// Whether the person closed the box that stands for the chat, until they open the chat again.
    box_hidden: bool,
    /// How far down the rows were left in the last frame. `None` goes straight to the newest one.
    scrolled: Option<f32>,
    /// The width and height of what scrolls, before this frame.
    laid_out: Vec2,
    /// Whether the list of chats is folded away.
    folded: bool,
    /// Whether the list has the archived ones.
    archived: bool,
    /// Whether the button that deletes was pressed once.
    sure: bool,
    list: Vec<Row>,
    /// What to download when the agent isn't on this computer.
    offer: Option<Source>,
    install: Option<Install>,
    /// Why the last install failed.
    install_failed: Option<String>,
    sign_in: SignIn,
    /// How much of each of the plan's limits is used, in percent.
    usage: Vec<(String, f64)>,
    ending: Ending,
    /// When a key was last pressed in the chat, in seconds.
    typed: f32,
    /// How many frames the chat has been closed for.
    closed: u32,
}

/// What's open is what most of the panel is about.
impl Deref for Panel {
    type Target = Talk;

    fn deref(&self) -> &Talk {
        &self.talks[self.at]
    }
}

impl DerefMut for Panel {
    fn deref_mut(&mut self) -> &mut Talk {
        &mut self.talks[self.at]
    }
}

/// A chat in the list, and its elements.
struct Row {
    /// The agent's name for it.
    id: String,
    title: String,
    row: Id,
    icon: Id,
    text: Id,
    /// Shows that it's done or needs an answer.
    dot: Id,
    /// Light up in turn in place of the icon while its agent works.
    dots: [Id; 3],
}

/// A conversation.
struct Talk {
    rows: Id,
    /// What waits for an answer, below what the agent goes on to do meanwhile.
    asking: Id,
    /// What the person said while the agent's message was still growing, below it until it ends.
    later: Id,
    waiting: Vec<String>,
    /// How many messages were added that the agent didn't take or give back yet.
    adding: usize,
    /// The agent's name for it, once it has one.
    id: Option<String>,
    title: String,
    /// Whether the title is one the agent doesn't change.
    named: bool,
    /// Whether it changed since it was put in the list.
    unsaved: bool,
    /// An idle conversation that isn't open has none, and starts it again when it's needed.
    chat: Option<Chat>,
    /// Whether the agent is still saying again what was said.
    loading: bool,
    /// Whether the agent stopped by itself.
    ended: bool,
    /// Whether its agent couldn't be started, which the chat says once.
    unstarted: bool,
    /// Where the agent works.
    folder: PathBuf,
    mode: String,
    /// The agent's option for its model, and the model in use.
    model: Option<(SessionConfigId, String)>,
    /// How many tokens of the conversation the agent keeps in mind, and the most it can.
    context: Option<(u64, u64)>,
    /// Whether anything was sent in this conversation.
    talked: bool,
    working: bool,
    /// How many prompts it still has to answer.
    prompts: usize,
    /// The agent's name for the turn it started by itself, while that goes on.
    turn: Option<String>,
    /// What it runs in the background, and what holds the rows of that.
    tasks: Vec<Task>,
    task_rows: Id,
    /// When the last of them ended.
    task_ended: Option<Instant>,
    /// When the agent last started to work.
    began: Instant,
    /// Whether the agent finished while it wasn't in view, or waits for an answer.
    unseen: bool,
    /// What to say about that, if the panel is closed.
    news: Option<Toast>,
    /// Whether the newest row stays in view.
    following: bool,
    /// The agent's message that's still growing.
    message: Option<Message>,
    steps: HashMap<ToolCallId, Step>,
    newest_step: Option<ToolCallId>,
    cards: Vec<Card>,
    /// Whether the agent may act in the person's window, until they take over.
    may_act: bool,
    /// What it may do there once the chat is out of the way.
    acts: Vec<Act>,
    /// Whether it did something there in this turn.
    acting: bool,
    /// The sites the person let it go to.
    sites: Vec<String>,
    /// What each copy button copies, and since when it shows that it did.
    copies: HashMap<Id, (String, Option<f32>)>,
}

struct Message {
    id: Option<MessageId>,
    text: String,
    /// How much of the text shows, in bytes.
    shown: usize,
    holder: Id,
    blocks: Vec<(Block, Id)>,
    /// Boxes in the holder, each with the next `GROUP` blocks.
    groups: Vec<Id>,
}

/// Something the agent did, and its row.
struct Step {
    holder: Id,
    /// Whether it shows what the person answered.
    answered: bool,
    /// Whether it goes on in the background.
    background: bool,
    call: ToolCall,
    row: Id,
    title: Id,
    note: Id,
    failed: Id,
    details: Id,
}

/// Something the agent runs in the background, and its row.
struct Task {
    /// The agent's name for it.
    id: String,
    row: Id,
    title: Id,
    time: Id,
    stop: Id,
    began: Instant,
}

/// An approval or questions that wait for the person.
struct Card {
    id: Id,
    // `Approval` can't be shared between threads, and a component has to be.
    asks: Mutex<Asks>,
    options: Vec<(Id, PermissionOptionId)>,
}

enum Asks {
    Agent(Box<Approval>),
    /// To act in the person's window.
    Act(Act),
    /// To go to this site.
    Site(Act, String),
    Questions(Box<Questions>),
}

/// Conversations that are ending, which takes the agent a second or so.
#[derive(Default)]
struct Ending(Vec<JoinHandle<()>>);

impl Ending {
    fn end(&mut self, chat: Option<Chat>) {
        self.0.retain(|thread| !thread.is_finished());
        self.0
            .extend(chat.map(|chat| std::thread::spawn(|| drop(chat))));
    }

    /// Ends a conversation, then has the agent delete it.
    fn delete(&mut self, talk: Talk, agent: &Agent) {
        let start = agent.start;
        self.0.push(std::thread::spawn(move || {
            drop(talk.chat);
            let deleting = (talk.id)
                .and_then(|id| start(talk.folder, talk.mode, Begin::Delete(id), None, None));
            if let Some(chat) = deleting {
                chat.wait();
            }
        }));
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        for thread in self.0.drain(..) {
            _ = thread.join();
        }
    }
}

fn spawn(mut commands: Commands) {
    let mut tree = read("chat.cml", include_str!("chat/chat.cml"));
    for (id, text) in [
        ("list_title", Text::chat),
        ("new_text", Text::new_chat),
        ("archived_text", Text::archived_chats),
        ("delete_sure", Text::delete_chat_sure),
        ("hint", Text::chat_hint),
        ("start_next_text", Text::chat_folder_start),
        ("work_here_text", Text::chat_work_here),
        ("install_text", Text::install),
        ("sign_in_plan_text", Text::sign_in_plan),
        ("sign_in_console_text", Text::sign_in_console),
        ("sign_in_cancel_text", Text::sign_in_cancel),
    ] {
        let id = find(&tree, id);
        tree.update(id, |e| e.text = text.get().into());
    }
    set_tooltips(
        &mut tree,
        &[
            ("folder", Text::chat_folder),
            ("name", Text::rename_chat),
            ("new_too", Text::new_chat),
            ("fold", Text::hide_chats),
            ("unfold", Text::show_chats),
            ("delete", Text::delete_chat),
            ("done", Text::close_chat),
        ],
    );
    for id in ["agent_mode", "agent_model"] {
        let id = find(&tree, id);
        tree.update(id, |e| e.icon = Some(IconName::ChevronDown));
    }
    let name = find(&tree, "agent_name");
    tree.update(name, |e| e.text = connection::NAME.into());
    let first = Talk::new(&mut tree, PathBuf::new(), String::new());
    let panel = Panel {
        talks: vec![first],
        at: 0,
        default_mode: String::new(),
        chosen: None,
        missing: None,
        box_hidden: false,
        scrolled: None,
        laid_out: Vec2::ZERO,
        folded: false,
        archived: false,
        sure: false,
        list: Vec::new(),
        offer: None,
        install: None,
        install_failed: None,
        sign_in: SignIn::default(),
        usage: Vec::new(),
        ending: Ending::default(),
        typed: 0.0,
        closed: 0,
    };
    commands.spawn((sheets::root("Chat", Sheet::Chat, tree), panel));
}

/// The folder of the Place the person is in, if it's on this computer.
fn place_folder(status: &Status) -> Option<PathBuf> {
    match status.current.as_ref()?.address.base() {
        Base::Folder(folder) => Some(folder),
        Base::Http(_) => None,
    }
}

/// On the box that stands for the chat while it's closed, in browser mode and over the immersive
/// menu.
#[derive(Component)]
struct ChatBox;

/// How far the box and the help messages over it are from the window's bottom, in logical pixels.
const BOX_BOTTOM: f32 = 24.0;
/// Over the menu it's nearer, level with what the top bar's pieces keep free.
const BOX_BOTTOM_IN_MENU: f32 = BOTTOM - 44.0;
const OVER_BOX: f32 = BOX_BOTTOM + 44.0 + 12.0;

fn spawn_box(mut commands: Commands) {
    let mut tree = read("box.cml", include_str!("chat/box.cml"));
    set_tooltips(&mut tree, &[("hide_box", Text::hide_chat_box)]);
    commands.spawn((
        Name::new("Chat box"),
        Node {
            position_type: PositionType::Absolute,
            bottom: px(BOX_BOTTOM),
            width: percent(100),
            justify_content: JustifyContent::Center,
            display: Display::None,
            ..default()
        },
        // Over the page, and under the sheets.
        GlobalZIndex(1),
        ZIndex(-1),
        Pickable::IGNORE,
        Pieces(vec![tree.root()]),
        UiRoot {
            tree,
            theme: green_islands(),
            assets: String::new(),
            tab_group: 0,
            see_through: true,
        },
        ChatBox,
    ));
}

fn show_box(
    chat_box: Single<(&mut UiRoot, &mut Node, &mut ZIndex), (With<ChatBox>, Without<Toasts>)>,
    mut toasts: Query<&mut Node, With<Toasts>>,
    panel: Single<&Panel>,
    sheet: Res<OpenSheet>,
    immersive: IsImmersive,
    menu: Res<MenuOpen>,
    mut below: ResMut<BelowMenu>,
) {
    let (mut ui, mut node, mut layer) = chat_box.into_inner();
    let shown = panel.boxed(&sheet, &immersive, &menu);
    below.set_if_neq(BelowMenu(shown && menu.0));
    // Over the menu's dimming, but still under a sheet's.
    layer.set_if_neq(ZIndex(if menu.0 && !sheet.any() { 1 } else { -1 }));
    let bottom = px(if menu.0 {
        BOX_BOTTOM_IN_MENU
    } else {
        BOX_BOTTOM
    });
    if node.bottom != bottom {
        node.bottom = bottom;
    }
    let display = if shown { Display::Flex } else { Display::None };
    if node.display != display {
        node.display = display;
        for mut toasts in &mut toasts {
            toasts.padding.bottom = match shown {
                true => px(OVER_BOX),
                false => Toasts::node().padding.bottom,
            };
        }
    }
    let any = |is: fn(&Talk) -> bool| panel.talks.iter().any(is);
    let asks = any(|talk| !talk.cards.is_empty());
    let acts = any(|talk| talk.acting);
    let news = asks || acts || any(|talk| talk.unseen);
    let works = any(|talk| talk.working);
    let moves = works && !asks;
    let text = match () {
        () if asks => Text::agent_asks,
        () if acts => Text::agent_acts,
        () if works => Text::agent_works,
        () if news => Text::agent_done,
        () => Text::chat_hint,
    };
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(&ui.tree, id);
        change(&mut ui.tree, id, to);
    };
    set("box", &|e| {
        e.border_color = Some(if news { Token::Accent } else { Token::Line });
    });
    set("box_icon", &|e| e.color = news.then_some(Token::Accent));
    set("box_dots", &|e| e.hidden = !moves);
    set("box_text", &|e| {
        e.text = text.get().into();
        e.color = match () {
            () if moves => Some(Token::Accent),
            () if news => None,
            () => Some(Token::Muted),
        };
        e.bold = moves.then_some(true);
    });
    let working = panel.talks.iter().filter(|talk| talk.working);
    light_dots(&mut ui.tree, working.map(|talk| talk.began).min());
}

/// Lights the dots in turn, or none for an agent that waits for the person.
fn light_dots(tree: &mut Tree, began: Option<Instant>) {
    for at in 0..3 {
        let on = began.is_some_and(|began| began.elapsed().as_millis() / DOT % 3 == at);
        let dot = find(tree, &format!("dot_{at}"));
        change(tree, dot, |e| {
            e.background = Some(if on { Token::Accent } else { Token::Line });
        });
    }
}

impl Panel {
    /// Whether the box stands for the chat.
    fn boxed(&self, sheet: &OpenSheet, immersive: &IsImmersive, menu: &MenuOpen) -> bool {
        let going = |talk: &Talk| talk.working || talk.unseen;
        let acting = self.talks.iter().any(|talk| talk.acting);
        let stands = (self.talked || self.talks.iter().any(going))
            && !self.box_hidden
            && (menu.0 || !immersive.on());
        (stands || acting) && !sheet.is(Sheet::Chat) && !immersive.in_headset()
    }

    /// Where the next conversation works.
    fn next_folder(&self, own: &ChatFolder) -> PathBuf {
        self.chosen.as_ref().unwrap_or(&own.0).clone()
    }

    /// Chooses where the next conversation works, or this one if nothing was sent yet.
    fn choose(&mut self, tree: &mut Tree, folder: PathBuf) {
        self.chosen = Some(folder.clone());
        if !self.talked && self.folder != folder {
            self.begin(tree, folder);
        }
    }

    /// Opens an empty conversation. Its agent starts once something is typed.
    fn begin(&mut self, tree: &mut Tree, folder: PathBuf) {
        // Nothing was sent in the one it replaces, which may have a mode picked for it.
        let mode = match self.talked {
            true => self.default_mode.clone(),
            false => self.mode.clone(),
        };
        self.talks.push(Talk::new(tree, folder, mode));
        self.show(tree, self.talks.len() - 1);
        self.archived = false;
    }

    /// Opens a conversation of the list.
    fn open(&mut self, tree: &mut Tree, agent: &Agent, chat: &Saved) {
        let id = Some(&chat.id);
        if let Some(at) = self.talks.iter().position(|talk| talk.id.as_ref() == id) {
            return self.show(tree, at);
        }
        let mut talk = Talk::new(tree, chat.folder.clone(), self.default_mode.clone());
        talk.id = Some(chat.id.clone());
        talk.title = chat.title.clone();
        (talk.named, talk.talked, talk.loading) = (true, true, true);
        talk.start(tree, agent, Begin::Load(chat.id.clone()));
        self.talks.push(talk);
        self.show(tree, self.talks.len() - 1);
    }

    /// Opens the conversation at `at` in place of the open one.
    fn show(&mut self, tree: &mut Tree, at: usize) {
        let left = std::mem::replace(&mut self.at, at);
        if left != at {
            tree.update(self.talks[left].rows, |e| e.hidden = true);
            tree.update(self.talks[left].later, |e| e.hidden = true);
            tree.update(self.talks[left].asking, |e| e.hidden = true);
            tree.update(self.talks[left].task_rows, |e| e.hidden = true);
            if !self.talks[left].talked {
                let left = self.take(tree, left);
                self.ending.end(left.chat);
            }
        }
        let rows = self.rows;
        change(tree, rows, |e| e.hidden = false);
        let tasks = self.task_rows;
        change(tree, tasks, |e| e.hidden = false);
        let (later, none) = (self.later, self.waiting.is_empty());
        change(tree, later, |e| e.hidden = none);
        let (asking, none) = (self.asking, self.cards.is_empty());
        change(tree, asking, |e| e.hidden = none);
        // Goes to its newest message.
        (self.following, self.scrolled) = (true, None);
    }

    /// Takes out a conversation that isn't open.
    fn take(&mut self, tree: &mut Tree, at: usize) -> Talk {
        let talk = self.talks.remove(at);
        tree.remove(talk.rows);
        tree.remove(talk.later);
        tree.remove(talk.asking);
        tree.remove(talk.task_rows);
        if at < self.at {
            self.at -= 1;
        }
        talk
    }

    /// Ends the agents that nobody needs now: each takes a few hundred megabytes.
    fn rest(&mut self) {
        for (at, talk) in self.talks.iter_mut().enumerate() {
            let after_task =
                (talk.task_ended).is_some_and(|it| it.elapsed().as_secs() < AFTER_TASK);
            let busy = talk.busy() || talk.adding > 0 || after_task;
            let idle = at != self.at && talk.id.is_some() && !busy;
            if talk.ended || idle {
                self.ending.end(talk.chat.take());
            }
        }
    }
}

impl Talk {
    /// Whether ending its agent would end something it's doing.
    fn busy(&self) -> bool {
        self.working || self.loading || !self.tasks.is_empty()
    }

    fn set_mode(&mut self, mode: &str) {
        self.mode = mode.into();
        if let Some(chat) = &self.chat {
            chat.set_mode(mode.to_string().into());
        }
    }

    fn new(tree: &mut Tree, folder: PathBuf, mode: String) -> Self {
        let messages = find(tree, "messages");
        let holder = |hidden| Element {
            hidden,
            selectable: true,
            padding: Some(Space::S),
            ..column()
        };
        Talk {
            rows: tree.append(messages, holder(false)),
            asking: tree.append(messages, holder(true)),
            later: tree.append(messages, holder(true)),
            task_rows: tree.append(find(tree, "tasks"), Element::new(Kind::Box)),
            tasks: Vec::new(),
            task_ended: None,
            turn: None,
            waiting: Vec::new(),
            adding: 0,
            id: None,
            title: String::new(),
            named: false,
            unsaved: false,
            chat: None,
            loading: false,
            ended: false,
            folder,
            mode,
            model: None,
            context: None,
            talked: false,
            working: false,
            prompts: 0,
            unstarted: false,
            began: Instant::now(),
            unseen: false,
            news: None,
            following: true,
            message: None,
            steps: HashMap::new(),
            newest_step: None,
            cards: Vec::new(),
            may_act: false,
            acts: Vec::new(),
            acting: false,
            sites: Vec::new(),
            copies: HashMap::new(),
        }
    }

    fn start(&mut self, tree: &mut Tree, agent: &Agent, begin: Begin) {
        if let Err(e) = std::fs::create_dir_all(&self.folder) {
            let error = Text::agent_failed.fill(&[("error", &e)]);
            return self.cant_start(tree, error);
        }
        let (folder, mode) = (self.folder.clone(), self.mode.clone());
        self.chat = (agent.start)(
            folder,
            mode,
            begin,
            agent.place.clone(),
            agent.tools.clone(),
        );
        match self.chat {
            Some(_) => self.unstarted = false,
            None => self.cant_start(tree, Text::agent_missing.get().into()),
        }
    }

    fn cant_start(&mut self, tree: &mut Tree, problem: String) {
        self.loading = false;
        // Each key typed tries again.
        if !std::mem::replace(&mut self.unstarted, true) {
            self.problem(tree, problem);
        }
    }

    /// Starts its agent again, if it was ended for being idle.
    fn wake(&mut self, tree: &mut Tree, agent: &Agent) {
        if self.chat.is_none()
            && !self.ended
            && let Some(id) = self.id.clone()
        {
            self.start(tree, agent, Begin::Resume(id));
        }
    }

    /// The title shown for it.
    fn title(&self) -> &str {
        match self.title.as_str() {
            "" => Text::chat_title.get(),
            title => title,
        }
    }

    /// Sends what was typed, if it can be. Gives back whether it was.
    fn send(&mut self, tree: &mut Tree, text: &str) -> bool {
        let text = text.trim();
        let Some(chat) = self.chat.as_ref().filter(|_| !self.loading) else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        self.following = true;
        if self.working {
            chat.add(text);
            self.adding += 1;
            if self.message.is_none() {
                self.add_bubble(tree, text);
            } else {
                self.waiting.push(text.into());
                add_bubble(tree, self.later, text, Token::Muted);
                tree.update(self.later, |e| e.hidden = false);
            }
            return true;
        }
        chat.prompt(text);
        if self.title.is_empty() {
            self.title = short(text.lines().next().unwrap_or_default(), LONGEST_TITLE);
        }
        self.unsaved = true;
        (self.talked, self.working) = (true, true);
        self.prompts += 1;
        self.began = Instant::now();
        self.add_bubble(tree, text);
        true
    }

    /// Adds what the person said.
    fn add_bubble(&mut self, tree: &mut Tree, text: &str) {
        self.close_message(tree);
        if !tree.children(self.rows).is_empty() {
            tree.append(self.rows, room(0.0, 8.0));
        }
        add_bubble(tree, self.rows, text, Token::Foreground);
        tree.append(self.rows, room(0.0, 0.0));
    }

    fn stop(&mut self, tree: &mut Tree) {
        self.drop_cards(tree);
        self.acts.clear();
        let Some(chat) = &self.chat else { return };
        if let Some(turn) = &self.turn {
            chat.stop_task(turn.clone());
        }
        if self.prompts > 0 {
            chat.stop();
        }
    }

    /// Refuses what still waits for an answer.
    fn drop_cards(&mut self, tree: &mut Tree) {
        for card in self.cards.drain(..) {
            tree.remove(card.id);
        }
        change(tree, self.asking, |e| e.hidden = true);
    }

    fn hear(&mut self, tree: &mut Tree, said: Said) {
        match said {
            Said::Ready(id, modes) => {
                (self.id, self.unsaved, self.loading) = (Some(id), !self.loading, false);
                self.close_message(tree);
                let modes = modes.into_iter().map(|m| (m.id.to_string(), m.name));
                offer(tree, "agent_mode", modes);
            }
            Said::Options(options) => self.offer_models(tree, options),
            Said::Update(update) => match update {
                SessionUpdate::AgentMessageChunk(chunk) => self.add_text(tree, chunk),
                SessionUpdate::UserMessageChunk(chunk) if self.loading => {
                    if let ContentBlock::Text(text) = chunk.content {
                        self.add_bubble(tree, text.text.trim());
                    }
                }
                SessionUpdate::SessionInfoUpdate(info) if !self.named => {
                    if let MaybeUndefined::Value(title) = info.title {
                        (self.title, self.unsaved) = (title, true);
                    }
                }
                SessionUpdate::ToolCall(call) => self.add_step(tree, call),
                SessionUpdate::ToolCallUpdate(update) => {
                    if let Some(step) = self.steps.get_mut(&update.tool_call_id) {
                        step.background |= (update.meta.as_ref())
                            .and_then(|meta| meta.get("jetbrains"))
                            .is_some_and(|it| it["air"]["asyncTasks"]["backgrounded"] == true);
                        step.call.update(update.fields);
                        step.draw(tree);
                        if !step.answered {
                            step.answered = question::add_answers(tree, step.holder, &step.call);
                        }
                    }
                }
                SessionUpdate::CurrentModeUpdate(update) => {
                    self.mode = update.current_mode_id.to_string();
                }
                SessionUpdate::UsageUpdate(update) => {
                    self.context = Some((update.used, update.size));
                }
                SessionUpdate::ConfigOptionUpdate(update) => {
                    self.offer_models(tree, update.config_options);
                }
                _ => {}
            },
            Said::Task(update) => self.hear_task(tree, update),
            Said::Asks(approval) => self.ask(tree, approval),
            Said::Questions(form) => self.question(tree, form),
            Said::Acts(_) | Said::Usage(_) => unreachable!("`listen` takes them"),
            Said::Added(taken) => {
                self.adding -= 1;
                // It came too late for the last prompt, so it's one of its own.
                if let (Err(text), Some(chat)) = (taken, &self.chat) {
                    chat.prompt(text);
                    self.prompts += 1;
                    (self.working, self.began) = (true, Instant::now());
                }
            }
            Said::Done(StopReason::EndTurn | StopReason::Cancelled) => self.done(tree, None),
            Said::Done(reason) => {
                let error = format!("{reason:?}");
                self.done(tree, Some(Text::agent_failed.fill(&[("error", &error)])));
            }
            Said::SignedOut => self.done(tree, Some(Text::agent_signed_out.get().into())),
            Said::Failed(e) => {
                // Claude Code says it as a message too.
                if let Some(message) = self.message.take_if(|message| message.text.trim() == e) {
                    tree.remove(message.holder);
                }
                self.done(tree, Some(Text::agent_failed.fill(&[("error", &e)])));
            }
            Said::Ended(e) => {
                self.gone(tree, Some(Text::agent_ended.fill(&[("error", &e)])));
                self.ended = true;
            }
        }
    }

    fn hear_task(&mut self, tree: &mut Tree, update: TaskUpdate) {
        match update {
            TaskUpdate::Spawned {
                async_task_id,
                task_type,
                ..
            } if task_type == "turn" => {
                self.turn = Some(async_task_id);
                if !self.working {
                    (self.working, self.began) = (true, Instant::now());
                }
            }
            TaskUpdate::Spawned {
                async_task_id,
                description,
                ..
            } => {
                let task = Task::new(tree, self.task_rows, async_task_id, &description);
                self.tasks.push(task);
            }
            TaskUpdate::Progress {
                async_task_id,
                description,
            } => {
                let task = self.tasks.iter().find(|task| task.id == async_task_id);
                if let (Some(task), Some(description)) = (task, description) {
                    change(tree, task.title, |e| e.text = first_line(&description));
                }
            }
            TaskUpdate::State {
                state: TaskState::Running | TaskState::Paused,
                ..
            } => {}
            TaskUpdate::State {
                async_task_id,
                state,
                summary,
            } => {
                if self.turn.as_ref() == Some(&async_task_id) {
                    self.turn = None;
                    let error = summary.unwrap_or_default();
                    let problem = (state == TaskState::Failed)
                        .then(|| Text::agent_failed.fill(&[("error", &error)]));
                    self.end_if_idle(tree, problem);
                } else if let Some(at) = self.tasks.iter().position(|it| it.id == async_task_id) {
                    self.end_task(tree, at, state);
                }
            }
        }
    }

    fn end_task(&mut self, tree: &mut Tree, at: usize, state: TaskState) {
        let task = self.tasks.remove(at);
        self.task_ended = Some(Instant::now());
        let name = tree.element(task.title).text.clone();
        tree.remove(task.row);
        let (text, color) = match state {
            TaskState::Failed => (Text::task_failed, Token::Danger),
            TaskState::Stopped => (Text::task_stopped, Token::Muted),
            _ => return,
        };
        self.add_line(tree, text.fill(&[("task", &name)]), color);
    }

    fn offer_models(&mut self, tree: &mut Tree, options: Vec<SessionConfigOption>) {
        self.model = options.into_iter().find_map(|option| {
            let SessionConfigKind::Select(select) = option.kind else {
                return None;
            };
            if option.category != Some(SessionConfigOptionCategory::Model) {
                return None;
            }
            let models = match select.options {
                SessionConfigSelectOptions::Ungrouped(models) => models,
                SessionConfigSelectOptions::Grouped(groups) => {
                    groups.into_iter().flat_map(|group| group.options).collect()
                }
                _ => return None,
            };
            let models = models.into_iter().map(|model| {
                let value = model.value.to_string();
                // Its name doesn't say which model that is.
                let name = match model.description {
                    Some(which) if value == "default" => format!("{which} · {}", model.name),
                    _ => model.name,
                };
                (value, name)
            });
            offer(tree, "agent_model", models);
            Some((option.id, select.current_value.to_string()))
        });
    }

    /// The title of the step the agent is on.
    fn current_step<'a>(&self, tree: &'a Tree) -> &'a str {
        (self.newest_step.as_ref())
            .and_then(|id| self.steps.get(id))
            .filter(|step| {
                use ToolCallStatus::*;
                matches!(step.call.status, Pending | InProgress)
            })
            .map_or("", |step| &tree.element(step.title).text)
    }

    /// The turn is over, with what went wrong, if anything did.
    /// The agent answered a prompt, or couldn't.
    fn done(&mut self, tree: &mut Tree, problem: Option<String>) {
        self.prompts = self.prompts.saturating_sub(1);
        self.end_if_idle(tree, problem);
    }

    /// A prompt or a turn of the agent's own is over, and maybe there's another.
    fn end_if_idle(&mut self, tree: &mut Tree, problem: Option<String>) {
        if self.prompts == 0 && self.turn.is_none() {
            return self.end(tree, problem);
        }
        self.close_message(tree);
        if let Some(problem) = problem {
            self.problem(tree, problem);
        }
    }

    /// The agent is gone, and with it what it was doing.
    fn gone(&mut self, tree: &mut Tree, problem: Option<String>) {
        (self.prompts, self.adding, self.loading) = (0, 0, false);
        self.turn = None;
        while !self.tasks.is_empty() {
            self.end_task(tree, 0, TaskState::Stopped);
        }
        self.end(tree, problem);
    }

    /// The agent has nothing more to do.
    fn end(&mut self, tree: &mut Tree, problem: Option<String>) {
        self.close_message(tree);
        self.drop_cards(tree);
        self.acts.clear();
        self.acting = false;
        self.working = false;
        self.unseen = true;
        self.news = Some(Toast::AgentDone);
        if let Some(problem) = problem {
            self.problem(tree, problem);
        }
    }

    fn problem(&mut self, tree: &mut Tree, text: String) {
        self.add_line(tree, text, Token::Danger);
    }

    fn add_line(&mut self, tree: &mut Tree, text: String, color: Token) {
        tree.append(
            self.rows,
            Element {
                color: Some(color),
                ..words(&text)
            },
        );
    }

    fn add_text(&mut self, tree: &mut Tree, chunk: ContentChunk) {
        let ContentBlock::Text(text) = chunk.content else {
            return;
        };
        if (self.message.as_ref()).is_some_and(|message| message.id != chunk.message_id) {
            self.close_message(tree);
        }
        let rows = self.rows;
        let message = self.message.get_or_insert_with(|| Message {
            id: chunk.message_id,
            text: String::new(),
            shown: 0,
            holder: tree.append(rows, column()),
            blocks: Vec::new(),
            groups: Vec::new(),
        });
        message.text.push_str(&text.text);
    }

    /// Ends the message that was growing, and shows what was said meanwhile after it.
    fn close_message(&mut self, tree: &mut Tree) {
        if let Some(message) = self.message.take() {
            self.finish(tree, message);
        }
        for text in std::mem::take(&mut self.waiting) {
            self.add_bubble(tree, &text);
        }
        for bubble in tree.children(self.later).to_vec() {
            tree.remove(bubble);
        }
        change(tree, self.later, |e| e.hidden = true);
    }

    /// Gives a message its copy buttons.
    fn finish(&mut self, tree: &mut Tree, mut message: Message) {
        message.shown = message.text.len();
        message.draw(tree, false);
        if message.blocks.is_empty() {
            return tree.remove(message.holder);
        }
        for (block, id) in &message.blocks {
            if let Block::Code(code) = block {
                let corner = tree.children(*id)[1];
                self.add_copy(tree, corner, code.clone(), Text::copy_code);
            }
        }
        let row = tree.append(message.holder, across());
        self.add_copy(tree, row, message.text, Text::copy_message);
    }

    fn add_copy(&mut self, tree: &mut Tree, holder: Id, copied: String, tooltip: Text) {
        let copy = tree.append(
            holder,
            Element {
                pressable: true,
                focusable: true,
                quiet: true,
                tooltip: tooltip.get().into(),
                width: Some(Length::Px(32.0)),
                height: Some(Length::Px(32.0)),
                radius: Some(Space::Px(16.0)),
                align: Some(Align::Center),
                justify: Some(Justify::Center),
                ..Element::new(Kind::Box)
            },
        );
        tree.append(copy, icon(IconName::Copy, Token::Muted));
        self.copies.insert(copy, (copied, None));
    }

    fn add_step(&mut self, tree: &mut Tree, call: ToolCall) {
        self.close_message(tree);
        let holder = tree.append(
            self.rows,
            Element {
                background: Some(Token::Background),
                radius: Some(Space::Px(12.0)),
                font: Some(Font::Mono),
                font_size: Some(TextSize::S),
                color: Some(Token::Muted),
                ..Element::new(Kind::Box)
            },
        );
        let row = tree.append(
            holder,
            Element {
                pressable: true,
                focusable: true,
                quiet: true,
                gap: Some(Space::S),
                height: Some(Length::Px(32.0)),
                radius: Some(Space::Px(12.0)),
                align: Some(Align::Center),
                ..across()
            },
        );
        tree.append(row, room(4.0, 0.0));
        let title = tree.append(row, Element::new(Kind::Text));
        tree.append(row, growing());
        let note = tree.append(row, Element::new(Kind::Text));
        let failed = tree.append(row, Element::new(Kind::Box));
        tree.append(failed, icon(IconName::TriangleAlert, Token::Danger));
        tree.append(row, room(4.0, 0.0));
        let details = tree.append(
            holder,
            Element {
                hidden: true,
                padding: Some(Space::M),
                ..Element::new(Kind::Box)
            },
        );
        let step = Step {
            holder,
            answered: false,
            background: false,
            row,
            title,
            note,
            failed,
            details,
            call,
        };
        step.draw(tree);
        self.newest_step = Some(step.call.tool_call_id.clone());
        self.steps.insert(step.call.tool_call_id.clone(), step);
    }

    fn ask(&mut self, tree: &mut Tree, approval: Approval) {
        let asked = &approval.request.tool_call;
        // The request can leave out what its step already says.
        let mut call = match self.steps.get(&asked.tool_call_id) {
            Some(step) => step.call.clone(),
            None => ToolCall::new(asked.tool_call_id.clone(), ""),
        };
        call.update(asked.fields.clone());
        let what = match call.kind {
            ToolKind::Execute => Text::asks_command,
            ToolKind::Edit | ToolKind::Delete | ToolKind::Move => Text::asks_file,
            _ => Text::asks_tool,
        };
        let options = approval.request.options.clone();
        let lines = details(&call, true);
        self.add_card(tree, what, lines, &options, Asks::Agent(approval.into()));
    }

    /// Shows the agent's questions. A form with a field the card can't show is cancelled.
    fn question(&mut self, tree: &mut Tree, form: Form) {
        if !question::can_show(&form.schema) {
            return;
        }
        let id = self.open_card(tree);
        let questions = Questions::add(tree, id, form);
        self.cards.push(Card {
            id,
            asks: Mutex::new(Asks::Questions(questions.into())),
            options: Vec::new(),
        });
    }

    /// The open questions, and where their cards are.
    fn questions(&mut self) -> impl Iterator<Item = (usize, &mut Questions)> {
        self.cards.iter_mut().enumerate().filter_map(|(at, card)| {
            match card.asks.get_mut().expect("nothing locks it") {
                Asks::Questions(questions) => Some((at, &mut **questions)),
                _ => None,
            }
        })
    }

    fn answer(&mut self, tree: &mut Tree, at: usize, action: ElicitationAction) {
        if let Asks::Questions(questions) = self.close_card(tree, at) {
            questions.answer(action);
        }
    }

    /// Lets a tool of Placefinder's do something, or asks the person first.
    fn judge(&mut self, tree: &mut Tree, act: Act, known: &Known, here: Option<&Address>) {
        let address = act.address().and_then(|it| Address::parse(it).ok());
        // Loading the Place they're in again leaves them where they are.
        if act.in_window && act.tool == "load_place" && here.is_some() && address.as_ref() == here {
            return act.allow();
        }
        let site = address.as_ref().and_then(site);
        let strange = site.clone().filter(|site| {
            !self.sites.contains(site) && !address.is_some_and(|address| known.has(&address))
        });
        // A Portal in front of them changes nothing until they walk in.
        let shows = act.tool == "open_portal" && site.is_none();
        let (what, line, asks) = if let Some(site) = strange {
            let line = act.address().unwrap_or_default().to_string();
            (Text::asks_address, line, Asks::Site(act, site))
        } else if act.in_window && !self.may_act && !shows {
            let line = format!("{} {}", act.tool, act.arguments);
            (Text::asks_window, line, Asks::Act(act))
        } else {
            return self.let_go(act);
        };
        let options = [
            PermissionOptionKind::AllowOnce,
            PermissionOptionKind::RejectOnce,
        ]
        .map(|kind| PermissionOption::new(format!("{kind:?}"), "", kind));
        self.add_card(tree, what, vec![(None, line)], &options, asks);
    }

    /// Lets go what asked the same question.
    fn let_go_others(&mut self, tree: &mut Tree) {
        for card in std::mem::take(&mut self.cards) {
            match card.asks.into_inner().expect("nothing locks it") {
                Asks::Act(act) => {
                    tree.remove(card.id);
                    self.let_go(act);
                }
                asks => self.cards.push(Card {
                    asks: Mutex::new(asks),
                    ..card
                }),
            }
        }
        let none = self.cards.is_empty();
        change(tree, self.asking, |e| e.hidden = none);
    }

    fn let_go(&mut self, act: Act) {
        match act.in_window {
            true => self.acts.push(act),
            false => act.allow(),
        }
    }

    fn open_card(&mut self, tree: &mut Tree) -> Id {
        self.close_message(tree);
        self.unseen = true;
        self.news = Some(Toast::AgentAsks);
        let another_is_open = tree.element(self.rows).hidden;
        change(tree, self.asking, |e| e.hidden = another_is_open);
        tree.append(
            self.asking,
            Element {
                padding: Some(Space::L),
                gap: Some(Space::M),
                border: Some(Space::Px(1.0)),
                border_color: Some(Token::Accent),
                radius: Some(Space::Px(20.0)),
                ..Element::new(Kind::Box)
            },
        )
    }

    fn close_card(&mut self, tree: &mut Tree, at: usize) -> Asks {
        let card = self.cards.remove(at);
        tree.remove(card.id);
        let none = self.cards.is_empty();
        change(tree, self.asking, |e| e.hidden = none);
        card.asks.into_inner().expect("nothing locks it")
    }

    fn add_card(
        &mut self,
        tree: &mut Tree,
        what: Text,
        lines: Vec<(Option<Token>, String)>,
        options: &[PermissionOption],
        asks: Asks,
    ) {
        let id = self.open_card(tree);
        tree.append(
            id,
            Element {
                bold: Some(true),
                ..words(what.get())
            },
        );
        let holder = tree.append(id, code_box());
        append_lines(tree, holder, lines);
        let alone = |kind| options.iter().filter(|o| o.kind == kind).count() == 1;
        // The agent's own names tell several of a kind apart, and are too long for a row.
        let named = !options.iter().all(|option| alone(option.kind));
        let buttons = tree.append(
            id,
            Element {
                direction: Some(match named {
                    true => Direction::Vertical,
                    false => Direction::Horizontal,
                }),
                gap: Some(Space::S),
                ..Element::new(Kind::Box)
            },
        );
        let options = options
            .iter()
            .map(|option| {
                let text = match option.kind {
                    PermissionOptionKind::AllowOnce if !named => Text::allow_once.get().into(),
                    PermissionOptionKind::AllowAlways if !named => Text::allow_always.get().into(),
                    PermissionOptionKind::RejectOnce if !named => Text::deny_once.get().into(),
                    PermissionOptionKind::RejectAlways if !named => Text::deny_always.get().into(),
                    _ => short(&option.name, LONGEST_NAME),
                };
                let main = option.kind == PermissionOptionKind::AllowOnce;
                let button = card_button(tree, buttons, main, text);
                tree.update(button, |e| {
                    e.grow = !named;
                    e.tooltip = option.name.clone();
                });
                (button, option.option_id.clone())
            })
            .collect();
        self.cards.push(Card {
            id,
            asks: Mutex::new(asks),
            options,
        });
    }

    /// Does what a button in the rows is for.
    fn press(&mut self, tree: &mut Tree, pressed: Id, clipboard: &mut Clipboard, now: f32) {
        if let Some((text, copied)) = self.copies.get_mut(&pressed) {
            match clipboard.set_text(text.clone()) {
                Ok(()) => *copied = Some(now),
                Err(e) => error!("can't copy: {e}"),
            }
        } else if let Some(task) = self.tasks.iter().find(|task| task.stop == pressed) {
            if let Some(chat) = &self.chat {
                chat.stop_task(task.id.clone());
            }
        } else if let Some(step) = self.steps.values().find(|step| step.row == pressed) {
            let hidden = !tree.element(step.details).hidden;
            tree.update(step.details, |e| e.hidden = hidden);
            step.draw(tree);
        } else if let Some((at, option)) = self.cards.iter().enumerate().find_map(|(at, card)| {
            let option = card.options.iter().find(|(button, _)| *button == pressed)?;
            Some((at, option.1.clone()))
        }) {
            let yes = option.0.as_ref() == format!("{:?}", PermissionOptionKind::AllowOnce);
            match self.close_card(tree, at) {
                Asks::Agent(approval) => approval.answer(option),
                Asks::Act(act) if yes => {
                    self.may_act = true;
                    self.let_go(act);
                    self.let_go_others(tree);
                }
                Asks::Site(act, site) if yes => {
                    self.sites.push(site);
                    self.let_go(act);
                }
                Asks::Act(_) | Asks::Site(..) | Asks::Questions(_) => {}
            }
        } else {
            let answered = (self.questions())
                .find_map(|(at, questions)| Some((at, questions.press(tree, pressed)?)));
            if let Some((at, action)) = answered {
                self.answer(tree, at, action);
            }
        }
    }

    /// Shows for a moment that a button copied.
    fn show_copied(&mut self, tree: &mut Tree, now: f32) {
        for (&button, (_, copied)) in &mut self.copies {
            let Some(since) = *copied else { continue };
            let done = now - since > COPIED;
            if done {
                *copied = None;
            }
            let shown = tree.children(button)[0];
            change(tree, shown, |e| {
                let (icon, color) = match done {
                    true => (IconName::Copy, Token::Muted),
                    false => (IconName::Check, Token::Accent),
                };
                (e.icon, e.color) = (Some(icon), Some(color));
            });
        }
    }
}

impl Message {
    /// Shows more of the text, at an even pace though it comes in bursts. Whether there was more.
    fn show_more(&mut self, seconds: f32) -> bool {
        let rest = &self.text[self.shown..];
        let more = (rest.chars().count() as f32 * seconds / BEHIND).ceil() as usize;
        self.shown += rest.chars().take(more).map(char::len_utf8).sum::<usize>();
        more > 0
    }

    /// Draws the blocks that changed, which are the last ones while it grows.
    fn draw(&mut self, tree: &mut Tree, growing: bool) {
        let blocks = message::blocks(&self.text[..self.shown], growing);
        let same = (self.blocks.iter().zip(&blocks))
            .take_while(|((drawn, _), block)| drawn == *block)
            .count();
        for (_, id) in self.blocks.drain(same..) {
            tree.remove(id);
        }
        for group in self.groups.drain(same.div_ceil(GROUP)..) {
            tree.remove(group);
        }
        for block in blocks.into_iter().skip(same) {
            if self.blocks.len() == self.groups.len() * GROUP {
                self.groups.push(tree.append(self.holder, column()));
            }
            let group = *self.groups.last().expect("one was just added");
            let id = append_block(tree, group, &block);
            self.blocks.push((block, id));
        }
    }
}

impl Task {
    fn new(tree: &mut Tree, holder: Id, id: String, description: &str) -> Self {
        let row = tree.append(
            holder,
            Element {
                align: Some(Align::Center),
                gap: Some(Space::S),
                font: Some(Font::Mono),
                font_size: Some(TextSize::S),
                ..across()
            },
        );
        tree.append(row, room(0.0, 0.0));
        tree.append(row, icon(IconName::Clock, Token::Muted));
        let title = Element {
            text: first_line(description),
            ..Element::new(Kind::Text)
        };
        let title = tree.append(row, title);
        tree.append(row, growing());
        let time = Element {
            color: Some(Token::Muted),
            ..Element::new(Kind::Text)
        };
        let time = tree.append(row, time);
        let stop = Element {
            pressable: true,
            focusable: true,
            quiet: true,
            radius: Some(Space::Px(14.0)),
            align: Some(Align::Center),
            justify: Some(Justify::Center),
            tooltip: Text::stop_task.get().into(),
            ..room(28.0, 28.0)
        };
        let stop = tree.append(row, stop);
        tree.append(stop, icon(IconName::X, Token::Muted));
        Task {
            id,
            row,
            title,
            time,
            stop,
            began: Instant::now(),
        }
    }
}

/// The first line of a text, as long as a row has room for.
fn first_line(text: &str) -> String {
    short(text.lines().next().unwrap_or_default(), LONGEST_STEP)
}

/// How long ago something began, in minutes and seconds.
fn time_since(began: Instant) -> String {
    let seconds = began.elapsed().as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl Step {
    fn draw(&self, tree: &mut Tree) {
        let call = &self.call;
        let (title, note) = match diffs(call).next() {
            Some((path, _, _)) => {
                let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
                let (mut out, mut into) = (0, 0);
                for (_, old, new) in diffs(call) {
                    let (old, new) = message::changed(old, new);
                    (out, into) = (out + old.len(), into + new.len());
                }
                let note = match out {
                    0 => format!("+{into}"),
                    _ => format!("+{into} −{out}"),
                };
                (name.to_string(), note)
            }
            None => (
                tools::title(call.title.lines().next().unwrap_or_default()).to_string(),
                match self.background {
                    true => Text::step_in_background.get().into(),
                    false => String::new(),
                },
            ),
        };
        change(tree, self.title, |e| e.text = short(&title, LONGEST_STEP));
        change(tree, self.note, |e| e.text = note);
        let failed = call.status == ToolCallStatus::Failed;
        change(tree, self.failed, |e| e.hidden = !failed);
        if !tree.element(self.details).hidden {
            for line in tree.children(self.details).to_vec() {
                tree.remove(line);
            }
            append_lines(tree, self.details, details(call, false));
        }
    }
}

/// The files a step changes: the path, and the text before and after.
fn diffs(call: &ToolCall) -> impl Iterator<Item = (String, &str, &str)> {
    call.content.iter().filter_map(|content| match content {
        ToolCallContent::Diff(diff) => Some((
            diff.path.display().to_string(),
            diff.old_text.as_deref().unwrap_or_default(),
            diff.new_text.as_str(),
        )),
        _ => None,
    })
}

/// What a step does and what came out of it, as lines with their colors. `asking` shows all of a
/// command and nothing else, since that's what the person says yes to.
fn details(call: &ToolCall, asking: bool) -> Vec<(Option<Token>, String)> {
    let mut lines = Vec::new();
    let mut add = |color, text: &str| {
        lines.extend(text.lines().map(|line| (color, line.to_string())));
    };
    let command = (call.raw_input.as_ref())
        .filter(|_| call.kind == ToolKind::Execute)
        .and_then(|input| input.get("command")?.as_str());
    if diffs(call).next().is_none() {
        add(Some(Token::Foreground), command.unwrap_or(&call.title));
    }
    for (path, old, new) in diffs(call) {
        add(Some(Token::Foreground), &path);
        let (old, new) = message::changed(old, new);
        for line in old {
            add(Some(Token::Danger), &format!("- {line}"));
        }
        for line in new {
            add(Some(Token::Accent), &format!("+ {line}"));
        }
    }
    if asking && command.is_some() {
        return lines;
    }
    for content in &call.content {
        if let ToolCallContent::Content(content) = content
            && let ContentBlock::Text(text) = &content.content
        {
            add(None, message::unfenced(&text.text));
        }
    }
    if lines.len() > MOST_LINES {
        lines.truncate(MOST_LINES);
        lines.push((None, "…".into()));
    }
    lines
}

fn append_lines(tree: &mut Tree, holder: Id, lines: Vec<(Option<Token>, String)>) {
    let text = tree.append(holder, words(""));
    for (at, (color, line)) in lines.into_iter().enumerate() {
        let start = if at == 0 { "" } else { "\n" };
        tree.append(
            text,
            Element {
                text: format!("{start}{line}"),
                color,
                ..Element::new(Kind::Span)
            },
        );
    }
}

fn append_block(tree: &mut Tree, holder: Id, block: &Block) -> Id {
    match block {
        Block::Paragraph(spans) => append_spans(tree, holder, spans),
        Block::Heading(level, spans) => {
            let id = append_spans(tree, holder, spans);
            tree.update(id, |e| {
                e.bold = Some(true);
                e.font_size = (*level < 3).then_some(TextSize::L);
            });
            id
        }
        Block::Quote(spans) => {
            let row = tree.append(
                holder,
                Element {
                    gap: Some(Space::M),
                    color: Some(Token::Muted),
                    ..across()
                },
            );
            let edge = Element {
                width: Some(Length::Px(2.0)),
                background: Some(Token::Line),
                ..Element::new(Kind::Box)
            };
            tree.append(row, edge);
            let rest = tree.append(row, growing());
            append_spans(tree, rest, spans);
            row
        }
        Block::Line => {
            let line = Element {
                height: Some(Length::Px(1.0)),
                background: Some(Token::Line),
                ..Element::new(Kind::Box)
            };
            tree.append(holder, line)
        }
        Block::Table(rows) => append_table(tree, holder, rows),
        Block::Picture(path, alt) => {
            let Some((src, width)) = picture::open(path) else {
                let text = format!("{alt} ({path})");
                return append_spans(tree, holder, &vec![(Style::Plain, text)]);
            };
            let width = match width < SMALL_PICTURE {
                true => Length::Px(width as f32),
                false => Length::Fill,
            };
            // The column would stretch a small picture.
            let row = tree.append(holder, across());
            let picture = Element {
                src,
                width: Some(width),
                ..Element::new(Kind::Image)
            };
            tree.append(row, picture);
            row
        }
        Block::Item(depth, marker, spans) => {
            let row = tree.append(
                holder,
                Element {
                    gap: Some(Space::S),
                    ..across()
                },
            );
            tree.append(row, room(4.0 + 20.0 * (*depth - 1) as f32, 0.0));
            tree.append(
                row,
                Element {
                    text: marker.clone(),
                    width: marker.is_empty().then_some(Length::Px(8.0)),
                    color: Some(Token::Muted),
                    ..Element::new(Kind::Text)
                },
            );
            let rest = tree.append(row, growing());
            append_spans(tree, rest, spans);
            row
        }
        Block::Code(code) => {
            let id = tree.append(
                holder,
                Element {
                    direction: Some(Direction::Horizontal),
                    ..code_box()
                },
            );
            let code = Element {
                grow: true,
                ..words(code)
            };
            tree.append(id, code);
            // For its copy button, which is taller than a line but doesn't make the box taller.
            let corner = Element {
                justify: Some(Justify::Center),
                ..room(32.0, 19.0)
            };
            tree.append(id, corner);
            id
        }
    }
}

/// Pictures narrower than this keep their size, and wider ones fill the chat's width.
const SMALL_PICTURE: u32 = 400;

/// The fewest and most characters a column's share of the width goes by.
const COLUMN: (usize, usize) = (6, 40);

fn append_table(tree: &mut Tree, holder: Id, rows: &[Vec<Spans>]) -> Id {
    let length = |cell: &Spans| {
        cell.iter()
            .map(|(_, text)| text.chars().count())
            .sum::<usize>()
    };
    let mut widths = vec![0; rows.first().map_or(0, Vec::len)];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = length(cell).clamp(COLUMN.0, COLUMN.1).max(*width);
        }
    }
    let all: usize = widths.iter().sum();
    let table = tree.append(
        holder,
        Element {
            border: Some(Space::Px(1.0)),
            border_color: Some(Token::Line),
            radius: Some(Space::Px(12.0)),
            font_size: Some(TextSize::S),
            ..Element::new(Kind::Box)
        },
    );
    for (at, cells) in rows.iter().enumerate() {
        if at > 0 {
            append_block(tree, table, &Block::Line);
        }
        let row = tree.append(table, across());
        for (cell, width) in cells.iter().zip(&widths) {
            let holder = tree.append(
                row,
                Element {
                    width: Some(Length::Percent(100.0 * *width as f32 / all as f32)),
                    padding: Some(Space::S),
                    bold: (at == 0).then_some(true),
                    ..Element::new(Kind::Box)
                },
            );
            append_spans(tree, holder, cell);
        }
    }
    table
}

fn append_spans(tree: &mut Tree, holder: Id, spans: &Spans) -> Id {
    let text = tree.append(holder, words(""));
    for (style, words) in spans {
        if let Style::Link(target) = style {
            let link = Element {
                text: words.clone(),
                target: target.clone(),
                ..Element::new(Kind::Link)
            };
            tree.append(text, link);
            continue;
        }
        tree.append(
            text,
            Element {
                text: words.clone(),
                bold: (*style == Style::Bold).then_some(true),
                font: (*style == Style::Code).then_some(Font::Mono),
                ..Element::new(Kind::Span)
            },
        );
    }
    text
}

/// What the person said.
fn add_bubble(tree: &mut Tree, holder: Id, text: &str, color: Token) {
    let row = tree.append(holder, across());
    tree.append(row, room(160.0, 0.0));
    let bubble = tree.append(
        row,
        Element {
            grow: true,
            padding: Some(Space::M),
            background: Some(Token::Raised),
            color: Some(color),
            radius: Some(Space::Px(12.0)),
            ..Element::new(Kind::Box)
        },
    );
    tree.append(bubble, words(text));
}

/// Text that wraps, inside long words too, as paths are.
fn words(text: &str) -> Element {
    Element {
        text: text.into(),
        break_words: true,
        ..Element::new(Kind::Text)
    }
}

fn column() -> Element {
    Element {
        gap: Some(Space::S),
        ..Element::new(Kind::Box)
    }
}

/// A box that takes the room that's left.
fn growing() -> Element {
    Element {
        grow: true,
        ..Element::new(Kind::Box)
    }
}

fn across() -> Element {
    Element {
        direction: Some(Direction::Horizontal),
        ..Element::new(Kind::Box)
    }
}

/// Empty space, in logical pixels.
fn room(width: f32, height: f32) -> Element {
    Element {
        width: Some(Length::Px(width)),
        height: Some(Length::Px(height)),
        ..Element::new(Kind::Box)
    }
}

fn icon(icon: IconName, color: Token) -> Element {
    Element {
        icon: Some(icon),
        color: Some(color),
        font_size: Some(TextSize::Px(14.0)),
        ..Element::new(Kind::Icon)
    }
}

/// A button of a card, filled if it's the main one.
fn card_button(tree: &mut Tree, holder: Id, main: bool, text: String) -> Id {
    let button = tree.append(
        holder,
        Element {
            pressable: true,
            focusable: true,
            height: Some(Length::Px(32.0)),
            radius: Some(Space::Px(16.0)),
            align: Some(Align::Center),
            justify: Some(Justify::Center),
            background: Some(if main { Token::Accent } else { Token::Raised }),
            color: main.then_some(Token::Background),
            bold: main.then_some(true),
            border: Some(Space::Px(1.0)),
            border_color: Some(if main { Token::Accent } else { Token::Line }),
            ..across()
        },
    );
    tree.append(button, room(16.0, 0.0));
    tree.append(
        button,
        Element {
            text,
            font_size: Some(TextSize::S),
            ..Element::new(Kind::Text)
        },
    );
    tree.append(button, room(16.0, 0.0));
    button
}

fn code_box() -> Element {
    Element {
        padding: Some(Space::M),
        background: Some(Token::Background),
        radius: Some(Space::Px(12.0)),
        font: Some(Font::Mono),
        font_size: Some(TextSize::S),
        ..Element::new(Kind::Box)
    }
}

/// Fills a menu with the agent's own choices: the value and name of each.
fn offer(tree: &mut Tree, menu: &str, choices: impl Iterator<Item = (String, String)>) {
    let select = find(tree, menu);
    for item in tree.children(select).to_vec() {
        tree.remove(item);
    }
    for (value, text) in choices {
        tree.append(
            select,
            Element {
                text,
                value: Value::Text(value),
                quiet: true,
                padding: Some(Space::S),
                radius: Some(Space::Px(16.0)),
                ..Element::new(Kind::Item)
            },
        );
    }
}

/// Does what's pressed or typed asks for.
fn act(
    mut events: MessageReader<Event>,
    bars: Query<
        &UiRoot,
        (
            Or<(With<Buttons>, With<Menu>, With<ChatBox>)>,
            Without<Panel>,
        ),
    >,
    panel: Single<(Entity, &mut UiRoot, &Drawn, &mut Panel)>,
    mut agent: ResMut<Agent>,
    status: Res<Status>,
    time: Res<Time<Real>>,
    mut clipboard: ResMut<Clipboard>,
    mut inputs: Query<&mut EditableText>,
    (own, mode, on, mut chats): (Res<ChatFolder>, Res<ChatMode>, Res<ChatOn>, ResMut<Chats>),
    (mut expanded, mut saving): (ResMut<ChatExpanded>, ResMut<Saving>),
    immersive: IsImmersive,
    mut sheet: ResMut<OpenSheet>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    let (root, mut ui, drawn, mut panel) = panel.into_inner();
    let now = time.elapsed_secs();
    if status.is_changed() {
        agent.place = place_folder(&status);
    }
    if mode.is_changed() {
        panel.default_mode = mode.id().into();
        if !panel.talked {
            panel.set_mode(mode.id());
        }
    }
    for event in events.read() {
        if let Ok(bar) = bars.get(event.root) {
            let pressed = event.kind == EventKind::Activate;
            let id = bar.tree.element(event.element).id.as_str();
            if pressed && id == "hide_box" {
                panel.box_hidden = true;
                continue;
            }
            if !pressed || !on.0 || immersive.in_headset() || !["chat", "box"].contains(&id) {
                continue;
            }
            panel.box_hidden = false;
            sheet.toggle(Sheet::Chat);
            if !sheet.any() {
                focus.clear();
                continue;
            }
        } else if event.root != root || !ui.tree.contains(event.element) {
            continue;
        } else {
            let tree = &mut ui.tree;
            let id = tree.element(event.element).id.clone();
            let mut typed = None;
            let sure = std::mem::take(&mut panel.sure);
            match (&event.kind, id.as_str()) {
                (EventKind::Submit(text), "text") => typed = Some(text.clone()),
                (EventKind::Change(Value::Text(text)), "text") => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    let untouched = panel.chat.is_none() && tree.children(panel.rows).is_empty();
                    if untouched {
                        panel.folder = panel.next_folder(&own);
                        panel.start(tree, &agent, Begin::New);
                    }
                    panel.wake(tree, &agent);
                    continue;
                }
                (EventKind::Change(Value::Text(mode)), "agent_mode") => {
                    panel.set_mode(mode);
                    continue;
                }
                (EventKind::Change(Value::Text(model)), "agent_model") => {
                    let talk: &mut Talk = &mut panel;
                    if let (Some(chat), Some((option, now))) = (&talk.chat, &mut talk.model) {
                        chat.set_option(option.clone(), model.clone());
                        *now = model.clone();
                    }
                    continue;
                }
                (EventKind::Activate, "send") => {
                    let text = tree.element(find(tree, "text")).value.text();
                    if panel.working && text.trim().is_empty() {
                        panel.stop(tree);
                    } else {
                        typed = Some(text.into());
                    }
                }
                (EventKind::Activate, "new" | "new_too" | "start_next") => {
                    let folder = panel.next_folder(&own);
                    panel.begin(tree, folder);
                }
                (EventKind::Activate, "fold" | "unfold") => panel.folded = id == "fold",
                (EventKind::Activate, "expand") => {
                    expanded.0 = !expanded.0;
                    saving.flag("chat_expanded", expanded.0);
                }
                (EventKind::Activate, "archived") => panel.archived = !panel.archived,
                (EventKind::Activate, "archive") => {
                    let mut archived = false;
                    if let Some(id) = &panel.id {
                        chats.change(id, |chat| {
                            chat.archived = !chat.archived;
                            archived = chat.archived;
                        });
                    }
                    if archived {
                        let folder = panel.next_folder(&own);
                        panel.begin(tree, folder);
                    }
                }
                (EventKind::Activate, "delete") if !sure => {
                    panel.sure = true;
                    continue;
                }
                (EventKind::Activate, "delete") => {
                    let at = panel.at;
                    let folder = panel.next_folder(&own);
                    panel.begin(tree, folder);
                    let talk = panel.take(tree, at);
                    if let Some(id) = &talk.id {
                        chats.remove(id);
                    }
                    panel.ending.delete(talk, &agent);
                }
                (EventKind::Submit(title), "name_input") => {
                    if !title.trim().is_empty() {
                        (panel.title, panel.named) = (title.trim().into(), true);
                        if let Some(id) = &panel.id {
                            chats.change(id, |chat| chat.title = title.clone());
                        }
                    }
                    focus.clear();
                }
                (EventKind::Activate, "name" | "folder") => {
                    if let Some(input) = drawn.entity(find(tree, &format!("{id}_input"))) {
                        focus.set(input, FocusCause::Navigated);
                    }
                    continue;
                }
                (EventKind::Submit(text), "folder_input") => {
                    let Some(folder) = typed_folder(text) else {
                        panel.missing = Some(text.clone());
                        continue;
                    };
                    panel.choose(tree, folder);
                    focus.clear();
                }
                (EventKind::Activate, "work_here") => {
                    if let Some(folder) = place_folder(&status) {
                        panel.choose(tree, folder);
                    }
                }
                (EventKind::Activate, "done") => continue,
                (EventKind::Activate, "sign_in_plan") => {
                    panel.sign_in.start(agent.auth, "--claudeai");
                }
                (EventKind::Activate, "sign_in_console") => {
                    panel.sign_in.start(agent.auth, "--console");
                }
                (EventKind::Activate, "install") => {
                    panel.install_failed = None;
                    panel.install = panel.offer.clone().map(Install::start);
                }
                (EventKind::Activate, "sign_in_cancel") => {
                    panel.install = None;
                    panel.sign_in.cancel();
                }
                (EventKind::Activate, _)
                    if let Some(row) = panel.list.iter().find(|row| row.row == event.element) =>
                {
                    if let Some(chat) = chats.get(&row.id).cloned() {
                        panel.open(tree, &agent, &chat);
                    }
                }
                (EventKind::Activate, _) => {
                    panel.press(tree, event.element, &mut clipboard, now);
                    continue;
                }
                (EventKind::Change(_), _) => {
                    panel.questions().for_each(|(_, it)| it.draw(tree));
                    continue;
                }
                (EventKind::Submit(_), _) => {
                    let answered = panel.questions().find_map(|(at, questions)| {
                        Some((at, questions.submit(tree, event.element)?))
                    });
                    let Some((at, action)) = answered else {
                        continue;
                    };
                    panel.answer(tree, at, action);
                }
                _ => continue,
            }
            if let Some(typed) = typed {
                // The default folder may have changed since it opened.
                let here = panel.next_folder(&own);
                let elsewhere = panel.chat.is_none() || panel.folder != here;
                if !panel.talked && elsewhere && !typed.trim().is_empty() {
                    panel.begin(tree, here);
                    panel.start(tree, &agent, Begin::New);
                }
                panel.wake(tree, &agent);
                let began = !panel.talked;
                if panel.send(tree, &typed) {
                    if began {
                        panel.chosen = None;
                    }
                    let input = find(tree, "text");
                    tree.update(input, |e| e.value = Value::default());
                    if let Some(mut input) =
                        (drawn.entity(input)).and_then(|e| inputs.get_mut(e).ok())
                    {
                        input.clear();
                    }
                }
            }
        }
        // In a headset the focus would keep the keyboard open.
        if sheet.is(Sheet::Chat)
            && !immersive.in_headset()
            && let Some(input) = drawn.entity(find(&ui.tree, "text"))
        {
            commands.entity(input).insert(EscapeCloses);
            focus.set(input, FocusCause::Navigated);
        }
    }
    panel.show_copied(&mut ui.tree, now);
}

/// Turning the chat off in settings ends its conversations.
/// Waits for the first Place, since the agent is told its folder as it starts.
fn reopen(
    mut asked: ResMut<Reopen>,
    status: Res<Status>,
    (agent, chats, on): (Res<Agent>, Res<Chats>, Res<ChatOn>),
    immersive: IsImmersive,
    panel: Single<(&mut UiRoot, &mut Panel)>,
    mut sheet: ResMut<OpenSheet>,
) {
    if asked.0.is_none() || status.current.is_none() {
        return;
    }
    let Some(chat) = asked.0.take().and_then(|id| chats.get(&id)) else {
        return;
    };
    if on.0 {
        let (mut ui, mut panel) = panel.into_inner();
        panel.open(&mut ui.tree, &agent, chat);
        // The headset's panel opens where the person asks for it.
        if !immersive.in_headset() {
            sheet.0 = Some(Sheet::Chat);
        }
    }
}

fn turn_off(
    on: Res<ChatOn>,
    panel: Single<(&mut UiRoot, &mut Panel)>,
    mut bars: Query<&mut UiRoot, (With<Buttons>, Without<Panel>)>,
    mut sheet: ResMut<OpenSheet>,
) {
    if !on.is_changed() {
        return;
    }
    for mut bar in &mut bars {
        let button = find(&bar.tree, "chat");
        change(&mut bar.tree, button, |e| e.hidden = !on.0);
    }
    if !on.0 {
        let (mut ui, mut panel) = panel.into_inner();
        panel.begin(&mut ui.tree, PathBuf::new());
        while panel.at > 0 {
            let talk = panel.take(&mut ui.tree, 0);
            panel.ending.end(talk.chat);
        }
        panel.chosen = None;
        panel.install = None;
        panel.sign_in.cancel();
        if sheet.is(Sheet::Chat) {
            sheet.0 = None;
        }
    }
}

/// The person's own input ends what the agent does in their window, which it then has to ask for
/// again.
fn take_over(
    mut panel: Single<&mut Panel>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    hands: Option<Res<Hands>>,
    in_vr: Option<Res<panels::Panel>>,
    sheet: Res<OpenSheet>,
    time: Res<Time<Real>>,
) {
    let agents = hands.is_some_and(|hands| hands.busy());
    let typed = !agents && keys.get_just_pressed().any(|key| !is_modifier(*key));
    if typed && sheet.is(Sheet::Chat) {
        panel.typed = time.elapsed_secs();
    }
    let pulled = in_vr.is_some_and(|panel| panel.pulled);
    if typed || pulled || mouse.get_just_pressed().next().is_some() {
        for talk in panel.talks.iter_mut().filter(|talk| talk.acting) {
            (talk.may_act, talk.acting) = (false, false);
        }
    }
}

/// Lets the agent act in the person's window. The chat is closed first, since it covers the Place,
/// but not while they type in it, or in a headset, where it's on a panel in the Place.
fn let_act(
    mut panel: Single<&mut Panel>,
    mut sheet: ResMut<OpenSheet>,
    mut focus: ResMut<InputFocus>,
    immersive: IsImmersive,
    time: Res<Time<Real>>,
) {
    let covers = !immersive.in_headset();
    let open = sheet.is(Sheet::Chat);
    panel.closed = if open { 0 } else { panel.closed + 1 };
    if panel.talks.iter().all(|talk| talk.acts.is_empty()) {
        return;
    }
    if open && covers && time.elapsed_secs() - panel.typed > STILL {
        sheet.0 = None;
        focus.clear();
    }
    if covers && panel.closed < GONE {
        return;
    }
    for talk in &mut panel.talks {
        for act in talk.acts.drain(..) {
            talk.acting |= act.tool != "open_portal";
            act.allow();
        }
    }
}

fn listen(
    panel: Single<(&mut UiRoot, &mut Panel)>,
    mut chats: ResMut<Chats>,
    known: Known,
    status: Res<Status>,
    immersive: IsImmersive,
    time: Res<Time<Real>>,
) {
    let here = status.current.as_ref().map(|c| &c.address);
    let (mut ui, mut panel) = panel.into_inner();
    let mut refused = false;
    let mut usage = None;
    for talk in &mut panel.talks {
        while let Some(said) = talk.chat.as_mut().and_then(Chat::next) {
            match said {
                Said::Acts(act) if immersive.in_headset() && !act.works_in_headset() => {
                    act.refuse_in_headset();
                }
                Said::Acts(act) => talk.judge(&mut ui.tree, act, &known, here),
                Said::Usage(now) => usage = Some(now),
                said => {
                    refused |= matches!(said, Said::SignedOut);
                    talk.hear(&mut ui.tree, said);
                }
            }
        }
        if let Some(message) = &mut talk.message
            && message.show_more(time.delta_secs())
        {
            message.draw(&mut ui.tree, true);
        }
        if talk.talked
            && talk.unsaved
            && let Some(id) = &talk.id
        {
            talk.unsaved = false;
            let archived = chats.get(id).is_some_and(|chat| chat.archived);
            chats.put(Saved {
                id: id.clone(),
                folder: talk.folder.clone(),
                title: talk.title.clone(),
                archived,
            });
        }
    }
    if let Some(usage) = usage {
        panel.usage = usage;
    }
    if refused {
        panel.sign_in.refused();
    }
    panel.rest();
}

/// Starts the conversations that had no agent once it's installed.
fn end_install(panel: Single<(&mut UiRoot, &mut Panel)>, agent: Res<Agent>) {
    let (mut ui, mut panel) = panel.into_inner();
    let Some(ended) = panel.install.as_mut().and_then(Install::poll) else {
        return;
    };
    panel.install = None;
    panel.install_failed = ended.err().map(|e| e.to_string());
    if panel.install_failed.is_some() {
        return;
    }
    panel.offer = None;
    panel.sign_in.check(agent.auth);
    for talk in panel.talks.iter_mut().filter(|talk| talk.unstarted) {
        for row in ui.tree.children(talk.rows).to_vec() {
            ui.tree.remove(row);
        }
        talk.unstarted = false;
        if let Some(id) = talk.id.clone() {
            talk.loading = true;
            talk.start(&mut ui.tree, &agent, Begin::Load(id));
        }
    }
}

/// Finds out whether the person is signed in when they open the chat, and when they sign in or out.
fn sign_in(
    panel: Single<(&mut UiRoot, &mut Panel)>,
    agent: Res<Agent>,
    sheet: Res<OpenSheet>,
    mut open: Local<bool>,
) {
    let (mut ui, mut panel) = panel.into_inner();
    let was = std::mem::replace(&mut *open, sheet.is(Sheet::Chat));
    if *open && !was {
        panel.offer = (agent.offer)();
        panel.sign_in.check(agent.auth);
    }
    if panel.sign_in.poll() {
        // The agents that run started without this account.
        let panel = &mut *panel;
        panel.usage.clear();
        if panel.sign_in.signed_in() {
            panel.sign_in.check(agent.auth);
        }
        for talk in &mut panel.talks {
            // Its agent hasn't said everything that was said yet, and nobody asked it anything.
            if talk.loading {
                continue;
            }
            panel.ending.end(talk.chat.take());
            if talk.busy() {
                talk.gone(&mut ui.tree, None);
            }
            if !talk.talked {
                talk.id = None;
            }
        }
    }
}

fn show(
    panel: Single<(&mut UiRoot, &Drawn, &mut Panel)>,
    mut bars: Query<&mut UiRoot, (With<Buttons>, Without<Panel>)>,
    sheet: Res<OpenSheet>,
    status: Res<Status>,
    own: Res<ChatFolder>,
    focus: Res<InputFocus>,
    immersive: IsImmersive,
    menu: Res<MenuOpen>,
    mut toasts: MessageWriter<Toast>,
) {
    let (mut ui, drawn, mut panel) = panel.into_inner();
    let shown = sheet.is(Sheet::Chat);
    if shown {
        panel.unseen = !panel.cards.is_empty();
    }
    // The box says it itself.
    let quiet = shown || panel.boxed(&sheet, &immersive, &menu);
    let news = panel.talks.iter_mut().filter_map(|talk| talk.news.take());
    toasts.write_batch(news.last().filter(|_| !quiet));
    let unseen = panel.talks.iter().any(|talk| talk.unseen);
    for mut bar in &mut bars {
        show_on(&mut bar.tree, "chat", shown);
        let dot = find(&bar.tree, "chat_dot");
        change(&mut bar.tree, dot, |e| e.hidden = shown || !unseen);
    }
    if !shown {
        return;
    }
    let tree = &mut ui.tree;
    let input = drawn.entity(find(tree, "folder_input"));
    let editing = input.is_some() && input == focus.get();
    let input = drawn.entity(find(tree, "name_input"));
    let naming = input.is_some() && input == focus.get();
    let path = tree.element(find(tree, "folder_input")).value.text();
    let missing = editing && panel.missing.as_deref() == Some(path);
    let typed = tree.element(find(tree, "text")).value.text();
    let (empty, blank) = (typed.is_empty(), typed.trim().is_empty());
    let modes = !tree.children(find(tree, "agent_mode")).is_empty();
    let step = panel.current_step(tree).to_string();
    for task in &panel.tasks {
        change(tree, task.time, |e| e.text = time_since(task.began));
    }
    if panel.working {
        light_dots(tree, panel.cards.is_empty().then_some(panel.began));
    }
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    let folder = match panel.talked {
        true => panel.folder.clone(),
        false => panel.next_folder(&own),
    };
    set("title", &|e| e.text = short(panel.title(), LONGEST_TITLE));
    set("name", &|e| {
        e.hidden = editing || naming;
        // There's nothing to change the title of yet.
        e.disabled = !panel.talked;
    });
    set("name_input", &|e| {
        e.hidden = !naming;
        if !naming {
            e.value = Value::Text(panel.title().into());
        }
    });
    set("folder_row", &|e| e.hidden = editing || naming);
    let place = place_folder(&status);
    let next = panel.chosen.as_ref().unwrap_or(&folder);
    set("work_here", &|e| {
        e.hidden = place.as_ref().is_none_or(|place| place == next)
    });
    set("delete", &|e| {
        e.hidden = panel.id.is_none() || !panel.talked
    });
    set("delete_icon", &|e| {
        e.color = panel.sure.then_some(Token::Danger);
    });
    set("delete_sure", &|e| e.hidden = !panel.sure);
    set("folder_path", &|e| e.text = end_of(&folder));
    set("folder_input", &|e| {
        e.hidden = !editing;
        if !editing {
            e.value = Value::Text(shown_folder(&folder));
        }
        e.border_color = Some(match missing {
            true => Token::Danger,
            false => Token::Accent,
        });
    });
    let note = match &panel.chosen {
        _ if missing => Some(Text::chat_folder_missing.get().into()),
        Some(next) if panel.talked && *next != folder => {
            Some(Text::chat_folder_next.fill(&[("folder", &end_of(next))]))
        }
        _ => None,
    };
    set("folder_note", &|e| e.hidden = note.is_none());
    set("start_next", &|e| e.hidden = missing);
    set("folder_note_text", &|e| {
        e.text = note.clone().unwrap_or_default();
        e.color = Some(match missing {
            true => Token::Danger,
            false => Token::Muted,
        });
    });
    let (out, waits, remote) = (
        panel.sign_in.needed(),
        panel.sign_in.waits(),
        claude::is_remote(),
    );
    let megabytes = |bytes: u64| bytes / 1_000_000;
    let size = panel.offer.as_ref().map(|offer| megabytes(offer.size));
    let (offers, installs) = (size.is_some(), panel.install.is_some());
    let size = size.unwrap_or_default();
    set("talk", &|e| e.hidden = offers || out && !panel.talked);
    set("typing", &|e| e.hidden = offers || out);
    set("sign_in", &|e| {
        (e.hidden, e.grow) = (!offers && !out, offers || !panel.talked);
    });
    set("sign_in_note", &|e| {
        if offers {
            let bytes = panel.install.as_ref().map(Install::bytes);
            (e.text, e.color) = match (bytes, &panel.install_failed) {
                (Some(Some(bytes)), _) => {
                    let done = megabytes(bytes);
                    let slots: &[(&str, &dyn std::fmt::Display)] =
                        &[("done", &done), ("size", &size)];
                    (Text::install_progress.fill(slots), Some(Token::Foreground))
                }
                (Some(None), _) => (
                    Text::install_unpacking.get().into(),
                    Some(Token::Foreground),
                ),
                (None, Some(error)) => (
                    Text::install_failed.fill(&[("error", error)]),
                    Some(Token::Danger),
                ),
                (None, None) => (
                    Text::install_note.fill(&[("size", &size)]),
                    Some(Token::Muted),
                ),
            };
            return;
        }
        let (text, color) = match () {
            _ if waits => (Text::sign_in_waits, Token::Foreground),
            _ if remote => (Text::sign_in_remote, Token::Foreground),
            _ if panel.sign_in.failed => (Text::sign_in_failed, Token::Danger),
            _ => (Text::sign_in_note, Token::Muted),
        };
        (e.text, e.color) = (text.get().into(), Some(color));
    });
    for id in ["sign_in_plan", "sign_in_console"] {
        set(id, &|e| e.hidden = offers || waits || remote);
    }
    set("install", &|e| e.hidden = !offers || installs);
    set("sign_in_cancel", &|e| e.hidden = !waits && !installs);
    set("hint", &|e| e.hidden = !empty);
    set("agent_mode", &|e| {
        e.hidden = !modes;
        e.value = Value::Text(panel.mode.clone());
    });
    set("agent_model", &|e| {
        e.hidden = panel.model.is_none();
        if let Some((_, model)) = &panel.model {
            e.value = Value::Text(model.clone());
        }
    });
    let context = panel.context.filter(|(_, size)| *size > 0);
    let percent = context.map(|(used, size)| (used * 100 / size).to_string());
    set("context", &|e| {
        e.hidden = context.is_none();
        let (used, size) = context.unwrap_or_default();
        e.tooltip = format!("{}k / {}k", used / 1000, size / 1000);
        let percent = percent.as_deref().unwrap_or_default();
        e.text = Text::context_used.fill(&[("percent", &percent)]);
    });
    let most = panel
        .usage
        .iter()
        .map(|(_, used)| *used)
        .fold(0.0, f64::max);
    set("usage", &|e| {
        e.hidden = panel.usage.is_empty();
        let limits = panel.usage.iter();
        let limits = limits.map(|(name, used)| format!("{name}: {used:.0}%"));
        e.tooltip = limits.collect::<Vec<_>>().join("\n");
        e.text = Text::usage_used.fill(&[("percent", &format!("{most:.0}"))]);
    });
    let working = panel.working;
    let asks = !panel.cards.is_empty();
    set("typing", &|e| {
        e.border_color = Some(if working { Token::Accent } else { Token::Line });
    });
    set("work", &|e| e.hidden = !working);
    set("tasks", &|e| e.hidden = panel.tasks.is_empty());
    if working {
        set("work_text", &|e| {
            let text = if asks {
                Text::agent_asks
            } else {
                Text::agent_works
            };
            e.text = text.get().into();
        });
        set("work_step", &|e| e.text = short(&step, LONGEST_NOW));
        set("work_time", &|e| e.text = time_since(panel.began));
    }
    let able = panel.chat.is_some() || panel.id.is_some() || !panel.talked;
    let ready = able && !panel.ended && !panel.loading && !blank;
    // What's typed can be sent while the agent works, and it can be stopped while nothing is.
    let stops = working && !ready;
    set("send", &|e| {
        e.disabled = !working && !ready;
        e.background = Some(match ready {
            true => Token::Accent,
            false => Token::Raised,
        });
        e.color = ready.then_some(Token::Background);
        e.tooltip = match stops {
            true => Text::stop_agent.get().into(),
            false => Text::send_message.get().into(),
        };
    });
    set("send_arrow", &|e| e.hidden = stops);
    set("stop_square", &|e| e.hidden = !stops);
}

/// Shows the list of chats, and which one is open.
fn show_list(panel: Single<(&mut UiRoot, &mut Panel)>, chats: Res<Chats>, sheet: Res<OpenSheet>) {
    if !sheet.is(Sheet::Chat) {
        return;
    }
    let (mut ui, mut panel) = panel.into_inner();
    let (tree, panel) = (&mut ui.tree, &mut *panel);
    let listed = || {
        let chats = chats.list().iter();
        chats.filter(|chat| chat.archived == panel.archived)
    };
    let same = |(row, chat): (&Row, &Saved)| row.id == chat.id && row.title == chat.title;
    if panel.list.len() != listed().count() || !panel.list.iter().zip(listed()).all(same) {
        let holder = find(tree, "chats");
        let rows = listed().map(|chat| Row::new(tree, holder, chat)).collect();
        for old in std::mem::replace(&mut panel.list, rows) {
            tree.remove(old.row);
        }
    }
    let mut elsewhere = false;
    for row in &panel.list {
        let open = panel.id.as_ref() == Some(&row.id);
        let talk = (panel.talks.iter()).find(|talk| talk.id.as_ref() == Some(&row.id));
        let news = !open && talk.is_some_and(|talk| talk.unseen);
        let working = talk.is_some_and(|talk| talk.working);
        let began = talk.filter(|_| !news).and_then(|talk| match working {
            true => Some(talk.began),
            false => talk.tasks.first().map(|task| task.began),
        });
        let worked = began.map(|began| began.elapsed().as_millis() / DOT % 3);
        elsewhere |= news;
        change(tree, row.row, |e| {
            e.background = open.then_some(Token::Raised);
        });
        let color = if open { Token::Accent } else { Token::Muted };
        change(tree, row.icon, |e| {
            e.hidden = worked.is_some();
            e.color = Some(color);
        });
        change(tree, row.text, |e| {
            e.bold = open.then_some(true);
            e.color = (!open).then_some(Token::Muted);
        });
        change(tree, row.dot, |e| e.hidden = !news);
        for (at, dot) in (0..).zip(row.dots) {
            change(tree, dot, |e| {
                e.hidden = worked.is_none();
                e.background = Some(match worked == Some(at) {
                    true if working => Token::Accent,
                    true => Token::Muted,
                    false => Token::Line,
                });
            });
        }
    }
    let archived = (panel.id.as_ref())
        .and_then(|id| chats.get(id))
        .map(|chat| chat.archived);
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(tree, id);
        change(tree, id, to);
    };
    set("list", &|e| e.hidden = panel.folded);
    set("unfold", &|e| e.hidden = !panel.folded);
    set("unfold_dot", &|e| e.hidden = !elsewhere);
    set("new_too", &|e| e.hidden = !panel.folded);
    set("archived", &|e| {
        e.background = panel.archived.then_some(Token::Raised);
    });
    set("archive", &|e| {
        e.hidden = archived.is_none();
        e.tooltip = match archived {
            Some(true) => Text::unarchive_chat.get().into(),
            _ => Text::archive_chat.get().into(),
        };
    });
    set("archive_icon", &|e| {
        e.color = (archived == Some(true)).then_some(Token::Accent);
    });
}

/// The list's width, and how many characters of a chat's name fit in it.
const LIST: (f32, usize) = (216.0, 13);
const EXPANDED_LIST: (f32, usize) = (sheets::EXPANDED_LIST, 20);

/// Shows the button that expands the chat if there's room, widens the list with it, and keeps the
/// conversation in the middle.
fn show_size(
    panel: Single<(&mut UiRoot, &Panel, &ComputedNode, Has<UiTargetCamera>)>,
    expanded: Res<ChatExpanded>,
    sheet: Res<OpenSheet>,
) {
    if !sheet.is(Sheet::Chat) {
        return;
    }
    let (mut ui, panel, root, on_panel) = panel.into_inner();
    let size = |expanded| sheets::size(root, on_panel, expanded);
    let room = size(true) != size(false);
    let (list, longest) = match expanded.0 && room {
        true => EXPANDED_LIST,
        false => LIST,
    };
    let Some(Length::Px(width)) = ui.tree.element(find(&ui.tree, "sheet")).width else {
        return;
    };
    // With the line beside the list, and the sheet's own.
    let beside_list = if panel.folded { 2.0 } else { list + 3.0 };
    let beside = ((width - beside_list - sheets::WIDEST_TALK) / 2.0).max(16.0);
    let mut set = |id: &str, to: &dyn Fn(&mut Element)| {
        let id = find(&ui.tree, id);
        change(&mut ui.tree, id, to);
    };
    set("list_inside", &|e| e.width = Some(Length::Px(list)));
    for id in ["left_of_talk", "right_of_talk"] {
        set(id, &|e| e.width = Some(Length::Px(beside)));
    }
    let (icon, tooltip) = match expanded.0 {
        true => (IconName::Minimize2, Text::shrink_chat),
        false => (IconName::Maximize2, Text::expand_chat),
    };
    set("expand", &|e| {
        e.hidden = !room;
        e.tooltip = tooltip.get().into();
    });
    set("expand_icon", &|e| e.icon = Some(icon));
    for row in &panel.list {
        // It would go on to a second line at a normal space.
        let text = short(&row.title, longest).replace(' ', "\u{a0}");
        change(&mut ui.tree, row.text, |e| e.text = text);
    }
}

impl Row {
    fn new(tree: &mut Tree, holder: Id, chat: &Saved) -> Self {
        let row = tree.append(
            holder,
            Element {
                pressable: true,
                focusable: true,
                quiet: true,
                align: Some(Align::Center),
                gap: Some(Space::M),
                height: Some(Length::Px(44.0)),
                radius: Some(Space::Px(22.0)),
                tooltip: chat.title.clone(),
                ..across()
            },
        );
        tree.append(row, room(4.0, 0.0));
        let marks = Element {
            align: Some(Align::Center),
            justify: Some(Justify::Center),
            ..room(18.0, 18.0)
        };
        let marks = tree.append(row, marks);
        let icon = Element {
            font_size: Some(TextSize::Px(18.0)),
            ..icon(IconName::MessageSquare, Token::Muted)
        };
        let icon = tree.append(marks, icon);
        let round = |size: f32| Element {
            background: Some(Token::Accent),
            radius: Some(Space::Px(size / 2.0)),
            ..room(size, size)
        };
        let working = Element {
            gap: Some(Space::Px(2.0)),
            ..across()
        };
        let working = tree.append(marks, working);
        let dots = [(); 3].map(|()| tree.append(working, round(5.0)));
        let dot = Element {
            position: Some(Position::Absolute),
            top: Some(Length::Px(-3.0)),
            right: Some(Length::Px(-3.0)),
            ..round(8.0)
        };
        let dot = tree.append(marks, dot);
        let text = tree.append(row, Element::new(Kind::Text));
        Row {
            id: chat.id.clone(),
            title: chat.title.clone(),
            row,
            icon,
            text,
            dot,
            dots,
        }
    }
}

/// The end of the folder's path.
fn end_of(folder: &Path) -> String {
    let path = shown_folder(folder);
    let extra = path.chars().count().saturating_sub(LONGEST_FOLDER);
    match extra {
        0 => path,
        _ => format!("…{}", path.chars().skip(extra + 1).collect::<String>()),
    }
}

/// Keeps the newest row in view, or the top of what waits for an answer, unless the person scrolled up.
fn follow(
    panel: Single<(&UiRoot, &Drawn, &mut Panel)>,
    mut scrolled: Query<(&ComputedNode, &UiGlobalTransform, &mut ScrollPosition)>,
    cards: Query<(&ComputedNode, &UiGlobalTransform)>,
    time: Res<Time<Real>>,
) {
    let (ui, drawn, mut panel) = panel.into_inner();
    let area = drawn.scrolled(find(&ui.tree, "messages"));
    let Some((node, middle, mut at)) = area.and_then(|area| scrolled.get_mut(area).ok()) else {
        return;
    };
    if node.size().y == 0.0 {
        return;
    }
    let pixel = node.inverse_scale_factor();
    let height = node.size().y * pixel;
    let furthest = (node.content_size().y * pixel - height).max(0.0);
    let top = |node: &ComputedNode, middle: &UiGlobalTransform| {
        (middle.translation.y - node.size().y / 2.0) * pixel
    };
    let card = panel.cards.first().and_then(|card| drawn.entity(card.id));
    let card = card.and_then(|card| cards.get(card).ok());
    let card = card.filter(|(card, _)| card.size().y > 0.0);
    // At another width the lines break elsewhere, so what was in view is higher or lower.
    let before = std::mem::replace(&mut panel.laid_out, node.content_size());
    if !panel.following && before.y > 0.0 && before.x != panel.laid_out.x {
        at.y *= panel.laid_out.y / before.y;
        panel.scrolled = Some(at.y);
    }
    // Its place on the screen is from before this frame's scrolling.
    let scrolled = panel.scrolled.unwrap_or(at.y);
    let newest = card.map_or(furthest, |(card, there)| {
        (top(card, there) - top(node, middle) + scrolled).min(furthest)
    });
    if at.y >= newest - 2.0 {
        panel.following = true;
    } else if panel.scrolled.is_some_and(|before| at.y < before) {
        panel.following = false;
    }
    let left = newest - at.y;
    if panel.following && (left > 0.0 || at.y > furthest) {
        let step = (left * (1.0 - (-time.delta_secs() / GLIDE).exp())).max(pixel);
        at.y = match panel.scrolled {
            Some(_) if left > step && left < height => at.y + step,
            _ => newest,
        };
    }
    panel.scrolled = Some(at.y);
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use bevy::ecs::system::RunSystemOnce;
    use bevy::input::keyboard::Key;
    use bevy::input_focus::tab_navigation::NavAction;
    use bevy::time::TimeUpdateStrategy;
    use bevy::ui_widgets::{MenuAction, MenuEvent};
    use bevy::window::{CursorGrabMode, CursorOptions};
    use rmcp::serde_json::json;

    use super::*;
    use crate::keybinds::{Action, Keybind, Keybinds};
    use crate::keyboard::tests as vr;
    use crate::mcp::McpPlugin;
    use crate::menu::MenuOpen;
    use crate::menu::tests::{escape, exploring_with};
    use crate::places::tests::{example, press_and_release, run_until_solid, tap, travel};
    use crate::top_bar::{BOTTOM, Over, TopBar};
    use crate::vr_ui::PanelMenu;
    use crate::waiting::{run_for, until};

    fn add_chat(app: &mut App) {
        app.insert_resource(Agent {
            start: |folder, mode, begin, place, tools| {
                let agent = connection::tests::agent();
                Some(Chat::start(agent, folder, mode.into(), begin, place, tools))
            },
            place: None,
            tools: None,
            auth: |_| None,
            offer: || None,
        })
        .insert_resource(ChatFolder(std::env::temp_dir().join("placefinder-chats")))
        .add_plugins((ChatPlugin, McpPlugin { port: None }));
    }

    /// An app in a Place that captures the mouse, with the chat just opened by its key.
    fn chatting(immersive: bool) -> App {
        let mut app = exploring_with(immersive, add_chat);
        let mut binds = app.world_mut().resource_mut::<Keybinds>();
        assert!(binds.set(Action::Chat, 1, Keybind::read("G").unwrap()));
        tap(&mut app, KeyCode::KeyG);
        (0..3).for_each(|_| app.update());
        assert_eq!(state(&mut app), (false, true, false));
        app
    }

    /// Whether the mouse is captured, the chat is open and the menu is.
    fn state(app: &mut App) -> (bool, bool, bool) {
        let mut cursors = app.world_mut().query::<&CursorOptions>();
        let grab = cursors.single(app.world()).unwrap().grab_mode;
        let world = app.world();
        (
            grab != CursorGrabMode::None,
            world.resource::<OpenSheet>().is(Sheet::Chat),
            world.resource::<MenuOpen>().0,
        )
    }

    fn panel(app: &mut App) -> (Entity, &UiRoot, &Drawn, &Panel) {
        let mut panels = (app.world_mut()).query::<(Entity, &UiRoot, &Drawn, &Panel)>();
        panels.single(app.world()).unwrap()
    }

    fn send(app: &mut App, element: Id, kind: EventKind) {
        let root = panel(app).0;
        app.world_mut().write_message(Event {
            root,
            element,
            kind,
        });
        app.update();
    }

    fn dot(app: &mut App) -> bool {
        let mut bars = app.world_mut().query_filtered::<&UiRoot, With<TopBar>>();
        let tree = &bars.single(app.world()).unwrap().tree;
        !tree.element(find(tree, "chat_dot")).hidden
    }

    /// The help message that shows, if one does.
    fn toast(app: &mut App) -> Option<String> {
        let mut roots = (app.world_mut()).query_filtered::<&UiRoot, With<Toasts>>();
        let tree = &roots.single(app.world()).unwrap().tree;
        let text = tree.element(find(tree, "toast_text")).text.clone();
        (!tree.element(find(tree, "toast")).hidden).then_some(text)
    }

    /// What the box says, if it shows.
    fn boxed(app: &mut App) -> Option<String> {
        let mut boxes = (app.world_mut()).query_filtered::<(&UiRoot, &Node), With<ChatBox>>();
        let (ui, node) = boxes.single(app.world()).unwrap();
        let text = ui.tree.element(find(&ui.tree, "box_text")).text.clone();
        (node.display != Display::None).then_some(text)
    }

    #[test]
    fn a_new_conversation_starts_its_agent_once_something_is_typed() {
        let mut app = chatting(false);
        assert!(panel(&mut app).3.chat.is_none());
        let input = find(&panel(&mut app).1.tree, "text");
        send(&mut app, input, EventKind::Change(Value::Text("h".into())));
        assert!(panel(&mut app).3.chat.is_some());
    }

    fn say(app: &mut App, text: &str) {
        let input = find(&panel(app).1.tree, "text");
        send(app, input, EventKind::Submit(text.into()));
    }

    /// Everything the rows say.
    fn said(app: &mut App) -> Vec<String> {
        let (_, ui, _, panel) = panel(app);
        let mut ids = vec![panel.asking, panel.rows];
        let mut said = Vec::new();
        while let Some(id) = ids.pop() {
            said.push(ui.tree.element(id).text.clone());
            ids.extend(ui.tree.children(id).iter().rev());
        }
        said.retain(|text| !text.is_empty());
        said
    }

    #[track_caller]
    fn run_until(app: &mut App, done: impl Fn(&Panel) -> bool) {
        until(app, |app| done(panel(app).3));
    }

    #[test]
    fn shows_what_was_sent_and_the_answer() {
        let mut app = chatting(false);
        say(&mut app, " hello **there** ");
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(said(&mut app), ["hello **there**", "hello ", "there"]);
        assert_eq!(panel(&mut app).3.copies.len(), 1);
    }

    #[test]
    fn says_that_the_agent_works_only_while_it_does_and_which_model_it_is() {
        let mut app = chatting(false);
        let hidden = |app: &mut App, id| {
            let tree = &panel(app).1.tree;
            tree.element(find(tree, id)).hidden
        };
        assert!(hidden(&mut app, "work") && hidden(&mut app, "agent_model"));
        say(&mut app, "wait");
        run_until(&mut app, |panel| panel.model.is_some());
        app.update();
        assert!(!hidden(&mut app, "work") && !hidden(&mut app, "agent_model"));
        assert_eq!(panel(&mut app).3.model.as_ref().unwrap().1, "big");
        let button = find(&panel(&mut app).1.tree, "send");
        send(&mut app, button, EventKind::Activate);
        run_until(&mut app, |panel| !panel.working);
        app.update();
        assert!(hidden(&mut app, "work"));
    }

    #[test]
    fn a_message_that_comes_too_late_for_the_agents_work_is_answered_after_it() {
        let mut app = chatting(false);
        say(&mut app, "wait");
        say(&mut app, "late");
        run_until(&mut app, |panel| panel.adding == 0);
        press(&mut app, "send");
        run_until(&mut app, |panel| panel.copies.len() == 2);
        assert_eq!(said(&mut app), ["wait", "late", "wait", "late"]);
    }

    #[test]
    fn the_agent_works_until_each_message_that_came_too_late_is_answered() {
        let mut app = chatting(false);
        say(&mut app, "wait");
        say(&mut app, "late");
        say(&mut app, "late");
        run_until(&mut app, |panel| panel.adding == 0);
        assert_eq!(panel(&mut app).3.prompts, 3);
        press(&mut app, "send");
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(
            said(&mut app),
            ["wait", "late", "late", "wait", "late", "late"]
        );
    }

    #[test]
    fn an_answer_can_end_before_the_agent_gives_a_late_message_back() {
        let mut app = chatting(false);
        say(&mut app, "hello");
        run_until(&mut app, |panel| !panel.working);
        let root = panel(&mut app).0;
        let mut query = app.world_mut().query::<(&mut UiRoot, &mut Panel)>();
        let (mut ui, mut talk) = query.get_mut(app.world_mut(), root).unwrap();
        (talk.working, talk.prompts, talk.adding) = (true, 1, 1);
        talk.hear(&mut ui.tree, Said::Done(StopReason::EndTurn));
        talk.hear(&mut ui.tree, Said::Added(Err("again".into())));
        assert!(talk.working && talk.adding == 0);
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(said(&mut app).last().unwrap(), "again");
    }

    #[test]
    fn a_message_sent_while_the_agent_talks_shows_after_what_it_says() {
        let mut app = chatting(false);
        say(&mut app, "wait");
        run_until(&mut app, |panel| panel.id.is_some());
        let root = panel(&mut app).0;
        let mut query = app.world_mut().query::<(&mut UiRoot, &mut Panel)>();
        let (mut ui, mut talking) = query.get_mut(app.world_mut(), root).unwrap();
        talking.add_text(&mut ui.tree, ContentChunk::new("one".into()));
        say(&mut app, "hello");
        assert_eq!(panel(&mut app).3.waiting, ["hello"]);
        press(&mut app, "send");
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(said(&mut app), ["wait", "onewait", "hello"]);
    }

    #[test]
    fn messages_reach_the_agent_while_it_works() {
        let mut app = chatting(false);
        say(&mut app, "wait");
        say(&mut app, "hello");
        assert_eq!(said(&mut app), ["wait", "hello"]);
        run_until(&mut app, |panel| panel.adding == 0);
        assert!(panel(&mut app).3.working);
        let button = find(&panel(&mut app).1.tree, "send");
        send(&mut app, button, EventKind::Activate);
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(said(&mut app), ["wait", "hello", "wait"]);
    }

    #[test]
    fn an_approval_waits_and_denying_it_reaches_the_agent() {
        let mut app = chatting(false);
        say(&mut app, "run");
        run_until(&mut app, |panel| !panel.cards.is_empty());
        let (_, ui, _, talks) = panel(&mut app);
        assert!(!ui.tree.element(talks.asking).hidden);
        app.update();
        assert!(!dot(&mut app));
        let button = find(&panel(&mut app).1.tree, "done");
        send(&mut app, button, EventKind::Activate);
        assert!(dot(&mut app));
        assert!(panel(&mut app).3.working);
        let options = &panel(&mut app).3.cards[0].options;
        let deny = options.iter().find(|(_, id)| *id == "no".into()).unwrap().0;
        send(&mut app, deny, EventKind::Activate);
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(said(&mut app), ["run", "no"]);
    }

    #[test]
    fn questions_wait_and_what_was_picked_and_typed_reaches_the_agent() {
        let mut app = chatting(false);
        let asks = |app: &mut App, presses: &[&str], typed: Option<&str>| {
            say(app, "ask");
            run_until(app, |panel| !panel.cards.is_empty());
            for press in presses {
                let (_, ui, _, talks) = panel(app);
                let button = pressable(&ui.tree, talks.asking, press);
                send(app, button, EventKind::Activate);
            }
            if let Some(typed) = typed {
                let (_, ui, _, talks) = panel(app);
                let input = inputs(&ui.tree, talks.asking)[0];
                let typed = Value::Text(typed.into());
                app.world_mut()
                    .query::<(&mut UiRoot, &Panel)>()
                    .single_mut(app.world_mut())
                    .unwrap()
                    .0
                    .tree
                    .update(input, |e| e.value = typed.clone());
                send(app, input, EventKind::Change(typed));
            }
            let (_, ui, _, talks) = panel(app);
            let button = pressable(&ui.tree, talks.asking, Text::send_answers.get());
            (button, ui.tree.element(button).disabled)
        };
        let answered = |app: &mut App, pressed: Id| {
            send(app, pressed, EventKind::Activate);
            run_until(app, |panel| !panel.working);
            assert!(panel(app).3.cards.is_empty());
            let said = said(app).pop().unwrap();
            rmcp::serde_json::from_str::<rmcp::serde_json::Value>(&said).unwrap()
        };

        let (button, off) = asks(&mut app, &["a", "b", "c", "d", "c"], Some(" note "));
        assert!(!off);
        let content = json!({ "question_0": "b", "question_0_custom": "note",
            "question_1": ["d"] });
        let expected = json!({ "action": "accept", "content": content });
        assert_eq!(answered(&mut app, button), expected);

        let (_, off) = asks(&mut app, &["a", "a"], None);
        assert!(off, "nothing is picked any more");
        let (_, ui, _, talks) = panel(&mut app);
        let skip = pressable(&ui.tree, talks.asking, Text::skip_question.get());
        assert_eq!(answered(&mut app, skip), json!({ "action": "decline" }));

        asks(&mut app, &["a"], None);
        let stop = find(&panel(&mut app).1.tree, "send");
        assert_eq!(answered(&mut app, stop), json!({ "action": "cancel" }));

        say(&mut app, "ask more");
        run_until(&mut app, |panel| !panel.working);
        let last = said(&mut app).pop().unwrap();
        assert!(
            last.contains("cancel"),
            "it has a field the card can't show"
        );
    }

    #[test]
    fn enter_in_a_questions_field_sends_once_every_question_has_an_answer() {
        let mut app = chatting(false);
        say(&mut app, "ask");
        run_until(&mut app, |panel| !panel.cards.is_empty());
        for (pick, waits) in [("a", true), ("c", false)] {
            let (_, ui, _, talks) = panel(&mut app);
            let button = pressable(&ui.tree, talks.asking, pick);
            let input = inputs(&ui.tree, talks.asking)[0];
            send(&mut app, button, EventKind::Activate);
            send(&mut app, input, EventKind::Submit(String::new()));
            assert_eq!(!panel(&mut app).3.cards.is_empty(), waits);
        }
    }

    fn below(tree: &Tree, id: Id) -> Vec<Id> {
        let children = tree.children(id).iter();
        children
            .flat_map(|&id| [vec![id], below(tree, id)].concat())
            .collect()
    }

    /// The innermost thing to press that says `text`.
    fn pressable(tree: &Tree, holder: Id, text: &str) -> Id {
        let says = |id: &Id| {
            below(tree, *id)
                .iter()
                .any(|id| tree.element(*id).text == text)
        };
        let mut all = below(tree, holder).into_iter();
        all.find(|id| tree.element(*id).pressable && says(id))
            .unwrap()
    }

    fn inputs(tree: &Tree, holder: Id) -> Vec<Id> {
        let mut all = below(tree, holder);
        all.retain(|id| tree.element(*id).kind == Kind::TextInput);
        all
    }

    /// Has the agent use a tool of Placefinder's, and gives back whether it asked, and what came out.
    fn uses(
        app: &mut App,
        tool: &str,
        arguments: rmcp::serde_json::Value,
        allowed: bool,
    ) -> (bool, String) {
        say(app, &format!("use {tool} {arguments}"));
        run_until(app, |panel| !panel.cards.is_empty() || !panel.working);
        let options = panel(app).3.cards.first().map(|card| card.options.clone());
        if let Some(options) = &options {
            let answer = options[if allowed { 0 } else { 1 }].0;
            send(app, answer, EventKind::Activate);
            run_until(app, |panel| !panel.working);
        }
        (options.is_some(), said(app).pop().unwrap())
    }

    #[test]
    fn the_agent_looks_without_asking_and_acts_after_asking_once_until_the_person_takes_over() {
        let mut app = chatting(false);
        let (asked, places) = uses(&mut app, "list_places", json!({}), true);
        assert!(!asked && places.contains("recent"), "{places}");
        let go = json!({ "look_at": [0, 1, -5] });
        let refused = uses(&mut app, "move_player", go.clone(), false);
        assert_eq!(refused, (true, Text::mcp_refused.get().into()));

        assert!(state(&mut app).1);
        let (asked, moved) = uses(&mut app, "move_player", go.clone(), true);
        assert!(asked && moved.contains("position"), "{moved}");
        assert!(!state(&mut app).1, "the chat is out of the way");
        assert!(!uses(&mut app, "move_player", go.clone(), true).0);

        say(&mut app, &format!("use move_player {go}"));
        run_until(&mut app, |panel| panel.acting);
        assert_eq!(boxed(&mut app).as_deref(), Some(Text::agent_acts.get()));
        tap(&mut app, KeyCode::KeyW);
        run_until(&mut app, |panel| !panel.working);
        assert!(uses(&mut app, "move_player", go, true).0);
    }

    /// An app in a headset, with the chat just opened from the panel's menu.
    fn chatting_in_vr() -> App {
        let mut app = vr::at_with("", add_chat);
        let button = vr::element::<PanelMenu>(&mut app, "chat");
        vr::pull(&mut app, vr::RIGHT, button);
        assert!(app.world().resource::<OpenSheet>().is(Sheet::Chat));
        assert!(app.world().resource::<panels::Panel>().sheet);
        app
    }

    #[test]
    fn in_a_headset_enter_sends_what_was_typed_and_closes_the_keyboard() {
        let mut app = chatting_in_vr();
        assert!(!vr::typing(&app));
        for text in ["hi", "yo"] {
            let input = vr::element::<Panel>(&mut app, "text");
            vr::pull(&mut app, vr::RIGHT, input);
            assert!(vr::typing(&app));
            vr::tap(&mut app, &format!("{text}⏎"));
            assert!(!vr::typing(&app));
            app.insert_resource(TimeUpdateStrategy::Automatic);
            run_until(&mut app, |panel| !panel.working);
            app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
            assert!(said(&mut app).contains(&text.to_string()));
        }
    }

    #[test]
    fn in_a_headset_a_real_keyboards_enter_ends_renaming() {
        let mut app = chatting_in_vr();
        app.insert_resource(TimeUpdateStrategy::Automatic);
        say(&mut app, "hello");
        run_until(&mut app, |panel| !panel.working);
        let input = find(&panel(&mut app).1.tree, "name_input");
        let renaming = |app: &mut App| !panel(app).1.tree.element(input).hidden;
        press(&mut app, "name");
        assert!(renaming(&mut app));
        send(&mut app, input, EventKind::Submit("Mine".into()));
        assert!(!renaming(&mut app));
        assert_eq!(listed(&mut app), ["Mine"]);
    }

    #[test]
    fn the_headsets_menu_has_no_chat_while_its_off() {
        let mut app = vr::at_with("", add_chat);
        // Noclip only shows while flying.
        crate::vr_ui::tests::press::<PanelMenu>(&mut app, "fly");
        for on in [true, false] {
            app.insert_resource(ChatOn(on));
            (0..3).for_each(|_| app.update());
            let mut menus = app
                .world_mut()
                .query_filtered::<(&UiRoot, &Drawn), With<PanelMenu>>();
            let (ui, drawn) = menus.single(app.world()).unwrap();
            assert_eq!(ui.tree.element(find(&ui.tree, "chat")).hidden, !on);
            let [fly, noclip] = ["fly", "noclip_room"].map(|id| {
                let entity = drawn.entity(find(&ui.tree, id)).unwrap();
                app.world()
                    .get::<UiGlobalTransform>(entity)
                    .unwrap()
                    .translation
                    .x
            });
            assert!((fly - noclip).abs() <= 1.0, "{fly} {noclip}");
        }
    }

    #[test]
    fn in_a_headset_the_agent_is_told_it_cant_move_them_without_asking_them() {
        let mut app = chatting_in_vr();
        app.insert_resource(TimeUpdateStrategy::Automatic);
        let refused = (false, Text::mcp_headset.get().to_string());
        for (tool, arguments) in [
            ("move_player", json!({ "look_at": [0, 1, -5] })),
            ("walk_to", json!({ "portal": 0 })),
            ("press", json!({ "x": 10, "y": 10 })),
            ("scroll", json!({ "x": 10, "y": 10, "by": 10 })),
            ("type_text", json!({ "text": "a" })),
        ] {
            assert_eq!(uses(&mut app, tool, arguments, true), refused, "{tool}");
        }
    }

    #[test]
    fn in_a_headset_the_chat_stays_open_while_the_agent_acts_and_a_trigger_takes_over() {
        let mut app = chatting_in_vr();
        app.insert_resource(TimeUpdateStrategy::Automatic);
        let drop = "drop_loaded_places";
        let (asked, dropped) = uses(&mut app, drop, json!({}), true);
        assert!(asked && dropped != Text::mcp_refused.get(), "{dropped}");
        assert!(!uses(&mut app, drop, json!({}), true).0);
        assert!(app.world().resource::<OpenSheet>().is(Sheet::Chat));

        say(&mut app, &format!("use {drop} {{}}"));
        run_until(&mut app, |panel| panel.acting);
        vr::hold(&mut app, vr::RIGHT, (vr::NOTHING, true, false));
        run_until(&mut app, |panel| !panel.working);
        assert!(uses(&mut app, drop, json!({}), true).0);
    }

    #[test]
    fn the_agent_loads_the_current_place_again_without_asking_or_closing_the_chat() {
        let mut app = chatting(false);
        let here = crate::places::tests::current(&app);
        let again = json!({ "address": here });
        let (asked, loaded) = uses(&mut app, "load_place", again, false);
        assert!(!asked);
        assert_eq!(loaded, here);
        assert!(state(&mut app).1);
        let elsewhere = json!({ "address": format!("{here}#elsewhere") });
        assert!(uses(&mut app, "load_place", elsewhere, false).0);
    }

    #[test]
    fn the_agent_cannot_press_the_apps_own_ui() {
        let mut app = chatting(false);
        let on_the_bar = json!({ "x": 1000, "y": 34 });
        let (_, pressed) = uses(&mut app, "press", on_the_bar, true);
        assert_eq!(pressed, Text::mcp_own_ui.get());
        let (_, listed) = uses(&mut app, "list_ui", json!({}), true);
        assert_eq!(listed, r#"{"elements":[]}"#);
    }

    #[test]
    fn a_portal_to_a_place_on_this_computer_opens_without_asking_and_new_sites_ask() {
        let mut app = chatting(false);
        run_until_solid(&mut app);
        let meadow = example("meadow");
        let opened = uses(&mut app, "open_portal", json!({ "address": meadow }), true);
        assert_eq!(opened, (false, meadow));
        let web = json!({ "address": "place://example.invalid/x" });
        let refused = uses(&mut app, "open_portal", web, false);
        assert_eq!(refused, (true, Text::mcp_refused.get().into()));
    }

    #[test]
    fn someone_who_is_signed_out_signs_in_before_they_type_again() {
        let mut app = chatting(false);
        let shown = |app: &mut App| {
            let (_, ui, _, _) = panel(app);
            let shown = |id: &&str| !ui.tree.element(find(&ui.tree, id)).hidden;
            let ids = ["typing", "sign_in", "sign_in_plan", "sign_in_cancel"];
            ids.into_iter().filter(shown).collect::<Vec<_>>()
        };
        app.update();
        assert!(shown(&mut app).contains(&"typing"));
        say(&mut app, "sign in");
        run_until(&mut app, |panel| panel.sign_in.needed() && !panel.working);
        app.update();
        assert_eq!(shown(&mut app), ["sign_in", "sign_in_plan"]);

        #[cfg(unix)]
        {
            let auth: fn(&[&str]) -> Option<Child> =
                |_| std::process::Command::new("true").spawn().ok();
            app.world_mut().resource_mut::<Agent>().auth = auth;
            press(&mut app, "new");
            // Another chat's agent is still at work.
            say(&mut app, "wait");
            run_until(&mut app, |panel| panel.id.is_some() && panel.working);
            press(&mut app, "sign_in_plan");
            run_until(&mut app, |panel| !panel.sign_in.needed());
            assert!(!panel(&mut app).3.working);
            say(&mut app, "hello");
            run_until(&mut app, |panel| !panel.working);
            assert!(said(&mut app).contains(&"hello".to_string()));
        }
    }

    #[test]
    fn someone_without_the_agent_installs_it_and_their_saved_chat_opens() {
        static SOURCE: OnceLock<Source> = OnceLock::new();
        static HELD: Mutex<()> = Mutex::new(());
        SOURCE
            .get_or_init(|| install::tests::served("panel", install::tests::Answers::After(&HELD)));
        fn missing() -> Option<Source> {
            let source = SOURCE.get().unwrap();
            let installed = std::fs::read_dir(&source.folder).unwrap().next().is_some();
            (!installed).then(|| source.clone())
        }
        let mut app = chatting(false);
        tap(&mut app, KeyCode::Escape);
        let mut agent = app.world_mut().resource_mut::<Agent>();
        agent.offer = missing;
        agent.start = |folder, mode, begin, place, tools| {
            if missing().is_some() {
                return None;
            }
            let agent = connection::tests::agent();
            Some(Chat::start(agent, folder, mode.into(), begin, place, tools))
        };
        app.world_mut().resource_mut::<Chats>().put(Saved {
            id: "saved".into(),
            folder: std::env::temp_dir(),
            title: "saved".into(),
            archived: false,
        });
        tap(&mut app, KeyCode::KeyG);
        (0..3).for_each(|_| app.update());
        open(&mut app, "saved");
        (0..3).for_each(|_| app.update());
        let shown = |app: &mut App| {
            let (_, ui, _, _) = panel(app);
            let shown = |id: &&str| !ui.tree.element(find(&ui.tree, id)).hidden;
            let ids = ["talk", "typing", "sign_in", "install", "sign_in_cancel"];
            ids.into_iter().filter(shown).collect::<Vec<_>>()
        };
        assert_eq!(shown(&mut app), ["sign_in", "install"]);

        let held = HELD.lock().unwrap();
        press(&mut app, "install");
        assert!(panel(&mut app).3.install.is_some());
        drop(held);
        run_until(&mut app, |panel| panel.offer.is_none() && !panel.loading);
        app.update();
        assert_eq!(shown(&mut app), ["talk", "typing"]);
        assert!(said(&mut app).contains(&"asked".to_string()));
        std::fs::remove_dir_all(&SOURCE.get().unwrap().folder).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_settings_say_who_is_signed_in_and_sign_them_out() {
        let mut app = chatting(false);
        let auth: fn(&[&str]) -> Option<Child> = |arguments| {
            let said = r#"{"loggedIn": true, "email": "a@b.c"}"#;
            let mut command = std::process::Command::new("echo");
            let status = arguments == ["status"];
            let command = command.arg(if status { said } else { "" });
            command.stdout(std::process::Stdio::piped()).spawn().ok()
        };
        app.world_mut().resource_mut::<Agent>().auth = auth;
        app.world_mut().resource_mut::<OpenSheet>().0 = Some(Sheet::Settings);
        run_until(&mut app, |panel| panel.sign_in.account.is_some());
        app.update();
        let mut settings = (app.world_mut())
            .query_filtered::<(Entity, &UiRoot), With<crate::settings_screen::SettingsScreen>>();
        let (root, ui) = settings.single(app.world()).unwrap();
        let shown = |id| ui.tree.element(find(&ui.tree, id));
        assert_eq!(shown("account_note").text, "a@b.c");
        assert!(shown("account_plan").hidden && !shown("account_leave").hidden);
        let element = find(&ui.tree, "account_leave");
        let kind = EventKind::Activate;
        app.world_mut().write_message(Event {
            root,
            element,
            kind,
        });
        run_until(&mut app, |panel| panel.sign_in.needed());
    }

    #[test]
    fn turning_the_chat_off_ends_the_conversation_and_hides_it() {
        let mut app = chatting(false);
        say(&mut app, "wait");
        app.world_mut().resource_mut::<ChatOn>().0 = false;
        app.update();
        let (_, open, _) = state(&mut app);
        let (_, ui, _, panel) = panel(&mut app);
        assert!(!open && panel.chat.is_none() && ui.tree.children(panel.rows).is_empty());
        assert_eq!(boxed(&mut app), None);
        // Its key presses the button, which is still there.
        let mut bars = (app.world_mut()).query_filtered::<(Entity, &UiRoot), With<TopBar>>();
        let (root, ui) = bars.single(app.world()).unwrap();
        let element = find(&ui.tree, "chat");
        assert!(ui.tree.element(element).hidden);
        app.world_mut().write_message(Event {
            root,
            element,
            kind: EventKind::Activate,
        });
        app.update();
        assert!(!state(&mut app).1);
    }

    #[test]
    fn messages_scrolled_out_of_view_dont_stop_the_bar_from_moving_the_window() {
        let mut app = chatting(false);
        for _ in 0..12 {
            say(&mut app, "hello");
            run_until(&mut app, |panel| !panel.working);
        }
        (0..3).for_each(|_| app.update());
        let blocked = |window: Single<&Window>, over: Over| {
            // Between the bar's pieces, over the copy buttons.
            (0..BOTTOM as u32).any(|y| over.control(&window, Vec2::new(233.0, y as f32)))
        };
        assert!(!app.world_mut().run_system_once(blocked).unwrap());
    }

    #[test]
    fn a_new_conversation_starts_empty() {
        let mut app = chatting(false);
        say(&mut app, "wait");
        let button = find(&panel(&mut app).1.tree, "new");
        send(&mut app, button, EventKind::Activate);
        assert!(said(&mut app).is_empty());
        say(&mut app, "hello");
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(said(&mut app), ["hello", "hello"]);
    }

    /// The titles in the list of chats.
    fn listed(app: &mut App) -> Vec<String> {
        app.update();
        let rows = &panel(app).3.list;
        rows.iter().map(|row| row.title.clone()).collect()
    }

    /// Presses a button of the chat's.
    fn press(app: &mut App, id: &str) {
        let button = find(&panel(app).1.tree, id);
        send(app, button, EventKind::Activate);
    }

    fn open(app: &mut App, title: &str) {
        let rows = &panel(app).3.list;
        let row = rows.iter().find(|row| row.title == title).unwrap().row;
        send(app, row, EventKind::Activate);
    }

    #[test]
    fn an_agent_keeps_working_while_another_chat_is_open() {
        let mut app = chatting(false);
        say(&mut app, "wait");
        run_until(&mut app, |panel| panel.id.is_some());
        press(&mut app, "new");
        say(&mut app, "hello");
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(listed(&mut app), ["hello", "wait"]);
        open(&mut app, "wait");
        assert!(panel(&mut app).3.working);
        assert_eq!(said(&mut app), ["wait"]);
        // The other one is idle and ended its agent, which starts again for the next message.
        assert_eq!(
            panel(&mut app)
                .3
                .talks
                .iter()
                .filter(|t| t.chat.is_some())
                .count(),
            1
        );
        open(&mut app, "hello");
        say(&mut app, "again");
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(said(&mut app), ["hello", "hello", "again", "again"]);
    }

    #[test]
    fn a_task_goes_on_after_the_answer_until_its_row_stops_it() {
        let mut app = chatting(false);
        say(&mut app, "task");
        run_until(&mut app, |panel| !panel.working);
        press(&mut app, "new");
        app.update();
        let (_, ui, _, shown) = panel(&mut app);
        assert!(ui.tree.element(find(&ui.tree, "tasks")).hidden);
        let kept = shown.talks.iter().find(|talk| !talk.tasks.is_empty());
        assert!(kept.unwrap().chat.is_some());

        open(&mut app, "task");
        app.update();
        let (_, ui, _, shown) = panel(&mut app);
        assert!(!ui.tree.element(find(&ui.tree, "tasks")).hidden);
        let stop = shown.tasks[0].stop;
        send(&mut app, stop, EventKind::Activate);
        run_until(&mut app, |panel| panel.tasks.is_empty());
        (0..20).for_each(|_| {
            std::thread::sleep(Duration::from_millis(5));
            app.update();
        });
        let line = Text::task_stopped.fill(&[("task", &"bake")]);
        assert_eq!(said(&mut app), ["task", "task", &line]);
    }

    #[test]
    fn the_agent_works_until_its_own_turn_and_every_prompt_ended() {
        let mut app = chatting(false);
        say(&mut app, "hello");
        run_until(&mut app, |panel| !panel.working);
        let root = panel(&mut app).0;
        let mut query = app.world_mut().query::<(&mut UiRoot, &mut Panel)>();
        let (mut ui, mut talk) = query.get_mut(app.world_mut(), root).unwrap();
        let tree = &mut ui.tree;
        let begins = || {
            Said::Task(TaskUpdate::Spawned {
                async_task_id: "turn".into(),
                task_type: "turn".into(),
                description: String::new(),
            })
        };
        let ends = || {
            Said::Task(TaskUpdate::State {
                async_task_id: "turn".into(),
                state: TaskState::Completed,
                summary: None,
            })
        };

        talk.hear(tree, begins());
        assert!(talk.working && talk.tasks.is_empty());
        talk.prompts = 1;
        talk.hear(tree, ends());
        assert!(talk.working, "a prompt goes on after the turn");
        talk.hear(tree, begins());
        talk.hear(tree, Said::Done(StopReason::EndTurn));
        assert!(talk.working, "the turn goes on after a prompt");
        talk.adding = 1;
        talk.hear(tree, Said::Added(Ok(())));
        talk.hear(tree, ends());
        assert!(!talk.working, "the turn took the message in");
    }

    #[test]
    fn a_chat_from_before_opens_with_what_was_said() {
        let mut app = chatting(false);
        app.world_mut().resource_mut::<Chats>().put(Saved {
            id: "before".into(),
            folder: std::env::temp_dir(),
            title: "Before".into(),
            archived: false,
        });
        assert_eq!(listed(&mut app), ["Before"]);
        open(&mut app, "Before");
        run_until(&mut app, |panel| !panel.loading);
        assert_eq!(said(&mut app), ["asked", "said"]);
        say(&mut app, "hello");
        run_until(&mut app, |panel| !panel.working);
        assert_eq!(said(&mut app), ["asked", "said", "hello", "hello"]);
    }

    #[test]
    fn the_chat_named_at_the_start_opens_with_what_was_said() {
        let mut app = chatting(false);
        tap(&mut app, KeyCode::Escape);
        assert!(!app.world().resource::<OpenSheet>().any());
        app.world_mut().resource_mut::<Chats>().put(Saved {
            id: "before".into(),
            folder: std::env::temp_dir(),
            title: "Before".into(),
            archived: false,
        });
        app.insert_resource(Reopen(Some("before".into())));
        app.update();
        assert!(app.world().resource::<OpenSheet>().is(Sheet::Chat));
        run_until(&mut app, |panel| !panel.loading);
        assert_eq!(said(&mut app), ["asked", "said"]);
    }

    #[test]
    fn a_chat_from_before_that_cant_open_says_why_once() {
        let mut app = chatting(false);
        let file = std::env::temp_dir().join(format!("chat-{}-file", std::process::id()));
        std::fs::write(&file, "").unwrap();
        for (id, folder) in [("gone", std::env::temp_dir()), ("Nowhere", file.join("in"))] {
            app.world_mut().resource_mut::<Chats>().put(Saved {
                id: id.into(),
                folder,
                title: id.into(),
                archived: false,
            });
            app.update();
            open(&mut app, id);
            run_until(&mut app, |panel| !panel.loading);
            let input = find(&panel(&mut app).1.tree, "text");
            for typed in ["a", "ab"] {
                let kind = EventKind::Change(Value::Text(typed.into()));
                send(&mut app, input, kind);
            }
            assert_eq!(said(&mut app).len(), 1);
        }
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn chats_are_renamed_archived_and_deleted() {
        let mut app = chatting(false);
        say(&mut app, "hello");
        run_until(&mut app, |panel| !panel.working);
        let input = find(&panel(&mut app).1.tree, "name_input");
        send(&mut app, input, EventKind::Submit("Mine".into()));
        assert_eq!(listed(&mut app), ["Mine"]);

        press(&mut app, "archive");
        assert!(listed(&mut app).is_empty() && said(&mut app).is_empty());
        press(&mut app, "archived");
        assert_eq!(listed(&mut app), ["Mine"]);
        open(&mut app, "Mine");
        press(&mut app, "delete");
        // Pressing something else in between takes it back.
        press(&mut app, "fold");
        press(&mut app, "delete");
        assert_eq!(listed(&mut app), ["Mine"]);
        press(&mut app, "delete");
        assert!(listed(&mut app).is_empty() && said(&mut app).is_empty());
        assert!(app.world().resource::<Chats>().list().is_empty());
    }

    #[test]
    fn the_chat_expands_where_the_window_has_room() {
        let mut app = chatting(false);
        let resize = |app: &mut App, width, height| {
            menu::tests::resize(app, width, height);
            (0..3).for_each(|_| app.update());
        };
        let shown = |app: &mut App| {
            let tree = &panel(app).1.tree;
            let of = |id: &str| tree.element(find(tree, id));
            let (sheet, beside) = (of("sheet"), of("left_of_talk").width);
            let hidden = of("expand").hidden;
            (sheet.width, sheet.height, beside, hidden)
        };
        let px = |length| Some(Length::Px(length));
        resize(&mut app, 1920.0, 1080.0);
        assert_eq!(shown(&mut app), (px(880.0), px(576.0), px(16.0), false));
        press(&mut app, "expand");
        app.update();
        assert_eq!(shown(&mut app), (px(1195.0), px(864.0), px(16.0), false));
        resize(&mut app, 900.0, 700.0);
        assert_eq!(shown(&mut app), (px(868.0), px(564.0), px(16.0), true));
    }

    #[test]
    fn the_agent_keeps_working_while_the_chat_is_closed_and_the_button_says_when_its_done() {
        for immersive in [false, true] {
            let mut app = chatting(immersive);
            let (root, ui, ..) = panel(&mut app);
            let (input, button) = (find(&ui.tree, "text"), find(&ui.tree, "done"));
            // In the same frame, so the agent can't finish before the chat closes.
            app.world_mut().write_message(Event {
                root,
                element: input,
                kind: EventKind::Submit("hello".into()),
            });
            send(&mut app, button, EventKind::Activate);
            run_until(&mut app, |panel| !panel.working);
            app.update();
            assert!(app.should_exit().is_none());
            assert!(dot(&mut app));
            let done = Some(Text::agent_done.get().to_owned());
            let shown = (toast(&mut app), boxed(&mut app));
            assert_eq!(
                shown,
                if immersive {
                    (done, None)
                } else {
                    (None, done)
                }
            );
            tap(&mut app, KeyCode::KeyG);
            (0..2).for_each(|_| app.update());
            assert!(!dot(&mut app));
            assert_eq!((toast(&mut app), boxed(&mut app)), (None, None));
        }
    }

    #[test]
    fn the_newest_text_stays_in_view_unless_the_person_scrolls_up() {
        let mut app = chatting(false);
        let answered = |app: &mut App| {
            say(app, &"line\n\n".repeat(40));
            run_until(app, |panel| !panel.working);
            // The time for it to glide there.
            run_for(app, Duration::from_millis(500));
            let (_, ui, drawn, _) = panel(app);
            let area = drawn.scrolled(find(&ui.tree, "messages")).unwrap();
            let node = app.world().get::<ComputedNode>(area).unwrap();
            let furthest = (node.content_size().y - node.size().y) * node.inverse_scale_factor();
            (area, furthest)
        };
        let (area, furthest) = answered(&mut app);
        let at = |app: &App| app.world().get::<ScrollPosition>(area).unwrap().y;
        assert!(furthest > 100.0 && at(&app) == furthest, "{furthest}");

        app.world_mut().get_mut::<ScrollPosition>(area).unwrap().y -= 50.0;
        run_for(&mut app, Duration::from_millis(100));
        assert_eq!(at(&app), furthest - 50.0);
        let (_, furthest) = answered(&mut app);
        assert_eq!(at(&app), furthest);
    }

    #[test]
    fn expanding_keeps_the_place_in_the_conversation() {
        let mut app = chatting(false);
        menu::tests::resize(&mut app, 1920.0, 1080.0);
        say(&mut app, &format!("{}\n\n", "word ".repeat(100)).repeat(20));
        run_until(&mut app, |panel| !panel.working);
        run_for(&mut app, Duration::from_millis(500));
        let (_, ui, drawn, _) = panel(&mut app);
        let area = drawn.scrolled(find(&ui.tree, "messages")).unwrap();
        let place = |app: &App| {
            let node = app.world().get::<ComputedNode>(area).unwrap();
            let height = node.content_size().y * node.inverse_scale_factor();
            let at = app.world().get::<ScrollPosition>(area).unwrap().y;
            (height, at / height)
        };
        let (height, _) = place(&app);
        (app.world_mut().get_mut::<ScrollPosition>(area).unwrap()).y = height * 0.4;
        (0..4).for_each(|_| app.update());
        press(&mut app, "expand");
        (0..4).for_each(|_| app.update());
        let (expanded, at) = place(&app);
        assert!(expanded < height * 0.9, "{height} {expanded}");
        assert!((at - 0.4).abs() < 0.01, "{at}");
    }

    #[test]
    fn in_immersive_mode_the_box_shows_only_over_the_menu() {
        let mut app = chatting(true);
        say(&mut app, "run");
        escape(&mut app);
        assert_eq!(boxed(&mut app), None);
        escape(&mut app);
        app.update();
        assert!(boxed(&mut app).is_some());
        escape(&mut app);
        app.update();
        assert_eq!(boxed(&mut app), None);
    }

    #[test]
    fn a_closed_box_stays_away_until_the_chat_was_open_again_and_the_agent_keeps_working() {
        let mut app = chatting(false);
        say(&mut app, "run");
        escape(&mut app);
        assert!(boxed(&mut app).is_some());
        let mut boxes = (app.world_mut()).query_filtered::<(Entity, &UiRoot), With<ChatBox>>();
        let (root, ui) = boxes.single(app.world()).unwrap();
        let element = find(&ui.tree, "hide_box");
        let kind = EventKind::Activate;
        app.world_mut().write_message(Event {
            root,
            element,
            kind,
        });
        app.update();
        assert_eq!(boxed(&mut app), None);
        assert!(!state(&mut app).1 && panel(&mut app).3.working);
        tap(&mut app, KeyCode::KeyG);
        (0..2).for_each(|_| app.update());
        escape(&mut app);
        assert!(boxed(&mut app).is_some());
    }

    fn choose_folder(app: &mut App, path: &str) {
        let button = find(&panel(app).1.tree, "folder");
        send(app, button, EventKind::Activate);
        let input = find(&panel(app).1.tree, "folder_input");
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            panel(app).2.entity(input)
        );
        send(app, input, EventKind::Submit(path.into()));
    }

    #[test]
    fn a_chat_works_in_the_default_folder_or_with_a_button_in_the_place() {
        let mut app = chatting(false);
        let own = app.world().resource::<ChatFolder>().0.clone();
        let place = place_folder(app.world().resource::<Status>()).unwrap();
        assert_ne!(own, place);
        let offered = |app: &mut App| {
            app.update();
            let ui = panel(app).1;
            !ui.tree.element(find(&ui.tree, "work_here")).hidden
        };
        say(&mut app, "hello");
        assert_eq!(panel(&mut app).3.folder, own);
        assert_eq!(app.world().resource::<Agent>().place, Some(place.clone()));
        assert!(offered(&mut app));

        press(&mut app, "new");
        press(&mut app, "work_here");
        assert_eq!(panel(&mut app).3.folder, place);
        assert!(!offered(&mut app));
    }

    #[test]
    fn a_new_chat_starts_in_the_default_mode_whatever_the_last_one_was_in() {
        let mut app = chatting(false);
        app.update();
        assert_eq!(panel(&mut app).3.mode, "auto");
        say(&mut app, "hello");
        run_until(&mut app, |panel| !panel.working);
        let select = find(&panel(&mut app).1.tree, "agent_mode");
        let picked = EventKind::Change(Value::Text("plan".into()));
        send(&mut app, select, picked);
        app.insert_resource(ChatMode::Manual);
        app.update();
        assert_eq!(panel(&mut app).3.mode, "plan");
        press(&mut app, "new");
        assert_eq!(panel(&mut app).3.mode, "default");
    }

    #[test]
    fn a_chosen_folder_is_used_at_once_or_after_the_conversation() {
        let folders = ["first", "second"].map(|name| {
            let folder = std::env::temp_dir().join(format!("chat-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            folder
        });
        let [first, second] = &folders;
        let mut app = chatting(false);
        let own = app.world().resource::<ChatFolder>().0.clone();
        choose_folder(&mut app, first.to_str().unwrap());
        assert_eq!(panel(&mut app).3.folder, *first);
        say(&mut app, "hello");
        assert_eq!(panel(&mut app).3.folder, *first);

        choose_folder(&mut app, second.to_str().unwrap());
        assert_eq!(panel(&mut app).3.folder, *first);
        assert_eq!(said(&mut app)[0], "hello");
        run_until(&mut app, |panel| !panel.working);
        say(&mut app, "hello");
        let button = find(&panel(&mut app).1.tree, "new");
        send(&mut app, button, EventKind::Activate);
        assert_eq!(panel(&mut app).3.folder, *second);

        choose_folder(&mut app, second.join("missing").to_str().unwrap());
        assert!(panel(&mut app).3.missing.is_some());
        assert_eq!(app.world().resource::<ChatFolder>().0, own);
        for folder in &folders {
            std::fs::remove_dir(folder).unwrap();
        }
    }

    #[test]
    fn opens_from_the_menu_in_immersive_mode_and_goes_back_to_it() {
        let mut app = chatting(true);
        // Closes the chat, and opens the menu.
        (0..2).for_each(|_| escape(&mut app));
        assert_eq!(state(&mut app), (false, false, true));
        let mut corners = (app.world_mut())
            .query_filtered::<(Entity, &UiRoot), (With<Buttons>, Without<TopBar>)>();
        let (root, ui) = corners.single(app.world()).unwrap();
        let element = find(&ui.tree, "chat");
        app.world_mut().write_message(Event {
            root,
            element,
            kind: EventKind::Activate,
        });
        app.update();
        assert_eq!(state(&mut app), (false, true, true));
        escape(&mut app);
        assert_eq!(state(&mut app), (false, false, true));
    }

    #[test]
    fn one_escape_closes_the_chat_while_typing_a_message() {
        for immersive in [false, true] {
            let mut app = chatting(immersive);
            assert!(app.world().resource::<InputFocus>().get().is_some());
            escape(&mut app);
            // Immersive mode goes back to walking.
            assert_eq!(state(&mut app), (immersive, false, false));
            assert_eq!(app.world().resource::<InputFocus>().get(), None);
        }
    }

    #[test]
    fn escape_leaves_the_folder_or_the_list_of_modes_before_it_closes_the_chat() {
        let mut app = chatting(false);
        let folder = find(&panel(&mut app).1.tree, "folder");
        send(&mut app, folder, EventKind::Activate);
        app.update();
        escape(&mut app);
        assert_eq!(state(&mut app), (false, true, false));

        let (root, ..) = panel(&mut app);
        let mut ui = app.world_mut().get_mut::<UiRoot>(root).unwrap();
        let modes = [("plan".into(), "Plan".into())];
        offer(&mut ui.tree, "agent_mode", modes.into_iter());
        app.update();
        let (_, ui, drawn, _) = panel(&mut app);
        let source = drawn.entity(find(&ui.tree, "agent_mode")).unwrap();
        let action = MenuAction::Open(NavAction::First);
        app.world_mut().trigger(MenuEvent { source, action });
        (0..3).for_each(|_| app.update());
        escape(&mut app);
        assert_eq!(state(&mut app), (false, true, false));
        escape(&mut app);
        assert_eq!(state(&mut app), (false, false, false));
    }

    #[test]
    fn going_somewhere_closes_the_chat() {
        let mut app = chatting(false);
        travel(&mut app, &example("meadow"));
        assert!(!state(&mut app).1);
    }

    #[test]
    fn shift_enter_starts_a_line_and_the_input_grows_to_show_it() {
        let mut app = chatting(false);
        let input = {
            let (_, ui, drawn, _) = panel(&mut app);
            drawn.entity(find(&ui.tree, "text")).unwrap()
        };
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.press(KeyCode::ShiftLeft);
        press_and_release(&mut app, KeyCode::Enter, Key::Enter);
        (0..4).for_each(|_| app.update());
        let text = app.world().get::<EditableText>(input).unwrap();
        assert_eq!(text.value().to_string(), "\n");
        assert_eq!(text.visible_lines, Some(2.0));
        assert_eq!(text.viewport.offset.y, 0.0);
        assert!(said(&mut app).is_empty());
    }
}
