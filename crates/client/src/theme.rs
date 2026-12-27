use ui::Theme;

/// The look of the browser's own UI, from `theme.con`.
pub fn green_islands() -> Theme {
    Theme::read("theme.con", include_str!("theme.con")).expect("the theme's file reads")
}
