//! End-to-end: a real LAN server behind a real iroh endpoint, reached by a
//! guest through a real iroh connection.
//!
//! These tests bind loopback UDP endpoints and talk the crate's own protocol,
//! so they need no relay and no internet: iroh finds the host on this machine
//! directly. What they prove is the wiring the feature rests on — accept,
//! hello, secret check, byte-for-byte proxying, and clean shutdown.
use horizon_lan_iroh::{
    HostConfig, HostEvent, JoinCode, LanHost, Relays, ShareAddress,
    address::{AddressError, SECRET_BYTES},
    wire,
};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

/// A folder of its own per test, so keys don't collide.
fn temp_world(name: &str) -> std::path::PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "horizon-lan-iroh-it-{name}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A TCP server that greets each connection with `greeting` then echoes.
fn lan_server(greeting: &'static [u8]) -> (std::net::SocketAddr, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.write_all(greeting);
            let mut buf = [0u8; 64];
            if let Ok(n) = stream.read(&mut buf)
                && n > 0
            {
                let _ = stream.write_all(&buf[..n]);
            }
        }
    });
    (addr, handle)
}

/// Wait for the host's address.
fn wait_ready(host: &mut LanHost) -> ShareAddress {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        for event in host.poll() {
            match event {
                HostEvent::Ready { address } => return address,
                HostEvent::Failed(e) => panic!("the host failed: {e}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the host never reported an address");
}

/// Dial the host the way the guest end does. The endpoint is returned with
/// the connection: dropping it would close the driver the connection needs.
async fn dial(
    address: &ShareAddress,
) -> Result<(iroh::Endpoint, iroh::endpoint::Connection), String> {
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .alpns(vec![horizon_lan_iroh::ALPN.to_vec()])
        .relay_mode(iroh::RelayMode::Disabled)
        .bind()
        .await
        .map_err(|e| e.to_string())?;
    let conn = tokio::time::timeout(
        Duration::from_secs(30),
        endpoint.connect(address.endpoint_addr(), horizon_lan_iroh::ALPN),
    )
    .await
    .map_err(|_| "timeout".to_owned())?
    .map_err(|e| e.to_string())?;
    Ok((endpoint, conn))
}

#[test]
fn a_guest_reaches_the_lan_server_and_its_bytes_come_back() {
    let (lan, _server) = lan_server(b"HELLO-FROM-LAN");
    let mut host = LanHost::start(HostConfig {
        lan,
        world_dir: temp_world("happy"),
        protocol: 769,
        game: "26.3".to_owned(),
        relays: Relays::Disabled,
    })
    .expect("the host starts");
    let address = wait_ready(&mut host);

    let code = host.state().code.expect("the host makes a code");
    assert_eq!(code.address.id, address.id);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let (_endpoint, conn) = dial(&address).await.expect("connected");
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = wire::Hello {
            version: wire::VERSION,
            protocol: 769,
            game: "26.3".to_owned(),
            secret: code.secret.to_vec(),
        };
        send.write_all(&hello.encode()).await.unwrap();

        let mut reply = [0u8; 1];
        recv.read(&mut reply).await.unwrap();
        assert_eq!(reply[0], wire::Reply::Accepted as u8, "the host let us in");

        // The LAN server's greeting arrives through the tunnel.
        let mut greeting = vec![0u8; 14];
        recv.read_exact(&mut greeting).await.unwrap();
        assert_eq!(&greeting, b"HELLO-FROM-LAN");

        // And what we send reaches it.
        send.write_all(b"ping").await.unwrap();
        let mut echoed = vec![0u8; 4];
        recv.read_exact(&mut echoed).await.unwrap();
        assert_eq!(&echoed, b"ping");
    });

    host.stop();
}

#[test]
fn a_wrong_secret_is_refused() {
    let (lan, _server) = lan_server(b"x");
    let mut host = LanHost::start(HostConfig {
        lan,
        world_dir: temp_world("wrong"),
        protocol: 769,
        game: "26.3".to_owned(),
        relays: Relays::Disabled,
    })
    .expect("the host starts");
    let address = wait_ready(&mut host);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let refused = runtime.block_on(async {
        let (_endpoint, conn) = dial(&address).await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = wire::Hello {
            version: wire::VERSION,
            protocol: 769,
            game: "26.3".to_owned(),
            secret: vec![0u8; SECRET_BYTES],
        };
        send.write_all(&hello.encode()).await.unwrap();
        let mut reply = [0u8; 1];
        recv.read(&mut reply).await.unwrap();
        reply[0]
    });
    assert_eq!(refused, wire::Reply::WrongSecret as u8);

    // The host noticed, and says so.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw = false;
    while Instant::now() < deadline {
        if host
            .poll()
            .iter()
            .any(|e| matches!(e, HostEvent::WrongSecret))
        {
            saw = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(saw, "the host reports the wrong secret");
    host.stop();
}

#[test]
fn a_different_game_version_is_told_apart() {
    let (lan, _server) = lan_server(b"x");
    let mut host = LanHost::start(HostConfig {
        lan,
        world_dir: temp_world("version"),
        protocol: 769,
        game: "26.3".to_owned(),
        relays: Relays::Disabled,
    })
    .expect("the host starts");
    let address = wait_ready(&mut host);
    let code = host.state().code.unwrap();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (reply, theirs) = runtime.block_on(async {
        let (_endpoint, conn) = dial(&address).await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = wire::Hello {
            version: wire::VERSION,
            protocol: 999,
            game: "1.0".to_owned(),
            secret: code.secret.to_vec(),
        };
        send.write_all(&hello.encode()).await.unwrap();
        let mut reply = [0u8; 1];
        recv.read(&mut reply).await.unwrap();
        let mut theirs = vec![0u8; 4];
        let _ = recv.read(&mut theirs).await;
        (reply[0], theirs)
    });
    assert_eq!(reply, wire::Reply::VersionMismatch as u8);
    assert_eq!(theirs, b"26.3");
    host.stop();
}

#[test]
fn stopping_the_host_ends_the_address() {
    let (lan, _server) = lan_server(b"x");
    let mut host = LanHost::start(HostConfig {
        lan,
        world_dir: temp_world("stop"),
        protocol: 769,
        game: "26.3".to_owned(),
        relays: Relays::Disabled,
    })
    .expect("the host starts");
    let address = wait_ready(&mut host);
    assert!(host.state().address.is_some());

    host.stop();
    assert!(host.state().address.is_none(), "the address is gone");
    assert!(host.state().code.is_none(), "the code is gone");

    // The endpoint no longer answers.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let answered = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            let Ok((_endpoint, conn)) = dial(&address).await else {
                return false;
            };
            conn.open_bi().await.is_ok()
        })
        .await
        .unwrap_or(false)
    });
    assert!(!answered, "a stopped host accepts nothing");
}

#[test]
fn a_world_keeps_its_address_across_restarts() {
    let dir = temp_world("stable");
    let (lan, _server) = lan_server(b"x");

    let mut host = LanHost::start(HostConfig {
        lan,
        world_dir: dir.clone(),
        protocol: 769,
        game: "26.3".to_owned(),
        relays: Relays::Disabled,
    })
    .expect("the host starts");
    let first = wait_ready(&mut host);
    host.stop();

    let mut host = LanHost::start(HostConfig {
        lan,
        world_dir: dir.clone(),
        protocol: 769,
        game: "26.3".to_owned(),
        relays: Relays::Disabled,
    })
    .expect("the host starts again");
    let second = wait_ready(&mut host);
    host.stop();

    assert_eq!(
        first.id, second.id,
        "the same world folder gives the same address"
    );
    assert_eq!(first.label(), second.label());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_code_carries_the_address_and_a_fresh_secret() {
    let address = ShareAddress::new(iroh::SecretKey::generate().public(), None);
    let one = JoinCode::fresh(address.clone()).unwrap();
    let two = JoinCode::fresh(address).unwrap();

    let back = JoinCode::parse(&one.code()).unwrap();
    assert_eq!(back.address.id, one.address.id);
    assert_eq!(back.secret, one.secret);
    assert_ne!(one.secret, two.secret);

    // A label is what the chat shows; it never doubles as a code.
    assert!(matches!(
        JoinCode::parse(&one.label()),
        Err(AddressError::NotAnAddress)
    ));
}

/// The guest end the game uses (net.rs's `join_share`): a real code, a real
/// dial, and the loopback port the session then joins like a LAN server. The
/// tunnel is detached, as the game detaches it, and must still carry the
/// stream.
#[test]
fn a_guest_joins_from_a_code_and_the_detached_tunnel_carries_the_stream() {
    let (lan, _server) = lan_server(b"HELLO-FROM-LAN");
    let mut host = LanHost::start(HostConfig {
        lan,
        world_dir: temp_world("guest-join"),
        protocol: 769,
        game: "26.3".to_owned(),
        relays: Relays::Disabled,
    })
    .expect("the host starts");
    let address = wait_ready(&mut host);
    let code = host.state().code.expect("the host makes a code");
    assert_eq!(code.address.id, address.id);

    // A code read from text carries no addresses, so the guest resolves the
    // host from its key: over a relay in the world, and here from the address
    // the host itself reported, which is what a LAN or VPN guest uses.
    let code = JoinCode::with_secret(address, code.secret);
    let joined = horizon_lan_iroh::join_code(&code, 769, "26.3", Relays::Disabled)
        .expect("the guest reaches the host");
    let port = joined.port;
    joined.detach();

    // The game connects as it would to any server: plain TCP to loopback.
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("the port is open");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut greeting = [0u8; 14];
    stream.read_exact(&mut greeting).expect("the LAN greeting");
    assert_eq!(&greeting, b"HELLO-FROM-LAN");
    stream.write_all(b"ping").unwrap();
    let mut echo = [0u8; 4];
    stream.read_exact(&mut echo).expect("the echo");
    assert_eq!(&echo, b"ping");

    drop(stream);
    host.stop();
}

/// A wrong secret is refused through the same entry point, so Direct
/// Connection's failure is the guest's, not a hang.
#[test]
fn a_code_with_the_wrong_secret_is_refused_before_any_port_opens() {
    let (lan, _server) = lan_server(b"x");
    let mut host = LanHost::start(HostConfig {
        lan,
        world_dir: temp_world("guest-refused"),
        protocol: 769,
        game: "26.3".to_owned(),
        relays: Relays::Disabled,
    })
    .expect("the host starts");
    let address = wait_ready(&mut host);
    let code = JoinCode::with_secret(address, [0x5a; SECRET_BYTES]);
    let refused = horizon_lan_iroh::join_code(&code, 769, "26.3", Relays::Disabled);
    assert!(
        matches!(refused, Err(horizon_lan_iroh::JoinError::WrongSecret)),
        "refused as a stale code"
    );
    host.stop();
}
