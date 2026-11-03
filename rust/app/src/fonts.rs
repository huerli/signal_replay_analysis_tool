use eframe::egui::{FontData, FontDefinitions, FontFamily};

pub fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    // Embed a complete CJK font so portable builds work without system fonts.
    fonts.font_data.insert(
        "noto-cjk".into(),
        FontData::from_static(include_bytes!(
            "../../../assets/fonts/NotoSansCJKsc-Regular.otf"
        ))
        .into(),
    );
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("noto-cjk".into());
    }
    fonts
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, FontId, RawInput};

    #[test]
    fn chinese_ui_glyphs_are_available_without_system_fonts() {
        let ctx = Context::default();
        ctx.set_fonts(definitions());
        ctx.begin_pass(RawInput::default());
        ctx.fonts(|fonts| {
            for font in [FontId::proportional(14.0), FontId::monospace(14.0)] {
                for ch in "铁路信号进路分析器站场平面图道岔轨道异常检测开始时间，。：「」".chars()
                {
                    assert!(fonts.has_glyph(&font, ch), "missing glyph: {ch}");
                }
            }
        });
        let _ = ctx.end_pass();
    }
}
