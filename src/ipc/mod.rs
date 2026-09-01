//! What the gate and the world say to each other.
//!
//! GOM runs as two processes so that one of them can be replaced while people
//! are connected. The **gate** holds the sockets — TCP, TLS, the protocol mux,
//! and the cookies that get a browser back in. The **world** holds everything
//! else, and is the half `@restart` throws away and builds again.
//!
//! The split is possible at all because the boundary was already here. A
//! connection has only ever been sent [`Wire`], and a browser has only ever
//! sent [`ClientMessage`]; this module gives those two a name on the wire and
//! adds the few frames a restart needs on top. Nothing new was invented for
//! the protocol, which is the main reason to believe it fits.
//!
//! Two flavours travel over one socket:
//!
//! * **Streaming**, the hot path — a line typed, a room pushed. Tagged with a
//!   session id, and never answered directly.
//! * **Request and response**, for the handful of things HTTP needs the world
//!   for: checking a password, serving a picture. Tagged with a call id, and
//!   always answered, including when the answer is "the world is away".

// Nothing speaks this yet. The gate is extracted in 17.3 and every name below
// gains a caller then; until it exists there is no honest way to use them, and
// landing the protocol on its own is what makes that step reviewable.
#![allow(dead_code)]

pub mod frame;
pub mod link;
pub mod protocol;
