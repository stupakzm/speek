//! The part of the uictl wire protocol speek uses (uictl WIRE.md): one
//! connection, `OP_HELLO` as `speek`, then `OP_KEY_TAP` per key.
//!
//! speek talks to uictld itself rather than running the `uictl` CLI because
//! uictld can bind a client name to one binary (`exe=` in its registry) and
//! check, at HELLO, that nothing else's code runs in it. A CLI does what its
//! arguments say for whoever runs it, so the name it claims cannot mean
//! "speek"; speekd's own name, bound to a root-owned speekd, can.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const CLIENT_NAME: &str = "speek";

const VERSION: u16 = 1;
const OP_HELLO: u16 = 3;
const OP_KEY_TAP: u16 = 4;
/// Advisory only (WIRE.md §2.5); uictld decides by name and binary.
const SRC_CLI: u32 = 1;
const NAME_MAX: usize = 32;
const HEADER: usize = 16;
/// WIRE.md §1: no frame carries more.
const MAX_PAYLOAD: usize = 4096;

const ERR_RATE_LIMITED: u16 = 11;
/// A rate-limited key is sent again this often, this many times (2 s).
const RATE_RETRY_WAIT: Duration = Duration::from_millis(50);
const RATE_RETRIES: usize = 40;

/// `$XDG_RUNTIME_DIR/uictld.sock`, where uictld always listens.
pub fn socket_path() -> Result<PathBuf, String> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|d| PathBuf::from(d).join("uictld.sock"))
        .ok_or_else(|| "XDG_RUNTIME_DIR is not set, so uictld's socket cannot be found".into())
}

fn frame(op: u16, seq: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(HEADER + payload.len());
    f.extend_from_slice(&VERSION.to_le_bytes());
    f.extend_from_slice(&op.to_le_bytes());
    f.extend_from_slice(&SRC_CLI.to_le_bytes());
    f.extend_from_slice(&seq.to_le_bytes());
    f.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    f.extend_from_slice(payload);
    f
}

fn hello_payload(name: &str) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + NAME_MAX);
    p.extend_from_slice(&VERSION.to_le_bytes()); // lowest version accepted
    p.extend_from_slice(&VERSION.to_le_bytes()); // highest
    p.extend_from_slice(name.as_bytes());
    p.resize(4 + NAME_MAX, 0);
    p
}

/// WIRE.md §4.1, by number, for messages.
fn result_name(code: u16) -> &'static str {
    match code {
        1 => "ERR_VERSION",
        2 => "ERR_OPCODE_UNKNOWN",
        3 => "ERR_PAYLOAD_INVALID",
        4 => "ERR_DENIED_BY_POLICY",
        5 => "ERR_TOO_LARGE",
        6 => "ERR_INTERNAL",
        7 => "ERR_BUSY",
        8 => "ERR_HANDSHAKE_REQUIRED",
        9 => "ERR_KEY_DENYLISTED",
        10 => "ERR_KEY_NOT_ALLOWED",
        ERR_RATE_LIMITED => "ERR_RATE_LIMITED",
        12 => "ERR_KEY_ALREADY_HELD",
        13 => "ERR_KEY_HELD_BY_OTHER",
        14 => "ERR_KEY_NOT_HELD",
        15 => "ERR_TOO_MANY_HELD",
        16 => "ERR_CONFIRM_UNAVAILABLE",
        17 => "ERR_CONFIRM_DENIED",
        18 => "ERR_CONFIRM_TIMEOUT",
        19 => "ERR_NOT_CONFIRMER",
        20 => "ERR_KEY_NOT_IN_PROFILE",
        _ => "an unknown result",
    }
}

/// Why a request failed. The two cases want different handling: after an
/// I/O error the connection is gone and the next request must reconnect;
/// a refusal is uictld's answer and the connection is still good.
#[derive(Debug, PartialEq)]
pub enum Error {
    Io(String),
    Refused(u16),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "uictld: {e}"),
            Error::Refused(r) => write!(f, "uictld refused: {} ({r})", result_name(*r)),
        }
    }
}

fn io(e: std::io::Error) -> Error {
    Error::Io(e.to_string())
}

pub struct Conn {
    stream: UnixStream,
    seq: u32,
}

impl Conn {
    /// Connect and handshake as `speek`.
    pub fn connect(path: &Path) -> Result<Conn, Error> {
        let stream =
            UnixStream::connect(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        // A daemon that stops answering must not hang the typing thread.
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(io)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(io)?;
        let mut c = Conn { stream, seq: 0 };
        c.request(OP_HELLO, &hello_payload(CLIENT_NAME))?;
        Ok(c)
    }

    /// Waits out the rate limit, which other clients share: a rate-limited
    /// key was never pressed, so sending it again cannot type it twice.
    pub fn key_tap(&mut self, code: u16) -> Result<(), Error> {
        let mut r = self.request(OP_KEY_TAP, &code.to_le_bytes());
        for _ in 0..RATE_RETRIES {
            if r != Err(Error::Refused(ERR_RATE_LIMITED)) {
                break;
            }
            std::thread::sleep(RATE_RETRY_WAIT);
            r = self.request(OP_KEY_TAP, &code.to_le_bytes());
        }
        r
    }

    fn request(&mut self, op: u16, payload: &[u8]) -> Result<(), Error> {
        self.seq = self.seq.wrapping_add(1);
        self.stream
            .write_all(&frame(op, self.seq, payload))
            .map_err(io)?;
        let mut h = [0u8; HEADER];
        self.stream.read_exact(&mut h).map_err(io)?;
        let r_op = u16::from_le_bytes([h[2], h[3]]);
        let r_seq = u32::from_le_bytes([h[8], h[9], h[10], h[11]]);
        let len = u32::from_le_bytes([h[12], h[13], h[14], h[15]]) as usize;
        if !(2..=MAX_PAYLOAD).contains(&len) {
            return Err(Error::Io(format!("reply payload of {len} bytes")));
        }
        let mut body = vec![0u8; len];
        self.stream.read_exact(&mut body).map_err(io)?;
        let result = u16::from_le_bytes([body[0], body[1]]);
        // An admission refusal (WIRE.md §1.2) answers with opcode 0 and
        // seq 0; its result says why, so report that before the echo check.
        if result != 0 {
            return Err(Error::Refused(result));
        }
        if r_op != op || r_seq != self.seq {
            return Err(Error::Io(format!(
                "reply echoes opcode {r_op} seq {r_seq}, sent {op} seq {}",
                self.seq
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;

    /// uictl WIRE.md §9 vectors R1 (HELLO as `uictl`, seq 1) and R8
    /// (KEY_TAP 183, seq 8). §9 is append-only, so these bytes are frozen.
    const R1: &str = "0100030001000000010000002400000001000100756963746c\
                      000000000000000000000000000000000000000000000000000000";
    const R8: &str = "01000400010000000800000002000000b700";

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn frames_match_the_wire_vectors() {
        assert_eq!(hex(&frame(OP_HELLO, 1, &hello_payload("uictl"))), R1);
        assert_eq!(hex(&frame(OP_KEY_TAP, 8, &183u16.to_le_bytes())), R8);
    }

    /// A fake uictld: for each entry, accepts one connection and answers
    /// each request it reads with those result codes in order, echoing the
    /// header as uictld does, then closes it. Returns every request seen.
    fn serve(name: &str, conns: Vec<Vec<u16>>) -> (PathBuf, thread::JoinHandle<Vec<Vec<u8>>>) {
        let dir = std::env::temp_dir().join(format!("speek-uictl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("uictld.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let t = thread::spawn(move || {
            let mut seen = Vec::new();
            for results in conns {
                let (mut s, _) = listener.accept().unwrap();
                for r in results {
                    let mut h = [0u8; HEADER];
                    s.read_exact(&mut h).unwrap();
                    let len = u32::from_le_bytes([h[12], h[13], h[14], h[15]]) as usize;
                    let mut p = vec![0u8; len];
                    s.read_exact(&mut p).unwrap();
                    let mut reply = h.to_vec();
                    let body_len: u32 = if h[2] == OP_HELLO as u8 && r == 0 {
                        34
                    } else {
                        2
                    };
                    reply[12..16].copy_from_slice(&body_len.to_le_bytes());
                    reply.extend_from_slice(&r.to_le_bytes());
                    reply.resize(HEADER + body_len as usize, 0);
                    s.write_all(&reply).unwrap();
                    seen.push([h.to_vec(), p].concat());
                }
            }
            let _ = std::fs::remove_dir_all(dir);
            seen
        });
        (path, t)
    }

    #[test]
    fn hello_as_speek_then_taps_and_a_refusal_keeps_the_connection() {
        let (path, t) = serve("taps", vec![vec![0, 0, 20, 0]]);
        let mut c = Conn::connect(&path).unwrap();
        assert_eq!(c.key_tap(30), Ok(()));
        assert_eq!(c.key_tap(2), Err(Error::Refused(20)));
        assert_eq!(c.key_tap(57), Ok(()));
        let seen = t.join().unwrap();
        assert_eq!(&seen[0][20..25], b"speek");
        assert!(seen[0][25..52].iter().all(|&b| b == 0));
        assert_eq!(hex(&seen[1]), "010004000100000002000000020000001e00");
        assert_eq!(u32::from_le_bytes(seen[3][8..12].try_into().unwrap()), 4);
    }

    #[test]
    fn a_rate_limited_key_is_sent_again_until_it_is_typed() {
        let (path, t) = serve("limited", vec![vec![0, 11, 11, 0, 0]]);
        let mut c = Conn::connect(&path).unwrap();
        assert_eq!(c.key_tap(30), Ok(()));
        assert_eq!(c.key_tap(48), Ok(()));
        let seen = t.join().unwrap();
        let taps: Vec<u8> = seen[1..].iter().map(|f| f[16]).collect();
        assert_eq!(taps, vec![30, 30, 30, 48]);
    }

    #[test]
    fn a_key_that_stays_rate_limited_is_reported() {
        let mut results = vec![11; RATE_RETRIES + 1];
        results.insert(0, 0);
        let (path, t) = serve("stuck", vec![results]);
        let mut c = Conn::connect(&path).unwrap();
        assert_eq!(c.key_tap(30), Err(Error::Refused(ERR_RATE_LIMITED)));
        t.join().unwrap();
    }

    #[test]
    fn a_refused_hello_is_reported_by_name() {
        let (path, t) = serve("denied", vec![vec![4]]);
        let e = Conn::connect(&path).err().unwrap();
        assert_eq!(e, Error::Refused(4));
        assert!(e.to_string().contains("ERR_DENIED_BY_POLICY"), "{e}");
        t.join().unwrap();
    }

    #[test]
    fn the_sink_reconnects_after_a_lost_connection_without_replaying() {
        use crate::typer::{KeySink, UictlSink};
        // First connection: HELLO, one tap, then the daemon goes away.
        // Second: HELLO and one tap.
        let (path, t) = serve("sink", vec![vec![0, 0], vec![0, 0]]);
        let mut sink = UictlSink::new(path);
        assert_eq!(sink.tap(30, 'a'), Ok(()));
        let lost = sink.tap(48, 'b');
        assert!(
            lost.as_ref().is_err_and(|e| e.contains("key 48")),
            "{lost:?}"
        );
        assert_eq!(sink.tap(46, 'c'), Ok(()));
        let seen = t.join().unwrap();
        let taps: Vec<u16> = seen
            .iter()
            .filter(|f| f[2] == OP_KEY_TAP as u8)
            .map(|f| u16::from_le_bytes([f[16], f[17]]))
            .collect();
        // 48 never reached a daemon and is not sent again.
        assert_eq!(taps, vec![30, 46]);
    }

    #[test]
    fn no_daemon_is_an_io_error_naming_the_socket() {
        let path = std::env::temp_dir().join("speek-uictl-nobody-here.sock");
        match Conn::connect(&path) {
            Err(Error::Io(e)) => assert!(e.contains("speek-uictl-nobody-here"), "{e}"),
            other => panic!("{:?}", other.err()),
        }
    }
}
