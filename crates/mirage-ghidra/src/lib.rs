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
mod idioms;
mod image;
mod learn;
mod lift;
mod link;
mod markup;
mod names;
mod objc;
mod pdb;
mod processor;
mod prologue;
mod scan;
mod shapes;
mod signature;
mod strings;
mod study;
mod sweep;
mod swift;

pub use engine::GhidraEngine;
