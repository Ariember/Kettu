//! Loopback document used by the isolated browser checks.
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

pub(crate) struct Server {
    pub url: String,
    stop: Arc<AtomicBool>,
    #[cfg(test)]
    pub forbidden: Arc<AtomicBool>,
}

impl Server {
    pub(crate) fn start(html: String) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::default());
        let done = stop.clone();
        let forbidden = Arc::new(AtomicBool::default());
        let reached = forbidden.clone();
        listener.set_nonblocking(true)?;
        thread::Builder::new()
            .name("browser-fixture".into())
            .spawn(move || {
                while !done.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if let Err(e) = serve(stream, &html, addr.port(), &reached) {
                                eprintln!("Browser fixture connection failed: {e}");
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(e) => panic!("Browser fixture failed: {e}"),
                    }
                }
            })?;
        Ok(Self {
            url: format!("http://{addr}/"),
            stop,
            #[cfg(test)]
            forbidden,
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn serve(mut stream: TcpStream, html: &str, port: u16, forbidden: &AtomicBool) -> io::Result<()> {
    // Winsock propagates the nonblocking mode of the listener to accepted sockets.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut lines = BufReader::new((&stream).take(16384)).lines();
    let Some(request) = lines.next().transpose()? else {
        return Ok(());
    };
    for line in lines {
        if line?.is_empty() {
            break;
        }
    }
    match request.split_whitespace().nth(1) {
        Some("/redirect" | "/cross") => {
            let target = if request.starts_with("GET /cross ") {
                format!("http://localhost:{port}/forbidden")
            } else {
                "/target".into()
            };
            return write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
        Some("/forbidden") => forbidden.store(true, Ordering::Release),
        Some("/disconnect") => return Ok(()),
        Some("/favicon.ico" | "/empty") => {
            return write!(
                stream,
                "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
            );
        }
        Some("/reset") => {
            return write!(
                stream,
                "HTTP/1.1 205 Reset Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
        _ => {}
    }
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    )
}
