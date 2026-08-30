//! GOMTalk: the world's own language.
//!
//! Built from the bottom up — lexer, parser, compiler, VM — so each layer is
//! finished and tested before the one above it exists. The allow below keeps
//! the tree quiet until step 6.6 attaches scripts to objects and the whole
//! stack becomes reachable from a command; remove it then.
#![allow(dead_code)]

pub mod ast;
pub mod bytecode;
pub mod compiler;
pub mod host;
pub mod lexer;
pub mod net;
pub mod parser;
pub mod sched;
pub mod script;
pub mod value;
pub mod vm;
