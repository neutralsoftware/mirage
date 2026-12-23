//! `ghidra-decompiler` adapter implementing `mirage_core::AnalysisEngine`.

mod disasm;
mod engine;
mod metadata;

pub use engine::GhidraEngine;
