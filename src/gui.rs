//! gui.rs — CSIT_ACPA-RS GUI(egui/eframe)
//!
//! - 全局热键线程直接驱动输入引擎, 不依赖窗口聚焦或 GUI 重绘
//! - 深浅两套配色, 卡片式工作台, 中文状态与可点击操作按钮
//! - 引擎事件经 mpsc 转主线程更新界面, worker 不直接触碰 egui 状态

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::engine::{self, EngineEvent, Notifier, StartOutcome, TypingResult, DEFAULT_SPEED};

const MAX_LOG_LINES: usize = 1000;

// ── 主题 ──────────────────────────────────────────────────

struct Theme {
    bg: egui::Color32,
    card: egui::Color32,
    card_stroke: egui::Color32,
    deep: egui::Color32,
    text: egui::Color32,
    dim: egui::Color32,
    accent: egui::Color32,
    ok: egui::Color32,
    warn: egui::Color32,
    err: egui::Color32,
    track_off: egui::Color32,
}

fn theme(dark: bool) -> Theme {
    if dark {
        Theme {
            bg: egui::Color32::from_rgb(0x0B, 0x0F, 0x1A),
            card: egui::Color32::from_rgb(0x14, 0x1B, 0x2D),
            card_stroke: egui::Color32::from_rgb(0x27, 0x32, 0x4B),
            deep: egui::Color32::from_rgb(0x0F, 0x15, 0x24),
            text: egui::Color32::from_rgb(0xED, 0xF2, 0xFF),
            dim: egui::Color32::from_rgb(0x91, 0x9C, 0xB8),
            accent: egui::Color32::from_rgb(0x8B, 0x82, 0xFF),
            ok: egui::Color32::from_rgb(0x4B, 0xD5, 0xA4),
            warn: egui::Color32::from_rgb(0xF7, 0xBE, 0x64),
            err: egui::Color32::from_rgb(0xFF, 0x7D, 0x8A),
            track_off: egui::Color32::from_rgb(0x35, 0x40, 0x59),
        }
    } else {
        Theme {
            bg: egui::Color32::from_rgb(0xF4, 0xF6, 0xFB),
            card: egui::Color32::WHITE,
            card_stroke: egui::Color32::from_rgb(0xE1, 0xE6, 0xF0),
            deep: egui::Color32::from_rgb(0xF8, 0xFA, 0xFD),
            text: egui::Color32::from_rgb(0x1B, 0x24, 0x34),
            dim: egui::Color32::from_rgb(0x6C, 0x77, 0x90),
            accent: egui::Color32::from_rgb(0x63, 0x5B, 0xFF),
            ok: egui::Color32::from_rgb(0x12, 0x91, 0x6B),
            warn: egui::Color32::from_rgb(0xA9, 0x65, 0x00),
            err: egui::Color32::from_rgb(0xD6, 0x45, 0x50),
            track_off: egui::Color32::from_rgb(0xCF, 0xD6, 0xE4),
        }
    }
}

fn blend(base: egui::Color32, overlay: egui::Color32, amount: f32) -> egui::Color32 {
    let channel = |a: u8, b: u8| ((a as f32 * (1.0 - amount)) + b as f32 * amount) as u8;
    egui::Color32::from_rgb(
        channel(base.r(), overlay.r()),
        channel(base.g(), overlay.g()),
        channel(base.b(), overlay.b()),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Ready,
    Typing,
    Done(TypingResult),
}

struct LogLine {
    time: String,
    msg: String,
}

pub struct App {
    ctx: egui::Context,
    status: Status,
    speed: f32,
    shared_speed: Arc<AtomicU32>,
    topmost: bool,
    dark_mode: bool,
    applied_topmost: bool,
    logs: VecDeque<LogLine>,
    progress: Option<(usize, usize)>,
    engine_tx: Sender<EngineEvent>,
    engine_rx: Receiver<EngineEvent>,
    /// 必须保持存活: drop 即注销全局热键; None = 初始化失败(仍可使用界面按钮)
    _hotkey_manager: Option<GlobalHotKeyManager>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let ctx = cc.egui_ctx.clone();
        install_fonts(&ctx);

        let (engine_tx, engine_rx) = channel();
        let shared_speed = Arc::new(AtomicU32::new(DEFAULT_SPEED.to_bits()));
        let mut welcome = vec![
            "Clipboard typing engine ready — Unicode, Chinese, English, and Emoji".to_string(),
            "Copy text and focus the target field, then press F8 to start; F9 stops and keeps the breakpoint".to_string(),
            "Global hotkeys remain active when the window is in the background or not on top".to_string(),
        ];

        // 全局热键基于 RegisterHotKey, 无需管理员权限。初始化失败时降级为按钮模式。
        let hotkey_manager = match GlobalHotKeyManager::new() {
            Ok(mgr) => Some(mgr),
            Err(e) => {
                welcome.push(format!(
                    "[ERROR] Failed to initialize global hotkeys: {e}. Use the UI buttons instead."
                ));
                None
            }
        };
        if let Some(ref hotkey_manager) = hotkey_manager {
            let hk_start = HotKey::new(None, Code::F8);
            let hk_abort = HotKey::new(None, Code::F9);
            if let Err(e) = hotkey_manager.register(hk_start) {
                welcome.push(format!("[WARNING] Failed to register F8: {e}"));
            }
            if let Err(e) = hotkey_manager.register(hk_abort) {
                welcome.push(format!("[WARNING] Failed to register F9: {e}"));
            }

            // 关键: 在这里直接启动/中止引擎, 不把实际操作推迟到 egui update。
            // 后台、失焦、被遮挡或取消置顶时, 即使 UI 暂时不重绘, F8/F9 仍然有效。
            let hotkey_engine_tx = engine_tx.clone();
            let hotkey_speed = Arc::clone(&shared_speed);
            let repaint_ctx = ctx.clone();
            thread::spawn(move || {
                let receiver = GlobalHotKeyEvent::receiver();
                while let Ok(ev) = receiver.recv() {
                    #[cfg(debug_assertions)]
                    {
                        let _ = hotkey_engine_tx.send(EngineEvent::Log(format!(
                            "[Hotkey event] id={} state={:?}",
                            ev.id, ev.state
                        )));
                        repaint_ctx.request_repaint();
                    }
                    if ev.state != HotKeyState::Pressed {
                        continue;
                    }
                    if ev.id == hk_start.id() {
                        let speed = f32::from_bits(hotkey_speed.load(Ordering::Relaxed));
                        start_engine(speed, &hotkey_engine_tx, &repaint_ctx);
                    } else if ev.id == hk_abort.id() {
                        engine::abort_typing();
                        repaint_ctx.request_repaint();
                    }
                }
            });
        }

        let app = Self {
            ctx,
            status: Status::Ready,
            speed: DEFAULT_SPEED,
            shared_speed,
            topmost: true,
            dark_mode: false,
            applied_topmost: false,
            progress: None,
            logs: welcome
                .into_iter()
                .map(|msg| LogLine {
                    time: chrono::Local::now().format("%H:%M:%S").to_string(),
                    msg,
                })
                .collect(),
            engine_tx,
            engine_rx,
            _hotkey_manager: hotkey_manager,
        };
        app.apply_theme();
        app
    }

    fn on_start(&self) {
        start_engine(self.speed, &self.engine_tx, &self.ctx);
    }

    fn push_log(&mut self, msg: String) {
        let time = chrono::Local::now().format("%H:%M:%S").to_string();
        self.logs.push_back(LogLine { time, msg });
        while self.logs.len() > MAX_LOG_LINES {
            self.logs.pop_front();
        }
    }

    fn status_display(&self, th: &Theme) -> (&'static str, egui::Color32, &'static str) {
        match self.status {
            Status::Ready => (
                "Ready",
                th.ok,
                "Copy text, focus the target field, and press F8 to type",
            ),
            Status::Typing => (
                "Typing",
                th.accent,
                "Content is being sent to the focused window; press F9 to stop",
            ),
            Status::Done(TypingResult::Success) => (
                "Completed",
                th.ok,
                "All characters were typed. Copy new content to start again",
            ),
            Status::Done(TypingResult::EmptyClipboard) => {
                ("Empty clipboard", th.warn, "Copy text first, then press F8")
            }
            Status::Done(TypingResult::Aborted) => (
                "Stopped",
                th.err,
                "Breakpoint saved. Press F8 to resume while the clipboard is unchanged",
            ),
            Status::Done(TypingResult::Error) => (
                "Error",
                th.err,
                "Some characters could not be typed. Check the log for details",
            ),
        }
    }

    fn apply_theme(&self) {
        let th = theme(self.dark_mode);
        let mut visuals = if self.dark_mode {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = th.bg;
        visuals.window_fill = th.bg;
        visuals.extreme_bg_color = th.deep;
        visuals.selection.bg_fill = blend(th.card, th.accent, 0.28);
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, th.accent);
        visuals.widgets.inactive.bg_fill = th.card;
        visuals.widgets.inactive.weak_bg_fill = th.card;
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, th.card_stroke);
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, th.text);
        visuals.widgets.inactive.rounding = egui::Rounding::same(9.0);
        visuals.widgets.hovered.bg_fill = blend(th.card, th.accent, 0.10);
        visuals.widgets.hovered.weak_bg_fill = blend(th.card, th.accent, 0.10);
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, th.accent);
        visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, th.accent);
        visuals.widgets.hovered.rounding = egui::Rounding::same(9.0);
        visuals.widgets.active.rounding = egui::Rounding::same(9.0);
        self.ctx.set_visuals(visuals);
        self.ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(14.0, 7.0);
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(13.5));
            style
                .text_styles
                .insert(egui::TextStyle::Small, egui::FontId::proportional(11.5));
            style
                .text_styles
                .insert(egui::TextStyle::Heading, egui::FontId::proportional(24.0));
            style
                .text_styles
                .insert(egui::TextStyle::Monospace, egui::FontId::monospace(12.0));
        });
    }

    // ── 界面 ────────────────────────────────────────────────

    fn draw(&mut self, ctx: &egui::Context) {
        let th = theme(self.dark_mode);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(th.bg)
                    .inner_margin(egui::Margin::symmetric(24.0, 20.0)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 12.0;
                self.draw_header(ui, &th);
                self.draw_status_card(ui, &th);
                self.draw_controls(ui, &th);
                ui.columns(2, |columns| {
                    self.draw_speed_card(&mut columns[0], &th);
                    self.draw_preferences_card(&mut columns[1], &th);
                });
                self.draw_log_card(ui, &th);
                self.draw_footer(ui, &th);
            });
    }

    fn draw_header(&mut self, ui: &mut egui::Ui, th: &Theme) {
        ui.horizontal(|ui| {
            let (icon_rect, _) =
                ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
            ui.painter().rect_filled(icon_rect, 12.0, th.accent);
            ui.painter().text(
                icon_rect.center(),
                egui::Align2::CENTER_CENTER,
                "A",
                egui::FontId::proportional(21.0),
                egui::Color32::WHITE,
            );
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(
                    egui::RichText::new("CSIT ACPA")
                        .size(20.0)
                        .strong()
                        .color(th.text),
                );
                ui.label(
                    egui::RichText::new("Clipboard Auto-Typer")
                        .size(11.5)
                        .color(th.dim),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if self.dark_mode {
                    "Light theme"
                } else {
                    "Dark theme"
                };
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new(label).color(th.text))
                            .fill(th.card)
                            .stroke(egui::Stroke::new(1.0_f32, th.card_stroke))
                            .rounding(egui::Rounding::same(9.0))
                            .min_size(egui::vec2(88.0, 32.0)),
                    )
                    .clicked()
                {
                    self.dark_mode = !self.dark_mode;
                    self.apply_theme();
                }
            });
        });
    }

    fn draw_status_card(&mut self, ui: &mut egui::Ui, th: &Theme) {
        let (text, color, sub) = self.status_display(th);
        let pulse = if self.status == Status::Typing {
            let time = ui.input(|input| input.time) as f32;
            0.78 + 0.22 * (time * 3.2).sin()
        } else {
            1.0
        };
        let (done, total) = self.progress.unwrap_or((0, 0));
        let fraction = if total > 0 {
            done as f32 / total as f32
        } else {
            0.0
        };

        egui::Frame::default()
            .fill(th.card)
            .stroke(egui::Stroke::new(1.0_f32, th.card_stroke))
            .rounding(egui::Rounding::same(16.0))
            .inner_margin(egui::Margin::symmetric(18.0, 15.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("STATUS")
                            .size(11.5)
                            .strong()
                            .color(th.dim),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        pill(
                            ui,
                            if self.topmost {
                                "Always on top"
                            } else {
                                "Background hotkeys"
                            },
                            th.accent,
                            blend(th.card, th.accent, 0.12),
                        );
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("●  {text}"))
                            .size(25.0)
                            .strong()
                            .color(color.gamma_multiply(pulse)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("{:.0}%", fraction * 100.0))
                                .size(24.0)
                                .strong()
                                .color(th.text),
                        );
                    });
                });
                ui.label(egui::RichText::new(sub).size(12.5).color(th.dim));
                ui.add_space(8.0);
                let width = ui.available_width();
                ui.add_sized(
                    egui::vec2(width, 8.0),
                    egui::ProgressBar::new(fraction)
                        .fill(th.accent)
                        .rounding(egui::Rounding::same(4.0)),
                );
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    let progress_text = if self.progress.is_some() {
                        format!("Typed {done} / {total} characters")
                    } else {
                        "Unicode character input · resumable breakpoint".to_string()
                    };
                    ui.label(egui::RichText::new(progress_text).size(11.5).color(th.dim));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("{:.2}s per character", self.speed))
                                .size(11.5)
                                .color(th.dim),
                        );
                    });
                });
            });
    }

    fn draw_controls(&mut self, ui: &mut egui::Ui, th: &Theme) {
        let typing = self.status == Status::Typing;
        let gap = 10.0;
        let width = (ui.available_width() - gap) / 2.0;
        ui.horizontal(|ui| {
            let start = ui.add_enabled(
                !typing,
                egui::Button::new(
                    egui::RichText::new("Start / Resume    F8")
                        .size(14.0)
                        .strong()
                        .color(egui::Color32::WHITE),
                )
                .fill(th.accent)
                .stroke(egui::Stroke::NONE)
                .rounding(egui::Rounding::same(10.0))
                .min_size(egui::vec2(width, 42.0)),
            );
            if start.clicked() {
                self.on_start();
            }
            ui.add_space(gap - 8.0);
            let stop = ui.add_enabled(
                typing,
                egui::Button::new(
                    egui::RichText::new("Stop Typing    F9")
                        .size(14.0)
                        .strong()
                        .color(th.err),
                )
                .fill(blend(th.card, th.err, 0.10))
                .stroke(egui::Stroke::new(1.0_f32, blend(th.card, th.err, 0.35)))
                .rounding(egui::Rounding::same(10.0))
                .min_size(egui::vec2(width, 42.0)),
            );
            if stop.clicked() {
                engine::abort_typing();
            }
        });
    }

    fn draw_speed_card(&mut self, ui: &mut egui::Ui, th: &Theme) {
        card(ui, th, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Typing speed")
                        .size(13.5)
                        .strong()
                        .color(th.text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    pill(
                        ui,
                        &format!("{:.2}s", self.speed),
                        th.accent,
                        blend(th.card, th.accent, 0.12),
                    );
                });
            });
            ui.add_space(8.0);
            ui.style_mut().spacing.slider_width = ui.available_width();
            let response = ui.add(
                egui::Slider::new(&mut self.speed, 0.01..=0.3)
                    .step_by(0.01)
                    .show_value(false)
                    .trailing_fill(true),
            );
            if response.changed() {
                self.shared_speed
                    .store(self.speed.to_bits(), Ordering::Relaxed);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Faster").size(11.0).color(th.dim));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("Slower").size(11.0).color(th.dim));
                });
            });
        });
    }

    fn draw_preferences_card(&mut self, ui: &mut egui::Ui, th: &Theme) {
        card(ui, th, |ui| {
            ui.label(
                egui::RichText::new("Window & appearance")
                    .size(13.5)
                    .strong()
                    .color(th.text),
            );
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                if toggle_row(ui, &mut self.topmost, "Always on top", th).changed() {
                    self.apply_topmost();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new("Background input still works")
                            .size(10.5)
                            .color(th.dim),
                    );
                });
            });
            ui.add_space(3.0);
            if toggle_row(ui, &mut self.dark_mode, "Dark theme", th).changed() {
                self.apply_theme();
            }
        });
    }

    fn draw_log_card(&mut self, ui: &mut egui::Ui, th: &Theme) {
        egui::Frame::default()
            .fill(th.deep)
            .stroke(egui::Stroke::new(1.0_f32, th.card_stroke))
            .rounding(egui::Rounding::same(14.0))
            .inner_margin(egui::Margin::symmetric(14.0, 11.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                // 给底部版本行和行间距留足空间, 避免窗口较小时页脚被挤出可视区。
                let log_height = (ui.available_height() - 40.0).max(70.0);
                ui.set_min_height(log_height);
                ui.set_max_height(log_height);

                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Activity log")
                            .size(12.0)
                            .strong()
                            .color(th.text),
                    );
                    ui.label(
                        egui::RichText::new(format!("{} entries", self.logs.len()))
                            .size(10.5)
                            .color(th.dim),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Clear").size(11.5).color(th.dim),
                                )
                                .fill(th.card)
                                .stroke(egui::Stroke::new(1.0_f32, th.card_stroke))
                                .rounding(egui::Rounding::same(7.0))
                                .min_size(egui::vec2(52.0, 24.0)),
                            )
                            .clicked()
                        {
                            self.logs.clear();
                        }
                    });
                });
                ui.add_space(5.0);
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        if self.logs.is_empty() {
                            ui.label(
                                egui::RichText::new("No log entries")
                                    .size(12.0)
                                    .color(th.dim),
                            );
                        }
                        for line in &self.logs {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.label(
                                    egui::RichText::new(&line.time)
                                        .monospace()
                                        .size(11.0)
                                        .color(th.dim),
                                );
                                ui.label(
                                    egui::RichText::new(&line.msg)
                                        .monospace()
                                        .size(12.0)
                                        .color(th.text),
                                );
                            });
                        }
                    });
            });
    }

    fn draw_footer(&self, ui: &mut egui::Ui, th: &Theme) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("CSIT_ACPA-RS  v7.0")
                    .size(10.5)
                    .color(th.dim),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new("SendInput  ·  Unicode Engine")
                        .size(10.5)
                        .color(th.dim),
                );
            });
        });
    }

    fn apply_topmost(&self) {
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::WindowLevel(if self.topmost {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            }));
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.applied_topmost {
            self.applied_topmost = true;
            self.apply_topmost();
        }

        // 这里只更新显示; 热键的实际执行已经在监听线程完成。
        while let Ok(event) = self.engine_rx.try_recv() {
            match event {
                EngineEvent::Started => self.status = Status::Typing,
                EngineEvent::Log(msg) => self.push_log(msg),
                EngineEvent::Progress { done, total } => self.progress = Some((done, total)),
                EngineEvent::Done(result) => self.status = Status::Done(result),
            }
        }

        self.draw(ctx);
        if self.status == Status::Typing {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
}

// ── 启动与自绘组件 ────────────────────────────────────────

/// 热键线程和界面按钮共用的启动入口。重复触发只记录日志, 不覆盖进行中的状态。
fn start_engine(speed: f32, tx: &Sender<EngineEvent>, ctx: &egui::Context) {
    let notifier = Notifier::new(tx.clone(), {
        let ctx = ctx.clone();
        Arc::new(move || ctx.request_repaint())
    });
    if engine::start_typing(speed, notifier) == StartOutcome::Busy {
        let _ = tx.send(EngineEvent::Log(
            "Already typing; duplicate start ignored".to_string(),
        ));
        ctx.request_repaint();
    }
}

fn card(ui: &mut egui::Ui, th: &Theme, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::default()
        .fill(th.card)
        .stroke(egui::Stroke::new(1.0_f32, th.card_stroke))
        .rounding(egui::Rounding::same(14.0))
        .inner_margin(egui::Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

fn pill(ui: &mut egui::Ui, text: &str, color: egui::Color32, fill: egui::Color32) {
    egui::Frame::default()
        .fill(fill)
        .rounding(egui::Rounding::same(7.0))
        .inner_margin(egui::Margin::symmetric(8.0, 3.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(10.5).strong().color(color));
        });
}

fn toggle_row(ui: &mut egui::Ui, on: &mut bool, label: &str, th: &Theme) -> egui::Response {
    let font = egui::FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, th.text);
    let switch_width = 36.0;
    let switch_height = 19.0;
    let gap = 9.0;
    let size = egui::vec2(switch_width + gap + galley.size().x, 23.0);
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let switch_rect = egui::Rect::from_min_size(
        rect.left_top() + egui::vec2(0.0, (rect.height() - switch_height) / 2.0),
        egui::vec2(switch_width, switch_height),
    );
    let animation =
        ui.ctx()
            .animate_value_with_time(response.id, if *on { 1.0 } else { 0.0 }, 0.12);
    let track = if *on { th.accent } else { th.track_off };
    let painter = ui.painter();
    painter.rect_filled(switch_rect, 9.5, track);

    let radius = 6.5;
    let center_x =
        switch_rect.left() + 3.0 + animation * (switch_width - 6.0 - 2.0 * radius) + radius;
    painter.circle_filled(
        egui::pos2(center_x, switch_rect.center().y),
        radius,
        egui::Color32::from_rgb(0xF8, 0xFA, 0xFF),
    );
    painter.galley(
        egui::pos2(
            rect.left() + switch_width + gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        th.text,
    );
    response
}

/// Segoe UI 提供 Windows 原生观感, 系统中文字体作为中英文 fallback。
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let fonts_dir = std::path::Path::new("C:\\Windows\\Fonts");

    if let Ok(bytes) = std::fs::read(fonts_dir.join("segoeui.ttf")) {
        fonts
            .font_data
            .insert("ui_segoe".to_owned(), egui::FontData::from_owned(bytes));
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "ui_segoe".to_owned());
    }

    const CJK: &[&str] = &[
        "msyh.ttc",
        "msyh.ttf",
        "simhei.ttf",
        "simsun.ttc",
        "deng.ttf",
    ];
    for name in CJK {
        if let Ok(bytes) = std::fs::read(fonts_dir.join(name)) {
            fonts
                .font_data
                .insert("cjk_fallback".to_owned(), egui::FontData::from_owned(bytes));
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("cjk_fallback".to_owned());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
}
