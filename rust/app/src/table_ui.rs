//! Fixed-header desktop result tables with whole-row selection.
use super::*;
use egui_extras::{Column, TableBuilder};
const LINE: Color32 = Color32::from_rgb(220, 230, 238);
const MUTED: Color32 = Color32::from_rgb(105, 128, 151);
impl App {
    pub(super) fn table(&mut self, ui: &mut egui::Ui) {
        let tab = self.tab;
        let mut open_csv = false;
        let mut copy = false;
        let table = &mut self.tables[tab];
        ui.horizontal_wrapped(|ui| {
            let width = (ui.available_width() * 0.42).clamp(180., 360.);
            if ui
                .add_sized(
                    [width, 36.],
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text(
                            RichText::new("搜索当前表格…").color(Color32::from_rgb(146, 158, 174)),
                        )
                        .margin(egui::vec2(12., 9.)),
                )
                .changed()
            {
                self.page = 0;
            }
            if tab == 10 && ui.checkbox(&mut self.exact_search, "完全匹配").changed() {
                self.page = 0;
            }
            if table.headers.is_empty() && tab == 0 {
                ui.add_enabled_ui(false, |ui| {
                    egui::ComboBox::from_id_salt("empty_verdict_filter")
                        .width(124.)
                        .selected_text("全部判定")
                        .show_ui(ui, |ui| {
                            ui.label("全部判定");
                        });
                });
            }
            for filter in table.filters.iter_mut().take(2) {
                egui::ComboBox::from_id_salt(("table_filter", tab, filter.column))
                    .width(124.)
                    .selected_text(if filter.selected.is_empty() {
                        format!("全部{}", field_titles::title(&table.headers[filter.column]))
                    } else {
                        filter.selected.clone()
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut filter.selected, String::new(), "全部");
                        for option in &filter.options {
                            ui.selectable_value(&mut filter.selected, option.clone(), option);
                        }
                    });
            }
            let has_filters = !self.query.is_empty()
                || (tab == 10 && self.exact_search)
                || table
                    .filters
                    .iter()
                    .any(|filter| !filter.selected.is_empty());
            if ui
                .add_enabled(has_filters, egui::Button::new("清空筛选"))
                .clicked()
            {
                self.query.clear();
                self.exact_search = false;
                for filter in &mut table.filters {
                    filter.selected.clear();
                }
                self.page = 0;
            }
            ui.label(
                RichText::new(format!(
                    "{} / {} 条",
                    table.filtered.len(),
                    table.rows.len()
                ))
                .size(12.)
                .color(MUTED),
            );
            copy = ui
                .add_enabled(table.selected.is_some(), egui::Button::new("复制整条记录"))
                .clicked();
            open_csv = ui
                .add_enabled(!self.busy, egui::Button::new("打开 CSV"))
                .clicked();
        });
        if table.filters.len() > 2 {
            ui.horizontal_wrapped(|ui| {
                for filter in table.filters.iter_mut().skip(2) {
                    egui::ComboBox::from_id_salt(("extra_filter", tab, filter.column))
                        .width(150.)
                        .selected_text(if filter.selected.is_empty() {
                            format!("全部{}", field_titles::title(&table.headers[filter.column]))
                        } else {
                            filter.selected.clone()
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut filter.selected, String::new(), "全部");
                            for option in &filter.options {
                                ui.selectable_value(&mut filter.selected, option.clone(), option);
                            }
                        });
                }
            });
        }
        if open_csv {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("CSV", &["csv"])
                .pick_file()
            {
                let tx = self.tx.clone();
                self.busy = true;
                std::thread::spawn(move || {
                    let _ = tx.send(Event::Csv(tab, load_csv(&path, tab == 10)));
                });
            }
        }
        let key = SearchKey {
            query: self.query.trim().to_lowercase(),
            exact: tab == 10 && self.exact_search,
            filters: table
                .filters
                .iter()
                .filter(|f| !f.selected.is_empty())
                .map(|f| (f.column, f.selected.clone()))
                .collect(),
        };
        if !table.rows.is_empty() && table.search_key.as_ref() != Some(&key) {
            self.page = 0;
            table.search_key = Some(key.clone());
            table.searching = true;
            let token = table.search_token.fetch_add(1, Ordering::Relaxed) + 1;
            let cancel = table.search_token.clone();
            let cells = table.search_cells.clone();
            let rows = table.rows.clone();
            let tx = self.tx.clone();
            let id = table.id;
            std::thread::spawn(move || {
                let Some(matches) = search_rows(&rows, &cells, &key, &cancel, token) else {
                    return;
                };
                let _ = tx.send(Event::Search(tab, id, key, matches));
            });
        }
        let pages = table.filtered.len().div_ceil(200).max(1);
        self.page = self.page.min(pages - 1);
        if pages > 1 || table.searching {
            ui.horizontal(|ui| {
                if table.searching {
                    ui.spinner();
                    ui.label(RichText::new("后台搜索中…").color(MUTED));
                }
                if pages > 1 {
                    ui.label(format!("第 {} / {} 页", self.page + 1, pages));
                    if ui
                        .add_enabled(self.page > 0, egui::Button::new("上一页"))
                        .clicked()
                    {
                        self.page -= 1;
                    }
                    if ui
                        .add_enabled(self.page + 1 < pages, egui::Button::new("下一页"))
                        .clicked()
                    {
                        self.page += 1;
                    }
                }
            });
        }
        let visible_columns: Vec<usize> = if tab == 10 && table.headers.len() > 6 {
            let count = table.headers.len() - 6;
            let pages = count.div_ceil(32);
            self.matrix_column_page = self.matrix_column_page.min(pages - 1);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "仅搜索前六列配置字段 · 时间列 {}–{} / {}",
                        self.matrix_column_page * 32 + 1,
                        ((self.matrix_column_page + 1) * 32).min(count),
                        count
                    ))
                    .size(12.)
                    .color(MUTED),
                );
                if ui
                    .add_enabled(self.matrix_column_page > 0, egui::Button::new("前32列"))
                    .clicked()
                {
                    self.matrix_column_page -= 1;
                }
                if ui
                    .add_enabled(
                        self.matrix_column_page + 1 < pages,
                        egui::Button::new("后32列"),
                    )
                    .clicked()
                {
                    self.matrix_column_page += 1;
                }
            });
            (0..6)
                .chain(
                    6 + self.matrix_column_page * 32
                        ..(6 + (self.matrix_column_page + 1) * 32).min(table.headers.len()),
                )
                .collect()
        } else {
            (0..table.headers.len()).collect()
        };
        let detail_height = if table.rows.is_empty() { 0. } else { 100. };
        let body_height = (ui.available_height() - detail_height - 14.).max(100.);
        let border = egui::Frame::NONE
            .fill(Color32::WHITE)
            .stroke(egui::Stroke::new(1.0_f32, LINE));
        border.show(ui, |ui| {
            let viewport = ui.available_width();
            if table.filtered.is_empty() && !table.searching {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(viewport, body_height), egui::Sense::hover());
                let (title, hint) = if table.headers.is_empty() {
                    (
                        "开始一次新的分析",
                        "配置左侧信号来源与站场，点击“开始分析”；也可打开已有 CSV。",
                    )
                } else if table.rows.is_empty() {
                    (
                        "当前结果没有记录",
                        "本次分析未生成此类记录，可切换其他结果页签查看。",
                    )
                } else {
                    (
                        "没有符合条件的记录",
                        "尝试其他搜索词，或清空筛选恢复全部记录。",
                    )
                };
                let center = rect.center();
                let icon = center - egui::vec2(0., 64.);
                ui.painter()
                    .circle_filled(icon, 27., Color32::from_rgb(234, 246, 247));
                for offset in [-8., 0., 8.] {
                    ui.painter().line_segment(
                        [
                            icon + egui::vec2(-10., offset),
                            icon + egui::vec2(10., offset),
                        ],
                        egui::Stroke::new(2.0_f32, Color32::from_rgb(44, 143, 148)),
                    );
                }
                ui.painter().text(
                    center - egui::vec2(0., 10.),
                    egui::Align2::CENTER_CENTER,
                    title,
                    egui::FontId::proportional(18.),
                    Color32::from_rgb(39, 57, 76),
                );
                let galley = ui.painter().layout(
                    hint.into(),
                    egui::FontId::proportional(13.),
                    MUTED,
                    (viewport - 48.).max(100.),
                );
                let pos = egui::pos2(center.x - galley.size().x / 2., center.y + 18.);
                ui.painter().galley(pos, galley, MUTED);
                return;
            }
            if visible_columns.is_empty() {
                ui.allocate_space(egui::vec2(viewport, body_height));
                return;
            }
            let base: Vec<f32> = visible_columns
                .iter()
                .map(|&i| column_width(&table.headers[i]))
                .collect();
            let sum: f32 = base.iter().sum();
            let ratio = ((viewport - 16.) / sum).max(1.);
            let total: f32 = base.iter().map(|w| w * ratio).sum();
            egui::ScrollArea::horizontal()
                .id_salt(("table_horizontal", tab))
                .max_height(body_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(total.max(viewport - 2.));
                    ui.spacing_mut().item_spacing = egui::vec2(0., 0.);
                    ui.spacing_mut().interact_size.y = 28.;
                    ui.visuals_mut().faint_bg_color = Color32::from_rgb(247, 250, 253);
                    ui.visuals_mut().selection.bg_fill = Color32::from_rgb(218, 237, 246);
                    let mut builder = TableBuilder::new(ui)
                        .id_salt(("result_grid", tab, table.id))
                        .striped(true)
                        .resizable(true)
                        .sense(egui::Sense::click())
                        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                        .auto_shrink([false, false])
                        .min_scrolled_height((body_height - 38.).max(40.))
                        .max_scroll_height((body_height - 38.).max(40.));
                    for width in base {
                        builder =
                            builder.column(Column::initial(width * ratio).at_least(64.).clip(true));
                    }
                    builder
                        .header(38., |mut header| {
                            for &column in &visible_columns {
                                header.col(|ui| {
                                    let rect = ui.max_rect();
                                    ui.painter().rect_filled(
                                        rect,
                                        0.,
                                        Color32::from_rgb(234, 242, 247),
                                    );
                                    ui.painter().line_segment(
                                        [rect.right_top(), rect.right_bottom()],
                                        egui::Stroke::new(1.0_f32, LINE),
                                    );
                                    ui.add_space(10.);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(field_titles::title(
                                                &table.headers[column],
                                            ))
                                            .strong()
                                            .color(Color32::from_rgb(51, 80, 108)),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(field_titles::title(&table.headers[column]));
                                });
                            }
                        })
                        .body(|body| {
                            let start = self.page * 200;
                            let count = table.filtered.len().saturating_sub(start).min(200);
                            body.rows(28., count, |mut row| {
                                let index = table.filtered[start + row.index()];
                                row.set_selected(table.selected == Some(index));
                                for &column in &visible_columns {
                                    row.col(|ui| {
                                        let rect = ui.max_rect();
                                        ui.painter().line_segment(
                                            [rect.right_top(), rect.right_bottom()],
                                            egui::Stroke::new(1.0_f32, LINE),
                                        );
                                        ui.painter().line_segment(
                                            [rect.left_bottom(), rect.right_bottom()],
                                            egui::Stroke::new(0.5_f32, LINE),
                                        );
                                        let raw = table.rows[index]
                                            .get(column)
                                            .map(String::as_str)
                                            .unwrap_or("");
                                        let text = display_value(tab, &table.headers[column], raw);
                                        ui.add_space(10.);
                                        ui.add(egui::Label::new(text).truncate()).on_hover_text(
                                            if raw.is_empty() {
                                                "初始 / 未提供"
                                            } else {
                                                raw
                                            },
                                        );
                                    });
                                }
                                if row.response().clicked() {
                                    table.selected = Some(index);
                                }
                            });
                        });
                });
        });
        if table.rows.is_empty() {
            return;
        }
        if copy {
            if let Some(index) = table.selected.filter(|&i| i < table.rows.len()) {
                copy_record(ui, table, index);
            }
        }
        let mut route = None;
        let mut locate = None;
        egui::Frame::NONE
            .fill(Color32::from_rgb(247, 249, 251))
            .stroke(egui::Stroke::new(1.0_f32, LINE))
            .corner_radius(6)
            .inner_margin(12.)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.set_min_height(detail_height - 24.);
                if let Some(index) = table.selected.filter(|&i| i < table.rows.len()) {
                    ui.horizontal(|ui| {
                        ui.strong("记录详情");
                        if tab == 0 && ui.button("在站场图中回放进路").clicked() {
                            route = Some(index);
                        }
                        if ui.button("在地图中定位").clicked() {
                            locate = Some(index);
                        }
                    });
                    egui::ScrollArea::both()
                        .id_salt(("record_details", tab))
                        .max_height(48.)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                for (field, value) in table.headers.iter().zip(&table.rows[index]) {
                                    ui.label(
                                        RichText::new(format!("{}：", field_titles::title(field)))
                                            .color(MUTED),
                                    );
                                    ui.add(
                                        egui::Label::new(if value.is_empty() {
                                            "—"
                                        } else {
                                            value
                                        })
                                        .selectable(true),
                                    );
                                    ui.add_space(12.);
                                }
                            });
                        });
                } else {
                    ui.label(
                        RichText::new("选择一行查看完整内容")
                            .color(Color32::from_rgb(146, 158, 174)),
                    );
                }
            });
        if let Some(index) = route {
            let cell = |key: &str| record_cell(table, index, key);
            let codes = if cell("complete_track_circuit_codes").is_empty() {
                cell("track_circuit_codes")
            } else {
                cell("complete_track_circuit_codes")
            };
            self.map.set_route(
                codes
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
                cell("signal_source") == "yd",
            );
            self.frame = self
                .frames
                .iter()
                .rposition(|f| f["time"].as_str().is_some_and(|t| t <= cell("open_time")))
                .unwrap_or(0);
            self.route_reference_frame = Some(self.frame);
            self.map.fit_route();
            self.tab = 1;
            self.playing = false;
        }
        if let Some(index) = locate {
            if let Some(identity) = [
                "element_code",
                "object_code",
                "signal_code",
                "element_name",
                "object_name",
                "name",
                "open_signal",
                "start_signal",
            ]
            .iter()
            .map(|key| record_cell(table, index, key))
            .find(|value| !value.is_empty())
            {
                if self.map.highlight(identity) {
                    self.tab = 1;
                }
            }
        }
    }
}
fn copy_record(ui: &egui::Ui, table: &Table, index: usize) {
    let value: serde_json::Map<String, Value> = table
        .headers
        .iter()
        .cloned()
        .zip(table.rows[index].iter().cloned().map(Value::String))
        .collect();
    ui.ctx()
        .copy_text(serde_json::to_string_pretty(&value).unwrap_or_default());
}
fn record_cell<'a>(table: &'a Table, index: usize, key: &str) -> &'a str {
    table
        .headers
        .iter()
        .position(|h| h == key)
        .and_then(|column| table.rows[index].get(column))
        .map(String::as_str)
        .unwrap_or("")
}
fn column_width(field: &str) -> f32 {
    if field.contains("time") {
        200.
    } else if field == "object_name" || field == "element_name" {
        120.
    } else if field.contains("value") || field == "index" || field == "route_sequence" {
        110.
    } else if field.contains("detail")
        || field.contains("message")
        || field.contains("note")
        || field.contains("sequence")
        || field.contains("circuits")
    {
        260.
    } else {
        150.
    }
}
fn display_value(tab: usize, field: &str, value: &str) -> String {
    if value.is_empty() {
        return if field == "old_value" {
            "初始"
        } else {
            "—"
        }
        .into();
    }
    if matches!(field, "old_value" | "new_value") {
        let name = match (tab, value) {
            (4, "2") => Some("定位"),
            (4, "3") => Some("反位"),
            (4, "4") => Some("转换中 / 四开"),
            (5, "0") => Some("空闲"),
            (5, "1") => Some("占用"),
            (5, "2") => Some("锁闭"),
            _ => None,
        };
        if let Some(name) = name {
            return format!("{name} ({value})");
        }
    }
    value.into()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_header_table_reserves_details_inside_the_viewport() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc);
        app.tab = 4;
        let rows: Vec<Vec<String>> = (0..72)
            .map(|i| {
                vec![
                    "2026-10-29 01:05:33.000".into(),
                    i.to_string(),
                    "2".into(),
                    "3".into(),
                ]
            })
            .collect();
        let cells = rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.to_lowercase()).collect())
            .collect();
        app.tables[4] = Table {
            headers: vec![
                "time".into(),
                "object_name".into(),
                "old_value".into(),
                "new_value".into(),
            ],
            filtered: (0..rows.len()).collect(),
            rows: Arc::new(rows),
            search_cells: Arc::new(cells),
            selected: Some(0),
            ..Default::default()
        };
        let mut bounds = egui::Rect::NOTHING;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000., 600.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.table(ui);
                    bounds = ui.min_rect();
                });
            },
        );
        assert!(
            bounds.bottom() <= 600.,
            "details must remain inside viewport: {bounds:?}"
        );
        assert_eq!(
            app.tables[4].rows[0][3], "3",
            "display labels must not mutate raw values"
        );
    }
    #[test]
    fn raw_encodings_are_interpreted_only_for_matching_device_kinds() {
        assert_eq!(display_value(4, "new_value", "2"), "定位 (2)");
        assert_eq!(display_value(5, "new_value", "2"), "锁闭 (2)");
        assert_eq!(display_value(3, "new_value", "2"), "2");
        assert_eq!(display_value(4, "old_value", ""), "初始");
        assert_eq!(display_value(4, "object_name", "2"), "2");
    }
}
