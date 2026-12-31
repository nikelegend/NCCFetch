use crate::engine::{DownloadManager, DownloadSnapshot, Status};
use eframe::egui::{self, Color32, RichText, Stroke};
use serde::{Deserialize, Serialize};
use std::{fs, path::{Path, PathBuf}, process::Command, time::{Duration, Instant}};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Locale { Vi, Zh }
#[derive(Clone, Serialize, Deserialize)]
struct Preferences {
    locale: Locale,
    dark: bool,
    folder: PathBuf,
    connections: usize,
    #[serde(default)]
    speed_limit_kib: u64,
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
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, manager: DownloadManager, default_download_dir: PathBuf, settings_dir: PathBuf) -> Self {
        let defaults = Preferences { locale: Locale::Vi, dark: false, folder: default_download_dir, connections: 8, speed_limit_kib: 0 };
        let mut preferences = fs::read(settings_dir.join("settings.json")).ok()
            .and_then(|bytes| serde_json::from_slice::<Preferences>(&bytes).ok()).unwrap_or(defaults);
        preferences.connections = preferences.connections.clamp(1, 16);
        install_fonts(&cc.egui_ctx);
        apply_theme(&cc.egui_ctx, preferences.dark);
        manager.set_speed_limit((preferences.speed_limit_kib > 0).then_some(preferences.speed_limit_kib));
        Self { manager, preferences, settings_dir, filter: Filter::All, category: Category::All, url: String::new(), search: String::new(), message: None,
            remove_confirmation: None, update_url_dialog: None, last_bridge_check: Instant::now() - Duration::from_millis(500) }
    }

    fn save_preferences(&mut self) {
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            fs::create_dir_all(&self.settings_dir)?;
            fs::write(self.settings_dir.join("settings.json"), serde_json::to_vec_pretty(&self.preferences)?)?;
            Ok(())
        })();
        if let Err(e) = result {
            self.message = Some((format!("{}: {e}", tr(self.preferences.locale, "Không lưu được cài đặt", "无法保存设置")), true));
        }
    }

    fn add_download(&mut self) {
        let locale = self.preferences.locale;
        let urls: Vec<String> = self.url.lines().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        if urls.is_empty() {
            self.message = Some((tr(locale, "Hãy nhập ít nhất một đường dẫn HTTP hoặc HTTPS.", "请至少输入一个 HTTP 或 HTTPS 下载链接。").into(), true));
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
                    if errors.len() < 5 { errors.push(format!("{} {}: {e}", tr(locale, "Liên kết", "链接"), index + 1)); }
                }
            }
        }
        self.url = failures.join("\n");
        if accepted > 0 { self.filter = Filter::All; self.category = Category::All; }
        let mut text = format!("{}: {} · {}: {}",
            tr(locale, "Đã thêm", "已添加"), accepted, tr(locale, "Không hợp lệ", "添加失败"), failures.len());
        if !errors.is_empty() { text.push_str(&format!("\n{}", errors.join("\n"))); }
        if failures.len() > errors.len() { text.push_str(&format!("\n+ {} {}", failures.len() - errors.len(), tr(locale, "lỗi khác", "其他错误"))); }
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
        let mut text = format!("{}: {accepted} · {}: {failures}", if pause { tr(locale, "Đã tạm dừng", "已暂停") } else { tr(locale, "Đã tiếp tục", "已继续") }, tr(locale, "Lỗi", "失败"));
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
                self.message = Some((tr(locale, "Đã sao chép liên kết.", "已复制下载链接。").into(), false));
                return;
            }
        };
        if let Err(e) = result {
            self.message = Some((format!("{}: {e}", tr(locale, "Không thực hiện được thao tác", "操作失败")), true));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let locale = self.preferences.locale;
        let dark = self.preferences.dark;
        let colors = Palette::new(dark);
        if self.last_bridge_check.elapsed() >= Duration::from_millis(500) {
            self.last_bridge_check = Instant::now();
            let errors = crate::bridge::drain_inbox(&self.settings_dir, &self.manager, &self.preferences.folder, self.preferences.connections);
            if let Some(error) = errors.first() {
                self.message = Some((format!("{}: {error}", tr(locale, "Không thể nhận tác vụ từ trình duyệt", "无法接收浏览器任务")), true));
            }
        }
        let jobs = self.manager.items();
        let active = jobs.iter().filter(|j| is_active(j.status)).count();
        let completed = jobs.iter().filter(|j| j.status == Status::Completed).count();
        let speed: f64 = jobs.iter().filter(|j| j.status == Status::Downloading).map(|j| j.speed_bps.max(0.0)).sum();
        let compact = ctx.screen_rect().width() < 750.0;

        egui::TopBottomPanel::top("header")
            .frame(egui::Frame::new().fill(colors.panel).inner_margin(egui::Margin::symmetric(20, 12)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("NCC").size(21.0).strong().color(colors.blue));
                    ui.label(RichText::new("Fetch").size(21.0).strong().color(colors.text));
                    if !compact {
                        ui.add_space(8.0);
                        ui.label(RichText::new(tr(locale, "Trình quản lý tải xuống", "下载管理器")).color(colors.muted));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(if dark { tr(locale, "Sáng", "浅色") } else { tr(locale, "Tối", "深色") }).clicked() {
                            self.preferences.dark = !dark;
                            apply_theme(ctx, !dark);
                            self.save_preferences();
                        }
                        let mut language = locale;
                        egui::ComboBox::from_id_salt("language").selected_text(match language { Locale::Vi => "Tiếng Việt", Locale::Zh => "简体中文" }).width(100.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut language, Locale::Vi, "Tiếng Việt");
                                ui.selectable_value(&mut language, Locale::Zh, "简体中文");
                            });
                        if language != locale {
                            self.preferences.locale = language;
                            self.save_preferences();
                        }
                    });
                });
            });

        if !compact {
            egui::SidePanel::left("navigation").exact_width(190.0).resizable(false)
                .frame(egui::Frame::new().fill(colors.panel).inner_margin(egui::Margin::same(14)))
                .show(ctx, |ui| {
                    ui.add_space(16.0);
                    ui.label(RichText::new(tr(locale, "THƯ VIỆN", "下载库")).size(11.0).strong().color(colors.muted));
                    ui.add_space(8.0);
                    for filter in [Filter::All, Filter::Active, Filter::Paused, Filter::Completed, Filter::Failed] {
                        let selected = self.filter == filter;
                        let label = format!("{}    {}", filter_name(locale, filter), jobs.iter().filter(|j| matches_filter(filter, j.status)).count());
                        if ui.add_sized([ui.available_width(), 36.0], egui::Button::new(RichText::new(label).size(13.0))
                            .fill(if selected { colors.selected } else { Color32::TRANSPARENT }).stroke(Stroke::NONE)).clicked() { self.filter = filter; }
                        ui.add_space(3.0);
                    }
                    ui.add_space(24.0);
                    if ui.button(tr(locale, "Mở thư mục tải", "打开下载目录")).clicked() {
                        if let Err(e) = reveal(&self.preferences.folder) {
                            self.message = Some((format!("{}: {e}", tr(locale, "Không thể mở thư mục", "无法打开目录")), true));
                        }
                    }
                    ui.add_space(10.0);
                    ui.label(RichText::new(tr(locale, "Chrome / Edge", "Chrome / Edge")).strong().size(12.0).color(colors.muted));
                    ui.label(RichText::new(tr(locale, "Cài tiện ích đi kèm để gửi liên kết trực tiếp vào NCCFetch.", "安装配套扩展，将链接直接发送至 NCCFetch。")).size(12.0).color(colors.muted));
                });
        }

        egui::CentralPanel::default().frame(egui::Frame::new().fill(colors.background).inner_margin(egui::Margin::same(if compact { 12 } else { 24 }))).show(ctx, |ui| {
            egui::ScrollArea::vertical().id_salt("main_scroll").auto_shrink([false, false]).show(ui, |ui| {
                ui.label(RichText::new(tr(locale, "Tổng quan tải xuống", "下载概览")).size(24.0).strong().color(colors.text));
                ui.add_space(12.0);

                ui.columns(3, |cols| {
                    metric(&mut cols[0], &colors, tr(locale, "Tốc độ tổng", "总速度"), &format!("{}/s", format_bytes(speed as u64)), colors.blue);
                    metric(&mut cols[1], &colors, tr(locale, "Đang xử lý", "进行中"), &active.to_string(), colors.text);
                    metric(&mut cols[2], &colors, tr(locale, "Hoàn tất", "已完成"), &completed.to_string(), colors.green);
                });
                ui.add_space(16.0);

                card(&colors).show(ui, |ui| {
                    ui.label(RichText::new(tr(locale, "Tải tệp mới", "添加新下载")).size(16.0).strong());
                    ui.add_space(8.0);
                    ui.label(RichText::new(tr(locale, "Dán một hoặc nhiều URL, mỗi URL một dòng.", "粘贴一个或多个 URL，每行一个。")).size(12.0).color(colors.muted));
                    ui.horizontal(|ui| {
                        let available = ui.available_width();
                        ui.add_sized([(available - 118.0).max(60.0), 54.0], egui::TextEdit::multiline(&mut self.url).desired_rows(2).hint_text("https://..."));
                        if ui.add_sized([108.0, 36.0], egui::Button::new(RichText::new(tr(locale, "+ Tải xuống", "+ 下载")).strong().color(Color32::WHITE)).fill(colors.blue).stroke(Stroke::NONE)).clicked() {
                            self.add_download();
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr(locale, "Chọn thư mục…", "选择目录…")).clicked() {
                            if let Some(path) = rfd::FileDialog::new().set_directory(&self.preferences.folder).pick_folder() {
                                self.preferences.folder = path;
                                self.save_preferences();
                            }
                        }
                        let folder_text = self.preferences.folder.display().to_string();
                        ui.add(egui::Label::new(RichText::new(folder_text.clone()).size(12.0).color(colors.muted)).truncate()).on_hover_text(folder_text);
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr(locale, "Kết nối đồng thời:", "并发连接："));
                        let previous = self.preferences.connections;
                        egui::ComboBox::from_id_salt("connection_count").selected_text(previous.to_string()).width(55.0).show_ui(ui, |ui| {
                            for count in 1..=16 { ui.selectable_value(&mut self.preferences.connections, count, count.to_string()); }
                        });
                        if previous != self.preferences.connections { self.save_preferences(); }
                        ui.label(RichText::new(tr(locale, "Tùy khả năng máy chủ.", "取决于服务器支持情况。")).size(12.0).color(colors.muted));
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr(locale, "Giới hạn tốc độ tổng:", "全局速度限制："));
                        let before = self.preferences.speed_limit_kib;
                        ui.add(egui::DragValue::new(&mut self.preferences.speed_limit_kib).range(0..=1_048_576).speed(64).suffix(" KiB/s"));
                        ui.label(RichText::new(tr(locale, "0 = không giới hạn", "0 = 不限速")).size(12.0).color(colors.muted));
                        if self.preferences.speed_limit_kib != before {
                            self.manager.set_speed_limit((self.preferences.speed_limit_kib > 0).then_some(self.preferences.speed_limit_kib));
                            self.save_preferences();
                        }
                    });
                });
                if let Some((text, error)) = self.message.clone() {
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(text).color(if error { colors.red } else { colors.green }).size(13.0));
                        if ui.small_button("×").clicked() { self.message = None; }
                    });
                }
                ui.add_space(18.0);
                if compact {
                    ui.horizontal_wrapped(|ui| {
                        for f in [Filter::All, Filter::Active, Filter::Paused, Filter::Completed, Filter::Failed] {
                            ui.selectable_value(&mut self.filter, f, filter_name(locale, f));
                        }
                        if ui.small_button(tr(locale, "Thư mục", "目录")).clicked() {
                            if let Err(e) = reveal(&self.preferences.folder) { self.message = Some((e, true)); }
                        }
                    });
                    ui.add_space(8.0);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(filter_name(locale, self.filter)).strong().size(18.0));
                    ui.add_space(8.0);
                    ui.add(egui::TextEdit::singleline(&mut self.search).desired_width(160.0).hint_text(tr(locale, "Tìm kiếm…", "搜索…")));
                    egui::ComboBox::from_id_salt("categories").selected_text(category_name(locale, self.category)).width(125.0)
                        .show_ui(ui, |ui| {
                            for category in [Category::All, Category::Documents, Category::Video, Category::Audio, Category::Archives, Category::Images, Category::Software, Category::Other] {
                                ui.selectable_value(&mut self.category, category, category_name(locale, category));
                            }
                        });
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(jobs.iter().any(|j| matches!(j.status, Status::Queued | Status::Probing | Status::Downloading)), egui::Button::new(tr(locale, "Tạm dừng tất cả", "全部暂停"))).clicked() {
                        self.batch_action(&jobs, true);
                    }
                    if ui.add_enabled(jobs.iter().any(|j| matches!(j.status, Status::Paused | Status::Failed)), egui::Button::new(tr(locale, "Tiếp tục tất cả", "全部继续"))).clicked() {
                        self.batch_action(&jobs, false);
                    }
                });
                ui.add_space(8.0);

                let search = self.search.to_lowercase();
                let visible: Vec<_> = jobs.iter().filter(|job| matches_filter(self.filter, job.status) &&
                    (self.category == Category::All || classify(&job.filename) == self.category) &&
                    (search.is_empty() || job.filename.to_lowercase().contains(&search) || job.url.to_lowercase().contains(&search))).collect();
                if visible.is_empty() {
                    card(&colors).show(ui, |ui| {
                        ui.add_space(24.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new("↓").size(32.0).color(colors.muted));
                            ui.label(RichText::new(tr(locale, "Không có tác vụ tải nào", "没有下载任务")).strong().size(17.0));
                            ui.label(RichText::new(tr(locale, "Thêm liên kết hoặc chọn bộ lọc khác.", "请添加链接或选择其他筛选条件。")).color(colors.muted));
                        });
                        ui.add_space(24.0);
                    });
                }
                for job in visible {
                    ui.push_id(&job.id, |ui| {
                        if let Some(action) = job_card(ui, &colors, locale, job) {
                            self.handle_action(ctx, action, job);
                        }
                    });
                    ui.add_space(9.0);
                }
                ui.add_space(8.0);
            });
        });

        if let Some((id, filename)) = self.remove_confirmation.clone() {
            let mut close = false;
            let mut confirm = false;
            egui::Window::new(tr(locale, "Xóa tác vụ tải", "移除下载任务"))
                .collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(340.0);
                    ui.label(RichText::new(filename).strong());
                    ui.add_space(6.0);
                    ui.label(tr(locale, "Xóa khỏi danh sách tải? Tệp đã tải hoàn tất sẽ được giữ nguyên.", "从下载列表移除？已下载完成的文件将保留。"));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr(locale, "Hủy", "取消")).clicked() { close = true; }
                        if ui.button(RichText::new(tr(locale, "Xóa tác vụ", "移除任务")).color(colors.red)).clicked() { confirm = true; close = true; }
                    });
                });
            if confirm {
                if let Err(e) = self.manager.remove(&id) {
                    self.message = Some((format!("{}: {e}", tr(locale, "Không thể xóa tác vụ", "无法移除任务")), true));
                }
            }
            if close { self.remove_confirmation = None; }
        }

        if let Some((id, filename, mut url)) = self.update_url_dialog.take() {
            let mut close = false;
            let mut submit = false;
            egui::Window::new(tr(locale, "Cập nhật liên kết tải", "更新下载链接"))
                .collapsible(false).resizable(true).default_width(440.0).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(RichText::new(&filename).strong());
                    ui.label(tr(locale, "Dùng liên kết mới khi URL cũ hết hạn. Dữ liệu đã tải chỉ được giữ nếu máy chủ xác nhận cùng một tệp.", "原链接失效时可使用新链接。只有服务器能确认是同一文件时才会保留已下载的数据。"));
                    ui.add(egui::TextEdit::singleline(&mut url).desired_width(f32::INFINITY).hint_text("https://..."));
                    ui.horizontal(|ui| {
                        if ui.button(tr(locale, "Hủy", "取消")).clicked() { close = true; }
                        if ui.button(tr(locale, "Lưu liên kết", "保存链接")).clicked() { submit = true; }
                    });
                });
            if submit {
                match self.manager.update_url(&id, url.trim().to_string()) {
                    Ok(_) => {
                        self.message = Some((tr(locale, "Đã cập nhật liên kết. Chọn Tiếp tục để tải.", "链接已更新。点击继续开始下载。").into(), false));
                        close = true;
                    }
                    Err(e) => self.message = Some((format!("{}: {e}", tr(locale, "Không thể cập nhật liên kết", "无法更新链接")), true)),
                }
            }
            if !close { self.update_url_dialog = Some((id, filename, url)); }
        }
        ctx.request_repaint_after(if active > 0 { Duration::from_millis(125) } else { Duration::from_millis(500) });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) { self.manager.shutdown(); }
}

fn tr(locale: Locale, vi: &'static str, zh: &'static str) -> &'static str {
    match locale { Locale::Vi => vi, Locale::Zh => zh }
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
        Filter::All => tr(locale, "Tất cả", "全部"), Filter::Active => tr(locale, "Đang tải", "进行中"),
        Filter::Paused => tr(locale, "Tạm dừng", "已暂停"), Filter::Completed => tr(locale, "Hoàn tất", "已完成"),
        Filter::Failed => tr(locale, "Lỗi tải", "下载失败"),
    }
}
fn category_name(locale: Locale, category: Category) -> &'static str {
    match category {
        Category::All => tr(locale, "Mọi loại tệp", "所有文件类型"),
        Category::Documents => tr(locale, "Tài liệu", "文档"),
        Category::Video => tr(locale, "Video", "视频"),
        Category::Audio => tr(locale, "Âm thanh", "音频"),
        Category::Archives => tr(locale, "Tệp nén", "压缩文件"),
        Category::Images => tr(locale, "Hình ảnh", "图片"),
        Category::Software => tr(locale, "Phần mềm", "软件"),
        Category::Other => tr(locale, "Khác", "其他"),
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
        Status::Queued => tr(locale, "Đang chờ", "排队中"), Status::Probing => tr(locale, "Đang kiểm tra", "检查中"),
        Status::Downloading => tr(locale, "Đang tải", "下载中"), Status::Pausing => tr(locale, "Đang tạm dừng", "暂停中"),
        Status::Paused => tr(locale, "Tạm dừng", "已暂停"), Status::Completed => tr(locale, "Hoàn tất", "已完成"),
        Status::Failed => tr(locale, "Thất bại", "下载失败"),
    }
}

struct Palette {
    background: Color32, panel: Color32, text: Color32, muted: Color32, border: Color32,
    blue: Color32, green: Color32, red: Color32, selected: Color32,
}
impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self { background: Color32::from_rgb(23, 24, 28), panel: Color32::from_rgb(35, 36, 42),
                text: Color32::from_rgb(237, 239, 245), muted: Color32::from_rgb(156, 164, 180), border: Color32::from_rgb(58, 61, 71),
                blue: Color32::from_rgb(67, 136, 255), green: Color32::from_rgb(89, 201, 136), red: Color32::from_rgb(255, 119, 123), selected: Color32::from_rgb(44, 69, 113) }
        } else {
            Self { background: Color32::from_rgb(241, 244, 249), panel: Color32::WHITE,
                text: Color32::from_rgb(25, 34, 51), muted: Color32::from_rgb(99, 112, 132), border: Color32::from_rgb(222, 229, 238),
                blue: Color32::from_rgb(0, 103, 225), green: Color32::from_rgb(23, 132, 86), red: Color32::from_rgb(188, 46, 60), selected: Color32::from_rgb(222, 236, 255) }
        }
    }
}
fn card(colors: &Palette) -> egui::Frame {
    egui::Frame::new().fill(colors.panel).stroke(Stroke::new(1.0_f32, colors.border))
        .corner_radius(12.0).inner_margin(egui::Margin::same(12))
}
fn metric(ui: &mut egui::Ui, colors: &Palette, name: &str, value: &str, accent: Color32) {
    let width = ui.available_width();
    card(colors).show(ui, |ui| {
        ui.set_min_width((width - 26.0).max(32.0));
        ui.label(RichText::new(name).size(12.0).color(colors.muted));
        ui.add_space(5.0);
        ui.label(RichText::new(value).size(if width < 155.0 { 18.0 } else { 23.0 }).strong().color(accent));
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
            ui.label(RichText::new("↓").size(20.0).strong().color(badge));
            let width = (ui.available_width() - 110.0).max(40.0);
            ui.add_sized([width, 24.0], egui::Label::new(RichText::new(display).strong().size(15.0)).truncate()).on_hover_text(display);
            ui.label(RichText::new(status_name(locale, job.status)).size(12.0).strong().color(badge));
        });
        ui.add(egui::Label::new(RichText::new(&job.url).size(11.0).color(colors.muted)).truncate()).on_hover_text(&job.url);
        ui.add_space(8.0);
        let progress_text = if job.total.is_some() || job.status == Status::Completed { format!("{:.1}%", percent * 100.0) } else { tr(locale, "Chưa biết kích thước", "大小未知").into() };
        ui.add(egui::ProgressBar::new(percent).fill(badge).desired_width(ui.available_width()).text(progress_text));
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
                ui.label(RichText::new(format!("{} {}", job.segments, tr(locale, "kết nối", "连接"))).size(12.0).color(colors.muted));
            }
        });
        if let Some(error) = &job.error {
            ui.label(RichText::new(error).color(colors.red).size(12.0));
        }
        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            if matches!(job.status, Status::Downloading | Status::Queued | Status::Probing) &&
                ui.button(tr(locale, "Tạm dừng", "暂停")).clicked() { action = Some(Action::Pause); }
            if matches!(job.status, Status::Paused | Status::Failed) {
                if ui.button(tr(locale, "Tiếp tục", "继续")).clicked() { action = Some(Action::Resume); }
                if ui.button(tr(locale, "Đổi liên kết", "更新链接")).clicked() { action = Some(Action::UpdateUrl); }
            }
            if job.status == Status::Completed &&
                ui.button(tr(locale, "Hiện trong thư mục", "在文件夹中显示")).clicked() { action = Some(Action::Reveal); }
            if ui.button(tr(locale, "Sao chép URL", "复制链接")).clicked() { action = Some(Action::Copy); }
            if ui.button(RichText::new(tr(locale, "Xóa", "移除")).color(colors.muted)).clicked() { action = Some(Action::Remove); }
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
    } else { Err("Path not found / Không tìm thấy / 路径不存在".into()) }
}
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let windows = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    for (name, candidates, first) in [
        ("ncc-segoe", &["segoeui.ttf", "seguisym.ttf"][..], true),
        ("ncc-cjk", &["msyh.ttc", "msyh.ttf", "simsun.ttc"][..], false),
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
fn apply_theme(ctx: &egui::Context, dark: bool) {
    let colors = Palette::new(dark);
    let mut style = (*ctx.style()).clone();
    style.visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    style.visuals.override_text_color = Some(colors.text);
    style.visuals.panel_fill = colors.background;
    style.visuals.window_fill = colors.panel;
    style.visuals.selection.bg_fill = colors.selected;
    style.visuals.selection.stroke = Stroke::new(1.0_f32, colors.blue);
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.animation_time = 0.16;
    ctx.set_style(style);
}

