// game-module-cfg: not(feature = "internet-share")
// game-module-name: internet_share
//! "Share on the internet" left out of the build (the `internet-share`
//! feature off): no world is shared over iroh, and the calls the game makes
//! are no-ops. game/network/internet_share.rs is the real one.
//!
//! A build with `friends` off as well makes none of these calls: Play with
//! Friends' screen is what offers the button, so the stubs it would reach are
//! allowed to go unused there.
#![allow(dead_code)]
use super::Game;
use horizon_client::Result;

impl Game<'_> {
    pub(super) fn internet_share_start(&mut self) -> Result<()> {
        Err("this build can't share a world on the internet (the `internet-share` feature)".into())
    }

    pub(super) fn internet_share_stop(&mut self) {}

    pub(super) fn internet_share_lan_closed(&mut self) {}

    pub(super) fn tick_internet_share(&mut self) {}

    pub(super) fn internet_share_copy(&mut self) {}

    pub(super) fn internet_share_status(&self) -> Option<String> {
        None
    }

    /// `horizon-ctl internet ...`.
    pub(super) fn internet_share_control(
        &mut self,
        words: &[&str],
    ) -> Result<Option<serde_json::Value>> {
        if words.first() != Some(&"internet") {
            return Ok(None);
        }
        Err("this build can't share a world on the internet (the `internet-share` feature)".into())
    }
}
