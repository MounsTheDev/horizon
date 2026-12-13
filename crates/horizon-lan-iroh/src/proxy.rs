//! Carrying one TCP stream over one QUIC bidirectional stream, both ways.
//!
//! The game's TCP stream is copied byte for byte: QUIC gives reliable,
//! ordered, encrypted transport, which is what TCP gave the LAN server, so
//! nothing above this layer knows the difference.
use iroh::endpoint::{RecvStream, SendStream};
use std::io;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Bytes moved per read. Only bounds the memory each direction holds.
const CHUNK: usize = 16 * 1024;

/// Copy `socket` into `send` until the socket ends, then finish the stream
/// so the peer sees a clean end rather than a reset.
pub(crate) async fn socket_to_stream(
    mut socket: tokio::net::TcpStream,
    mut send: SendStream,
) -> io::Result<u64> {
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        let n = match socket.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if send.write_all(&buf[..n]).await.is_err() {
            break;
        }
        total += n as u64;
    }
    let _ = send.finish();
    Ok(total)
}

/// Copy `recv` into `socket` until the peer finishes, then shut the socket
/// down so the game's client sees the end of the stream.
pub(crate) async fn stream_to_socket(
    mut recv: RecvStream,
    mut socket: tokio::net::TcpStream,
) -> io::Result<u64> {
    let mut total = 0u64;
    loop {
        match recv.read_chunk(CHUNK).await {
            Ok(None) => break,
            Ok(Some(chunk)) => {
                if socket.write_all(&chunk).await.is_err() {
                    break;
                }
                total += chunk.len() as u64;
            }
            Err(_) => break,
        }
    }
    let _ = socket.shutdown().await;
    Ok(total)
}

/// Copy a connection both ways at once, returning when **both** directions
/// end. Each takes its own half of the socket: a QUIC connection carries
/// one game connection, so the pair is made by the caller with
/// `TcpStream::into_std()` + `try_clone()`.
pub(crate) async fn pump(
    outgoing: tokio::net::TcpStream,
    send: SendStream,
    incoming: tokio::net::TcpStream,
    recv: RecvStream,
) -> (u64, u64) {
    let (up, down) = tokio::join!(
        socket_to_stream(outgoing, send),
        stream_to_socket(recv, incoming)
    );
    (up.unwrap_or(0), down.unwrap_or(0))
}

/// Split a connected socket into two owned halves for [`pump`].
pub(crate) fn split(
    socket: tokio::net::TcpStream,
) -> io::Result<(tokio::net::TcpStream, tokio::net::TcpStream)> {
    let std = socket.into_std()?;
    std.set_nonblocking(true)?;
    let other = std.try_clone()?;
    Ok((
        tokio::net::TcpStream::from_std(std)?,
        tokio::net::TcpStream::from_std(other)?,
    ))
}
