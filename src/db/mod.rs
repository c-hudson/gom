//! The world database: objects, their schema, and how they change.
//! Built bottom-up, so items land here before anything calls them. The allow
//! below keeps the tree warning-free until step 2.5 wires the telnet listener to
//! the dispatcher, at which point most of this becomes live — remove it then and
//! let real dead code start showing again.
#![allow(dead_code)]

//!
pub mod attr;
pub mod bootstrap;
pub mod grid;
pub mod object;
pub mod password;
pub mod world;
