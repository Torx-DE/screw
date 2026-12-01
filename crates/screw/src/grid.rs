//! The terminal grid: cells, cursor, scroll region, alt screen,
//! scrollback, and the insert/delete ops prompt redraws need.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods(pub u8);

impl Mods {
    pub const NORMAL: Mods = Mods(0);
    pub const BOLD: Mods = Mods(1);
    pub const REVERSE: Mods = Mods(2);
}

#[derive(Debug, Clone, Copy)]
pub struct Cell {
    pub ch: char,
    /// Palette index: 0-255, 256 = default fg, 257 = default bg.
    pub fg: u16,
    pub bg: u16,
    pub mods: Mods,
}

impl Default for Cell {
    fn default() -> Self {
        Cell { ch: ' ', fg: 256, bg: 257, mods: Mods::NORMAL }
    }
}

fn blank_row(cols: u16) -> Vec<Cell> {
    vec![Cell::default(); cols as usize]
}

pub struct Grid {
    rows: u16,
    cols: u16,
    cells: Vec<Cell>,
    cursor: (u16, u16), // (x, y)
    pub cursor_visible: bool,
    /// Scroll region (inclusive top, bottom row indices).
    region: (u16, u16),
    alt: Option<Box<Grid>>,
    /// Scrolled-off primary-buffer lines (oldest first). Capped.
    scrollback: Vec<Vec<Cell>>,
}

const SCROLLBACK_MAX: usize = 1000;

impl Grid {
    pub fn new(rows: u16, cols: u16) -> Grid {
        Grid {
            rows,
            cols,
            cells: vec![Cell::default(); rows as usize * cols as usize],
            cursor: (0, 0),
            cursor_visible: true,
            region: (0, rows.saturating_sub(1)),
            alt: None,
            scrollback: Vec::new(),
        }
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }
    pub fn cols(&self) -> u16 {
        self.cols
    }
    pub fn cursor(&self) -> (u16, u16) {
        self.cursor
    }
    /// Scrolled-off lines, oldest first (empty on the alt screen).
    pub fn scrollback(&self) -> &[Vec<Cell>] {
        &self.scrollback
    }
    pub fn in_alt_screen(&self) -> bool {
        self.alt.is_some()
    }

    pub fn at(&self, x: u16, y: u16) -> Option<&Cell> {
        if x >= self.cols || y >= self.rows {
            return None;
        }
        Some(&self.cells[y as usize * self.cols as usize + x as usize])
    }

    fn set(&mut self, x: u16, y: u16, cell: Cell) {
        if x < self.cols && y < self.rows {
            let idx = y as usize * self.cols as usize + x as usize;
            self.cells[idx] = cell;
        }
    }

    fn row_mut(&mut self, y: u16) -> &mut [Cell] {
        let cols = self.cols as usize;
        let start = y as usize * cols;
        &mut self.cells[start..start + cols]
    }

    pub fn put(&mut self, cell: Cell) {
        let (x, y) = self.cursor;
        self.set(x, y, cell);
        // Wide chars (CJK) occupy one cell in v0.1; advance one.
        if x + 1 < self.cols {
            self.cursor = (x + 1, y);
        } else {
            // Wrap to the next line; at the bottom edge the wrap triggers
            // the deferred scroll on the NEXT put (xterm's deferred wrap is
            // approximated: scroll immediately, stay at the last column).
            self.cursor = (0, y);
            self.linefeed();
        }
    }

    /// Move down one line within the scroll region, scrolling at the edge
    /// into the scrollback (primary buffer only). KEEPS the column: the
    /// caller's \r does the reset (xterm LF semantics).
    pub fn linefeed(&mut self) {
        let (_, y) = self.cursor;
        let (top, bottom) = self.region;
        if y == bottom {
            self.scroll_up(1);
            self.cursor.1 = bottom;
        } else if y < self.rows - 1 {
            self.cursor.1 = (y + 1).max(top);
        }
    }

    /// Reverse index: up one line within the region, scrolling at the top.
    pub fn reverse_linefeed(&mut self) {
        let (_, y) = self.cursor;
        let (top, bottom) = self.region;
        if y == top {
            self.scroll_down(1);
            self.cursor.1 = top;
        } else if y > 0 {
            self.cursor.1 = (y - 1).min(bottom);
        }
    }

    /// Scroll the region up n lines (content moves up; blanks enter at the
    /// bottom). Lines pushed out of the PRIMARY buffer top go to the
    /// scrollback.
    pub fn scroll_up(&mut self, n: u16) {
        let (top, bottom) = self.region;
        let cols = self.cols as usize;
        let n = n.min(bottom - top + 1) as usize;
        for _ in 0..n {
            let top_idx = top as usize * cols;
            let bot_idx = (bottom as usize + 1) * cols;
            let pushed: Vec<Cell> = self.cells[top_idx..top_idx + cols].to_vec();
            if self.alt.is_none() {
                // Primary buffer: keep the line for scrollback.
                self.scrollback.push(pushed);
                if self.scrollback.len() > SCROLLBACK_MAX {
                    self.scrollback.remove(0);
                }
            }
            self.cells.drain(top_idx..top_idx + cols);
            self.cells.splice(bot_idx - cols..bot_idx - cols, blank_row(self.cols));
        }
    }

    /// Scroll the region down n lines (blanks enter at the top).
    pub fn scroll_down(&mut self, n: u16) {
        let (top, bottom) = self.region;
        let cols = self.cols as usize;
        let n = n.min(bottom - top + 1) as usize;
        for _ in 0..n {
            let top_idx = top as usize * cols;
            let bot_idx = (bottom as usize + 1) * cols;
            self.cells.splice(top_idx..top_idx, blank_row(self.cols));
            // The line pushed out of the region bottom is discarded.
            self.cells.drain(bot_idx..bot_idx + cols);
        }
    }

    pub fn carriage_return(&mut self) {
        self.cursor.0 = 0;
    }

    pub fn tab(&mut self) {
        self.cursor.0 = ((self.cursor.0 / 8 + 1) * 8).min(self.cols - 1);
    }

    pub fn backspace(&mut self) {
        self.cursor.0 = self.cursor.0.saturating_sub(1);
    }

    pub fn move_cursor(&mut self, dx: i32, dy: i32) {
        let (x, y) = self.cursor;
        let nx = (x as i32 + dx).clamp(0, self.cols as i32 - 1) as u16;
        let ny = (y as i32 + dy).clamp(0, self.rows as i32 - 1) as u16;
        self.cursor = (nx, ny);
    }

    pub fn set_cursor(&mut self, x: u16, y: u16) {
        self.cursor = (x.min(self.cols - 1), y.min(self.rows - 1));
    }

    pub fn set_scroll_region(&mut self, top: u16, bottom: u16) {
        if top <= bottom && bottom < self.rows {
            self.region = (top, bottom);
        }
    }

    pub fn erase_display(&mut self, mode: u32) {
        match mode {
            0 => {
                self.erase_line(0);
                for y in (self.cursor.1 + 1) as usize..self.rows as usize {
                    for x in 0..self.cols {
                        self.set(x, y as u16, Cell::default());
                    }
                }
            }
            1 => {
                for y in 0..self.cursor.1 as usize {
                    for x in 0..self.cols {
                        self.set(x, y as u16, Cell::default());
                    }
                }
                self.erase_line(1);
            }
            _ => {
                self.cells = vec![Cell::default(); self.rows as usize * self.cols as usize];
            }
        }
    }

    pub fn erase_line(&mut self, mode: u32) {
        let (x, y) = self.cursor;
        let (from, to) = match mode {
            0 => (x, self.cols),
            1 => (0, x + 1),
            _ => (0, self.cols),
        };
        for cx in from..to {
            self.set(cx, y, Cell::default());
        }
    }

    /// ECH: erase n chars at the cursor (they become blanks, cursor stays).
    pub fn erase_chars(&mut self, n: u16) {
        let (x, y) = self.cursor;
        for cx in x..(x + n).min(self.cols) {
            self.set(cx, y, Cell::default());
        }
    }

    /// ICH: insert n blanks at the cursor, shifting the rest right.
    pub fn insert_chars(&mut self, n: u16) {
        let (x, y) = self.cursor;
        let cols = self.cols as usize;
        let row = y as usize * cols;
        let n = n.min(self.cols - x) as usize;
        for _ in 0..n {
            self.cells.splice(row + x as usize..row + x as usize, [Cell::default()]);
            self.cells.drain(row + cols..row + cols + 1);
        }
    }

    /// DCH: delete n chars at the cursor, shifting the rest left.
    pub fn delete_chars(&mut self, n: u16) {
        let (x, y) = self.cursor;
        let cols = self.cols as usize;
        let row = y as usize * cols;
        let n = n.min(self.cols - x) as usize;
        for _ in 0..n {
            self.cells.drain(row + x as usize..row + x as usize + 1);
            self.cells.splice(row + cols - 1..row + cols - 1, [Cell::default()]);
        }
    }

    /// IL: insert n blank lines at the cursor within the region.
    pub fn insert_lines(&mut self, n: u16) {
        let (x, y) = self.cursor;
        let (_, bottom) = self.region;
        if y < self.region.0 || y > bottom {
            return;
        }
        let cols = self.cols as usize;
        let n = n.min(bottom - y + 1) as usize;
        for _ in 0..n {
            let at = y as usize * cols;
            let end = (bottom as usize + 1) * cols;
            self.cells.splice(at..at, blank_row(self.cols));
            self.cells.drain(end..end + cols);
        }
        self.cursor = (x, y);
    }

    /// DL: delete n lines at the cursor within the region.
    pub fn delete_lines(&mut self, n: u16) {
        let (x, y) = self.cursor;
        let (_, bottom) = self.region;
        if y < self.region.0 || y > bottom {
            return;
        }
        let cols = self.cols as usize;
        let n = n.min(bottom - y + 1) as usize;
        for _ in 0..n {
            let at = y as usize * cols;
            let end = (bottom as usize + 1) * cols;
            self.cells.drain(at..at + cols);
            self.cells.splice(end - cols..end - cols, blank_row(self.cols));
        }
        self.cursor = (x, y);
    }

    /// Alternate screen (1049): swap the whole buffer. The alt screen has
    /// no scrollback; leaving restores the primary content.
    pub fn alt_screen(&mut self, on: bool) {
        if on {
            if self.alt.is_none() {
                let mut alt = Grid::new(self.rows, self.cols);
                std::mem::swap(&mut alt.cells, &mut self.cells);
                self.alt = Some(Box::new(alt));
            }
            self.erase_display(2);
            self.set_cursor(0, 0);
        } else if let Some(mut alt) = self.alt.take() {
            std::mem::swap(&mut alt.cells, &mut self.cells);
            self.region = (0, self.rows.saturating_sub(1));
        }
    }

    /// Full reset (RIS).
    pub fn reset(&mut self) {
        self.cells = vec![Cell::default(); self.rows as usize * self.cols as usize];
        self.cursor = (0, 0);
        self.cursor_visible = true;
        self.region = (0, self.rows.saturating_sub(1));
        self.scrollback.clear();
    }

    /// Resize (window resize): re-alloc, keep the intersecting content,
    /// clamp the region and cursor.
    pub fn resize(&mut self, rows: u16, cols: u16) {
        let mut cells = vec![Cell::default(); rows as usize * cols as usize];
        let copy_rows = self.rows.min(rows) as usize;
        let copy_cols = self.cols.min(cols) as usize;
        for y in 0..copy_rows {
            for x in 0..copy_cols {
                cells[y * cols as usize + x] = self.cells[y as usize * self.cols as usize + x];
            }
        }
        self.rows = rows;
        self.cols = cols;
        self.cells = cells;
        self.cursor = (self.cursor.0.min(cols - 1), self.cursor.1.min(rows - 1));
        self.region = (self.region.0.min(rows - 1), self.region.1.min(rows - 1));
        if let Some(alt) = &mut self.alt {
            alt.resize(rows, cols);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn cell(ch: char) -> Cell {
        Cell { ch, fg: 256, bg: 257, mods: Mods::NORMAL }
    }

    #[test]
    fn scroll_at_bottom_keeps_column() {
        // 5 columns so the second put does NOT hit the wrap edge (which
        // would trigger its own scroll and push 'a' into the history).
        let mut g = Grid::new(2, 5);
        g.set_cursor(2, 1);
        g.put(cell('a')); // cursor -> (3,1)
        g.linefeed();     // bottom edge: scrolls, column KEPT
        assert_eq!(g.cursor(), (3, 1));
        g.put(cell('b'));
        // 'a' was written at x=2 and moved UP one row with the scroll.
        assert_eq!(g.at(2, 0).unwrap().ch, 'a');
        assert_eq!(g.at(3, 1).unwrap().ch, 'b');
    }

    #[test]
    fn scrollback_collects_pushed_lines() {
        let mut g = Grid::new(2, 4);
        g.put(cell('1')); // (0,0) -> (1,0)
        g.linefeed();     // (1,1)
        g.put(cell('2')); // (1,1) -> (2,1)
        g.linefeed();     // bottom: scroll pushes row 0 ("1...")
        g.put(cell('3')); // (2,1) -> (3,1)
        g.linefeed();     // scroll pushes row 0 (now "2..." after the shift)
        // Two rows in history: '1' at x=0, '2' (shifted up) now at x=1.
        let sb = g.scrollback();
        assert_eq!(sb.len(), 2);
        assert_eq!(sb[0][0].ch, '1');
        assert_eq!(sb[1][1].ch, '2');
    }

    #[test]
    fn scroll_region_bounds() {
        let mut g = Grid::new(5, 4);
        g.set_scroll_region(1, 3);
        g.set_cursor(0, 3);
        g.put(cell('X')); // cursor -> (1,3)
        g.linefeed();     // region bottom: region scrolled, cursor row kept
        assert_eq!(g.at(0, 0).unwrap().ch, ' ');
        assert_eq!(g.cursor(), (1, 3));
    }

    #[test]
    fn resize_clips_and_keeps() {
        let mut g = Grid::new(2, 10);
        g.put(cell('X'));
        g.resize(3, 5);
        assert_eq!(g.at(0, 0).unwrap().ch, 'X');
        assert_eq!(g.cols(), 5);
    }

    #[test]
    fn insert_and_delete_lines() {
        let mut g = Grid::new(4, 4);
        g.set_cursor(0, 1);
        g.put(cell('a')); // row 1 = "a..."
        g.set_cursor(0, 1);
        g.insert_lines(1);
        assert_eq!(g.at(0, 1).unwrap().ch, ' '); // new blank line
        assert_eq!(g.at(0, 2).unwrap().ch, 'a'); // pushed down
        g.set_cursor(0, 1);
        g.delete_lines(1);
        assert_eq!(g.at(0, 1).unwrap().ch, 'a'); // pulled back up
    }
}
