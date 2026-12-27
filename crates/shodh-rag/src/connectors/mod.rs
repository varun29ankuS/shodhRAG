//! Connectors: Shodh working inside other tools. Each connector is its own module; the app
//! wires it to its settings, secrets and the Connectors view.

pub mod calendar;
pub mod delivery;
pub mod drive;
pub mod email;
pub mod github;
pub mod outside;
pub mod slack;
pub mod tally;
pub mod telegram;
pub mod zotero;
