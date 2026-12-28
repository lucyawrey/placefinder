use bevy::a11y::AccessibilityNode;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::ui_widgets::{Activate, Button, ValueChange};
use ui::{
    Drawn, Element, Event, EventKind, FollowLink, Kind, Theme, Tree, UiPlugin, UiRoot, Value,
};

fn texts(app: &mut App, root: Entity) -> Vec<String> {
    let world = app.world_mut();
    let top = world.get::<Children>(root).unwrap()[0];
    world.get::<Children>(top).map_or(vec![], |c| {
        c.iter()
            .map(|e| world.get::<Text>(e).unwrap().0.clone())
            .collect()
    })
}

#[test]
fn the_bevy_nodes_follow_the_tree() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), UiPlugin));
    let mut tree = Tree::new(Element::new(Kind::Box));
    let top = tree.root();
    let a = tree.append(
        top,
        Element {
            text: "a".into(),
            ..Element::new(Kind::Text)
        },
    );
    let b = tree.append(
        top,
        Element {
            text: "b".into(),
            ..Element::new(Kind::Button)
        },
    );
    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            UiRoot {
                tree,
                theme: Theme::default(),
                assets: String::new(),
                tab_group: 0,
                see_through: false,
            },
        ))
        .id();
    app.update();
    assert_eq!(texts(&mut app, root), ["a", "b"]);

    let mut ui = app.world_mut().get_mut::<UiRoot>(root).unwrap();
    ui.tree.update(a, |e| e.text = "c".into());
    ui.tree.remove(b);
    ui.tree.append(
        top,
        Element {
            text: "d".into(),
            ..Element::new(Kind::Link)
        },
    );
    app.update();
    assert_eq!(texts(&mut app, root), ["c", "d"]);
}

#[test]
fn activating_a_link_follows_it_and_activating_a_box_reports_it() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), UiPlugin));
    let mut tree = Tree::new(Element::new(Kind::Box));
    let top = tree.root();
    let line = tree.append(top, Element::new(Kind::Text));
    tree.append(
        line,
        Element {
            text: "go".into(),
            target: "meadow".into(),
            ..Element::new(Kind::Link)
        },
    );
    let pressable = tree.append(
        top,
        Element {
            pressable: true,
            ..Element::new(Kind::Box)
        },
    );
    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            UiRoot {
                tree,
                theme: Theme::default(),
                assets: String::new(),
                tab_group: 0,
                see_through: false,
            },
        ))
        .id();
    app.update();

    let world = app.world_mut();
    let link = world
        .query_filtered::<Entity, With<TextSpan>>()
        .single(world)
        .unwrap();
    let pressed = world
        .query_filtered::<Entity, (With<Button>, Without<TextSpan>)>()
        .single(world)
        .unwrap();
    world.trigger(Activate { entity: link });
    world.trigger(Activate { entity: pressed });

    let follows = world.resource::<Messages<FollowLink>>();
    let targets: Vec<_> = follows
        .iter_current_update_messages()
        .map(|f| &f.target)
        .collect();
    assert_eq!(targets, ["meadow"]);
    let events = world.resource::<Messages<Event>>();
    let events: Vec<_> = events.iter_current_update_messages().cloned().collect();
    assert_eq!(
        events,
        [Event {
            root,
            element: pressable,
            kind: EventKind::Activate
        }]
    );
}

fn input_app() -> (App, Entity) {
    use bevy::input::InputPlugin;
    use bevy::input_focus::InputDispatchPlugin;
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        InputPlugin,
        InputDispatchPlugin,
        bevy::ui_widgets::CheckboxPlugin,
        UiPlugin,
    ));
    // Tab skips what isn't visible, which these plugins don't work out.
    app.add_systems(
        Last,
        |mut shown: Query<(Entity, &mut InheritedVisibility)>,
         own: Query<&Visibility>,
         parents: Query<&ChildOf>| {
            for (entity, mut inherited) in &mut shown {
                let hidden = std::iter::once(entity)
                    .chain(parents.iter_ancestors(entity))
                    .any(|e| own.get(e).is_ok_and(|v| *v == Visibility::Hidden));
                *inherited = match hidden {
                    true => InheritedVisibility::HIDDEN,
                    false => InheritedVisibility::VISIBLE,
                };
            }
        },
    );
    let window = app
        .world_mut()
        .spawn((Window::default(), bevy::window::PrimaryWindow))
        .id();
    app.update();
    (app, window)
}

fn spawn_root(app: &mut App, tree: Tree, tab_group: i32) -> Entity {
    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            UiRoot {
                tree,
                theme: Theme::default(),
                assets: String::new(),
                tab_group,
                see_through: false,
            },
        ))
        .id();
    app.update();
    root
}

fn entity(app: &App, root: Entity, id: ui::Id) -> Entity {
    app.world().get::<Drawn>(root).unwrap().entity(id).unwrap()
}

fn press(app: &mut App, window: Entity, key_code: KeyCode, key: Key) {
    app.world_mut().write_message(KeyboardInput {
        key_code,
        logical_key: key,
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window,
    });
    app.update();
}

fn focused(app: &App) -> Option<Entity> {
    app.world().resource::<InputFocus>().get()
}

/// The events since the last call.
fn events(app: &mut App) -> Vec<EventKind> {
    let mut events = app.world_mut().resource_mut::<Messages<Event>>();
    events.drain().map(|e| e.kind).collect()
}

fn one(kind: Kind) -> (Tree, ui::Id) {
    let mut tree = Tree::new(Element::new(Kind::Box));
    let id = tree.append(tree.root(), Element::new(kind));
    (tree, id)
}

#[test]
fn tab_visits_a_lower_tab_group_first_then_the_page() {
    let (mut app, window) = input_app();
    let (page, button) = one(Kind::Button);
    let page = spawn_root(&mut app, page, 0);
    let (bar, field) = one(Kind::TextInput);
    let bar = spawn_root(&mut app, bar, -1);
    press(&mut app, window, KeyCode::Tab, Key::Tab);
    assert_eq!(focused(&app), Some(entity(&app, bar, field)));
    press(&mut app, window, KeyCode::Tab, Key::Tab);
    assert_eq!(focused(&app), Some(entity(&app, page, button)));
}

#[test]
fn tab_skips_what_isnt_laid_out() {
    let (mut app, window) = input_app();
    let (hidden, _) = one(Kind::Button);
    let hidden = spawn_root(&mut app, hidden, -1);
    app.world_mut().get_mut::<Node>(hidden).unwrap().display = Display::None;
    let (mut tree, group) = one(Kind::Box);
    tree.update(group, |e| e.hidden = true);
    let inside = tree.append(group, Element::new(Kind::Button));
    let after = tree.append(tree.root(), Element::new(Kind::Button));
    let page = spawn_root(&mut app, tree, 0);
    press(&mut app, window, KeyCode::Tab, Key::Tab);
    assert_eq!(focused(&app), Some(entity(&app, page, after)));

    let mut root = app.world_mut().get_mut::<UiRoot>(page).unwrap();
    root.tree.update(group, |e| e.hidden = false);
    app.update();
    press(&mut app, window, KeyCode::Tab, Key::Tab);
    assert_eq!(focused(&app), Some(entity(&app, page, inside)));
}

#[test]
fn enter_in_a_text_input_submits_its_text_and_typing_changes_its_value() {
    let (mut app, window) = input_app();
    let (mut tree, field) = one(Kind::TextInput);
    tree.update(field, |e| e.value = Value::Text("meadow".into()));
    let root = spawn_root(&mut app, tree, 0);
    let input = entity(&app, root, field);
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(input, FocusCause::Navigated);
    press(&mut app, window, KeyCode::Enter, Key::Enter);
    assert_eq!(events(&mut app), [EventKind::Submit("meadow".into())]);

    app.world_mut()
        .get_mut::<EditableText>(input)
        .unwrap()
        .editor_mut()
        .set_text("park");
    app.update();
    let typed = Value::Text("park".into());
    assert_eq!(events(&mut app), [EventKind::Change(typed.clone())]);
    let ui = app.world().get::<UiRoot>(root).unwrap();
    assert_eq!(ui.tree.element(field).value, typed);
}

#[test]
fn text_set_from_code_shows_unless_the_input_has_focus() {
    let (mut app, _) = input_app();
    let (tree, field) = one(Kind::TextInput);
    let root = spawn_root(&mut app, tree, 0);
    let input = entity(&app, root, field);
    let set = |app: &mut App, text: &str| {
        let mut ui = app.world_mut().get_mut::<UiRoot>(root).unwrap();
        ui.tree
            .update(field, |e| e.value = Value::Text(text.into()));
        app.update();
    };
    let shown = |app: &App| {
        app.world()
            .get::<EditableText>(input)
            .unwrap()
            .value()
            .to_string()
    };
    set(&mut app, "a");
    assert_eq!(shown(&app), "a");
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(input, FocusCause::Navigated);
    set(&mut app, "b");
    assert_eq!(shown(&app), "a");
    app.world_mut().resource_mut::<InputFocus>().clear();
    set(&mut app, "c");
    assert_eq!(shown(&app), "c");
}

#[test]
fn removing_a_focused_list_item_moves_focus_to_the_one_now_in_its_place() {
    let (mut app, _) = input_app();
    let mut tree = Tree::new(Element::new(Kind::Box));
    let items = tree.signal(vec!["a", "b", "c"]);
    tree.list(
        tree.root(),
        items,
        |item| *item,
        |tree, parent, item| {
            tree.append(
                parent,
                Element {
                    text: item.to_string(),
                    ..Element::new(Kind::Button)
                },
            )
        },
    );
    let [_, b, c] = *tree.children(tree.root()) else {
        panic!()
    };
    let root = spawn_root(&mut app, tree, 0);
    let set_items = |app: &mut App, list: Vec<&'static str>| {
        let mut ui = app.world_mut().get_mut::<UiRoot>(root).unwrap();
        ui.tree.set(items, list);
        app.update();
    };
    let focus = entity(&app, root, b);
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(focus, FocusCause::Navigated);
    set_items(&mut app, vec!["a", "c"]);
    assert_eq!(focused(&app), Some(entity(&app, root, c)));
    set_items(&mut app, vec!["a"]);
    assert_eq!(focused(&app), entity_of(&app, root, 0));
    set_items(&mut app, vec![]);
    assert_eq!(focused(&app), None);
}

fn entity_of(app: &App, root: Entity, index: usize) -> Option<Entity> {
    let ui = app.world().get::<UiRoot>(root).unwrap();
    let id = ui.tree.children(ui.tree.root())[index];
    Some(entity(app, root, id))
}

#[test]
fn controls_report_their_roles_and_values_to_assistive_technology() {
    use accesskit::{Role, Toggled};
    let (mut app, _) = input_app();
    let tree = ui::read(
        "page.cml",
        r#"<Box>
          <Toggle checked=true text="Sound"/>
          <Select value="b"><Item value="a" text="A"/><Item value="b" text="B"/></Select>
          <Slider value=0.5/>
        </Box>"#,
    )
    .unwrap();
    let [toggle, select, slider] = *tree.children(tree.root()) else {
        panic!()
    };
    let item = tree.children(select)[0];
    let root = spawn_root(&mut app, tree, 0);
    let access = |id| {
        let node = app.world().get::<AccessibilityNode>(entity(&app, root, id));
        node.unwrap().0.clone()
    };
    let toggle = access(toggle);
    assert_eq!(
        (toggle.role(), toggle.toggled(), toggle.label()),
        (Role::CheckBox, Some(Toggled::True), Some("Sound"))
    );
    assert_eq!(
        (access(select).role(), access(select).value()),
        (Role::ComboBox, Some("B"))
    );
    assert_eq!(access(item).role(), Role::MenuItem);
    assert_eq!(
        (access(slider).role(), access(slider).numeric_value()),
        (Role::Slider, Some(0.5))
    );
}

#[test]
fn using_a_control_changes_its_value_and_reports_it() {
    let (mut app, _) = input_app();
    let tree = ui::read(
        "page.cml",
        r#"<Box>
          <Toggle/>
          <Slider max=1.0 step=0.25/>
          <Select value="a"><Item value="a" text="A"/><Item value="b" text="B"/></Select>
        </Box>"#,
    )
    .unwrap();
    let [toggle, slider, select] = *tree.children(tree.root()) else {
        panic!()
    };
    let item = tree.children(select)[1];
    let root = spawn_root(&mut app, tree, 0);

    let source = entity(&app, root, toggle);
    app.world_mut().trigger(ValueChange {
        source,
        value: true,
        is_final: true,
    });
    let source = entity(&app, root, slider);
    app.world_mut().trigger(ValueChange {
        source,
        value: 0.6_f32,
        is_final: false,
    });
    let entity = entity(&app, root, item);
    app.world_mut().trigger(Activate { entity });

    assert_eq!(
        events(&mut app),
        [
            EventKind::Change(Value::Bool(true)),
            EventKind::Change(Value::Number(0.5)),
            EventKind::Change(Value::Text("b".into())),
        ]
    );
    let ui = app.world().get::<UiRoot>(root).unwrap();
    assert!(ui.tree.element(toggle).checked);
    assert_eq!(ui.tree.element(slider).value, Value::Number(0.5));
    assert_eq!(ui.tree.element(select).value, Value::Text("b".into()));
}

#[test]
fn space_turns_a_focused_toggle_on_and_off() {
    let (mut app, window) = input_app();
    let (tree, toggle) = one(Kind::Toggle);
    let root = spawn_root(&mut app, tree, 0);
    let entity = entity(&app, root, toggle);
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(entity, FocusCause::Navigated);
    press(&mut app, window, KeyCode::Space, Key::Space);
    press(&mut app, window, KeyCode::Space, Key::Space);
    assert_eq!(
        events(&mut app),
        [
            EventKind::Change(Value::Bool(true)),
            EventKind::Change(Value::Bool(false))
        ]
    );
}

#[test]
fn pressing_a_choice_in_a_row_picks_it() {
    let (mut app, _) = input_app();
    let (mut tree, select) = one(Kind::Select);
    tree.update(select, |e| {
        e.row = true;
        e.value = Value::Text("home".into());
    });
    let [home, last] = ["home", "last"].map(|value| {
        let item = Element {
            value: Value::Text(value.into()),
            text: value.into(),
            ..Element::new(Kind::Item)
        };
        tree.append(select, item)
    });
    let root = spawn_root(&mut app, tree, 0);
    let filled = |app: &App, id| {
        let fill = app.world().get::<BackgroundColor>(entity(app, root, id));
        fill.unwrap().0 != Color::NONE
    };
    assert!(filled(&app, home) && !filled(&app, last));

    let entity = entity(&app, root, last);
    app.world_mut().trigger(Activate { entity });
    app.update();
    let picked = Value::Text("last".into());
    assert_eq!(events(&mut app), [EventKind::Change(picked)]);
    assert!(!filled(&app, home) && filled(&app, last));
}

#[test]
fn a_button_with_only_an_icon_is_named_by_its_tooltip() {
    let (mut app, _) = input_app();
    let (mut tree, button) = one(Kind::Box);
    tree.update(button, |e| {
        e.pressable = true;
        e.tooltip = "Back".into();
    });
    let icon = Element {
        icon: Some(ui::IconName::ChevronLeft),
        ..Element::new(Kind::Icon)
    };
    tree.append(button, icon);
    let root = spawn_root(&mut app, tree, 0);
    let node = app
        .world()
        .get::<AccessibilityNode>(entity(&app, root, button));
    assert_eq!(node.unwrap().label(), Some("Back"));
}
