//! Update dialog, independent from analysis status and run logs.
use super::*;

impl App {
    pub(super) fn update_window(&mut self, ctx: &egui::Context) {
        if !self.show_update {
            return;
        }
        let width = (ctx.screen_rect().width() - 48.).clamp(300., 720.);
        let max_height = (ctx.screen_rect().height() - 64.).max(260.);
        let notes_height = (max_height - 280.).clamp(90., 360.);
        egui::Window::new("软件更新")
            .title_bar(false).collapsible(false).resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .fixed_size(egui::vec2(width, max_height.min(720.)))
            .frame(egui::Frame::window(&ctx.style())
                .fill(Color32::from_rgb(246, 248, 253))
                .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(196, 211, 231)))
                .corner_radius(12).inner_margin(16.))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("软件更新").size(18.).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_sized([28., 28.], egui::Button::new("×")).on_hover_text("关闭").clicked() {
                            self.show_update = false;
                        }
                    });
                });
                ui.separator();
                egui::ScrollArea::vertical().id_salt("update_dialog_body")
                    .max_height((max_height - 54.).max(120.))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("当前版本");
                            ui.strong(format!("v{}", env!("CARGO_PKG_VERSION")));
                            ui.label("→　最新版本");
                            ui.strong(self.update.as_ref().map(|info| format!("v{}", info.version)).unwrap_or_else(|| "—".into()));
                        });
                        ui.add_space(6.);
                        if self.update_busy {
                            ui.horizontal(|ui| { ui.spinner(); ui.label(&self.update_message); });
                        } else if self.update_error {
                            ui.colored_label(Color32::from_rgb(181, 55, 55), &self.update_message);
                        } else {
                            ui.strong(&self.update_message);
                        }
                        let published = self.update.as_ref().and_then(|info| info.published_at.as_deref());
                        ui.label(RichText::new(format!("发布时间：{}", published_time(published))).small().color(Color32::from_rgb(90, 114, 146)));
                        ui.add_space(8.);
                        ui.strong("更新说明");
                        egui::Frame::group(ui.style()).fill(Color32::WHITE)
                            .corner_radius(8).inner_margin(12.)
                            .show(ui, |ui| {
                                ui.set_width((width - 58.).max(200.));
                                egui::ScrollArea::vertical().id_salt("release_notes")
                                    .max_height(notes_height).min_scrolled_height(notes_height)
                                    .show(ui, |ui| {
                                        match self.update.as_ref().map(|info| info.notes.as_str()) {
                                            Some(notes) if !notes.trim().is_empty() => release_notes(ui, notes),
                                            _ => { ui.weak("暂无更新说明。检查更新后显示最新正式版本的发布内容。"); }
                                        }
                                    });
                            });
                        ui.checkbox(&mut self.settings.auto_check_updates, "启动时及每 6 小时自动检查");
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(!self.update_busy, egui::Button::new("检查更新")).clicked() {
                                self.check_update();
                            }
                            let link = self.update.as_ref().map(|info| info.html_url.clone())
                                .unwrap_or_else(|| format!("https://github.com/{}/releases", self.settings.repo.trim()));
                            if link.starts_with("https://github.com/") {
                                ui.hyperlink_to("查看发布说明", link);
                            }
                            if let Some(release) = self.update.as_ref().and_then(|info| info.download.as_ref()).cloned() {
                                if self.downloaded.is_none() && ui.add_enabled(!self.update_busy, egui::Button::new("下载并校验更新")).clicked() {
                                    let tx = self.tx.clone();
                                    self.update_busy = true;
                                    self.update_error = false;
                                    self.update_message = "正在下载并校验更新包…".into();
                                    std::thread::spawn(move || {
                                        let _ = tx.send(Event::Download(signal_updater::download(&release)));
                                    });
                                }
                            }
                            if let Some(path) = &self.downloaded {
                                if ui.add_enabled(!self.busy && !self.update_busy, egui::Button::new("安装并重启")).clicked() {
                                    match signal_updater::install_and_restart(path) {
                                        Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                                        Err(error) => { self.update_message = error; self.update_error = true; }
                                    }
                                }
                            }
                        });
                        ui.label(RichText::new(format!("上次检查：{}", self.update_checked_at.as_deref().unwrap_or("尚未检查"))).small().color(Color32::from_rgb(90, 114, 146)));
                        ui.collapsing("更新来源设置", |ui| {
                            ui.label("GitHub 仓库（owner/repository）");
                            if ui.add_enabled(!self.update_busy, egui::TextEdit::singleline(&mut self.settings.repo).desired_width(f32::INFINITY)).changed() {
                                self.update = None;
                                self.downloaded = None;
                                self.update_error = false;
                                self.update_message = "更新来源已更改，请重新检查更新。".into();
                            }
                        });
                    });
            });
    }
}

fn published_time(value: Option<&str>) -> String {
    value
        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        .map(|time| {
            time.with_timezone(&chrono::FixedOffset::east_opt(28800).unwrap())
                .format("%Y/%m/%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}

// Small, non-executing renderer for release prose. Keep code fences literal;
// render headings/lists and inline code without displaying Markdown markers.
fn release_notes(ui: &mut egui::Ui, notes: &str) {
    let mut code = None::<String>;
    for line in notes.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if let Some(text) = code.take() {
                ui.add(
                    egui::Label::new(RichText::new(text).monospace())
                        .wrap()
                        .selectable(true),
                );
                ui.add_space(6.);
            } else {
                code = Some(String::new());
            }
            continue;
        }
        if let Some(code) = &mut code {
            code.push_str(line);
            code.push('\n');
            continue;
        }
        if trimmed.is_empty() {
            ui.add_space(6.);
            continue;
        }
        let level = trimmed.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&level) && trimmed.as_bytes().get(level) == Some(&b' ') {
            ui.add_space(4.);
            ui.label(
                RichText::new(trimmed[level..].trim().replace("**", ""))
                    .size(if level == 1 {
                        21.
                    } else if level == 2 {
                        17.
                    } else {
                        14.
                    })
                    .strong(),
            );
        } else if trimmed == "---" || trimmed == "***" {
            ui.separator();
        } else {
            let text = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .map(|text| format!("•  {text}"))
                .unwrap_or_else(|| trimmed.to_owned());
            let mut job = egui::text::LayoutJob::default();
            for (i, part) in text.split('`').enumerate() {
                job.append(
                    &part.replace("**", ""),
                    0.,
                    egui::TextFormat {
                        font_id: if i % 2 == 1 {
                            egui::FontId::monospace(12.)
                        } else {
                            egui::FontId::proportional(13.)
                        },
                        color: Color32::from_rgb(35, 53, 77),
                        background: if i % 2 == 1 {
                            Color32::from_rgb(239, 243, 248)
                        } else {
                            Color32::TRANSPARENT
                        },
                        ..Default::default()
                    },
                );
            }
            ui.add(egui::Label::new(job).wrap().selectable(true));
        }
    }
    if let Some(text) = code {
        ui.add(
            egui::Label::new(RichText::new(text).monospace())
                .wrap()
                .selectable(true),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publication_time_is_shown_in_china_time() {
        assert_eq!(
            published_time(Some("2026-11-02T03:26:25Z")),
            "2026/11/02 11:26:25"
        );
        assert_eq!(published_time(None), "—");
    }
    #[test]
    fn dialog_fits_small_viewports_with_long_notes_and_errors() {
        for (width, height) in [(800., 520.), (1024., 768.), (1440., 900.)] {
            let ctx = egui::Context::default();
            let cc = eframe::CreationContext::_new_kittest(ctx.clone());
            let mut app = App::new(&cc);
            app.show_update = true;
            app.update_error = true;
            app.update_message = "暂未找到可访问的正式版本，请检查仓库地址和权限。".into();
            app.update = Some(signal_updater::UpdateInfo {
                version: "0.2.1".into(),
                notes: "# 更新说明\n\n## 功能改进\n- 支持 `代码` 和中文说明。\n".repeat(100),
                published_at: None,
                html_url: "https://github.com/owner/repo/releases".into(),
                newer: false,
                download: None,
                download_issue: None,
            });
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| app.update_window(ctx),
                );
            }
            let rect = ctx
                .memory(|memory| memory.area_rect(egui::Id::new("软件更新")))
                .unwrap();
            assert!(screen.contains_rect(rect), "{width}x{height}: {rect:?}");
        }
    }
}
