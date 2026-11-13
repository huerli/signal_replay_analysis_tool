//! Shared Qt-style palette and control metrics, matching signal_route_gui.py.
use eframe::egui::{self, Color32, CornerRadius, FontId, Stroke, TextStyle};

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Light);
    let mut style = egui::Style {
        visuals: egui::Visuals::light(),
        animation_time: 0.,
        ..Default::default()
    };
    style.spacing.item_spacing = egui::vec2(8., 8.);
    style.spacing.button_padding = egui::vec2(14., 8.);
    style.spacing.interact_size = egui::vec2(34., 34.);
    style.spacing.text_edit_width = 260.;
    style.spacing.scroll.bar_width = 6.;
    // Scroll handles use the fill palette, independently of dark text and icon strokes.
    style.spacing.scroll.foreground_color = false;
    style.spacing.scroll.floating = false;
    for text_style in [TextStyle::Body, TextStyle::Button] {
        style
            .text_styles
            .insert(text_style, FontId::proportional(13.));
    }
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(15.));
    let border = Color32::from_rgb(204, 216, 228);
    let ink = Color32::from_rgb(30, 41, 59);
    for widget in [
        &mut style.visuals.widgets.inactive,
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
        &mut style.visuals.widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(6);
        widget.bg_fill = Color32::from_rgb(205, 216, 226);
        widget.weak_bg_fill = Color32::WHITE;
        widget.bg_stroke = Stroke::new(1.0_f32, border);
        widget.fg_stroke = Stroke::new(1.0_f32, ink);
        widget.expansion = 0.;
    }
    for widget in [
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
    ] {
        widget.bg_stroke.color = Color32::from_rgb(19, 166, 166);
        widget.weak_bg_fill = Color32::from_rgb(240, 247, 247);
    }
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(155, 184, 194);
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(104, 160, 165);
    style.visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(224, 231, 237);
    style.visuals.widgets.noninteractive.bg_stroke =
        Stroke::new(1.0_f32, Color32::from_rgb(223, 231, 239));
    style.visuals.override_text_color = Some(ink);
    style.visuals.panel_fill = Color32::from_rgb(243, 246, 250);
    style.visuals.extreme_bg_color = Color32::from_rgb(251, 253, 255);
    style.visuals.selection.bg_fill = Color32::from_rgb(216, 238, 238);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(8, 127, 128));
    // Apply both variants so a restored OS theme cannot replace the control styling.
    ctx.set_style_of(egui::Theme::Light, style.clone());
    ctx.set_style_of(egui::Theme::Dark, style);
}
