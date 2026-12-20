// Release builds are GUI-only on Windows: no console window appears.
// Debug builds keep the console so eprintln! diagnostics stay visible.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// SparkPC - Commander - egui 0.38 compatible
// Browser-like file explorer with archive browsing and an embedded terminal.

mod archive;
mod config;
mod files;
mod terminal;

use archive::{ArchiveEntry, ArchiveKind, ExtractMsg, ExtractRequest, ExtractSummary};
use config::{Settings, SortMode, ThemePreset};
use eframe::egui;
use eframe::App as EframeApp;
use files::FileEntry;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

struct App {
    settings: Settings,
    view: View,
    cwd: PathBuf,
    entries: Vec<FileEntry>,
    selected: Option<PathBuf>,
    search: String,
    address: String,
    error: Option<String>,
    status: String,
    history: Vec<PathBuf>,
    history_idx: usize,
    // Archive browsing
    archive: Option<(PathBuf, String)>, // (archive file, inner dir)
    archive_entries: Vec<ArchiveEntry>,
    archive_selected: Option<String>,
    archive_total_files: usize,
    archive_total_size: u64,
    archive_total_known: bool,
    // Extraction job
    extract_rx: Option<Receiver<ExtractMsg>>,
    extract_cancel: Option<Arc<AtomicBool>>,
    extract_progress: Option<(usize, usize, String)>,
    extract_summary: Option<ExtractSummary>,
    // Terminal
    terminal: Option<terminal::Terminal>,
    // File actions
    clipboard: Option<Clipboard>,
    confirm_delete: Option<PathBuf>,
    rename_target: Option<PathBuf>,
    rename_text: String,
    rename_focus: bool,
    create_kind: Option<CreateKind>,
    create_text: String,
    create_focus: bool,
    // Settings view state (Chromium-style)
    settings_section: SettingsSection,
    settings_search: String,
    // Tabs
    tabs: Vec<TabState>,
    active_tab: usize,
    // Listing style and preview pane
    file_view: FileViewMode,
    show_preview: bool,
    show_details: bool,
    // System icon cache: key (path or extension) + pixel size.
    icon_cache: HashMap<(String, u16), egui::TextureHandle>,
    // Home page sub-tab (Recent / Favorites / Shared).
    home_tab: HomeTab,
    // Whether Windows' icon font could be loaded (for system glyphs).
    has_icon_font: bool,
    // Vim-style navigation helpers.
    search_focus: bool,
    scroll_to_selected: bool,
    // Help page: section index requested by an anchor link.
    help_jump: Option<usize>,
    // Set by the floating button; consumed by the next scroll area.
    jump_to_top: bool,
    // Last rendered view, used to keep the address bar in sync.
    last_view: View,
    // Application logo texture (assets/icon.png).
    logo: Option<egui::TextureHandle>,
    // Cached image for the preview pane: (path, texture).
    image_preview: Option<(PathBuf, egui::TextureHandle)>,
    // Update check state and its worker channel.
    update_state: UpdateState,
    update_rx: Option<std::sync::mpsc::Receiver<UpdateState>>,
}

/// The browsing state of one tab. The active tab's state lives in the App
/// fields; when switching, the current state is saved back here.
#[derive(Clone)]
struct TabState {
    cwd: PathBuf,
    address: String,
    search: String,
    selected: Option<PathBuf>,
    history: Vec<PathBuf>,
    history_idx: usize,
    archive: Option<(PathBuf, String)>,
    archive_selected: Option<String>,
    view: View,
}

#[derive(Clone)]
struct Clipboard {
    paths: Vec<PathBuf>,
    cut: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum CreateKind {
    Folder,
    File,
}

/// What the central content area is showing - like switching between
/// pages in a browser: a folder view, the terminal, or settings.
#[derive(Clone, Copy, PartialEq)]
enum View {
    Files,
    Terminal,
    Settings,
    Help,
}

/// How the file listing is rendered - the View menu choices.
#[derive(Clone, Copy, PartialEq)]
enum FileViewMode {
    SmallIcons,
    MediumIcons,
    LargeIcons,
    ExtraLargeIcons,
    List,
    Details,
    Tiles,
    Content,
    Miller,
}

impl FileViewMode {
    const ALL: [FileViewMode; 9] = [
        FileViewMode::SmallIcons,
        FileViewMode::MediumIcons,
        FileViewMode::LargeIcons,
        FileViewMode::ExtraLargeIcons,
        FileViewMode::List,
        FileViewMode::Details,
        FileViewMode::Tiles,
        FileViewMode::Content,
        FileViewMode::Miller,
    ];

    fn name(&self) -> &'static str {
        match self {
            FileViewMode::SmallIcons => "Small icons",
            FileViewMode::MediumIcons => "Medium icons",
            FileViewMode::LargeIcons => "Large icons",
            FileViewMode::ExtraLargeIcons => "Extra large icons",
            FileViewMode::List => "List",
            FileViewMode::Details => "Details",
            FileViewMode::Tiles => "Tiles",
            FileViewMode::Content => "Content",
            FileViewMode::Miller => "Miller columns",
        }
    }

    fn icon_size(&self) -> Option<f32> {
        match self {
            FileViewMode::SmallIcons => Some(16.0),
            FileViewMode::MediumIcons => Some(28.0),
            FileViewMode::LargeIcons => Some(44.0),
            FileViewMode::ExtraLargeIcons => Some(72.0),
            _ => None,
        }
    }
}

/// Two-line sidebar text like Windows Quick access: bold name, weak path below.
fn two_line_job(ui: &egui::Ui, name: &str, sub: &str) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        name,
        0.0,
        egui::TextFormat {
            font_id: egui::TextStyle::Body.resolve(ui.style()),
            color: ui.visuals().text_color(),
            ..Default::default()
        },
    );
    job.append(
        &format!("\n{sub}"),
        0.0,
        egui::TextFormat {
            font_id: egui::TextStyle::Small.resolve(ui.style()),
            color: ui.visuals().weak_text_color(),
            ..Default::default()
        },
    );
    job
}

/// Load Windows' own icon font (Segoe Fluent Icons / MDL2 Assets) so we can
/// draw genuine system glyphs, like the Home icon. Returns true on success.
fn setup_system_icon_font(ctx: &egui::Context) -> bool {
    #[cfg(windows)]
    {
        let candidates = [
            "C:\\Windows\\Fonts\\SegoeIcons.ttf", // Windows 11 (Fluent)
            "C:\\Windows\\Fonts\\segmdl2.ttf",    // Windows 10 (MDL2)
        ];
        for path in candidates {
            if let Ok(bytes) = std::fs::read(path) {
                let mut fonts = egui::FontDefinitions::default();
                fonts.font_data.insert(
                    "system_icons".to_string(),
                    std::sync::Arc::new(egui::FontData::from_owned(bytes)),
                );
                fonts.families.insert(
                    egui::FontFamily::Name("system_icons".into()),
                    vec!["system_icons".to_string()],
                );
                ctx.set_fonts(fonts);
                return true;
            }
        }
    }
    let _ = ctx;
    false
}

/// Draw a Windows system glyph from the loaded icon font.
fn system_glyph(ui: &mut egui::Ui, glyph: char, size: f32) {
    ui.label(
        egui::RichText::new(glyph.to_string())
            .font(egui::FontId::new(size, egui::FontFamily::Name("system_icons".into()))),
    );
}

/// Small icon shown on a Home page chip.
#[derive(Clone, Copy)]
enum ChipIcon {
    /// System-icon-font glyph + emoji fallback.
    Glyph(char, &'static str),
    /// Bookmark ribbon, drawn with the painter.
    Bookmark,
}

/// Draw a bookmark ribbon (rectangle with a notch at the bottom).
fn paint_bookmark(
    painter: &egui::Painter,
    center: egui::Pos2,
    size: f32,
    color: egui::Color32,
    bg: egui::Color32,
) {
    let w = size * 0.7;
    let h = size;
    let rect = egui::Rect::from_center_size(center, egui::vec2(w, h));
    painter.rect_filled(rect, 0.0, color);
    let notch = vec![
        egui::pos2(rect.left(), rect.bottom()),
        egui::pos2(rect.right(), rect.bottom()),
        egui::pos2(rect.center().x, rect.bottom() - h * 0.3),
    ];
    painter.add(egui::Shape::convex_polygon(
        notch,
        bg,
        egui::Stroke::NONE,
    ));
}

fn truncate_chars(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

/// Tab label for non-folder views; None for the normal file view.
fn view_title(v: View) -> Option<&'static str> {
    match v {
        View::Files => None,
        View::Terminal => Some("Terminal"),
        View::Settings => Some("Settings"),
        View::Help => Some("Help"),
    }
}

/// Sub-tab on the Home page, like Windows 11 Explorer's Recent/Favorites/Shared.
#[derive(Clone, Copy, PartialEq)]
enum HomeTab {
    Recent,
    Bookmarks,
    Shared,
}

/// Result of the GitHub release update check.
#[derive(Clone, PartialEq)]
enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Failed(String),
}

/// In-app feature guide, shown on the Help page (F1).
const HELP_SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "Navigation",
        &[
            ("Address bar", "Type a path and press Enter. Relative paths resolve from the current folder; ~ expands to your home folder."),
            ("Magic words", "Type Terminal, Settings or Help to switch this tab to that view. Type Home, Desktop, Documents, Downloads, Pictures, Music or Videos to jump to those folders."),
            ("Back / Forward / Up", "History buttons left of the address bar. Alt+Left / Alt+Right and Backspace also work."),
            ("Tabs", "Ctrl+T opens a tab, Ctrl+W closes one (the + and × in the title bar do the same). Each tab remembers its folder, history, search, selection and view."),
            ("Title bar", "Drag empty tab-bar space to move the window, double-click it to maximize, and use the buttons on the right to minimize / maximize / close."),
            ("Window resize", "Drag any window edge or corner."),
        ],
    ),
    (
        "Browsing & views",
        &[
            ("View menu", "In the action row: Small / Medium / Large / Extra large icons, List, Details, Tiles, Content or Miller columns, plus the Preview and Details pane toggles."),
            ("Opening items", "Double-click a folder, archive or file (files open in their default app). Enter opens the selection."),
            ("Home", "The Home folder shows a Quick access page: pinned folders, Recent / Favorites / Shared and your bookmarks. Its View menu offers Tiles and Content."),
            ("Miller columns", "The folder chain as columns; click a folder to descend."),
            ("Preview pane", "Right-hand pane with a content preview of the selected file (text files shown inline) and quick actions."),
            ("Details pane", "Right-hand pane with metadata: type, size, modified date, item count for folders."),
            ("Sidebar", "Places (Home, Desktop, Downloads, Documents, Pictures, Music, Videos), Drives, Bookmarks and Tools. The active folder is the only highlighted entry."),
        ],
    ),
    (
        "Search",
        &[
            ("Search box", "Matches names in the current folder AND its subfolders. Results show paths relative to where you are. Hidden items are skipped unless enabled in Settings. Bounded (500 results, 50k scanned, 24 levels) to stay fast."),
        ],
    ),
    (
        "File actions",
        &[
            ("New folder / file", "The 📁+ Folder and 📄+ File buttons in the action row."),
            ("Rename", "F2 or the Rename button."),
            ("Delete", "Del or the Delete button. Moves to the Recycle Bin, asking first when 'Confirm before deleting' is enabled."),
            ("Copy / Cut / Paste", "Ctrl+C, Ctrl+X, Ctrl+V. Pasted items never overwrite: name collisions get a unique name."),
        ],
    ),
    (
        "Archives",
        &[
            ("Browse", "Double-click a zip / 7z / tar / gz / xz / iso archive to enter it like a folder; Up or Back leaves it."),
            ("Extract", "Extract all, selection or single files into a folder next to the archive. A progress window shows the current file and can cancel the job."),
        ],
    ),
    (
        "Terminal",
        &[
            ("Open", "Ctrl+` or Terminal in the sidebar's Tools section. It is a real shell (PowerShell by default; configure another in Settings)."),
            ("cd here", "Syncs the shell's directory to the folder you are browsing."),
            ("Clear / Restart", "Clears the output or restarts the shell. 'Open external' launches a separate terminal window."),
        ],
    ),
    (
        "Settings",
        &[
            ("Open", "Ctrl+, or the ⚙ button. Sections: Appearance, Files & View, Terminal, Behaviour, Bookmarks, Data, About."),
            ("Search", "The settings search box filters rows across every section."),
            ("Persistence", "Changes save automatically to config.toml in your config folder."),
        ],
    ),
    (
        "Keyboard shortcuts",
        &[
            ("Ctrl+T / Ctrl+W", "New tab / close tab"),
            ("Ctrl+,", "Settings view"),
            ("Ctrl+`", "Terminal view"),
            ("Ctrl+C / Ctrl+X / Ctrl+V", "Copy / cut / paste"),
            ("Del / F2", "Delete / rename"),
            ("F5", "Reload"),
            ("F1", "This help page"),
            ("Alt+← / Alt+→", "Back / forward"),
            ("Esc", "Leave Settings/Terminal/Help back to files"),
        ],
    ),
    (
        "Vim keys (Settings → Behaviour)",
        &[
            ("j / k", "Select next / previous entry"),
            ("h / l", "Go up a folder / open the selection"),
            ("g / G", "Jump to first / last entry"),
            ("/", "Focus the search box"),
        ],
    ),
];

/// Sections in the Chromium-style settings navigation.
#[derive(Clone, Copy, PartialEq)]
enum SettingsSection {
    Appearance,
    FilesView,
    Toolbars,
    Terminal,
    Behaviour,
    Bookmarks,
    Data,
    Updates,
    About,
}

impl SettingsSection {
    const ALL: [SettingsSection; 9] = [
        SettingsSection::Appearance,
        SettingsSection::FilesView,
        SettingsSection::Toolbars,
        SettingsSection::Terminal,
        SettingsSection::Behaviour,
        SettingsSection::Bookmarks,
        SettingsSection::Data,
        SettingsSection::Updates,
        SettingsSection::About,
    ];

    fn title(&self) -> &'static str {
        match self {
            SettingsSection::Appearance => "Appearance",
            SettingsSection::FilesView => "Files & View",
            SettingsSection::Toolbars => "Toolbars & Tabs",
            SettingsSection::Terminal => "Terminal",
            SettingsSection::Behaviour => "Behaviour",
            SettingsSection::Bookmarks => "Bookmarks",
            SettingsSection::Data => "Data",
            SettingsSection::Updates => "Updates",
            SettingsSection::About => "About",
        }
    }

    /// Row labels used to decide whether the section matches a search.
    fn keywords(&self) -> &'static [&'static str] {
        match self {
            SettingsSection::Appearance => &["Theme", "Zoom"],
            SettingsSection::FilesView => &[
                "Show hidden files",
                "Show sidebar",
                "Show status bar",
                "New tabs open in",
                "Sort by",
                "Descending",
            ],
            SettingsSection::Terminal => &[
                "Open terminal view at startup",
                "Font size",
                "Shell",
            ],
            SettingsSection::Toolbars => &[
                "Show tabs",
                "Show navigation buttons",
                "Show address bar",
                "Show search box",
                "Show action buttons",
                "Toolbar height",
            ],
            SettingsSection::Behaviour => &["Confirm before deleting", "Vim key bindings"],
            SettingsSection::Bookmarks => &["Bookmarks", "Bookmark this folder"],
            SettingsSection::Data => &["Config file", "Clear recent items", "Reset all settings"],
            SettingsSection::Updates => &["Version", "Check for updates", "System updater"],
            SettingsSection::About => &["egui"],
        }
    }
}

/// A Chromium-style settings card: a bordered group holding rows.
fn settings_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).show(ui, add);
}

/// One settings row: label on the left, control right-aligned.
fn settings_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add);
    });
}

/// Small rounded metadata badge, like Windows' preview pane chips.
fn meta_chip(ui: &mut egui::Ui, text: &str) {
    let font = egui::TextStyle::Small.resolve(ui.style());
    let color = ui.visuals().text_color();
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let pad = egui::vec2(6.0, 3.0);
    let (rect, _) = ui.allocate_exact_size(galley.size() + pad * 2.0, egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 4.0, ui.visuals().widgets.inactive.weak_bg_fill);
    ui.painter().galley(rect.min + pad, galley, color);
}

enum RowAction {
    Select(PathBuf),
    Open(PathBuf),
}

enum ArchiveAction {
    Select(String),
    Descend(String),
    Extract(Vec<String>),
}

impl App {
    fn new(_cc: &eframe::CreationContext, _startup: Option<String>) -> Self {
        let has_icon_font = setup_system_icon_font(&_cc.egui_ctx);
        // Apply the saved theme before anything is drawn, so widgets
        // (tabs, chips, buttons) use the theme's colors from the first frame.
        Settings::load().apply(&_cc.egui_ctx);
        let logo = image::load_from_memory(include_bytes!("../assets/icon.png"))
            .ok()
            .map(|img| {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_image =
                    egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                _cc.egui_ctx.load_texture(
                    "app_logo",
                    color_image,
                    egui::TextureOptions::LINEAR,
                )
            });
        let settings = Settings::load();
        let start = settings
            .last_path
            .clone()
            .filter(|p| p.is_dir())
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let address = start.display().to_string();
        // Always start in Files view (home folder) by default;
        // users who want Terminal at startup can enable it in Settings → Behaviour.
        let view = View::Files;
        let show_preview = settings.show_preview;
        let show_details = settings.show_details;
        let mut app = Self {
            settings,
            view,
            cwd: start,
            entries: Vec::new(),
            selected: None,
            search: String::new(),
            address,
            error: None,
            status: String::new(),
            history: Vec::new(),
            history_idx: 0,
            archive: None,
            archive_entries: Vec::new(),
            archive_selected: None,
            archive_total_files: 0,
            archive_total_size: 0,
            archive_total_known: true,
            extract_rx: None,
            extract_cancel: None,
            extract_progress: None,
            extract_summary: None,
            terminal: None,
            clipboard: None,
            confirm_delete: None,
            rename_target: None,
            rename_text: String::new(),
            rename_focus: false,
            create_kind: None,
            create_text: String::new(),
            create_focus: false,
            settings_section: SettingsSection::Appearance,
            settings_search: String::new(),
            tabs: Vec::new(),
            active_tab: 0,
            file_view: FileViewMode::Details,
            show_preview,
            show_details,
            icon_cache: HashMap::new(),
            home_tab: HomeTab::Recent,
            has_icon_font,
            search_focus: false,
            scroll_to_selected: false,
            help_jump: None,
            jump_to_top: false,
            last_view: View::Files,
            logo,
            image_preview: None,
            update_state: UpdateState::Idle,
            update_rx: None,
        };
        app.history.push(app.cwd.clone());
        app.tabs.push(TabState {
            cwd: app.cwd.clone(),
            address: app.address.clone(),
            search: String::new(),
            selected: None,
            history: app.history.clone(),
            history_idx: 0,
            archive: None,
            archive_selected: None,
            view: app.view,
        });
        app.refresh();
        if app.view == View::Terminal {
            app.ensure_terminal();
        }
        app
    }

    fn in_archive(&self) -> bool {
        self.archive.is_some()
    }

    /// True when the current folder is the user's Home folder (and the
    /// Home page is therefore shown).
    fn at_home(&self) -> bool {
        !self.in_archive() && dirs::home_dir().map(|h| self.cwd == h).unwrap_or(false)
    }

    fn refresh(&mut self) {
        if let Some((apath, inner)) = self.archive.clone() {
            let Some(kind) = ArchiveKind::from_path(&apath) else {
                self.archive = None;
                self.refresh();
                return;
            };
            match archive::list_dir(
                kind,
                &apath,
                &inner,
                &self.search,
                self.settings.sort_mode,
                self.settings.sort_descending,
            ) {
                Ok(listing) => {
                    self.address = if inner.is_empty() {
                        apath.display().to_string()
                    } else {
                        format!("{} › {}", apath.display(), inner)
                    };
                    self.status = format!(
                        "{} item(s) in {} [{}]",
                        listing.entries.len(),
                        apath
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        kind.label()
                    );
                    self.archive_entries = listing.entries;
                    self.archive_total_files = listing.total_files;
                    self.archive_total_size = listing.total_size;
                    self.archive_total_known = listing.total_size_known;
                    self.error = None;
                }
                Err(e) => {
                    self.archive_entries.clear();
                    self.error = Some(e);
                }
            }
            return;
        }
        let result = if self.search.trim().is_empty() {
            files::read_entries(
                &self.cwd,
                self.settings.show_hidden,
                "",
                self.settings.sort_mode,
                self.settings.sort_descending,
            )
        } else {
            // With a search term, look inside subfolders too.
            files::search_recursive(
                &self.cwd,
                self.settings.show_hidden,
                &self.search,
                self.settings.sort_mode,
                self.settings.sort_descending,
            )
        };
        match result {
            Ok(entries) => {
                self.status = if self.search.trim().is_empty() {
                    format!("{} item(s) in {}", entries.len(), self.cwd.display())
                } else {
                    format!(
                        "{} match(es) for '{}' in {} (incl. subfolders)",
                        entries.len(),
                        self.search,
                        self.cwd.display()
                    )
                };
                self.entries = entries;
                self.error = None;
            }
            Err(e) => {
                self.entries.clear();
                self.error = Some(e);
            }
        }
    }

    fn navigate(&mut self, path: PathBuf) {
        let path = files::expand_tilde(&path.display().to_string());
        let path = if path.is_absolute() {
            path
        } else {
            self.cwd.join(path)
        };
        if !path.is_dir() {
            self.error = Some(format!("Not a folder: {}", path.display()));
            return;
        }
        self.archive = None;
        self.view = View::Files;
        self.history.truncate(self.history_idx + 1);
        self.history.push(path.clone());
        self.history_idx = self.history.len() - 1;
        self.cwd = path;
        self.address = self.cwd.display().to_string();
        self.selected = None;
        self.settings.last_path = Some(self.cwd.clone());
        self.refresh();
    }

    fn enter_archive(&mut self, path: PathBuf) {
        self.archive = Some((path, String::new()));
        self.archive_selected = None;
        self.selected = None;
        self.search.clear();
        self.view = View::Files;
        self.refresh();
    }

    fn go_back(&mut self) {
        if self.in_archive() {
            self.go_up();
            return;
        }
        if self.history_idx > 0 {
            self.history_idx -= 1;
            self.cwd = self.history[self.history_idx].clone();
            self.address = self.cwd.display().to_string();
            self.selected = None;
            self.refresh();
        }
    }

    fn go_forward(&mut self) {
        if self.history_idx + 1 < self.history.len() {
            self.history_idx += 1;
            self.cwd = self.history[self.history_idx].clone();
            self.address = self.cwd.display().to_string();
            self.selected = None;
            self.refresh();
        }
    }

    fn go_up(&mut self) {
        if let Some((apath, inner)) = self.archive.clone() {
            if inner.is_empty() {
                self.archive = None;
                self.address = self.cwd.display().to_string();
                self.refresh();
            } else {
                let parent = inner
                    .rsplit_once('/')
                    .map(|(p, _)| p.to_string())
                    .unwrap_or_default();
                self.archive = Some((apath, parent));
                self.archive_selected = None;
                self.refresh();
            }
        } else if let Some(parent) = self.cwd.parent() {
            self.navigate(parent.to_path_buf());
        }
    }

    /// Record a file the user opened, like Windows' Recent items.
    fn note_recent(&mut self, path: &Path) {
        if path.is_dir() {
            return;
        }
        self.settings.recent.retain(|p| p != path);
        self.settings.recent.insert(0, path.to_path_buf());
        self.settings.recent.truncate(20);
        self.settings.save();
    }

    fn open_path(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.navigate(path);
        } else if ArchiveKind::from_path(&path).is_some() {
            self.note_recent(&path);
            self.enter_archive(path);
        } else {
            self.note_recent(&path);
            if let Err(e) = open::that(&path) {
                self.error = Some(format!("Cannot open {}: {e}", path.display()));
            }
        }
    }

    fn submit_address(&mut self) {
        let text = self.address.trim().to_string();
        if text.is_empty() {
            return;
        }
        // Magic words: switch this tab to a view or jump to a known folder.
        if text.eq_ignore_ascii_case("terminal") {
            self.view = View::Terminal;
            self.settings.terminal_open = true;
            self.ensure_terminal();
            return;
        }
        if text.eq_ignore_ascii_case("settings") {
            self.view = View::Settings;
            return;
        }
        if text.eq_ignore_ascii_case("help") {
            self.view = View::Help;
            return;
        }
        let known: [(&str, Option<PathBuf>); 7] = [
            ("home", dirs::home_dir()),
            ("desktop", dirs::desktop_dir()),
            ("documents", dirs::document_dir()),
            ("downloads", dirs::download_dir()),
            ("pictures", dirs::picture_dir()),
            ("music", dirs::audio_dir()),
            ("videos", dirs::video_dir()),
        ];
        for (word, path) in known {
            if text.eq_ignore_ascii_case(word) {
                match path {
                    Some(dir) => self.navigate(dir),
                    None => self.error = Some(format!("No {word} folder on this system.")),
                }
                return;
            }
        }
        if let Some((apath, _)) = self.archive.clone() {
            let disp = apath.display().to_string();
            if let Some(rest) = text.strip_prefix(&disp) {
                let rest = rest.trim_start_matches(['›', '/', '\\', ' ']);
                self.archive = Some((apath, rest.trim_matches('/').to_string()));
                self.archive_selected = None;
                self.refresh();
                return;
            }
        }
        let p = files::expand_tilde(&text);
        if p.is_dir() {
            self.navigate(p);
        } else if p.is_file() && ArchiveKind::from_path(&p).is_some() {
            self.enter_archive(p);
        } else {
            self.error = Some(format!("No such folder: {text}"));
        }
    }

    fn ensure_terminal(&mut self) {
        if self.terminal.is_none() {
            let cwd = self.cwd.clone();
            match terminal::Terminal::spawn(&self.settings.shell.clone(), &cwd, 24, 120) {
                Ok(t) => self.terminal = Some(t),
                Err(e) => self.error = Some(format!("Terminal failed to start: {e}")),
            }
        }
    }

    fn start_extract(&mut self, selections: Vec<String>) {
        let Some((apath, _)) = self.archive.clone() else {
            return;
        };
        let Some(kind) = ArchiveKind::from_path(&apath) else {
            return;
        };
        let stem = archive::strip_archive_suffix(
            &apath
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
        );
        let dirname = if stem.trim().is_empty() {
            "extracted".to_string()
        } else {
            stem
        };
        let dest = apath
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join(dirname);
        if let Err(e) = std::fs::create_dir_all(&dest) {
            self.error = Some(format!("Cannot create {}: {e}", dest.display()));
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let req = ExtractRequest {
            archive: apath,
            kind,
            selections,
            dest: dest.clone(),
            overwrite: false,
        };
        let cancel_thread = cancel.clone();
        std::thread::spawn(move || archive::extract(req, tx, cancel_thread));
        self.extract_rx = Some(rx);
        self.extract_cancel = Some(cancel);
        self.extract_progress = None;
        self.extract_summary = None;
        self.status = format!("Extracting to {}", dest.display());
    }

    fn poll_extract(&mut self) {
        let mut msgs = Vec::new();
        if let Some(rx) = &self.extract_rx {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            match m {
                ExtractMsg::Progress { done, total, name } => {
                    self.extract_progress = Some((done, total, name));
                }
                ExtractMsg::Finished(summary) => {
                    self.status = format!(
                        "Extracted {} file(s), {}",
                        summary.extracted,
                        files::format_size(summary.bytes)
                    );
                    self.extract_summary = Some(summary);
                    self.extract_progress = None;
                    self.extract_rx = None;
                    self.extract_cancel = None;
                }
            }
        }
    }

    fn copy_selection(&mut self, cut: bool) {
        if let Some(sel) = self.selected.clone() {
            self.clipboard = Some(Clipboard {
                paths: vec![sel],
                cut,
            });
            self.status = if cut { "Cut 1 item".to_string() } else { "Copied 1 item".to_string() };
        }
    }

    fn paste(&mut self) {
        let Some(clip) = self.clipboard.clone() else {
            return;
        };
        let dest_dir = self.cwd.clone();
        let mut errors: Vec<String> = Vec::new();
        let mut moved_all = true;
        for src in &clip.paths {
            if !src.exists() {
                continue;
            }
            let Some(name) = src.file_name() else {
                continue;
            };
            if clip.cut && src.parent() == Some(dest_dir.as_path()) {
                continue;
            }
            let dest = files::unique_path(&dest_dir, &name.to_string_lossy());
            let result = if clip.cut {
                files::move_path(src, &dest)
            } else {
                files::copy_recursive(src, &dest)
            };
            if let Err(e) = result {
                errors.push(e);
                moved_all = false;
            }
        }
        if clip.cut && moved_all {
            self.clipboard = None;
        }
        if errors.is_empty() {
            self.status = "Pasted".to_string();
            self.error = None;
        } else {
            self.error = Some(errors.join("\n"));
        }
        self.refresh();
    }

    fn request_delete(&mut self) {
        let Some(sel) = self.selected.clone() else {
            return;
        };
        if self.settings.confirm_delete {
            self.confirm_delete = Some(sel);
        } else {
            self.do_delete(sel);
        }
    }

    fn do_delete(&mut self, path: PathBuf) {
        match trash::delete(&path) {
            Ok(()) => {
                self.status = format!("Moved to recycle bin: {}", path.display());
                self.error = None;
                if self.selected.as_deref() == Some(path.as_path()) {
                    self.selected = None;
                }
                self.refresh();
            }
            Err(e) => self.error = Some(format!("Delete failed ({}): {e}", path.display())),
        }
    }

    fn begin_rename(&mut self) {
        if let Some(sel) = self.selected.clone() {
            self.rename_text = sel
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.rename_target = Some(sel);
            self.rename_focus = true;
        }
    }

    fn submit_rename(&mut self) {
        let Some(target) = self.rename_target.clone() else {
            return;
        };
        let name = self.rename_text.trim().to_string();
        if name.is_empty() || name.contains('/') || name.contains('\\') {
            self.error = Some("Invalid name: use a plain name without separators.".to_string());
            return;
        }
        let Some(parent) = target.parent().map(|p| p.to_path_buf()) else {
            self.error = Some("Cannot rename here.".to_string());
            return;
        };
        let dest = parent.join(&name);
        if dest.exists() && dest != target {
            self.error = Some(format!("'{}' already exists.", dest.display()));
            return;
        }
        match std::fs::rename(&target, &dest) {
            Ok(()) => {
                self.rename_target = None;
                self.selected = Some(dest.clone());
                self.status = format!("Renamed to '{}'", dest.display());
                self.error = None;
                self.refresh();
            }
            Err(e) => self.error = Some(format!("Rename failed: {e}")),
        }
    }

    fn begin_create(&mut self, kind: CreateKind) {
        self.create_kind = Some(kind);
        self.create_text = match kind {
            CreateKind::Folder => "New Folder".to_string(),
            CreateKind::File => "New File.txt".to_string(),
        };
        self.create_focus = true;
    }

    fn submit_create(&mut self) {
        let Some(kind) = self.create_kind else {
            return;
        };
        let name = self.create_text.trim().to_string();
        if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
            self.error = Some("Invalid name: use a plain name without separators.".to_string());
            return;
        }
        let target = self.cwd.join(&name);
        if target.exists() {
            self.error = Some(format!("'{}' already exists here.", target.display()));
            return;
        }
        let result = match kind {
            CreateKind::Folder => std::fs::create_dir(&target),
            CreateKind::File => std::fs::File::create_new(&target).map(|_| ()),
        };
        match result {
            Ok(()) => {
                self.create_kind = None;
                self.selected = Some(target.clone());
                self.status = format!("Created {}", target.display());
                self.error = None;
                self.refresh();
            }
            Err(e) => self.error = Some(format!("Create failed: {e}")),
        }
    }

    fn entry_count_label(&self) -> String {
        if self.in_archive() {
            let dirs = self.archive_entries.iter().filter(|e| e.is_dir).count();
            let files = self.archive_entries.len() - dirs;
            let size = if self.archive_total_known {
                files::format_size(self.archive_total_size)
            } else {
                "≥ ?".to_string()
            };
            format!(
                "{dirs} folder(s), {files} file(s) · {} total · {size}",
                self.archive_total_files
            )
        } else {
            let dirs = self.entries.iter().filter(|e| e.is_dir).count();
            let files = self.entries.len() - dirs;
            format!("{dirs} folder(s), {files} file(s)")
        }
    }

    // --- UI sections ---

    // --- Tabs ---

    fn short_title(s: &str) -> String {
        let mut out: String = s.chars().take(28).collect();
        if s.chars().count() > 28 {
            out.push('…');
        }
        out
    }

    fn current_title(&self) -> String {
        if let Some(t) = view_title(self.view) {
            return t.to_string();
        }
        let raw = if let Some((a, inner)) = &self.archive {
            let name = a
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if inner.is_empty() {
                name
            } else {
                format!("{} › {}", name, inner)
            }
        } else {
            self.cwd
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.cwd.display().to_string())
        };
        Self::short_title(&raw)
    }

    fn tab_title(&self, i: usize) -> String {
        if i == self.active_tab {
            return self.current_title();
        }
        if let Some(t) = view_title(self.tabs[i].view) {
            return t.to_string();
        }
        let t = &self.tabs[i];
        let raw = if let Some((a, inner)) = &t.archive {
            let name = a
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if inner.is_empty() {
                name
            } else {
                format!("{} › {}", name, inner)
            }
        } else {
            t.cwd
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| t.cwd.display().to_string())
        };
        Self::short_title(&raw)
    }

    fn save_active_tab(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.active_tab) {
            t.cwd = self.cwd.clone();
            t.address = self.address.clone();
            t.search = self.search.clone();
            t.selected = self.selected.clone();
            t.history = self.history.clone();
            t.history_idx = self.history_idx;
            t.archive = self.archive.clone();
            t.archive_selected = self.archive_selected.clone();
            t.view = self.view;
        }
    }

    fn load_tab(&mut self, idx: usize) {
        if let Some(t) = self.tabs.get(idx).cloned() {
            self.active_tab = idx;
            self.cwd = t.cwd;
            self.address = t.address;
            self.search = t.search;
            self.selected = t.selected;
            self.history = t.history;
            self.history_idx = t.history_idx;
            self.archive = t.archive;
            self.archive_selected = t.archive_selected;
            self.view = t.view;
            self.refresh();
        }
    }

    fn switch_tab(&mut self, idx: usize) {
        if idx == self.active_tab || idx >= self.tabs.len() {
            return;
        }
        self.save_active_tab();
        self.load_tab(idx);
    }

    fn new_tab(&mut self) {
        self.save_active_tab();
        // New tabs open in the configured default directory (if set and
        // still valid), otherwise in the current folder.
        let start = self
            .settings
            .default_dir
            .clone()
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.cwd.clone());
        let t = TabState {
            cwd: start.clone(),
            address: start.display().to_string(),
            search: String::new(),
            selected: None,
            history: vec![start],
            history_idx: 0,
            archive: None,
            archive_selected: None,
            view: View::Files,
        };
        self.tabs.push(t);
        let idx = self.tabs.len() - 1;
        self.load_tab(idx);
        self.view = View::Files;
    }

    fn close_tab(&mut self, idx: usize) {
        if self.tabs.len() <= 1 || idx >= self.tabs.len() {
            return;
        }
        if idx != self.active_tab {
            self.save_active_tab();
        }
        self.tabs.remove(idx);
        if idx < self.active_tab {
            self.active_tab -= 1;
        }
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        self.load_tab(self.active_tab);
    }

    /// Chromium-style title bar: tabs on the left, window controls on the
    /// right, and the empty space is draggable to move the window.
    fn tab_strip(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut action: Option<(u8, usize)> = None;
        ui.horizontal(|ui| {
            let tab_h = (self.settings.toolbar_height + 4.0).max(24.0);
            if self.settings.show_tabs {
                let spacing = ui.spacing().item_spacing.x;
                ui.spacing_mut().item_spacing.x = 2.0;
                for i in 0..self.tabs.len() {
                let active = i == self.active_tab;
                let (tab_path, tab_is_dir) = if i == self.active_tab {
                    match &self.archive {
                        Some((a, _)) => (a.clone(), false),
                        None => (self.cwd.clone(), true),
                    }
                } else {
                    let t = &self.tabs[i];
                    match &t.archive {
                        Some((a, _)) => (a.clone(), false),
                        None => (t.cwd.clone(), true),
                    }
                };
                let icon_id = self.icon_texture(&ctx, &tab_path, tab_is_dir, 16);
                let raw = self.tab_title(i);
                let title = if icon_id.is_none() {
                    format!("{} {}", if tab_is_dir { "📁" } else { "📦" }, raw)
                } else {
                    raw
                };
                let font = egui::TextStyle::Body.resolve(ui.style());
                let text_color = if active {
                    ui.visuals().strong_text_color()
                } else {
                    ui.visuals().text_color()
                };
                let galley = ui
                    .painter()
                    .layout_no_wrap(title, font.clone(), text_color);
                let pad = 10.0;
                let close_w = 22.0;
                // The active tab is taller so it sticks out of the strip.
                let h = if active { tab_h + 4.0 } else { tab_h };
                let icon_w = if icon_id.is_some() { 18.0 } else { 0.0 };
                let w = galley.size().x + pad * 2.0 + close_w + icon_w;
                let (rect, tab_resp) =
                    ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
                // Pop-out appearance: every tab is a pill; the active one is
                // taller, filled, outlined and underlined.
                let bg = if active {
                    ui.visuals().selection.bg_fill
                } else if tab_resp.hovered() {
                    ui.visuals().widgets.hovered.weak_bg_fill
                } else {
                    ui.visuals().widgets.inactive.weak_bg_fill
                };
                ui.painter().rect_filled(rect, 6.0, bg);
                if active {
                    ui.painter().rect_stroke(
                        rect,
                        6.0,
                        egui::Stroke::new(1.0, ui.visuals().selection.stroke.color),
                        egui::StrokeKind::Inside,
                    );
                    let underline = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 6.0, rect.bottom() - 2.0),
                        egui::pos2(rect.right() - 6.0, rect.bottom()),
                    );
                    ui.painter()
                        .rect_filled(underline, 1.0, ui.visuals().selection.stroke.color);
                }
                if let Some(id) = icon_id {
                    let icon_rect = egui::Rect::from_min_size(
                        rect.min + egui::vec2(pad, (h - 16.0) / 2.0),
                        egui::vec2(16.0, 16.0),
                    );
                    ui.painter().image(
                        id,
                        icon_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                let text_pos = rect.min + egui::vec2(pad + icon_w, (h - galley.size().y) / 2.0);
                ui.painter().galley(text_pos, galley, text_color);
                // Close button drawn inside the tab, like a web browser.
                let close_rect = egui::Rect::from_min_size(
                    egui::pos2(rect.right() - close_w, rect.top()),
                    egui::vec2(close_w, h),
                );
                let close_resp = ui.interact(
                    close_rect,
                    ui.id().with(("tab_close", i)),
                    egui::Sense::click(),
                );
                let x_color = if close_resp.hovered() {
                    egui::Color32::WHITE
                } else {
                    text_color.gamma_multiply(0.6)
                };
                ui.painter().text(
                    close_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "×",
                    font,
                    x_color,
                );
                let tab_resp = tab_resp.on_hover_text(self.tabs[i].cwd.display().to_string());
                if close_resp.clicked() {
                    action = Some((1, i));
                } else if tab_resp.clicked() {
                    action = Some((0, i));
                }
            }
            ui.spacing_mut().item_spacing.x = spacing;
            if ui
                .small_button("＋")
                .on_hover_text("New tab (Ctrl+T)")
                .clicked()
            {
                action = Some((2, 0));
            }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("✕").on_hover_text("Close window").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                if ui
                    .button(if maximized { "❐" } else { "□" })
                    .on_hover_text("Maximize / restore")
                    .clicked()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
                if ui.button("─").on_hover_text("Minimize").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                // Remaining title-bar space: drag moves the window,
                // double-click toggles maximize.
                let drag = ui.allocate_response(ui.available_size(), egui::Sense::click_and_drag());
                if drag.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
            });
        });
        match action {
            Some((0, i)) => self.switch_tab(i),
            Some((1, i)) => self.close_tab(i),
            Some((2, _)) => self.new_tab(),
            _ => {}
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        // Row height is user-configurable in Settings -> Toolbars & Tabs.
        let row_h = self.settings.toolbar_height.clamp(20.0, 44.0);
        ui.spacing_mut().interact_size.y = row_h;
        ui.spacing_mut().button_padding = egui::vec2(8.0, ((row_h - 18.0) / 2.0).max(2.0));
        ui.spacing_mut().item_spacing.y = 6.0;
        let ctx = ui.ctx().clone();
        self.tab_strip(ui, &ctx);
        ui.separator();
        ui.add_space(4.0);
        let nav = self.settings.show_nav_row;
        let addr = self.settings.show_address_bar;
        let search_box = self.settings.show_search_box;
        if nav || addr || search_box {
            ui.horizontal(|ui| {
                // Navigation on the left of the address bar.
                if nav {
                    if ui
                        .add_enabled(self.history_idx > 0 || self.in_archive(), egui::Button::new("←"))
                        .on_hover_text("Back")
                        .clicked()
                    {
                        self.go_back();
                    }
                    if ui
                        .add_enabled(self.history_idx + 1 < self.history.len(), egui::Button::new("→"))
                        .on_hover_text("Forward")
                        .clicked()
                    {
                        self.go_forward();
                    }
                    if ui.button("↑").on_hover_text("Up one level").clicked() {
                        self.go_up();
                    }
                    if ui.button("⟳").on_hover_text("Reload (F5)").clicked() {
                        self.refresh();
                    }
                }
                // Right side of the row: address bar fills the middle and
                // Settings sits at the far right.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("⚙")
                        .on_hover_text("Settings view (Ctrl+,)")
                        .clicked()
                    {
                        self.view = if self.view == View::Settings {
                            View::Files
                        } else {
                            View::Settings
                        };
                    }
                    if search_box {
                        if !self.search.is_empty()
                            && ui.small_button("✕").on_hover_text("Clear filter").clicked()
                        {
                            self.search.clear();
                            self.refresh();
                        }
                        let search_resp = ui.add_sized(
                            [150.0, row_h - 2.0],
                            egui::TextEdit::singleline(&mut self.search)
                                .hint_text("🔍 Search this folder"),
                        );
                        if self.search_focus {
                            search_resp.request_focus();
                            self.search_focus = false;
                        }
                        if search_resp.changed() {
                            self.refresh();
                        }
                    }
                    if addr {
                        let resp = ui.add_sized(
                            [ui.available_width(), row_h - 2.0],
                            egui::TextEdit::singleline(&mut self.address)
                                .hint_text("Path or archive › inner"),
                        );
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.submit_address();
                        }
                    }
                });
            });
        }
        if self.settings.show_action_row {
            ui.horizontal(|ui| {
            let local = !self.in_archive();
            let has_sel = self.selected.is_some() && local;
            if ui.add_enabled(local, egui::Button::new("📁+ Folder")).on_hover_text("New folder").clicked() {
                self.begin_create(CreateKind::Folder);
            }
            if ui.add_enabled(local, egui::Button::new("📄+ File")).on_hover_text("New file").clicked() {
                self.begin_create(CreateKind::File);
            }
            ui.separator();
            if ui.add_enabled(has_sel, egui::Button::new("✏ Rename")).on_hover_text("Rename (F2)").clicked() {
                self.begin_rename();
            }
            if ui.add_enabled(has_sel, egui::Button::new("🗑 Delete")).on_hover_text("Delete to recycle bin (Del)").clicked() {
                self.request_delete();
            }
            ui.separator();
            if ui.add_enabled(has_sel, egui::Button::new("Copy")).on_hover_text("Ctrl+C").clicked() {
                self.copy_selection(false);
            }
            if ui.add_enabled(has_sel, egui::Button::new("Cut")).on_hover_text("Ctrl+X").clicked() {
                self.copy_selection(true);
            }
            if ui
                .add_enabled(self.clipboard.is_some() && local, egui::Button::new("Paste"))
                .on_hover_text("Ctrl+V")
                .clicked()
            {
                self.paste();
            }
            if let Some(c) = &self.clipboard {
                ui.label(
                    egui::RichText::new(format!(
                        "{} item(s) {}",
                        c.paths.len(),
                        if c.cut { "cut" } else { "copied" }
                    ))
                    .weak(),
                );
            }
            if self.in_archive() {
                ui.separator();
                ui.label(egui::RichText::new("archive").strong());
                if ui.button("📦 Extract all").clicked() {
                    self.start_extract(Vec::new());
                }
                if let Some(sel) = self.archive_selected.clone() {
                    if ui.button("📦 Extract selection").clicked() {
                        self.start_extract(vec![sel]);
                    }
                }
            }
            // View menu at the end of the row: listing style + right-hand panes.
            ui.separator();
            ui.menu_button("View ▾", |ui| {
                // The Home page has its own layout - only Tiles and Content
                // make sense there.
                let modes: &[FileViewMode] = if self.at_home() {
                    &[FileViewMode::Tiles, FileViewMode::Content]
                } else {
                    &FileViewMode::ALL
                };
                for mode in modes.iter().copied() {
                    if ui
                        .selectable_label(self.file_view == mode, mode.name())
                        .clicked()
                    {
                        self.file_view = mode;
                    }
                }
                ui.separator();
                if ui
                    .checkbox(&mut self.show_preview, "Preview pane")
                    .changed()
                {
                    self.settings.show_preview = self.show_preview;
                    self.settings.save();
                }
                if ui
                    .checkbox(&mut self.show_details, "Details pane")
                    .changed()
                {
                    self.settings.show_details = self.show_details;
                    self.settings.save();
                }
            });
            });
        }
        ui.add_space(2.0);
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.heading("Places");
        if let Some(home) = dirs::home_dir() {
            let selected = self.cwd == home;
            let resp = ui
                .horizontal(|ui| {
                    if self.has_icon_font {
                        // Windows' own Home glyph (E80F in MDL2/Fluent icons).
                        system_glyph(ui, '\u{E80F}', 16.0);
                    } else if !self.draw_icon(ui, &home, true, 16) {
                        ui.label("🏠");
                    }
                    ui.selectable_label(selected, "Home")
                })
                .inner;
            if resp.clicked() {
                self.navigate(home);
            }
        }
        let places: [(&str, Option<PathBuf>); 6] = [
            ("Desktop", dirs::desktop_dir()),
            ("Downloads", dirs::download_dir()),
            ("Documents", dirs::document_dir()),
            ("Pictures", dirs::picture_dir()),
            ("Music", dirs::audio_dir()),
            ("Videos", dirs::video_dir()),
        ];
        for (label, path) in places {
            if let Some(dir) = path {
                let selected = self.cwd == dir;
                if self.icon_label(ui, &dir, true, 16, selected, label).clicked() {
                    self.navigate(dir);
                }
            }
        }
        ui.separator();
        ui.heading("Drives");
        for drive in files::drives() {
            let label = drive.display().to_string();
            let selected = self.cwd == drive;
            if ui
                .horizontal(|ui| {
                    if !self.draw_icon(ui, &drive, true, 16) {
                        ui.label("💽");
                    }
                    ui.selectable_label(selected, &label)
                })
                .inner
                .clicked()
            {
                self.navigate(drive);
            }
        }
        ui.separator();
        ui.heading("Bookmarks");
        let bookmarks = self.settings.bookmarks.clone();
        for bm in &bookmarks {
            let name = bm
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| bm.display().to_string());
            let selected = self.cwd == *bm;
            if self
                .icon_label(ui, bm, true, 16, selected, name.as_str())
                .on_hover_text(bm.display().to_string())
                .clicked()
            {
                self.navigate(bm.clone());
            }
        }
        if bookmarks.is_empty() {
            ui.label(egui::RichText::new("No bookmarks yet").weak());
        }
        if ui.button("＋ Bookmark this folder").clicked() && !self.settings.bookmarks.contains(&self.cwd) {
            self.settings.bookmarks.push(self.cwd.clone());
            self.settings.save();
        }
        ui.separator();
        ui.heading("Tools");
        let clicked = ui
            .horizontal(|ui| {
                // The terminal's own system icon: the shell executable's icon
                // (PowerShell by default), falling back to the Windows
                // command-prompt glyph.
                let mut drawn = false;
                for exe in [
                    "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                    "C:\\Windows\\System32\\cmd.exe",
                ] {
                    if self.draw_icon(ui, Path::new(exe), false, 16) {
                        drawn = true;
                        break;
                    }
                }
                if !drawn {
                    if self.has_icon_font {
                        system_glyph(ui, '\u{E756}', 16.0); // CommandPrompt
                    } else {
                        ui.label("⌨");
                    }
                }
                ui.selectable_label(self.view == View::Terminal, "Terminal")
            })
            .inner
            .on_hover_text("Terminal view (Ctrl+`)")
            .clicked();
        if clicked {
            self.view = if self.view == View::Terminal {
                View::Files
            } else {
                View::Terminal
            };
            self.settings.terminal_open = self.view == View::Terminal;
            if self.view == View::Terminal {
                self.ensure_terminal();
            }
        }
        if ui
            .horizontal(|ui| {
                if self.has_icon_font {
                    system_glyph(ui, '\u{E897}', 16.0); // Help
                } else {
                    ui.label("❓");
                }
                ui.selectable_label(self.view == View::Help, "Help")
            })
            .inner
            .on_hover_text("Feature guide (F1)")
            .clicked()
        {
            self.view = if self.view == View::Help {
                View::Files
            } else {
                View::Help
            };
        }
    }

    fn file_list(&mut self, ui: &mut egui::Ui) {
        if let Some(err) = &self.error {
            ui.colored_label(egui::Color32::LIGHT_RED, err);
            ui.separator();
        }
        if self.in_archive() {
            self.archive_list(ui);
        } else if self.at_home() {
            self.home_page(ui);
        } else {
            self.local_list(ui);
        }
    }

    /// Windows 11 Home-style page shown when the Home folder is open:
    /// Quick access grid, Recent/Favorites/Shared chips, and the list.
    /// Windows-style pill chip with icon + label for the Home page tabs.
    fn home_chip(&mut self, ui: &mut egui::Ui, tab: HomeTab, label: &str, icon: ChipIcon) {
        let selected = self.home_tab == tab;
        let font = egui::TextStyle::Body.resolve(ui.style());
        let text_color = if selected {
            egui::Color32::WHITE
        } else {
            ui.visuals().text_color()
        };
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), font, text_color);
        let pad = 10.0;
        let icon_w = 18.0;
        let h = 24.0;
        let w = galley.size().x + pad * 2.0 + icon_w;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
        let bg = if selected {
            ui.visuals().selection.bg_fill
        } else if resp.hovered() {
            ui.visuals().widgets.hovered.weak_bg_fill
        } else {
            // Subtle gray pill like Windows' unselected chips.
            ui.visuals().widgets.inactive.weak_bg_fill
        };
        ui.painter().rect_filled(rect, h / 2.0, bg);
        let icon_center = egui::pos2(rect.left() + pad + 6.0, rect.center().y);
        match icon {
            ChipIcon::Glyph(glyph, emoji) => {
                if self.has_icon_font {
                    ui.painter().text(
                        icon_center,
                        egui::Align2::CENTER_CENTER,
                        glyph.to_string(),
                        egui::FontId::new(
                            14.0,
                            egui::FontFamily::Name("system_icons".into()),
                        ),
                        text_color,
                    );
                } else {
                    ui.painter().text(
                        icon_center,
                        egui::Align2::CENTER_CENTER,
                        emoji,
                        egui::FontId::proportional(12.0),
                        text_color,
                    );
                }
            }
            ChipIcon::Bookmark => {
                paint_bookmark(ui.painter(), icon_center, 13.0, text_color, bg);
            }
        }
        ui.painter().galley(
            egui::pos2(
                rect.left() + pad + icon_w,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            text_color,
        );
        if resp.clicked() {
            self.home_tab = tab;
        }
    }

    /// Centered empty-state block: big icon, title, explanation - like the
    /// Windows Home page's empty tabs.
    fn home_empty_state(&mut self, ui: &mut egui::Ui, icon: ChipIcon, title: &str, desc: &str) {
        ui.add_space(48.0);
        ui.vertical_centered(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(56.0, 56.0), egui::Sense::hover());
            let accent = ui.visuals().hyperlink_color;
            match icon {
                ChipIcon::Glyph(glyph, emoji) => {
                    if self.has_icon_font {
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            glyph.to_string(),
                            egui::FontId::new(
                                40.0,
                                egui::FontFamily::Name("system_icons".into()),
                            ),
                            accent,
                        );
                    } else {
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            emoji,
                            egui::FontId::proportional(32.0),
                            accent,
                        );
                    }
                }
                ChipIcon::Bookmark => {
                    paint_bookmark(
                        ui.painter(),
                        rect.center(),
                        40.0,
                        accent,
                        ui.visuals().panel_fill,
                    );
                }
            }
            ui.add_space(10.0);
            ui.label(egui::RichText::new(title).strong());
            ui.add_space(4.0);
            ui.add(egui::Label::new(egui::RichText::new(desc).weak()).wrap());
        });
    }

    fn home_page(&mut self, ui: &mut egui::Ui) {
        let mut nav: Option<PathBuf> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.maybe_jump_top(ui);
                ui.add_space(6.0);
                ui.heading("Quick access");
                ui.add_space(4.0);

                let mut items: Vec<(String, PathBuf, String)> = Vec::new();
                let known: [(&str, Option<PathBuf>); 6] = [
                    ("Desktop", dirs::desktop_dir()),
                    ("Downloads", dirs::download_dir()),
                    ("Documents", dirs::document_dir()),
                    ("Pictures", dirs::picture_dir()),
                    ("Music", dirs::audio_dir()),
                    ("Videos", dirs::video_dir()),
                ];
                for (label, path) in known {
                    if let Some(p) = path {
                        items.push((label.to_string(), p, "Stored locally".to_string()));
                    }
                }
                for bm in &self.settings.bookmarks {
                    let name = bm
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| bm.display().to_string());
                    let sub = bm
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    items.push((name, bm.clone(), sub));
                }

                match self.file_view {
                    FileViewMode::Content => {
                        // Single-column rows with a date on the right, like
                        // Windows 11's Content view.
                        for (name, path, sub) in &items {
                            ui.horizontal(|ui| {
                                if !self.draw_icon(ui, path, true, 32) {
                                    ui.label(egui::RichText::new("📁").size(28.0));
                                }
                                if ui
                                    .selectable_label(false, two_line_job(ui, name, sub))
                                    .clicked()
                                {
                                    nav = Some(path.clone());
                                }
                                let modified = std::fs::metadata(path)
                                    .and_then(|m| m.modified())
                                    .map(files::format_time)
                                    .unwrap_or_default();
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(egui::RichText::new(modified).weak());
                                    },
                                );
                            });
                        }
                    }
                    _ => {
                        // Tiles: icon above a two-line label, in a 3-column grid.
                        egui::Grid::new("quick_access_grid")
                            .num_columns(3)
                            .spacing([28.0, 10.0])
                            .show(ui, |ui| {
                                for (i, (name, path, sub)) in items.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        if !self.draw_icon(ui, path, true, 32) {
                                            ui.label(egui::RichText::new("📁").size(28.0));
                                        }
                                        if ui
                                            .selectable_label(
                                                false,
                                                two_line_job(ui, name, sub),
                                            )
                                            .clicked()
                                        {
                                            nav = Some(path.clone());
                                        }
                                    });
                                    if (i + 1) % 3 == 0 {
                                        ui.end_row();
                                    }
                                }
                            });
                    }
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    self.home_chip(
                        ui,
                        HomeTab::Recent,
                        "Recent",
                        ChipIcon::Glyph('\u{E823}', "🕒"),
                    );
                    self.home_chip(ui, HomeTab::Bookmarks, "Bookmarks", ChipIcon::Bookmark);
                    self.home_chip(
                        ui,
                        HomeTab::Shared,
                        "Shared",
                        ChipIcon::Glyph('\u{E716}', "👥"),
                    );
                });
                ui.separator();

                match self.home_tab {
                    HomeTab::Recent => {
                        let recents: Vec<PathBuf> = self
                            .settings
                            .recent
                            .iter()
                            .filter(|p| p.exists())
                            .cloned()
                            .collect();
                        if recents.is_empty() {
                            self.home_empty_state(
                                ui,
                                ChipIcon::Glyph('\u{E823}', "🕒"),
                                "No recent items",
                                "Files you open will appear here.",
                            );
                        } else {
                            egui::Grid::new("recent_grid")
                                .num_columns(2)
                                .striped(true)
                                .min_col_width(240.0)
                                .show(ui, |ui| {
                                    ui.strong("Name");
                                    ui.strong("Location");
                                    ui.end_row();
                                    for p in &recents {
                                        let name = p
                                            .file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_else(|| p.display().to_string());
                                        if ui.selectable_label(false, &name).clicked() {
                                            nav = Some(p.clone());
                                        }
                                        ui.label(
                                            egui::RichText::new(
                                                p.parent()
                                                    .map(|d| d.display().to_string())
                                                    .unwrap_or_default(),
                                            )
                                            .weak()
                                            .small(),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                    }
                    HomeTab::Bookmarks => {
                        let bookmarks = self.settings.bookmarks.clone();
                        if bookmarks.is_empty() {
                            self.home_empty_state(
                                ui,
                                ChipIcon::Bookmark,
                                "Your bookmarks will appear here",
                                "Select a folder, then click 'Bookmark this folder' to access it here.",
                            );
                        }
                        for bm in &bookmarks {
                            let name = bm
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| bm.display().to_string());
                            if ui
                                .selectable_label(false, two_line_job(ui, &name, &bm.display().to_string()))
                                .clicked()
                            {
                                nav = Some(bm.clone());
                            }
                        }
                    }
                    HomeTab::Shared => {
                        self.home_empty_state(
                            ui,
                            ChipIcon::Glyph('\u{E716}', "👥"),
                            "No shared files yet",
                            "When a file is shared with you, you'll be able to quickly access it here.",
                        );
                    }
                }
            });
        if let Some(path) = nav {
            if path.is_dir() {
                self.navigate(path);
            } else {
                self.open_path(path);
            }
        }
    }

    fn local_list(&mut self, ui: &mut egui::Ui) {
        let entries = self.entries.clone();
        let mut action: Option<RowAction> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.maybe_jump_top(ui);
                match self.file_view {
                    FileViewMode::Details => self.details_rows(ui, &entries, &mut action),
                    FileViewMode::List => self.list_rows(ui, &entries, &mut action),
                    FileViewMode::Content => self.content_rows(ui, &entries, &mut action),
                    FileViewMode::Tiles => self.tile_rows(ui, &entries, &mut action),
                    FileViewMode::Miller => self.miller_columns(ui, &mut action),
                    mode => {
                        let size = mode.icon_size().unwrap_or(28.0);
                        self.icon_rows(ui, &entries, &mut action, size);
                    }
                }
                if self.entries.is_empty() {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("(empty folder)").weak());
                }
            });
        self.scroll_to_selected = false;
        match action {
            Some(RowAction::Select(p)) => self.selected = Some(p),
            Some(RowAction::Open(p)) => self.open_path(p),
            None => {}
        }
        if !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            if let Some(sel) = self.selected.clone() {
                self.open_path(sel);
            }
        }
        if !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::Backspace)) {
            self.go_up();
        }
    }

    fn icon_texture(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        is_dir: bool,
        size: u16,
    ) -> Option<egui::TextureId> {
        let key = if is_dir {
            path.display().to_string()
        } else {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            // Executables/shortcuts have per-file icons - never cache by extension.
            if ext.is_empty() || matches!(ext.as_str(), "exe" | "lnk" | "ico" | "msi") {
                path.display().to_string()
            } else {
                format!(".{ext}")
            }
        };
        if let Some(tex) = self.icon_cache.get(&(key.clone(), size)) {
            return Some(tex.id());
        }
        let icon = file_icon_provider::get_file_icon(path, size).ok()?;
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.pixels,
        );
        let tex = ctx.load_texture(
            format!("file_icon_{key}_{size}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        let id = tex.id();
        self.icon_cache.insert((key, size), tex);
        Some(id)
    }

    /// Draw a system icon. Returns false when none could be loaded so the
    /// caller can fall back to a text glyph.
    fn draw_icon(&mut self, ui: &mut egui::Ui, path: &Path, is_dir: bool, size: u16) -> bool {
        let ctx = ui.ctx().clone();
        match self.icon_texture(&ctx, path, is_dir, size) {
            Some(id) => {
                let px = size as f32;
                ui.add(egui::Image::new((id, egui::vec2(px, px))));
                true
            }
            None => false,
        }
    }

    /// Icon + selectable text on one row; returns the label response.
    fn icon_label(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        is_dir: bool,
        size: u16,
        selected: bool,
        text: impl Into<egui::WidgetText>,
    ) -> egui::Response {
        ui.horizontal(|ui| {
            if !self.draw_icon(ui, path, is_dir, size) {
                ui.label(if is_dir { "📁" } else { "📄" });
            }
            ui.selectable_label(selected, text)
        })
        .inner
    }

    fn row_name(&mut self, ui: &mut egui::Ui, entry: &FileEntry, action: &mut Option<RowAction>) {
        let is_selected = self.selected.as_deref() == Some(entry.path.as_path());
        let resp = self.icon_label(
            ui,
            &entry.path,
            entry.is_dir,
            16,
            is_selected,
            entry.name.as_str(),
        );
        if resp.clicked() {
            *action = Some(RowAction::Select(entry.path.clone()));
        }
        if resp.double_clicked() {
            *action = Some(RowAction::Open(entry.path.clone()));
        }
        if is_selected && self.scroll_to_selected {
            resp.scroll_to_me(None);
        }
    }

    fn details_rows(
        &mut self,
        ui: &mut egui::Ui,
        entries: &[FileEntry],
        action: &mut Option<RowAction>,
    ) {
        egui::Grid::new("file_grid")
            .num_columns(4)
            .striped(true)
            .min_col_width(60.0)
            .show(ui, |ui| {
                ui.strong("Name");
                ui.strong("Type");
                ui.strong("Size");
                ui.strong("Modified");
                ui.end_row();
                for entry in entries {
                    self.row_name(ui, entry, action);
                    ui.label(files::kind_label(entry));
                    ui.label(if entry.is_dir {
                        String::new()
                    } else {
                        files::format_size(entry.size)
                    });
                    ui.label(entry.modified.map(files::format_time).unwrap_or_default());
                    ui.end_row();
                }
            });
    }

    fn list_rows(&mut self, ui: &mut egui::Ui, entries: &[FileEntry], action: &mut Option<RowAction>) {
        for entry in entries {
            self.row_name(ui, entry, action);
        }
    }

    fn content_rows(
        &mut self,
        ui: &mut egui::Ui,
        entries: &[FileEntry],
        action: &mut Option<RowAction>,
    ) {
        for entry in entries {
            ui.horizontal(|ui| {
                self.row_name(ui, entry, action);
                ui.label(
                    egui::RichText::new(format!(
                        "{} · {} · {}",
                        files::kind_label(entry),
                        if entry.is_dir {
                            String::new()
                        } else {
                            files::format_size(entry.size)
                        },
                        entry.modified.map(files::format_time).unwrap_or_default()
                    ))
                    .weak()
                    .small(),
                );
            });
        }
    }

    fn tile_rows(&mut self, ui: &mut egui::Ui, entries: &[FileEntry], action: &mut Option<RowAction>) {
        for entry in entries {
            ui.horizontal(|ui| {
                let icon_resp = if !self.draw_icon(ui, &entry.path, entry.is_dir, 32) {
                    ui.add(
                        egui::Button::new(
                            egui::RichText::new(if entry.is_dir { "📁" } else { "📄" })
                                .size(32.0),
                        )
                        .frame(false),
                    )
                } else {
                    // The image itself doesn't need click handling; the
                    // label below carries selection.
                    ui.allocate_response(egui::Vec2::ZERO, egui::Sense::hover())
                };
                ui.vertical(|ui| {
                    let is_selected = self.selected.as_deref() == Some(entry.path.as_path());
                    let resp = ui.selectable_label(
                        is_selected,
                        egui::RichText::new(&entry.name).strong(),
                    );
                    if resp.clicked() || icon_resp.clicked() {
                        *action = Some(RowAction::Select(entry.path.clone()));
                    }
                    if resp.double_clicked() || icon_resp.double_clicked() {
                        *action = Some(RowAction::Open(entry.path.clone()));
                    }
                    ui.label(
                        egui::RichText::new(format!(
                            "{} · {} · {}",
                            files::kind_label(entry),
                            if entry.is_dir {
                                String::new()
                            } else {
                                files::format_size(entry.size)
                            },
                            entry.modified.map(files::format_time).unwrap_or_default()
                        ))
                        .weak()
                        .small(),
                    );
                });
            });
            ui.separator();
        }
    }

    fn icon_rows(
        &mut self,
        ui: &mut egui::Ui,
        entries: &[FileEntry],
        action: &mut Option<RowAction>,
        icon_size: f32,
    ) {
        let cell_w = (icon_size + 48.0).max(76.0);
        let name_size = (icon_size * 0.35).clamp(10.0, 14.0);
        let icon_px = icon_size as u16;
        ui.horizontal_wrapped(|ui| {
            for entry in entries {
                ui.vertical(|ui| {
                    ui.set_width(cell_w);
                    ui.set_max_width(cell_w);
                    if !self.draw_icon(ui, &entry.path, entry.is_dir, icon_px) {
                        ui.label(
                            egui::RichText::new(if entry.is_dir { "📁" } else { "📄" })
                                .size(icon_size),
                        );
                    }
                    let is_selected = self.selected.as_deref() == Some(entry.path.as_path());
                    let color = if is_selected {
                        ui.visuals().selection.bg_fill
                    } else {
                        ui.visuals().text_color()
                    };
                    let name_resp = ui.add(
                        egui::Label::new(
                            egui::RichText::new(truncate_chars(&entry.name, 14))
                                .size(name_size)
                                .color(color),
                        )
                        .sense(egui::Sense::click()),
                    );
                    if name_resp.clicked() {
                        *action = Some(RowAction::Select(entry.path.clone()));
                    }
                    if name_resp.double_clicked() {
                        *action = Some(RowAction::Open(entry.path.clone()));
                    }
                });
            }
        });
    }

    fn miller_columns(&mut self, ui: &mut egui::Ui, action: &mut Option<RowAction>) {
        // Ancestor chain (capped) as columns, current folder last.
        let mut chain: Vec<PathBuf> = Vec::new();
        let mut p = self.cwd.clone();
        while let Some(parent) = p.parent() {
            chain.push(parent.to_path_buf());
            p = parent.to_path_buf();
        }
        chain.reverse();
        let start = chain.len().saturating_sub(3);
        let columns: Vec<(PathBuf, Vec<FileEntry>)> = chain[start..]
            .iter()
            .map(|dir| {
                let entries = files::read_entries(
                    dir,
                    self.settings.show_hidden,
                    "",
                    self.settings.sort_mode,
                    self.settings.sort_descending,
                )
                .unwrap_or_default();
                (dir.clone(), entries)
            })
            .collect();
        let current = self.entries.clone();
        egui::ScrollArea::horizontal().show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (dir, entries) in &columns {
                    ui.vertical(|ui| {
                        ui.set_min_width(180.0);
                        ui.set_max_width(180.0);
                        ui.strong(
                            dir.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| dir.display().to_string()),
                        );
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .id_salt(dir.display().to_string())
                            .show(ui, |ui| {
                                for e in entries {
                                    let sel =
                                        self.selected.as_deref() == Some(e.path.as_path());
                                    if self
                                        .icon_label(ui, &e.path, e.is_dir, 14, sel, e.name.as_str())
                                        .clicked()
                                    {
                                        *action = Some(if e.is_dir {
                                            RowAction::Open(e.path.clone())
                                        } else {
                                            RowAction::Select(e.path.clone())
                                        });
                                    }
                                }
                            });
                    });
                    ui.separator();
                }
                ui.vertical(|ui| {
                    ui.set_min_width(200.0);
                    ui.set_max_width(200.0);
                    ui.strong(
                        self.cwd
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| self.cwd.display().to_string()),
                    );
                    ui.separator();
                    for e in &current {
                        let sel = self.selected.as_deref() == Some(e.path.as_path());
                        if self
                            .icon_label(ui, &e.path, e.is_dir, 14, sel, e.name.as_str())
                            .clicked()
                        {
                            *action = Some(if e.is_dir {
                                RowAction::Open(e.path.clone())
                            } else {
                                RowAction::Select(e.path.clone())
                            });
                        }
                    }
                });
            });
        });
    }

    fn details_pane(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.label(egui::RichText::new("DETAILS").small().strong().weak());
        let Some(sel) = self.selected.clone() else {
            ui.label(egui::RichText::new("Select a file or folder to see its details.").weak());
            return;
        };
        let name = sel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let is_dir = sel.is_dir();
        ui.horizontal(|ui| {
            if !self.draw_icon(ui, &sel, is_dir, 32) {
                ui.label(egui::RichText::new(if is_dir { "📁" } else { "📄" }).size(28.0));
            }
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(name).strong());
                ui.label(egui::RichText::new(sel.display().to_string()).small().weak());
            });
        });
        ui.separator();
        match std::fs::metadata(&sel) {
            Ok(meta) => {
                egui::Grid::new("details_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Type");
                        ui.label(if meta.is_dir() {
                            "Folder".to_string()
                        } else {
                            sel.extension()
                                .map(|e| e.to_string_lossy().to_ascii_uppercase())
                                .unwrap_or_else(|| "File".to_string())
                        });
                        ui.end_row();
                        ui.label("Size");
                        ui.label(if meta.is_dir() {
                            "-".to_string()
                        } else {
                            files::format_size(meta.len())
                        });
                        ui.end_row();
                        ui.label("Modified");
                        ui.label(meta.modified().map(files::format_time).unwrap_or_default());
                        ui.end_row();
                        if meta.is_dir() {
                            ui.label("Items");
                            ui.label(
                                std::fs::read_dir(&sel)
                                    .map(|r| r.count())
                                    .unwrap_or(0)
                                    .to_string(),
                            );
                            ui.end_row();
                        }
                    });
            }
            Err(e) => {
                ui.label(format!("No metadata: {e}"));
            }
        }
    }

    fn preview_pane(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("PREVIEW").small().strong().weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new("⤢").weak());
            });
        });
        let Some(sel) = self.selected.clone() else {
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Select a file to preview its content.").weak());
            return;
        };
        let name = sel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        ui.label(egui::RichText::new(name).size(18.0).strong());
        ui.label(egui::RichText::new(sel.display().to_string()).small().weak());
        ui.add_space(6.0);

        let meta = std::fs::metadata(&sel).ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let ext = sel
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let image_like = ["png", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "tiff"]
            .contains(&ext.as_str());
        let text_like = [
            "txt", "md", "rs", "toml", "json", "yaml", "yml", "xml", "csv", "log", "ps1",
            "bat", "sh", "c", "cpp", "h", "hpp", "py", "js", "ts", "tsx", "html", "htm",
            "css", "ini", "cfg",
        ]
        .contains(&ext.as_str());

        // Content box.
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(240.0);
            if is_dir {
                ui.centered_and_justified(|ui| {
                    ui.label(egui::RichText::new("📁 Folder - no content preview").weak());
                });
            } else if image_like {
                let needs_load = self
                    .image_preview
                    .as_ref()
                    .map(|(p, _)| p != &sel)
                    .unwrap_or(true);
                if needs_load {
                    match image::open(&sel) {
                        Ok(img) => {
                            let rgba = img.to_rgba8();
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let color =
                                egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                            let tex = ui.ctx().load_texture(
                                format!("preview:{}", sel.display()),
                                color,
                                egui::TextureOptions::LINEAR,
                            );
                            self.image_preview = Some((sel.clone(), tex));
                        }
                        Err(e) => {
                            self.error = Some(format!("Cannot preview image: {e}"));
                            self.image_preview = None;
                        }
                    }
                }
                if let Some((_, tex)) = &self.image_preview {
                    let [w, h] = tex.size();
                    let (w, h) = (w as f32, h as f32);
                    let avail_w = (ui.available_width() - 8.0).max(32.0);
                    let scale = (avail_w / w).min(300.0 / h).min(1.0);
                    let size = egui::vec2(w * scale, h * scale);
                    ui.horizontal(|ui| {
                        ui.add_space(((ui.available_width() - size.x) / 2.0).max(0.0));
                        ui.add(egui::Image::new((tex.id(), size)));
                    });
                }
            } else if text_like {
                match std::fs::File::open(&sel) {
                    Ok(f) => {
                        let mut buf = String::new();
                        match f.take(8 * 1024).read_to_string(&mut buf) {
                            Ok(_) => {
                                egui::ScrollArea::both()
                                    .id_salt("preview_scroll")
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&buf).monospace(),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                            Err(e) => {
                                ui.label(format!("Cannot read: {e}"));
                            }
                        }
                    }
                    Err(e) => {
                        ui.label(format!("Cannot open: {e}"));
                    }
                }
            } else {
                ui.centered_and_justified(|ui| {
                    ui.label(egui::RichText::new("No preview for this file type").weak());
                });
            }
        });

        // Metadata chips, like Windows' preview pane.
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if !ext.is_empty() {
                meta_chip(ui, &ext.to_ascii_uppercase());
            }
            if image_like {
                if let Some((_, tex)) = &self.image_preview {
                    let [w, h] = tex.size();
                    meta_chip(ui, &format!("{w} × {h}"));
                }
            }
            if let Some(m) = &meta {
                if !m.is_dir() {
                    meta_chip(ui, &files::format_size(m.len()));
                }
                if let Ok(t) = m.modified() {
                    meta_chip(ui, &files::format_time(t));
                }
            }
        });

        // Quick actions.
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open").clicked() {
                self.open_path(sel.clone());
            }
            if ui.button("Rename").clicked() {
                self.begin_rename();
            }
            if ui.button("Delete").clicked() {
                self.request_delete();
            }
            if ui.button("Copy").clicked() {
                self.copy_selection(false);
            }
        });
    }

    fn archive_list(&mut self, ui: &mut egui::Ui) {
        let mut action: Option<ArchiveAction> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("archive_grid")
                    .num_columns(4)
                    .striped(true)
                    .min_col_width(60.0)
                    .show(ui, |ui| {
                        ui.strong("Name");
                        ui.strong("Size");
                        ui.strong("Modified");
                        ui.strong("Action");
                        ui.end_row();
                        for entry in &self.archive_entries {
                            let icon = if entry.is_dir { "📁" } else { "📦" };
                            let is_selected = self.archive_selected.as_deref() == Some(entry.inner.as_str());
                            let resp = ui.selectable_label(
                                is_selected,
                                format!("{icon} {}", entry.name),
                            );
                            if resp.clicked() {
                                action = Some(ArchiveAction::Select(entry.inner.clone()));
                            }
                            if resp.double_clicked() {
                                action = Some(if entry.is_dir {
                                    ArchiveAction::Descend(entry.inner.clone())
                                } else {
                                    ArchiveAction::Select(entry.inner.clone())
                                });
                            }
                            ui.label(if entry.size_known {
                                files::format_size(entry.size)
                            } else {
                                "?".to_string()
                            });
                            ui.label(entry.modified.clone().unwrap_or_default());
                            if ui.small_button("Extract").clicked() {
                                action = Some(ArchiveAction::Extract(vec![entry.inner.clone()]));
                            }
                            ui.end_row();
                        }
                    });
                if self.archive_entries.is_empty() {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("(empty archive folder)").weak());
                }
            });
        match action {
            Some(ArchiveAction::Select(inner)) => self.archive_selected = Some(inner),
            Some(ArchiveAction::Descend(inner)) => {
                if let Some((apath, _)) = self.archive.clone() {
                    self.archive = Some((apath, inner));
                    self.archive_selected = None;
                    self.refresh();
                }
            }
            Some(ArchiveAction::Extract(sels)) => self.start_extract(sels),
            None => {}
        }
        if ui.input(|i| i.key_pressed(egui::Key::Backspace)) {
            self.go_up();
        }
    }

    fn terminal_view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            // One row: Back to files, Terminal, then the controls.
            if ui.button("← Back to files").clicked() {
                self.view = View::Files;
            }
            ui.heading("Terminal");
            if let Some(t) = &self.terminal {
                ui.label(egui::RichText::new(&t.shell_label).weak());
                if let Some(exit) = &t.exit_status {
                    ui.colored_label(egui::Color32::LIGHT_RED, format!("exited: {exit}"));
                }
            }
            ui.separator();
            if ui.button("cd here").on_hover_text("Change the shell's directory to the current folder").clicked() {
                let cwd = self.cwd.clone();
                if let Some(t) = &mut self.terminal {
                    t.cd_to(&cwd);
                }
            }
            if ui.button("Clear").clicked() {
                if let Some(t) = &mut self.terminal {
                    t.clear();
                }
            }
            if ui.button("Restart").clicked() {
                if let Some(t) = &mut self.terminal {
                    t.restart();
                }
            }
            if ui.button("Open external").on_hover_text("Open a separate terminal window here").clicked() {
                let cwd = self.cwd.clone();
                if let Err(e) = terminal::open_external_terminal(&cwd) {
                    self.error = Some(e);
                }
            }
        });
        ui.separator();
        let bg = self.settings.theme.terminal_bg();
        let fg = self.settings.accent_color();
        let font = self.settings.terminal_font_size;
        if let Some(t) = &mut self.terminal {
            t.show(ui, font, bg, fg);
        } else {
            ui.label("Terminal not started.");
            if ui.button("Start terminal").clicked() {
                self.ensure_terminal();
            }
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(self.entry_count_label());
            if let Some(sel) = &self.selected {
                if !self.in_archive() {
                    ui.separator();
                    ui.label(format!("Selected: {}", sel.display()));
                }
            }
            ui.separator();
            ui.label(egui::RichText::new(&self.status).weak());
        });
    }

    fn help_view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("← Back to files").clicked() {
                self.view = View::Files;
            }
            ui.heading("Help");
            ui.label(egui::RichText::new("(F1)").weak());
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Anchor links to jump to a section.
                self.maybe_jump_top(ui);
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Jump to:").strong());
                ui.horizontal_wrapped(|ui| {
                    for (i, (title, _)) in HELP_SECTIONS.iter().enumerate() {
                        if ui.link(*title).clicked() {
                            self.help_jump = Some(i);
                        }
                    }
                });
                ui.separator();
                for (i, (title, items)) in HELP_SECTIONS.iter().enumerate() {
                    ui.add_space(6.0);
                    let heading = ui.heading(*title);
                    if self.help_jump == Some(i) {
                        heading.scroll_to_me(Some(egui::Align::TOP));
                        self.help_jump = None;
                    }
                    settings_card(ui, |ui| {
                        for (name, desc) in items.iter() {
                            ui.label(egui::RichText::new(*name).strong());
                            ui.label(*desc);
                            ui.add_space(3.0);
                        }
                    });
                }
                ui.add_space(8.0);
            });
    }

    fn settings_view(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        ui.horizontal(|ui| {
            if ui.button("← Back to files").clicked() {
                self.view = View::Files;
            }
            ui.heading("Settings");
        });
        ui.horizontal(|ui| {
            ui.label("🔎");
            let width = (ui.available_width() - 60.0).max(160.0);
            ui.add_sized(
                [width, 22.0],
                egui::TextEdit::singleline(&mut self.settings_search).hint_text("Search settings"),
            );
            if !self.settings_search.is_empty() && ui.small_button("✕").clicked() {
                self.settings_search.clear();
            }
        });
        ui.separator();

        let needle = self.settings_search.trim().to_ascii_lowercase();
        let section = self.settings_section;
        let row_matches =
            |label: &str| needle.is_empty() || label.to_ascii_lowercase().contains(&needle);
        let show_section = |s: SettingsSection| {
            if needle.is_empty() {
                section == s
            } else {
                s.keywords()
                    .iter()
                    .any(|k| k.to_ascii_lowercase().contains(&needle))
            }
        };

        ui.horizontal_top(|ui| {
            // Left navigation, like Chromium's settings sidebar.
            ui.vertical(|ui| {
                ui.set_min_width(150.0);
                ui.set_max_width(150.0);
                for s in SettingsSection::ALL {
                    if ui.selectable_label(section == s, s.title()).clicked() {
                        self.settings_section = s;
                        self.settings_search.clear();
                    }
                }
            });
            ui.separator();
            // Right content area, like Chromium's settings page.
            ui.vertical(|ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(4.0);

                        if show_section(SettingsSection::Appearance) {
                            ui.heading("Appearance");
                            settings_card(ui, |ui| {
                                if row_matches("Theme") {
                                    settings_row(ui, "Theme", |ui| {
                                        egui::ComboBox::from_id_salt("theme")
                                            .selected_text(self.settings.theme.name())
                                            .show_ui(ui, |ui| {
                                                for t in ThemePreset::all() {
                                                    if ui
                                                        .selectable_value(
                                                            &mut self.settings.theme,
                                                            *t,
                                                            t.name(),
                                                        )
                                                        .clicked()
                                                    {
                                                        changed = true;
                                                    }
                                                }
                                            });
                                    });
                                    ui.separator();
                                }
                                if row_matches("Zoom") {
                                    settings_row(ui, "Zoom", |ui| {
                                        egui::ComboBox::from_id_salt("zoom")
                                            .selected_text(format!(
                                                "{:.0}%",
                                                self.settings.zoom * 100.0
                                            ))
                                            .show_ui(ui, |ui| {
                                                for z in [
                                                    0.5_f32, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1,
                                                    1.25, 1.5, 1.75, 2.0,
                                                ] {
                                                    if ui
                                                        .selectable_value(
                                                            &mut self.settings.zoom,
                                                            z,
                                                            format!("{:.0}%", z * 100.0),
                                                        )
                                                        .clicked()
                                                    {
                                                        changed = true;
                                                    }
                                                }
                                            });
                                        if ui.button("Reset").on_hover_text("Back to 100%").clicked() {
                                            self.settings.zoom = 1.0;
                                            changed = true;
                                        }
                                    });
                                }
                            });
                            ui.add_space(8.0);
                        }

                        if show_section(SettingsSection::FilesView) {
                            ui.heading("Files & View");
                            settings_card(ui, |ui| {
                                if row_matches("Show hidden files") {
                                    settings_row(ui, "Show hidden files", |ui| {
                                        if ui
                                            .checkbox(&mut self.settings.show_hidden, "")
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                    ui.separator();
                                }
                                if row_matches("Show sidebar") {
                                    settings_row(ui, "Show sidebar", |ui| {
                                        if ui
                                            .checkbox(&mut self.settings.show_sidebar, "")
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                    ui.separator();
                                }
                                if row_matches("Show status bar") {
                                    settings_row(ui, "Show status bar", |ui| {
                                        if ui
                                            .checkbox(&mut self.settings.show_statusbar, "")
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                    ui.separator();
                                }
                                if row_matches("New tabs open in") {
                                    settings_row(ui, "New tabs open in", |ui| {
                                        if ui.button("Use current folder").clicked() {
                                            self.settings.default_dir = Some(self.cwd.clone());
                                            changed = true;
                                        }
                                        if self.settings.default_dir.is_some()
                                            && ui.button("Clear").clicked()
                                        {
                                            self.settings.default_dir = None;
                                            changed = true;
                                        }
                                        ui.label(
                                            self.settings
                                                .default_dir
                                                .as_ref()
                                                .map(|p| p.display().to_string())
                                                .unwrap_or_else(|| "(current folder)".to_string()),
                                        );
                                    });
                                    ui.separator();
                                }
                                if row_matches("Sort by") {
                                    settings_row(ui, "Sort by", |ui| {
                                        egui::ComboBox::from_id_salt("sort")
                                            .selected_text(self.settings.sort_mode.name())
                                            .show_ui(ui, |ui| {
                                                for mode in [
                                                    SortMode::Name,
                                                    SortMode::Size,
                                                    SortMode::Date,
                                                    SortMode::Type,
                                                    SortMode::Kind,
                                                ] {
                                                    if ui
                                                        .selectable_value(
                                                            &mut self.settings.sort_mode,
                                                            mode,
                                                            mode.name(),
                                                        )
                                                        .clicked()
                                                    {
                                                        changed = true;
                                                    }
                                                }
                                            });
                                    });
                                    ui.separator();
                                }
                                if row_matches("Descending") {
                                    settings_row(ui, "Descending", |ui| {
                                        if ui
                                            .checkbox(&mut self.settings.sort_descending, "")
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                }
                            });
                            ui.add_space(8.0);
                        }

                        if show_section(SettingsSection::Toolbars) {
                            ui.heading("Toolbars & Tabs");
                            settings_card(ui, |ui| {
                                let toggles: [(&str, &mut bool); 5] = [
                                    ("Show tabs", &mut self.settings.show_tabs),
                                    ("Show navigation buttons", &mut self.settings.show_nav_row),
                                    ("Show address bar", &mut self.settings.show_address_bar),
                                    ("Show search box", &mut self.settings.show_search_box),
                                    ("Show action buttons", &mut self.settings.show_action_row),
                                ];
                                for (label, value) in toggles {
                                    if row_matches(label) {
                                        settings_row(ui, label, |ui| {
                                            if ui.checkbox(value, "").changed() {
                                                changed = true;
                                            }
                                        });
                                        ui.separator();
                                    }
                                }
                                if row_matches("Toolbar height") {
                                    settings_row(ui, "Toolbar height", |ui| {
                                        ui.spacing_mut().slider_width = 140.0;
                                        if ui
                                            .add(
                                                egui::Slider::new(
                                                    &mut self.settings.toolbar_height,
                                                    20.0..=44.0,
                                                )
                                                .suffix(" px"),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                }
                            });
                            ui.add_space(8.0);
                        }

                        if show_section(SettingsSection::Terminal) {
                            ui.heading("Terminal");
                            settings_card(ui, |ui| {
                                if row_matches("Open terminal view at startup") {
                                    settings_row(ui, "Open terminal view at startup", |ui| {
                                        if ui
                                            .checkbox(&mut self.settings.terminal_open, "")
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                    ui.separator();
                                }
                                if row_matches("Font size") {
                                    settings_row(ui, "Font size", |ui| {
                                        ui.spacing_mut().slider_width = 140.0;
                                        if ui
                                            .add(egui::Slider::new(
                                                &mut self.settings.terminal_font_size,
                                                10.0..=22.0,
                                            ))
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                    ui.separator();
                                }
                                if row_matches("Shell") {
                                    settings_row(ui, "Shell", |ui| {
                                        if ui
                                            .add_sized(
                                                [220.0, 20.0],
                                                egui::TextEdit::singleline(
                                                    &mut self.settings.shell,
                                                )
                                                .hint_text("auto-detect"),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                }
                            });
                            ui.add_space(8.0);
                        }

                        if show_section(SettingsSection::Behaviour) {
                            ui.heading("Behaviour");
                            settings_card(ui, |ui| {
                                if row_matches("Confirm before deleting") {
                                    settings_row(ui, "Confirm before deleting", |ui| {
                                        if ui
                                            .checkbox(&mut self.settings.confirm_delete, "")
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                    ui.separator();
                                }
                                if row_matches("Vim key bindings") {
                                    settings_row(ui, "Vim key bindings", |ui| {
                                        if ui.checkbox(&mut self.settings.vim_keys, "").changed() {
                                            changed = true;
                                        }
                                    });
                                }
                            });
                            ui.add_space(8.0);
                        }

                        if show_section(SettingsSection::Bookmarks) {
                            ui.heading("Bookmarks");
                            settings_card(ui, |ui| {
                                if row_matches("Bookmark this folder") {
                                    if ui.button("＋ Bookmark this folder").clicked()
                                        && !self.settings.bookmarks.contains(&self.cwd)
                                    {
                                        self.settings.bookmarks.push(self.cwd.clone());
                                        changed = true;
                                    }
                                    ui.separator();
                                }
                                let bookmarks = self.settings.bookmarks.clone();
                                if bookmarks.is_empty() {
                                    ui.label(egui::RichText::new("No bookmarks yet").weak());
                                }
                                for (i, bm) in bookmarks.iter().enumerate() {
                                    if !row_matches(&bm.display().to_string()) {
                                        continue;
                                    }
                                    ui.horizontal(|ui| {
                                        ui.label(bm.display().to_string());
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui.small_button("Remove").clicked() {
                                                    self.settings.bookmarks.remove(i);
                                                    changed = true;
                                                }
                                            },
                                        );
                                    });
                                }
                            });
                            ui.add_space(8.0);
                        }

                        if show_section(SettingsSection::Data) {
                            ui.heading("Data");
                            settings_card(ui, |ui| {
                                if row_matches("Config file") {
                                    ui.horizontal(|ui| {
                                        ui.label("Config file");
                                        if let Some(p) = Settings::config_path() {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(
                                                    egui::Align::Center,
                                                ),
                                                |ui| {
                                                    ui.label(
                                                        egui::RichText::new(
                                                            p.display().to_string(),
                                                        )
                                                        .small()
                                                        .weak(),
                                                    );
                                                },
                                            );
                                        }
                                    });
                                    ui.separator();
                                }
                                if row_matches("Clear recent items") {
                                    ui.horizontal(|ui| {
                                        ui.label("Clear recent items");
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui.button("Clear").clicked() {
                                                    self.settings.recent.clear();
                                                    changed = true;
                                                }
                                            },
                                        );
                                    });
                                    ui.separator();
                                }
                                if row_matches("Reset all settings") {
                                    ui.horizontal(|ui| {
                                        ui.label("Reset all settings");
                                        ui.with_layout(
                                            egui::Layout::right_to_left(
                                                egui::Align::Center,
                                            ),
                                            |ui| {
                                                if ui
                                                    .button(
                                                        egui::RichText::new("Reset")
                                                            .color(egui::Color32::LIGHT_RED),
                                                    )
                                                    .clicked()
                                                {
                                                    self.settings = Settings::default();
                                                    changed = true;
                                                }
                                            },
                                        );
                                    });
                                }
                            });
                            ui.add_space(8.0);
                        }

                        if show_section(SettingsSection::Updates) {
                            ui.heading("Updates");
                            settings_card(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label("Current version");
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(egui::RichText::new(env!("APP_VERSION")).weak());
                                        },
                                    );
                                });
                                ui.separator();
                                ui.horizontal(|ui| {
                                    ui.label("Check for updates");
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let state = self.update_state.clone();
                                            match state {
                                                UpdateState::Idle => {
                                                    if ui.button("Check for updates").clicked() {
                                                        self.check_updates();
                                                    }
                                                }
                                                UpdateState::Checking => {
                                                    ui.spinner();
                                                }
                                                UpdateState::UpToDate => {
                                                    if ui.button("Check again").clicked() {
                                                        self.check_updates();
                                                    }
                                                    ui.label(
                                                        egui::RichText::new("Up to date").weak(),
                                                    );
                                                }
                                                UpdateState::Available(v) => {
                                                    if ui
                                                        .button(format!("Get v{v}"))
                                                        .clicked()
                                                    {
                                                        let _ = open::that("https://github.com/scorpionlegend/sparkpc-commander/releases/latest");
                                                    }
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "v{v} available"
                                                        ))
                                                        .strong(),
                                                    );
                                                }
                                                UpdateState::Failed(e) => {
                                                    if ui.button("Retry").clicked() {
                                                        self.check_updates();
                                                    }
                                                    ui.label(
                                                        egui::RichText::new("Check failed")
                                                            .weak(),
                                                    )
                                                    .on_hover_text(e);
                                                }
                                            }
                                        },
                                    );
                                });
                            });
                            ui.label(
                                egui::RichText::new(
                                    "Installed from a package (.deb, .rpm, Flatpak, dmg)? Updates arrive through your system updater.",
                                )
                                .small()
                                .weak(),
                            );
                            ui.add_space(8.0);
                        }

                        if show_section(SettingsSection::About) {
                            ui.heading("About");
                            settings_card(ui, |ui| {
                                if let Some(id) = self.logo.as_ref().map(|l| l.id()) {
                                    ui.add(egui::Image::new((id, egui::vec2(56.0, 56.0))));
                                    ui.add_space(4.0);
                                }
                                ui.label(
                                    egui::RichText::new(format!(
                                        "SparkPC - Commander {}",
                                        env!("APP_VERSION")
                                    ))
                                    .strong(),
                                );
                                ui.label(
                                    "A browser-like file explorer with archive browsing and an embedded terminal.",
                                );
                                ui.label(
                                    egui::RichText::new("Built with Rust and egui/eframe 0.38")
                                        .weak(),
                                );
                            });
                            ui.add_space(8.0);
                        }
                    });
            });
        });

        if changed {
            self.settings.save();
            self.settings.apply(ui.ctx());
            self.refresh();
        }
    }

    fn extract_window(&mut self, ctx: &egui::Context) {
        if self.extract_rx.is_none() && self.extract_summary.is_none() {
            return;
        }
        let mut close = false;
        egui::Window::new("Extract")
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                if let Some((done, total, name)) = &self.extract_progress {
                    ui.label(format!("Extracting {done}/{total}: {name}"));
                    let frac = if *total == 0 {
                        0.0
                    } else {
                        *done as f32 / *total as f32
                    };
                    ui.add(egui::ProgressBar::new(frac).show_percentage());
                } else if self.extract_rx.is_some() {
                    ui.label("Preparing extraction…");
                }
                if self.extract_rx.is_some() {
                    if ui.button("Cancel").clicked() {
                        if let Some(c) = &self.extract_cancel {
                            c.store(true, Ordering::SeqCst);
                        }
                    }
                }
                if let Some(s) = &self.extract_summary {
                    ui.separator();
                    ui.label(format!(
                        "Extracted {} file(s), {}",
                        s.extracted,
                        files::format_size(s.bytes)
                    ));
                    if s.skipped > 0 {
                        ui.label(format!("Skipped {} (already exist)", s.skipped));
                    }
                    if s.cancelled {
                        ui.label("Cancelled.");
                    }
                    if s.error_count > 0 {
                        ui.colored_label(
                            egui::Color32::LIGHT_RED,
                            format!("{} error(s):", s.error_count),
                        );
                        for e in &s.errors {
                            ui.label(e);
                        }
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                }
            });
        if close {
            self.extract_summary = None;
        }
    }

    fn rename_window(&mut self, ctx: &egui::Context) {
        if self.rename_target.is_none() {
            return;
        }
        let mut submit = false;
        egui::Window::new("Rename")
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                let resp = ui.text_edit_singleline(&mut self.rename_text);
                if self.rename_focus {
                    resp.request_focus();
                    self.rename_focus = false;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.horizontal(|ui| {
                    if ui.button("Rename").clicked() {
                        submit = true;
                    }
                    if ui.button("Cancel").clicked() {
                        self.rename_target = None;
                    }
                });
            });
        if submit {
            self.submit_rename();
        }
    }

    fn create_window(&mut self, ctx: &egui::Context) {
        if self.create_kind.is_none() {
            return;
        }
        let mut submit = false;
        let title = match self.create_kind {
            Some(CreateKind::Folder) => "New folder",
            _ => "New file",
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                let resp = ui.text_edit_singleline(&mut self.create_text);
                if self.create_focus {
                    resp.request_focus();
                    self.create_focus = false;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.horizontal(|ui| {
                    if ui.button("Create").clicked() {
                        submit = true;
                    }
                    if ui.button("Cancel").clicked() {
                        self.create_kind = None;
                    }
                });
            });
        if submit {
            self.submit_create();
        }
    }

    fn confirm_delete_window(&mut self, ctx: &egui::Context) {
        let Some(path) = self.confirm_delete.clone() else {
            return;
        };
        egui::Window::new("Delete?")
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(format!("Move to recycle bin?\n{}", path.display()));
                ui.horizontal(|ui| {
                    if ui.button("🗑 Delete").clicked() {
                        self.confirm_delete = None;
                        self.do_delete(path.clone());
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_delete = None;
                    }
                });
            });
    }

    /// Called at the top of a scroll area's content; scrolls to the top
    /// once after the floating button was pressed.
    fn maybe_jump_top(&mut self, ui: &mut egui::Ui) {
        if self.jump_to_top {
            ui.scroll_to_rect(ui.cursor(), Some(egui::Align::TOP));
            self.jump_to_top = false;
        }
    }

    fn select_step(&mut self, delta: isize) {
        if self.entries.is_empty() {
            self.selected = None;
            return;
        }
        let idx = self
            .selected
            .as_ref()
            .and_then(|s| self.entries.iter().position(|e| &e.path == s));
        let new_idx = match idx {
            Some(i) => (i as isize + delta).clamp(0, self.entries.len() as isize - 1) as usize,
            None => {
                if delta > 0 {
                    0
                } else {
                    self.entries.len() - 1
                }
            }
        };
        self.selected = Some(self.entries[new_idx].path.clone());
        self.scroll_to_selected = true;
    }

    fn check_updates(&mut self) {
        if self.update_rx.is_some() {
            return;
        }
        self.update_state = UpdateState::Checking;
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        std::thread::spawn(move || {
            use update_informer::Check;
            let informer = update_informer::new(
                update_informer::registry::GitHub,
                "scorpionlegend/sparkpc-commander",
                env!("APP_VERSION"),
            )
            .interval(std::time::Duration::ZERO)
            .timeout(std::time::Duration::from_secs(15));
            let state = match informer.check_version() {
                Ok(Some(v)) => UpdateState::Available(v.to_string()),
                Ok(None) => UpdateState::UpToDate,
                Err(e) => UpdateState::Failed(e.to_string()),
            };
            let _ = tx.send(state);
        });
    }

    fn poll_update(&mut self) {
        use std::sync::mpsc::TryRecvError;
        // A disconnected channel means the worker ended without sending a
        // result (e.g. it panicked) - clear the spinner instead of waiting
        // forever.
        let outcome = self.update_rx.as_ref().map(|rx| rx.try_recv());
        match outcome {
            Some(Ok(state)) => {
                self.update_state = state;
                self.update_rx = None;
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.update_state =
                    UpdateState::Failed("Update check stopped unexpectedly".to_string());
                self.update_rx = None;
            }
            _ => {}
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let ctrl = ctx.input(|i| i.modifiers.ctrl);
        let shift = ctx.input(|i| i.modifiers.shift);
        if ctrl && ctx.input(|i| i.key_pressed(egui::Key::T)) {
            self.new_tab();
        }
        if ctrl && ctx.input(|i| i.key_pressed(egui::Key::W)) {
            self.close_tab(self.active_tab);
        }
        if ctrl && !shift && ctx.input(|i| i.key_pressed(egui::Key::Comma)) {
            self.view = View::Settings;
        }
        if ctrl && ctx.input(|i| i.key_pressed(egui::Key::Backtick)) {
            self.view = if self.view == View::Terminal {
                View::Files
            } else {
                View::Terminal
            };
            self.settings.terminal_open = self.view == View::Terminal;
            if self.view == View::Terminal {
                self.ensure_terminal();
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) && self.view == View::Files {
            self.refresh();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F1)) {
            self.view = if self.view == View::Help {
                View::Files
            } else {
                View::Help
            };
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && self.view != View::Files {
            self.view = View::Files;
        }
        let alt = ctx.input(|i| i.modifiers.alt);
        if alt && ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
            self.go_back();
        }
        if alt && ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
            self.go_forward();
        }
        // File actions - only when no text field has keyboard focus.
        if !ctx.egui_wants_keyboard_input() && !self.in_archive() {
            if ctrl && ctx.input(|i| i.key_pressed(egui::Key::C)) {
                self.copy_selection(false);
            }
            if ctrl && ctx.input(|i| i.key_pressed(egui::Key::X)) {
                self.copy_selection(true);
            }
            if ctrl && ctx.input(|i| i.key_pressed(egui::Key::V)) {
                self.paste();
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Delete)) {
                self.request_delete();
            }
            if ctx.input(|i| i.key_pressed(egui::Key::F2)) {
                self.begin_rename();
            }
        }
        // Vim-style navigation (toggle in Settings → Behaviour).
        if self.settings.vim_keys
            && self.view == View::Files
            && !ctx.egui_wants_keyboard_input()
            && !self.in_archive()
        {
            if ctx.input(|i| i.key_pressed(egui::Key::J)) {
                self.select_step(1);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::K)) {
                self.select_step(-1);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::H)) {
                self.go_up();
            }
            if ctx.input(|i| i.key_pressed(egui::Key::L)) {
                if let Some(sel) = self.selected.clone() {
                    self.open_path(sel);
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::G)) {
                if self.entries.is_empty() {
                    self.selected = None;
                } else {
                    // G = last entry, g = first entry.
                    let last = ctx.input(|i| i.modifiers.shift);
                    let idx = if last { self.entries.len() - 1 } else { 0 };
                    self.selected = Some(self.entries[idx].path.clone());
                    self.scroll_to_selected = true;
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Slash)) {
                self.search_focus = true;
            }
        }
    }

    /// Invisible resize grips around the window edge. The window has no
    /// native decorations, so we provide our own resize borders.
    fn resize_handles(&mut self, ui: &mut egui::Ui) {
        use egui::{pos2, Rect, ResizeDirection};
        let r = ui.max_rect();
        let t = 6.0;
        let handles: [(ResizeDirection, Rect); 8] = [
            // Edges
            (
                ResizeDirection::North,
                Rect::from_min_max(pos2(r.min.x, r.min.y), pos2(r.max.x, r.min.y + t)),
            ),
            (
                ResizeDirection::South,
                Rect::from_min_max(pos2(r.min.x, r.max.y - t), pos2(r.max.x, r.max.y)),
            ),
            (
                ResizeDirection::West,
                Rect::from_min_max(pos2(r.min.x, r.min.y), pos2(r.min.x + t, r.max.y)),
            ),
            (
                ResizeDirection::East,
                Rect::from_min_max(pos2(r.max.x - t, r.min.y), pos2(r.max.x, r.max.y)),
            ),
            // Corners (registered after the edges so they win on overlap)
            (ResizeDirection::NorthWest, Rect::from_min_size(r.min, egui::vec2(t, t))),
            (
                ResizeDirection::NorthEast,
                Rect::from_min_max(pos2(r.max.x - t, r.min.y), pos2(r.max.x, r.min.y + t)),
            ),
            (
                ResizeDirection::SouthWest,
                Rect::from_min_max(pos2(r.min.x, r.max.y - t), pos2(r.min.x + t, r.max.y)),
            ),
            (
                ResizeDirection::SouthEast,
                Rect::from_min_max(pos2(r.max.x - t, r.max.y - t), r.max),
            ),
        ];
        for (i, (dir, rect)) in handles.into_iter().enumerate() {
            let resp = ui.interact(
                rect,
                egui::Id::new(("window_resize_grip", i)),
                egui::Sense::drag(),
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(match dir {
                    ResizeDirection::North | ResizeDirection::South => {
                        egui::CursorIcon::ResizeVertical
                    }
                    ResizeDirection::East | ResizeDirection::West => {
                        egui::CursorIcon::ResizeHorizontal
                    }
                    ResizeDirection::NorthEast | ResizeDirection::SouthWest => {
                        egui::CursorIcon::ResizeNeSw
                    }
                    ResizeDirection::NorthWest | ResizeDirection::SouthEast => {
                        egui::CursorIcon::ResizeNwSe
                    }
                });
            }
            if resp.drag_started() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    fn ui_inner(&mut self, root: &mut egui::Ui, ctx: &egui::Context) {
        self.handle_shortcuts(ctx);
        // Keep the address bar in sync with the current view: tool views
        // show the tool's name, the file view shows the folder path.
        if self.view != self.last_view {
            self.address = match self.view {
                View::Files => self.cwd.display().to_string(),
                v => view_title(v).unwrap_or_default().to_string(),
            };
            self.last_view = self.view;
        }
        self.poll_extract();
        self.poll_update();
        if self.update_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }

        egui::Panel::top("toolbar").show(root, |ui| self.toolbar(ui));

        if self.settings.show_statusbar {
            egui::Panel::bottom("status").show(root, |ui| self.status_bar(ui));
        }

        if self.settings.show_sidebar {
            egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(190.0)
                .min_size(120.0)
                .show(root, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.sidebar(ui));
                });
        }

        if self.view == View::Files && (self.show_preview || self.show_details) {
            egui::Panel::right("details_preview")
                .resizable(true)
                .default_size(280.0)
                .min_size(180.0)
                .show(root, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        if self.show_preview {
                            self.preview_pane(ui);
                        }
                        if self.show_details {
                            ui.separator();
                            self.details_pane(ui);
                        }
                    });
                });
        }

        let central_rect = egui::CentralPanel::default()
            .show(root, |ui| match self.view {
                View::Files => self.file_list(ui),
                View::Terminal => self.terminal_view(ui),
                View::Settings => self.settings_view(ui),
                View::Help => self.help_view(ui),
            })
            .response
            .rect;

        // Floating jump-to-top button in the bottom-right corner.
        if matches!(self.view, View::Files | View::Help) {
            egui::Area::new(egui::Id::new("jump_to_top_button"))
                .fixed_pos(central_rect.right_bottom() - egui::vec2(52.0, 52.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("↑").size(18.0))
                                .min_size(egui::vec2(36.0, 36.0)),
                        )
                        .on_hover_text("Jump to top")
                        .clicked()
                    {
                        self.jump_to_top = true;
                    }
                });
        }
        if self.view == View::Terminal {
            // Keep the terminal fed with fresh PTY output.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        self.extract_window(ctx);
        self.rename_window(ctx);
        self.create_window(ctx);
        self.confirm_delete_window(ctx);

        // Resize grips go last so they sit on top of everything else.
        self.resize_handles(root);
    }
}

impl EframeApp for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Cheap clone of the real context (Arc inside) so shortcuts read
        // actual keyboard input.
        let ctx = ui.ctx().clone();
        self.ui_inner(ui, &ctx);
    }
}

fn main() {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("SparkPC - Commander")
        .with_inner_size([1280.0, 800.0])
        // No native title bar: tabs and window controls are drawn
        // inside the app, Chromium-style.
        .with_decorations(false);
    // App icon (taskbar / alt-tab), same artwork as assets/icon.ico.
    if let Ok(img) = image::load_from_memory(include_bytes!("../assets/icon.png")) {
        let rgba = img.to_rgba8();
        viewport = viewport.with_icon(egui::IconData {
            rgba: rgba.as_raw().clone(),
            width: rgba.width(),
            height: rgba.height(),
        });
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "file-explorer",
        options,
        Box::new(
            |_cc| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync + 'static>> {
                Ok(Box::new(App::new(_cc, None)))
            },
        ),
    );
    if let Err(e) = result {
        eprintln!("file-explorer failed to start: {e}");
        std::process::exit(1);
    }
}
