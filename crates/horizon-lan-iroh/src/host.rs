//! The host's end: an iroh endpoint that accepts guests and hands each one
//! the world's LAN port over loopback.
//!
//! The game opens the world to LAN as it always did; this puts a tunnel in
//! front of that port. Nothing about the integrated server changes, so its
//! guests are ordinary LAN guests (they arrive from `127.0.0.1`) and every
//! feature of the LAN path — chat, skins, the player list — works unchanged.
//!
//! Everything runs on one tokio runtime on its own thread. The game is not
//! async and must not block on a network round trip, so the two talk through
//! a channel: [`LanHost::start`] returns at once, and the game reads
//! [`LanHost::poll`] once a tick, as it already does for Play with Friends.
use crate::{
    address::{JoinCode, ShareAddress},
    identity::Identity,
    proxy, wire,
};
use iroh::{Endpoint, RelayMode, endpoint::presets};
use std::{
    io,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    time::Duration,
};

/// The ALPN every Horizon LAN tunnel speaks. A connection offering anything
/// else is refused by iroh before it reaches this crate.
pub const ALPN: &[u8] = b"horizon/lan/1";

/// Guests carried at once, the integrated server's own ceiling.
pub const MAX_GUESTS: usize = 8;

/// How long a guest has to send its hello and be let in.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// What the host tells the game.
#[derive(Clone, Debug)]
pub enum HostEvent {
    /// The address is ready: this world can be reached.
    Ready { address: ShareAddress },
    /// A guest is in. `direct` says whether the path is point-to-point or
    /// went through a relay, which is what the status line shows.
    GuestJoined { id: String, direct: bool },
    /// A guest left, or was refused.
    GuestLeft { id: String },
    /// Someone dialled with a code that didn't match: the address is public,
    /// the secret is not.
    WrongSecret,
    /// The endpoint couldn't start (no network, no relay reachable).
    Failed(String),
}

/// What the game shows about the share.
#[derive(Clone, Debug, Default)]
pub struct HostState {
    /// The address, once the endpoint is up.
    pub address: Option<ShareAddress>,
    /// The join code guests paste (changes every time sharing starts).
    pub code: Option<JoinCode>,
    /// Whether a relay has answered. `false` means only point-to-point
    /// connections can work right now, which is what a CGNAT guest needs.
    pub relay_connected: bool,
    /// The relay's URL, when there is one.
    pub relay: Option<String>,
    pub guests: usize,
    /// Guests carried point-to-point and through the relay so far.
    pub direct: u32,
    pub relayed: u32,
    /// Why sharing is not running, when it isn't.
    pub problem: Option<String>,
}

/// Whether a share may use iroh's public relays.
///
/// Relays are what make a share work behind carrier-grade NAT and symmetric
/// NATs, where no point-to-point path can be punched. Turning them off gives
/// a share that only reaches friends the host can be dialled by directly
/// (same LAN, a VPN), which is what tests use to stay off the network.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Relays {
    /// n0's public relays, the default.
    #[default]
    Public,
    /// No relay at all: point-to-point only.
    Disabled,
}

/// Everything the host thread needs to start.
pub struct HostConfig {
    /// The LAN server's address; usually `127.0.0.1:<port>`.
    pub lan: SocketAddr,
    /// The world's folder, where its key lives.
    pub world_dir: std::path::PathBuf,
    /// The game's protocol number and version name, told to guests so a
    /// mismatched client is turned away before it joins.
    pub protocol: i32,
    pub game: String,
    /// Whether friends behind a NAT that can't be punched may be carried by
    /// a relay.
    pub relays: Relays,
}

impl std::fmt::Debug for HostConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConfig")
            .field("lan", &self.lan)
            .field("world_dir", &self.world_dir)
            .field("protocol", &self.protocol)
            .field("game", &self.game)
            .field("relays", &self.relays)
            .finish()
    }
}

/// A running tunnel. Dropping it closes the endpoint and ends the address.
pub struct LanHost {
    /// Dropped (or sent on) to tell the host's loop to close the endpoint.
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    events: Receiver<HostEvent>,
    state: Arc<Mutex<HostState>>,
    /// Guests in, as the accept loop sees them.
    guests: Arc<AtomicUsize>,
}

impl LanHost {
    /// Bind the endpoint and start accepting. Returns as soon as the runtime
    /// is running, before the address is known: the address arrives as
    /// [`HostEvent::Ready`] once a relay answers (or immediately, when the
    /// endpoint can be reached point-to-point).
    pub fn start(config: HostConfig) -> io::Result<Self> {
        let (tx, rx) = channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), io::Error>>();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let state = Arc::new(Mutex::new(HostState::default()));
        let state_thread = Arc::clone(&state);
        let guests = Arc::new(AtomicUsize::new(0));
        let guests_thread = Arc::clone(&guests);
        let thread = std::thread::Builder::new()
            .name("horizon-lan-iroh-host".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = ready_tx.send(Err(io::Error::other(e.to_string())));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                runtime.block_on(run_host(config, tx, state_thread, guests_thread, stop_rx));
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(_) => {
                let _ = thread.join();
                return Err(io::Error::other("the LAN tunnel thread didn't start"));
            }
        };
        Ok(Self {
            stop: Some(stop_tx),
            thread: Some(thread),
            events: rx,
            state,
            guests,
        })
    }

    /// Events since the last call. The game calls this once a tick.
    pub fn poll(&mut self) -> Vec<HostEvent> {
        let mut out = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            out.push(event);
        }
        out
    }

    /// What to show: the address, the code, the relay, the guests.
    pub fn state(&self) -> HostState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// The guests carried right now.
    pub fn guests(&self) -> usize {
        self.guests.load(Ordering::Relaxed)
    }

    /// Stop sharing: the endpoint closes and the address stops answering.
    ///
    /// Returns once the endpoint is closed, so a caller that then reopens
    /// the world on the same port reuses a free port rather than racing a
    /// dying socket.
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Ok(mut s) = self.state.lock() {
            s.address = None;
            s.code = None;
            s.relay_connected = false;
            s.guests = 0;
        }
    }
}

impl Drop for LanHost {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The host's whole life: bind, announce, accept until stopped.
async fn run_host(
    config: HostConfig,
    events: Sender<HostEvent>,
    state: Arc<Mutex<HostState>>,
    guests: Arc<AtomicUsize>,
    stop: tokio::sync::oneshot::Receiver<()>,
) {
    let identity = match Identity::open(&config.world_dir) {
        Ok(i) => i,
        Err(e) => {
            fail(
                &events,
                &state,
                format!("Couldn't read the world's share key: {e}"),
            );
            return;
        }
    };
    let endpoint = match bind(&identity, config.relays).await {
        Ok(e) => e,
        Err(e) => {
            fail(
                &events,
                &state,
                format!("Couldn't open the LAN tunnel: {e}"),
            );
            return;
        }
    };

    // The address is final as soon as the endpoint is up; the relay is a
    // detail that arrives when it arrives. The endpoint's own addresses go
    // with it, so a friend on this LAN or a VPN joins without DNS.
    let direct = crate::reach::dialable(endpoint.bound_sockets());
    let address = ShareAddress::new(endpoint.id(), None).with_direct(direct);
    let code = match JoinCode::fresh(address.clone()) {
        Ok(c) => c,
        Err(e) => {
            fail(&events, &state, format!("Couldn't make a join code: {e}"));
            endpoint.close().await;
            return;
        }
    };
    if let Ok(mut s) = state.lock() {
        s.address = Some(address.clone());
        s.code = Some(code.clone());
    }
    let _ = events.send(HostEvent::Ready {
        address: address.clone(),
    });

    // Watch the relay separately: a share works point-to-point long before
    // (or without) a relay answering.
    let relay_watch = tokio::spawn(watch_relay(endpoint.clone(), state.clone()));

    let secret = code.secret;
    tokio::select! {
        () = accept_loop(
            endpoint.clone(),
            config,
            secret,
            events.clone(),
            state.clone(),
            guests.clone(),
        ) => {}
        _ = stop => {}
    }

    relay_watch.abort();
    endpoint.close().await;
    if let Ok(mut s) = state.lock() {
        s.address = None;
        s.code = None;
        s.relay_connected = false;
        s.guests = 0;
    }
}

/// Bind the endpoint with the world's key and the n0 defaults (public relays
/// and address lookup), so nothing has to be configured to be reachable.
async fn bind(identity: &Identity, relays: Relays) -> Result<Endpoint, String> {
    let mode = match relays {
        Relays::Public => RelayMode::Default,
        Relays::Disabled => RelayMode::Disabled,
    };
    Endpoint::builder(presets::N0)
        .secret_key(identity.key.clone())
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(mode)
        .bind()
        .await
        .map_err(|e| e.to_string())
}

/// Keep `relay_connected` honest: iroh reports each relay's status.
async fn watch_relay(endpoint: Endpoint, state: Arc<Mutex<HostState>>) {
    use iroh::Watcher;
    let mut statuses = endpoint.home_relay_status();
    loop {
        let list = statuses.get();
        let connected = list.iter().any(|r| r.is_connected());
        let url = list.first().map(|r| r.url().to_string());
        if let Ok(mut s) = state.lock() {
            s.relay_connected = connected;
            s.relay = url.clone();
            if let Some(address) = s.address.as_mut() {
                address.direct = crate::reach::dialable(endpoint.bound_sockets());
                if let Some(relay) = endpoint.addr().relay_urls().next().cloned() {
                    address.relay = Some(relay);
                }
            }
        }
        if statuses.updated().await.is_err() {
            break;
        }
    }
}

/// Accept guests until the endpoint closes.
async fn accept_loop(
    endpoint: Endpoint,
    config: HostConfig,
    secret: [u8; 16],
    events: Sender<HostEvent>,
    state: Arc<Mutex<HostState>>,
    guests: Arc<AtomicUsize>,
) {
    loop {
        let Some(incoming) = endpoint.accept().await else {
            break;
        };
        // Each guest on its own task: one slow peer must not stall the rest.
        let config = HostConfig {
            lan: config.lan,
            world_dir: config.world_dir.clone(),
            protocol: config.protocol,
            game: config.game.clone(),
            relays: config.relays,
        };
        let events = events.clone();
        let state = Arc::clone(&state);
        let guests = Arc::clone(&guests);
        tokio::spawn(async move {
            let conn = match incoming.await {
                Ok(c) => c,
                Err(_) => return,
            };
            serve(conn, config, secret, events, state, guests).await;
        });
    }
}

/// One guest: read its hello, check it, then carry its stream.
async fn serve(
    conn: iroh::endpoint::Connection,
    config: HostConfig,
    secret: [u8; 16],
    events: Sender<HostEvent>,
    state: Arc<Mutex<HostState>>,
    guests: Arc<AtomicUsize>,
) {
    let id = conn.remote_id().to_string();
    let (mut send, mut recv) = match conn.accept_bi().await {
        Ok(s) => s,
        Err(_) => return,
    };

    // The hello, read under a deadline and never allocated past its cap.
    let mut buf = [0u8; wire::MAX_HELLO];
    let mut filled = 0usize;
    let hello = loop {
        if filled == buf.len() {
            break None;
        }
        match tokio::time::timeout(HELLO_TIMEOUT, recv.read(&mut buf[filled..])).await {
            Ok(Ok(Some(n))) if n > 0 => {
                filled += n;
                if let Ok(h) = wire::Hello::decode(&buf[..filled]) {
                    break Some(h);
                }
            }
            // A decode error is only final once the bytes can't be a prefix
            // of a good hello, which `decode` tells us by error kind.
            Ok(Ok(Some(_))) => continue,
            _ => break None,
        }
    };
    let Some(hello) = hello else {
        return refuse(conn, &mut send, wire::Reply::WrongSecret, b"hello", None).await;
    };

    if hello.protocol != config.protocol {
        return refuse(
            conn,
            &mut send,
            wire::Reply::VersionMismatch,
            b"version",
            Some(config.game.as_bytes()),
        )
        .await;
    }
    if !wire::secret_eq(&hello.secret, &secret) {
        let _ = events.send(HostEvent::WrongSecret);
        return refuse(conn, &mut send, wire::Reply::WrongSecret, b"secret", None).await;
    }
    if guests.load(Ordering::Relaxed) >= MAX_GUESTS {
        return refuse(conn, &mut send, wire::Reply::Full, b"full", None).await;
    }

    // The LAN server: loopback, so the integrated server sees a LAN guest.
    let Some(socket) = tokio::net::TcpStream::connect(config.lan).await.ok() else {
        return refuse(conn, &mut send, wire::Reply::Ended, b"lan", None).await;
    };
    if send
        .write_all(&[wire::Reply::Accepted as u8])
        .await
        .is_err()
    {
        return;
    }

    let direct = is_direct(&conn);
    guests.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut s) = state.lock() {
        s.guests = guests.load(Ordering::Relaxed);
        if direct {
            s.direct += 1;
        } else {
            s.relayed += 1;
        }
    }
    let _ = events.send(HostEvent::GuestJoined {
        id: id.clone(),
        direct,
    });

    if let Ok((out, inc)) = proxy::split(socket) {
        proxy::pump(out, send, inc, recv).await;
    }
    guests.fetch_sub(1, Ordering::Relaxed);
    if let Ok(mut s) = state.lock() {
        s.guests = guests.load(Ordering::Relaxed);
    }
    let _ = events.send(HostEvent::GuestLeft { id });
    conn.close(0u32.into(), b"done");
}

/// Turn a guest away: say why on the stream, flush it, then close.
///
/// The payload goes **before** the close and is waited on, because a QUIC
/// close discards what the peer hasn't read yet: closing first would leave
/// the guest with "connection lost" instead of the reason.
async fn refuse(
    conn: iroh::endpoint::Connection,
    send: &mut iroh::endpoint::SendStream,
    reply: wire::Reply,
    reason: &'static [u8],
    payload: Option<&[u8]>,
) {
    let mut out = vec![reply as u8];
    if let Some(payload) = payload {
        out.extend_from_slice(payload);
    }
    if send.write_all(&out).await.is_ok() {
        let _ = send.finish();
        // SendStream::finish only queues; `stopped` waits for the peer to
        // have taken delivery (or reset the stream). Bounded so a peer that
        // never reads can't hold the task.
        let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
    }
    conn.close(0u32.into(), reason);
}

/// Whether a connection's chosen path is point-to-point (rather than the
/// relay carrying the bytes). A connection with no IP path yet is relayed
/// for now: iroh keeps trying to upgrade it, and the status line updates.
fn is_direct(conn: &iroh::endpoint::Connection) -> bool {
    let paths = conn.paths();
    paths
        .iter()
        .find(|p| p.is_selected())
        .map(|p| p.is_ip())
        .unwrap_or_else(|| paths.iter().any(|p| p.is_selected() && p.is_ip()))
}

fn fail(events: &Sender<HostEvent>, state: &Arc<Mutex<HostState>>, message: String) {
    if let Ok(mut s) = state.lock() {
        s.problem = Some(message.clone());
    }
    let _ = events.send(HostEvent::Failed(message));
}

/// A world's folder from a save path, for callers that have the level.
pub fn world_dir_for(level_dir: &Path) -> std::path::PathBuf {
    level_dir.join("horizon-lan")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_config_records_what_it_needs() {
        let c = HostConfig {
            lan: "127.0.0.1:25565".parse().unwrap(),
            world_dir: std::env::temp_dir(),
            protocol: 769,
            game: "26.3".to_owned(),
            relays: Relays::Public,
        };
        assert_eq!(c.lan.port(), 25565);
        assert_eq!(c.relays, Relays::Public);
        assert!(format!("{c:?}").contains("25565"));
    }

    #[test]
    fn the_alpn_is_the_one_the_guest_dials() {
        assert_eq!(ALPN, b"horizon/lan/1");
    }
}
