//! Mirage adapter over the pure-Rust `ghidra-decompiler` crate and `object` metadata parser.
//!
//! `image` reads what the file declares, `scan` what the code reveals, and `debug` what the
//! compiler recorded. `engine` combines them and tells `backend` before anything is decompiled.

mod backend;
mod cplus;
mod debug;
mod demangle;
mod disasm;
mod dwarf;
mod engine;
mod firmware;
mod format;
mod golang;
mod image;
mod lift;
mod link;
mod markup;
mod pdb;
mod processor;
mod prologue;
mod scan;
mod signature;
mod strings;
mod sweep;

pub use engine::GhidraEngine;
