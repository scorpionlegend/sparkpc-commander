//! User settings: theme, layout, terminal, bookmarks. Persisted as TOML in
//! the platform config dir (`%APPDATA%\file-explorer\config.toml` on Windows,
//! `~/.config/file-explorer/config.toml` on Linux/macOS).

use eframe::egui::{self, Color32, Context, FontId};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemePreset {
    #[default]
    Dark,
    Light,
    Dracula,
    Nord,
    SolarizedDark,
    Gruvbox,
    HighContrast,
}

impl ThemePreset {
    pub fn all() -> &'static [ThemePreset] {
        &[
            Self::Dark,
            Self::Light,
            Self::Dracula,
            Self::Nord,
            Self::SolarizedDark,
            Self::Gruvbox,
            Self::HighContrast,
        ]
    }
    pub fn name(&self) -> &'static str {
        match self {
            Self::Dark => "Dark (default)",
            Self::Light => "Light",
            Self::Dracula => "Dracula",
            Self::Nord => "Nord",
            Self::SolarizedDark => "Solarized Dark",
            Self::Gruvbox => "Gruvbox Dark",
            Self::HighContrast => "High Contrast",
        }
    }
    pub fn is_dark(&self) -> bool {
        !matches!(self, Self::Light)
    }
    pub fn default_accent(&self) -> [u8; 3] {
        match self {
            Self::Dark => [74, 144, 217],
            Self::Light => [0, 103, 192],
            Self::Dracula => [189, 147, 249],
            Self::Nord => [136, 192, 208],
            Self::SolarizedDark => [38, 139, 210],
            Self::Gruvbox => [254, 128, 25],
            Self::HighContrast => [255, 255, 0],
        }
    }
    /// Background painted behind the terminal grid.
    pub fn terminal_bg(&self) -> Color32 {
        match self {
            Self::Light => Color32::from_rgb(250, 250, 250),
            Self::Dracula => Color32::from_rgb(40, 42, 54),
            Self::Nord => Color32::from_rgb(46, 52, 64),
            Self::SolarizedDark => Color32::from_rgb(0, 43, 54),
            Self::Gruvbox => Color32::from_rgb(40, 40, 40),
            Self::HighContrast => Color32::BLACK,
            Self::Dark => Color32::from_rgb(18, 18, 18),
        }
    }
    pub fn terminal_fg(&self) -> Color32 {
        match self {
            Self::Light => Color32::from_rgb(30, 30, 30),
            Self::Nord => Color32::from_rgb(216, 222, 233),
            Self::SolarizedDark => Color32::from_rgb(147, 161, 161),
            Self::HighContrast => Color32::WHITE,
            _ => Color32::from_rgb(228, 228, 228),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Density {
    Compact,
    #[default]
    Comfortable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    #[default]
    List,
    Grid,
    /// Miller columns (macOS Finder column view): cascading columns where
    /// clicking a folder opens its contents in the next column.
    Columns,
}

impl ViewMode {
    pub fn name(&self) -> &'static str {
        match self {
            Self::List => "List",
            Self::Grid => "Grid",
            Self::Columns => "Columns (Miller)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SortMode {
    #[default]
    Name,
    Size,
    Date,
    Type,
    Kind,
}

impl SortMode {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Size => "Size",
            Self::Date => "Date modified",
            Self::Type => "Type (extension)",
            Self::Kind => "Kind",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolbarButtonDef {
    /// Human-readable label shown in the Customize UI.
    pub label: String,
    /// Shortcut/key combo that activates this button (e.g. "Ctrl+L").
    /// Empty means "no default shortcut".
    pub shortcut: String,
    /// Callback action name; the UI handles the actual action.
    pub action: String,
}

fn default_true() -> bool {
    true
}

fn default_toolbar_height() -> f32 {
    28.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub theme: ThemePreset,
    pub accent: [u8; 3],
    pub zoom: f32,
    pub density: Density,
    /// Default view for folders/archives that have no remembered view of
    /// their own (see `folder_views`).
    pub view_mode: ViewMode,
    /// Per-folder remembered views, keyed by `folder_view_key` in main.rs
    /// (`dir:<path>` for folders, `arc:<path>|<inner>` inside archives).
    /// Defaults to empty for configs written before per-folder views.
    #[serde(default)]
    pub folder_views: HashMap<String, ViewMode>,
    pub sort_mode: SortMode,
    pub sort_descending: bool,
    pub show_hidden: bool,
    pub show_sidebar: bool,
    /// Right-hand preview pane (selection details + quick actions).
    /// Defaults to on for configs written before this setting existed.
    #[serde(default = "default_true")]
    pub show_preview: bool,
    /// Right-hand details pane (metadata of the selected entry).
    #[serde(default = "default_true")]
    pub show_details: bool,
    pub show_statusbar: bool,
    /// Whether the terminal panel starts visible.
    pub terminal_open: bool,
    pub terminal_font_size: f32,
    /// Empty = auto-detect OS shell. Windows: "powershell.exe" / "pwsh.exe" / "cmd.exe".
    /// Unix: absolute path or name on PATH, e.g. "/usr/bin/fish".
    pub shell: String,
    pub confirm_delete: bool,
    pub bookmarks: Vec<PathBuf>,
    pub last_path: Option<PathBuf>,

    /// --- Customization / Shift Browser-style ---

    /// Which toolbar buttons are visible, in order. Indices correspond to
    /// the default set below; remove entries to hide a button.
    pub toolbar_buttons: Vec<String>,

    /// Default toolbar button labels and their order. Each entry's
    /// `action` field is the egui action that toggles/shows it; the UI
    /// reads these to build the customization list.
    #[serde(default)]
    pub toolbar_button_definitions: Vec<ToolbarButtonDef>,

    /// Per-keyboard-shortcut mapping. Keys are the human-readable name
    /// (as shown in the Customize UI); values are egui `Key` + modifiers
    /// serialized as a string (e.g. "Ctrl+L", "Alt+→").
    #[serde(default)]
    pub shortcuts: HashMap<String, String>,

    /// Which top-level modules/features are enabled/disabled in the
    /// sidebar / UI. Toggling these shows/hides the corresponding
    /// section (e.g. "archive", "terminal", "bookmarks").
    #[serde(default)]
    pub feature_toggles: HashMap<String, bool>,

    /// Directory new tabs open to. None = the current folder.
    #[serde(default)]
    pub default_dir: Option<PathBuf>,

    /// Vim-style key bindings in the file list (hjkl, g/G, / to search).
    #[serde(default)]
    pub vim_keys: bool,

    /// --- Toolbar & tab customization ---

    /// Show the tab strip in the title bar.
    #[serde(default = "default_true")]
    pub show_tabs: bool,
    /// Show the navigation row (back/forward/up/reload).
    #[serde(default = "default_true")]
    pub show_nav_row: bool,
    /// Show the address bar.
    #[serde(default = "default_true")]
    pub show_address_bar: bool,
    /// Show the search box.
    #[serde(default = "default_true")]
    pub show_search_box: bool,
    /// Show the file-action row (new/rename/delete/copy/cut/paste).
    #[serde(default = "default_true")]
    pub show_action_row: bool,
    /// Height of the toolbar rows, in points.
    #[serde(default = "default_toolbar_height")]
    pub toolbar_height: f32,

    /// Recently opened files (most recent first), like Windows' Recent items.
    #[serde(default)]
    pub recent: Vec<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePreset::Dark,
            accent: ThemePreset::Dark.default_accent(),
            zoom: 1.0,
            density: Density::Comfortable,
            view_mode: ViewMode::List,
            folder_views: HashMap::new(),
            sort_mode: SortMode::Name,
            sort_descending: false,
            show_hidden: false,
            show_sidebar: true,
            show_preview: true,
            show_details: true,
            show_statusbar: true,
            terminal_open: false,
            terminal_font_size: 13.0,
            shell: String::new(),
            confirm_delete: true,
            bookmarks: Vec::new(),
            last_path: None,

            /// Customization / Shift Browser-style settings.

            /// Which toolbar buttons are visible, in order. Indices correspond to
            /// the default set below; remove entries to hide a button.
            toolbar_buttons: vec![
                "Back".to_string(),
                "Forward".to_string(),
                "Home".to_string(),
                "Reload".to_string(),
            ],

            /// Default toolbar button definitions: label, default shortcut, action key.
            toolbar_button_definitions: vec![
                ToolbarButtonDef {
                    label: "Back".to_string(),
                    shortcut: "Alt+←".to_string(),
                    action: "go_back".to_string(),
                },
                ToolbarButtonDef {
                    label: "Forward".to_string(),
                    shortcut: "Alt+→".to_string(),
                    action: "go_forward".to_string(),
                },
                ToolbarButtonDef {
                    label: "Home".to_string(),
                    shortcut: "🏠".to_string(),
                    action: "go_home".to_string(),
                },
                ToolbarButtonDef {
                    label: "Reload".to_string(),
                    shortcut: "F5".to_string(),
                    action: "refresh_entries".to_string(),
                },
            ],

            /// Per-keyboard-shortcut mapping. Keys are the human-readable name
            /// (as shown in the Customize UI); values are egui `Key` + modifiers
            /// serialized as a string (e.g. "Ctrl+L", "Alt+→").
            shortcuts: HashMap::new(),

            /// Which top-level modules/features are enabled/disabled in the
            /// sidebar / UI. Toggling these shows/hides the corresponding
            /// section (e.g. "archive", "terminal", "bookmarks").
            feature_toggles: {
                let mut m = HashMap::new();
                m.insert("archive".to_string(), true);
                m.insert("terminal".to_string(), false);
                m.insert("bookmarks".to_string(), true);
                m
            },
            default_dir: None,
            vim_keys: false,
            show_tabs: true,
            show_nav_row: true,
            show_address_bar: true,
            show_search_box: true,
            show_action_row: true,
            toolbar_height: 28.0,
            recent: Vec::new(),
        }
    }
}

impl Settings {
    /// Remembered view for a `folder_view_key`, or the global default when
    /// that folder has never had its view set individually.
    pub fn view_for_key(&self, key: &str) -> ViewMode {
        self.folder_views
            .get(key)
            .copied()
            .unwrap_or(self.view_mode)
    }

    /// Remember `mode` as the view for one folder/archive location only.
    pub fn set_view_for_key(&mut self, key: &str, mode: ViewMode) {
        self.folder_views.insert(key.to_string(), mode);
    }

    pub fn accent_color(&self) -> Color32 {
        let [r, g, b] = self.accent;
        Color32::from_rgb(r, g, b)
    }

    pub fn config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("file-explorer").join("config.toml"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        toml::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = toml::to_string_pretty(self) {
            let _ = std::fs::write(&path, text);
        }
    }

    /// Apply theme + accent + density + zoom to the egui context.
    /// Cheap enough to call whenever a setting changes (not every frame).
    pub fn apply(&self, ctx: &Context) {
        let is_dark = self.theme.is_dark();
        // egui 0.38 keeps separate dark/light styles; activate the matching
        // theme first, otherwise set_visuals lands on the inactive style.
        ctx.set_theme(if is_dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        // Let the OS window (native titlebar) follow the chosen theme too.
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if is_dark {
            egui::SystemTheme::Dark
        } else {
            egui::SystemTheme::Light
        }));
        let accent = self.accent_color();
        let mut visuals = if is_dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let (panel, window, extreme) = match self.theme {
            ThemePreset::Dark => (
                Color32::from_rgb(32, 32, 32),
                Color32::from_rgb(38, 38, 38),
                Color32::from_rgb(24, 24, 24),
            ),
            ThemePreset::Light => (
                Color32::from_rgb(243, 243, 243),
                Color32::WHITE,
                Color32::from_rgb(232, 232, 232),
            ),
            ThemePreset::Dracula => (
                Color32::from_rgb(52, 55, 70),
                Color32::from_rgb(40, 42, 54),
                Color32::from_rgb(33, 34, 44),
            ),
            ThemePreset::Nord => (
                Color32::from_rgb(59, 66, 82),
                Color32::from_rgb(46, 52, 64),
                Color32::from_rgb(42, 48, 59),
            ),
            ThemePreset::SolarizedDark => (
                Color32::from_rgb(7, 54, 66),
                Color32::from_rgb(0, 43, 54),
                Color32::from_rgb(0, 32, 41),
            ),
            ThemePreset::Gruvbox => (
                Color32::from_rgb(50, 48, 45),
                Color32::from_rgb(40, 40, 40),
                Color32::from_rgb(29, 32, 33),
            ),
            ThemePreset::HighContrast => (
                Color32::from_rgb(10, 10, 10),
                Color32::BLACK,
                Color32::from_rgb(20, 20, 20),
            ),
        };
        let border = if is_dark {
            Color32::from_rgb(80, 80, 80)
        } else {
            Color32::from_rgb(170, 170, 170)
        };
        visuals.panel_fill = panel;
        visuals.window_fill = window;
        visuals.extreme_bg_color = extreme;
        visuals.faint_bg_color = window;
        // Selected text/elements: accent background with a readable text
        // color (egui uses `selection.stroke` as the text color of selected
        // selectable labels, so it must contrast with `bg_fill`).
        let luminance =
            0.299 * accent.r() as f32 + 0.587 * accent.g() as f32 + 0.114 * accent.b() as f32;
        let on_accent = if luminance > 140.0 {
            Color32::BLACK
        } else {
            Color32::WHITE
        };
        visuals.selection.bg_fill = accent;
        visuals.selection.stroke = egui::Stroke::new(1.0, on_accent);
        visuals.hyperlink_color = accent;
        visuals.window_stroke = egui::Stroke::new(1.0, border);
        // Widgets follow the preset as well, so the whole app re-themes
        // (buttons, menus, text fields, scroll areas…), not just the panels.
        visuals.widgets.noninteractive.bg_fill = window;
        visuals.widgets.noninteractive.weak_bg_fill = panel;
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, border);
        visuals.widgets.inactive.bg_fill = window;
        visuals.widgets.inactive.weak_bg_fill = panel;
        visuals.widgets.hovered.bg_fill = accent.gamma_multiply(0.20);
        visuals.widgets.hovered.weak_bg_fill = accent.gamma_multiply(0.30);
        visuals.widgets.active.bg_fill = accent.gamma_multiply(0.30);
        visuals.widgets.active.weak_bg_fill = accent.gamma_multiply(0.45);
        ctx.set_visuals(visuals);

        // Mutate the active style instead of replacing it: replacing would
        // discard the visuals set above (Style::default() carries default
        // visuals), making every preset look like the default theme.
        ctx.global_style_mut(|style| {
            match self.density {
                Density::Compact => {
                    style.spacing.item_spacing = egui::vec2(6.0, 2.0);
                    style.spacing.button_padding = egui::vec2(6.0, 2.0);
                    style.spacing.indent = 14.0;
                }
                Density::Comfortable => {
                    style.spacing.item_spacing = egui::vec2(8.0, 5.0);
                    style.spacing.button_padding = egui::vec2(8.0, 4.0);
                    style.spacing.indent = 18.0;
                }
            }
            style.text_styles.insert(
                egui::TextStyle::Heading,
                FontId::new(22.0, egui::FontFamily::Proportional),
            );
        });
        if (ctx.zoom_factor() - self.zoom).abs() > 0.001 {
            ctx.set_zoom_factor(self.zoom);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_roundtrip() {
        let s = Settings::default();
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.theme, ThemePreset::Dark);
        assert_eq!(back.accent, [74, 144, 217]);
        assert!(!back.show_hidden);
    }

    #[test]
    fn columns_view_mode_roundtrips() {
        let mut s = Settings::default();
        s.view_mode = ViewMode::Columns;
        let text = toml::to_string_pretty(&s).unwrap();
        assert!(text.contains("Columns"));
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.view_mode, ViewMode::Columns);
        assert_eq!(ViewMode::Columns.name(), "Columns (Miller)");
    }

    #[test]
    fn preview_defaults_on_for_old_configs() {
        assert!(Settings::default().show_preview);
        // A config written before `show_preview` existed must still load
        // (and get the pane shown) instead of falling back to defaults.
        let text = toml::to_string_pretty(&Settings::default()).unwrap();
        let old: String = text
            .lines()
            .filter(|l| !l.starts_with("show_preview"))
            .collect::<Vec<_>>()
            .join("\n");
        let back: Settings = toml::from_str(&old).unwrap();
        assert!(back.show_preview);
    }

    #[test]
    fn per_folder_views_roundtrip_and_fall_back() {
        let mut s = Settings::default();
        assert_eq!(s.view_mode, ViewMode::List);
        // No remembered view -> global default.
        assert_eq!(s.view_for_key("dir:/photos"), ViewMode::List);
        s.set_view_for_key("dir:/photos", ViewMode::Grid);
        s.set_view_for_key("dir:/code", ViewMode::Columns);
        assert_eq!(s.view_for_key("dir:/photos"), ViewMode::Grid);
        assert_eq!(s.view_for_key("dir:/code"), ViewMode::Columns);
        assert_eq!(s.view_for_key("dir:/other"), ViewMode::List);

        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.view_for_key("dir:/photos"), ViewMode::Grid);
        assert_eq!(back.view_for_key("dir:/code"), ViewMode::Columns);
        assert_eq!(back.folder_views.len(), 2);

        // Configs from before per-folder views (no folder_views key at
        // all) still load, with every folder on the default view.
        let mut value: toml::Value = toml::from_str(&text).unwrap();
        value.as_table_mut().unwrap().remove("folder_views");
        let old: Settings = toml::from_str(&toml::to_string(&value).unwrap()).unwrap();
        assert!(old.folder_views.is_empty());
        assert_eq!(old.view_for_key("dir:/photos"), ViewMode::List);
    }

    #[test]
    fn light_is_only_light_theme() {
        assert!(!ThemePreset::Light.is_dark());
        assert!(ThemePreset::Dracula.is_dark());
    }
}
