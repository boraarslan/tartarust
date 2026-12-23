//! The Naga V3 Pro. All of this was recorded with firmware 1.00.09, see
//! `docs/research/12-naga-v3-pro-handshake.md`.

use serde::{Deserialize, Serialize};

/// What is fitted to the side of the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidePlate {
    None,
    Two,
    Six,
    Twelve,
}
