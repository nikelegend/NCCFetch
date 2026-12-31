use crate::engine::{DownloadManager, DownloadSnapshot, Status};
use eframe::egui::{self, Color32, RichText, Stroke};
use serde::{Deserialize, Serialize};
use std::{fs, path::{Path, PathBuf}, process::Command, time::{Duration, Instant}};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Locale { Vi, #[serde(alias = "Zh")] En }
#[derive(Clone, Serialize, Deserialize)]
struct Preferences {
    locale: Locale,
    dark: bool,
    folder: PathBuf,
    connections: usize,
    #[serde(default)]
    speed_limit_kib: u64,
    #[serde(default = "motion_default")]
    motion: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter { All, Active, Paused, Completed, Failed }
#[derive(Clone, Copy, PartialEq, Eq)]
enum Category { All, Documents, Video, Audio, Archives, Images, Software, Other }
#[derive(Clone, Copy)]
enum Action { Pause, Resume, Remove, Reveal, Copy, UpdateUrl }

pub struct App {
    manager: DownloadManager,
    preferences: Preferences,
    settings_dir: PathBuf,
    filter: Filter,
    category: Category,
    url: String,
    search: String,
    message: Option<(String, bool)>,
    remove_confirmation: Option<(String, String)>,
    update_url_dialog: Option<(String, String, String)>,
    last_bridge_check: Instant,
    show_add: bool,
    show_settings: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, manager: DownloadManager, default_download_dir: PathBuf, settings_dir: PathBuf) -> Self {
        let defaults = Preferences { locale: Locale::Vi, dark: false, folder: default_download_dir, connections: 8, speed_limit_kib: 0, motion: true };
        let mut preferences = fs::read(settings_dir.join("settings.json")).ok()
            .and_then(|bytes| serde_json::from_slice::<Preferences>(&bytes).ok()).unwrap_or(defaults);
        preferences.connections = preferences.connections.clamp(1, 16);
        install_fonts(&cc.egui_ctx);
        apply_theme(&cc.egui_ctx, preferences.dark, preferences.motion);
        manager.set_speed_limit((preferences.speed_limit_kib > 0).then_some(preferences.speed_limit_kib));
        Self { manager, preferences, settings_dir, filter: Filter::All, category: Category::All, url: String::new(), search: String::new(), message: None,
            remove_confirmation: None, update_url_dialog: None, show_add: false, show_settings: false, last_bridge_check: Instant::now() - Duration::from_millis(500) }
    }

    fn save_preferences(&mut self) {
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            fs::create_dir_all(&self.settings_dir)?;
            fs::write(self.settings_dir.join("settings.json"), serde_json::to_vec_pretty(&self.preferences)?)?;
            Ok(())
        })();
        if let Err(e) = result {
            self.message = Some((format!("{}: {e}", tr(self.preferences.locale, "Không lưu được cài đặt", "Could not save settings")), true));
        }
    }

    fn add_download(&mut self) {
        let locale = self.preferences.locale;
        let urls: Vec<String> = self.url.lines().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        if urls.is_empty() {
            self.message = Some((tr(locale, "Hãy nhập ít nhất một đường dẫn HTTP hoặc HTTPS.", "Enter at least one HTTP or HTTPS download link.").into(), true));
            return;
        }
        let mut accepted = 0;
        let mut failures = Vec::new();
        let mut errors = Vec::new();
        for (index, url) in urls.into_iter().enumerate() {
            match self.manager.add(url.clone(), self.preferences.folder.clone(), self.preferences.connections) {
                Ok(_) => accepted += 1,
                Err(e) => {
                    failures.push(url);
                    if errors.len() < 5 { errors.push(format!("{} {}: {e}", tr(locale, "Liên kết", "Link"), index + 1)); }
                }
            }
        }
        self.url = failures.join("\n");
        if accepted > 0 { self.filter = Filter::All; self.category = Category::All; }
        let mut text = format!("{}: {} · {}: {}",
            tr(locale, "Đã thêm", "Added"), accepted, tr(locale, "Không hợp lệ", "Invalid"), failures.len());
        if !errors.is_empty() { text.push_str(&format!("\n{}", errors.join("\n"))); }
        if failures.len() > errors.len() { text.push_str(&format!("\n+ {} {}", failures.len() - errors.len(), tr(locale, "lỗi khác", "more errors"))); }
        self.message = Some((text, !failures.is_empty()));
    }

    fn batch_action(&mut self, jobs: &[DownloadSnapshot], pause: bool) {
        let locale = self.preferences.locale;
        let mut accepted = 0;
        let mut failures = 0;
        let mut first_error = None;
        for job in jobs {
            let result = if pause && matches!(job.status, Status::Queued | Status::Probing | Status::Downloading) {
                self.manager.pause(&job.id)
            } else if !pause && matches!(job.status, Status::Paused | Status::Failed) {
                self.manager.resume(&job.id)
            } else { continue; };
            match result {
                Ok(_) => accepted += 1,
                Err(e) => { failures += 1; if first_error.is_none() { first_error = Some(e.to_string()); } }
            }
        }
        let mut text = format!("{}: {accepted} · {}: {failures}", if pause { tr(locale, "Đã tạm dừng", "Paused") } else { tr(locale, "Đã tiếp tục", "Resumed") }, tr(locale, "Lỗi", "Failed"));
        if let Some(error) = first_error { text.push_str(&format!(": {error}")); }
        self.message = Some((text, failures != 0));
    }

    fn handle_action(&mut self, ctx: &egui::Context, action: Action, job: &DownloadSnapshot) {
        let locale = self.preferences.locale;
        let result = match action {
            Action::Pause => self.manager.pause(&job.id).map_err(|e| e.to_string()),
            Action::Resume => self.manager.resume(&job.id).map_err(|e| e.to_string()),
            Action::Remove => {
                self.remove_confirmation = Some((job.id.clone(), job.filename.clone()));
                return;
            }
            Action::UpdateUrl => {
                self.update_url_dialog = Some((job.id.clone(), job.filename.clone(), job.url.clone()));
                return;
            }
            Action::Reveal => reveal(&job.destination),
            Action::Copy => {
                ctx.copy_text(job.url.clone());
                self.message = Some((tr(locale, "Đã sao chép liên kết.", "Download link copied.").into(), false));
                return;
            }
        };
        if let Err(e) = result {
            self.message = Some((format!("{}: {e}", tr(locale, "Không thực hiện được thao tác", "Could not complete action")), true));
        }
    }
}

impl App {
    fn render(&mut self, ctx: &egui::Context) {
        let locale = self.preferences.locale;
        let dark = self.preferences.dark;
        let colors = Palette::new(dark);
        if self.last_bridge_check.elapsed() >= Duration::from_millis(500) {
            self.last_bridge_check = Instant::now();
            let errors = crate::bridge::drain_inbox(&self.settings_dir, &self.manager, &self.preferences.folder, self.preferences.connections);
            if let Some(error) = errors.first() {
                self.message = Some((format!("{}: {error}", tr(locale, "Không thể nhận tác vụ từ trình duyệt", "Could not receive browser task")), true));
            }
        }
        let jobs = self.manager.items();
        let active = jobs.iter().filter(|j| is_active(j.status)).count();
        let completed = jobs.iter().filter(|j| j.status == Status::Completed).count();
        let speed: f64 = jobs.iter().filter(|j| j.status == Status::Downloading).map(|j| j.speed_bps.max(0.0)).sum();

        let compact = ctx.screen_rect().width() < 820.0;
        // Finder-style navigation: persistent, compact and separated from content.
        egui::SidePanel::left("navigation").exact_width(if compact { 172.0 } else { 218.0 }).resizable(false)
            .frame(egui::Frame::new().fill(colors.sidebar).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    brand_mark(ui, 38.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("NCCFetch").size(20.0).strong().color(colors.text));
                        ui.label(RichText::new("NCC Labs").size(11.0).color(colors.muted));
                    });
                });
                ui.add_space(24.0);
                let nav_height = (ui.available_height() - 100.0).max(60.0);
                egui::ScrollArea::vertical().id_salt("nav_scroll").max_height(nav_height).auto_shrink([false, true]).show(ui, |ui| {
                ui.label(RichText::new(tr(locale, "THƯ VIỆN", "LIBRARY")).size(11.0).strong().color(colors.muted));
                ui.add_space(8.0);
                for (filter, glyph) in [(Filter::All, "tray"), (Filter::Active, "down"),
                    (Filter::Paused, "pause"), (Filter::Completed, "check"), (Filter::Failed, "alert")] {
                    let count = jobs.iter().filter(|j| matches_filter(filter, j.status)).count();
                    if nav_row(ui, &colors, glyph, filter_name(locale, filter), Some(count), self.filter == filter) {
                        self.filter = filter; self.category = Category::All;
                    }
                }
                ui.add_space(24.0);
                ui.label(RichText::new(tr(locale, "LOẠI TỆP", "FILE TYPES")).size(11.0).strong().color(colors.muted));
                ui.add_space(8.0);
                for (category, glyph) in [(Category::Documents, "file"), (Category::Video, "video"),
                    (Category::Audio, "audio"), (Category::Archives, "archive"), (Category::Images, "image"),
                    (Category::Software, "app"), (Category::Other, "other")] {
                    let count = jobs.iter().filter(|j| classify(&j.filename) == category).count();
                    if nav_row(ui, &colors, glyph, category_name(locale, category), Some(count), self.category == category) {
                        self.category = if self.category == category { Category::All } else { category };
                        self.filter = Filter::All;
                    }
                }
                });
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.add_space(4.0);
                    ui.label(RichText::new("NCCFetch 0.2 · Windows").size(10.0).color(colors.muted));
                    ui.add_space(6.0);
                    if nav_row(ui, &colors, "settings", tr(locale, "Cài đặt", "Settings"), None, self.show_settings) {
                        self.show_settings = true;
                    }
                    if nav_row(ui, &colors, "folder", tr(locale, "Mở thư mục", "Open folder"), None, false) {
                        if let Err(e) = reveal(&self.preferences.folder) {
                            self.message = Some((format!("{}: {e}", tr(locale, "Không thể mở thư mục", "Could not open folder")), true));
                        }
                    }
                });
            });

        egui::TopBottomPanel::bottom("statusbar")
            .frame(egui::Frame::new().fill(colors.panel).stroke(Stroke::new(1.0, colors.border)).inner_margin(egui::Margin::symmetric(18, 8)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").size(10.0).color(if active > 0 { colors.blue } else { colors.green }));
                    ui.label(RichText::new(if active > 0 { tr(locale, "Đang hoạt động", "Active") } else { tr(locale, "Sẵn sàng", "Ready") }).size(12.0).color(colors.muted));
                    ui.separator();
                    ui.label(RichText::new(format!("{} {}", jobs.len(), tr(locale, "tác vụ", "items"))).size(12.0).color(colors.muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("↓ {}/s", format_bytes(speed as u64))).size(12.0).strong().color(colors.blue));
                    });
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(colors.background).inner_margin(egui::Margin::same(if compact { 16 } else { 28 }))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(tr(locale, "Tệp tải xuống", "Downloads")).size(28.0).strong().color(colors.text));
                    ui.label(RichText::new(tr(locale, "Quản lý mọi lượt tải trong một nơi.", "All your transfers, in one place.")).size(13.0).color(colors.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary(ui, &colors, tr(locale, "+  Tải mới", "+  New download")) { self.show_add = true; }
                });
            });
            ui.add_space(24.0);
            ui.columns(3, |cols| {
                metric(&mut cols[0], &colors, tr(locale, "Tốc độ tải", "Download speed"), &format!("{}/s", format_bytes(speed as u64)), colors.blue, "down");
                metric(&mut cols[1], &colors, tr(locale, "Đang hoạt động", "Active transfers"), &active.to_string(), colors.text, "tray");
                metric(&mut cols[2], &colors, tr(locale, "Hoàn tất", "Completed"), &completed.to_string(), colors.green, "check");
            });
            ui.add_space(22.0);
            if let Some((text, error)) = self.message.clone() {
                egui::Frame::new().fill(if error { colors.red.gamma_multiply(0.10) } else { colors.selected })
                    .corner_radius(8.0).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(text).color(if error { colors.red } else { colors.text }).size(13.0));
                        if ui.small_button("×").clicked() { self.message = None; }
                    });
                });
                ui.add_space(12.0);
            }
            let section = if self.category == Category::All { filter_name(locale, self.filter) } else { category_name(locale, self.category) };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(section).size(18.0).strong().color(colors.text));
                if self.category != Category::All && ui.small_button("×").clicked() { self.category = Category::All; }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_sized([if compact { 130.0 } else { 184.0 }, 31.0], egui::TextEdit::singleline(&mut self.search)
                        .hint_text(tr(locale, "Tìm kiếm…", "Search…")));
                });
            });
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(jobs.iter().any(|j| matches!(j.status, Status::Queued | Status::Probing | Status::Downloading)), egui::Button::new(tr(locale, "Tạm dừng tất cả", "Pause all"))).clicked() { self.batch_action(&jobs, true); }
                if ui.add_enabled(jobs.iter().any(|j| matches!(j.status, Status::Paused | Status::Failed)), egui::Button::new(tr(locale, "Tiếp tục tất cả", "Resume all"))).clicked() { self.batch_action(&jobs, false); }
            });
            ui.add_space(14.0);
            let search = self.search.to_lowercase();
            let visible: Vec<_> = jobs.iter().filter(|job| matches_filter(self.filter, job.status) &&
                (self.category == Category::All || classify(&job.filename) == self.category) &&
                (search.is_empty() || job.filename.to_lowercase().contains(&search) || job.url.to_lowercase().contains(&search))).collect();
            if visible.is_empty() {
                card(&colors).show(ui, |ui| {
                    let h = (ui.available_height() - 30.0).max(165.0);
                    ui.set_min_size(egui::vec2((ui.available_width()).max(20.0), h));
                    ui.vertical_centered(|ui| {
                        ui.add_space((h - 188.0).max(12.0) / 2.0);
                        let (r, _) = ui.allocate_exact_size(egui::vec2(64.0, 64.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 20.0, colors.selected);
                        draw_glyph(ui.painter(), r.center(), "down", colors.blue, 23.0);
                        ui.add_space(15.0);
                        ui.label(RichText::new(if jobs.is_empty() { tr(locale, "Chưa có lượt tải nào", "No downloads yet") } else { tr(locale, "Không tìm thấy kết quả", "No matching downloads") }).size(18.0).strong().color(colors.text));
                        ui.label(RichText::new(if jobs.is_empty() { tr(locale, "Dán liên kết để bắt đầu tải tệp đầu tiên.", "Paste a link to start your first download.") } else { tr(locale, "Thử bộ lọc hoặc từ khóa khác.", "Try a different filter or search term.") }).size(13.0).color(colors.muted));
                        ui.add_space(14.0);
                        if primary(ui, &colors, tr(locale, "+  Thêm liên kết", "+  Add a link")) { self.show_add = true; }
                    });
                });
            } else {
                egui::ScrollArea::vertical().id_salt("main_scroll").auto_shrink([false, false]).show(ui, |ui| {
                    for job in visible {
                        ui.push_id(&job.id, |ui| {
                            if let Some(action) = job_card(ui, &colors, locale, job) { self.handle_action(ctx, action, job); }
                        });
                        ui.add_space(8.0);
                    }
                });
            }
        });

        if self.show_add {
            let mut open = true;
            egui::Window::new(tr(locale, "Thêm tải xuống", "New download"))
                .open(&mut open).collapsible(false).resizable(false).default_width(460.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    ui.label(RichText::new(tr(locale, "Liên kết HTTP hoặc HTTPS", "HTTP or HTTPS links")).strong().size(14.0));
                    ui.label(RichText::new(tr(locale, "Một URL mỗi dòng nếu muốn tải nhiều tệp.", "One URL per line for batch downloads.")).size(12.0).color(colors.muted));
                    ui.add_space(8.0);
                    ui.add(egui::TextEdit::multiline(&mut self.url).desired_rows(4).desired_width(440.0).hint_text("https://…"));
                    ui.add_space(12.0);
                    ui.label(RichText::new(tr(locale, "Lưu vào", "Save to")).strong().size(12.0));
                    ui.horizontal(|ui| {
                        let folder_text = self.preferences.folder.display().to_string();
                        ui.add_sized([280.0, 26.0], egui::Label::new(RichText::new(&folder_text).size(12.0).color(colors.muted)).truncate()).on_hover_text(folder_text);
                        if ui.button(tr(locale, "Thay đổi…", "Change…")).clicked() {
                            if let Some(path) = rfd::FileDialog::new().set_directory(&self.preferences.folder).pick_folder() {
                                self.preferences.folder = path; self.save_preferences();
                            }
                        }
                    });
                    ui.add_space(18.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary(ui, &colors, tr(locale, "Bắt đầu tải", "Start download")) {
                            self.add_download(); if self.url.is_empty() { self.show_add = false; }
                        }
                        if ui.button(tr(locale, "Hủy", "Cancel")).clicked() { self.show_add = false; }
                    });
                });
            if !open { self.show_add = false; }
        }

        if self.show_settings {
            let mut open = true;
            egui::Window::new(tr(locale, "Cài đặt NCCFetch", "NCCFetch settings"))
                .open(&mut open).collapsible(false).resizable(false).default_width(410.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    ui.label(RichText::new(tr(locale, "Giao diện", "Appearance")).size(16.0).strong());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(tr(locale, "Ngôn ngữ", "Language"));
                        let before = self.preferences.locale;
                        egui::ComboBox::from_id_salt("language").selected_text(match before { Locale::Vi => "Tiếng Việt", Locale::En => "English" }).width(130.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.preferences.locale, Locale::Vi, "Tiếng Việt");
                            ui.selectable_value(&mut self.preferences.locale, Locale::En, "English");
                        });
                        if before != self.preferences.locale { self.save_preferences(); }
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr(locale, "Chế độ", "Theme"));
                        let before = self.preferences.dark;
                        ui.selectable_value(&mut self.preferences.dark, false, tr(locale, "Sáng", "Light"));
                        ui.selectable_value(&mut self.preferences.dark, true, tr(locale, "Tối", "Dark"));
                        if before != self.preferences.dark { apply_theme(ctx, self.preferences.dark, self.preferences.motion); self.save_preferences(); }
                    });
                    if ui.checkbox(&mut self.preferences.motion, tr(locale, "Hiệu ứng chuyển động mượt", "Smooth motion")).changed() {
                        apply_theme(ctx, self.preferences.dark, self.preferences.motion); self.save_preferences();
                    }
                    ui.add_space(15.0); ui.separator(); ui.add_space(10.0);
                    ui.label(RichText::new(tr(locale, "Hiệu suất tải", "Transfer performance")).size(16.0).strong());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(tr(locale, "Kết nối mỗi tệp", "Connections per file"));
                        let previous = self.preferences.connections;
                        egui::ComboBox::from_id_salt("connection_count").selected_text(previous.to_string()).width(62.0).show_ui(ui, |ui| {
                            for count in 1..=16 { ui.selectable_value(&mut self.preferences.connections, count, count.to_string()); }
                        });
                        if previous != self.preferences.connections { self.save_preferences(); }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr(locale, "Giới hạn tốc độ", "Speed limit"));
                        let before = self.preferences.speed_limit_kib;
                        ui.add(egui::DragValue::new(&mut self.preferences.speed_limit_kib).range(0..=1_048_576).speed(64).suffix(" KiB/s"));
                        if before != self.preferences.speed_limit_kib {
                            self.manager.set_speed_limit((self.preferences.speed_limit_kib > 0).then_some(self.preferences.speed_limit_kib)); self.save_preferences();
                        }
                    });
                    ui.label(RichText::new(tr(locale, "0 = không giới hạn. Số kết nối phụ thuộc máy chủ.", "0 = unlimited. Connection count depends on server support.")).size(12.0).color(colors.muted));
                    ui.add_space(16.0);
                    ui.label(RichText::new("Chrome · Edge").size(14.0).strong());
                    ui.label(RichText::new(tr(locale, "Cài tiện ích đi kèm để gửi liên kết trực tiếp vào NCCFetch.", "Install the included extension to send links directly to NCCFetch.")).size(12.0).color(colors.muted));
                    ui.add_space(12.0);
                    if primary(ui, &colors, tr(locale, "Xong", "Done")) { self.show_settings = false; }
                });
            if !open { self.show_settings = false; }
        }
        if let Some((id, filename)) = self.remove_confirmation.clone() {
            let mut close = false;
            let mut confirm = false;
            egui::Window::new(tr(locale, "Xóa tác vụ tải", "Remove download"))
                .collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(340.0);
                    ui.label(RichText::new(filename).strong());
                    ui.add_space(6.0);
                    ui.label(tr(locale, "Xóa khỏi danh sách tải? Tệp đã tải hoàn tất sẽ được giữ nguyên.", "Remove this download from the list? Completed files will be kept."));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr(locale, "Hủy", "Cancel")).clicked() { close = true; }
                        if ui.button(RichText::new(tr(locale, "Xóa tác vụ", "Remove")).color(colors.red)).clicked() { confirm = true; close = true; }
                    });
                });
            if confirm {
                if let Err(e) = self.manager.remove(&id) {
                    self.message = Some((format!("{}: {e}", tr(locale, "Không thể xóa tác vụ", "Could not remove download")), true));
                }
            }
            if close { self.remove_confirmation = None; }
        }

        if let Some((id, filename, mut url)) = self.update_url_dialog.take() {
            let mut close = false;
            let mut submit = false;
            egui::Window::new(tr(locale, "Cập nhật liên kết tải", "Update download link"))
                .collapsible(false).resizable(true).default_width(440.0).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(RichText::new(&filename).strong());
                    ui.label(tr(locale, "Dùng liên kết mới khi URL cũ hết hạn. Dữ liệu đã tải chỉ được giữ nếu máy chủ xác nhận cùng một tệp.", "Use a fresh URL when the original expires. Existing bytes are kept only when the server confirms the same file."));
                    ui.add(egui::TextEdit::singleline(&mut url).desired_width(f32::INFINITY).hint_text("https://..."));
                    ui.horizontal(|ui| {
                        if ui.button(tr(locale, "Hủy", "Cancel")).clicked() { close = true; }
                        if ui.button(tr(locale, "Lưu liên kết", "Save link")).clicked() { submit = true; }
                    });
                });
            if submit {
                match self.manager.update_url(&id, url.trim().to_string()) {
                    Ok(_) => {
                        self.message = Some((tr(locale, "Đã cập nhật liên kết. Chọn Tiếp tục để tải.", "Link updated. Select Resume to download.").into(), false));
                        close = true;
                    }
                    Err(e) => self.message = Some((format!("{}: {e}", tr(locale, "Không thể cập nhật liên kết", "Could not update link")), true)),
                }
            }
            if !close { self.update_url_dialog = Some((id, filename, url)); }
        }
        ctx.request_repaint_after(if active > 0 { Duration::from_millis(125) } else { Duration::from_millis(500) });
    }

}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) { self.render(ctx); }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) { self.manager.shutdown(); }
}

fn tr(locale: Locale, vi: &'static str, en: &'static str) -> &'static str {
    match locale { Locale::Vi => vi, Locale::En => en }
}
fn is_active(status: Status) -> bool {
    matches!(status, Status::Queued | Status::Probing | Status::Downloading | Status::Pausing)
}
fn matches_filter(filter: Filter, status: Status) -> bool {
    match filter { Filter::All => true, Filter::Active => is_active(status), Filter::Paused => status == Status::Paused,
        Filter::Completed => status == Status::Completed, Filter::Failed => status == Status::Failed }
}
fn filter_name(locale: Locale, filter: Filter) -> &'static str {
    match filter {
        Filter::All => tr(locale, "Tất cả", "All downloads"), Filter::Active => tr(locale, "Đang tải", "Downloading"),
        Filter::Paused => tr(locale, "Tạm dừng", "Paused"), Filter::Completed => tr(locale, "Hoàn tất", "Completed"),
        Filter::Failed => tr(locale, "Lỗi tải", "Failed"),
    }
}
fn category_name(locale: Locale, category: Category) -> &'static str {
    match category {
        Category::All => tr(locale, "Mọi loại tệp", "All file types"),
        Category::Documents => tr(locale, "Tài liệu", "Documents"),
        Category::Video => tr(locale, "Video", "Video"),
        Category::Audio => tr(locale, "Âm thanh", "Audio"),
        Category::Archives => tr(locale, "Tệp nén", "Archives"),
        Category::Images => tr(locale, "Hình ảnh", "Images"),
        Category::Software => tr(locale, "Phần mềm", "Software"),
        Category::Other => tr(locale, "Khác", "Other"),
    }
}
fn classify(filename: &str) -> Category {
    let ext = Path::new(filename).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "csv" | "epub" | "odt" => Category::Documents,
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "wmv" => Category::Video,
        "mp3" | "m4a" | "flac" | "ogg" | "wav" | "aac" | "opus" => Category::Audio,
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" => Category::Archives,
        "jpeg" | "jpg" | "png" | "webp" | "gif" | "svg" | "tiff" | "bmp" | "avif" => Category::Images,
        "exe" | "msi" | "msix" | "apk" | "dmg" | "deb" | "rpm" | "iso" => Category::Software,
        _ => Category::Other,
    }
}
fn status_name(locale: Locale, status: Status) -> &'static str {
    match status {
        Status::Queued => tr(locale, "Đang chờ", "Queued"), Status::Probing => tr(locale, "Đang kiểm tra", "Checking"),
        Status::Downloading => tr(locale, "Đang tải", "Downloading"), Status::Pausing => tr(locale, "Đang tạm dừng", "Pausing"),
        Status::Paused => tr(locale, "Tạm dừng", "Paused"), Status::Completed => tr(locale, "Hoàn tất", "Completed"),
        Status::Failed => tr(locale, "Thất bại", "Failed"),
    }
}


struct Palette {
    background: Color32, sidebar: Color32, panel: Color32, text: Color32, muted: Color32, border: Color32,
    blue: Color32, green: Color32, red: Color32, selected: Color32, hover: Color32,
}
impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self { background: Color32::from_rgb(19, 22, 29), sidebar: Color32::from_rgb(25, 29, 37), panel: Color32::from_rgb(32, 37, 47),
                text: Color32::from_rgb(235, 240, 250), muted: Color32::from_rgb(147, 159, 178), border: Color32::from_rgb(47, 54, 66),
                blue: Color32::from_rgb(101, 155, 255), green: Color32::from_rgb(73, 199, 147), red: Color32::from_rgb(255, 121, 130),
                selected: Color32::from_rgb(39, 56, 86), hover: Color32::from_rgb(38, 44, 56) }
        } else {
            Self { background: Color32::from_rgb(247, 248, 251), sidebar: Color32::from_rgb(237, 240, 246), panel: Color32::WHITE,
                text: Color32::from_rgb(25, 35, 53), muted: Color32::from_rgb(99, 113, 133), border: Color32::from_rgb(226, 231, 238),
                blue: Color32::from_rgb(35, 100, 225), green: Color32::from_rgb(13, 136, 93), red: Color32::from_rgb(205, 64, 79),
                selected: Color32::from_rgb(218, 231, 255), hover: Color32::from_rgb(228, 234, 244) }
        }
    }
}

fn draw_glyph(p: &egui::Painter, c: egui::Pos2, glyph: &str, color: Color32, size: f32) {
    let at = |x: f32, y: f32| c + egui::vec2(x * size, y * size);
    let stroke = Stroke::new((size * 0.10).max(1.5), color);
    let line = |a: (f32, f32), b: (f32, f32)| { p.line_segment([at(a.0,a.1), at(b.0,b.1)], stroke); };
    let outline = |w: f32, h: f32| { p.rect_stroke(egui::Rect::from_center_size(c, egui::vec2(w * size, h * size)), 2.0, stroke, egui::StrokeKind::Inside); };
    match glyph {
        "down" => { line((0.0,-0.42),(0.0,0.15)); line((-0.27,-0.08),(0.0,0.19)); line((0.0,0.19),(0.27,-0.08)); line((-0.4,0.32),(0.4,0.32)); }
        "check" => { p.circle_stroke(c, size * 0.43, stroke); line((-0.21,0.0),(-0.05,0.17)); line((-0.05,0.17),(0.25,-0.17)); }
        "pause" => { line((-0.15,-0.31),(-0.15,0.31)); line((0.15,-0.31),(0.15,0.31)); }
        "alert" => { p.circle_stroke(c,size*0.43,stroke); line((0.0,-0.22),(0.0,0.08)); p.circle_filled(at(0.0,0.23),size*0.05,color); }
        "tray" => { outline(0.9,0.65); line((-0.42,0.02),(-0.18,0.02)); line((-0.18,0.02),(-0.12,0.13)); line((-0.12,0.13),(0.12,0.13)); line((0.12,0.13),(0.18,0.02)); line((0.18,0.02),(0.42,0.02)); }
        "folder" => { outline(0.92,0.62); line((-0.44,-0.34),(-0.44,-0.43)); line((-0.44,-0.43),(-0.06,-0.43)); line((-0.06,-0.43),(0.08,-0.31)); }
        "file" => { outline(0.64,0.84); line((-0.17,-0.12),(0.15,-0.12)); line((-0.17,0.07),(0.15,0.07)); line((-0.17,0.24),(0.08,0.24)); }
        "video" => { outline(0.92,0.66); line((-0.12,-0.19),(-0.12,0.19)); line((-0.12,0.19),(0.21,0.0)); line((0.21,0.0),(-0.12,-0.19)); }
        "audio" => { line((0.1,-0.38),(0.1,0.17)); line((0.1,-0.38),(0.35,-0.23)); p.circle_filled(at(-0.05,0.18),size*0.16,color); }
        "archive" => { outline(0.88,0.78); line((-0.43,-0.18),(0.43,-0.18)); line((-0.13,0.02),(0.13,0.02)); }
        "image" => { outline(0.9,0.74); p.circle_filled(at(-0.15,-0.13),size*0.08,color); line((-0.35,0.25),(0.02,-0.06)); line((0.02,-0.06),(0.35,0.25)); }
        "app" => { outline(0.8,0.8); line((-0.24,-0.10),(0.24,-0.10)); line((0.0,-0.1),(0.0,0.25)); }
        "settings" => { p.circle_stroke(c,size*0.26,stroke); for i in 0..8 { let r = i as f32 * std::f32::consts::FRAC_PI_4; let d = egui::vec2(r.cos(),r.sin()); p.line_segment([c+d*size*0.27,c+d*size*0.44],stroke); } }
        _ => { for x in [-0.25,0.0,0.25] { p.circle_filled(at(x,0.0),size*0.065,color); } }
    }
}
fn brand_mark(ui: &mut egui::Ui, size: f32) {
    let (r,_) = ui.allocate_exact_size(egui::vec2(size,size),egui::Sense::hover());
    ui.painter().rect_filled(r, size*0.25, Color32::from_rgb(41,100,225));
    draw_glyph(ui.painter(),r.center(),"down",Color32::WHITE,size*0.57);
}
fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let channel = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(channel(a.r(), b.r()), channel(a.g(), b.g()), channel(a.b(), b.b()))
}
fn ease_out(t: f32) -> f32 { 1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3) }
fn motion_factor(ui: &egui::Ui, id: egui::Id, target: bool) -> f32 {
    let duration = ui.style().animation_time;
    if duration <= 0.0 { if target { 1.0 } else { 0.0 } }
    else { ease_out(ui.ctx().animate_bool_with_time(id, target, duration)) }
}
fn nav_row(ui: &mut egui::Ui, colors: &Palette, glyph: &str, label: &str, count: Option<usize>, selected: bool) -> bool {
    let (r,response) = ui.allocate_exact_size(egui::vec2(ui.available_width(),30.0),egui::Sense::click());
    let hover = motion_factor(ui, response.id.with("hover"), response.hovered());
    let active = motion_factor(ui, response.id.with("active"), selected);
    let pressed = motion_factor(ui, response.id.with("press"), response.is_pointer_button_down_on());
    // Keep the hit target fixed; only the visual pill and glyph move.
    let inset = 1.8 * pressed;
    let pill = r.shrink(inset);
    let background = mix_color(mix_color(colors.sidebar, colors.hover, hover), colors.selected, active);
    if hover > 0.001 || active > 0.001 { ui.painter().rect_filled(pill, 8.0 + 3.0*hover, background); }
    if active > 0.001 {
        let marker = egui::Rect::from_center_size(egui::pos2(r.left()+2.0,r.center().y),egui::vec2(3.0,18.0*active));
        ui.painter().rect_filled(marker,1.5,colors.blue);
    }
    let accent=mix_color(colors.muted, colors.blue, active.max(hover*0.30));
    draw_glyph(ui.painter(),egui::pos2(r.left()+16.0,r.center().y-0.8*hover),glyph,accent,15.5+1.5*hover-1.2*pressed);
    let text_color=mix_color(colors.text, colors.blue,active);
    ui.painter().text(egui::pos2(r.left()+32.0,r.center().y),egui::Align2::LEFT_CENTER,label,egui::FontId::proportional(13.0),text_color);
    if let Some(count)=count {
        if count>0 { ui.painter().text(egui::pos2(r.right()-10.0,r.center().y),egui::Align2::RIGHT_CENTER,count.to_string(),egui::FontId::proportional(11.0),accent); }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}
fn primary(ui: &mut egui::Ui, colors: &Palette, label: &str) -> bool {
    ui.add_sized([118.0,38.0],egui::Button::new(RichText::new(label).size(13.0).strong().color(Color32::WHITE))
        .fill(colors.blue).stroke(Stroke::NONE).corner_radius(9.0)).clicked()
}
fn card(colors: &Palette) -> egui::Frame {
    egui::Frame::new().fill(colors.panel).stroke(Stroke::new(1.0_f32, colors.border))
        .corner_radius(14.0).inner_margin(egui::Margin::same(16))
}
fn metric(ui: &mut egui::Ui, colors: &Palette, name: &str, value: &str, accent: Color32, glyph: &str) {
    let width = ui.available_width();
    card(colors).show(ui, |ui| {
        ui.set_min_width((width - 34.0).max(32.0));
        ui.horizontal(|ui| {
            let (r,_) = ui.allocate_exact_size(egui::vec2(27.0,27.0),egui::Sense::hover());
            ui.painter().rect_filled(r,8.0,colors.selected);
            draw_glyph(ui.painter(),r.center(),glyph,colors.blue,15.0);
            ui.add(egui::Label::new(RichText::new(name).size(12.0).color(colors.muted)).truncate());
        });
        ui.add_space(8.0);
        ui.add(egui::Label::new(RichText::new(value).size(if width < 160.0 { 17.0 } else { 24.0 }).strong().color(accent)).truncate());
    });
}
fn job_card(ui: &mut egui::Ui, colors: &Palette, locale: Locale, job: &DownloadSnapshot) -> Option<Action> {
    let mut action = None;
    let percent = if job.status == Status::Completed { 1.0 } else if let Some(total) = job.total {
        if total == 0 { 0.0 } else { (job.downloaded as f64 / total as f64).clamp(0.0, 1.0) as f32 }
    } else { 0.0 };
    let badge = match job.status { Status::Completed => colors.green, Status::Failed => colors.red,
        Status::Downloading | Status::Probing => colors.blue, _ => colors.muted };
    card(colors).show(ui, |ui| {
        ui.set_min_width((ui.available_width()).max(0.0));
        ui.horizontal(|ui| {
            let display = if job.filename.is_empty() { job.url.as_str() } else { job.filename.as_str() };
            let (r,_) = ui.allocate_exact_size(egui::vec2(38.0,38.0),egui::Sense::hover());
            ui.painter().rect_filled(r,10.0,colors.selected);
            draw_glyph(ui.painter(),r.center(),"file",badge,22.0);
            let width = (ui.available_width() - 110.0).max(40.0);
            ui.add_sized([width, 24.0], egui::Label::new(RichText::new(display).strong().size(15.0)).truncate()).on_hover_text(display);
            ui.label(RichText::new(status_name(locale, job.status)).size(12.0).strong().color(badge));
        });
        ui.add(egui::Label::new(RichText::new(&job.url).size(11.0).color(colors.muted)).truncate()).on_hover_text(&job.url);
        ui.add_space(8.0);
        let progress_text = if job.total.is_some() || job.status == Status::Completed { format!("{:.1}%", percent * 100.0) } else { tr(locale, "Chưa biết kích thước", "Unknown size").into() };
        ui.horizontal(|ui| { ui.label(RichText::new(progress_text).size(12.0).strong().color(badge)); });
        let smooth = if ui.style().animation_time > 0.0 && job.status == Status::Downloading {
            ui.ctx().animate_value_with_time(ui.id().with("progress"), percent, 0.20).clamp(0.0, 1.0)
        } else { percent };
        ui.add(egui::ProgressBar::new(smooth).fill(badge).desired_width(ui.available_width()).desired_height(6.0));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let amount = match job.total { Some(total) => format!("{} / {}", format_bytes(job.downloaded), format_bytes(total)), None => format_bytes(job.downloaded) };
            ui.label(RichText::new(amount).size(12.0).color(colors.muted));
            if job.status == Status::Downloading {
                ui.separator();
                ui.label(RichText::new(format!("{}/s", format_bytes(job.speed_bps.max(0.0) as u64))).size(12.0).strong().color(colors.blue));
                if let Some(total) = job.total {
                    if job.speed_bps > 0.0 { ui.label(RichText::new(format!("ETA {}", format_eta((total.saturating_sub(job.downloaded) as f64 / job.speed_bps) as u64))).size(12.0).color(colors.muted)); }
                }
            }
            if job.segments > 0 {
                ui.separator();
                ui.label(RichText::new(format!("{} {}", job.segments, tr(locale, "kết nối", "connections"))).size(12.0).color(colors.muted));
            }
        });
        if let Some(error) = &job.error {
            ui.label(RichText::new(error).color(colors.red).size(12.0));
        }
        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            if matches!(job.status, Status::Downloading | Status::Queued | Status::Probing) &&
                ui.button(tr(locale, "Tạm dừng", "Pause")).clicked() { action = Some(Action::Pause); }
            if matches!(job.status, Status::Paused | Status::Failed) {
                if ui.button(tr(locale, "Tiếp tục", "Resume")).clicked() { action = Some(Action::Resume); }
                if ui.button(tr(locale, "Đổi liên kết", "Update link")).clicked() { action = Some(Action::UpdateUrl); }
            }
            if job.status == Status::Completed &&
                ui.button(tr(locale, "Hiện trong thư mục", "Show in folder")).clicked() { action = Some(Action::Reveal); }
            ui.menu_button("⋯", |ui| {
                if ui.button(tr(locale, "Sao chép URL", "Copy URL")).clicked() { action = Some(Action::Copy); ui.close_menu(); }
                if ui.button(RichText::new(tr(locale, "Xóa", "Remove")).color(colors.red)).clicked() { action = Some(Action::Remove); ui.close_menu(); }
            });
        });
    });
    action
}
fn format_bytes(bytes: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut n = bytes as f64; let mut i = 0;
    while n >= 1024.0 && i < units.len() - 1 { n /= 1024.0; i += 1; }
    if i == 0 { format!("{bytes} B") } else { format!("{n:.1} {}", units[i]) }
}
fn format_eta(seconds: u64) -> String {
    if seconds >= 3600 { format!("{}h {:02}m", seconds / 3600, seconds % 3600 / 60) }
    else { format!("{:02}:{:02}", seconds / 60, seconds % 60) }
}
fn reveal(path: &Path) -> Result<(), String> {
    if path.is_dir() {
        Command::new("explorer.exe").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
    } else if path.is_file() {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path);
        Command::new("explorer.exe").arg(arg).spawn().map(|_| ()).map_err(|e| e.to_string())
    } else if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
        Command::new("explorer.exe").arg(parent).spawn().map(|_| ()).map_err(|e| e.to_string())
    } else { Err("Path not found / Không tìm thấy".into()) }
}
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let windows = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    for (name, candidates, first) in [
        ("ncc-segoe", &["segoeui.ttf", "seguisym.ttf"][..], true),
    ] {
        if let Some(bytes) = candidates.iter().find_map(|file| fs::read(windows.join("Fonts").join(file)).ok()) {
            fonts.font_data.insert(name.into(), egui::FontData::from_owned(bytes).into());
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                let list = fonts.families.entry(family).or_default();
                if first { list.insert(0, name.into()); } else { list.push(name.into()); }
            }
        }
    }
    ctx.set_fonts(fonts);
}
fn motion_default() -> bool { true }
fn apply_theme(ctx: &egui::Context, dark: bool, motion: bool) {
    let colors = Palette::new(dark);
    let mut style = (*ctx.style()).clone();
    style.visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    style.visuals.override_text_color = Some(colors.text);
    style.visuals.panel_fill = colors.background;
    style.visuals.window_fill = colors.panel;
    style.visuals.selection.bg_fill = colors.selected;
    style.visuals.selection.stroke = Stroke::new(1.0_f32, colors.blue);
    style.visuals.widgets.inactive.weak_bg_fill = colors.panel;
    style.visuals.widgets.inactive.bg_fill = colors.panel;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, colors.border);
    style.visuals.widgets.hovered.weak_bg_fill = colors.hover;
    style.visuals.widgets.hovered.bg_fill = colors.hover;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, colors.blue);
    style.visuals.widgets.active.weak_bg_fill = colors.selected;
    style.visuals.widgets.active.bg_fill = colors.selected;
    style.visuals.widgets.active.bg_stroke = Stroke::new(1.0, colors.blue);
    for widget in [&mut style.visuals.widgets.inactive, &mut style.visuals.widgets.hovered, &mut style.visuals.widgets.active, &mut style.visuals.widgets.open] { widget.corner_radius = egui::CornerRadius::same(8); }
    style.visuals.extreme_bg_color = colors.panel;
    style.visuals.faint_bg_color = colors.hover;
    style.spacing.interact_size.y = 30.0;
    style.spacing.item_spacing = egui::vec2(7.0, 5.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.animation_time = if motion { 0.18 } else { 0.0 };
    ctx.set_style(style);
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    #[test]
    fn legacy_chinese_preference_migrates_to_english() {
        assert!(matches!(serde_json::from_str::<Locale>("\"Zh\"").unwrap(), Locale::En));
        assert_eq!(serde_json::to_string(&Locale::En).unwrap(), "\"En\"");
    }

    #[test]
    fn motion_curve_is_monotonic_and_bounded() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        let mut last = 0.0;
        for i in 0..=100 { let value = ease_out(i as f32 / 100.0); assert!(value >= last && value <= 1.0); last = value; }
    }

    #[test]
    fn dashboard_renders_in_both_locales_and_themes_at_supported_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let manager = DownloadManager::new(dir.path().to_path_buf()).unwrap();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut app = App {
            manager, preferences: Preferences {
                locale: Locale::Vi, dark: false, folder: dir.path().to_path_buf(), connections: 8, speed_limit_kib: 0, motion: true,
            },
            settings_dir: dir.path().to_path_buf(), filter: Filter::All, category: Category::All,
            url: String::new(), search: String::new(), message: None, remove_confirmation: None,
            update_url_dialog: None, show_add: false, show_settings: false, last_bridge_check: Instant::now(),
        };
        for (locale, dark, width, height) in [(Locale::Vi, false, 1100.0, 700.0), (Locale::En, true, 760.0, 520.0)] {
            app.preferences.locale = locale; app.preferences.dark = dark; apply_theme(&ctx, dark, app.preferences.motion);
            for dialog in 0..3 {
                app.show_add = dialog == 1; app.show_settings = dialog == 2;
                let output = ctx.run(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height))), ..Default::default() }, |ctx| app.render(ctx));
                assert!(!output.shapes.is_empty(), "dashboard must paint");
            }
        }
        app.manager.shutdown();
    }
}