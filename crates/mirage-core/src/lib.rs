//! Core domain types, `AnalysisEngine` trait, SQLite project DB / append-only `EditLog`,
//! and deterministic ABI/type-guessing heuristics for Mirage.

pub mod cparse;
pub mod ctypes;
pub mod db;
pub mod engine;
pub mod error;
pub mod heuristics;
pub mod libs;
pub mod types;

pub use db::{
    EditEntry, EditKind, EditSource, EditStatus, NewEdit, ProjectAnnotations, ProjectDb,
    RecoveredType,
};
pub use engine::AnalysisEngine;
pub use error::{CoreError, CoreResult};
pub use heuristics::{
    HeuristicKind, HeuristicReport, InferredOverlay, analyze_function_heuristics,
    infer_calling_convention,
};
pub use types::{
    Address, ArchKind, BinaryFormat, BinaryInfo, CallEdge, CallGraph, CallingConventionHint,
    FunctionInfo, FunctionOrigin, Instruction, SectionInfo, sha256_hex,
};
