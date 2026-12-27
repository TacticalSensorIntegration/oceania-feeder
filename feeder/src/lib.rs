//! oceania-feeder: sends what a receiver hears to the feed server, and links the receiver to an
//! account (`oceania-feeder link`).
//!
//! - Beast and MLAT streams go from 127.0.0.1 over TLS WebSockets ([`tunnel`]; [`mlat`] is the
//!   MLAT client itself).
//! - AIS, DJI DroneID and Remote ID are posted over HTTPS ([`post`], from [`ais`], [`drones`]
//!   and [`rid`]); [`aero`] reads a serial aircraft receiver for readsb.
//! - [`link_api`] and [`map`] are small local HTTP servers: linking from a page, and the map.
//! - On Windows it is also the two services ([`feeder`], [`supervise`], `winsvc`) and the tray
//!   icon ([`tray`]).
//!
//! The feeder token is a secret: it travels only in the `Authorization` header of a verified TLS
//! connection to the configured server, and is never written to the log, the status file, an
//! error message or a panic message ([`log::redact`] is the last line of defence).
//!
//! No `unsafe` code, with two exceptions, C APIs of Windows with no safe binding: reading its Wi-Fi
//! network list for Remote ID beacons (`rid::win`), and being a service (`winsvc`).
#![deny(unsafe_code)]

pub mod aero;
pub mod ais;
pub mod around;
pub mod backoff;
pub mod config;
pub mod drones;
pub mod feeder;
mod http;
pub mod link;
pub mod link_api;
pub mod log;
pub mod map;
pub mod mlat;
pub mod post;
pub mod rid;
pub mod status;
pub mod supervise;
pub mod tls;
pub mod tray;
pub mod tunnel;
#[cfg(windows)]
pub mod winsvc;

/// `oceania-feeder/<version>`, sent with every request.
pub const USER_AGENT: &str = concat!("oceania-feeder/", env!("CARGO_PKG_VERSION"));
