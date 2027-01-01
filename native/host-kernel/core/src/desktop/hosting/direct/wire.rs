//! Direct TCP uses two-byte lengths. WebSocket channels use exactly one binary
//! WebSocket message per Noise record. Both feed the same authenticated channel.
use super::super::relay::Socket;
use super::server::Web;
use crate::transport::channel::{ChannelMessage, FramedChannel};
use crate::transport::framer::encode_stream_frame;
use futures_util::{SinkExt, StreamExt};
use std::io;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::{
    MaybeTlsStream, accept_hdr_async_with_config,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request, Response},
        http::StatusCode,
        protocol::WebSocketConfig,
    },
};

pub(super) enum Wire {
    Socket(TcpStream),
    WebSocket { socket: Box<Socket>, relayed: bool },
}

fn upgrade(req: &Request, response: Response) -> Result<Response, ErrorResponse> {
    let headers = req.headers();
    let host = headers.get("host").and_then(|h| h.to_str().ok());
    let valid = req
        .uri()
        .path_and_query()
        .is_some_and(|v| v.as_str() == "/channel")
        && host.is_some_and(|value| !value.is_empty() && !value.contains(['/', '@', '#', '?']))
        && headers.get_all("host").iter().count() == 1
        && headers.get_all("origin").iter().count() <= 1
        && !headers.contains_key("transfer-encoding")
        && !headers.contains_key("content-length")
        && headers.get("origin").is_none_or(|header| {
            header.to_str().ok().is_some_and(|origin| {
                origin
                    .strip_prefix("http://")
                    .or_else(|| origin.strip_prefix("https://"))
                    .zip(host)
                    .is_some_and(|(from, to)| from.eq_ignore_ascii_case(to))
            })
        });
    if valid {
        Ok(response)
    } else {
        let mut denied = ErrorResponse::new(None);
        *denied.status_mut() = StatusCode::FORBIDDEN;
        Err(denied)
    }
}

impl Wire {
    pub(super) async fn accept(
        mut socket: TcpStream,
        web: Option<Web>,
    ) -> io::Result<Option<Self>> {
        socket.set_nodelay(true)?;
        let mut header = vec![0; 16 * 1024];
        loop {
            let n = socket.peek(&mut header).await?;
            if n == 0 {
                return Ok(None);
            }
            if !header[0].is_ascii_uppercase() {
                return Ok(Some(Self::Socket(socket)));
            }
            let web = web.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
            let Some(end) = header[..n].windows(4).position(|s| s == b"\r\n\r\n") else {
                if n == header.len() {
                    socket.write_all(b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await?;
                    return Ok(None);
                }
                sleep(Duration::from_millis(5)).await;
                continue;
            };
            if header[..n].starts_with(b"GET /channel HTTP/1.1\r\n") {
                let config = WebSocketConfig::default()
                    .max_message_size(Some(u16::MAX as usize))
                    .max_frame_size(Some(u16::MAX as usize));
                let socket = accept_hdr_async_with_config(
                    MaybeTlsStream::Plain(socket),
                    upgrade,
                    Some(config),
                )
                .await
                .map_err(|_| io::ErrorKind::InvalidData)?;
                return Ok(Some(Self::WebSocket {
                    socket: Box::new(socket),
                    relayed: false,
                }));
            }
            header.truncate(end + 4);
            socket.read_exact(&mut header).await?;
            let web = web.clone();
            let permit = web
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| io::ErrorKind::WouldBlock)?;
            let reply = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                match (web.serve)(&web.root, &header) {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_vec(),
                    Err("invalid_request") => b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_vec(),
                    Err(_) => b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_vec(),
                }
            }).await.map_err(io::Error::other)?;
            socket.write_all(&reply).await?;
            socket.shutdown().await?;
            return Ok(None);
        }
    }

    async fn binary(ws: &mut Socket, relayed: bool) -> io::Result<Vec<u8>> {
        while let Some(message) = ws.next().await {
            match message.map_err(|_| io::ErrorKind::InvalidData)? {
                Message::Text(_) if relayed => continue,
                Message::Binary(data) if !data.is_empty() => return Ok(data.to_vec()),
                Message::Ping(_) | Message::Pong(_) => continue,
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        Err(io::ErrorKind::UnexpectedEof.into())
    }

    pub(super) async fn first(&mut self) -> io::Result<Vec<u8>> {
        let message = match self {
            Self::Socket(socket) => {
                let len = socket.read_u16().await? as usize;
                if !(96..=4096).contains(&len) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut message = vec![0; len];
                socket.read_exact(&mut message).await?;
                message
            }
            Self::WebSocket { socket, relayed } => Self::binary(socket, *relayed).await?,
        };
        if !(96..=4096).contains(&message.len()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(message)
    }

    pub(super) async fn answer(&mut self, response: Vec<u8>) -> io::Result<()> {
        match self {
            Self::Socket(socket) => {
                let framed =
                    encode_stream_frame(&response).map_err(|_| io::ErrorKind::InvalidData)?;
                socket.write_all(&framed).await
            }
            Self::WebSocket { socket, .. } => socket
                .send(Message::Binary(response.into()))
                .await
                .map_err(|_| io::ErrorKind::BrokenPipe.into()),
        }
    }

    pub(super) async fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Socket(socket) => socket.read(buffer).await,
            Self::WebSocket { socket, relayed } => {
                let data = Self::binary(socket, *relayed).await?;
                let len = data.len();
                buffer[..2].copy_from_slice(&(len as u16).to_be_bytes());
                buffer[2..len + 2].copy_from_slice(&data);
                Ok(len + 2)
            }
        }
    }

    pub(super) async fn send(
        &mut self,
        channel: &mut FramedChannel,
        msg: ChannelMessage,
    ) -> io::Result<()> {
        let mut frames = Vec::new();
        channel
            .send_framed(&msg, |frame| {
                frames.push(frame);
                Ok(())
            })
            .map_err(|_| io::ErrorKind::InvalidData)?;
        timeout(Duration::from_secs(3), async {
            for frame in frames {
                match self {
                    Self::Socket(socket) => socket.write_all(&frame).await?,
                    Self::WebSocket { socket, .. } => socket
                        .send(Message::Binary(frame[2..].to_vec().into()))
                        .await
                        .map_err(|_| io::ErrorKind::BrokenPipe)?,
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_channels_reject_other_origins_and_duplicate_hosts() {
        let request = |origin: &str| {
            Request::builder()
                .uri("/channel")
                .header("Host", "localhost:59123")
                .header("Origin", origin)
                .body(())
                .unwrap()
        };
        let mut valid = request("http://localhost:59123");
        assert!(upgrade(&valid, Response::new(())).is_ok());
        assert!(upgrade(&request("http://other.invalid"), Response::new(())).is_err());
        valid
            .headers_mut()
            .append("host", "localhost:59123".parse().unwrap());
        assert!(upgrade(&valid, Response::new(())).is_err());
    }
}
