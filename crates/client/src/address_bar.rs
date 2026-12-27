use bevy::prelude::*;
use bevy::text::EditableText;
use ui::{Color, Event, EventKind, Id, Tree, UiRoot, Value};

use crate::places::{Status, Travel};

/// The address bar, drawn by the UI system from `address_bar.cml`.
pub struct AddressBarPlugin;

impl Plugin for AddressBarPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn)
            .add_systems(Update, (show_status, spin, travel, make_room));
    }
}

/// The bar's root, and its elements.
#[derive(Component)]
pub struct AddressBar {
    address: Id,
    spinner: Id,
    go: Id,
    status: Id,
}

impl AddressBar {
    /// Its laid-out height, in logical pixels.
    pub fn height(node: &ComputedNode) -> f32 {
        node.size().y * node.inverse_scale_factor
    }
}

const SPINNER: Color = Color::Rgb(102, 153, 255);

/// The bar's tree, read from its file, and its elements.
fn read() -> (Tree, AddressBar) {
    let mut tree = ui::read("address_bar.cml", include_str!("address_bar.cml"))
        .expect("the address bar's file reads");
    let find = |id| tree.find(id).expect("the address bar's file has each id");
    let bar = AddressBar {
        address: find("address"),
        spinner: find("spinner"),
        go: find("go"),
        status: find("status"),
    };
    tree.update(bar.go, |e| e.text = place::Text::go_button.get().into());
    (tree, bar)
}

fn spawn(mut commands: Commands) {
    let (tree, bar) = read();
    commands.spawn((
        Name::new("Address bar"),
        Node {
            width: percent(100),
            ..default()
        },
        UiRoot {
            tree,
            theme: crate::theme::green_islands(),
            assets: String::new(),
            // Before the page's group, which is 0, so Tab cycles through the bar and then the page.
            tab_group: -1,
        },
        bar,
    ));
}

fn show_status(status: Res<Status>, bar: Single<(&mut UiRoot, &AddressBar)>) {
    if !status.is_changed() {
        return;
    }
    let (mut ui, bar) = bar.into_inner();
    let tree = &mut ui.tree;
    // Before any Place has loaded, the address being loaded stays shown, even after it fails.
    let shown = match &status.current {
        Some(current) => Some(current.address.to_string()),
        None => status.loading.clone(),
    };
    if let Some(address) = shown {
        tree.update(bar.address, |e| e.value = Value::Text(address));
    }
    let loading = status.loading.is_some();
    tree.update(bar.spinner, |e| e.border_color = loading.then_some(SPINNER));
    tree.update(bar.status, |e| {
        e.text = match &status.error {
            Some(reason) => place::Text::load_failed.fill(&[("reason", reason)]),
            None => String::new(),
        }
    });
}

/// Spins while a Place loads.
fn spin(
    time: Res<Time>,
    bar: Single<(&ui::Drawn, &AddressBar)>,
    mut transforms: Query<&mut UiTransform>,
) {
    let (drawn, bar) = *bar;
    if let Some(mut spinner) = drawn
        .entity(bar.spinner)
        .and_then(|e| transforms.get_mut(e).ok())
    {
        spinner.rotation = Rot2::radians(time.elapsed_secs() * 6.0);
    }
}

/// Enter in the address, or the Go button, travels to the address shown.
fn travel(
    mut events: MessageReader<Event>,
    bar: Single<(Entity, &ui::Drawn, &AddressBar)>,
    shown: Query<&EditableText>,
    mut travel: MessageWriter<Travel>,
) {
    let (root, drawn, bar) = *bar;
    for event in events.read().filter(|e| e.root == root) {
        let target = match &event.kind {
            EventKind::Submit(text) if event.element == bar.address => text.clone(),
            // What's typed, which a status change doesn't replace.
            EventKind::Activate if event.element == bar.go => {
                let Some(field) = drawn.entity(bar.address).and_then(|e| shown.get(e).ok()) else {
                    continue;
                };
                field.value().to_string()
            }
            _ => continue,
        };
        travel.write(Travel {
            target,
            from_portal: false,
            crossing: None,
        });
    }
}

/// Places each Place's page below the bar, whose file decides its height.
fn make_room(
    bar: Single<&ComputedNode, With<AddressBar>>,
    mut pages: Query<&mut Node, (With<UiRoot>, Without<AddressBar>)>,
) {
    let top = px(AddressBar::height(&bar));
    for mut page in &mut pages {
        if page.top != top {
            page.top = top;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_bars_file_reads_with_each_element_it_needs() {
        super::read();
    }
}
