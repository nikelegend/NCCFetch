#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod ui;
use nccfetch::{bridge, engine};
use anyhow::{Context, Result};
use fs2::FileExt;
use std::fs::{self, OpenOptions};
use std::path::PathBuf;

fn main() {
    if let Err(error) = start() {
        eprintln!("NCCFetch: {error:#}");
        let _ = rfd::MessageDialog::new()
            .set_title("NCCFetch")
            .set_description(format!("Không thể khởi động / Unable to start\n{error:#}"))
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}

fn start() -> Result<()> {
    let base = directories::BaseDirs::new().context("Local application data directory unavailable")?;
    let state_dir = base.data_local_dir().join("NCCFetch");
    fs::create_dir_all(&state_dir)?;
    let instance = OpenOptions::new().create(true).read(true).write(true).truncate(false)
        .open(state_dir.join("instance.lock"))?;
    // One GUI process owns the durable queue; native host writes its inbox independently.
    if instance.try_lock_exclusive().is_err() { return Ok(()); }
    let manager = engine::DownloadManager::new(state_dir.clone())?;
    let download_dir = directories::UserDirs::new()
        .and_then(|d| d.download_dir().map(PathBuf::from))
        .unwrap_or_else(||base.home_dir().join("Downloads"));
    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([810.0, 430.0])
            .with_min_inner_size([700.0, 390.0])
            .with_icon(eframe::egui::IconData { rgba: include_bytes!("../assets/nccfetch.rgba").to_vec(), width: 256, height: 256 })
            .with_title("NCCFetch"),
        persist_window: false,
        ..Default::default()
    };
    let manager_for_app=manager.clone();
    let result = eframe::run_native("NCCFetch", native_options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, manager_for_app, download_dir, state_dir)))));
    manager.shutdown();
    drop(instance);
    result.map_err(|e|anyhow::anyhow!(e.to_string()))
}
