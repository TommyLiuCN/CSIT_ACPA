//! CSIT_ACPA-RS — 剪贴板自动打字工具(Rust 重构版)
//!
//! 默认用 F8 向前台窗口逐字符输入剪贴板文本，用 F9 停止。
//! 续打时同时校验文本和目标窗口。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod engine;
mod gui;

use std::sync::Arc;

use eframe::egui;

fn load_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/app_icon.ico");
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    Some(egui::IconData {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("CSIT_ACPA-RS V7 - by 楼sing")
        .with_inner_size([790.0, 640.0])
        .with_min_inner_size([490.0, 500.0]);
    if let Some(icon) = load_icon().map(Arc::new) {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let result = eframe::run_native(
        "CSIT_ACPA-RS",
        options,
        Box::new(|cc| Ok(Box::new(gui::App::new(cc)))),
    );
    // 窗口关闭后: 中止残留输入; 热键随 App drop 自动注销
    engine::abort_typing();
    result
}
