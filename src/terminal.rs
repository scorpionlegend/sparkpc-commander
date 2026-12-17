//! Built-in terminal: a real OS shell (PowerShell / cmd on Windows,
//! `$SHELL` on Unix) attached to a pseudo-terminal via `portable-pty`,
//! rendered with the `vt100` parser. This is a genuine PTY, so interactive
//! programs, colours, line editing and Ctrl+C all behave like a real terminal.

use eframe::egui::{
    Align2, Color32, Event, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, Ui, Vec2,
};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

pub struct Terminal {
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Option<Box<dyn Child + Send>>,
    reader_rx: Receiver<Vec<u8>>,
    parser: vt100::Parser,
    pub shell_label: String,
    shell_program: String,
    start_cwd: PathBuf,
    scrollback_offset: usize,
    pub exit_status: Option<String>,
}

fn detect_shell(setting: &str) -> String {
    if !setting.trim().is_empty() {
        return setting.trim().to_string();
    }
    #[cfg(windows)]
    {
        "powershell.exe".to_string()
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "bash".to_string())
    }
}

fn nonzero(v: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(v.max(1)).unwrap()
}

impl Terminal {
    pub fn spawn(shell_setting: &str, cwd: &Path, rows: u16, cols: u16) -> Result<Self, String> {
        let shell = detect_shell(shell_setting);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("openpty failed: {e}"))?;

        let mut cmd = CommandBuilder::new(&shell);
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        #[cfg(windows)]
        cmd.env("PROMPT", "$E[1;32m$P$E[0m > ");
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("could not start shell '{shell}': {e}"))?;

        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let (tx, rx) = channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        Ok(Self {
            writer,
            master: pair.master,
            child: Some(child),
            reader_rx: rx,
            parser: vt100::Parser::new(nonzero(rows), nonzero(cols), 2000),
            shell_label: shell.clone(),
            shell_program: shell,
            start_cwd: cwd.to_path_buf(),
            scrollback_offset: 0,
            exit_status: None,
        })
    }

    pub fn start_cwd(&self) -> &Path {
        &self.start_cwd
    }

    pub fn restart(&mut self) {
        self.kill_child();
        let (rows, cols) = {
            let (r, c) = self.parser.screen().size();
            (r.get(), c.get())
        };
        if let Ok(fresh) = Self::spawn(&self.shell_program, &self.start_cwd.clone(), rows, cols) {
            *self = fresh;
        }
    }

    fn kill_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
        }
    }

    /// Drain PTY output into the vt100 parser. Returns true if anything changed.
    pub fn poll_output(&mut self) -> bool {
        let mut changed = false;
        while let Ok(chunk) = self.reader_rx.try_recv() {
            self.parser.process(&chunk);
            changed = true;
            // Applications (PowerShell waits on this at startup!) query the
            // cursor position with ESC[6n and block until the terminal
            // answers ESC[{row};{col}R. Answer like a real terminal would.
            if chunk.windows(4).any(|w| w == b"\x1b[6n") {
                let (row, col) = self.parser.screen().cursor_position();
                let reply = format!("\x1b[{};{}R", row + 1, col + 1);
                self.write_bytes(reply.as_bytes());
            }
            // Primary Device Attributes query ESC[c / ESC[0c.
            if chunk.windows(3).any(|w| w == b"\x1bc") || chunk.windows(4).any(|w| w == b"\x1b[0c")
            {
                self.write_bytes(b"\x1b[?65;1;9c");
            }
        }
        if self.exit_status.is_none() {
            if let Some(child) = self.child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    self.exit_status = Some(format!("shell exited ({status})"));
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        let _ = self.writer.write_all(bytes);
        let _ = self.writer.flush();
    }

    pub fn clear(&mut self) {
        self.scrollback_offset = 0;
        self.parser.screen_mut().set_scrollback(0);
        self.parser.process(b"\x1b[2J\x1b[3J\x1b[H");
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let (cur_rows, cur_cols) = self.parser.screen().size();
        if cur_rows.get() == rows && cur_cols.get() == cols {
            return;
        }
        self.parser.set_size(nonzero(rows), nonzero(cols));
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }

    /// Ask the running shell to change directory (used by "Open terminal here").
    pub fn cd_to(&mut self, path: &Path) {
        let shown = path.display().to_string();
        let text = if cfg!(windows) && self.shell_program.to_ascii_lowercase().contains("cmd") {
            format!("cd /d \"{}\"\r", shown.replace('"', ""))
        } else if cfg!(windows) {
            format!(
                "Set-Location -LiteralPath '{}'\r",
                shown.replace('\'', "''")
            )
        } else {
            format!("cd '{}'\r", shown.replace('\'', "'\\''"))
        };
        self.write_bytes(text.as_bytes());
    }

    fn scroll_by(&mut self, delta_lines: i32) {
        let len = self.parser.screen().scrollback_len() as i32;
        let cur = self.scrollback_offset as i32;
        let next = (cur + delta_lines).clamp(0, len.max(0)) as usize;
        self.scrollback_offset = next;
        self.parser.screen_mut().set_scrollback(next);
    }

    /// Render the terminal grid and route keyboard/mouse input to the PTY.
    /// Returns true while the terminal has keyboard focus.
    pub fn show(&mut self, ui: &mut Ui, font_size: f32, bg: Color32, fg_default: Color32) -> bool {
        self.poll_output();
        let font_id = FontId::monospace(font_size);
        let cell = ui
            .painter()
            .layout_no_wrap("M".to_string(), font_id.clone(), Color32::WHITE)
            .size();
        let (cell_w, cell_h) = (cell.x.max(4.0), cell.y.max(8.0));
        let avail = ui.available_size();
        let cols = ((avail.x / cell_w).floor() as u16).clamp(20, 500);
        let rows = ((avail.y / cell_h).floor() as u16).clamp(3, 300);
        self.resize(rows, cols);

        let size = Vec2::new(cell_w * cols as f32, cell_h * rows as f32);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let rect = Rect::from_min_size(rect.min, size);
        if response.clicked() {
            response.request_focus();
        }
        let focused = response.has_focus();

        let painter = ui.painter().clone();
        painter.rect_filled(rect, 4.0, bg);

        let screen = self.parser.screen();
        let (total_rows, total_cols) = screen.size();
        let cursor_pos = screen.cursor_position();
        let hide_cursor = screen.hide_cursor();
        for r in 0..total_rows.get() {
            for c in 0..total_cols.get() {
                let Some(celldata) = screen.cell(r, c) else {
                    continue;
                };
                if celldata.is_wide_continuation() {
                    continue;
                }
                let pos = Pos2::new(
                    rect.min.x + c as f32 * cell_w,
                    rect.min.y + r as f32 * cell_h,
                );
                let cell_rect = Rect::from_min_size(pos, Vec2::new(cell_w, cell_h));
                let mut fg = vt_color(celldata.fgcolor(), fg_default);
                let mut bgc = vt_color(celldata.bgcolor(), Color32::TRANSPARENT);
                if celldata.inverse() {
                    std::mem::swap(&mut fg, &mut bgc);
                    if bgc == Color32::TRANSPARENT {
                        bgc = bg;
                    }
                }
                if celldata.dim() {
                    fg = Color32::from_rgb(fg.r() / 2, fg.g() / 2, fg.b() / 2);
                }
                if bgc != Color32::TRANSPARENT {
                    painter.rect_filled(cell_rect, 0.0, bgc);
                }
                let contents = celldata.contents();
                if contents.trim().is_empty() {
                    continue;
                }
                painter.text(pos, Align2::LEFT_TOP, contents, font_id.clone(), fg);
                if celldata.bold() {
                    // egui has no bold monospace weight; overdraw slightly.
                    painter.text(
                        Pos2::new(pos.x + 0.5, pos.y),
                        Align2::LEFT_TOP,
                        contents,
                        font_id.clone(),
                        fg,
                    );
                }
                if celldata.underline() {
                    let y = pos.y + cell_h - 2.0;
                    painter.line_segment(
                        [Pos2::new(pos.x, y), Pos2::new(pos.x + cell_w, y)],
                        Stroke::new(1.0, fg),
                    );
                }
            }
        }
        // Cursor (translucent block, blinking, only on the live screen).
        if !hide_cursor && self.scrollback_offset == 0 {
            let blink_on = (ui.ctx().input(|i| i.time) % 1.0) < 0.65;
            if blink_on {
                let (cr, cc) = cursor_pos;
                let pos = Pos2::new(
                    rect.min.x + cc as f32 * cell_w,
                    rect.min.y + cr as f32 * cell_h,
                );
                let cursor_rect = Rect::from_min_size(pos, Vec2::new(cell_w, cell_h));
                painter.rect_filled(
                    cursor_rect,
                    0.0,
                    Color32::from_rgba_unmultiplied(
                        fg_default.r(),
                        fg_default.g(),
                        fg_default.b(),
                        90,
                    ),
                );
            }
        }

        // ---- input ------------------------------------------------------
        let events: Vec<Event> = ui.ctx().input(|i| i.events.clone());
        let app_cursor = self.parser.screen().application_cursor();
        let bracketed = self.parser.screen().bracketed_paste();
        for event in &events {
            match event {
                Event::MouseWheel { delta, .. } if response.hovered() => {
                    if delta.y > 0.0 {
                        self.scroll_by(3);
                    } else if delta.y < 0.0 {
                        self.scroll_by(-3);
                    }
                }
                Event::Text(text) if focused => {
                    if text != "\r" && text != "\n" {
                        self.write_bytes(text.as_bytes());
                    }
                }
                Event::Paste(text) if focused => {
                    if bracketed {
                        let wrapped = format!("\x1b[200~{text}\x1b[201~");
                        self.write_bytes(wrapped.as_bytes());
                    } else {
                        self.write_bytes(text.as_bytes());
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if focused => {
                    if modifiers.ctrl && modifiers.shift && *key == Key::C {
                        ui.ctx().copy_text(self.parser.screen().contents());
                        continue;
                    }
                    if let Some(bytes) = key_bytes(*key, *modifiers, app_cursor) {
                        self.write_bytes(&bytes);
                    }
                }
                _ => {}
            }
        }
        focused
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.kill_child();
    }
}

/// Map an egui key press to the bytes a terminal should receive.
pub fn key_bytes(key: Key, modifiers: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    if modifiers.ctrl {
        if let Some(letter) = key_letter(key) {
            // Ctrl+letter -> control code (Ctrl+C = 0x03, ...). Ctrl+Shift+C handled by caller.
            if !(modifiers.shift && letter == b'c') {
                return Some(vec![letter - b'a' + 1]);
            }
        }
        if key == Key::Backspace {
            return Some(vec![0x08]); // Ctrl+Backspace
        }
    }
    let arrow = |normal: &[u8], app: &[u8]| {
        if app_cursor {
            app.to_vec()
        } else {
            normal.to_vec()
        }
    };
    Some(match key {
        Key::Enter => b"\r".to_vec(),
        Key::Backspace => b"\x7f".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::Escape => b"\x1b".to_vec(),
        Key::ArrowUp => arrow(b"\x1b[A", b"\x1bOA"),
        Key::ArrowDown => arrow(b"\x1b[B", b"\x1bOB"),
        Key::ArrowRight => arrow(b"\x1b[C", b"\x1bOC"),
        Key::ArrowLeft => arrow(b"\x1b[D", b"\x1bOD"),
        Key::Home => arrow(b"\x1b[H", b"\x1bOH"),
        Key::End => arrow(b"\x1b[F", b"\x1bOF"),
        Key::PageUp => b"\x1b[5~".to_vec(),
        Key::PageDown => b"\x1b[6~".to_vec(),
        Key::Delete => b"\x1b[3~".to_vec(),
        Key::F1 => b"\x1bOP".to_vec(),
        Key::F2 => b"\x1bOQ".to_vec(),
        Key::F3 => b"\x1bOR".to_vec(),
        Key::F4 => b"\x1bOS".to_vec(),
        Key::F5 => b"\x1b[15~".to_vec(),
        Key::F6 => b"\x1b[17~".to_vec(),
        Key::F7 => b"\x1b[18~".to_vec(),
        Key::F8 => b"\x1b[19~".to_vec(),
        Key::F9 => b"\x1b[20~".to_vec(),
        Key::F10 => b"\x1b[21~".to_vec(),
        Key::F11 => b"\x1b[23~".to_vec(),
        Key::F12 => b"\x1b[24~".to_vec(),
        _ => return None,
    })
}

fn key_letter(key: Key) -> Option<u8> {
    Some(match key {
        Key::A => b'a',
        Key::B => b'b',
        Key::C => b'c',
        Key::D => b'd',
        Key::E => b'e',
        Key::F => b'f',
        Key::G => b'g',
        Key::H => b'h',
        Key::I => b'i',
        Key::J => b'j',
        Key::K => b'k',
        Key::L => b'l',
        Key::M => b'm',
        Key::N => b'n',
        Key::O => b'o',
        Key::P => b'p',
        Key::Q => b'q',
        Key::R => b'r',
        Key::S => b's',
        Key::T => b't',
        Key::U => b'u',
        Key::V => b'v',
        Key::W => b'w',
        Key::X => b'x',
        Key::Y => b'y',
        Key::Z => b'z',
        _ => return None,
    })
}

pub fn vt_color(color: vt100::Color, default: Color32) -> Color32 {
    match color {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(idx) => idx_color(idx),
    }
}

fn idx_color(idx: u8) -> Color32 {
    const STANDARD: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 0, 0),
        (0, 205, 0),
        (205, 205, 0),
        (0, 0, 238),
        (205, 0, 205),
        (0, 205, 205),
        (229, 229, 229),
        (127, 127, 127),
        (255, 85, 85),
        (85, 255, 85),
        (255, 255, 85),
        (85, 85, 255),
        (255, 85, 255),
        (85, 255, 255),
        (255, 255, 255),
    ];
    match idx {
        0..=15 => {
            let (r, g, b) = STANDARD[idx as usize];
            Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let n = idx - 16;
            Color32::from_rgb(
                LEVELS[(n / 36) as usize],
                LEVELS[((n % 36) / 6) as usize],
                LEVELS[(n % 6) as usize],
            )
        }
        _ => {
            let v = 8 + 10 * (idx - 232);
            Color32::from_rgb(v, v, v)
        }
    }
}

/// Launch the OS terminal emulator in `path` (fallback when a PTY is unwanted).
pub fn open_external_terminal(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("powershell.exe")
            .arg("-NoExit")
            .current_dir(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-a")
            .arg("Terminal")
            .current_dir(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for prog in [
            "x-terminal-emulator",
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "kitty",
            "alacritty",
        ] {
            if std::process::Command::new(prog)
                .current_dir(path)
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
        }
        Err("no known terminal emulator found on PATH".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn indexed_colors() {
        assert_eq!(
            vt_color(vt100::Color::Idx(0), Color32::WHITE),
            Color32::from_rgb(0, 0, 0)
        );
        assert_eq!(
            vt_color(vt100::Color::Idx(1), Color32::WHITE),
            Color32::from_rgb(205, 0, 0)
        );
        // first cube colour after the standards: dark red-ish level 1
        assert_eq!(
            vt_color(vt100::Color::Idx(52), Color32::WHITE),
            Color32::from_rgb(95, 0, 0)
        );
        assert_eq!(
            vt_color(vt100::Color::Rgb(1, 2, 3), Color32::WHITE),
            Color32::from_rgb(1, 2, 3)
        );
        assert_eq!(
            vt_color(vt100::Color::Default, Color32::WHITE),
            Color32::WHITE
        );
    }

    #[test]
    fn key_mapping() {
        let plain = Modifiers::NONE;
        let ctrl = Modifiers::CTRL;
        assert_eq!(key_bytes(Key::C, ctrl, false), Some(vec![3]));
        assert_eq!(key_bytes(Key::Z, ctrl, false), Some(vec![26]));
        assert_eq!(key_bytes(Key::Enter, plain, false), Some(b"\r".to_vec()));
        assert_eq!(
            key_bytes(Key::ArrowUp, plain, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_bytes(Key::ArrowUp, plain, true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(key_bytes(Key::F5, plain, false), Some(b"\x1b[15~".to_vec()));
    }

    #[test]
    fn spawns_real_shell_and_runs_command() {
        // Real PTY round-trip: run `echo` and wait for its marker in the output.
        let cwd = std::env::temp_dir();
        let mut term = Terminal::spawn("", &cwd, 24, 80).expect("spawn shell");
        // Let the shell start up (it queries the cursor position first and
        // waits for the reply from poll_output), then type a command.
        let start = std::time::Instant::now();
        let mut wrote = false;
        let deadline = start + Duration::from_secs(20);
        let mut seen = String::new();
        while std::time::Instant::now() < deadline {
            term.poll_output();
            seen = term.parser.screen().contents();
            if !wrote && start.elapsed() > Duration::from_secs(2) {
                term.write_bytes(b"echo file-explorer-marker\r\n");
                wrote = true;
            }
            if seen.contains("file-explorer-marker") {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(
            seen.contains("file-explorer-marker"),
            "shell output was: {seen:?}"
        );
    }
}
