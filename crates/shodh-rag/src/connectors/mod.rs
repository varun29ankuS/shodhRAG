//! Connectors: Shodh working inside other tools. Each connector is its own module; the app
//! wires it to its settings, secrets and the Connectors view.

pub mod delivery;
pub mod email;
pub mod github;
pub mod slack;
pub mod telegram;
