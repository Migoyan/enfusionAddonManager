//! Core of the Enfusion Addon Manager: discovery, comparison and update of
//! the Arma Enfusion Workbench addons.
//!
//! This library is shared by the two programs of the package: the `ram`
//! command-line tool and the `ram-gui` window.

pub mod addon;
pub mod config;
pub mod fsutil;
pub mod sync;
