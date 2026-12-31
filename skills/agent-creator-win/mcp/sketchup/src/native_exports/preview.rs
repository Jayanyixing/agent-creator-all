//! Local-only preview. One listener per canonical folder, owned by the MCP session.
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug)]
pub(super) struct Preview {
    pub url: String,
    stop: Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn start(root: PathBuf) -> io::Result<Preview> {
    let server = TcpListener::bind(("127.0.0.1", 0))?;
    server.set_nonblocking(true)?;
    let port = server.local_addr()?.port();
    let (stop, rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("webwalk-preview".into())
        .spawn(move || {
            while rx.try_recv().is_err() {
                match server.accept() {
                    Ok((socket, _)) => {
                        let _ = serve(socket, &root, port);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        if rx.recv_timeout(Duration::from_millis(24))
                            != Err(RecvTimeoutError::Timeout)
                        {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })?;
    Ok(Preview {
        url: format!("http://127.0.0.1:{port}/"),
        stop,
        worker: Some(worker),
    })
}

fn decode(path: &str) -> Option<PathBuf> {
    let raw = path.split(['?', '#']).next()?.strip_prefix('/')?;
    let mut bytes = Vec::with_capacity(raw.len());
    let mut data = raw.bytes();
    while let Some(c) = data.next() {
        let b = if c == b'%' {
            let high = (data.next()? as char).to_digit(16)?;
            let low = (data.next()? as char).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            c
        };
        if b == b'\\' || b == 0 {
            return None;
        }
        bytes.push(b);
    }
    let decoded = String::from_utf8(bytes).ok()?;
    let mut path = PathBuf::from(&decoded);
    if decoded.is_empty() || decoded.ends_with('/') {
        path.push("index.html");
    }
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    Some(path)
}

fn mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "json" => "application/json",
        "gltf" => "model/gltf+json",
        "glb" => "model/gltf-binary",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn serve(mut socket: TcpStream, root: &Path, port: u16) -> io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_millis(750)))?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut request = BufReader::new((&socket).take(16 * 1024));
    let mut header = String::new();
    let mut hosts = Vec::new();
    let mut line = String::new();
    request.read_line(&mut line)?;
    loop {
        header.clear();
        if request.read_line(&mut header)? == 0 {
            return Ok(());
        }
        if header.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = header.split_once(':') {
            if key.eq_ignore_ascii_case("host") {
                hosts.push(value.trim().to_owned());
            }
        }
    }
    let mut fields = line.split_whitespace();
    let method = fields.next().unwrap_or("");
    let path = fields.next().and_then(decode);
    if !matches!(method, "GET" | "HEAD")
        || hosts.len() != 1
        || (hosts[0] != format!("127.0.0.1:{port}") && hosts[0] != format!("localhost:{port}"))
        || path.is_none()
    {
        return socket.write_all(
            b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        );
    }
    let path = path.unwrap();
    let file = root.join(&path);
    let Ok(full) = crate::headless::canonicalize_strict(&file) else {
        return socket.write_all(
            b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        );
    };
    if !full.starts_with(root) || !full.is_file() {
        return socket.write_all(
            b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        );
    }
    let mut file = File::open(full)?;
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",mime(&path),file.metadata()?.len())?;
    if method == "GET" {
        io::copy(&mut file, &mut socket)?;
    }
    Ok(())
}
