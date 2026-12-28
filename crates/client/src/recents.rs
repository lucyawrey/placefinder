use bevy::camera::RenderTarget;
use bevy::camera::visibility::RenderLayers;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use place::{Address, Text};
use ui::{
    Align, Color as Token, Direction, Drawn, Element, IconName, Id, Justify, Kind, Length, Space,
    TextSize, Tree,
};

use crate::history::History;
use crate::loading::Loading;
use crate::nav::{change, find};
use crate::places::{Arrived, Place, Status};
use crate::player::Eye;
use crate::ready::Ready;
use crate::sky::{self, Gradient};
use crate::suggestions::{Ask, round_button, short, show_round_button};
use crate::views::Viewer;

/// Shows recent Places as Portals to them, with a picture of what each looked like on arrival.
pub struct RecentsPlugin;

impl Plugin for RecentsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Pictures>().add_systems(
            Update,
            (
                take_picture.run_if(resource_exists::<Gradient>),
                hang_pictures,
            ),
        );
    }
}

/// How many show.
const SHOWN: usize = 3;
/// Longer names are cut short, in characters.
const LONGEST_NAME: usize = 15;
/// What shows of a card's fill around it while it's hovered, in logical pixels.
const AROUND: f32 = 6.0;
/// How far a card's picture is from the frame's edge, in logical pixels.
const FRAME: f32 = 9.0;
/// A picture's height for its width, as an opened Portal's.
const TALL: f32 = 4.0 / 3.0;
/// A picture's width, in pixels: a card's on a screen with twice the pixels.
const PIXELS: u32 = 360;
/// Frames a picture's camera draws, so its sky and light are there.
const FRAMES: u32 = 5;

/// The cards of the latest Places other than the current one.
#[derive(Component)]
pub struct Recents {
    cards: Vec<Card>,
    shown: Vec<Address>,
}

struct Card {
    card: Id,
    /// What's pressed to take it.
    take: Id,
    name: Id,
    picture: Id,
    /// Stands in for a picture.
    icon: Id,
    /// They go there, and open a Portal to it.
    buttons: [Id; 2],
}

impl Recents {
    /// Adds the cards to the element `list`, each `width` wide, in logical pixels. On a sheet
    /// they're in its raised color.
    pub fn add(tree: &mut Tree, list: &str, width: f32, on_sheet: bool) -> Recents {
        let list = find(tree, list);
        Recents {
            cards: (0..SHOWN)
                .map(|_| add_card(tree, list, width, on_sheet))
                .collect(),
            shown: Vec::new(),
        }
    }

    pub fn focused(&self, drawn: &Drawn, focus: &InputFocus) -> bool {
        focus.get().is_some_and(|focused| {
            (self.cards.iter())
                .flat_map(|card| card.buttons.into_iter().chain([card.take]))
                .any(|id| drawn.entity(id) == Some(focused))
        })
    }

    /// The address on a card that `pressed` is in, and what pressing it asks for, or nothing for the
    /// same as Enter.
    pub fn pressed(&self, pressed: Id) -> Option<(&Address, Option<Ask>)> {
        let mut cards = self.cards.iter().zip(&self.shown);
        cards.find_map(|(card, address)| {
            let ask = match pressed {
                _ if pressed == card.buttons[1] => Some(Ask::Open),
                _ if pressed == card.buttons[0] => Some(Ask::Go),
                _ if pressed == card.take => None,
                _ => return None,
            };
            Some((address, ask))
        })
    }

    /// Shows the latest Places. Returns whether there are any.
    pub fn show(
        &mut self,
        tree: &mut Tree,
        status: &Status,
        history: &History,
        can_open: bool,
    ) -> bool {
        let here = (status.current.as_ref()).map(|c| c.address.without_fragment());
        let recent: Vec<_> = (history.recent().iter())
            .filter(|recent| Some(&recent.address) != here.as_ref())
            .take(SHOWN)
            .collect();
        for (at, card) in self.cards.iter().enumerate() {
            let recent = recent.get(at);
            change(tree, card.card, |e| e.hidden = recent.is_none());
            if let Some(recent) = recent {
                change(tree, card.name, |e| {
                    e.text = short(&recent.name, LONGEST_NAME)
                });
            }
            show_round_button(tree, card.buttons[1], !can_open, false);
        }
        self.shown = recent.iter().map(|recent| recent.address.clone()).collect();
        !self.shown.is_empty()
    }
}

fn add_card(tree: &mut Tree, list: Id, width: f32, on_sheet: bool) -> Card {
    let new = |kind| Element::new(kind);
    let size = |width, height| (Some(Length::Px(width)), Some(Length::Px(height)));
    let piece = Element {
        background: Some(if on_sheet {
            Token::Raised
        } else {
            Token::Surface
        }),
        border: Some(Space::Px(1.0)),
        border_color: Some(Token::Line),
        ..new(Kind::Box)
    };
    let card = tree.append(
        list,
        Element {
            align: Some(Align::Center),
            gap: Some(Space::Xxs),
            ..new(Kind::Box)
        },
    );
    let take = tree.append(
        card,
        Element {
            pressable: true,
            focusable: true,
            quiet: true,
            align: Some(Align::Center),
            gap: Some(Space::M),
            padding: Some(Space::Px(AROUND)),
            radius: Some(Space::Px(16.0 + AROUND)),
            ..new(Kind::Box)
        },
    );
    let label = tree.append(
        take,
        Element {
            direction: Some(Direction::Horizontal),
            align: Some(Align::Center),
            height: Some(Length::Px(32.0)),
            radius: Some(Space::Px(16.0)),
            ..piece.clone()
        },
    );
    let side = |tree: &mut Tree| {
        tree.append(
            label,
            Element {
                width: Some(Length::Px(13.0)),
                ..new(Kind::Box)
            },
        )
    };
    side(tree);
    let name = tree.append(
        label,
        Element {
            bold: Some(true),
            ..new(Kind::Text)
        },
    );
    side(tree);
    let inside = width - 2.0 * FRAME;
    let (frame_width, frame_height) = size(width, inside * TALL + FRAME);
    let frame = tree.append(
        take,
        Element {
            width: frame_width,
            height: frame_height,
            align: Some(Align::Center),
            justify: Some(Justify::End),
            ..piece.clone()
        },
    );
    let (picture_width, picture_height) = size(inside, inside * TALL);
    let picture = tree.append(
        frame,
        Element {
            width: picture_width,
            height: picture_height,
            align: Some(Align::Center),
            justify: Some(Justify::Center),
            background: Some(Token::Background),
            ..new(Kind::Box)
        },
    );
    let icon = tree.append(
        picture,
        Element {
            icon: Some(IconName::Portal),
            color: Some(Token::Muted),
            font_size: Some(TextSize::Px(32.0)),
            ..new(Kind::Icon)
        },
    );
    let both = Element {
        direction: Some(Direction::Horizontal),
        gap: Some(Space::Xxs),
        ..new(Kind::Box)
    };
    let both = tree.append(
        card,
        match on_sheet {
            true => both,
            false => Element {
                padding: Some(Space::Xs),
                radius: Some(Space::Px(21.0)),
                direction: both.direction,
                gap: both.gap,
                ..piece
            },
        },
    );
    let buttons = [
        (IconName::ArrowRight, Text::go_there),
        (IconName::PortalOpen, Text::open_portal),
    ]
    .map(|(icon, text)| round_button(tree, both, icon, text));
    Card {
        card,
        take,
        name,
        picture,
        icon,
        buttons,
    }
}

/// What recent Places looked like, kept until the app closes.
#[derive(Resource, Default)]
struct Pictures(Vec<(Address, Handle<Image>)>);

/// Draws a picture of the current Place.
#[derive(Component)]
struct PictureCamera {
    root: Entity,
    frames: u32,
}

/// Takes one picture of a Place with a scene once the player arrives and it can all be drawn, from
/// where they stand.
fn take_picture(
    mut arrived: MessageReader<Arrived>,
    mut due: Local<bool>,
    status: Res<Status>,
    loading: Res<Loading>,
    history: Res<History>,
    places: Query<&Place, With<Ready>>,
    eye: Single<Entity, With<Eye>>,
    // The eye's own is last frame's, from another Place if the player just arrived.
    transforms: TransformHelper,
    viewers: Query<&Msaa, With<Viewer>>,
    mut cameras: Query<(Entity, &mut PictureCamera)>,
    gradient: Res<Gradient>,
    mut images: ResMut<Assets<Image>>,
    mut pictures: ResMut<Pictures>,
    mut commands: Commands,
) {
    *due |= arrived.read().count() > 0;
    let root = status.current.as_ref().map(|c| c.root);
    for (camera, mut picture) in &mut cameras {
        picture.frames += 1;
        if picture.frames > FRAMES || Some(picture.root) != root {
            commands.entity(camera).despawn();
        }
    }
    let Some((root, msaa)) = root.zip(viewers.iter().next()) else {
        return;
    };
    let (Ok(place), Ok(eye)) = (places.get(root), transforms.compute_global_transform(*eye)) else {
        return;
    };
    if !*due || loading.0 || !cameras.is_empty() {
        return;
    }
    *due = false;
    let height = (PIXELS as f32 * TALL) as u32;
    let format = TextureFormat::Rgba8UnormSrgb;
    let image = images.add(Image::new_target_texture(PIXELS, height, format, None));
    let mut camera = commands.spawn((
        PictureCamera { root, frames: 0 },
        sky::camera(default()),
        // The same kind as every viewer's, which the shaders depend on.
        Projection::custom(PerspectiveProjection {
            fov: 60f32.to_radians(),
            ..default()
        }),
        RenderTarget::from(image.clone()),
        *msaa,
        RenderLayers::layer(place.layer),
        eye.compute_transform(),
    ));
    sky::show(&mut camera, place.manifest.sky, &gradient);
    let kept = history.recent().iter().take(SHOWN + 1);
    let kept: Vec<_> = kept.map(|recent| &recent.address).collect();
    let pictures = &mut pictures.0;
    pictures.retain(|(address, _)| *address != place.address && kept.contains(&address));
    pictures.push((place.address.clone(), image));
}

/// Puts each card's picture in its frame.
fn hang_pictures(
    mut roots: Query<(&mut ui::UiRoot, &Drawn, &Recents)>,
    pictures: Res<Pictures>,
    shown: Query<&ImageNode>,
    mut commands: Commands,
) {
    for (mut ui, drawn, recents) in &mut roots {
        for (card, address) in recents.cards.iter().zip(&recents.shown) {
            let picture = pictures.0.iter().find(|(a, _)| a == address);
            let picture = picture.map(|(_, image)| image);
            let Some(frame) = drawn.entity(card.picture) else {
                continue;
            };
            if shown.get(frame).ok().map(|node| &node.image) != picture {
                match picture {
                    Some(image) => commands.entity(frame).insert(ImageNode::new(image.clone())),
                    None => commands.entity(frame).remove::<ImageNode>(),
                };
            }
            if ui.tree.element(card.icon).hidden != picture.is_some() {
                ui.tree.update(card.icon, |e| e.hidden = picture.is_some());
            }
        }
    }
}
