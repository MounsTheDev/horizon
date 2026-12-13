//! A world's public address, and the code friends paste to join it.
//!
//! Two things are kept apart, because they have different lifetimes:
//!
//! * the **address** ([`ShareAddress`]) is the endpoint's 32-byte public key
//!   in z-base-32 (52 symbols). It is derived from the world's key file, so
//!   reopening a world gives the same address every time.
//! * the **join secret** ([`JoinCode`]) is a fresh 128-bit capability made
//!   each time the world is shared. The public key is public: anyone who
//!   learns it can dial the endpoint. The secret is what the host checks
//!   before it will carry a guest, so knowing the address isn't enough to
//!   join.
//!
//! Players see the address as a readable **label**,
//! `abcde12345.friends.horizon.dev`: the address's first ten symbols plus a
//! domain that is decoration for readability. Nothing resolves that name and
//! it is never dialled; it exists so two worlds in a chat log are told apart
//! without reading 52 symbols. Clicking the link copies the **code**,
//! `hzn1-XXXXX-…`, which is what actually joins.
use iroh::{EndpointId, RelayUrl};
use std::{fmt, net::SocketAddr};

/// What every join code starts with, telling it from a server host name.
pub const PREFIX: &str = "hzn1";

/// The domain the label shows. Documentation only: it is not resolved.
pub const LABEL_DOMAIN: &str = "friends.horizon.dev";

/// z-base-32, the alphabet iroh writes endpoint ids in.
const ALPHABET: &[u8; 32] = b"ybndrfg8ejkmcpqxot1uwisza345h769";

/// Whether `text` is one of these codes rather than a server host name: it
/// starts with [`PREFIX`] and a dash. Case and leading spaces are forgiven,
/// as [`JoinCode::parse`] forgives them.
///
/// Direct Connection asks this to tell a pasted code (which is longer than a
/// DNS label) from an address), and the log asks it to keep a code's secret
/// out of a report.
pub fn is_code(text: &str) -> bool {
    let mut chars = text.trim_start().chars();
    PREFIX
        .chars()
        .all(|want| chars.next().is_some_and(|c| c.eq_ignore_ascii_case(&want)))
        && chars.next() == Some('-')
        && chars.next().is_some()
}

/// Symbols of an endpoint id (z-base-32 of 32 bytes, rounded up).
pub const ID_SYMBOLS: usize = 52;

/// Symbols of the fingerprint the label shows.
pub const LABEL_SYMBOLS: usize = 10;

/// Bytes of the join secret (128 bits).
pub const SECRET_BYTES: usize = 16;

/// Symbols the join secret takes (16 bytes = 128 bits, 26 symbols of 5 bits).
pub const SECRET_SYMBOLS: usize = 26;

/// Why a code didn't parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressError {
    /// Not a join code at all (no [`PREFIX`]).
    NotAnAddress,
    /// The checksum symbols disagree with the rest: a symbol was mistyped.
    Checksum { expected: String, found: String },
    /// Right shape, but a symbol isn't in the alphabet.
    Symbol(char),
    /// The right symbols, but not a point on the curve.
    Key(String),
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnAddress => write!(
                f,
                "That isn't a share address: it should start with {PREFIX}-"
            ),
            Self::Checksum { expected, found } => write!(
                f,
                "The code has a typo: the end reads {found}, but the rest gives {expected}"
            ),
            Self::Symbol(c) => write!(f, "{c:?} isn't a symbol of a share code"),
            Self::Key(e) => write!(f, "The code isn't a valid address ({e})"),
        }
    }
}
impl std::error::Error for AddressError {}

/// A world's public address: who to dial, and the relay it last used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareAddress {
    /// The endpoint's public key. Stable for as long as the world's key file.
    pub id: EndpointId,
    /// The relay the endpoint registered with, when known. A hint only:
    /// iroh falls back to a relay by itself, and the endpoint's own address
    /// lookup finds its current one from the key.
    pub relay: Option<RelayUrl>,
    /// The host's own addresses (LAN, VPN, loopback), when the host shared
    /// them. They let a friend on the same network — or on a VPN such as
    /// Tailscale — connect without asking DNS anything, which is what makes
    /// a join work on a network with no internet at all.
    ///
    /// Empty for an address read from a code only: the code carries no
    /// addresses, so the guest resolves them from the key.
    pub direct: Vec<SocketAddr>,
}

impl ShareAddress {
    /// The address of `id`, last known on `relay`.
    pub fn new(id: EndpointId, relay: Option<RelayUrl>) -> Self {
        Self {
            id,
            relay,
            direct: Vec::new(),
        }
    }

    /// The address with the host's own addresses attached.
    pub fn with_direct(mut self, direct: Vec<SocketAddr>) -> Self {
        self.direct = direct;
        self
    }

    /// What iroh needs to dial: the key, and every address known for it.
    pub fn endpoint_addr(&self) -> iroh::EndpointAddr {
        let mut addr = iroh::EndpointAddr::new(self.id);
        if let Some(relay) = &self.relay {
            addr = addr.with_relay_url(relay.clone());
        }
        for direct in &self.direct {
            addr = addr.with_ip_addr(*direct);
        }
        addr
    }

    /// The ten symbols the label shows.
    pub fn fingerprint(&self) -> String {
        self.id.to_z32().chars().take(LABEL_SYMBOLS).collect()
    }

    /// What the chat shows and a click copies:
    /// `abcde12345.friends.horizon.dev`.
    ///
    /// A label, not a dialable name: the code joins. See the module docs.
    pub fn label(&self) -> String {
        format!("{}.{}", self.fingerprint(), LABEL_DOMAIN)
    }
}

impl fmt::Display for ShareAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

/// The address plus the secret that lets a guest in: what one player sends
/// another, and what Direct Connection reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinCode {
    pub address: ShareAddress,
    /// The capability the host checks. Never shown, never logged.
    pub secret: [u8; SECRET_BYTES],
}

impl JoinCode {
    /// A code for `address` with a fresh secret from the OS generator.
    pub fn fresh(address: ShareAddress) -> std::io::Result<Self> {
        let mut secret = [0u8; SECRET_BYTES];
        getrandom::fill(&mut secret).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(Self { address, secret })
    }

    /// A code with a given secret (tests, and reading one back).
    pub fn with_secret(address: ShareAddress, secret: [u8; SECRET_BYTES]) -> Self {
        Self { address, secret }
    }

    /// The code as a player pastes it:
    /// `hzn1-KEY…-SECRET…-CC`, groups of five, checksum last.
    pub fn code(&self) -> String {
        let key = self.address.id.to_z32();
        let secret = encode_secret(&self.secret);
        let mut symbols = String::with_capacity(ID_SYMBOLS + SECRET_SYMBOLS);
        symbols.push_str(&key);
        symbols.push_str(&secret);
        let check = checksum(&symbols);
        let mut out = String::with_capacity(symbols.len() + 8);
        out.push_str(PREFIX);
        out.push('-');
        for (i, c) in symbols.chars().enumerate() {
            if i > 0 && i % 5 == 0 {
                out.push('-');
            }
            out.push(c);
        }
        out.push('-');
        out.push_str(&check);
        out
    }

    /// Read what a player pasted. Case, spaces and dashes don't matter.
    ///
    /// A bare 52-symbol address is refused: it names the world but proves
    /// nothing, so it could never join.
    pub fn parse(text: &str) -> Result<Self, AddressError> {
        let lowered = text.trim().to_ascii_lowercase();
        let Some(body) = lowered.strip_prefix(PREFIX) else {
            return Err(AddressError::NotAnAddress);
        };
        let mut symbols = String::with_capacity(ID_SYMBOLS + SECRET_SYMBOLS);
        for c in body.chars() {
            if c.is_whitespace() || c == '-' {
                continue;
            }
            if !ALPHABET.contains(&(c as u8)) {
                return Err(AddressError::Symbol(c));
            }
            symbols.push(c);
        }
        if symbols.len() != ID_SYMBOLS + SECRET_SYMBOLS + 2 {
            return Err(AddressError::NotAnAddress);
        }
        let body_len = symbols.len() - 2;
        let (rest, given) = symbols.split_at(body_len);
        let expected = checksum(rest);
        if given != expected {
            return Err(AddressError::Checksum {
                expected,
                found: given.to_owned(),
            });
        }
        let (key, secret) = rest.split_at(ID_SYMBOLS);
        let id = EndpointId::from_z32(key).map_err(|e| AddressError::Key(e.to_string()))?;
        let secret = decode_secret(secret).ok_or(AddressError::NotAnAddress)?;
        Ok(Self {
            address: ShareAddress::new(id, None),
            secret,
        })
    }

    /// The address as a player reads it.
    pub fn label(&self) -> String {
        self.address.label()
    }
}

impl fmt::Display for JoinCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.code())
    }
}

/// 128 bits as 26 symbols of 5 bits (130 bits; the top two are zero).
fn encode_secret(secret: &[u8; SECRET_BYTES]) -> String {
    let mut bits: u128 = 0;
    for (i, byte) in secret.iter().enumerate() {
        bits |= u128::from(*byte) << (i * 8);
    }
    (0..SECRET_SYMBOLS)
        .rev()
        .map(|i| char::from(ALPHABET[(bits >> (i * 5)) as usize & 31]))
        .collect()
}

/// The 128 bits of a secret's symbols; None when the symbols carry more
/// than 128 bits set in the padding.
fn decode_secret(symbols: &str) -> Option<[u8; SECRET_BYTES]> {
    if symbols.len() != SECRET_SYMBOLS {
        return None;
    }
    let mut bits: u128 = 0;
    for c in symbols.chars() {
        let v = ALPHABET.iter().position(|&a| char::from(a) == c)? as u128;
        // 26 symbols carry 130 bits and a secret is 128, so the two bit
        // groups above the top must be zero: a symbol that would push bits
        // past 128 is not part of a secret.
        if bits >> 123 != 0 {
            return None;
        }
        bits = (bits << 5) | v;
    }
    let mut out = [0u8; SECRET_BYTES];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = (bits >> (i * 8)) as u8;
    }
    Some(out)
}

/// Two symbols (10 bits) of SHA-256 over the code's symbols.
///
/// A checksum only catches typos; it is not a security boundary. A wrong
/// code that passes it dials nobody.
fn checksum(symbols: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(symbols.as_bytes());
    let bits = u16::from_be_bytes([digest[0], digest[1]]);
    let a = char::from(ALPHABET[(bits >> 5) as usize & 31]);
    let b = char::from(ALPHABET[bits as usize & 31]);
    [a, b].iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn address() -> ShareAddress {
        ShareAddress::new(SecretKey::generate().public(), None)
    }

    fn code() -> JoinCode {
        JoinCode::fresh(address()).unwrap()
    }

    /// Direct Connection tells a pasted code from a server address with this,
    /// and the log keeps a code's secret out of a report with it too.
    #[test]
    fn only_the_prefix_and_a_dash_make_a_code() {
        let c = code();
        assert!(is_code(&c.code()));
        // What a paste carries: spaces around it, and any case.
        assert!(is_code(&format!("  {}  ", c.code())));
        assert!(is_code(&c.code().to_uppercase()));
        assert!(!is_code(&c.label()));
        for host in [
            "play.example.org",
            "hzn",
            "hzn1",
            "hzn1-",
            "hzn2-AAAAA",
            "localhost:25565",
            "",
        ] {
            assert!(!is_code(host), "{host} is an address, not a code");
        }
    }

    #[test]
    fn a_code_round_trips_through_its_text() {
        let c = code();
        let back = JoinCode::parse(&c.code()).expect("its own code parses");
        assert_eq!(back.address.id, c.address.id);
        assert_eq!(back.secret, c.secret);
    }

    #[test]
    fn the_code_starts_with_the_prefix_and_closes_with_a_checksum() {
        let text = code().code();
        assert!(text.starts_with("hzn1-"), "{text}");
        let last = text.rsplit('-').next().unwrap();
        assert_eq!(last.len(), 2, "{text}");
    }

    #[test]
    fn the_label_is_the_fingerprint_and_the_domain() {
        let a = address();
        let label = a.label();
        assert!(label.ends_with(LABEL_DOMAIN), "{label}");
        assert!(label.starts_with(&a.fingerprint()), "{label}");
        assert_eq!(a.fingerprint().len(), LABEL_SYMBOLS);
    }

    #[test]
    fn the_same_key_always_gives_the_same_address_and_label() {
        let key = SecretKey::generate();
        let one = ShareAddress::new(key.public(), None);
        let two = ShareAddress::new(key.public(), None);
        assert_eq!(one.label(), two.label());
        assert_eq!(one.fingerprint(), two.fingerprint());
    }

    #[test]
    fn different_keys_give_different_addresses() {
        assert_ne!(address().fingerprint(), address().fingerprint());
    }

    #[test]
    fn sharing_again_makes_a_new_secret_for_the_same_address() {
        let a = address();
        let one = JoinCode::fresh(a.clone()).unwrap();
        let two = JoinCode::fresh(a.clone()).unwrap();
        assert_ne!(one.secret, two.secret, "the secret is per sharing session");
        assert_eq!(one.address.label(), two.address.label());
        assert_eq!(
            one.code().trim_end_matches(|c: char| c != '-').len(),
            two.code().trim_end_matches(|c: char| c != '-').len()
        );
    }

    #[test]
    fn case_spaces_and_dashes_dont_matter() {
        let c = code();
        let messy = c.code().to_ascii_uppercase().replace('-', " ");
        assert_eq!(JoinCode::parse(&messy).unwrap().secret, c.secret);
        let joined = c.code().replace('-', "");
        assert_eq!(JoinCode::parse(&joined).unwrap().secret, c.secret);
    }

    #[test]
    fn a_bare_address_is_refused_because_it_proves_nothing() {
        let a = address();
        assert_eq!(
            JoinCode::parse(&a.id.to_z32()).unwrap_err(),
            AddressError::NotAnAddress
        );
    }

    #[test]
    fn text_that_is_not_a_code_is_refused() {
        for text in ["play.example.com", "", "hzn1-short", "friend:K7QM-3XPD"] {
            assert_eq!(
                JoinCode::parse(text).unwrap_err(),
                AddressError::NotAnAddress,
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_mistyped_symbol_is_caught_by_the_checksum() {
        let c = code();
        let mut chars: Vec<char> = c.code().chars().collect();
        // A symbol in the middle of the body, leaving the checksum alone.
        let at = PREFIX.len() + 3;
        assert_ne!(chars[at], '-', "{}", c.code());
        chars[at] = if chars[at] == 'b' { 'c' } else { 'b' };
        let typo: String = chars.into_iter().collect();
        match JoinCode::parse(&typo) {
            Err(AddressError::Checksum { .. }) => {}
            Err(AddressError::Symbol(_)) => {}
            other => panic!("{typo} parsed as {other:?}"),
        }
    }

    #[test]
    fn the_checksum_notices_a_changed_secret() {
        let c = code();
        let mut other = c.clone();
        other.secret[0] ^= 0xFF;
        assert_ne!(c.code(), other.code());
    }

    #[test]
    fn the_secret_encoding_round_trips() {
        for _ in 0..64 {
            let mut secret = [0u8; SECRET_BYTES];
            getrandom::fill(&mut secret).unwrap();
            assert_eq!(decode_secret(&encode_secret(&secret)).unwrap(), secret);
        }
        assert_eq!(encode_secret(&[0xFF; SECRET_BYTES]).len(), SECRET_SYMBOLS);
        assert_eq!(
            decode_secret(&encode_secret(&[0; SECRET_BYTES])).unwrap(),
            [0; SECRET_BYTES]
        );
    }

    #[test]
    fn the_checksum_depends_on_the_whole_code() {
        let a = code();
        let b = code();
        assert_ne!(a.code(), b.code());
        assert_ne!(
            checksum(&a.code().replace("hzn1-", "").replace('-', "")),
            checksum(&b.code().replace("hzn1-", "").replace('-', ""))
        );
    }
}
