use bevy::camera::RenderTarget;
use bevy::camera::visibility::RenderLayers;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::ui::UiSystems;
use place::{Address, Text};
use ui::{
    Align, Color as Token, Direction, DrawUi, Drawn, Element, IconName, Id, Justify, Kind, Length,
    Space, TextSize, Tree,
};

use crate::bookmarks::Bookmarks;
use crate::history::{History, Named};
use crate::loading::Loading;
use crate::nav::{change, find};
use crate::places::{Arrived, Place, Status};
use crate::player::Eye;
use crate::ready::Ready;
use crate::reorder::{Shown, Spot};
use crate::sky::{self, Gradient};
use crate::suggestions::short;
use crate::views::Viewer;

/// Shows recent and bookmarked Places as Portals to them, with a picture of what each looked like
/// on arrival.
pub struct RecentsPlugin;

impl Plugin for RecentsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Pictures>()
            .add_systems(Update, take_picture.run_if(resource_exists::<Gradient>))
            // In the frame a picture's frame changes hands, so another Place's doesn't flash there.
            .add_systems(
                PostUpdate,
                hang_pictures.after(DrawUi).before(UiSystems::Prepare),
            );
    }
}

/// The most cards on a shelf, with the one for all there are.
const SHOWN: usize = 7;
/// A shelf's gaps, and what's around its cards' frames, in logical pixels.
const AROUND: f32 = 8.0;
/// The room a character of a card's name takes, in logical pixels.
const LETTER: f32 = 7.2;
/// The width of a card's frame, in logical pixels.
const FRAME: f32 = 4.0;
/// The same of the larger card for the current Place, and what's around it.
const HERE_FRAME: f32 = 9.0;
const AROUND_HERE: f32 = 12.0;
/// The current Place's name is cut short, in characters.
const LONGEST_HERE: usize = 15;
/// A picture's height for its width, as an opened Portal's.
const TALL: f32 = 4.0 / 3.0;
/// A picture's width, in pixels: a card's on a screen with twice the pixels.
const PIXELS: u32 = 360;
/// Frames a picture's camera draws, so its sky and light are there.
const FRAMES: u32 = 5;

/// The elements of a root that show a Place's picture, and which Place's.
#[derive(Component, Default)]
pub struct Frames(pub Vec<(Id, Address)>);

/// Two shelves of small Portals: the latest Places other than the current one, and the newest
/// bookmarks, with one that opens the list of all of them at the end.
#[derive(Component)]
pub struct Shelves {
    recents: Shelf,
    bookmarks: Shelf,
    /// A card's width, in logical pixels.
    width: f32,
    /// How wide the shelves are, in logical pixels.
    pub room: f32,
    /// Whether only the bookmarks' shelf shows, where there's no room for both.
    pub low: bool,
}

struct Shelf {
    shelf: Id,
    row: Id,
    cards: Vec<Card>,
    shown: Vec<Address>,
}

struct Card {
    /// What's pressed to take it.
    take: Id,
    name: Id,
    picture: Id,
}

impl Shelves {
    /// Adds the shelves to the element `list`, with cards `width` wide, in logical pixels. `close`
    /// ones have less space around their headings.
    pub fn add(tree: &mut Tree, list: &str, width: f32, close: bool) -> Shelves {
        let list = find(tree, list);
        let gap = if close { AROUND } else { AROUND / 2.0 };
        tree.update(list, |e| e.gap = Some(Space::Px(gap)));
        let recents = Shelf::add(tree, list, Text::recent_places, width, SHOWN - 1, close);
        let bookmarks = Shelf::add(tree, list, Text::bookmarks, width, SHOWN - 1, close);
        for card in &bookmarks.cards {
            tree.update(card.take, |e| e.draggable = true);
        }
        // There's no list of the whole history yet.
        let history = add_all(tree, recents.row, width, Text::all_history, IconName::Clock);
        tree.update(history, |e| {
            e.disabled = true;
            e.color = Some(Token::Muted);
        });
        let (text, icon) = (Text::all_bookmarks, IconName::LayoutGrid);
        let all = add_all(tree, bookmarks.row, width, text, icon);
        tree.update(all, |e| e.id = "all_bookmarks".into());
        Shelves {
            recents,
            bookmarks,
            width,
            room: width * SHOWN as f32,
            low: false,
        }
    }

    pub fn focused(&self, tree: &Tree, drawn: &Drawn, focus: &InputFocus) -> bool {
        let rows = [self.recents.row, self.bookmarks.row];
        focus.get().is_some_and(|focused| {
            (rows.iter().flat_map(|row| tree.children(*row)))
                .any(|id| drawn.entity(*id) == Some(focused))
        })
    }

    /// The address on a card that was pressed, and whether it's a bookmark.
    pub fn pressed(&self, pressed: Id) -> Option<(&Address, bool)> {
        let on = |shelf: &Shelf| shelf.cards.iter().position(|card| card.take == pressed);
        let recent = on(&self.recents).and_then(|at| self.recents.shown.get(at));
        let bookmark = || on(&self.bookmarks).and_then(|at| self.bookmarks.shown.get(at));
        recent
            .map(|address| (address, false))
            .or_else(|| bookmark().map(|address| (address, true)))
    }

    /// Shows as many of the latest as there's room for.
    pub fn show(
        &mut self,
        tree: &mut Tree,
        status: &Status,
        history: &History,
        bookmarks: &Bookmarks,
        frames: &mut Frames,
        shown: &mut Shown,
    ) {
        let fit = ((self.room / self.width) as usize).clamp(1, SHOWN);
        let gap = (self.room - self.width * fit as f32) / (fit - 1).max(1) as f32;
        let here = (status.current.as_ref()).map(|c| c.address.without_fragment());
        let recent = (history.recent().iter()).filter(|r| Some(&r.address) != here.as_ref());
        let longest = (self.width / LETTER) as usize;
        self.recents.show(tree, recent.take(fit - 1), longest, gap);
        let bookmarks = bookmarks.list().iter().take(fit - 1);
        self.bookmarks.show(tree, bookmarks, longest, gap);
        let no_recents = self.low || self.recents.shown.is_empty();
        change(tree, self.recents.shelf, |e| e.hidden = no_recents);
        frames.0.clear();
        for shelf in [&self.recents, &self.bookmarks] {
            let cards = shelf.cards.iter().map(|card| card.picture);
            frames.0.extend(cards.zip(shelf.shown.iter().cloned()));
        }
        let bookmarks = self.bookmarks.cards.iter().zip(&self.bookmarks.shown);
        shown.0 = bookmarks
            .map(|(card, address)| Spot {
                take: card.take,
                moves: card.take,
                address: address.clone(),
            })
            .collect();
    }
}

impl Shelf {
    fn add(tree: &mut Tree, list: Id, title: Text, width: f32, cards: usize, close: bool) -> Shelf {
        let new = |kind| Element::new(kind);
        let shelf = tree.append(
            list,
            Element {
                gap: (!close).then_some(Space::Px(AROUND / 2.0)),
                ..new(Kind::Box)
            },
        );
        let heading = tree.append(
            shelf,
            Element {
                direction: Some(Direction::Horizontal),
                align: Some(Align::Center),
                height: Some(Length::Px(if close { 24.0 } else { 36.0 })),
                gap: Some(Space::Px(AROUND)),
                ..new(Kind::Box)
            },
        );
        tree.append(heading, new(Kind::Box));
        tree.append(
            heading,
            Element {
                text: title.get().into(),
                bold: Some(true),
                ..new(Kind::Text)
            },
        );
        let row = tree.append(
            shelf,
            Element {
                direction: Some(Direction::Horizontal),
                ..new(Kind::Box)
            },
        );
        Shelf {
            shelf,
            row,
            cards: (0..cards).map(|_| add_card(tree, row, width)).collect(),
            shown: Vec::new(),
        }
    }

    fn show<'a>(
        &mut self,
        tree: &mut Tree,
        places: impl Iterator<Item = &'a Named>,
        longest: usize,
        gap: f32,
    ) {
        let places: Vec<_> = places.collect();
        change(tree, self.row, |e| e.gap = Some(Space::Px(gap.max(0.0))));
        for (at, card) in self.cards.iter().enumerate() {
            let place = places.get(at);
            change(tree, card.take, |e| {
                e.hidden = place.is_none();
                e.tooltip = place.map_or(String::new(), |p| format!("{}\n{}", p.name, p.address));
            });
            if let Some(place) = place {
                change(tree, card.name, |e| e.text = short(&place.name, longest));
            }
        }
        self.shown = places.iter().map(|place| place.address.clone()).collect();
    }
}

fn px(length: f32) -> Option<Length> {
    Some(Length::Px(length))
}

fn add_card(tree: &mut Tree, row: Id, width: f32) -> Card {
    let new = |kind| Element::new(kind);
    let take = tree.append(
        row,
        Element {
            pressable: true,
            focusable: true,
            quiet: true,
            align: Some(Align::Center),
            gap: Some(Space::Px(AROUND)),
            width: px(width),
            radius: Some(Space::Px(14.0)),
            ..new(Kind::Box)
        },
    );
    tree.append(take, new(Kind::Box));
    let inside = width - 2.0 * (AROUND + FRAME);
    let inside = Vec2::new(inside, inside * TALL);
    let frame = tree.append(
        take,
        Element {
            width: px(inside.x + 2.0 * FRAME),
            height: px(inside.y + FRAME),
            align: Some(Align::Center),
            justify: Some(Justify::End),
            background: Some(Token::Line),
            ..new(Kind::Box)
        },
    );
    let picture = add_picture(tree, frame, inside);
    let name = tree.append(
        take,
        Element {
            bold: Some(true),
            font_size: Some(TextSize::S),
            ..new(Kind::Text)
        },
    );
    tree.append(take, new(Kind::Box));
    Card {
        take,
        name,
        picture,
    }
}

/// Adds the card at the end of a shelf that opens all there are.
fn add_all(tree: &mut Tree, row: Id, width: f32, text: Text, icon: IconName) -> Id {
    let all = add_card(tree, row, width);
    tree.update(all.name, |e| e.text = text.get().into());
    tree.update(all.picture, |e| e.background = Some(Token::Raised));
    tree.append(
        all.picture,
        Element {
            icon: Some(icon),
            font_size: Some(TextSize::Px(28.0)),
            ..Element::new(Kind::Icon)
        },
    );
    all.take
}

/// Adds a frame that's empty until its Place has a picture.
pub fn add_picture(tree: &mut Tree, parent: Id, size: Vec2) -> Id {
    tree.append(
        parent,
        Element {
            width: px(size.x),
            height: px(size.y),
            align: Some(Align::Center),
            justify: Some(Justify::Center),
            background: Some(Token::Background),
            ..Element::new(Kind::Box)
        },
    )
}

/// A larger card for the current Place, which can't be pressed.
#[derive(Component)]
pub struct Here {
    card: Id,
    name: Id,
    picture: Id,
}

impl Here {
    /// Adds it to the element `list`, `width` wide, in logical pixels.
    pub fn add(tree: &mut Tree, list: &str, width: f32) -> Here {
        let list = find(tree, list);
        let new = |kind| Element::new(kind);
        let piece = Element {
            background: Some(Token::Raised),
            border: Some(Space::Px(1.0)),
            border_color: Some(Token::Line),
            ..new(Kind::Box)
        };
        let card = tree.append(
            list,
            Element {
                align: Some(Align::Center),
                gap: Some(Space::S),
                padding: Some(Space::Px(AROUND_HERE)),
                ..new(Kind::Box)
            },
        );
        let label = tree.append(
            card,
            Element {
                direction: Some(Direction::Horizontal),
                align: Some(Align::Center),
                height: px(32.0),
                radius: Some(Space::Px(16.0)),
                background: Some(Token::Surface),
                ..piece.clone()
            },
        );
        let side = Element {
            width: px(13.0),
            ..new(Kind::Box)
        };
        tree.append(label, side.clone());
        let name = tree.append(
            label,
            Element {
                bold: Some(true),
                ..new(Kind::Text)
            },
        );
        tree.append(label, side);
        let inside = width - 2.0 * HERE_FRAME;
        let frame = tree.append(
            card,
            Element {
                width: px(width),
                height: px(inside * TALL + HERE_FRAME),
                align: Some(Align::Center),
                justify: Some(Justify::End),
                ..piece
            },
        );
        let picture = add_picture(tree, frame, Vec2::new(inside, inside * TALL));
        Here {
            card,
            name,
            picture,
        }
    }

    pub fn show(&self, tree: &mut Tree, status: &Status, frames: &mut Frames) {
        change(tree, self.card, |e| e.hidden = status.current.is_none());
        if let Some(current) = &status.current {
            change(tree, self.name, |e| {
                e.text = short(&current.manifest.name, LONGEST_HERE)
            });
        }
        let here = status.current.iter();
        frames.0 = here.map(|c| (self.picture, c.address.clone())).collect();
    }
}

/// What recent and bookmarked Places looked like, kept until the app closes.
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
    (history, bookmarks): (Res<History>, Res<Bookmarks>),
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
    let recent = history.recent().iter().take(SHOWN + 1);
    let kept = recent.chain(bookmarks.list());
    let kept: Vec<_> = kept.map(|p| p.address.without_fragment()).collect();
    let pictures = &mut pictures.0;
    pictures.retain(|(address, _)| *address != place.address && kept.contains(address));
    pictures.push((place.address.clone(), image));
}

/// Puts each Place's picture in its frames.
fn hang_pictures(
    roots: Query<(&Drawn, &Frames)>,
    pictures: Res<Pictures>,
    shown: Query<&ImageNode>,
    mut commands: Commands,
) {
    for (drawn, frames) in &roots {
        for (frame, address) in &frames.0 {
            let address = address.without_fragment();
            let picture = pictures.0.iter().find(|(a, _)| *a == address);
            let picture = picture.map(|(_, image)| image);
            let Some(frame) = drawn.entity(*frame) else {
                continue;
            };
            if shown.get(frame).ok().map(|node| &node.image) != picture {
                match picture {
                    Some(image) => commands.entity(frame).insert(ImageNode::new(image.clone())),
                    None => commands.entity(frame).remove::<ImageNode>(),
                };
            }
        }
    }
}
