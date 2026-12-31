use iced::widget::{button, container, rule, scrollable, text, text_editor, text_input};
use iced::{border, color, font, Color, Font, Theme};

pub const HEADING: Font = Font {
    weight: font::Weight::Semibold,
    ..Font::with_name("PingFang SC")
};

fn tone(theme: &Theme, light: Color, dark: Color) -> Color {
    if theme.extended_palette().is_dark {
        dark
    } else {
        light
    }
}

pub fn ink(theme: &Theme) -> Color {
    tone(theme, color!(0x111318), color!(0xf4f4f4))
}

pub fn accent(theme: &Theme) -> Color {
    tone(theme, color!(0x3f4868), color!(0xd1d5e5))
}

pub fn secondary(theme: &Theme) -> Color {
    tone(theme, color!(0x566176), color!(0xbfc5d3))
}

fn line(theme: &Theme) -> Color {
    tone(theme, color!(0xe5e6eb), color!(0x383838))
}

fn tint(theme: &Theme) -> Color {
    tone(theme, color!(0xe5e7f0), color!(0x3d4150))
}

pub fn base(theme: &Theme) -> iced::theme::Style {
    iced::theme::Style {
        background_color: tone(theme, color!(0xf9fafb), color!(0x1a1a1a)),
        text_color: ink(theme),
    }
}

pub fn muted(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(secondary(theme)),
    }
}

pub fn divider(theme: &Theme) -> rule::Style {
    rule::Style {
        color: line(theme),
        ..rule::default(theme)
    }
}

pub fn rail(theme: &Theme) -> container::Style {
    container::Style::default().background(tone(theme, color!(0xf2f3f5), color!(0x262626)))
}

fn paper_color(theme: &Theme) -> Color {
    tone(theme, Color::WHITE, color!(0x262626))
}

pub fn paper(theme: &Theme) -> container::Style {
    container::Style::default().background(paper_color(theme))
}

pub fn capsule(theme: &Theme) -> container::Style {
    paper(theme).border(border::rounded(22))
}

pub fn short_label(value: &str, limit: usize) -> String {
    match value.char_indices().nth(limit) {
        Some((i, _)) => format!("{}…", &value[..i]),
        None => value.to_owned(),
    }
}

pub fn sheet(theme: &Theme) -> container::Style {
    paper(theme).border(border::rounded(14).width(1).color(line(theme)))
}

pub fn composer(theme: &Theme) -> container::Style {
    paper(theme).border(border::rounded(24).width(1).color(tone(
        theme,
        color!(0xdfe1e6),
        color!(0x414141),
    )))
}

pub fn strip(theme: &Theme) -> container::Style {
    container::Style::default()
        .background(tone(theme, color!(0xebeef7), color!(0x333743)))
        .border(border::rounded(28))
}

pub fn card(theme: &Theme, status: button::Status) -> button::Style {
    let mut s = outline(theme, status);
    s.border.radius = 15.into();
    if status == button::Status::Active {
        s.background = paper(theme).background;
    }
    s
}

pub fn round(theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        border: border::rounded(24),
        ..primary(theme, status)
    }
}

pub fn message(theme: &Theme, mine: bool, selected: bool) -> container::Style {
    let bg = if mine {
        tint(theme)
    } else {
        Color::TRANSPARENT
    };
    container::Style::default()
        .background(bg)
        .border(border::rounded(16).width(1.5).color(if selected {
            accent(theme)
        } else {
            Color::TRANSPARENT
        }))
}

pub fn avatar(theme: &Theme, owner: bool) -> container::Style {
    let (bg, fg) = if owner {
        (tint(theme), accent(theme))
    } else {
        (
            tone(theme, color!(0xdff4f1), color!(0x183e40)),
            tone(theme, color!(0x116b66), color!(0x83ded2)),
        )
    };
    container::Style::default()
        .background(bg)
        .color(fg)
        .border(border::rounded(20))
}

pub fn primary(theme: &Theme, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Active => color!(0x3f4868),
        button::Status::Hovered => color!(0x303854),
        button::Status::Pressed => color!(0x262c41),
        button::Status::Disabled => return inactive(theme),
    };
    button::Style {
        text_color: Color::WHITE,
        border: border::rounded(9),
        ..Default::default()
    }
    .with_background(bg)
}

fn inactive(theme: &Theme) -> button::Style {
    button::Style {
        text_color: secondary(theme),
        border: border::rounded(8),
        ..Default::default()
    }
    .with_background(tone(theme, color!(0xe5e7f0), color!(0x353535)))
}

pub fn quiet(theme: &Theme, status: button::Status) -> button::Style {
    let style = button::Style {
        text_color: ink(theme),
        border: border::rounded(8),
        ..Default::default()
    };
    match status {
        button::Status::Active => style,
        button::Status::Disabled => button::Style {
            text_color: secondary(theme).scale_alpha(0.6),
            ..style
        },
        button::Status::Hovered => style.with_background(ink(theme).scale_alpha(0.06)),
        button::Status::Pressed => style.with_background(ink(theme).scale_alpha(0.11)),
    }
}

pub fn tool(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = quiet(theme, status);
    if status == button::Status::Active {
        style.text_color = secondary(theme);
    }
    style
}

pub fn outline(theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        border: border::rounded(8).width(1).color(line(theme)),
        ..quiet(theme, status)
    }
}

pub fn selected(theme: &Theme, status: button::Status) -> button::Style {
    // An already-selected tab has no press action, but its label is still active.
    let bg = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        tone(theme, color!(0xdce0eb), color!(0x484d5d))
    } else {
        tint(theme)
    };
    button::Style {
        text_color: accent(theme),
        border: border::rounded(8),
        ..Default::default()
    }
    .with_background(bg)
}

pub fn stop(theme: &Theme, status: button::Status) -> button::Style {
    if status == button::Status::Disabled {
        return inactive(theme);
    }
    button::Style {
        border: border::rounded(8),
        ..button::danger(theme, status)
    }
}

pub fn input(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let mut style = text_input::default(theme, status);
    style.background = paper_color(theme).into();
    style.value = ink(theme);
    style.border.radius = 10.into();
    if !matches!(status, text_input::Status::Focused { .. }) {
        style.border.color = line(theme);
    }
    style.placeholder = secondary(theme);
    style
}

pub fn inline_input(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let mut style = input(theme, status);
    style.border = border::rounded(8);
    if matches!(status, text_input::Status::Focused { .. }) {
        style.placeholder = accent(theme);
    }
    style
}

pub fn editor(theme: &Theme, status: text_editor::Status) -> text_editor::Style {
    let mut style = text_editor::default(theme, status);
    style.background = paper_color(theme).into();
    style.value = ink(theme);
    style.placeholder = secondary(theme);
    style.border = border::rounded(9);
    if matches!(status, text_editor::Status::Focused { .. }) {
        style.placeholder = accent(theme);
    }
    style
}

pub fn hint<'a, M: 'a>(
    element: impl Into<iced::Element<'a, M>>,
    label: impl Into<String>,
    position: iced::widget::tooltip::Position,
) -> iced::Element<'a, M> {
    iced::widget::tooltip(element, text(label.into()).size(12), position)
        .padding(7)
        .gap(5)
        .style(sheet)
        .into()
}

pub fn vertical() -> scrollable::Direction {
    scrollable::Direction::Vertical(scrollable::Scrollbar::new().width(8).scroller_width(5))
}

pub fn scroll(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let mut style = scrollable::default(theme, status);
    style.vertical_rail.background = None;
    if matches!(status, scrollable::Status::Active { .. }) {
        style.vertical_rail.scroller.background = secondary(theme).scale_alpha(0.28).into();
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_and_selection_keep_contrast_in_both_appearances() {
        for theme in [Theme::Light, Theme::Dark] {
            let canvas = base(&theme).background_color;
            for (fg, bg) in [
                (ink(&theme), canvas),
                (secondary(&theme), canvas),
                (secondary(&theme), tint(&theme)),
                (accent(&theme), tint(&theme)),
            ] {
                assert!(
                    fg.relative_contrast(bg) >= 4.5,
                    "{theme:?}: {fg:?} on {bg:?}"
                );
            }
        }
    }
}
