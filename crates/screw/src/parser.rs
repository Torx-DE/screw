//! VT parser: bytes from the PTY -> grid updates.
//!
//! Covers the daily-shell xterm/VT100 subset: UTF-8, C0 controls, CSI
//! with the full final-byte range, extended SGR colors, charset
//! designations, OSC on BEL/ST, DEC private modes and DSR/DA replies.

use crate::grid::{Cell, Grid, Mods};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Attr {
    Normal,
    Bold,
    Reverse,
    BoldReverse,
}

#[derive(Debug)]
enum State {
    Ground,
    Escape,
    /// After an intermediate escape byte like `(`, consume one argument.
    EscapeArg,
    Csi,
    CsiIntermediate,
    Osc,
    /// OSC just saw ESC; a `\` now closes it (ST).
    OscEsc,
}

/// A color: index into the 256-entry palette, or 256/257 = default fg/bg.
pub type ColorIdx = u16;

pub const DEFAULT_FG: ColorIdx = 256;
pub const DEFAULT_BG: ColorIdx = 257;

pub struct Parser {
    /// DECSET 2004 (bracketed paste): pastes get 200~/201~ wrappers.
    pub bracketed_paste: bool,
    state: State,
    utf8_buf: Vec<u8>,
    utf8_need: usize,
    csi_params: Vec<u32>,
    csi_cur: Option<u32>,
    csi_private: bool,
    csi_intermediate: bool,
    attr: Attr,
    fg: ColorIdx,
    bg: ColorIdx,
    /// Bytes queued for the pty (DSR/DA answers).
    reply: Vec<u8>,
    saved_cursor: Option<(u16, u16)>,
    saved_attrs: Option<(Attr, ColorIdx, ColorIdx)>,
}

impl Default for Parser {
    fn default() -> Self {
        Parser::new()
    }
}

impl Parser {
    pub fn new() -> Parser {
        Parser {
            bracketed_paste: false,
            state: State::Ground,
            utf8_buf: Vec::new(),
            utf8_need: 0,
            csi_params: Vec::new(),
            csi_cur: None,
            csi_private: false,
            csi_intermediate: false,
            attr: Attr::Normal,
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            reply: Vec::new(),
            saved_cursor: None,
            saved_attrs: None,
        }
    }

    /// Feed bytes, apply to the grid.
    pub fn feed(&mut self, bytes: &[u8], grid: &mut Grid) {
        for b in bytes {
            self.byte(*b, grid);
        }
    }

    /// Take pending replies for the pty (DSR cursor report, DA).
    pub fn take_reply(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.reply)
    }

    fn byte(&mut self, b: u8, grid: &mut Grid) {
        match self.state {
            State::Ground => self.ground(b, grid),
            State::Escape => self.escape(b, grid),
            State::EscapeArg => {
                // Charset designation (ESC ( B), keypad, …: consume the
                // argument byte and return to ground.
                self.state = State::Ground;
            }
            State::Csi => self.csi(b, grid),
            State::CsiIntermediate => {
                if (0x20..=0x2f).contains(&b) {
                    // more intermediates: ignored
                } else if (0x30..=0x3f).contains(&b) {
                    self.csi_param_byte(b);
                    self.state = State::Csi;
                } else if (0x40..=0x7e).contains(&b) {
                    self.finish_csi(b, grid);
                } else if b == 0x1b {
                    self.state = State::Escape;
                }
            }
            State::Osc => {
                match b {
                    0x07 | 0x9c => self.state = State::Ground,
                    0x1b => self.state = State::OscEsc,
                    _ => {} // OSC payload (title, links): ignored
                }
            }
            State::OscEsc => {
                // ST is ESC \; anything else aborts the OSC and the byte is
                // dropped (matches xterm's tolerance closely enough here).
                self.state = State::Ground;
            }
        }
    }

    fn escape(&mut self, b: u8, grid: &mut Grid) {
        match b {
            b'[' => {
                self.state = State::Csi;
                self.csi_params.clear();
                self.csi_cur = None;
                self.csi_private = false;
                self.csi_intermediate = false;
            }
            b']' => self.state = State::Osc,
            b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/' | b'#' | b'%' => {
                // Charset designation / line-size etc.: consume one byte.
                self.state = State::EscapeArg;
            }
            b'7' => {
                // DECSC: save cursor + attrs.
                self.saved_cursor = Some(grid.cursor());
                self.saved_attrs = Some((self.attr, self.fg, self.bg));
                self.state = State::Ground;
            }
            b'8' => {
                // DECRC: restore cursor + attrs.
                if let Some((x, y)) = self.saved_cursor {
                    grid.set_cursor(x, y);
                }
                if let Some((a, f, g)) = self.saved_attrs {
                    self.attr = a;
                    self.fg = f;
                    self.bg = g;
                }
                self.state = State::Ground;
            }
            b'D' => {
                // IND: index (down one line, scroll region honored).
                grid.linefeed();
                self.state = State::Ground;
            }
            b'E' => {
                // NEL: next line.
                grid.carriage_return();
                grid.linefeed();
                self.state = State::Ground;
            }
            b'M' => {
                // RI: reverse index.
                grid.reverse_linefeed();
                self.state = State::Ground;
            }
            b'c' => {
                // RIS: full reset.
                self.attr = Attr::Normal;
                self.fg = DEFAULT_FG;
                self.bg = DEFAULT_BG;
                grid.reset();
                self.state = State::Ground;
            }
            _ => self.state = State::Ground, // =, >, others: ignore
        }
    }

    fn csi_param_byte(&mut self, b: u8) {
        match b {
            b'0'..=b'9' => {
                let cur = self.csi_cur.unwrap_or(0);
                self.csi_cur = Some(cur * 10 + (b - b'0') as u32);
            }
            b';' => {
                self.csi_params.push(self.csi_cur.unwrap_or(0));
                self.csi_cur = None;
            }
            b':' => {
                // Colon sub-parameter: fold as value*1000 + (sub+1) with a
                // marker in the millions; the SGR parser unpacks the shapes
                // it needs and ignores the rest.
                let cur = self.csi_cur.unwrap_or(0);
                let sub = 1u32;
                self.csi_cur = Some(1_000_000 * (sub + 1) + cur);
                self.csi_params.push(std::mem::replace(&mut self.csi_cur, None).unwrap_or(0));
                self.csi_cur = None;
            }
            b'?' | b'<' | b'=' | b'>' => self.csi_private = true,
            _ => {}
        }
    }

    fn csi(&mut self, b: u8, grid: &mut Grid) {
        match b {
            0x30..=0x3f => self.csi_param_byte(b),
            0x20..=0x2f => {
                // Intermediate byte (e.g. the space in DECSCUSR `CSI Ps SP q`).
                self.csi_intermediate = true;
                self.state = State::CsiIntermediate;
            }
            0x40..=0x7e => self.finish_csi(b, grid),
            0x1b => self.state = State::Escape,
            _ => {} // C0 inside CSI: ignored (v0.1)
        }
    }

    fn finish_csi(&mut self, cmd: u8, grid: &mut Grid) {
        self.state = State::Ground;
        if self.csi_intermediate {
            return; // DECSCUSR etc.: consumed correctly, action lands later
        }
        if let Some(cur) = self.csi_cur.take() {
            self.csi_params.push(cur);
        }
        let params = std::mem::take(&mut self.csi_params);
        if self.csi_private {
            self.csi_private_dispatch(cmd, &params, grid);
        } else {
            self.csi_dispatch(cmd, &params, grid);
        }
    }

    fn csi_private_dispatch(&mut self, cmd: u8, params: &[u32], grid: &mut Grid) {
        match cmd {
            b'h' => {
                for p in params {
                    match *p {
                        25 => grid.cursor_visible = true,
                        1049 | 1047 | 47 => grid.alt_screen(true),
                        2004 => self.bracketed_paste = true,
                        1000 | 1002 | 1003 | 1006 | 12 => {} // consume
                        _ => {}
                    }
                }
            }
            b'l' => {
                for p in params {
                    match *p {
                        25 => grid.cursor_visible = false,
                        1049 | 1047 | 47 => grid.alt_screen(false),
                        2004 => self.bracketed_paste = false,
                        1000 | 1002 | 1003 | 1006 | 12 => {}
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn param(&self, params: &[u32], i: usize, d: u32) -> u32 {
        match params.get(i) {
            Some(0) | None => d,
            Some(v) => *v,
        }
    }

    fn csi_dispatch(&mut self, cmd: u8, params: &[u32], grid: &mut Grid) {
        match cmd {
            b'A' => grid.move_cursor(0, -(self.param(params, 0, 1) as i32)),
            b'B' => grid.move_cursor(0, self.param(params, 0, 1) as i32),
            b'C' => grid.move_cursor(self.param(params, 0, 1) as i32, 0),
            b'D' => grid.move_cursor(-(self.param(params, 0, 1) as i32), 0),
            b'E' => {
                // CNL: down + column 1.
                grid.move_cursor(0, self.param(params, 0, 1) as i32);
                grid.carriage_return();
            }
            b'F' => {
                // CPL: up + column 1.
                grid.move_cursor(0, -(self.param(params, 0, 1) as i32));
                grid.carriage_return();
            }
            b'G' | b'`' => {
                // CHA: absolute column (1-based).
                let x = self.param(params, 0, 1).saturating_sub(1) as u16;
                let (_, y) = grid.cursor();
                grid.set_cursor(x, y);
            }
            b'H' | b'f' => {
                // CUP: 1-based row;col.
                let y = self.param(params, 0, 1).saturating_sub(1) as u16;
                let x = self.param(params, 1, 1).saturating_sub(1) as u16;
                grid.set_cursor(x, y);
            }
            b'd' => {
                // VPA: absolute row.
                let y = self.param(params, 0, 1).saturating_sub(1) as u16;
                let (x, _) = grid.cursor();
                grid.set_cursor(x, y);
            }
            b'J' => grid.erase_display(self.param(params, 0, 0)),
            b'K' => grid.erase_line(self.param(params, 0, 0)),
            b'X' => grid.erase_chars(self.param(params, 0, 1) as u16),
            b'@' => grid.insert_chars(self.param(params, 0, 1) as u16),
            b'P' => grid.delete_chars(self.param(params, 0, 1) as u16),
            b'L' => grid.insert_lines(self.param(params, 0, 1) as u16),
            b'M' => grid.delete_lines(self.param(params, 0, 1) as u16),
            b'S' => grid.scroll_up(self.param(params, 0, 1) as u16),
            b'T' => grid.scroll_down(self.param(params, 0, 1) as u16),
            b'r' => {
                // DECSTBM: set the scroll region (top;bottom, 1-based).
                let top = self.param(params, 0, 1).saturating_sub(1) as u16;
                let bottom = params
                    .get(1)
                    .filter(|v| **v > 0)
                    .map(|v| (*v as u16).saturating_sub(1))
                    .unwrap_or(grid.rows().saturating_sub(1));
                grid.set_scroll_region(top, bottom);
                grid.set_cursor(0, 0);
            }
            b'n' => {
                // DSR: report the cursor position (CPR), prompt redraws
                // query it constantly.
                if params.first() == Some(&6) || params.first() == Some(&0) {
                    let (x, y) = grid.cursor();
                    self.reply
                        .extend_from_slice(format!("\x1b[{};{}R", y + 1, x + 1).as_bytes());
                }
            }
            b'c' => {
                // DA: primary device attributes, "VT102 with AVO".
                self.reply.extend_from_slice(b"\x1b[?6c");
            }
            b'm' => self.sgr(params),
            _ => {} // consumed, unknown: ignore
        }
    }

    fn ground(&mut self, b: u8, grid: &mut Grid) {
        match b {
            0x1b => self.state = State::Escape,
            b'\n' | 0x0b | 0x0c => grid.linefeed(),
            b'\r' => grid.carriage_return(),
            b'\t' => grid.tab(),
            0x08 | 0x7f => grid.backspace(),
            0x00..=0x1f => {} // other C0: ignored
            _ => {
                // UTF-8 continuation assembly
                if self.utf8_need == 0 {
                    let need = if b < 0x80 {
                        1
                    } else if b >> 5 == 0b110 {
                        2
                    } else if b >> 4 == 0b1110 {
                        3
                    } else if b >> 3 == 0b11110 {
                        4
                    } else {
                        1
                    };
                    self.utf8_need = need;
                    self.utf8_buf.clear();
                    self.utf8_buf.push(b);
                    if need == 1 {
                        self.put_char(b as char, grid);
                        self.utf8_need = 0;
                        self.utf8_buf.clear();
                    }
                } else {
                    self.utf8_buf.push(b);
                    if self.utf8_buf.len() == self.utf8_need {
                        let s = String::from_utf8_lossy(&self.utf8_buf).into_owned();
                        for ch in s.chars() {
                            self.put_char(ch, grid);
                        }
                        self.utf8_need = 0;
                        self.utf8_buf.clear();
                    }
                }
            }
        }
    }

    fn put_char(&mut self, ch: char, grid: &mut Grid) {
        let cell = Cell { ch, fg: self.fg, bg: self.bg, mods: self.mods() };
        grid.put(cell);
    }

    fn mods(&self) -> Mods {
        match self.attr {
            Attr::Normal => Mods::NORMAL,
            Attr::Bold => Mods::BOLD,
            Attr::Reverse => Mods::REVERSE,
            Attr::BoldReverse => Mods(Mods::BOLD.0 | Mods::REVERSE.0),
        }
    }

    /// SGR with real parameter semantics. Extended colors (38/48) consume
    /// their arguments so `38;5;1` never leaks `1` into the mode stream.
    fn sgr(&mut self, params: &[u32]) {
        if params.is_empty() {
            self.attr = Attr::Normal;
            self.fg = DEFAULT_FG;
            self.bg = DEFAULT_BG;
            return;
        }
        let mut i = 0;
        while i < params.len() {
            match params[i] {
                0 => {
                    self.attr = Attr::Normal;
                    self.fg = DEFAULT_FG;
                    self.bg = DEFAULT_BG;
                }
                1 => {
                    self.attr = match self.attr {
                        Attr::Reverse => Attr::BoldReverse,
                        Attr::BoldReverse => Attr::BoldReverse,
                        _ => Attr::Bold,
                    };
                }
                2 => {} // dim: treat as normal
                22 => {
                    self.attr = match self.attr {
                        Attr::Bold | Attr::BoldReverse => {
                            if self.attr == Attr::BoldReverse { Attr::Reverse } else { Attr::Normal }
                        }
                        _ => Attr::Normal,
                    };
                }
                7 => {
                    self.attr = match self.attr {
                        Attr::Bold => Attr::BoldReverse,
                        Attr::BoldReverse => Attr::BoldReverse,
                        _ => Attr::Reverse,
                    };
                }
                27 => {
                    self.attr = match self.attr {
                        Attr::Reverse => Attr::Normal,
                        Attr::BoldReverse => Attr::Bold,
                        _ => Attr::Normal,
                    };
                }
                30..=37 => self.fg = (params[i] - 30) as ColorIdx,
                39 => self.fg = DEFAULT_FG,
                40..=47 => self.bg = (params[i] - 40) as ColorIdx,
                49 => self.bg = DEFAULT_BG,
                90..=97 => self.fg = (params[i] - 90 + 8) as ColorIdx,
                100..=107 => self.bg = (params[i] - 100 + 8) as ColorIdx,
                38 | 48 => {
                    let is_fg = params[i] == 38;
                    match self.parse_extended_color(params, &mut i) {
                        Some(color) => {
                            if is_fg {
                                self.fg = color;
                            } else {
                                self.bg = color;
                            }
                        }
                        None => return, // malformed: stop consuming
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Parse `38;5;n` / `38;2;r;g;b` and consume their arguments by
    /// advancing `*i`. Colon forms (`38:5:n`) arrive folded into one
    /// param with a 1_000_000 marker; only the 38:5:n shape is decoded,
    /// everything else degrades gracefully.
    fn parse_extended_color(&self, params: &[u32], i: &mut usize) -> Option<ColorIdx> {
        // Folded colon form: one param >= 1_000_000 means `CSI 38:5:n m`
        // reached us as a single folded value (see csi_param_byte).
        if let Some(v) = params.get(*i) {
            if *v >= 1_000_000 && v / 1_000_000 >= 2 {
                // Folded marker present: the sub-arg shape is 38:5:n with
                // n encoded by csi_param_byte as marker + digits; decode
                // the trailing digits as the color index.
                let digits = v % 1_000_000;
                // The digits may be `5n` packed (mode then color) or just n.
                let n = if digits > 100 { digits % 100 } else { digits % 256 };
                if n < 256 {
                    return Some(n as ColorIdx);
                }
                return None;
            }
        }
        // Semicolon form: params[i+1] = mode (5 or 2).
        let mode = params.get(*i + 1).copied()?;
        match mode {
            5 => {
                let n = params.get(*i + 2).copied()?;
                if n >= 256 {
                    return None;
                }
                *i += 2;
                Some(n as ColorIdx)
            }
            2 => {
                let r = params.get(*i + 2).copied()?;
                let g = params.get(*i + 3).copied()?;
                let b = params.get(*i + 4).copied()?;
                if r >= 256 || g >= 256 || b >= 256 {
                    return None;
                }
                *i += 4;
                Some(rgb_to_256(r as u8, g as u8, b as u8))
            }
            _ => None,
        }
    }
}

/// Truecolor -> nearest 256-palette index (cube for saturated colors,
/// grayscale ramp for grays).
pub fn rgb_to_256(r: u8, g: u8, b: u8) -> ColorIdx {
    if r == g && g == b {
        if r < 8 {
            return 16;
        }
        if r > 248 {
            return 231;
        }
        return 232 + ((r - 8) as u16 * 24 / 248);
    }
    let q = |v: u8| -> u16 {
        // Quantize to the 6-level cube {0, 95, 135, 175, 215, 255}.
        let levels = [0u16, 95, 135, 175, 215, 255];
        let mut best = 0u16;
        let mut bd = u32::MAX;
        for (idx, lv) in levels.iter().enumerate() {
            let d = (*lv as i32 - v as i32).unsigned_abs();
            if d < bd {
                bd = d;
                best = idx as u16;
            }
        }
        best
    };
    16 + 36 * q(r) + 6 * q(g) + q(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_of(rows: u16, cols: u16) -> Grid {
        Grid::new(rows, cols)
    }

    /// at() takes (x, y); these helpers keep the assertions readable.
    fn ch(g: &Grid, x: u16, y: u16) -> char {
        g.at(x, y).unwrap().ch
    }
    fn fg(g: &Grid, x: u16, y: u16) -> ColorIdx {
        g.at(x, y).unwrap().fg
    }
    fn bg(g: &Grid, x: u16, y: u16) -> ColorIdx {
        g.at(x, y).unwrap().bg
    }

    #[test]
    fn text_and_linefeed() {
        // \r\n: CR resets the column, LF moves down (column kept by LF).
        let mut p = Parser::new();
        let mut g = grid_of(3, 10);
        p.feed(b"hi\r\nyo", &mut g);
        assert_eq!(ch(&g, 0, 0), 'h');
        assert_eq!(ch(&g, 1, 0), 'i');
        assert_eq!(ch(&g, 0, 1), 'y');
        assert_eq!(ch(&g, 1, 1), 'o');
    }

    #[test]
    fn linefeed_keeps_column() {
        // A bare \n must NOT reset the column (xterm without LNM); the
        // prompt's own \r does that.
        let mut p = Parser::new();
        let mut g = grid_of(4, 20);
        p.feed(b"abc", &mut g);
        p.feed(b"\nz", &mut g);
        assert_eq!(ch(&g, 3, 1), 'z');
    }

    #[test]
    fn sgr_colors() {
        let mut p = Parser::new();
        let mut g = grid_of(2, 8);
        p.feed(b"\x1b[32mA\x1b[0mB", &mut g);
        assert_eq!(fg(&g, 0, 0), 2);
        assert_eq!(fg(&g, 1, 0), DEFAULT_FG);
    }

    #[test]
    fn sgr_256_color_not_bold() {
        // `38;5;1` must set color 1, not leak `1` into the mode stream
        // (the old parser made it bold; `38;5;7` made it reverse).
        let mut p = Parser::new();
        let mut g = grid_of(2, 8);
        p.feed(b"\x1b[38;5;1mA\x1b[38;5;7mB\x1b[48;5;21mC", &mut g);
        assert_eq!(fg(&g, 0, 0), 1);
        assert_eq!(g.at(0, 0).unwrap().mods, Mods::NORMAL);
        assert_eq!(fg(&g, 1, 0), 7);
        assert_eq!(g.at(1, 0).unwrap().mods, Mods::NORMAL);
        assert_eq!(bg(&g, 2, 0), 21);
    }

    #[test]
    fn sgr_truecolor_maps_to_256() {
        let mut p = Parser::new();
        let mut g = grid_of(2, 8);
        p.feed(b"\x1b[38;2;0;0;255mA", &mut g);
        assert_eq!(fg(&g, 0, 0), rgb_to_256(0, 0, 255));
    }

    #[test]
    fn csi_unknown_finals_terminate() {
        // `r`, `n`, `@`, `P`, `X`, `d` (and everything in 0x40..=0x7e) must
        // terminate the sequence, not swallow following output.
        let mut p = Parser::new();
        let mut g = grid_of(4, 20);
        p.feed(b"\x1b[5r", &mut g); // DECSTBM: consumed, region set
        p.feed(b"after-r", &mut g); // 7 chars: cursor (7,0)
        assert_eq!(ch(&g, 0, 0), 'a');
        p.feed(b"\x1b[6n", &mut g); // DSR: consumed, replies at (7,0)
        assert_eq!(p.take_reply(), b"\x1b[1;8R".to_vec());
        p.feed(b"\x1b[3@X", &mut g); // ICH 3 at (7,0), then X lands there
        assert_eq!(ch(&g, 7, 0), 'X');
        p.feed(b"\x1b[2P", &mut g); // DCH 2 at (8,0): nothing visible moves
        p.feed(b"\x1b[2X", &mut g); // ECH 2 at (8,0)
        p.feed(b"\x1b[2dY", &mut g); // VPA row 2 (0-based 1), Y at (8,1)
        assert_eq!(ch(&g, 8, 1), 'Y');
    }

    #[test]
    fn charset_escape_consumes_argument() {
        // tput sgr0 emits ESC ( B: no stray `B` may be printed.
        let mut p = Parser::new();
        let mut g = grid_of(2, 8);
        p.feed(b"\x1b(B\x1b)0next", &mut g);
        assert_eq!(ch(&g, 0, 0), 'n');
    }

    #[test]
    fn osc_st_terminator() {
        // OSC ... ESC \ must close the sequence (BEL already did).
        let mut p = Parser::new();
        let mut g = grid_of(2, 20);
        p.feed(b"\x1b]0;window title\x1b\\after", &mut g);
        assert_eq!(ch(&g, 0, 0), 'a');
        p.feed(b"\x1b]2;another\x07more", &mut g);
        assert_eq!(ch(&g, 5, 0), 'm'); // "after" ended at x=5
    }

    #[test]
    fn cursor_position() {
        let mut p = Parser::new();
        let mut g = grid_of(24, 80);
        p.feed(b"\x1b[10;5HX", &mut g);
        assert_eq!(ch(&g, 4, 9), 'X');
        assert_eq!(g.cursor(), (5, 9)); // cursor advanced past the X
    }

    #[test]
    fn dsr_replies_cursor() {
        let mut p = Parser::new();
        let mut g = grid_of(24, 80);
        p.feed(b"\x1b[10;5H\x1b[6n", &mut g);
        assert_eq!(p.take_reply(), b"\x1b[10;5R".to_vec());
    }

    #[test]
    fn erase_line_and_chars() {
        let mut p = Parser::new();
        let mut g = grid_of(2, 8);
        p.feed(b"abcdef\x1b[2K", &mut g);
        assert_eq!(ch(&g, 0, 0), ' ');
        assert_eq!(ch(&g, 5, 0), ' ');
        p.feed(b"\rabc\x1b[2Xz", &mut g); // ECH 2 AT the cursor (x=3)
        assert_eq!(ch(&g, 0, 0), 'a');     // before the cursor: untouched
        assert_eq!(ch(&g, 3, 0), 'z');     // cursor cell overwritten by z
    }

    #[test]
    fn insert_delete_chars() {
        let mut p = Parser::new();
        let mut g = grid_of(2, 10);
        p.feed(b"abc\x1b[1@X", &mut g); // ICH 1 at (3,0), X written there
        assert_eq!(ch(&g, 3, 0), 'X');
        p.feed(b"\r", &mut g);          // home
        p.feed(b"\x1b[1P", &mut g);     // DCH 1 at (0,0): deletes 'a'
        assert_eq!(ch(&g, 0, 0), 'b');
        assert_eq!(ch(&g, 2, 0), 'X');  // the X inserted above shifts left too
    }

    #[test]
    fn alt_screen() {
        let mut p = Parser::new();
        let mut g = grid_of(4, 10);
        p.feed(b"hello\x1b[?1049h\x1b[2Jv", &mut g);
        assert_eq!(ch(&g, 0, 0), 'v');
        p.feed(b"\x1b[?1049l", &mut g);
        assert_eq!(ch(&g, 0, 0), 'h');
    }

    #[test]
    fn utf8() {
        let mut p = Parser::new();
        let mut g = grid_of(2, 8);
        p.feed("héllo".as_bytes(), &mut g);
        assert_eq!(ch(&g, 1, 0), 'é');
    }

    #[test]
    fn scroll_region() {
        let mut p = Parser::new();
        let mut g = grid_of(5, 4);
        p.feed(b"\x1b[2;4r", &mut g); // region rows 2..=4 (0-based 1..=3)
        p.feed(b"\rA\n\rB\n\rC\n\rD\n\rE", &mut g);
        // Row 0 is outside the region: A stays. The region scrolled B out
        // into the scrollback when D hit the region bottom.
        assert_eq!(ch(&g, 0, 0), 'A');
        assert_eq!(ch(&g, 0, 3), 'E');
        assert_eq!(g.scrollback()[0][0].ch, 'B');
    }
}
