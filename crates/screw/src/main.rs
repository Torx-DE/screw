//! Screw: the Torx terminal emulator, a Wayland window hosting a shell
//! on a PTY. The VT parser turns shell output into a cell grid, the
//! renderer paints it, keyboard input goes straight back to the shell.
//! Mouse-drag selection with Ctrl+Shift+C copy and Ctrl+Shift+V paste
//! over the Wayland clipboard.

mod grid;
mod parser;
mod pty;
mod repeat;

use grid::{Cell, Grid, Mods};
use parser::{ColorIdx, DEFAULT_BG, DEFAULT_FG};
use pty::Pty;
use torx_client::{App, Client, Event};

/// The 256-color palette: 16 base + 6x6x6 cube + 24 grays, dark base.
fn palette(idx: ColorIdx) -> (u8, u8, u8) {
    const BASE: [(u8, u8, u8); 16] = [
        (22, 26, 40),    // 0 bg
        (208, 70, 72),   // 1 red
        (163, 190, 140), // 2 green
        (235, 203, 139), // 3 yellow
        (122, 162, 247), // 4 blue
        (187, 134, 192), // 5 magenta
        (111, 197, 205), // 6 cyan
        (196, 202, 212), // 7 light gray
        (110, 116, 138), // 8 dark gray
        (240, 113, 120), // 9
        (174, 220, 152), // 10
        (246, 220, 165), // 11
        (146, 185, 255), // 12
        (208, 162, 216), // 13
        (140, 218, 227), // 14
        (226, 232, 255), // 15 fg
    ];
    match idx {
        0..=15 => BASE[idx as usize],
        16..=231 => {
            let i = idx - 16;
            let (r, g, b) = (i / 36, (i % 36) / 6, i % 6);
            let level = |v: u16| -> u8 {
                if v == 0 {
                    0
                } else {
                    (55 + v * 40) as u8
                }
            };
            (level(r), level(g), level(b))
        }
        232..=255 => {
            let v = 8 + (idx - 232) * 10;
            (v as u8, v as u8, v as u8)
        }
        256 => (226, 232, 255), // default fg
        _ => (22, 26, 40),      // default bg (257)
    }
}

const CELL_W: u32 = 9;
const CELL_H: u32 = 17;
/// Space between the window edges and the text grid (insets the text
/// from the chrome on all sides).
const PAD_X: u32 = 10;
const PAD_Y: u32 = 8;

/// How many wheel notches of scroll per pixel-ish unit (wl_pointer axis
/// sends ~10-15 per notch).
fn wheel_lines(dy: f64) -> i32 {
    (dy / 12.0).round().clamp(-5.0, 5.0) as i32
}

fn main() {
    let shell = std::env::var("SCREW_SHELL").unwrap_or_else(|_| "/bin/bash".into());
    let cols: u16 = 80;
    let rows: u16 = 24;
    let width = (cols as u32) * CELL_W + 2 * PAD_X;
    let height = (rows as u32) * CELL_H + 2 * PAD_Y;

    let pty = Pty::spawn(&shell, cols, rows).expect("screw: failed to spawn the shell");
    let mut client = Client::connect("Screw", "screw", width, height);

    let mut grid = Grid::new(rows, cols);
    let mut parser = parser::Parser::new();
    let mut frame = torx_client::Frame::new(width, height);
    let mut dirty = true;
    // Lines scrolled back into history (0 = live view).
    let mut scroll_offset: usize = 0;
    // Mouse selection: anchor and end cell (live view only).
    let mut sel: Option<((u16, u16), (u16, u16))> = None;
    let mut dragging = false;

    let mut repeat = repeat::KeyRepeat::default();
    loop {
        // Wait on the wayland fd AND the pty master.
        let timeout = repeat.timeout_ms(std::time::Instant::now(), 100);
        let (events, pty_ready) = client.poll_with_fds(&[pty.master], timeout);
        if client.closed() {
            return;
        }
        if pty_ready.contains(&0) {
            let mut buf = [0u8; 8192];
            let n = pty.read(&mut buf);
            if std::env::var("SCREW_DEBUG").is_ok() {
                eprintln!("pty read {} bytes: {:?}", n, String::from_utf8_lossy(&buf[..n.min(64)]));
            }
            if n > 0 {
                parser.feed(&buf[..n], &mut grid);
                // Any shell output snaps the view back to the live bottom
                // (standard terminal behavior).
                scroll_offset = 0;
                let reply = parser.take_reply();
                if !reply.is_empty() {
                    pty.write(&reply);
                }
                dirty = true;
            }
        }
        for ev in events {
            if let Event::Key(k) = &ev {
                if std::env::var("SCREW_DEBUG").is_ok() {
                    eprintln!("screw key: code={} ch={:?} special={:?} pressed={} ctrl={} shift={}", k.code, k.ch, k.special, k.pressed, k.ctrl, k.shift);
                }
            }
            match ev {
                Event::Close => return,
                Event::Configured => dirty = true,
                Event::Resize { width, height } => {
                    // Grid geometry follows the window; the shell learns
                    // via the pty size ioctl (its SIGWINCH fires there).
                    let cols = ((width.saturating_sub(2 * PAD_X) / CELL_W).max(4)) as u16;
                    let rows = ((height.saturating_sub(2 * PAD_Y) / CELL_H).max(2)) as u16;
                    grid.resize(rows, cols);
                    pty.resize(cols, rows);
                    frame = torx_client::Frame::new(width, height);
                    scroll_offset = 0;
                    dirty = true;
                }
                Event::Scroll { dy } => {
                    // Wheel scrolls into the scrollback; only meaningful on
                    // the primary buffer (alt screens manage their own view).
                    if !grid.in_alt_screen() {
                        let max = grid.scrollback().len();
                        let target = scroll_offset as i64 - wheel_lines(dy) as i64;
                        scroll_offset = (target.clamp(0, max as i64)) as usize;
                        dirty = true;
                    }
                }
                Event::Key(key) => {
                    if !key.pressed {
                        repeat.release(key.code);
                        continue;
                    }
                    // Clipboard chords: Ctrl+Shift+C copies the selection,
                    // Ctrl+Shift+V pastes the clipboard into the shell
                    // (plain Ctrl+C/V keep reaching the shell as usual).
                    if key.ctrl && key.shift {
                        match key.ch {
                            Some('C') | Some('c') => {
                                let text = selection_text(&grid, sel);
                                if std::env::var("SCREW_DEBUG").is_ok() {
                                    eprintln!("screw: copy, sel={sel:?}, text={text:?}");
                                }
                                if let Some(text) = text {
                                    client.set_clipboard(&text);
                                }
                                continue;
                            }
                            Some('V') | Some('v') => {
                                client.request_clipboard();
                                continue;
                            }
                            _ => {}
                        }
                    }
                    // Typing always returns to the live view.
                    if scroll_offset != 0 {
                        scroll_offset = 0;
                        dirty = true;
                    }
                    let bytes = encode_key(&key);
                    if !bytes.is_empty() {
                        pty.write(&bytes);
                    }
                    repeat.press(key.code, bytes, std::time::Instant::now());
                }
                Event::Pointer { x, y, pressed } => {
                    let cell = cell_at(&grid, x, y);
                    if pressed {
                        // Start or extend the selection.
                        if let Some(c) = cell {
                            if dragging {
                                if let Some((a, _)) = sel {
                                    sel = Some((a, c));
                                }
                            } else {
                                sel = Some((c, c));
                                dragging = true;
                            }
                        }
                        dirty = true;
                    } else if dragging {
                        // Finish the drag: keep the selection.
                        if let Some(c) = cell {
                            if let Some((a, _)) = sel {
                                sel = Some((a, c));
                            }
                        }
                        dragging = false;
                        dirty = true;
                    }
                }
                Event::Clipboard { text } => {
                    // Bracketed paste when the app requested mode 2004.
                    if parser.bracketed_paste {
                        let mut bytes = b"\x1b[200~".to_vec();
                        bytes.extend_from_slice(text.as_bytes());
                        bytes.extend_from_slice(b"\x1b[201~");
                        pty.write(&bytes);
                    } else {
                        pty.write(text.as_bytes());
                    }
                }
            }
        }
        // Held key: re-send on schedule (Wayland does not repeat for us).
        if let Some(bytes) = repeat.due(std::time::Instant::now()) {
            if scroll_offset != 0 {
                scroll_offset = 0;
                dirty = true;
            }
            pty.write(&bytes);
        }
        if dirty {
            render(&mut client.app, &mut frame, &grid, scroll_offset, &sel);
            client.present(&frame);
            dirty = false;
        }
    }
}

/// Encode a key event as bytes for the pty (standard xterm-style).
fn encode_key(key: &torx_client::KeyEvent) -> Vec<u8> {
    if !key.pressed {
        return vec![];
    }
    if key.ctrl {
        if let Some(ch) = key.ch {
            // Ctrl+letter -> control char.
            let up = ch.to_ascii_uppercase();
            if up.is_ascii_uppercase() {
                return vec![up as u8 - b'A' + 1];
            }
            return vec![];
        }
        return vec![];
    }
    if let Some(special) = key.special {
        return match special {
            "enter" => b"\r".to_vec(),
            "backspace" => b"\x7f".to_vec(),
            "tab" => b"\t".to_vec(),
            "esc" => b"\x1b".to_vec(),
            "up" => b"\x1b[A".to_vec(),
            "down" => b"\x1b[B".to_vec(),
            "right" => b"\x1b[C".to_vec(),
            "left" => b"\x1b[D".to_vec(),
            "home" => b"\x1b[H".to_vec(),
            "end" => b"\x1b[F".to_vec(),
            "pgup" => b"\x1b[5~".to_vec(),
            "pgdn" => b"\x1b[6~".to_vec(),
            "delete" => b"\x1b[3~".to_vec(),
            _ => vec![],
        };
    }
    if let Some(ch) = key.ch {
        let mut buf = [0u8; 4];
        ch.encode_utf8(&mut buf).as_bytes().to_vec()
    } else {
        vec![]
    }
}

/// Paint the grid (plus cursor) into the frame, honoring the scrollback
/// viewport. `offset` lines of history sit above the live grid.
fn render(
    client: &mut App,
    frame: &mut torx_client::Frame,
    grid: &Grid,
    offset: usize,
    sel: &Option<((u16, u16), (u16, u16))>,
) {
    frame.fill(palette(DEFAULT_BG).tuple());
    let font = &mut client.font_system;
    let cache = &mut client.swash_cache;
    let cols = grid.cols() as u32;
    let rows = grid.rows() as u32;

    // View rows: scrollback tail + live grid.
    let sb = grid.scrollback();
    let live_top = sb.len().saturating_sub(offset);
    let mut row_cells: Vec<Cell> = Vec::with_capacity(cols as usize);
    let mut y: u32 = 0;
    let mut row_idx: i64 = live_top as i64;
    while (y as i64) < rows as i64 {
        row_cells.clear();
        if let Some(line) = sb.get(row_idx as usize) {
            row_cells.extend_from_slice(line);
        } else {
            let grid_row = (row_idx - sb.len() as i64).max(0) as u16;
            if grid_row < grid.rows() {
                for x in 0..grid.cols() {
                    row_cells.push(grid.at(x, grid_row).copied().unwrap_or_default());
                }
            }
        }
        row_cells.resize(cols as usize, Cell::default());
        for (col, cell) in row_cells.iter().enumerate() {
            draw_cell(frame, cache, font, col as u32, y, cell, false);
        }
        y += 1;
        row_idx += 1;
    }

    // Selection highlight on the live view.
    if offset == 0 {
        if let Some((a, b)) = sel {
            let (c0, r0, c1, r1) = norm_rect(*a, *b);
            let x = PAD_X as i32 + (c0 as u32 * CELL_W) as i32;
            let y = PAD_Y as i32 + (r0 as u32 * CELL_H) as i32;
            let w = ((c1 - c0 + 1) as u32) * CELL_W;
            let h = ((r1 - r0 + 1) as u32) * CELL_H;
            frame.rounded_rect(x, y, w, h, 0.0, (122, 162, 247, 80));
        }
    }

    // Cursor only on the live view.
    if offset == 0 && grid.cursor_visible {
        let (cx, cy) = grid.cursor();
        let x = PAD_X as i32 + (cx as u32 * CELL_W) as i32;
        let y = PAD_Y as i32 + (cy as u32 * CELL_H) as i32;
        frame.rect(x, y, CELL_W, CELL_H, (122, 162, 247, 90));
        if let Some(cell) = grid.at(cx, cy) {
            frame.text(cache, font, x as f32, y as f32 + 2.0, 13.0,
                palette(DEFAULT_FG).tuple(), &cell.ch.to_string());
        }
    }
}

/// Map a pointer position to a grid cell (live view), or None when the
/// pointer is outside the text area.
fn cell_at(grid: &Grid, x: f64, y: f64) -> Option<(u16, u16)> {
    let x = (x as u32).saturating_sub(PAD_X);
    let y = (y as u32).saturating_sub(PAD_Y);
    let col = (x / CELL_W) as u16;
    let row = (y / CELL_H) as u16;
    if col < grid.cols() && row < grid.rows() {
        Some((col, row))
    } else {
        None
    }
}

/// Normalize two corner cells into (c0, r0, c1, r1).
fn norm_rect(a: (u16, u16), b: (u16, u16)) -> (u16, u16, u16, u16) {
    let (c0, c1) = (a.0.min(b.0), a.0.max(b.0));
    let (r0, r1) = (a.1.min(b.1), a.1.max(b.1));
    (c0, r0, c1, r1)
}

/// Extract the selected text: rows joined with newlines, trailing blanks
/// trimmed per row (standard terminal copy).
fn selection_text(grid: &Grid, sel: Option<((u16, u16), (u16, u16))>) -> Option<String> {
    let (a, b) = sel?;
    let (c0, r0, c1, r1) = norm_rect(a, b);
    let mut out = String::new();
    for row in r0..=r1 {
        let mut line = String::new();
        for col in c0..=c1 {
            if let Some(cell) = grid.at(col, row) {
                line.push(cell.ch);
            }
        }
        let trimmed = line.trim_end();
        out.push_str(trimmed);
        if row != r1 {
            out.push('\n');
        }
    }
    Some(out)
}

fn draw_cell(
    frame: &mut torx_client::Frame,
    cache: &mut cosmic_text::SwashCache,
    font: &mut cosmic_text::FontSystem,
    col: u32,
    row: u32,
    cell: &Cell,
    is_cursor: bool,
) {
    let _ = is_cursor;
    let x = PAD_X as i32 + (col * CELL_W) as i32;
    let y = PAD_Y as i32 + (row * CELL_H) as i32;
    let reverse = cell.mods == Mods::REVERSE || cell.mods.0 == Mods::BOLD.0 | Mods::REVERSE.0;
    let bold = cell.mods.0 & Mods::BOLD.0 != 0;
    // Classic terminal look: bold on the base 16 brightens to the pair.
    let fg = if bold && cell.fg < 8 && !reverse { cell.fg + 8 } else { cell.fg };
    let (fg_c, bg_c) = if reverse {
        (palette(cell.bg.min(257)), palette(cell.fg.min(257)))
    } else {
        (palette(fg), palette(cell.bg))
    };
    if cell.bg != DEFAULT_BG || reverse {
        frame.rect(x, y, CELL_W, CELL_H, bg_c.tuple());
    }
    if cell.ch != ' ' {
        frame.text(cache, font, x as f32, y as f32 + 2.0, 13.0, fg_c.tuple(),
            &cell.ch.to_string());
    }
}

trait ColorTuple {
    fn tuple(self) -> (u8, u8, u8, u8);
}

impl ColorTuple for (u8, u8, u8) {
    fn tuple(self) -> (u8, u8, u8, u8) {
        (self.0, self.1, self.2, 255)
    }
}
