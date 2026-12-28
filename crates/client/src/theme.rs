use bevy::prelude::*;
use ui::Theme;

/// Keeps the fonts `theme.con` names loaded.
#[derive(Resource)]
pub struct ThemeFonts(#[expect(dead_code)] [Handle<Font>; 4]);

impl FromWorld for ThemeFonts {
    fn from_world(world: &mut World) -> Self {
        let mut fonts = world.resource_mut::<Assets<Font>>();
        let files: [&[u8]; 4] = [
            include_bytes!("../fonts/BricolageGrotesque.ttf"),
            include_bytes!("../fonts/AtkinsonHyperlegible-Regular.ttf"),
            include_bytes!("../fonts/AtkinsonHyperlegible-Bold.ttf"),
            include_bytes!("../fonts/JetBrainsMono.ttf"),
        ];
        ThemeFonts(files.map(|file| fonts.add(Font::from_bytes(file.to_vec()))))
    }
}

/// The look of the browser's own UI, from `theme.con`.
pub fn green_islands() -> Theme {
    Theme::read("theme.con", include_str!("theme.con")).expect("the theme's file reads")
}
