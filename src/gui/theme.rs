//! Theme tokens and reusable native widgets for the workbench.

use std::path::PathBuf;

use eframe::egui::{self, Color32, FontId, RichText, Stroke, Vec2};
use windows::Win32::Foundation::BOOL;
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

pub(super) const OUTER: f32 = 20.0;
pub(super) const SECTION_GAP: f32 = 14.0;
pub(super) const GUTTER: f32 = 16.0;
pub(super) const GAP: f32 = 8.0;
pub(super) const PANEL_RADIUS: f32 = 12.0;
pub(super) const CONTROL_RADIUS: f32 = 7.0;
pub(super) const CONTROL_HEIGHT: f32 = 34.0;
pub(super) const BODY: f32 = 14.0;
pub(super) const SMALL: f32 = 12.0;
pub(super) const SECTION_TITLE: f32 = 16.0;
pub(super) const PAGE_TITLE: f32 = 27.0;
pub(super) const MOTION: f32 = 0.16;

#[derive(Clone, Copy)]
pub(super) struct Theme {
    pub canvas: Color32,
    pub surface: Color32,
    pub subtle: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub track: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_tint: Color32,
    accent_hover: Color32,
    on_accent: Color32,
    pub danger: Color32,
    pub danger_tint: Color32,
    pub warning: Color32,
    pub warning_tint: Color32,
}

impl Theme {
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                canvas: rgb(0x1c1c20),
                surface: rgb(0x25252b),
                subtle: rgb(0x2b2b32),
                hover: rgb(0x35353e),
                border: rgb(0x3c3c47),
                track: rgb(0x51515e),
                text: rgb(0xf4f4f7),
                muted: rgb(0xbbbac7),
                accent: rgb(0xb5aaff),
                accent_tint: rgb(0x393252),
                accent_hover: rgb(0xc8bfff),
                on_accent: rgb(0x24194f),
                danger: rgb(0xffb3b7),
                danger_tint: rgb(0x482f36),
                warning: rgb(0xf5ce8e),
                warning_tint: rgb(0x433829),
            }
        } else {
            Self {
                canvas: rgb(0xf4f4f7),
                surface: Color32::WHITE,
                subtle: rgb(0xf7f7fa),
                hover: rgb(0xeeeef4),
                border: rgb(0xe0e0e9),
                track: rgb(0xdbdbe7),
                text: rgb(0x20212a),
                muted: rgb(0x5c5d6c),
                accent: rgb(0x5945c4),
                accent_tint: rgb(0xefebff),
                accent_hover: rgb(0x4b37ab),
                on_accent: Color32::WHITE,
                danger: rgb(0xa42943),
                danger_tint: rgb(0xffedf0),
                warning: rgb(0x805218),
                warning_tint: rgb(0xfff4de),
            }
        }
    }

    pub fn apply(self, ctx: &egui::Context, dark: bool, motion: f32) {
        let mut visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = self.canvas;
        visuals.window_fill = self.surface;
        visuals.window_stroke = Stroke::new(1.0_f32, self.border);
        visuals.window_rounding = PANEL_RADIUS.into();
        visuals.menu_rounding = CONTROL_RADIUS.into();
        visuals.faint_bg_color = self.subtle;
        visuals.extreme_bg_color = self.track;
        visuals.error_fg_color = self.danger;
        visuals.warn_fg_color = self.warning;
        visuals.hyperlink_color = self.accent;
        visuals.selection.bg_fill = self.accent_tint;
        visuals.selection.stroke = Stroke::new(1.0_f32, self.accent);
        visuals.slider_trailing_fill = true;
        let states = &mut visuals.widgets;
        states.noninteractive.fg_stroke.color = self.text;
        states.noninteractive.bg_stroke.color = self.border;
        states.noninteractive.bg_fill = self.subtle;
        for (state, fill, border) in [
            (&mut states.inactive, self.surface, self.border),
            (&mut states.hovered, self.hover, self.border),
            (&mut states.active, self.accent_tint, self.accent),
            (&mut states.open, self.hover, self.accent),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0_f32, border);
            state.fg_stroke.color = self.text;
            state.rounding = CONTROL_RADIUS.into();
            state.expansion = 0.0;
        }
        ctx.set_visuals(visuals);
        ctx.style_mut(|style| {
            style.animation_time = motion;
            style.spacing.item_spacing = egui::vec2(GAP, GAP);
            style.spacing.button_padding = egui::vec2(12.0, 5.0);
            style.spacing.interact_size.y = CONTROL_HEIGHT;
            for (role, size, family) in [
                (
                    egui::TextStyle::Heading,
                    PAGE_TITLE,
                    egui::FontFamily::Proportional,
                ),
                (egui::TextStyle::Body, BODY, egui::FontFamily::Proportional),
                (
                    egui::TextStyle::Button,
                    BODY,
                    egui::FontFamily::Proportional,
                ),
                (
                    egui::TextStyle::Small,
                    SMALL,
                    egui::FontFamily::Proportional,
                ),
                (
                    egui::TextStyle::Monospace,
                    SMALL,
                    egui::FontFamily::Monospace,
                ),
            ] {
                style.text_styles.insert(role, FontId::new(size, family));
            }
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if dark {
            egui::SystemTheme::Dark
        } else {
            egui::SystemTheme::Light
        }));
    }
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub(super) fn motion_duration() -> f32 {
    let mut enabled = BOOL(1);
    // This read-only setting writes a Win32 BOOL to the supplied pointer.
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if result.is_ok() && !enabled.as_bool() {
        0.0
    } else {
        MOTION
    }
}

pub(super) fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let fonts_dir =
        PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:/Windows".into()))
            .join("Fonts");
    if let Ok(bytes) = std::fs::read(fonts_dir.join("segoeui.ttf")) {
        fonts
            .font_data
            .insert("Segoe UI".into(), egui::FontData::from_owned(bytes));
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "Segoe UI".into());
    }
    for name in [
        "msyh.ttc",
        "msyh.ttf",
        "simhei.ttf",
        "simsun.ttc",
        "deng.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(fonts_dir.join(name)) {
            fonts
                .font_data
                .insert("CJK".into(), egui::FontData::from_owned(bytes));
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push("CJK".into());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
}

pub(super) fn panel(ui: &mut egui::Ui, theme: Theme, contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0_f32, theme.border))
        .rounding(PANEL_RADIUS)
        .inner_margin(egui::Margin::same(GUTTER))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui);
        });
}

pub(super) fn caption(ui: &mut egui::Ui, theme: Theme, text: impl Into<String>) {
    ui.label(RichText::new(text).size(SMALL).color(theme.muted));
}

pub(super) fn title(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.label(RichText::new(text).size(SECTION_TITLE).strong())
}

pub(super) fn focus_outline(ui: &egui::Ui, theme: Theme, response: &egui::Response) {
    if response.has_focus() {
        if response.gained_focus() && !ui.clip_rect().contains_rect(response.rect) {
            response.scroll_to_me(None);
        }
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            CONTROL_RADIUS + 2.0,
            Stroke::new(2.0_f32, theme.accent),
        );
    }
}

pub(super) fn action(
    ui: &mut egui::Ui,
    theme: Theme,
    label: &str,
    primary: bool,
    enabled: bool,
) -> egui::Response {
    ui.scope(|ui| {
        if primary {
            let widgets = &mut ui.visuals_mut().widgets;
            for (state, fill) in [
                (&mut widgets.inactive, theme.accent),
                (&mut widgets.hovered, theme.accent_hover),
                (&mut widgets.active, theme.accent_hover),
            ] {
                state.weak_bg_fill = fill;
                state.bg_stroke = Stroke::NONE;
                state.fg_stroke.color = theme.on_accent;
            }
        }
        let button = egui::Button::new(RichText::new(label).strong())
            .min_size(Vec2::new(0.0, CONTROL_HEIGHT + 3.0));
        let response = ui.add_enabled(enabled, button);
        focus_outline(ui, theme, &response);
        response
    })
    .inner
}

pub(super) fn tab(ui: &mut egui::Ui, theme: Theme, label: &str, selected: bool) -> egui::Response {
    let id = ui.make_persistent_id(("selection", label));
    let value = ui
        .ctx()
        .animate_bool_with_time(id, selected, ui.style().animation_time);
    let background = ui.painter().add(egui::Shape::Noop);
    let response = ui
        .scope(|ui| {
            ui.visuals_mut().selection.bg_fill = Color32::TRANSPARENT;
            ui.visuals_mut().selection.stroke = Stroke::NONE;
            ui.add(
                egui::Button::new(RichText::new(label).strong().color(if selected {
                    theme.accent
                } else {
                    theme.text
                }))
                .selected(selected)
                .frame(false)
                .min_size(egui::vec2(68.0, CONTROL_HEIGHT)),
            )
        })
        .inner;
    let base = if response.hovered() {
        theme.hover
    } else {
        theme.canvas
    };
    let fill = egui::lerp(
        egui::Rgba::from(base)..=egui::Rgba::from(theme.accent_tint),
        value,
    );
    ui.painter().set(
        background,
        egui::Shape::rect_filled(response.rect, CONTROL_RADIUS, Color32::from(fill)),
    );
    if value > 0.0 {
        let bottom = response.rect.bottom() - 4.0;
        let center = response.rect.center().x;
        ui.painter().line_segment(
            [
                egui::pos2(center - 9.0 * value, bottom),
                egui::pos2(center + 9.0 * value, bottom),
            ],
            Stroke::new(2.0_f32, theme.accent),
        );
    }
    focus_outline(ui, theme, &response);
    response
}

pub(super) fn key(ui: &mut egui::Ui, theme: Theme, key: &str, available: bool) {
    egui::Frame::none()
        .fill(theme.subtle)
        .stroke(Stroke::new(1.0_f32, theme.border))
        .rounding(5.0)
        .inner_margin(egui::Margin::symmetric(7.0, 3.0))
        .show(ui, |ui| {
            ui.label(RichText::new(key).monospace().strong().color(if available {
                theme.text
            } else {
                theme.muted
            }));
        });
}
