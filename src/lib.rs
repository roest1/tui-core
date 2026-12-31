//! A terminal UI core: an animated reticle, nvim navigation, a redraw loop.
//!
//! Each app on it is its OWN binary and its own command, sharing this crate
//! rather than becoming modes of one program. The nav contract is the thing
//! worth sharing; the screens have nothing else in common.

pub mod app;
pub mod canvas;
mod columns;
mod command;
mod dock;
mod edge;
pub mod filter;
mod footer;
mod glide;
mod grid;
pub mod host;
pub mod image;
mod menu;
pub mod nav;
pub mod probe;
mod pty_modal;
pub mod reticle;
pub mod screen;
pub mod term;
mod textbox;
mod tiles;
pub mod width;

use std::sync::{LazyLock, OnceLock};

static TERM_INFO: OnceLock<probe::TermInfo> = OnceLock::new();
static UNPROBED: LazyLock<probe::TermInfo> = LazyLock::new(probe::TermInfo::default);

/// What the terminal said about itself — cell size, foreground, background,
/// palette. Probed once by `app::run`; defaults until then.
///
/// A global rather than an argument threaded through every `pane()` because it
/// is a property of the process's terminal, not of any screen, and it cannot
/// change while the program runs.
///
/// Asking before the probe has run answers with the defaults WITHOUT keeping
/// them, so an early caller cannot make the probe's answer unstorable.
pub fn term_info() -> &'static probe::TermInfo {
    TERM_INFO.get().unwrap_or(&UNPROBED)
}

pub(crate) fn set_term_info(info: probe::TermInfo) {
    let _ = TERM_INFO.set(info);
}

pub use canvas::{Canvas, Paint};
pub use command::CommandLine;
pub use edge::pill;
pub use host::Host;
pub use nav::Action;
pub use screen::{
    Card, Chrome, Column, Dock, DockEdit, DockEvent, Flow, FooterItem, Header, HeaderItem, Image,
    Offer, Offers, Pane, Row, Screen, Split, Tabs, Tick,
};
