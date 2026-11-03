//! Qt-compatible configuration card: compact rows and fixed action footer.
use super::*;
const INK: Color32 = Color32::from_rgb(12, 43, 70);
const BORDER: Color32 = Color32::from_rgb(218, 229, 241);
const CARD: Color32 = Color32::WHITE;

impl App {
    pub(super) fn side(&mut self, ctx: &egui::Context) {
        let maximum = (ctx.screen_rect().width() - 400.).clamp(240., 680.);
        let width = if self.settings.sidebar_width.is_finite() {
            self.settings.sidebar_width.clamp(8., maximum)
        } else {
            454_f32.min(maximum)
        };
        self.settings.sidebar_width = width;
        egui::SidePanel::left("config_splitter")
            .exact_width(width)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(243, 246, 250)))
            .show(ctx, |ui| {
                let panel = ui.max_rect();
                // A separate child keeps form minimum widths from moving the divider.
                if width > 32. {
                    let content = egui::Rect::from_min_max(
                        panel.min + egui::vec2(16., 16.),
                        panel.max - egui::vec2(8., 16.),
                    );
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(content));
                    child.set_clip_rect(content.intersect(ui.clip_rect()));
                    egui::ScrollArea::horizontal()
                        .id_salt("configuration_horizontal")
                        .auto_shrink([false, false])
                        .show(&mut child, |ui| {
                            ui.set_min_width(360.);
                            self.configuration_card(ui);
                        });
                }
                let handle = egui::Rect::from_min_max(
                    egui::pos2(panel.right() - 8., panel.top()),
                    panel.max,
                );
                let response = ui
                    .interact(handle, ui.id().with("divider"), egui::Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                    .on_hover_text("左右拖动调整配置栏；拖到最左侧收起，再向右拖动展开");
                if response.dragged() {
                    if let Some(pointer) = response.interact_pointer_pos() {
                        self.settings.sidebar_width =
                            (pointer.x - panel.left() + 4.).clamp(8., maximum);
                    }
                }
                if response.drag_stopped() && self.settings.sidebar_width < 80. {
                    self.settings.sidebar_width = 8.;
                }
                let color = if response.hovered() || response.dragged() {
                    Color32::from_rgb(104, 160, 165)
                } else {
                    Color32::from_rgb(205, 216, 226)
                };
                ui.painter().rect_filled(
                    egui::Rect::from_center_size(handle.center(), egui::vec2(3., 36.)),
                    2.,
                    color,
                );
                ui.allocate_rect(panel, egui::Sense::hover());
            });
    }
    fn configuration_card(&mut self, ui: &mut egui::Ui) {
        egui::Frame::NONE
            .fill(CARD)
            .corner_radius(10)
            .stroke(egui::Stroke::new(1.0_f32, BORDER))
            .show(ui, |ui| {
                // The card's stroke sits outside its content area.
                let content_size = (ui.available_size() - egui::vec2(2., 2.)).max(egui::Vec2::ZERO);
                ui.set_min_size(content_size);
                ui.spacing_mut().item_spacing.y = 8.;
                let total = ui.available_height();
                ui.spacing_mut().scroll.floating = false;
                ui.spacing_mut().scroll.bar_width = 6.;
                ui.spacing_mut().scroll.bar_inner_margin = 0.;
                ui.spacing_mut().scroll.bar_outer_margin = 0.;
                egui::ScrollArea::vertical()
                    .id_salt("configuration_scroll")
                    .scroll_bar_visibility(
                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                    )
                    .max_height((total - 113.).max(100.))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Frame::NONE
                            .inner_margin(egui::Margin {
                                left: 18,
                                right: 18,
                                top: 18,
                                bottom: 8,
                            })
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("分析配置").size(16.).strong().color(INK),
                                    );
                                });
                                ui.add_space(2.);
                                ui.add_enabled_ui(!self.busy, |ui| {
                                    self.source_options(ui);
                                    let code_map_source = self.settings.source == 1
                                        || (self.settings.source == 2 && self.settings.format == 1);
                                    self.path_options(ui, code_map_source);
                                    if self.settings.source == 0 {
                                        self.api_options(ui);
                                    }
                                    if code_map_source {
                                        self.pg_options(ui);
                                    }
                                    self.advanced_options(ui);
                                });
                            });
                    });
                // Keep the action controls anchored to the card bottom.
                let remaining = ui.available_height();
                if remaining > 105. {
                    ui.add_space(remaining - 105.);
                }
                ui.separator();
                egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: 18,
                        right: 18,
                        top: 8,
                        bottom: 10,
                    })
                    .show(ui, |ui| {
                        let button = egui::Button::new(
                            RichText::new("▶ 开始分析").strong().color(Color32::WHITE),
                        )
                        .fill(Color32::from_rgb(6, 132, 135))
                        .corner_radius(5);
                        if ui
                            .add_enabled_ui(!self.busy, |ui| {
                                ui.add_sized([ui.available_width(), 44.], button)
                            })
                            .inner
                            .clicked()
                        {
                            self.analyze();
                        }
                        if self.busy {
                            ui.add(egui::ProgressBar::new(0.4).animate(true).desired_height(4.));
                        }
                        ui.add_space(4.);
                        ui.label(
                            RichText::new(if self.status == "等待配置" {
                                "准备就绪"
                            } else {
                                &self.status
                            })
                            .size(12.)
                            .color(Color32::from_rgb(106, 127, 150)),
                        );
                    });
            });
    }
    fn source_options(&mut self, ui: &mut egui::Ui) {
        fieldset(ui, "信号来源（单选）", |ui| {
            ui.spacing_mut().item_spacing.y = 4.;
            ui.spacing_mut().interact_size.y = 24.;
            ui.spacing_mut().icon_width = 13.;
            ui.spacing_mut().icon_spacing = 5.;
            ui.visuals_mut().widgets.inactive.bg_fill = Color32::WHITE;
            for (index, label) in [
                "信号回放接口 · 设备 / 进路回放",
                "信号服务日志 · 设备 / 进路回放",
                "日志回放 · TDCS / 互通报文 / Record",
            ]
            .iter()
            .enumerate()
            {
                let response = ui
                    .allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 28.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(egui::RadioButton::new(
                                self.settings.source == index,
                                *label,
                            ))
                        },
                    )
                    .inner;
                if response.clicked() {
                    self.settings.source = index;
                }
            }
            if self.settings.source == 2 {
                ui.add_space(4.);
                const FORMATS: [&str; 4] = [
                    "自动识别日志格式",
                    "TDCS 状态日志",
                    "互通完整报文",
                    "Record 全量日志",
                ];
                egui::ComboBox::from_id_salt("format")
                    .width(ui.available_width() - 8.)
                    .selected_text(FORMATS[self.settings.format])
                    .show_ui(ui, |ui| {
                        for (index, label) in FORMATS.iter().enumerate() {
                            ui.selectable_value(&mut self.settings.format, index, *label);
                        }
                    });
            }
            ui.add_space(4.);
            let text=match self.settings.source {
                0=>"支持信号、道岔、区段回放和进路分析。\n选择局点与时间范围，无需本地日志或码位配置。",
                1=>"支持信号、道岔、区段回放和进路分析。\n读取 replayYDSignal 日志，需要码位表或离线缓存。",
                _=>"选择日志后自动识别格式。TDCS 支持进路分析；\n互通报文、Record 支持设备回放和码位矩阵。",
            };
            egui::Frame::NONE
                .fill(Color32::from_rgb(235, 247, 248))
                .corner_radius(5)
                .inner_margin(10.)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(text)
                            .size(13.)
                            .color(Color32::from_rgb(32, 79, 111)),
                    );
                });
            ui.add_space(0.);
        });
    }
    fn api_options(&mut self, ui: &mut egui::Ui) {
        fieldset(ui, "信号回放接口", |ui| {
            ui.spacing_mut().button_padding.y = 9.;
            row(ui, "局点", 66., |ui| {
                egui::ComboBox::from_id_salt("endpoint")
                    .width(ui.available_width() - 8.)
                    .selected_text(
                        self.endpoints
                            .get(self.settings.endpoint)
                            .map(|e| e.name.as_str())
                            .unwrap_or("请配置局点"),
                    )
                    .show_ui(ui, |ui| {
                        for (index, endpoint) in self.endpoints.iter().enumerate() {
                            ui.selectable_value(&mut self.settings.endpoint, index, &endpoint.name);
                        }
                    });
            });
            row(ui, "开始时间", 66., |ui| {
                let response = ui
                    .add_sized(
                        [ui.available_width(), 36.],
                        egui::TextEdit::singleline(&mut self.settings.start_time)
                            .id(egui::Id::new("api_time_edit"))
                            .margin(egui::vec2(10., 9.))
                            .hint_text("YYYY-MM-DD HH:MM:SS"),
                    )
                    .on_hover_text("直接输入日期和时间，格式：YYYY-MM-DD HH:MM:SS（UTC+08:00）");
                if response.lost_focus() && self.settings.start_time.trim().is_empty() {
                    self.settings.start_time = current_api_time();
                }
            });
            row(ui, "时间范围", 66., |ui| {
                let id = ui.make_persistent_id("api_minutes_text");
                let mut text = ui
                    .data_mut(|data| data.get_temp::<String>(id))
                    .unwrap_or_else(|| self.settings.api_minutes.to_string());
                let response = edit(ui, &mut text, "时间范围（分钟）")
                    .on_hover_text("时间范围（分钟）：在所选时间前后各取此分钟数");
                if response.changed() {
                    if let Ok(value) = text.parse::<i64>() {
                        self.settings.api_minutes = value.clamp(1, 10080);
                    }
                    ui.data_mut(|data| data.insert_temp(id, text));
                }
                if response.lost_focus() {
                    ui.data_mut(|data| data.remove::<String>(id));
                }
            });
            row(ui, "接口用户", 66., |ui| {
                edit(ui, &mut self.api_user, "使用局点配置");
            });
            row(ui, "接口密码", 66., |ui| {
                ui.add_sized(
                    [ui.available_width(), 36.],
                    egui::TextEdit::singleline(&mut self.api_password)
                        .margin(egui::vec2(10., 9.))
                        .password(true)
                        .hint_text(
                            RichText::new("仅本次运行，不保存")
                                .size(13.)
                                .color(Color32::from_rgb(139, 152, 169)),
                        ),
                );
            });
        });
    }
    fn pg_options(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(
            &mut self.settings.offline,
            "使用离线码位缓存（不连接数据库）",
        );
        if self.settings.offline {
            return;
        }
        fieldset(ui, "数据库连接", |ui| {
            row(ui, "主机", 49., |ui| {
                edit(ui, &mut self.pg.host, "");
            });
            row(ui, "端口", 49., |ui| {
                ui.add_sized(
                    [ui.available_width(), 36.],
                    egui::DragValue::new(&mut self.pg.port),
                );
            });
            row(ui, "数据库", 49., |ui| {
                edit(ui, &mut self.pg.database, "");
            });
            row(ui, "用户", 49., |ui| {
                edit(ui, &mut self.pg.user, "");
            });
            row(ui, "密码", 49., |ui| {
                ui.add_sized(
                    [ui.available_width(), 36.],
                    egui::TextEdit::singleline(&mut self.pg.password)
                        .margin(egui::vec2(10., 9.))
                        .password(true)
                        .hint_text(
                            RichText::new("仅本次运行，不保存")
                                .size(13.)
                                .color(Color32::from_rgb(139, 152, 169)),
                        ),
                );
            });
        });
    }
    fn path_options(&mut self, ui: &mut egui::Ui, code_map_source: bool) {
        let previous_spacing = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 10.;
        if self.settings.source != 0 {
            path(ui, "日志文件", &mut self.settings.logs, 0);
        }
        path(ui, "地图文件夹", &mut self.settings.map, 1);
        row(ui, "站场名称/编码", 84., |ui| {
            self.station_input(ui);
        });
        row(ui, "7位站码", 84., |ui| {
            edit(ui, &mut self.settings.station, "如 0923483");
        });
        path(ui, "输出目录", &mut self.settings.output, 1);
        if self.settings.source != 0 && (!code_map_source || self.settings.offline) {
            path(
                ui,
                if code_map_source {
                    "码位缓存"
                } else {
                    "原始信号配置"
                },
                &mut self.settings.config,
                2,
            );
        }
        if self.settings.source == 2 && matches!(self.settings.format, 0 | 2) {
            ui.checkbox(&mut self.settings.full_only, "仅全量信号回放");
        }
        ui.spacing_mut().item_spacing.y = previous_spacing;
    }
    fn station_input(&mut self, ui: &mut egui::Ui) {
        let popup_id = egui::Id::new("station_suggestions");
        let mut ime_event = false;
        for event in ui.input(|input| input.events.clone()) {
            if let egui::Event::Ime(event) = event {
                ime_event = true;
                self.station_ime_active =
                    matches!(event, egui::ImeEvent::Enabled | egui::ImeEvent::Preedit(_));
            }
        }
        let composing = self.station_ime_active || ime_event;
        if self.station_ime_active {
            self.station_query = None;
            ui.memory_mut(|memory| memory.close_popup());
        }
        let mut toggle = false;
        let frame = egui::Frame::NONE
            .fill(Color32::from_rgb(251, 253, 255))
            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(200, 216, 235)))
            .corner_radius(5)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                ui.horizontal(|ui| {
                    let response = ui.add_sized(
                        [ui.available_width() - 25., 34.],
                        egui::TextEdit::singleline(&mut self.station_keyword)
                            .id(egui::Id::new("station_search_edit"))
                            .frame(false)
                            .margin(egui::vec2(10., 9.))
                            .hint_text(
                                RichText::new("输入名称/编码自动搜索")
                                    .color(Color32::from_rgb(139, 152, 169)),
                            ),
                    );
                    let arrow = ui.add_sized([24., 34.], egui::Button::new("").frame(false));
                    let center = arrow.rect.center();
                    ui.painter().add(egui::Shape::convex_polygon(
                        vec![
                            center + egui::vec2(-4., -2.),
                            center + egui::vec2(4., -2.),
                            center + egui::vec2(0., 3.),
                        ],
                        Color32::from_rgb(60, 65, 70),
                        egui::Stroke::NONE,
                    ));
                    if arrow.clicked() {
                        toggle = true;
                        response.request_focus();
                    }
                    response
                })
                .inner
            });
        let response = frame.inner;
        if ime_event && !self.station_ime_active {
            response.request_focus();
            if !self.station_keyword.trim().is_empty() {
                self.station_query = Some(Instant::now());
            }
        }
        if response.changed() {
            self.station_query_id += 1;
            self.station_candidates.clear();
            self.station_highlight = 0;
            ui.memory_mut(|memory| memory.close_popup());
            self.station_query =
                if self.station_ime_active || self.station_keyword.trim().is_empty() {
                    None
                } else {
                    Some(Instant::now())
                };
        }
        if toggle {
            if self.station_candidates.is_empty() && !self.station_keyword.trim().is_empty() {
                self.station_query = Some(Instant::now() - Duration::from_millis(301));
            } else {
                ui.memory_mut(|memory| memory.toggle_popup(popup_id));
            }
        }
        let open = ui.memory(|memory| memory.is_popup_open(popup_id));
        let mut chosen = None;
        if response.has_focus() && !composing {
            if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown))
                && !self.station_candidates.is_empty()
            {
                self.station_highlight = if open {
                    (self.station_highlight + 1).min(self.station_candidates.len() - 1)
                } else {
                    0
                };
                ui.memory_mut(|memory| memory.open_popup(popup_id));
            }
            if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                self.station_highlight = self.station_highlight.saturating_sub(1);
            }
        }
        if !composing
            && ui.input(|input| input.key_pressed(egui::Key::Enter))
            && (response.has_focus() || response.lost_focus())
        {
            if open && !self.station_candidates.is_empty() {
                chosen = Some(
                    self.station_highlight
                        .min(self.station_candidates.len() - 1),
                );
            } else if !self.station_keyword.trim().is_empty() {
                self.station_query = Some(Instant::now() - Duration::from_millis(301));
                response.request_focus();
            }
        }
        let anchor = egui::Response {
            rect: frame.response.rect,
            ..response.clone()
        };
        egui::popup_below_widget(
            ui,
            popup_id,
            &anchor,
            egui::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_width((anchor.rect.width() - 16.).max(344.));
                ui.spacing_mut().item_spacing.y = 0.;
                ui.label(
                    RichText::new(format!(
                        "匹配到 {} 个站场，可继续输入",
                        self.station_candidates.len()
                    ))
                    .size(12.)
                    .color(Color32::from_rgb(106, 127, 150)),
                );
                ui.add_space(6.);
                let list_height = self.station_candidates.len().clamp(1, 8) as f32 * 36.;
                egui::ScrollArea::vertical()
                    .min_scrolled_height(list_height)
                    .max_height(list_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (index, item) in self.station_candidates.iter().enumerate() {
                            let (rect, response) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 36.),
                                egui::Sense::click(),
                            );
                            if index == self.station_highlight || response.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    2.,
                                    Color32::from_rgb(230, 243, 245),
                                );
                            }
                            ui.painter().text(
                                rect.left_center() + egui::vec2(8., 0.),
                                egui::Align2::LEFT_CENTER,
                                format!("{}（{}）", item.name, item.station_code),
                                egui::FontId::proportional(13.),
                                INK,
                            );
                            if response.hovered() && !composing {
                                self.station_highlight = index;
                            }
                            if response.clicked() {
                                chosen = Some(index);
                            }
                            if index == self.station_highlight
                                && ui.input(|input| {
                                    input.key_pressed(egui::Key::ArrowDown)
                                        || input.key_pressed(egui::Key::ArrowUp)
                                })
                            {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                        }
                    });
            },
        );
        if let Some(index) = chosen {
            if let Some(item) = self.station_candidates.get(index) {
                self.settings.station = item.station_code.clone();
                self.station_keyword = item.name.clone();
                self.station_query_id += 1;
                self.station_query = None;
                ui.memory_mut(|memory| memory.close_popup());
                response.request_focus();
            }
        }
    }
    fn advanced_options(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("高级分析参数", |ui| {
            row(ui, "占用匹配窗口/秒", 150., |ui| {
                ui.add_sized(
                    [ui.available_width(), 36.],
                    egui::DragValue::new(&mut self.settings.tuning.route_window).range(1..=604800),
                );
            });
            row(ui, "拓扑最大深度", 150., |ui| {
                ui.add_sized(
                    [ui.available_width(), 36.],
                    egui::DragValue::new(&mut self.settings.tuning.max_route_depth)
                        .range(1..=65536),
                );
            });
            row(ui, "每次开放最大候选数", 150., |ui| {
                ui.add_sized(
                    [ui.available_width(), 36.],
                    egui::DragValue::new(&mut self.settings.tuning.max_candidates)
                        .range(1..=1000000),
                );
            });
            row(ui, "信号开放超时/秒", 150., |ui| {
                ui.add_sized(
                    [ui.available_width(), 36.],
                    egui::DragValue::new(&mut self.settings.tuning.signal_open_timeout)
                        .range(1..=604800),
                );
            });
            row(ui, "道岔转换超时/秒", 150., |ui| {
                ui.add_sized(
                    [ui.available_width(), 36.],
                    egui::DragValue::new(&mut self.settings.tuning.switch_transition_timeout)
                        .range(1..=604800),
                );
            });
            row(ui, "轨道占用超时/秒", 150., |ui| {
                ui.add_sized(
                    [ui.available_width(), 36.],
                    egui::DragValue::new(&mut self.settings.occupied_timeout).range(1..=86400),
                );
            });
        });
    }
}
fn edit(ui: &mut egui::Ui, value: &mut String, hint: &str) -> egui::Response {
    ui.add_sized(
        [ui.available_width(), 36.],
        egui::TextEdit::singleline(value)
            .margin(egui::vec2(10., 9.))
            .hint_text(
                RichText::new(hint)
                    .size(13.)
                    .color(Color32::from_rgb(139, 152, 169)),
            ),
    )
}
fn row(ui: &mut egui::Ui, label: &str, width: f32, content: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 36.), egui::Sense::hover());
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(13.),
            INK,
        );
        ui.vertical(|ui| {
            content(ui);
        });
    });
}
fn path(ui: &mut egui::Ui, label: &str, value: &mut String, kind: u8) {
    row(ui, label, 84., |ui| {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 44.).max(80.);
            ui.add_sized(
                [width, 36.],
                egui::TextEdit::singleline(value)
                    .frame(true)
                    .margin(egui::vec2(10., 9.))
                    .hint_text(match kind {
                        0 => "选择日志文件（可多选）",
                        1 if label == "地图文件夹" => "包含 <7位站码>.map 的文件夹",
                        1 => "结果输出目录",
                        _ => "选择 JSON / Digit INI 配置",
                    }),
            );
            let response = ui.add_sized([36., 36.], egui::Button::new(""));
            browse_icon(ui.painter(), response.rect.center(), kind == 1);
            if response.clicked() {
                let dialog = rfd::FileDialog::new();
                if kind == 0 {
                    if let Some(files) = dialog.pick_files() {
                        *value = files
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("; ");
                    }
                } else if let Some(file) = if kind == 1 {
                    dialog.pick_folder()
                } else {
                    dialog.add_filter("配置", &["json", "ini"]).pick_file()
                } {
                    *value = file.display().to_string();
                }
            }
        });
    });
}
fn browse_icon(painter: &egui::Painter, center: egui::Pos2, folder: bool) {
    let gray = Color32::from_rgb(126, 136, 143);
    let light = Color32::from_rgb(237, 240, 242);
    let stroke = egui::Stroke::new(1.0_f32, gray);
    if folder {
        let points = vec![
            center + egui::vec2(-8., -4.),
            center + egui::vec2(-8., -6.),
            center + egui::vec2(-2., -6.),
            center + egui::vec2(0., -4.),
            center + egui::vec2(8., -4.),
            center + egui::vec2(8., 6.),
            center + egui::vec2(-8., 6.),
        ];
        painter.add(egui::Shape::convex_polygon(points, light, stroke));
        painter.line_segment(
            [center + egui::vec2(-7., -2.), center + egui::vec2(7., -2.)],
            stroke,
        );
    } else {
        let points = vec![
            center + egui::vec2(-6., -8.),
            center + egui::vec2(2., -8.),
            center + egui::vec2(6., -4.),
            center + egui::vec2(6., 8.),
            center + egui::vec2(-6., 8.),
        ];
        painter.add(egui::Shape::convex_polygon(points, light, stroke));
        painter.line_segment(
            [center + egui::vec2(2., -8.), center + egui::vec2(2., -4.)],
            stroke,
        );
        painter.line_segment(
            [center + egui::vec2(2., -4.), center + egui::vec2(6., -4.)],
            stroke,
        );
        for y in [-1., 2., 5.] {
            painter.line_segment(
                [center + egui::vec2(-3., y), center + egui::vec2(3., y)],
                stroke,
            );
        }
    }
}

fn fieldset(ui: &mut egui::Ui, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(4.);
    egui::Frame::group(ui.style())
        .inner_margin(12.)
        .corner_radius(8)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(13.).strong().color(INK));
            ui.add_space(4.);
            content(ui);
        });
}

#[cfg(test)]
mod station_picker_tests {
    use super::*;
    fn candidates() -> Vec<signal_replay_core::stations::Station> {
        vec![
            signal_replay_core::stations::Station {
                code: "114558401".into(),
                station_code: "1145584".into(),
                name: "成都".into(),
            },
            signal_replay_core::stations::Station {
                code: "114654301".into(),
                station_code: "1146543".into(),
                name: "成都东".into(),
            },
        ]
    }
    fn draw(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) -> f32 {
        let mut below = 0.;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500., 500.),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(300.);
                    app.station_input(ui);
                    below = ui.cursor().top();
                    ui.label("7位站码");
                });
            },
        );
        below
    }
    #[test]
    fn divider_drag_resizes_collapses_and_restores_sidebar() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc);
        let mut draw = |events| {
            let mut left = 0.;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000., 600.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.side(ctx);
                    left = ctx.available_rect().left();
                },
            );
            left
        };
        let button = |x, pressed| egui::Event::PointerButton {
            pos: egui::pos2(x, 300.),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(vec![]);
        draw(vec![
            egui::Event::PointerMoved(egui::pos2(450., 300.)),
            button(450., true),
        ]);
        draw(vec![egui::Event::PointerMoved(egui::pos2(250., 300.))]);
        draw(vec![button(250., false)]);
        assert!((draw(vec![]) - 254.).abs() < 2.);
        draw(vec![
            egui::Event::PointerMoved(egui::pos2(250., 300.)),
            button(250., true),
        ]);
        draw(vec![egui::Event::PointerMoved(egui::pos2(8., 300.))]);
        draw(vec![button(8., false)]);
        assert_eq!(draw(vec![]), 8.);
        draw(vec![
            egui::Event::PointerMoved(egui::pos2(4., 300.)),
            button(4., true),
        ]);
        draw(vec![egui::Event::PointerMoved(egui::pos2(450., 300.))]);
        draw(vec![button(450., false)]);
        assert!((draw(vec![]) - 454.).abs() < 2.);
    }
    #[test]
    fn configuration_panel_keeps_python_width_for_every_source() {
        for source in 0..3 {
            let ctx = egui::Context::default();
            let cc = eframe::CreationContext::_new_kittest(ctx.clone());
            let mut app = App::new(&cc);
            app.settings.source = source;
            for _ in 0..2 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1460., 900.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        app.side(ctx);
                    },
                );
            }
            assert!(
                ctx.available_rect().left() <= 455.,
                "source {source}: {:?}",
                ctx.available_rect()
            );
        }
    }
    #[test]
    fn suggestion_popup_has_room_for_eight_rows_and_long_names() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc);
        draw(&ctx, &mut app, vec![]);
        app.station_candidates = (0..12)
            .map(|index| signal_replay_core::stations::Station {
                code: format!("114{index:04}01"),
                station_code: format!("114{index:04}"),
                name: format!("成都东动车运用所{index}"),
            })
            .collect();
        ctx.memory_mut(|memory| memory.open_popup(egui::Id::new("station_suggestions")));
        draw(&ctx, &mut app, vec![]);
        draw(&ctx, &mut app, vec![]);
        let rect = ctx
            .memory(|memory| memory.area_rect(egui::Id::new("station_suggestions")))
            .unwrap();
        assert!(rect.width() >= 344., "popup too narrow: {rect:?}");
        assert!(
            rect.height() >= 8. * 36.,
            "popup must show eight rows: {rect:?}"
        );
    }
    #[test]
    fn chinese_composition_enter_does_not_choose_station_or_limit_text() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc);
        app.station_keyword = "成都".into();
        draw(&ctx, &mut app, vec![]);
        app.station_candidates = candidates();
        ctx.memory_mut(|memory| {
            memory.request_focus(egui::Id::new("station_search_edit"));
            memory.open_popup(egui::Id::new("station_suggestions"));
        });
        draw(
            &ctx,
            &mut app,
            vec![egui::Event::Ime(egui::ImeEvent::Enabled)],
        );
        draw(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            app.settings.station.is_empty(),
            "IME confirmation must not select a station"
        );
        draw(
            &ctx,
            &mut app,
            vec![egui::Event::Ime(egui::ImeEvent::Disabled)],
        );
        draw(
            &ctx,
            &mut app,
            vec![egui::Event::Text("东动车运用所".into())],
        );
        assert!(
            app.station_keyword.contains("东动车运用所"),
            "station edit must accept more than two characters"
        );
    }
    #[test]
    fn suggestions_are_overlay_and_enter_fills_both_fields() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc);
        app.station_keyword = "成都".into();
        let before = draw(&ctx, &mut app, vec![]);
        app.station_candidates = candidates();
        app.station_highlight = 1;
        ctx.memory_mut(|memory| {
            memory.request_focus(egui::Id::new("station_search_edit"));
            memory.open_popup(egui::Id::new("station_suggestions"));
        });
        let after = draw(&ctx, &mut app, vec![]);
        app.station_highlight = 0;
        draw(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(
            app.station_highlight, 1,
            "down arrow must select the next suggestion"
        );
        assert!(
            (before - after).abs() < 0.1,
            "candidate popup must not move station-code row"
        );
        draw(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(app.station_keyword, "成都东");
        assert_eq!(app.settings.station, "1146543");
        assert!(app.station_query.is_none());
        assert!(!ctx.memory(|memory| memory.is_popup_open(egui::Id::new("station_suggestions"))));
    }
}
