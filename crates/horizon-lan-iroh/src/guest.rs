//! The guest's end: dial the host's address and hand the game a loopback
//! port that carries the world.
//!
//! The game's client connects to a local TCP port like it would to any
//! server, and this crate copies that stream over iroh to the host's LAN
//! port. Nothing in the client's networking changes, which is what makes
//! "Direct Connection" work: the address simply resolves to a local port.
use crate::{address::JoinCode, host::ALPN, proxy, wire};
use iroh::{Endpoint, RelayMode, endpoint::presets};
use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How long a join may take before the player is told it failed.
pub const JOIN_TIMEOUT: Duration = Duration::from_secs(20);

/// Why a join failed, in words for the player.
#[derive(Debug)]
pub enum JoinError {
    /// The code didn't parse.
    BadCode(crate::address::AddressError),
    /// The host never answered: wrong address, or they stopped sharing.
    Unreachable(String),
    /// The host answered and refused: the code is stale.
    WrongSecret,
    /// The host runs another game version.
    VersionMismatch { host: String, mine: String },
    /// The host's world is full.
    Full,
    /// The host's world closed.
    Ended,
}

impl std::fmt::Display for JoinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadCode(e) => write!(f, "{e}"),
            Self::Unreachable(e) => write!(
                f,
                "Couldn't reach your friend's world ({e}). Check the address, and that they still have the world open."
            ),
            Self::WrongSecret => write!(
                f,
                "That code isn't for the world that's open now. Ask your friend for the new one."
            ),
            Self::VersionMismatch { host, mine } => {
                write!(f, "Your friend plays {host}; you have {mine}.")
            }
            Self::Full => write!(f, "Your friend's world is full right now."),
            Self::Ended => write!(f, "Your friend closed the world."),
        }
    }
}
impl std::error::Error for JoinError {}

/// A joined world: the loopback port the game connects to.
pub struct Join {
    pub port: u16,
    /// Whether the bytes go point-to-point or through a relay.
    pub direct: bool,
    /// The runtime, kept alive so the tunnel lives as long as the join.
    _runtime: std::sync::Arc<tokio::runtime::Runtime>,
    stopped: Arc<AtomicBool>,
    /// The tunnel's one connection ended (or none came in time).
    ended: Arc<AtomicBool>,
}

impl Join {
    /// The address to put in Direct Connection.
    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// Stop the tunnel.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    /// Keep the tunnel alive for as long as it is used, without the caller
    /// holding a handle: the runtime moves to a thread of its own, which
    /// ends when the game's connection does (or after
    /// [`WAIT_FOR_JOINER`] if none comes).
    ///
    /// The game joins from its network thread and the session outlives
    /// every value the join screen holds, so a handle it must keep would
    /// have no owner; this gives the tunnel one.
    pub fn detach(self) {
        let ended = Arc::clone(&self.ended);
        let stopped = Arc::clone(&self.stopped);
        let spawned = std::thread::Builder::new()
            .name("horizon-lan-iroh-join".into())
            .spawn(move || {
                let keep = self;
                while !ended.load(Ordering::Relaxed) && !stopped.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                // The runtime goes with it: the endpoint closes.
                drop(keep);
            });
        if let Err(e) = spawned {
            // No thread to hold it: the tunnel closes here rather than
            // keeping a runtime nobody owns. The player sees the connection
            // end, which is what a failed join looks like anyway.
            eprintln!("horizon-lan-iroh: couldn't keep the tunnel alive: {e}");
        }
    }
}

/// How long the tunnel waits for the game to connect to its loopback port
/// before it closes itself: the join screen opens it and the game connects
/// a moment later, never much later.
pub const WAIT_FOR_JOINER: Duration = Duration::from_secs(120);

/// Dial `code` and start the local end. Blocks until the host answers (or
/// the timeout), which is what a join screen wants.
pub fn join(code: &str, protocol: i32, game: &str) -> Result<Join, JoinError> {
    join_with(code, protocol, game, crate::Relays::Public)
}

/// [`join`] with the relays chosen: `Relays::Disabled` keeps the join
/// point-to-point, which is what tests use to stay off the network.
pub fn join_with(
    code: &str,
    protocol: i32,
    game: &str,
    relays: crate::Relays,
) -> Result<Join, JoinError> {
    let parsed = JoinCode::parse(code).map_err(JoinError::BadCode)?;
    join_code(&parsed, protocol, game, relays)
}

/// [`join`] from a code already read, whose address may carry the host's own
/// addresses ([`crate::ShareAddress::with_direct`]): how a guest on the same
/// network joins without asking DNS anything, and what the tests use.
pub fn join_code(
    parsed: &JoinCode,
    protocol: i32,
    game: &str,
    relays: crate::Relays,
) -> Result<Join, JoinError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| JoinError::Unreachable(e.to_string()))?;
    let runtime = std::sync::Arc::new(runtime);
    let ended = Arc::new(AtomicBool::new(false));
    // The host's refusal carries which refusal it was, so a stale code, a
    // full world and a version mismatch each say their own thing.
    let (port, direct) = runtime.block_on(async {
        dial(parsed, protocol, game, relays, &ended)
            .await
            .map_err(|e| classify(&e, game))
    })?;
    Ok(Join {
        port,
        direct,
        _runtime: runtime,
        stopped: Arc::new(AtomicBool::new(false)),
        ended,
    })
}

/// Connect, shake hands, and start listening on a loopback port.
async fn dial(
    code: &JoinCode,
    protocol: i32,
    game: &str,
    relays: crate::Relays,
    ended: &Arc<AtomicBool>,
) -> Result<(u16, bool), String> {
    let relay_mode = match relays {
        crate::Relays::Public => RelayMode::Default,
        crate::Relays::Disabled => RelayMode::Disabled,
    };
    let endpoint = Endpoint::builder(presets::N0)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(relay_mode)
        .bind()
        .await
        .map_err(|e| e.to_string())?;

    // The code carries no addresses, so iroh resolves them from the key;
    // an address the caller passed in (LAN, VPN) is dialled directly.
    let connect = endpoint.connect(code.address.endpoint_addr(), ALPN);
    let conn = tokio::time::timeout(JOIN_TIMEOUT, connect)
        .await
        .map_err(|_| "the host didn't answer in time".to_owned())?
        .map_err(|e| e.to_string())?;

    let (mut send, mut recv) = conn.open_bi().await.map_err(|e| e.to_string())?;
    let hello = wire::Hello {
        version: wire::VERSION,
        protocol,
        game: game.to_owned(),
        secret: code.secret.to_vec(),
    };
    send.write_all(&hello.encode())
        .await
        .map_err(|e| e.to_string())?;

    // The host's answer, one byte (plus its version on a mismatch).
    let mut reply = [0u8; 1];
    let read = tokio::time::timeout(JOIN_TIMEOUT, recv.read(&mut reply))
        .await
        .map_err(|_| "the host didn't answer in time".to_owned())?
        .map_err(|e| e.to_string())?;
    if read.is_none() {
        return Err("the host closed the connection".to_owned());
    }
    match wire::Reply::from_byte(reply[0]) {
        Some(wire::Reply::Accepted) => {}
        Some(wire::Reply::VersionMismatch) => {
            let mut theirs = Vec::new();
            while let Ok(Some(chunk)) = recv.read_chunk(64).await {
                theirs.extend_from_slice(&chunk);
                if theirs.len() > 64 {
                    break;
                }
            }
            return Err(format!(
                "version:{}",
                String::from_utf8_lossy(&theirs).trim()
            ));
        }
        Some(wire::Reply::Full) => return Err("full".to_owned()),
        Some(wire::Reply::Ended) => return Err("ended".to_owned()),
        _ => return Err("secret".to_owned()),
    }

    let direct = is_direct(&conn);
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();

    // One game connection per accepted local socket, in order over the
    // connection the handshake opened: the game's client opens one stream.
    let ended = Arc::clone(ended);
    tokio::spawn(async move {
        // A guest that never connects (the join screen opened a port and the
        // game stopped there) doesn't leave the endpoint listening for ever.
        if let Ok(Ok((socket, _))) = tokio::time::timeout(WAIT_FOR_JOINER, listener.accept()).await
            && let Ok((out, inc)) = proxy::split(socket)
        {
            proxy::pump(out, send, inc, recv).await;
        }
        let _ = endpoint.close().await;
        ended.store(true, Ordering::Relaxed);
    });

    Ok((port, direct))
}

/// Whether the chosen path is point-to-point.
fn is_direct(conn: &iroh::endpoint::Connection) -> bool {
    conn.paths()
        .iter()
        .find(|p| p.is_selected())
        .map(|p| p.is_ip())
        .unwrap_or(false)
}

/// Map a join error's marker to the player-facing one; `mine` is this
/// game's version, for what a mismatch says the player has.
pub fn classify(message: &str, mine: &str) -> JoinError {
    match message {
        "secret" => JoinError::WrongSecret,
        "full" => JoinError::Full,
        "ended" => JoinError::Ended,
        m if m.starts_with("version:") => JoinError::VersionMismatch {
            host: m.trim_start_matches("version:").to_owned(),
            mine: mine.to_owned(),
        },
        m => JoinError::Unreachable(m.to_owned()),
    }
}
