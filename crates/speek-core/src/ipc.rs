use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// Wire format: one request line `command [argument]`; the reply is a first
/// line `ok` or `err <message>`, then any body, until the daemon closes the
/// connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Start,
    Stop,
    Toggle,
    Status,
    /// List models, marking the active one.
    Models,
    SwitchModel(String),
    Quit,
}

impl Command {
    pub fn parse(line: &str) -> Result<Command, String> {
        let line = line.trim();
        let (word, arg) = match line.split_once(char::is_whitespace) {
            Some((w, a)) => (w, a.trim()),
            None => (line, ""),
        };
        Ok(match (word, arg) {
            ("start", "") => Command::Start,
            ("stop", "") => Command::Stop,
            ("toggle", "") => Command::Toggle,
            ("status", "") => Command::Status,
            ("models", "") => Command::Models,
            ("model", a) if !a.is_empty() => Command::SwitchModel(a.to_owned()),
            ("quit", "") => Command::Quit,
            _ => return Err(format!("unknown command: {line:?}")),
        })
    }

    pub fn to_line(&self) -> String {
        match self {
            Command::Start => "start".into(),
            Command::Stop => "stop".into(),
            Command::Toggle => "toggle".into(),
            Command::Status => "status".into(),
            Command::Models => "models".into(),
            Command::SwitchModel(n) => format!("model {n}"),
            Command::Quit => "quit".into(),
        }
    }
}

pub fn socket_path() -> Result<PathBuf, String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("XDG_RUNTIME_DIR is not set")?;
    Ok(dir.join("speek.sock"))
}

#[derive(Debug)]
pub enum ClientError {
    NotRunning,
    Other(String),
}

pub struct Response {
    pub ok: bool,
    /// For `ok`: the body. For `err`: the message.
    pub text: String,
}

pub fn send(cmd: &Command) -> Result<Response, ClientError> {
    send_to(&socket_path().map_err(ClientError::Other)?, cmd)
}

pub fn send_to(path: &std::path::Path, cmd: &Command) -> Result<Response, ClientError> {
    let path = path.to_path_buf();
    let mut s = UnixStream::connect(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => ClientError::NotRunning,
        _ => ClientError::Other(format!("{}: {e}", path.display())),
    })?;
    // Model loading takes several seconds.
    let io = |e: std::io::Error| ClientError::Other(e.to_string());
    s.set_read_timeout(Some(Duration::from_secs(120))).map_err(io)?;
    s.set_write_timeout(Some(Duration::from_secs(5))).map_err(io)?;
    s.write_all(format!("{}\n", cmd.to_line()).as_bytes()).map_err(io)?;
    let mut r = BufReader::new(s);
    let mut first = String::new();
    r.read_line(&mut first).map_err(io)?;
    let mut body = String::new();
    r.read_to_string(&mut body).map_err(io)?;
    let first = first.trim_end();
    if first == "ok" {
        Ok(Response { ok: true, text: body })
    } else if let Some(msg) = first.strip_prefix("err ") {
        Ok(Response { ok: false, text: msg.to_owned() })
    } else {
        Err(ClientError::Other(format!("bad reply from daemon: {first:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        for c in [
            Command::Start,
            Command::Stop,
            Command::Toggle,
            Command::Status,
            Command::Models,
            Command::SwitchModel("vosk-model-x y".into()),
            Command::Quit,
        ] {
            assert_eq!(Command::parse(&c.to_line()).unwrap(), c);
        }
        assert!(Command::parse("model").is_err());
        assert!(Command::parse("start now").is_err());
        assert!(Command::parse("").is_err());
    }
}
