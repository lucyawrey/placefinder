use bevy::color::Color as Shown;
use ui::{Color, Space, TextSize, Theme};

#[test]
fn places_keep_their_look_unless_given_a_theme() {
    let theme = Theme::default();
    let colors = [
        (Color::Background, (24, 24, 28)),
        (Color::Surface, (44, 44, 52)),
        (Color::Foreground, (230, 230, 236)),
        (Color::Muted, (150, 150, 160)),
        (Color::Accent, (90, 140, 240)),
    ];
    for (name, (r, g, b)) in colors {
        assert_eq!(theme.color(name), Shown::srgb_u8(r, g, b));
    }
    use Space::*;
    let spaces = [Xxs, Xs, S, M, L, Xl, Xxl].map(|s| theme.space(s));
    assert_eq!(spaces, [2.0, 4.0, 8.0, 12.0, 16.0, 24.0, 32.0]);
    let sizes = [TextSize::S, TextSize::M, TextSize::L, TextSize::Xl].map(|s| theme.text_size(s));
    assert_eq!(sizes, [13.0, 16.0, 22.0, 32.0]);
}

#[test]
fn exact_values_ignore_the_theme() {
    let theme = Theme::default();
    assert_eq!(theme.space(Space::Px(9.0)), 9.0);
    assert_eq!(theme.text_size(TextSize::Px(9.0)), 9.0);
    assert_eq!(
        theme.color(Color::Rgb(255, 0, 51)),
        Shown::srgb_u8(255, 0, 51)
    );
    assert_eq!(theme.color(Color::Clear), Shown::NONE);
}
