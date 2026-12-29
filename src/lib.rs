//! Core of the Enfusion Addon Manager: discovery, comparison, update,
//! installation and removal of the Arma Enfusion Workbench addons.
//!
//! This library is shared by the two programs of the package: the `eam`
//! command-line tool and the `eam-gui` window.

pub mod addon;
pub mod config;
pub mod deps;
pub mod fsutil;
pub mod sync;
