# screw

The Torx terminal emulator, named after a torx screw. It runs
your shell on a PTY inside a Wayland window.

Supported: UTF-8, 16/256 color and truecolor SGR, scroll regions, insert
and delete operations, cursor save/restore, the alternate screen (vim,
less), scrollback with the mouse wheel and Shift+PageUp/PageDown, key
repeat, resizing with the window, and DSR/DA replies.

Clipboard: drag with the mouse to select, Ctrl+Shift+C copies and
Ctrl+Shift+V pastes over the Wayland clipboard (bracketed paste is
honored when the shell asks for it).

Not yet: mouse reporting, primary-selection (middle-click) paste.

The parser, grid and pty live in separate modules so they can move into
their own crate later.

Check out `torx-libs` next to this repo first.

## Build

    cargo build --release
    ./target/release/screw

GPL-3.0 licensed, see LICENSE.
