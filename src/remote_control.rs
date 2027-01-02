//! The Unix socket of `--listen`, and its client, `--remote`. Both send one JSON object per line.
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::io;
use crate::viewer::Event;

/// How long a client waits. The viewer drops an older request, since its client gave up.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(5);
const LINE_LIMIT: u64 = 64 << 10;
/// The longest path that fits a socket address with its final NUL.
const PATH_LIMIT: usize = if cfg!(target_os = "macos") { 103 } else { 107 };

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    /// The source line, from 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// An absolute path. None is the page shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    /// Only the newest of these counts, and none gets a reply. Without a line, the last sender left.
    pub follow: bool,
    /// How many terminal rows below the view's top the line goes.
    pub row: u32,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Reply {
    Shows {
        file: String,
        /// The source line at the view's top.
        top: u32,
    },
    Error {
        error: String,
    },
}

fn parse(line: &[u8]) -> Result<Request, String> {
    let req: Request = serde_json::from_slice(line).map_err(|e| format!("not a request: {e}"))?;
    if req.line == Some(0) {
        return Err("lines count from 1".into());
    }
    if req.follow && req.line.is_none() {
        return Err("a follow request needs a line".into());
    }
    if req.file.as_ref().is_some_and(|f| !f.is_absolute()) {
        return Err("the file needs an absolute path".into());
    }
    Ok(req)
}

pub struct Socket {
    listener: UnixListener,
    path: PathBuf,
    /// The device and inode, since another mdd may have taken the path.
    id: Option<(u64, u64)>,
}

fn id(path: &Path) -> Option<(u64, u64)> {
    std::fs::symlink_metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

impl Drop for Socket {
    fn drop(&mut self) {
        if self.id.is_some() && id(&self.path) == self.id {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn check_length(path: &Path) -> Result<(), String> {
    let n = path.as_os_str().len();
    if n > PATH_LIMIT { Err(format!("the socket path has {n} bytes, and the system allows {PATH_LIMIT}: {}", path.display())) } else { Ok(()) }
}

/// Takes `path` over from an mdd that died. Changes the umask, so call it while no other thread makes files.
pub fn bind(path: &Path) -> Result<Socket, String> {
    check_length(path)?;
    let shown = path.display();
    let listener = match bind_private(path) {
        Err(e) if e.kind() == ErrorKind::AddrInUse => {
            if !std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
                return Err(format!("{shown} exists and is not a socket"));
            }
            match UnixStream::connect(path) {
                Ok(_) => return Err(format!("another mdd listens on {shown}")),
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => std::fs::remove_file(path).and_then(|()| bind_private(path)),
                Err(e) => Err(e),
            }
        }
        bound => bound,
    };
    let listener = listener.map_err(|e| format!("can't listen on {shown}: {}", if e.kind() == ErrorKind::NotFound { "no such folder".into() } else { io(&e) }))?;
    Ok(Socket { listener, id: id(path), path: path.to_path_buf() })
}

fn bind_private(path: &Path) -> std::io::Result<UnixListener> {
    // SAFETY: umask takes a plain integer and cannot fail.
    let old = unsafe { libc::umask(0o177) };
    let bound = UnixListener::bind(path);
    // SAFETY: as above.
    unsafe { libc::umask(old) };
    bound
}

impl Socket {
    pub fn serve(&self, tx: Sender<Event>) -> std::io::Result<()> {
        let listener = self.listener.try_clone()?;
        let followers = Arc::new(Mutex::new(0));
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else {
                    // Out of file descriptors: the next accept fails at once too.
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                };
                let (tx, followers) = (tx.clone(), followers.clone());
                let _ = std::thread::Builder::new().spawn(move || converse(conn, &tx, &followers));
            }
        });
        Ok(())
    }
}

fn converse(conn: UnixStream, tx: &Sender<Event>, followers: &Mutex<usize>) {
    let count = || followers.lock().unwrap_or_else(PoisonError::into_inner);
    let mut followed = false;
    answer_all(conn, tx, || {
        if !std::mem::replace(&mut followed, true) {
            *count() += 1;
        }
    });
    if followed {
        // Sent under the lock, or it could come after a new follower's first request.
        let mut left = count();
        *left -= 1;
        if *left == 0 {
            let _ = tx.send(Event::Remote(Request { follow: true, ..Request::default() }, None));
        }
    }
}

fn answer_all(conn: UnixStream, tx: &Sender<Event>, mut follows: impl FnMut()) {
    let Ok(read) = conn.try_clone() else { return };
    let (mut read, mut write) = (BufReader::new(read), conn);
    let mut line = Vec::new();
    loop {
        line.clear();
        if !matches!(read.by_ref().take(LINE_LIMIT + 1).read_until(b'\n', &mut line), Ok(1..)) {
            return;
        }
        let too_long = line.len() as u64 > LINE_LIMIT;
        let reply = match if too_long { Err(format!("a request has {} KiB at most", LINE_LIMIT >> 10)) } else { parse(&line) } {
            Ok(req) if req.follow => {
                follows();
                if tx.send(Event::Remote(req, None)).is_err() {
                    return;
                }
                continue;
            }
            Ok(req) => {
                let (answer, answered) = mpsc::channel();
                let _ = tx.send(Event::Remote(req, Some((Instant::now(), answer))));
                let Ok(reply) = answered.recv() else { return };
                reply
            }
            Err(error) => Reply::Error { error },
        };
        if send(&mut write, &reply).is_err() || too_long {
            return;
        }
    }
}

fn send(to: &mut UnixStream, message: &impl Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line)
}

pub fn ask(path: &Path, req: Request) -> Result<(String, u32), String> {
    check_length(path)?;
    let (tx, rx) = mpsc::channel();
    let to = path.to_path_buf();
    // In a thread, since a connect to a full backlog has no timeout of its own.
    std::thread::spawn(move || tx.send(exchange(&to, &req)));
    let shown = path.display();
    match rx.recv_timeout(ANSWER_LIMIT) {
        Ok(Ok(Reply::Shows { file, top })) => Ok((file, top)),
        Ok(Ok(Reply::Error { error })) => Err(error),
        Ok(Err(e)) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => Err(format!("nothing listens on {shown}")),
        Ok(Err(e)) if !matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe) => Err(format!("{shown}: {}", io(&e))),
        _ => Err(format!("no answer from {shown}")),
    }
}

fn exchange(path: &Path, req: &Request) -> std::io::Result<Reply> {
    let mut conn = UnixStream::connect(path)?;
    send(&mut conn, req)?;
    let mut line = String::new();
    if BufReader::new(conn).read_line(&mut line)? == 0 {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    Ok(serde_json::from_str(&line)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_can_leave_out_any_field_and_hold_unknown_ones() {
        assert_eq!(parse(b"{}\n"), Ok(Request::default()));
        let all = parse(br#"{"line":42,"file":"/a b.md","follow":true,"row":12,"new":[1]}"#);
        assert_eq!(all, Ok(Request { line: Some(42), file: Some("/a b.md".into()), follow: true, row: 12 }));
    }

    #[test]
    fn what_is_not_a_request_says_why() {
        for (line, why) in [
            (&b"\n"[..], "not a request"),
            (b"42", "not a request"),
            (b"{\"line\":\"42\"}", "not a request"),
            (b"{\"line\":-1}", "not a request"),
            (b"{\"row\":-1}", "not a request"),
            (b"{\"row\":0.5}", "not a request"),
            (b"\xff", "not a request"),
            (b"{\"line\":0,\"follow\":true}", "lines count from 1"),
            (b"{\"follow\":true}", "a follow request needs a line"),
            (b"{\"file\":\"a.md\"}", "the file needs an absolute path"),
        ] {
            let got = parse(line).unwrap_err();
            assert!(got.contains(why), "{:?} says {got:?}", String::from_utf8_lossy(line));
        }
    }

    #[test]
    fn the_client_sends_what_the_viewer_reads() {
        let req = Request { line: Some(3), file: Some("/a.md".into()), ..Request::default() };
        assert_eq!(parse(&serde_json::to_vec(&req).unwrap()), Ok(req));
    }
}
