//! Colours and spacing of the interface, dark and light.

use eframe::egui::{
    self, Color32, CornerRadius, Shadow, Stroke, Theme as Mode, style::WidgetVisuals, vec2,
};

pub struct Theme {
    pub panel: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub field: Color32,
    pub hover: Color32,
    pub accent: Color32,
    /// Background and text of what's switched on.
    pub on: Color32,
    pub on_text: Color32,
    /// Around the picture.
    pub desk: Color32,
}

const DARK: Theme = Theme {
    panel: Color32::from_rgb(0x24, 0x27, 0x2c),
    line: Color32::from_rgb(0x3a, 0x3f, 0x47),
    text: Color32::from_rgb(0xdf, 0xe2, 0xe7),
    dim: Color32::from_rgb(0x96, 0x9c, 0xa7),
    field: Color32::from_rgb(0x1b, 0x1d, 0x21),
    hover: Color32::from_rgb(0x30, 0x34, 0x3b),
    accent: Color32::from_rgb(0x3f, 0xa5, 0x8f),
    on: Color32::from_rgb(0x24, 0x48, 0x3f),
    on_text: Color32::from_rgb(0xa9, 0xea, 0xd9),
    desk: Color32::from_rgb(0x15, 0x17, 0x1a),
};

const LIGHT: Theme = Theme {
    panel: Color32::from_rgb(0xfb, 0xfb, 0xfc),
    line: Color32::from_rgb(0xd0, 0xd4, 0xd9),
    text: Color32::from_rgb(0x24, 0x28, 0x2e),
    dim: Color32::from_rgb(0x62, 0x6a, 0x75),
    field: Color32::from_rgb(0xee, 0xf0, 0xf2),
    hover: Color32::from_rgb(0xe3, 0xe6, 0xe9),
    accent: Color32::from_rgb(0x1f, 0x85, 0x70),
    on: Color32::from_rgb(0xd3, 0xec, 0xe5),
    on_text: Color32::from_rgb(0x0f, 0x5a, 0x4b),
    desk: Color32::from_rgb(0xd3, 0xd7, 0xdb),
};

/// The colours in use right now.
pub fn of(ui: &egui::Ui) -> &'static Theme {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

pub fn mode(dark: bool) -> Mode {
    if dark { Mode::Dark } else { Mode::Light }
}

pub fn install(ctx: &egui::Context) {
    for (mode, theme) in [(Mode::Dark, &DARK), (Mode::Light, &LIGHT)] {
        ctx.style_mut_of(mode, |style| apply(style, theme));
    }
}

fn apply(style: &mut egui::Style, t: &Theme) {
    // Nothing in Paintrust moves by itself: it costs time and battery.
    style.animation_time = 0.0;
    style.scroll_animation = egui::style::ScrollAnimation::none();
    style.spacing.interact_size = vec2(40.0, 26.0);
    style.spacing.button_padding = vec2(9.0, 4.0);
    style.spacing.slider_width = 110.0;
    style.spacing.slider_rail_height = 4.0;

    let widget = |fill, line, text| WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: Stroke::new(1.0_f32, line),
        corner_radius: CornerRadius::same(6),
        fg_stroke: Stroke::new(1.0_f32, text),
        expansion: 0.0,
    };
    let v = &mut style.visuals;
    v.widgets.noninteractive = widget(t.panel, t.line, t.text);
    v.widgets.inactive = widget(t.field, t.line, t.text);
    v.widgets.hovered = widget(t.hover, t.dim, t.text);
    v.widgets.active = widget(t.on, t.accent, t.on_text);
    v.widgets.open = widget(t.hover, t.line, t.text);
    v.selection.bg_fill = t.on;
    v.selection.stroke = Stroke::new(1.0_f32, t.on_text);
    v.weak_text_color = Some(t.dim);
    v.panel_fill = t.panel;
    v.window_fill = t.panel;
    v.window_stroke = Stroke::new(1.0_f32, t.line);
    v.extreme_bg_color = t.field;
    v.slider_trailing_fill = true;
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    v.text_cursor.blink = false;
}
