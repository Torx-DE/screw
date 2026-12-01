//! PTY host: fork a shell on a pseudo-terminal, resize it, read output,
//! write input.

use std::os::fd::RawFd;

/// A shell running on a PTY.
pub struct Pty {
    pub master: RawFd,
    pub child: libc::pid_t,
}

impl Pty {
    /// Spawn `shell -i` on a new PTY sized `cols x rows`.
    pub fn spawn(shell: &str, cols: u16, rows: u16) -> Result<Pty, String> {
        unsafe {
            let mut master: libc::c_int = -1;
            let mut slave: libc::c_int = -1;
            if libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
                return Err("openpty failed".into());
            }
            // Size it now.
            let mut winsize = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            libc::ioctl(master, libc::TIOCSWINSZ, &mut winsize);

            match libc::fork() {
                -1 => return Err("fork failed".into()),
                0 => {
                    // Child: become a session leader, attach the slave as
                    // stdin/out/err, exec the shell.
                    libc::setsid();
                    libc::ioctl(slave, libc::TIOCSCTTY, 0);
                    libc::dup2(slave, 0);
                    libc::dup2(slave, 1);
                    libc::dup2(slave, 2);
                    if slave > 2 {
                        libc::close(slave);
                    }
                    libc::close(master);
                    let term = cstr("TERM=xterm-256color");
                    let color = cstr("COLORTERM=truecolor");
                    let wd = cstr("WAYLAND_DISPLAY=wayland-1");
                    libc::putenv(term.as_ptr() as *mut libc::c_char);
                    libc::putenv(color.as_ptr() as *mut libc::c_char);
                    libc::putenv(wd.as_ptr() as *mut libc::c_char);
                    let prog = format!("{shell}\0");
                    let argv = [prog.as_ptr() as *const libc::c_char, std::ptr::null()];
                    libc::execvp(prog.as_ptr() as *const libc::c_char, argv.as_ptr());
                    libc::_exit(127);
                }
                pid => {
                    libc::close(slave);
                    // Non-blocking master: reads return EAGAIN instead of
                    // stalling the event loop when the shell is quiet.
                    let flags = libc::fcntl(master, libc::F_GETFL, 0);
                    libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
                    Ok(Pty { master, child: pid })
                }
            }
        }
    }

    /// Read available output bytes (non-blocking behavior via poll).
    pub fn read(&self, buf: &mut [u8]) -> usize {
        unsafe {
            let n = libc::read(self.master, buf.as_mut_ptr() as *mut libc::c_void, buf.len());
            if n <= 0 {
                0
            } else {
                n as usize
            }
        }
    }

    /// Write input to the shell.
    pub fn write(&self, bytes: &[u8]) {
        unsafe {
            let mut off = 0;
            while off < bytes.len() {
                let n = libc::write(self.master, bytes[off..].as_ptr() as *const libc::c_void, bytes.len() - off);
                if n <= 0 {
                    break;
                }
                off += n as usize;
            }
        }
    }

    /// Resize the terminal (SIGWINCH reaches the shell automatically).
    pub fn resize(&self, cols: u16, rows: u16) {
        unsafe {
            let mut winsize = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
            libc::ioctl(self.master, libc::TIOCSWINSZ, &mut winsize);
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.master);
            libc::kill(self.child, libc::SIGHUP);
        }
    }
}

fn cstr(s: &str) -> std::ffi::CString {
    std::ffi::CString::new(s).expect("env string")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_and_echo() {
        let pty = Pty::spawn("/bin/sh", 80, 24).expect("spawn");
        // The shell prompt arrives on its own; echo a command and wait.
        std::thread::sleep(std::time::Duration::from_millis(300));
        pty.write(b"echo TORX_TEST_42\n");
        let mut seen = Vec::new();
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let mut buf = [0u8; 1024];
            let n = pty.read(&mut buf);
            if n > 0 {
                seen.extend_from_slice(&buf[..n]);
            }
            if seen.windows(12).any(|w| w == b"TORX_TEST_42") {
                return; // echo came back through the pty
            }
        }
        panic!("shell did not echo the command (got {} bytes: {:?})", seen.len(), String::from_utf8_lossy(&seen));
    }
}
