//! A host with the public relays on, which is what the game starts: the
//! check to run when a real share never says its address. It needs the
//! internet, so it is `#[ignore]`d; run it with
//! `cargo test -p horizon-lan-iroh --test live_relay -- --ignored --nocapture`.
use horizon_lan_iroh::{HostConfig, HostEvent, LanHost, Relays};
use std::{
    net::TcpListener,
    time::{Duration, Instant},
};

#[test]
#[ignore = "needs the internet: it binds a public-relay endpoint"]
fn a_host_with_public_relays_says_its_address() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a LAN port");
    let lan = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            drop(stream);
        }
    });
    let dir = std::env::temp_dir().join(format!("horizon-live-relay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mut host = match LanHost::start(HostConfig {
        lan,
        world_dir: dir.clone(),
        protocol: 769,
        game: "26.3".to_owned(),
        relays: Relays::Public,
    }) {
        Ok(host) => host,
        Err(e) => panic!("the host didn't start: {e}"),
    };
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut ready = None;
    while Instant::now() < deadline && ready.is_none() {
        for event in host.poll() {
            println!("event: {event:?}");
            match event {
                HostEvent::Ready { address } => ready = Some(address),
                HostEvent::Failed(e) => panic!("the host failed: {e}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let address = ready.expect("an address within 40 s");
    println!("address: {}", address.label());
    println!("code: {}", host.state().code.expect("a code").code());
    // The relay is not needed for the address; it is needed to be reachable
    // from another network, so say which it is.
    std::thread::sleep(Duration::from_secs(3));
    for event in host.poll() {
        println!("event: {event:?}");
    }
    println!("relay connected: {}", host.state().relay_connected);
    host.stop();
    let _ = std::fs::remove_dir_all(&dir);
}
