//! The world database: objects, their schema, and how they change.
//!
//! Built bottom-up, so items land here a phase or two before anything calls
//! them. The allow below keeps the tree warning-free in the meantime; remove it
//! once the command layer (phase 2) consumes this API, and let real dead code
//! start showing again.
#![allow(dead_code)]

pub mod attr;
pub mod bootstrap;
pub mod grid;
pub mod object;
pub mod password;
pub mod world;
