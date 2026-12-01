# screw

The Torx terminal emulator, named after the torx screwdriver. It runs
your shell on a PTY inside a Wayland window.

Supported: UTF-8, 16/256 color and truecolor SGR, scroll regions, insert
and delete operations, cursor save/restore, the alternate screen (vim,
less), scrollback with the mouse wheel and Shift+PageUp/PageDown, key
repeat, resizing with the window, and DSR/DA replies.

Not yet: clipboard copy and paste, selection, mouse reporting.

The parser, grid and pty live in separate modules so they can move into
their own crate later.

Check out `torx-libs` next to this repo first.

## Build

    cargo build --release
    ./target/release/screw

GPL-3.0 licensed, see LICENSE.
