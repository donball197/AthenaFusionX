use anyhow::{anyhow, Context, Result};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::io;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug)]
pub enum PtyEvent {
    Output { tab_id: usize, bytes: Vec<u8> },
    Exited { tab_id: usize, code: Option<i32> },
}

pub struct PtySession {
    tab_id: usize,
    master_fd: RawFd,
    child_pid: libc::pid_t,
    shutdown: Arc<AtomicBool>,
    reader_thread: Option<JoinHandle<()>>,
    exited_code: Option<i32>,
    has_exited: bool,
}

impl PtySession {
    pub fn spawn(
        tab_id: usize,
        rows: u16,
        cols: u16,
        shell: Option<&str>,
        args: &[&str],
        cwd: Option<&Path>,
        tx: UnboundedSender<PtyEvent>,
    ) -> Result<Self> {
        let shell_path = resolve_shell(shell);
        let shell_cstr = CString::new(shell_path.to_string_lossy().as_bytes())
            .context("invalid shell path")?;

        let mut arg_cstrings = Vec::with_capacity(args.len() + 1);
        arg_cstrings.push(shell_cstr.clone());
        for a in args {
            arg_cstrings.push(CString::new(*a).context("invalid shell arg")?);
        }
        let mut argv_ptrs: Vec<*const libc::c_char> =
            arg_cstrings.iter().map(|s| s.as_ptr()).collect();
        argv_ptrs.push(std::ptr::null());

        let mut env_map: BTreeMap<String, String> = std::env::vars().collect();
        env_map.insert("TERM".into(), "xterm-256color".into());
        env_map.insert("COLORTERM".into(), "truecolor".into());
        let env_cstrings: Vec<CString> = env_map
            .into_iter()
            .filter_map(|(k, v)| CString::new(format!("{}={}", k, v)).ok())
            .collect();
        let mut env_ptrs: Vec<*const libc::c_char> =
            env_cstrings.iter().map(|s| s.as_ptr()).collect();
        env_ptrs.push(std::ptr::null());

        let cwd_cstr = match cwd {
            Some(p) => Some(CString::new(p.to_string_lossy().as_bytes()).context("invalid cwd")?),
            None => None,
        };

        // SAFETY: POSIX PTY setup with pre-allocated CStrings prior to fork().
        let (master_fd, slave_cstr) = unsafe {
            let mfd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            if mfd < 0 {
                return Err(anyhow!(
                    "posix_openpt failed: {}",
                    io::Error::last_os_error()
                ));
            }
            let flags = libc::fcntl(mfd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(mfd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
            if libc::grantpt(mfd) != 0 {
                let err = io::Error::last_os_error();
                libc::close(mfd);
                return Err(anyhow!("grantpt failed: {}", err));
            }
            if libc::unlockpt(mfd) != 0 {
                let err = io::Error::last_os_error();
                libc::close(mfd);
                return Err(anyhow!("unlockpt failed: {}", err));
            }

            let mut buf = [0 as libc::c_char; 256];
            if libc::ptsname_r(mfd, buf.as_mut_ptr(), buf.len()) != 0 {
                let err = io::Error::last_os_error();
                libc::close(mfd);
                return Err(anyhow!("ptsname_r failed: {}", err));
            }
            let cstr = std::ffi::CStr::from_ptr(buf.as_ptr()).to_owned();
            set_winsize(mfd, rows, cols);
            (mfd, cstr)
        };

        // SAFETY: Child only executes async-signal-safe POSIX calls before execve.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let err = io::Error::last_os_error();
            unsafe { libc::close(master_fd) };
            return Err(anyhow!("fork failed: {}", err));
        }

        if pid == 0 {
            unsafe {
                libc::close(master_fd);
                libc::setsid();
                let sfd = libc::open(slave_cstr.as_ptr(), libc::O_RDWR);
                if sfd < 0 {
                    libc::_exit(126);
                }
                let _ = libc::ioctl(sfd, libc::TIOCSCTTY as _, 0);
                set_winsize(sfd, rows, cols);

                if libc::dup2(sfd, 0) < 0 || libc::dup2(sfd, 1) < 0 || libc::dup2(sfd, 2) < 0 {
                    libc::_exit(126);
                }
                if sfd > 2 {
                    libc::close(sfd);
                }
                if let Some(ref dir) = cwd_cstr {
                    let _ = libc::chdir(dir.as_ptr());
                }
                libc::execve(shell_cstr.as_ptr(), argv_ptrs.as_ptr(), env_ptrs.as_ptr());
                libc::_exit(127);
            }
        }

        // SAFETY: Setting non-blocking mode on valid master_fd owned by this struct.
        unsafe {
            let fl = libc::fcntl(master_fd, libc::F_GETFL);
            if fl >= 0 {
                libc::fcntl(master_fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
            }
        }

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_reader = shutdown.clone();

        let reader_thread = std::thread::Builder::new()
            .name(format!("pty-reader-{}", tab_id))
            .spawn(move || {
                let mut buf = [0u8; 8192];
                while !shutdown_reader.load(Ordering::Relaxed) {
                    let mut pfd = libc::pollfd {
                        fd: master_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: valid pollfd targeting open master_fd.
                    let ready = unsafe { libc::poll(&mut pfd, 1, 50) };
                    if ready < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if ready == 0 {
                        continue;
                    }
                    if (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                        loop {
                            // SAFETY: reading into stack slice from valid master_fd.
                            let n = unsafe {
                                libc::read(master_fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len())
                            };
                            if n > 0 {
                                if tx
                                    .send(PtyEvent::Output {
                                        tab_id,
                                        bytes: buf[..n as usize].to_vec(),
                                    })
                                    .is_err()
                                {
                                    return;
                                }
                            } else if n == 0 {
                                let code = wait_child_nonblocking(pid);
                                let _ = tx.send(PtyEvent::Exited { tab_id, code });
                                return;
                            } else {
                                let err = io::Error::last_os_error();
                                match err.raw_os_error() {
                                    Some(libc::EAGAIN) => break,
                                    Some(libc::EINTR) => continue,
                                    _ => {
                                        let code = wait_child_nonblocking(pid);
                                        let _ = tx.send(PtyEvent::Exited { tab_id, code });
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .context("failed to spawn PTY reader thread")?;

        Ok(Self {
            tab_id,
            master_fd,
            child_pid: pid,
            shutdown,
            reader_thread: Some(reader_thread),
            exited_code: None,
            has_exited: false,
        })
    }

    pub fn tab_id(&self) -> usize {
        self.tab_id
    }

    pub fn child_pid(&self) -> i32 {
        self.child_pid
    }

    pub fn mark_exited(&mut self, code: Option<i32>) {
        self.has_exited = true;
        self.exited_code = code;
    }

    pub fn is_alive(&mut self) -> bool {
        if self.has_exited {
            return false;
        }
        if let Some(code) = wait_child_nonblocking(self.child_pid) {
            self.has_exited = true;
            self.exited_code = Some(code);
            return false;
        }
        true
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.exited_code
    }

    pub fn current_cwd(&self) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{}/cwd", self.child_pid)).ok()
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        if self.master_fd >= 0 {
            // SAFETY: valid master_fd.
            unsafe { set_winsize(self.master_fd, rows.max(2), cols.max(2)) };
        }
    }

    pub fn write_all(&self, data: &[u8]) -> io::Result<()> {
        if self.master_fd < 0 || data.is_empty() {
            return Ok(());
        }
        let mut offset = 0;
        while offset < data.len() {
            // SAFETY: valid master_fd and slice slice bounds checked.
            let n = unsafe {
                libc::write(
                    self.master_fd,
                    data[offset..].as_ptr() as *const libc::c_void,
                    data.len() - offset,
                )
            };
            if n > 0 {
                offset += n as usize;
            } else {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EAGAIN) => {
                        let mut pfd = libc::pollfd {
                            fd: self.master_fd,
                            events: libc::POLLOUT,
                            revents: 0,
                        };
                        unsafe { libc::poll(&mut pfd, 1, 50) };
                    }
                    Some(libc::EINTR) => continue,
                    _ => return Err(err),
                }
            }
        }
        Ok(())
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if self.child_pid > 0 && !self.has_exited {
            // SAFETY: send SIGHUP to child/process group cleanly on teardown.
            unsafe {
                libc::kill(-self.child_pid, libc::SIGHUP);
                libc::kill(self.child_pid, libc::SIGHUP);
            }
        }
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
        if self.master_fd >= 0 {
            // SAFETY: close master fd once after reader thread terminates.
            unsafe { libc::close(self.master_fd) };
            self.master_fd = -1;
        }
        if self.child_pid > 0 && !self.has_exited {
            let _ = wait_child_nonblocking(self.child_pid);
        }
    }
}

unsafe fn set_winsize(fd: RawFd, rows: u16, cols: u16) {
    let ws = libc::winsize {
        ws_row: rows.max(2),
        ws_col: cols.max(2),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let _ = libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws);
}

fn wait_child_nonblocking(pid: libc::pid_t) -> Option<i32> {
    let mut status: libc::c_int = 0;
    // SAFETY: valid status pointer and pid.
    let res = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
    if res == pid {
        if libc::WIFEXITED(status) {
            return Some(libc::WEXITSTATUS(status));
        }
        if libc::WIFSIGNALED(status) {
            return Some(128 + libc::WTERMSIG(status));
        }
        return Some(0);
    }
    None
}

fn resolve_shell(requested: Option<&str>) -> PathBuf {
    if let Some(req) = requested {
        let p = PathBuf::from(req);
        if p.is_absolute() && p.exists() {
            return p;
        }
        if let Some(found) = find_in_path(req) {
            return found;
        }
    }
    if let Ok(env_shell) = std::env::var("SHELL") {
        let p = PathBuf::from(&env_shell);
        if p.is_absolute() && p.exists() {
            return p;
        }
    }
    for candidate in ["/bin/bash", "/usr/bin/bash", "/bin/sh", "/usr/bin/sh"] {
        let p = PathBuf::from(candidate);
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("/bin/sh")
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let full = dir.join(bin);
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::TerminalParser;
    use crate::screen::ScreenBuffer;

    #[tokio::test]
    async fn spawns_pty_runs_command_and_captures_output() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let shell = if Path::new("/bin/sh").exists() {
            "/bin/sh"
        } else {
            "sh"
        };
        let session = PtySession::spawn(
            1,
            24,
            80,
            Some(shell),
            &["-c", "printf '__PTY_ALIVE_OK__\\n'"],
            None,
            tx,
        )
        .expect("pty spawn should succeed");

        let mut screen = ScreenBuffer::new(24, 80);
        let mut parser = TerminalParser::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut saw_exited = false;

        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(250), rx.recv()).await {
                Ok(Some(PtyEvent::Output { bytes, .. })) => {
                    parser.feed(&mut screen, &bytes);
                    if screen.all_text().contains("__PTY_ALIVE_OK__") && saw_exited {
                        break;
                    }
                }
                Ok(Some(PtyEvent::Exited { .. })) => {
                    saw_exited = true;
                    if screen.all_text().contains("__PTY_ALIVE_OK__") {
                        break;
                    }
                }
                _ => {
                    if screen.all_text().contains("__PTY_ALIVE_OK__") {
                        break;
                    }
                }
            }
        }

        drop(session);
        assert!(
            screen.all_text().contains("__PTY_ALIVE_OK__"),
            "screen text was: {:?}",
            screen.all_text()
        );
    }
}
