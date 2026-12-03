use bevy::prelude::*;
use bevy::ui_widgets::{Activate, Button};
use ui::{Activated, Element, FollowLink, Kind, Tree, UiPlugin, UiRoot};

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
                assets: String::new(),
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
                assets: String::new(),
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
    let activated = world.resource::<Messages<Activated>>();
    let ids: Vec<_> = activated
        .iter_current_update_messages()
        .map(|a| (a.root, a.id))
        .collect();
    assert_eq!(ids, [(root, pressable)]);
}
