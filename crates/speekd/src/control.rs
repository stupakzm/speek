use crate::engine::{Request, SharedStatus};
use speek_core::ipc::{socket_path, Command};
use speek_core::log;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    /// Held for the life of the process; the OS releases it on any exit.
    _lock: std::fs::File,
}

impl Server {
    /// Bind the control socket. An exclusive lock on `speek.lock` makes a
    /// second daemon fail atomically, before it loads a 2.7 GB model.
    pub fn bind() -> Result<Server, String> {
        let path = socket_path()?;
        let lock_path = path.with_file_name("speek.lock");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("{}: {e}", lock_path.display()))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(format!("speekd is already running ({})", path.display()));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("{}: {e}", lock_path.display()));
            }
        }
        // We hold the lock, so any socket file left behind is stale.
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(Server { listener, path, _lock: lock })
    }

    /// Accept loop. Every connection gets its own short-lived thread so a
    /// slow request (a model load) never blocks `status` or `stop`.
    pub fn serve(&self, engine: Sender<Request>, status: &SharedStatus, stop: &Arc<AtomicBool>) {
        const MAX_CLIENTS: usize = 16;
        let active = Arc::new(AtomicUsize::new(0));
        while !stop.load(Ordering::SeqCst) {
            match self.listener.accept() {
                Ok((s, _)) => {
                    if active.load(Ordering::SeqCst) >= MAX_CLIENTS {
                        log::warn("control socket: too many clients, dropping a connection");
                        continue;
                    }
                    active.fetch_add(1, Ordering::SeqCst);
                    let (engine, status) = (engine.clone(), status.clone());
                    let (stop, active) = (stop.clone(), active.clone());
                    std::thread::spawn(move || {
                        if !handle(s, &engine, &status) {
                            stop.store(true, Ordering::SeqCst);
                        }
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(30));
                }
                Err(e) => log::warn(&format!("control socket accept: {e}")),
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// One request per connection. Returns false after a `quit`.
fn handle(mut s: UnixStream, engine: &Sender<Request>, status: &SharedStatus) -> bool {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    // A request is one short line; never read more than 4 KiB. Read bytes,
    // not a String, so invalid UTF-8 becomes an error reply, not a dropped
    // connection.
    let mut raw = Vec::new();
    let read = BufReader::new((&s).take(4096)).read_until(b'\n', &mut raw);
    let line = match (read, String::from_utf8(raw)) {
        (Ok(_), Ok(line)) => line,
        (Ok(_), Err(_)) => {
            let _ = s.write_all(b"err request is not valid text\n");
            return true;
        }
        (Err(e), _) => {
            let _ = s.write_all(format!("err cannot read request: {e}\n").as_bytes());
            return true;
        }
    };
    let mut keep_running = true;
    let reply = Command::parse(&line).and_then(|cmd| {
        keep_running = cmd != Command::Quit;
        if cmd == Command::Status {
            // Answered here, not by the engine, so it works mid-model-load.
            return Ok(status.lock().unwrap_or_else(|e| e.into_inner()).render());
        }
        let (tx, rx) = channel();
        engine.send(Request { cmd, reply: tx }).map_err(|_| "daemon is shutting down".to_owned())?;
        rx.recv().unwrap_or_else(|_| Err("daemon is shutting down".into()))
    });
    let out = match reply {
        Ok(body) => format!("ok\n{body}"),
        Err(e) => format!("err {e}\n"),
    };
    let _ = s.write_all(out.as_bytes());
    keep_running
}
