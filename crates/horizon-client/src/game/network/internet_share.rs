// game-module-cfg: feature = "internet-share"
//! "Share on the internet": the open world behind an iroh address, with no
//! port forwarding and no router setting.
//!
//! Open to LAN already listens on a local TCP port and speaks the vanilla
//! protocol; this puts an [iroh](https://iroh.computer) tunnel in front of
//! that port. iroh finds the host through a public relay, punches a direct
//! path where the NATs allow it, and falls back to relaying the bytes where
//! they don't (symmetric NAT, carrier-grade NAT), so the feature works from
//! a home connection the player cannot configure.
//!
//! The address is derived from a key file kept in the world's folder, so a
//! world reopened tomorrow answers on the same address.
//!
//! What the player sees: a line in chat with the address, which copies the
//! join code when clicked, and the connection's quality ("direct" or "via
//! relay") as guests arrive.
use super::Game;
use horizon_client::{
    Result,
    text::{ClickEvent, GREEN, Style, Text},
};
use horizon_lan_iroh::{HostConfig, HostEvent, LanHost, Relays, ShareAddress};
use horizon_protocol::{GAME_VERSION, PROTOCOL_VERSION};
use std::time::Instant;

/// The world's share, while it is open on the internet.
pub(super) struct Sharing {
    host: LanHost,
    /// Sharing opened the world to LAN, so stopping closes it again.
    opened_lan: bool,
    address: Option<ShareAddress>,
    code: Option<String>,
    /// Guests carried point-to-point and through the relay so far.
    paths: (u32, u32),
    notice: Option<String>,
    /// When the address was copied, for the "copied" confirmation.
    copied: Option<Instant>,
}

impl Game<'_> {
    /// Start sharing the open world on the internet, opening it to LAN first
    /// when it isn't already.
    pub(super) fn internet_share_start(&mut self) -> Result<()> {
        if self.internet_share.is_some() {
            return Ok(());
        }
        if self.title.is_some() || (self.remote.is_some() && self.integrated.is_none()) {
            return Err("open a singleplayer world first".into());
        }
        let opened_lan = self.lan_port().is_none();
        if opened_lan {
            // Open to LAN's defaults, as the world options screen offers them.
            self.lan_open(super::lan::LanSettings {
                port: horizon_client::lan::available_port(),
                guest_commands: false,
                force_game_mode: true,
            })?;
        }
        let port = self
            .lan_port()
            .ok_or("the world isn't open to LAN yet")?;

        let host = match LanHost::start(HostConfig {
            lan: std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            world_dir: self.internet_share_dir(),
            protocol: PROTOCOL_VERSION,
            game: GAME_VERSION.to_owned(),
            relays: Relays::Public,
        }) {
            Ok(h) => h,
            Err(e) => {
                if opened_lan {
                    self.lan_close(true);
                }
                return Err(e.into());
            }
        };
        self.internet_share = Some(Sharing {
            host,
            opened_lan,
            address: None,
            code: None,
            paths: (0, 0),
            notice: None,
            copied: None,
        });
        self.system_message(Text::literal(
            "Sharing this world on the internet. Finding the address…",
        ));
        Ok(())
    }

    /// Stop sharing: the endpoint closes and the address stops answering.
    pub(super) fn internet_share_stop(&mut self) {
        let Some(mut sharing) = self.internet_share.take() else {
            return;
        };
        sharing.host.stop();
        if sharing.opened_lan {
            self.lan_close(true);
        } else {
            self.system_message(Text::literal("Stopped sharing on the internet."));
        }
    }

    /// The LAN server is closing: the share goes with it.
    pub(super) fn internet_share_lan_closed(&mut self) {
        if let Some(mut sharing) = self.internet_share.take() {
            sharing.host.stop();
        }
    }

    /// Events from the tunnel, once a tick.
    pub(super) fn tick_internet_share(&mut self) {
        let Some(sharing) = self.internet_share.as_mut() else {
            return;
        };
        let mut announce = None;
        let mut failure = None;
        let mut joined = Vec::new();
        let mut left = Vec::new();
        let mut wrong = false;
        for event in sharing.host.poll() {
            match event {
                HostEvent::Ready { address } => {
                    let code = sharing.host.state().code.map(|c| c.code());
                    announce = Some((address.clone(), code.clone()));
                    sharing.address = Some(address);
                    sharing.code = code;
                }
                HostEvent::GuestJoined { direct, .. } => {
                    if direct {
                        sharing.paths.0 += 1;
                    } else {
                        sharing.paths.1 += 1;
                    }
                    joined.push(direct);
                }
                HostEvent::GuestLeft { .. } => left.push(()),
                HostEvent::WrongSecret => wrong = true,
                HostEvent::Failed(e) => failure = Some(e),
            }
        }
        if let Some((address, code)) = announce {
            let message = self.internet_share_message(&address, code.as_deref());
            self.system_message(message);
        }
        for direct in joined {
            let quality = if direct {
                "connected directly (point-to-point)"
            } else {
                "connected through a relay"
            };
            self.system_message(Text::literal(format!("A friend joined: {quality}.")));
        }
        if !left.is_empty() {
            self.system_message(Text::literal("A friend left the world."));
        }
        if wrong && let Some(sharing) = self.internet_share.as_mut() {
            sharing.notice = Some("Someone tried an address that doesn't match.".to_owned());
        }
        if let Some(problem) = failure {
            self.system_message(Text::literal(format!(
                "Couldn't share on the internet: {problem}"
            )));
            self.internet_share_stop();
        }
    }

    /// The chat line: the sentence, then the address as a green link that
    /// copies the join code, with a hover saying so.
    fn internet_share_message(&self, address: &ShareAddress, code: Option<&str>) -> Text {
        let link = match code {
            Some(code) => copy_link(&address.label(), code),
            None => Text::literal(address.label()),
        };
        Text::literal("World open on the internet: ")
            .append(link)
            .append(Text::literal(" (click to copy the join code)"))
    }

    /// Copy the address's join code, and say so.
    pub(super) fn internet_share_copy(&mut self) {
        let Some(code) = self
            .internet_share
            .as_ref()
            .and_then(|s| s.code.clone())
        else {
            return;
        };
        use horizon_client::clipboard::Clipboard;
        self.clipboard.set(&code);
        if let Some(sharing) = self.internet_share.as_mut() {
            sharing.copied = Some(Instant::now());
        }
        // What the click does after the copy: the confirmation the player asked for.
        self.chat_line(internet_share_copied());
    }

    /// The folder this world keeps its share key in: beside the world's own
    /// files, so a world's backups carry the address with it.
    ///
    /// Falls back to the process's working folder when no world folder is
    /// known yet, which only happens before a world is open.
    fn internet_share_dir(&self) -> std::path::PathBuf {
        if self.world_root.as_os_str().is_empty() {
            std::path::PathBuf::from("saves")
        } else {
            self.world_root.clone()
        }
    }

    /// What `horizon-ctl internet ...` answers.
    pub(super) fn internet_share_control(
        &mut self,
        words: &[&str],
    ) -> Result<Option<serde_json::Value>> {
        use serde_json::json;
        if words.first() != Some(&"internet") {
            return Ok(None);
        }
        match words.get(1).copied() {
            Some("share") => {
                self.internet_share_start()?;
                Ok(Some(json!({ "ok": true, "lan_port": self.lan_port() })))
            }
            Some("stop") => {
                self.internet_share_stop();
                Ok(Some(json!({ "ok": true })))
            }
            Some("status") => {
                self.tick_internet_share();
                let state = self.internet_share.as_ref().map(|s| s.host.state());
                Ok(Some(json!({
                    "sharing": self.internet_share.is_some(),
                    "label": self.internet_share.as_ref()
                        .and_then(|s| s.address.as_ref())
                        .map(ShareAddress::label),
                    "code": self.internet_share.as_ref().and_then(|s| s.code.clone()),
                    "relay_connected": state.as_ref().is_some_and(|s| s.relay_connected),
                    "guests": state.as_ref().map_or(0, |s| s.guests),
                    "direct": self.internet_share.as_ref().map_or(0, |s| s.paths.0),
                    "relayed": self.internet_share.as_ref().map_or(0, |s| s.paths.1),
                    "lan_port": self.lan_port(),
                })))
            }
            _ => Err("internet share|stop|status".into()),
        }
    }

    /// The status line a screen shows: what the share is doing.
    pub(super) fn internet_share_status(&self) -> Option<String> {
        let sharing = self.internet_share.as_ref()?;
        let Some(address) = &sharing.address else {
            return Some("Looking for a route to the internet…".to_owned());
        };
        let state = sharing.host.state();
        let route = if state.relay_connected {
            "relay connected"
        } else {
            "no relay yet: point-to-point only"
        };
        let mut status = format!("{} ({route})", address.label());
        if state.guests > 0 {
            status.push_str(&format!(" — {} friend(s) here", state.guests));
        }
        if let Some(notice) = &sharing.notice {
            status.push(' ');
            status.push_str(notice);
        }
        Some(status)
    }
}

/// A green link whose click copies `code` and whose hover says so.
///
/// The text shown is the readable label; what it copies is the code, which
/// is what actually joins. Keeping them apart matters: a label is ten
/// symbols a player can compare at a glance, a code is 82 symbols.
pub fn copy_link(label: &str, code: &str) -> Text {
    Text::styled(
        label,
        Style {
            click: Some(ClickEvent::CopyToClipboard(code.to_owned())),
            hover: Some(std::sync::Arc::new(Text::literal(
                "Click to copy the join code",
            ))),
            insertion: Some(code.to_owned()),
            ..Style::color(GREEN)
        },
    )
}

/// The line a click adds once the address is copied.
pub fn internet_share_copied() -> Text {
    Text::literal("Address copied. Friends paste it into Direct Connection or the server list.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_is_a_green_link_that_copies_the_code() {
        let text = copy_link("abcde12345.friends.horizon.dev", "hzn1-AAAAA-BBBBB-CC");
        let span = text
            .spans
            .iter()
            .find(|s| s.style.click.is_some())
            .expect("the address is a link");
        assert_eq!(
            span.style.click,
            Some(ClickEvent::CopyToClipboard("hzn1-AAAAA-BBBBB-CC".into()))
        );
        assert_eq!(span.style.color, Some(GREEN));
        assert_eq!(
            span.style.hover.as_deref().map(Text::plain).as_deref(),
            Some("Click to copy the join code")
        );
        assert_eq!(text.plain(), "abcde12345.friends.horizon.dev");
    }

    #[test]
    fn the_copied_confirmation_names_where_to_paste() {
        let text = internet_share_copied();
        assert!(text.plain().starts_with("Address copied."));
        assert!(text.plain().contains("Direct Connection"));
    }
}
