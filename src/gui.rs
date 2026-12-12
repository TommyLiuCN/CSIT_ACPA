//! Workbench views backed by the existing typing engine and global shortcuts.
mod hotkeys;
mod theme;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, Stroke};
use hotkeys::{Hotkeys, Preset};
use theme::{Theme, GAP, OUTER, SECTION_GAP};

use crate::engine::{
    self, EngineEvent, Notifier, StartMode, StartOutcome, TypingResult, DEFAULT_SPEED,
};

const START_DELAY: Duration = Duration::from_secs(3);
const MAX_LOG_LINES: usize = 1000;
const LOG_ROW_HEIGHT: f32 = 24.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Typing,
    Settings,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Status {
    #[default]
    Ready,
    Starting(Instant),
    Typing,
    Done(TypingResult),
}

impl Status {
    fn busy(self) -> bool {
        matches!(self, Self::Starting(_) | Self::Typing)
    }

    fn stop_label(self) -> &'static str {
        if matches!(self, Self::Starting(_)) {
            "Cancel"
        } else {
            "Stop"
        }
    }
}

#[derive(Default)]
struct Session {
    status: Status,
    progress: Option<(usize, usize)>,
}

impl Session {
    fn apply(&mut self, event: EngineEvent) -> Option<String> {
        match event {
            EngineEvent::Started { ready_at } => {
                self.progress = None;
                self.status = Status::Starting(ready_at);
            }
            EngineEvent::Typing => self.status = Status::Typing,
            EngineEvent::Log(message) => return Some(message),
            EngineEvent::Progress { done, total } => self.progress = Some((done, total)),
            EngineEvent::Done(result) => self.status = Status::Done(result),
        }
        None
    }

    fn description(&self) -> (String, &'static str, Mark) {
        let (title, description, mark) = match self.status {
            Status::Ready => (
                "Ready to type",
                "Copy text to the clipboard and choose the field where it should go.",
                Mark::Clipboard,
            ),
            Status::Starting(ready_at) => {
                let remaining = ready_at.saturating_duration_since(Instant::now());
                let seconds = remaining.as_millis().div_ceil(1000);
                if seconds > 0 {
                    return (
                        format!("Starting in {seconds}s"),
                        "Switch to the destination and focus its text field.",
                        Mark::Clock,
                    );
                }
                (
                    "Preparing input",
                    "Checking the clipboard and destination window.",
                    Mark::Clock,
                )
            }
            Status::Typing => (
                "Typing in your destination",
                "Keep the destination focused. Changing windows pauses input.",
                Mark::Typing,
            ),
            Status::Done(TypingResult::Success) => (
                "Typing complete",
                "All character events were sent to the destination.",
                Mark::Check,
            ),
            Status::Done(TypingResult::Aborted) if self.progress.is_none() => (
                "Start canceled",
                "Start again when your destination is ready.",
                Mark::Pause,
            ),
            Status::Done(TypingResult::Aborted) => (
                "Typing paused",
                "Return to the same window with the same clipboard text to resume.",
                Mark::Pause,
            ),
            Status::Done(TypingResult::FocusLost) => (
                "Focus changed",
                "Return to the original window to resume, or use Start over for another window.",
                Mark::Pause,
            ),
            Status::Done(TypingResult::EmptyClipboard) => (
                "Clipboard is empty",
                "Copy text from an application and try again.",
                Mark::Warning,
            ),
            Status::Done(TypingResult::NoTarget) => (
                "Choose a destination",
                "Focus a text field in another application before starting.",
                Mark::Warning,
            ),
            Status::Done(TypingResult::PartialInput) => (
                "Check the destination",
                "Clear this run's output or choose a fresh field before starting over.",
                Mark::Error,
            ),
            Status::Done(TypingResult::Error) => (
                "Input stopped",
                "Open Activity for details before trying again.",
                Mark::Error,
            ),
        };
        (title.into(), description, mark)
    }
}

struct LogLine {
    time: String,
    message: String,
}

pub struct App {
    page: Page,
    session: Session,
    speed: f32,
    shared_speed: Arc<AtomicU32>,
    topmost: bool,
    dark: bool,
    motion: f32,
    apply_window_level: bool,
    logs: VecDeque<LogLine>,
    engine_tx: Sender<EngineEvent>,
    engine_rx: Receiver<EngineEvent>,
    preset: Preset,
    hotkeys: Hotkeys,
}

impl App {
    fn with_motion(motion: f32) -> Self {
        let (engine_tx, engine_rx) = channel();
        Self {
            page: Page::Typing,
            session: Session::default(),
            speed: DEFAULT_SPEED,
            shared_speed: Arc::new(AtomicU32::new(DEFAULT_SPEED.to_bits())),
            topmost: true,
            dark: false,
            motion,
            apply_window_level: true,
            logs: VecDeque::new(),
            engine_tx,
            engine_rx,
            preset: Preset::F8F9,
            hotkeys: Hotkeys::default(),
        }
    }
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let ctx = &cc.egui_ctx;
        let mut app = Self::with_motion(theme::motion_duration());
        theme::install_fonts(ctx);
        Theme::new(app.dark).apply(ctx, app.dark, app.motion);
        app.hotkeys = Hotkeys::bind(
            app.preset,
            Arc::clone(&app.shared_speed),
            &app.engine_tx,
            ctx,
        );
        app.push_log("Clipboard typing is ready.".into());
        app
    }

    fn push_log(&mut self, message: String) {
        if self.logs.len() == MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(LogLine {
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            message,
        });
    }

    fn header(&mut self, ui: &mut egui::Ui, colors: Theme) {
        let compact = ui.available_width() < 430.0;
        ui.horizontal(|ui| {
            let (logo, _) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
            ui.painter().rect_filled(logo, 10.0, colors.accent_tint);
            draw_mark(ui.painter(), logo, Mark::Clipboard, colors.accent, 1.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                theme::title(ui, "CSIT ACPA");
                theme::caption(ui, colors, "Clipboard auto-typer");
            });
            if !compact {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // The right-to-left container aligns the entire group. Within it,
                    // keep the visual order and keyboard tab order the same.
                    ui.allocate_ui_with_layout(
                        egui::vec2(172.0, theme::CONTROL_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| self.navigation(ui, colors),
                    );
                });
            }
        });
        if compact {
            self.navigation(ui, colors);
        }
    }

    fn navigation(&mut self, ui: &mut egui::Ui, colors: Theme) {
        ui.horizontal(|ui| {
            for (page, label) in [(Page::Typing, "Typing"), (Page::Settings, "Settings")] {
                if theme::tab(ui, colors, label, self.page == page).clicked() {
                    self.page = page;
                }
            }
        });
    }

    fn draw(&mut self, ctx: &egui::Context) {
        let colors = Theme::new(self.dark);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(colors.canvas)
                    .inner_margin(egui::Margin::same(OUTER)),
            )
            .show(ctx, |ui| {
                self.header(ui, colors);
                ui.add_space(GAP);
                ui.separator();
                // Each page remembers its own scroll position. The top-level navigation stays visible.
                egui::ScrollArea::vertical()
                    .id_source(("page", self.page as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = SECTION_GAP;
                        ui.add_space(GAP);
                        match self.page {
                            Page::Typing => self.typing_page(ui, colors),
                            Page::Settings => self.settings_page(ui, colors),
                        }
                    });
            });
    }

    fn typing_page(&mut self, ui: &mut egui::Ui, colors: Theme) {
        let (title, detail, mark) = self.session.description();
        let completed = self.session.status == Status::Done(TypingResult::Success);
        let completion = ui.ctx().animate_bool_with_time(
            ui.make_persistent_id("completion"),
            completed,
            self.motion,
        );
        theme::panel(ui, colors, |ui| {
            ui.spacing_mut().item_spacing.y = GAP;
            ui.horizontal_top(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
                let (ink, background) = match mark {
                    Mark::Error => (colors.danger, colors.danger_tint),
                    Mark::Warning => (colors.warning, colors.warning_tint),
                    _ => (colors.accent, colors.accent_tint),
                };
                ui.painter().rect_filled(rect, 12.0, background);
                draw_mark(ui.painter(), rect, mark, ink, completion);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.heading(title);
                    ui.label(RichText::new(detail).color(colors.muted));
                });
            });
            if let Some((done, total)) = self.session.progress {
                self.progress(ui, colors, done, total);
            }
            ui.add_space(3.0);
            self.session_actions(ui, colors);
        });
        self.quick_keys(ui, colors);
        self.activity(ui, colors);
    }

    fn progress(&self, ui: &mut egui::Ui, colors: Theme, done: usize, total: usize) {
        let fraction = if total == 0 {
            0.0
        } else {
            (done as f32 / total as f32).clamp(0.0, 1.0)
        };
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{done} / {total} characters sent")).color(colors.muted),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{:.0}%", fraction * 100.0))
                        .strong()
                        .color(colors.accent),
                );
            });
        });
        ui.add(
            egui::ProgressBar::new(fraction)
                .desired_height(8.0)
                .rounding(4.0)
                .fill(colors.accent),
        );
    }

    fn session_actions(&self, ui: &mut egui::Ui, colors: Theme) {
        let busy = self.session.status.busy();
        ui.horizontal_wrapped(|ui| {
            if theme::action(ui, colors, "Start / resume", !busy, !busy)
                .on_hover_text("Begins after a 3-second countdown.")
                .clicked()
            {
                self.start(StartMode::Resume, ui.ctx());
            }
            if theme::action(ui, colors, "Start over", false, !busy)
                .on_hover_text("Starts from the first character after a 3-second countdown.")
                .clicked()
            {
                self.start(StartMode::Restart, ui.ctx());
            }
            self.stop_action(ui, colors);
        });
        if !busy {
            theme::caption(
                ui,
                colors,
                "After starting here, you have 3 seconds to switch to the destination.",
            );
        }
    }

    fn start(&self, mode: StartMode, ctx: &egui::Context) {
        start_engine(self.speed, mode, START_DELAY, &self.engine_tx, ctx);
    }

    fn stop_action(&self, ui: &mut egui::Ui, colors: Theme) {
        let busy = self.session.status.busy();
        if theme::action(ui, colors, self.session.status.stop_label(), busy, busy).clicked() {
            engine::abort_typing();
        }
    }

    fn quick_keys(&self, ui: &mut egui::Ui, colors: Theme) {
        let (start, stop) = self.preset.names();
        theme::panel(ui, colors, |ui| {
            let wide = ui.available_width() >= 520.0;
            let keys = |ui: &mut egui::Ui| {
                ui.horizontal(|ui| {
                    theme::key(ui, colors, start, self.hotkeys.start_available);
                    ui.label(if self.hotkeys.start_available {
                        "Start / resume now"
                    } else {
                        "Start shortcut unavailable"
                    });
                });
                ui.horizontal(|ui| {
                    theme::key(ui, colors, stop, self.hotkeys.stop_available);
                    ui.label(if self.hotkeys.stop_available {
                        "Stop"
                    } else {
                        "Stop shortcut unavailable"
                    });
                });
            };
            let speed = format!("{:.0} ms per character", self.speed * 1000.0);
            if wide {
                ui.horizontal(|ui| {
                    keys(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        theme::caption(ui, colors, speed);
                    });
                });
            } else {
                ui.horizontal_wrapped(keys);
                theme::caption(ui, colors, speed);
            }
        });
    }

    fn activity(&mut self, ui: &mut egui::Ui, colors: Theme) {
        theme::panel(ui, colors, |ui| {
            ui.spacing_mut().item_spacing.y = GAP;
            let log = egui::CollapsingHeader::new(
                RichText::new("Activity")
                    .size(theme::SECTION_TITLE)
                    .strong(),
            )
            .default_open(true)
            .id_source("activity")
            .show_unindented(ui, |ui| {
                ui.horizontal(|ui| {
                    let count = match self.logs.len() {
                        0 => "No activity yet".into(),
                        1 => "1 entry".into(),
                        count => format!("{count} entries"),
                    };
                    theme::caption(ui, colors, count);
                    if !self.logs.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::action(ui, colors, "Clear log", false, true).clicked() {
                                self.logs.clear();
                            }
                        });
                    }
                });
                if !self.logs.is_empty() {
                    ui.separator();
                    // Keep the log body bounded in its own coordinate system. A scroll
                    // offset in the workbench must never increase the log's height.
                    let rows_height = ui.available_height().clamp(50.0, 148.0);
                    egui::ScrollArea::vertical()
                        .id_source("activity-log")
                        .max_height(rows_height)
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, true])
                        .stick_to_bottom(true)
                        .show_rows(ui, LOG_ROW_HEIGHT, self.logs.len(), |ui, range| {
                            for index in range {
                                let line = &self.logs[index];
                                ui.allocate_ui_with_layout(
                                    egui::vec2(ui.available_width(), LOG_ROW_HEIGHT),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(&line.time)
                                                .monospace()
                                                .color(colors.muted),
                                        );
                                        ui.add(egui::Label::new(&line.message).truncate())
                                            .on_hover_text(&line.message);
                                    },
                                );
                            }
                        });
                }
            });
            theme::focus_outline(ui, colors, &log.header_response);
        });
    }

    fn settings_page(&mut self, ui: &mut egui::Ui, colors: Theme) {
        ui.heading("Settings");
        if self.session.status.busy() {
            theme::panel(ui, colors, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(self.session.description().0);
                    self.stop_action(ui, colors);
                });
            });
        }
        self.interval(ui, colors);
        self.shortcuts(ui, colors);
        self.appearance(ui, colors);
    }

    fn interval(&mut self, ui: &mut egui::Ui, colors: Theme) {
        theme::panel(ui, colors, |ui| {
            ui.spacing_mut().item_spacing.y = GAP;
            let heading = ui
                .horizontal(|ui| {
                    let heading = theme::title(ui, "Typing speed");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{:.0} ms", self.speed * 1000.0))
                                .monospace()
                                .color(colors.accent),
                        );
                    });
                    heading
                })
                .inner;
            theme::caption(
                ui,
                colors,
                "Set the delay between characters for your next run.",
            );
            ui.spacing_mut().slider_width = ui.available_width();
            let slider = egui::Slider::new(&mut self.speed, 0.01..=0.30)
                .step_by(0.01)
                .show_value(false)
                .trailing_fill(true);
            let changed = ui
                .scope(|ui| {
                    let visuals = ui.visuals_mut();
                    visuals.widgets.inactive.bg_fill = colors.track;
                    visuals.widgets.inactive.fg_stroke.color = colors.accent;
                    visuals.selection.bg_fill = colors.accent;
                    let response = ui
                        .add_enabled(!self.session.status.busy(), slider)
                        .labelled_by(heading.id)
                        .on_hover_text("Use the arrow keys to adjust the interval when focused.");
                    theme::focus_outline(ui, colors, &response);
                    response.changed()
                })
                .inner;
            if changed {
                self.shared_speed
                    .store(self.speed.to_bits(), Ordering::Relaxed);
            }
            ui.horizontal(|ui| {
                theme::caption(ui, colors, "10 ms · Faster");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::caption(ui, colors, "Slower · 300 ms");
                });
            });
        });
    }

    fn shortcuts(&mut self, ui: &mut egui::Ui, colors: Theme) {
        let mut next = self.preset;
        let mut retry = false;
        theme::panel(ui, colors, |ui| {
            ui.spacing_mut().item_spacing.y = GAP;
            theme::title(ui, "Keyboard shortcuts");
            theme::caption(
                ui,
                colors,
                "Global keys work while your destination window is focused.",
            );
            ui.add_enabled_ui(!self.session.status.busy(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label("Start / stop keys");
                    let (start, stop) = self.preset.names();
                    let combo = egui::ComboBox::from_id_source("shortcut-pair")
                        .width(116.0)
                        .selected_text(format!("{start} / {stop}"))
                        .show_ui(ui, |ui| {
                            for preset in Preset::ALL {
                                let (start, stop) = preset.names();
                                ui.selectable_value(&mut next, preset, format!("{start} / {stop}"));
                            }
                        });
                    let response = combo.response.labelled_by(label.id);
                    theme::focus_outline(ui, colors, &response);
                    if !self.hotkeys.start_available
                        && theme::action(ui, colors, "Retry", false, true).clicked()
                    {
                        retry = true;
                    }
                });
            });
            let (start, stop) = self.preset.names();
            let (text, color) = match (self.hotkeys.start_available, self.hotkeys.stop_available) {
                (true, true) => (format!("{start} and {stop} are registered."), colors.muted),
                (false, true) => (
                    format!("{start} is unavailable. {stop} still stops input."),
                    colors.warning,
                ),
                (_, false) => (
                    format!(
                        "{stop} is unavailable. Use the session buttons or choose another pair."
                    ),
                    colors.warning,
                ),
            };
            ui.label(RichText::new(text).size(theme::SMALL).color(color));
        });
        if next != self.preset || retry {
            // Releasing the OS registrations first makes retry safe for the existing preset.
            self.hotkeys = Hotkeys::default();
            self.preset = next;
            self.hotkeys = Hotkeys::bind(
                next,
                Arc::clone(&self.shared_speed),
                &self.engine_tx,
                ui.ctx(),
            );
            if self.hotkeys.start_available {
                let (start, stop) = next.names();
                self.push_log(format!("Global shortcuts ready ({start} / {stop})."));
            }
        }
    }

    fn appearance(&mut self, ui: &mut egui::Ui, colors: Theme) {
        theme::panel(ui, colors, |ui| {
            ui.spacing_mut().item_spacing.y = GAP;
            theme::title(ui, "Appearance");
            ui.horizontal_wrapped(|ui| {
                ui.label("Color theme");
                for (dark, name) in [(false, "Light"), (true, "Dark")] {
                    if theme::tab(ui, colors, name, self.dark == dark).clicked() {
                        self.dark = dark;
                        Theme::new(dark).apply(ui.ctx(), dark, self.motion);
                    }
                }
            });
            ui.separator();
            let topmost = ui.checkbox(&mut self.topmost, "Always on top");
            theme::focus_outline(ui, colors, &topmost);
            self.apply_window_level |= topmost.changed();
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(event) = self.engine_rx.try_recv() {
            if let Some(message) = self.session.apply(event) {
                self.push_log(message);
            }
        }
        self.draw(ctx);
        if self.apply_window_level {
            self.apply_window_level = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if self.topmost {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            }));
        }
        if matches!(self.session.status, Status::Starting(_)) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Stop dispatch before cancellation so a queued shortcut cannot start a final session.
        self.hotkeys = Hotkeys::default();
        engine::abort_typing();
    }
}

fn start_engine(
    speed: f32,
    mode: StartMode,
    delay: Duration,
    tx: &Sender<EngineEvent>,
    ctx: &egui::Context,
) {
    let notifier = Notifier::new(tx.clone(), {
        let ctx = ctx.clone();
        Arc::new(move || ctx.request_repaint())
    });
    if engine::start_typing(speed, mode, delay, notifier) == StartOutcome::Busy {
        let _ = tx.send(EngineEvent::Log("A session is already active.".into()));
        ctx.request_repaint();
    }
}

#[derive(Clone, Copy)]
enum Mark {
    Clipboard,
    Clock,
    Typing,
    Check,
    Pause,
    Warning,
    Error,
}

fn draw_mark(
    painter: &egui::Painter,
    rect: egui::Rect,
    mark: Mark,
    color: Color32,
    completion: f32,
) {
    let center = rect.center();
    let point = |x, y| center + egui::vec2(x, y);
    let stroke = Stroke::new(1.8_f32, color);
    let line = |x1, y1, x2, y2| painter.line_segment([point(x1, y1), point(x2, y2)], stroke);
    match mark {
        Mark::Clipboard => {
            painter.rect_stroke(
                egui::Rect::from_min_max(point(-7.0, -8.0), point(7.0, 10.0)),
                2.0,
                stroke,
            );
            painter.rect_stroke(
                egui::Rect::from_min_max(point(-3.0, -10.0), point(3.0, -6.0)),
                1.4,
                stroke,
            );
            line(-3.0, -1.0, 3.0, -1.0);
            line(-3.0, 3.5, 3.0, 3.5);
        }
        Mark::Clock => {
            painter.circle_stroke(center, 10.0, stroke);
            line(0.0, -5.0, 0.0, 0.0);
            line(0.0, 0.0, 4.0, 2.0);
        }
        Mark::Typing => {
            painter.rect_stroke(
                egui::Rect::from_min_max(point(-11.0, -7.0), point(11.0, 7.0)),
                3.0,
                stroke,
            );
            for x in [-6.0, -2.0, 2.0, 6.0] {
                painter.circle_filled(point(x, -2.0), 0.95, color);
            }
            line(-4.0, 3.0, 4.0, 3.0);
        }
        Mark::Check => {
            let a = point(-7.0, 0.0);
            let b = point(-2.0, 5.0);
            let c = point(8.0, -5.0);
            let first = (completion * 2.0).min(1.0);
            let second = (completion * 2.0 - 1.0).max(0.0);
            painter.line_segment([a, a.lerp(b, first)], stroke);
            painter.line_segment([b, b.lerp(c, second)], stroke);
            painter.circle_stroke(
                center,
                13.0,
                Stroke::new(1.2_f32, color.gamma_multiply(0.42)),
            );
        }
        Mark::Pause => {
            painter.circle_stroke(center, 10.0, stroke);
            line(-3.0, -4.0, -3.0, 4.0);
            line(3.0, -4.0, 3.0, 4.0);
        }
        Mark::Warning | Mark::Error => {
            painter.circle_stroke(center, 10.0, stroke);
            line(0.0, -5.0, 0.0, 1.0);
            painter.circle_filled(point(0.0, 5.0), 1.1, color);
        }
    }
}

#[cfg(test)]
mod tests;
