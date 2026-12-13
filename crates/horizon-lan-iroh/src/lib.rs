//! Share an open-to-LAN world over the internet, with no port forwarding.
//!
//! The game already opens a world to LAN by listening on a local TCP port
//! and speaking the vanilla protocol. This crate puts an [iroh] tunnel in
//! front of that port so friends anywhere can join:
//!
//! ```text
//!  friend's client        guest end                    host end        LAN server
//!  127.0.0.1:P  ───────▶  iroh endpoint  ══QUIC══▶  iroh endpoint  ──▶  127.0.0.1:LAN
//!                                     (relay only if hole punching fails)
//! ```
//!
//! [iroh] handles the hard part: it discovers the host through a public
//! relay, punches a direct path where the NATs allow it, and falls back to
//! relaying the bytes where they don't (symmetric NAT, carrier-grade NAT).
//! Either way the game's TCP stream crosses unchanged, so the integrated
//! server sees a LAN guest and no game code changes.
//!
//! # The address
//!
//! A world's address is its endpoint's public key, derived from a key file
//! in the world's folder ([`identity`]). Reopening the world gives the same
//! address, so a friend's "Direct Connection" entry keeps working. Joining
//! also needs a **secret** (see [`address::JoinCode`]): a public key is
//! public, so the secret is what tells a friend from someone who merely
//! learned the address.
//!
//! # Using it from the game
//!
//! ```no_run
//! use horizon_lan_iroh::{HostConfig, LanHost, HostEvent};
//!
//! # fn wrapper() -> std::io::Result<()> {
//! let mut host = LanHost::start(HostConfig {
//!     lan: "127.0.0.1:25565".parse().unwrap(),
//!     world_dir: std::path::PathBuf::from("saves/My World"),
//!     protocol: 769,
//!     game: "26.3".to_owned(),
//!     relays: horizon_lan_iroh::Relays::Public,
//! })?;
//! // Once a tick:
//! for event in host.poll() {
//!     if let HostEvent::Ready { address } = event {
//!         println!("Open on the internet: {}", address.label());
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! Both ends run their own tokio runtime on their own threads: the game is
//! not async and must never block on the network, so it talks to this crate
//! through a channel and a poll, exactly as it does with Play with Friends.
//!
//! [iroh]: https://iroh.computer
pub mod address;
pub mod guest;
pub mod host;
pub mod identity;
mod proxy;
pub mod reach;
pub mod wire;

pub use address::{AddressError, JoinCode, ShareAddress, is_code};
pub use guest::{Join, JoinError, join, join_code, join_with};
pub use host::{HostConfig, HostEvent, HostState, LanHost, Relays};
pub use identity::{Identity, IdentityError};

/// The ALPN both ends speak.
pub const ALPN: &[u8] = host::ALPN;

/// The label a chat message shows for an address:
/// `abcde12345.friends.horizon.dev`.
pub fn label(address: &ShareAddress) -> String {
    address.label()
}

/// What the chat says when the world is open: the sentence and the link.
///
/// The link copies the **code** (what joins); it shows the **label** (what
/// tells two worlds apart). See [`address`] for why they differ.
pub fn share_announcement(address: &ShareAddress, code: &JoinCode) -> (String, String, String) {
    (
        "This world is open on the internet.".to_owned(),
        address.label(),
        code.code(),
    )
}
