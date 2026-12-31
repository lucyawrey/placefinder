use std::collections::VecDeque;

use bevy::asset::uuid::Uuid;
use bevy::camera::NormalizedRenderTarget;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::MouseScrollUnit;
use bevy::input::touch::TouchPhase;
use bevy::input_focus::InputFocus;
use bevy::picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput};
use bevy::prelude::*;
use bevy::text::{EditableText, TextEdit};
use bevy::window::{PrimaryWindow, WindowRef};
use bevy_mod_xr::session::{XrState, session_running};
use place::Text;
use rmcp::serde_json::{Value, json};
use ui::{Screen, Shown};

use super::screenshot::Offscreen;
use super::{Inbox, Reply};
use crate::places::Traveling;
use crate::top_bar::Pieces;

/// Lets agents use the UI, with a pointer of their own.
pub struct HandsPlugin;

impl Plugin for HandsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Hands>()
            .add_systems(Startup, |mut commands: Commands| {
                commands.spawn(HAND);
            })
            .add_systems(Update, act.after(super::answer).before(Traveling));
    }
}

/// Points and lengths are in the window's physical pixels, as in a screenshot.
pub enum Request {
    List,
    Press(Vec2),
    Scroll { at: Vec2, by: f32 },
    Type { text: String, submit: bool },
}

pub struct Asked {
    pub request: Request,
    /// Whether the chat's own agent asks, which only gets the Place's page: it could answer its own
    /// approvals otherwise.
    pub chat: bool,
    pub reply: Reply<Value>,
}

const HAND: PointerId = PointerId::Custom(Uuid::from_u128(0x6861_6e64));
/// Frames until what a press or Enter sets off, such as a travel, has begun.
const SETTLED: u32 = 4;

#[derive(Resource, Default)]
pub struct Hands {
    waiting: VecDeque<Asked>,
    acting: Option<Acting>,
}

impl Hands {
    pub fn busy(&self) -> bool {
        self.acting.is_some()
    }
}

/// Something done to the UI, until it has had its effect.
struct Acting {
    frames: u32,
    pressed: Option<Location>,
    answer: Value,
    reply: Reply<Value>,
}

fn act(
    inbox: Res<Inbox<Asked>>,
    headset: Option<Res<XrState>>,
    mut hands: ResMut<Hands>,
    window: Single<(Entity, &Window), With<PrimaryWindow>>,
    offscreen: Query<(), With<Offscreen>>,
    mut screen: ParamSet<(Screen, Query<&mut EditableText>)>,
    own: Query<(), With<Pieces>>,
    focus: Res<InputFocus>,
    mut pointer: MessageWriter<PointerInput>,
    mut keys: MessageWriter<KeyboardInput>,
) {
    let headset = session_running(headset);
    for asked in inbox.0.lock().unwrap().try_iter() {
        if headset {
            _ = asked.reply.send(Err(Text::mcp_headset.get().into()));
        } else {
            hands.waiting.push_back(asked);
        }
    }
    let mut send = |location: &Location, action| {
        pointer.write(PointerInput::new(HAND, location.clone(), action));
    };
    if let Some(acting) = &mut hands.acting {
        if let Some(location) = acting.pressed.take() {
            send(&location, PointerAction::Release(PointerButton::Primary));
        }
        acting.frames += 1;
        if acting.frames == SETTLED {
            let Acting { answer, reply, .. } = hands.acting.take().expect("it's acting");
            _ = reply.send(Ok(answer));
        }
        return;
    }
    // A screenshot of a covered window borrows the UI, which then isn't on the window.
    if !offscreen.is_empty() {
        return;
    }
    let Some(Asked {
        request,
        chat,
        reply,
    }) = hands.waiting.pop_front()
    else {
        return;
    };
    let off_limits = |shown: &Shown| chat && own.contains(shown.root);
    let refused = match &request {
        Request::List => false,
        Request::Press(at) | Request::Scroll { at, .. } => {
            screen.p0().at(*at).as_ref().is_some_and(off_limits)
        }
        Request::Type { .. } => {
            (screen.p0().elements().iter()).any(|shown| shown.focused && off_limits(shown))
        }
    };
    if refused {
        _ = reply.send(Err(Text::mcp_own_ui.get().into()));
        return;
    }
    let (window, scale) = (window.0, window.1.scale_factor());
    let location = |at: Vec2| Location {
        target: NormalizedRenderTarget::Window(
            WindowRef::Entity(window)
                .normalize(None)
                .expect("it's a window"),
        ),
        position: at / scale,
    };
    let there = PointerAction::Move { delta: Vec2::ZERO };
    let mut hit = |at| json!({ "hit": screen.p0().at(at).map(describe) });
    let (answer, pressed) = match request {
        Request::List => {
            let elements = screen.p0().elements().into_iter();
            let elements = elements.filter(|shown| !off_limits(shown)).map(describe);
            let elements: Vec<Value> = elements.collect();
            _ = reply.send(Ok(json!({ "elements": elements })));
            return;
        }
        Request::Press(at) => {
            let location = location(at);
            send(&location, there);
            send(&location, PointerAction::Press(PointerButton::Primary));
            (hit(at), Some(location))
        }
        Request::Scroll { at, by } => {
            let scroll = PointerAction::Scroll {
                unit: MouseScrollUnit::Pixel,
                x: 0.0,
                // A wheel turned up is positive.
                y: -by / scale,
                phase: TouchPhase::Moved,
            };
            let location = location(at);
            send(&location, there);
            send(&location, scroll);
            (hit(at), None)
        }
        Request::Type { text, submit } => {
            let mut inputs = screen.p1();
            let Some(mut input) = focus.get().and_then(|e| inputs.get_mut(e).ok()) else {
                _ = reply.send(Err(Text::mcp_no_text_input.get().into()));
                return;
            };
            input.queue_edit(TextEdit::SelectAll);
            input.queue_edit(TextEdit::Insert(text.into()));
            for state in [ButtonState::Pressed, ButtonState::Released] {
                if submit {
                    keys.write(KeyboardInput {
                        key_code: KeyCode::Enter,
                        logical_key: Key::Enter,
                        state,
                        text: None,
                        repeat: false,
                        window,
                    });
                }
            }
            (json!({}), None)
        }
    };
    hands.acting = Some(Acting {
        frames: 0,
        pressed,
        answer,
        reply,
    });
}

fn describe(shown: Shown) -> Value {
    let value = shown.value.map(|value| match value {
        ui::Value::Text(text) => json!(text),
        ui::Value::Number(number) => json!(number),
        ui::Value::Bool(on) => json!(on),
    });
    let areas = shown.areas.iter().map(|area| {
        json!({
            "x": area.min.x,
            "y": area.min.y,
            "width": area.width(),
            "height": area.height(),
        })
    });
    json!({
        "id": Some(shown.id).filter(|id| !id.is_empty()),
        "role": format!("{:?}", shown.role),
        "words": shown.words,
        "value": value,
        "disabled": shown.disabled,
        "focused": shown.focused,
        "areas": areas.collect::<Vec<_>>(),
        "press_at": shown.press_at.map(|at| at.to_array()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tests::{call, load, mcp_app, text};
    use crate::places::Status;
    use crate::places::tests::{current, example};

    /// The element of this role with these words.
    fn find(app: &mut App, port: u16, role: &str, words: &str) -> Value {
        let ui = call(app, port, "list_ui", json!({}));
        let elements = ui["structuredContent"]["elements"].as_array().unwrap();
        let mut found = elements
            .iter()
            .filter(|e| e["role"] == role && e["words"].as_str().unwrap().trim() == words);
        found
            .next()
            .unwrap_or_else(|| panic!("no {role} {words:?} in {ui:#}"))
            .clone()
    }

    fn press(app: &mut App, port: u16, role: &str, words: &str) -> Value {
        let at = &find(app, port, role, words)["press_at"];
        let pressed = call(app, port, "press", json!({ "x": at[0], "y": at[1] }));
        pressed["structuredContent"]["hit"].clone()
    }

    /// Runs the app until the travel it's on ends and the top bar shows that, a frame later.
    fn finish(app: &mut App) {
        for _ in 0..4000 {
            if app.world().resource::<Status>().loading.is_none() {
                app.update();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.update();
        }
        panic!("the travel didn't end");
    }

    #[test]
    fn lists_controls_with_what_they_are_set_to() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "ui-test");
        let ui = call(&mut app, port, "list_ui", json!({}));
        let elements = ui["structuredContent"]["elements"].as_array().unwrap();
        let input = |e: &&Value| e["role"] == "TextInput";
        let inputs: Vec<_> = elements.iter().filter(input).map(|e| &e["value"]).collect();
        assert_eq!(
            inputs,
            [&json!(current(&app)), &json!("Default input text :)")]
        );
        assert_eq!(
            find(&mut app, port, "CheckBox", "A checked toggle")["value"],
            true
        );
        let disabled = find(&mut app, port, "CheckBox", "A disabled toggle");
        assert_eq!(
            (&disabled["disabled"], &disabled["press_at"]),
            (&json!(true), &Value::Null)
        );
    }

    #[test]
    fn presses_what_is_at_a_point_at_any_scale() {
        for scale in [1.0, 2.0] {
            let (mut app, port) = mcp_app();
            resize(&mut app, 1600 * scale as u32, 1200 * scale as u32, scale);
            load(&mut app, port, "ui-test");

            assert_eq!(
                press(&mut app, port, "CheckBox", "A toggle")["value"],
                false
            );
            assert_eq!(find(&mut app, port, "CheckBox", "A toggle")["value"], true);

            let hit = press(&mut app, port, "Link", "meadow");
            assert_eq!(hit["words"], "meadow", "{hit}");
            finish(&mut app);
            assert_eq!(current(&app), format!("{}#home", example("meadow")));
        }
    }

    #[test]
    fn only_an_open_selects_items_can_be_pressed() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "ui-test");
        let item = |app: &mut App| find(app, port, "MenuItem", "Third choice")["press_at"].clone();
        assert_eq!(item(&mut app), Value::Null);
        press(&mut app, port, "ComboBox", "");
        assert_ne!(item(&mut app), Value::Null);
        press(&mut app, port, "MenuItem", "Third choice");
        assert_eq!(
            find(&mut app, port, "ComboBox", "")["value"],
            "Third choice"
        );
    }

    fn resize(app: &mut App, width: u32, height: u32, scale: f32) {
        let mut window = app.world_mut().query::<&mut Window>();
        let mut window = window.single_mut(app.world_mut()).unwrap();
        window.resolution.set_scale_factor_override(Some(scale));
        window.resolution.set_physical_resolution(width, height);
    }

    #[test]
    fn what_is_off_the_window_cannot_be_pressed() {
        let (mut app, port) = mcp_app();
        resize(&mut app, 1280, 10, 1.0);
        app.update();
        let home = find(&mut app, port, "Button", Text::home.get());
        assert_eq!(home["press_at"], Value::Null, "{home}");
    }

    #[test]
    fn scrolls_by_a_screenshots_pixels_at_any_scale() {
        for (scale, pixels) in [(1.0, 1280), (2.0, 2560)] {
            let (mut app, port) = mcp_app();
            resize(&mut app, pixels, 600 * scale as u32, scale);
            load(&mut app, port, "ui-test");
            let top = |app: &mut App| {
                let heading = find(app, port, "Heading", "UI Test Heading");
                heading["areas"][0]["y"].as_f64().unwrap()
            };
            let before = top(&mut app);
            let by = json!({ "x": 700, "y": 400, "by": 100 });
            call(&mut app, port, "scroll", by);
            assert!((before - top(&mut app) - 100.0).abs() < 1.0);
        }
    }

    #[test]
    fn scrolling_brings_more_into_reach() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "ui-test");
        let last = |app: &mut App| find(app, port, "Button", "Item 12")["press_at"].clone();
        assert_eq!(last(&mut app), Value::Null);
        // The page, then the list in it.
        call(
            &mut app,
            port,
            "scroll",
            json!({ "x": 700, "y": 400, "by": 200 }),
        );
        let first = &find(&mut app, port, "Button", "Item 1")["press_at"];
        let list = json!({ "x": first[0], "y": first[1], "by": 5000 });
        call(&mut app, port, "scroll", list);
        assert_ne!(last(&mut app), Value::Null);
    }

    #[test]
    fn a_long_address_shows_its_start_unless_the_caret_is_further_along() {
        let (mut app, port) = mcp_app();
        resize(&mut app, 700, 600, 1.0);
        load(&mut app, port, "materials/emissive-strength");
        press(&mut app, port, "TextInput", "");
        let address = app.world().resource::<InputFocus>().get().unwrap();
        let offset = |app: &mut App| {
            (0..3).for_each(|_| app.update());
            let input = app.world().get::<EditableText>(address).unwrap();
            input.viewport.offset
        };
        assert_eq!(offset(&mut app), Vec2::ZERO);
        let mut input = app.world_mut().get_mut::<EditableText>(address).unwrap();
        let selected = input.editor().raw_selection().text_range();
        assert_eq!(selected, 0..input.value().to_string().len());

        input.queue_edit(TextEdit::TextEnd(false));
        let end = offset(&mut app);
        assert!(end.x > 0.0 && end.y == 0.0, "{end}");
        app.world_mut().resource_mut::<InputFocus>().clear();
        assert_eq!(offset(&mut app), Vec2::ZERO);
    }

    #[test]
    fn typing_an_address_travels_there_or_says_why_not() {
        let (mut app, port) = mcp_app();
        load(&mut app, port, "ui-test");
        let typed = json!({ "text": example("meadow"), "submit": true });
        let unfocused = call(&mut app, port, "type_text", typed.clone());
        assert_eq!(text(&unfocused), Text::mcp_no_text_input.get());

        press(&mut app, port, "TextInput", "");
        call(&mut app, port, "type_text", typed);
        finish(&mut app);
        assert_eq!(current(&app), example("meadow"));

        press(&mut app, port, "Button", Text::reload.get());
        finish(&mut app);
        press(&mut app, port, "TextInput", "");
        call(
            &mut app,
            port,
            "type_text",
            json!({ "text": "place:///x", "submit": true }),
        );
        let scene = call(&mut app, port, "inspect_scene", json!({}));
        assert!(scene["structuredContent"]["error"].is_string(), "{scene}");
    }
}
