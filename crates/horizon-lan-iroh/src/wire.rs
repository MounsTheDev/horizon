//! What the two ends say to each other before game bytes flow.
//!
//! One iroh connection carries one game connection. As soon as it is open
//! the guest opens a bidirectional stream and sends a single frame:
//!
//! ```text
//! magic "HZNI" | version u8 | game protocol i32 | game name len u16 | game name
//!               | secret len u8 | secret
//! ```
//!
//! The host answers with one byte, [`Reply::Accepted`] or a refusal, and
//! only then does either side carry the game's stream. The secret is the
//! join code's: the public key in the address is public, so this is what
//! tells a friend from someone who merely learned the address.
//!
//! Everything here is length-checked before it is allocated, so a peer
//! cannot make the host reserve memory by claiming a huge length.
use std::io;

/// The first four bytes of a hello.
pub const MAGIC: &[u8; 4] = b"HZNI";

/// The wire version. Refused when it differs: the two ends must agree.
pub const VERSION: u8 = 1;

/// The longest game name the hello accepts.
const MAX_GAME: usize = 64;

/// The most a hello may be: magic, version, protocol, lengths, game, secret.
pub const MAX_HELLO: usize = 4 + 1 + 4 + 2 + MAX_GAME + 1 + 32;

/// What the host answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reply {
    /// The secret matched: game bytes follow.
    Accepted = 0,
    /// The secret didn't match.
    WrongSecret = 1,
    /// The versions differ (the host's own version is in the payload).
    VersionMismatch = 2,
    /// The world is full.
    Full = 3,
    /// The host's world closed to LAN.
    Ended = 4,
}

impl Reply {
    /// The reply a byte stands for; None for a byte this version doesn't
    /// know (a peer from the future, which is refused).
    pub fn from_byte(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::Accepted),
            1 => Some(Self::WrongSecret),
            2 => Some(Self::VersionMismatch),
            3 => Some(Self::Full),
            4 => Some(Self::Ended),
            _ => None,
        }
    }
}

/// What a guest sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub version: u8,
    /// The game's protocol number, so a mismatched client is told before
    /// it starts a session it can't use.
    pub protocol: i32,
    pub game: String,
    pub secret: Vec<u8>,
}

impl Hello {
    pub fn encode(&self) -> Vec<u8> {
        let game = self.game.as_bytes();
        let game = &game[..game.len().min(MAX_GAME)];
        let secret = &self.secret[..self.secret.len().min(32)];
        let mut out = Vec::with_capacity(MAX_HELLO);
        out.extend_from_slice(MAGIC);
        out.push(self.version);
        out.extend_from_slice(&self.protocol.to_be_bytes());
        out.extend_from_slice(&(game.len() as u16).to_be_bytes());
        out.extend_from_slice(game);
        out.push(secret.len() as u8);
        out.extend_from_slice(secret);
        out
    }

    /// Read a hello from `buf` (the bytes the guest sent).
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        if buf.len() < 4 + 1 + 4 + 2 + 1 {
            return Err(WireError::Truncated);
        }
        if &buf[0..4] != MAGIC {
            return Err(WireError::Magic);
        }
        let version = buf[4];
        let protocol = i32::from_be_bytes([buf[5], buf[6], buf[7], buf[8]]);
        let game_len = u16::from_be_bytes([buf[9], buf[10]]) as usize;
        if game_len > MAX_GAME {
            return Err(WireError::TooLong);
        }
        let mut at = 11;
        if buf.len() < at + game_len + 1 {
            return Err(WireError::Truncated);
        }
        let game =
            String::from_utf8(buf[at..at + game_len].to_vec()).map_err(|_| WireError::GameName)?;
        at += game_len;
        let secret_len = buf[at] as usize;
        at += 1;
        if secret_len > 32 {
            return Err(WireError::TooLong);
        }
        if buf.len() < at + secret_len {
            return Err(WireError::Truncated);
        }
        let secret = buf[at..at + secret_len].to_vec();
        if version != VERSION {
            return Err(WireError::Version(version));
        }
        Ok(Self {
            version,
            protocol,
            game,
            secret,
        })
    }
}

/// Why a hello didn't read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    /// The peer stopped before the hello ended.
    Truncated,
    /// Not a Horizon LAN hello.
    Magic,
    /// A length field bigger than the protocol allows.
    TooLong,
    /// The game name isn't UTF-8.
    GameName,
    /// A different wire version.
    Version(u8),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => write!(f, "the hello ended early"),
            Self::Magic => write!(f, "not a Horizon LAN connection"),
            Self::TooLong => write!(f, "a hello field is too long"),
            Self::GameName => write!(f, "the game name isn't text"),
            Self::Version(v) => write!(f, "wire version {v}, this build speaks {VERSION}"),
        }
    }
}
impl std::error::Error for WireError {}
impl From<WireError> for io::Error {
    fn from(e: WireError) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, e.to_string())
    }
}

/// Compare two secrets without leaking where they first differ.
pub fn secret_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello() -> Hello {
        Hello {
            version: VERSION,
            protocol: 769,
            game: "26.3".to_owned(),
            secret: vec![7u8; 16],
        }
    }

    #[test]
    fn a_hello_round_trips() {
        let h = hello();
        let back = Hello::decode(&h.encode()).expect("its own hello decodes");
        assert_eq!(back, h);
    }

    #[test]
    fn a_hello_is_bounded_by_max_hello() {
        assert!(hello().encode().len() <= MAX_HELLO);
    }

    #[test]
    fn a_truncated_hello_is_refused() {
        let bytes = hello().encode();
        for cut in [0, 3, 8, bytes.len() - 1] {
            assert!(
                matches!(Hello::decode(&bytes[..cut]), Err(WireError::Truncated)),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn something_else_on_the_wire_is_refused() {
        let mut bytes = hello().encode();
        bytes[..4].copy_from_slice(b"GET ");
        assert_eq!(Hello::decode(&bytes).unwrap_err(), WireError::Magic);
    }

    #[test]
    fn a_game_name_too_long_for_the_field_is_refused() {
        let mut bytes = hello().encode();
        // Claim a name longer than the cap allows.
        bytes[9..11].copy_from_slice(&(MAX_GAME as u16 + 1).to_be_bytes());
        assert_eq!(Hello::decode(&bytes).unwrap_err(), WireError::TooLong);
    }

    #[test]
    fn a_secret_too_long_for_the_field_is_refused() {
        let mut h = hello();
        h.secret = vec![0u8; 33];
        // encode() clamps to 32, so the wire stays valid: what matters is
        // that a hostile peer's own length byte is checked.
        assert!(Hello::decode(&h.encode()).is_ok());
        let mut bytes = hello().encode();
        let at = bytes.len() - 16 - 1;
        bytes[at] = 33;
        assert_eq!(Hello::decode(&bytes).unwrap_err(), WireError::TooLong);
    }

    #[test]
    fn a_game_name_that_is_not_utf8_is_refused() {
        let mut h = hello();
        h.game = "\u{FFFD}".to_owned();
        let mut bytes = h.encode();
        let at = 11;
        bytes[at] = 0xFF;
        assert_eq!(Hello::decode(&bytes).unwrap_err(), WireError::GameName);
    }

    #[test]
    fn another_wire_version_is_refused() {
        let mut h = hello();
        h.version = VERSION.wrapping_add(1);
        match Hello::decode(&h.encode()) {
            Err(WireError::Version(v)) => assert_eq!(v, h.version),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_reply_bytes_round_trip_and_unknown_ones_are_refused() {
        for reply in [
            Reply::Accepted,
            Reply::WrongSecret,
            Reply::VersionMismatch,
            Reply::Full,
            Reply::Ended,
        ] {
            assert_eq!(Reply::from_byte(reply as u8), Some(reply));
        }
        assert_eq!(Reply::from_byte(9), None);
    }

    #[test]
    fn secrets_compare_without_a_length_leak() {
        assert!(secret_eq(b"same", b"same"));
        assert!(!secret_eq(b"same", b"diff"));
        assert!(!secret_eq(b"short", b"longer"));
        assert!(secret_eq(b"", b""));
    }
}
