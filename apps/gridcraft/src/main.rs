//! GridCraft desktop app.
//!
//! Usage: `gridcraft [--control <port>] [--sample <name>] [files…]`
//!
//! `--control <port>` (or `GRIDCRAFT_CONTROL_PORT`) starts a localhost JSON-lines control
//! server: `{"id":1,"method":"ui.inspect","params":{}}` → `{"id":1,"ok":true,"result":…}`.
//! See `gridcraft_ui_egui::control` and `docs/control-protocol.md` for the methods.
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(target_os = "macos")]
mod apple_events;
mod control_server;
#[cfg(any(target_os = "windows", test))]
mod graphics;
mod logging;
#[cfg(target_os = "macos")]
mod native_menu;
#[cfg(target_os = "macos")]
mod excel_bridge;

use gridcraft_engine::Session;
use gridcraft_ui_egui::{Services, SheetApp};
use serde_json::json;

struct App(SheetApp, #[cfg(target_os = "macos")] Option<native_menu::NativeMenu>, #[cfg(target_os = "macos")] fmv_macos_events::Inbox);

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // The native red window close button and Cmd+Q bypass file.close and its
        // saveChanges dialog. Intercept the root viewport close before eframe exits.
        if ctx.input(|i| i.viewport().close_requested()) && !self.0.exit_confirmed {
            // Include in-progress cell/text-box editing in the dirty check.
            let cell_committed = self.0.commit_edit(0, 0, false, false);
            let box_committed = self.0.commit_text_box_edit();
            let dirty = self.0.session.documents().iter().filter(|doc| doc.is_dirty()).count();
            if !cell_committed || box_committed.is_err() || dirty > 0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if box_committed.is_err() {
                    self.0.message = Some(("GridCraft".into(), "Cannot close: commit the current text box edit first.".into()));
                } else if !cell_committed {
                    self.0.message = Some(("GridCraft".into(), "Cannot close: complete or cancel your current cell edit first.".into()));
                } else if self.0.dialog.is_none() {
                    self.0.open_dialog("quitChanges", json!({"count": dirty}));
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            if self.1.is_none() && std::env::var_os("GRIDCRAFT_NO_NATIVE_MENU").is_none() {
                self.1 = Some(native_menu::NativeMenu::install(ctx));
            }
            if let Some(m) = &self.1 {
                m.poll(&mut self.0, ctx);
            }
            apple_events::poll(&self.2, &mut self.0, ctx);
        }
        self.0.logic(ctx);
    }
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.0.raw_input_hook(raw);
        // Files dropped on the window open as workbooks.
        for f in std::mem::take(&mut raw.dropped_files) {
            if let Some(p) = f.path().to_str().map(str::to_string).filter(|p| !p.is_empty()) {
                self.0.open_path(&p);
            }
        }
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.ui(ui);
    }
    fn on_exit(&mut self) {
        save_prefs(&self.0);
    }
}

fn config_dir() -> Option<std::path::PathBuf> {
    if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Library/Application Support/GridCraft"))
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(|a| std::path::PathBuf::from(a).join("GridCraft"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
            .map(|c| c.join("gridcraft"))
    }
}

/// Runs without preferences (`GRIDCRAFT_NO_PREFS`, agents' test runs) neither read nor write
/// them, and keep no log file.
fn prefs_enabled() -> bool {
    std::env::var_os("GRIDCRAFT_NO_PREFS").is_none()
}

/// Where the log files live: `logs` in the settings folder, next to `ui.json` (see `logging`).
fn log_dir() -> Option<std::path::PathBuf> {
    Some(config_dir()?.join("logs"))
}

fn load_prefs(app: &mut SheetApp) {
    if !prefs_enabled() {
        return;
    }
    // First run (or a ui.json without a usable language): follow the desktop's language.
    app.ui.language = gridcraft_ui_egui::i18n::Language::system();
    let Some(dir) = config_dir() else { return };
    if let Ok(b) = std::fs::read(dir.join("ui.json"))
        && let Ok(ui) = serde_json::from_slice::<gridcraft_ui_egui::UiState>(&b)
    {
        let saved = serde_json::from_slice(&b).ok().and_then(|v| gridcraft_ui_egui::i18n::saved_language(&v));
        let language = saved.unwrap_or(app.ui.language);
        app.ui = ui;
        app.ui.language = language;
    }
    if let Ok(b) = std::fs::read(dir.join("prefs.json"))
        && let Ok(p) = serde_json::from_slice(&b)
    {
        app.session.prefs = p;
    }
}

fn save_prefs(app: &SheetApp) {
    if !prefs_enabled() {
        return;
    }
    let Some(dir) = config_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(b) = serde_json::to_vec_pretty(&app.ui) {
        let _ = std::fs::write(dir.join("ui.json"), b);
    }
    if let Ok(b) = serde_json::to_vec_pretty(&app.session.prefs) {
        let _ = std::fs::write(dir.join("prefs.json"), b);
    }
}

fn services(ctx: &egui::Context) -> Services {
    #[cfg(not(target_os = "macos"))]
    let _ = ctx;
    #[cfg(target_os = "macos")]
    let open_paths: gridcraft_ui_egui::PathInbox = Default::default();
    #[cfg(target_os = "macos")]
    let save_paths: gridcraft_ui_egui::SaveInbox = Default::default();
    // Keep the owner alive: X11/Wayland serve clipboard data from this handle.
    let mut clipboard: Option<arboard::Clipboard> = None;
    Services {
        copy_html: Some(Box::new(move |html, text| {
            if clipboard.is_none() {
                clipboard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
            }
            clipboard.as_mut().ok_or("clipboard unavailable")?.set_html(html, Some(text)).map_err(|e| e.to_string())
        })),
        // Nonblocking AppKit panels: never enter runModal while winit owns its event handler.
        // The answer is returned through a queue and consumed by SheetApp on another frame.
        #[cfg(target_os = "macos")]
        open_path_inbox: Some(open_paths.clone()),
        #[cfg(target_os = "macos")]
        open_async: Some(Box::new({
            let wake = ctx.clone();
            move || {
                let inbox = open_paths.clone();
                let wake = wake.clone();
                std::thread::spawn(move || {
                    let selected = pollster::block_on(
                        rfd::AsyncFileDialog::new()
                            .add_filter("Spreadsheets", &["xlsx", "xlsm", "xltx", "xltm", "xlsb", "ods", "csv", "tsv", "txt", "json"])
                            .add_filter("Excel Workbook", &["xlsx", "xlsm", "xltx", "xltm"])
                            .add_filter("Excel Binary Workbook (data import)", &["xlsb"])
                            .add_filter("OpenDocument Spreadsheet (data import)", &["ods"])
                            .add_filter("CSV", &["csv"])
                            .pick_file(),
                    );
                    if let Some(file) = selected {
                        inbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(file.path().to_string_lossy().into_owned());
                    }
                    wake.request_repaint();
                });
            }
        })),
        #[cfg(not(target_os = "macos"))]
        pick_open: Some(Box::new(|| {
            rfd::FileDialog::new()
                .add_filter("Spreadsheets", &["xlsx", "xlsm", "xltx", "xltm", "xlsb", "ods", "csv", "tsv", "txt", "json"])
                .add_filter("Excel Workbook", &["xlsx", "xlsm", "xltx", "xltm"])
                .add_filter("Excel Binary Workbook (data import)", &["xlsb"])
                .add_filter("OpenDocument Spreadsheet (data import)", &["ods"])
                .add_filter("CSV", &["csv"])
                .pick_file()
                .and_then(|p| p.to_str().map(str::to_string))
        })),
        #[cfg(target_os = "macos")]
        pick_picture_async: Some(Box::new({
            let wake = ctx.clone();
            move |inbox| {
                let wake = wake.clone();
                std::thread::spawn(move || {
                    let file = pollster::block_on(
                        rfd::AsyncFileDialog::new().add_filter("Pictures (PNG, JPEG)", &["png", "jpg", "jpeg"]).pick_file(),
                    );
                    if let Some(file) = file
                        && let Ok(bytes) = std::fs::read(file.path())
                    {
                        let name = file.path().file_name().unwrap_or_default().to_string_lossy().into_owned();
                        inbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((name, bytes));
                    }
                    wake.request_repaint();
                });
            }
        })),
        #[cfg(not(target_os = "macos"))]
        pick_picture: Some(Box::new(|| {
            rfd::FileDialog::new()
                .add_filter("Pictures (PNG, JPEG)", &["png", "jpg", "jpeg"])
                .pick_file()
                .and_then(|p| p.to_str().map(str::to_string))
        })),
        #[cfg(target_os = "macos")]
        save_path_inbox: Some(save_paths.clone()),
        #[cfg(target_os = "macos")]
        save_as_async: Some(Box::new({
            let wake = ctx.clone();
            move |suggested| {
                let inbox = save_paths.clone();
                let wake = wake.clone();
                std::thread::spawn(move || {
                    let extension = std::path::Path::new(&suggested)
                        .extension().and_then(|ext| ext.to_str()).unwrap_or("xlsx").to_string();
                    let label = match extension.as_str() {
                        "xlsm" => "Excel Macro-Enabled Workbook (.xlsm)",
                        "xltm" => "Excel Macro-Enabled Template (.xltm)",
                        "xltx" => "Excel Template (.xltx)",
                        "csv" => "CSV UTF-8 (.csv)",
                        "html" => "Web Page (.html)",
                        _ => "Excel Workbook (.xlsx)",
                    };
                    let selected = pollster::block_on(
                        rfd::AsyncFileDialog::new()
                            .set_file_name(&suggested)
                            .add_filter(label, &[&extension])
                            .add_filter("CSV UTF-8 (.csv)", &["csv"])
                            .add_filter("Web Page (.html)", &["html"])
                            .save_file(),
                    );
                    if let Some(file) = selected {
                        inbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push((file.path().to_string_lossy().into_owned(), extension));
                    }
                    wake.request_repaint();
                });
            }
        })),
        #[cfg(not(target_os = "macos"))]
        pick_save: Some(Box::new(|suggested: &str| {
            let file = std::path::Path::new(suggested);
            let extension = file.extension().and_then(|ext| ext.to_str()).unwrap_or("xlsx");
            let label = match extension {
                "xlsm" => "Excel Macro-Enabled Workbook (.xlsm)",
                "xltm" => "Excel Macro-Enabled Template (.xltm)",
                "xltx" => "Excel Template (.xltx)",
                "csv" => "CSV UTF-8 (.csv)",
                "html" => "Web Page (.html)",
                _ => "Excel Workbook (.xlsx)",
            };
            rfd::FileDialog::new()
                .set_file_name(suggested)
                .add_filter(label, &[extension])
                .add_filter("CSV UTF-8 (.csv)", &["csv"])
                .add_filter("Web Page (.html)", &["html"])
                .save_file()
                .and_then(|p| p.to_str().map(str::to_string))
        })),
        open_url: Some(Box::new(|url: &str| {
            let cmd = if cfg!(target_os = "macos") {
                "open"
            } else if cfg!(windows) {
                "explorer"
            } else {
                "xdg-open"
            };
            let _ = std::process::Command::new(cmd).arg(url).spawn();
        })),
        ..Default::default()
    }
}

fn icon() -> Option<egui::IconData> {
    #[cfg(target_os = "macos")]
    let bytes: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/gridcraft-runtime-icon.png"));
    #[cfg(not(target_os = "macos"))]
    let bytes: &[u8] = include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.gridcraft.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    Some(egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() })
}

fn main() -> eframe::Result<()> {
    // First, so the panic hook and every start-up warning are recorded (`logging`).
    let logger = logging::install();
    // Commands catch their panics (`Session::execute`), but the default hook only prints to
    // standard error; this one sends every panic, caught or not, to the log file too, with a
    // backtrace when RUST_BACKTRACE is set.
    std::panic::set_hook(Box::new(|info| {
        let trace = std::backtrace::Backtrace::capture();
        let report = if trace.status() == std::backtrace::BacktraceStatus::Captured {
            format!("internal error: {info}\n{trace}")
        } else {
            format!("internal error: {info}")
        };
        // Standard error and the log file; standard error alone when RUST_LOG turned errors off.
        if log::log_enabled!(log::Level::Error) {
            log::error!("{report}");
        } else {
            // `eprintln!` panics on a broken stderr pipe, and a panic inside the panic hook aborts.
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("gridcraft: {report}\n"));
        }
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("GridCraft {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let mut control_port: Option<u16> = std::env::var("GRIDCRAFT_CONTROL_PORT").ok().and_then(|p| p.parse().ok());
    let mut sample: Option<String> = None;
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--control" => {
                i += 1;
                control_port = args.get(i).and_then(|p| p.parse().ok());
            }
            "--sample" => {
                i += 1;
                sample = Some(args.get(i).cloned().unwrap_or_else(|| "sales".into()));
            }
            a if a.starts_with("-psn_") => {}
            a => files.push(a.to_string()),
        }
        i += 1;
    }
    // The log file lives in the settings folder, next to the preferences; opened after the
    // arguments, so `--version` leaves no file behind. Records logged until now are written to it
    // first. Runs without preferences (agents' test runs) log to standard error only, so they
    // don't rotate away the user's own logs.
    if let Some(logger) = logger {
        match log_dir().filter(|_| prefs_enabled()) {
            Some(dir) => match logger.attach_dir(&dir) {
                Ok(path) => log::info!("GridCraft {}, log file {}", env!("CARGO_PKG_VERSION"), path.display()),
                // Standard error only by now (`attach_dir` gave up on the file); unlike `eprintln!`, never panics.
                Err(e) => log::warn!("no log file: {e}"),
            },
            None => logger.no_file(),
        }
    }
    let mut session = Session::new();
    if let Some(s) = &sample
        && let Err(e) = session.execute("file.new", json!({"sample": s}))
    {
        log::warn!("sample {s}: {e}");
    }
    for f in &files {
        if let Err(e) = session.execute("file.open", json!({"path": f})) {
            log::warn!("{f}: {e}");
        }
    }
    if session.documents().is_empty() {
        session.new_workbook();
    }
    let mut app = SheetApp::new(session, Services::default());
    app.after_engine(); // Show warnings from files opened on the command line.
    let control_port = control_port;
    load_prefs(&mut app);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("GridCraft")
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([640.0, 420.0])
        .with_app_id("ai.storyteller.gridcraft")
        .with_drag_and_drop(true);
    if cfg!(target_os = "macos") {
        viewport = viewport.with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false);
    }
    // On macOS this uses the same gold-and-silver icon as GridCraft.icns in the app bundle.
    // Without an explicit viewport icon, the running Dock app shows the framework fallback.
    if let Some(i) = icon() {
        viewport = viewport.with_icon(i);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    // Before eframe creates the wgpu instance: default Windows to DirectX 12 only (see graphics.rs).
    #[cfg(target_os = "windows")]
    let options = {
        let mut options = options;
        graphics::configure(&mut options, eframe::wgpu::Backends::from_env());
        options
    };
    // Registered before the event loop starts, so it catches the Finder event that launched us as
    // well as later ones. Lives until the event loop returns; the app creator only borrows it.
    #[cfg(target_os = "macos")]
    let apple_events = apple_events::AppleEvents::install();
    #[cfg(target_os = "macos")]
    let apple_events = &apple_events;
    eframe::run_native(
        "GridCraft",
        options,
        Box::new(move |cc| {
            app.services = services(&cc.egui_ctx);
            SheetApp::setup_context_for_language(&cc.egui_ctx, app.ui.dark, app.ui.language);
            if let Some(port) = control_port {
                match control_server::start(port, cc.egui_ctx.clone()) {
                    Ok(rx) => app.control_rx = Some(rx),
                    Err(e) => log::error!("control channel on port {port}: {e}"),
                }
            }
            Ok(Box::new(App(
                app,
                #[cfg(target_os = "macos")]
                None,
                #[cfg(target_os = "macos")]
                apple_events.connect(&cc.egui_ctx),
            )))
        }),
    )
}
