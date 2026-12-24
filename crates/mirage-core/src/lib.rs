//! Core domain types, `AnalysisEngine` trait, SQLite project DB / append-only `EditLog`,
//! and deterministic ABI/type-guessing heuristics for Mirage.

pub mod catalog;
pub mod cparse;
pub mod ctypes;
pub mod cxx;
pub mod db;
pub mod engine;
pub mod error;
pub mod flow;
pub mod heuristics;
pub mod libs;
mod pattern;
mod program;
pub mod search;
pub mod textgraph;
pub mod types;

pub use ctypes::{CType, DataModel, Field, FuncSig, Param, TypeDef, TypeKind, TypeLibrary};
pub use db::{
    EditEntry, EditKind, EditSource, EditStatus, NewEdit, ProjectAnnotations, ProjectDb,
    RecoveredType, apply_patches,
};
pub use engine::AnalysisEngine;
pub use error::{CoreError, CoreResult};
pub use flow::{Block, EdgeKind, Flow, FlowGraph};
pub use heuristics::{
    HeuristicKind, HeuristicReport, InferredOverlay, analyze_function_heuristics,
    infer_calling_convention,
};
pub use pattern::{Pattern, hex};
pub use program::{
    CodeLine, CodeToken, DataSymbol, Decompilation, ExportInfo, ImportInfo, LoadOptions, LocalVar,
    ProcessorInfo, Progress, SourceLocation, StringInfo, TextEncoding, TokenKind, Xref, XrefKind,
    XrefTable,
};
pub use textgraph::{Branch, Ink, TextGraph, call_tree};
pub use types::{
    Address, ArchKind, BinaryFormat, BinaryInfo, CallEdge, CallGraph, CallingConventionHint,
    FunctionInfo, FunctionOrigin, Instruction, SectionInfo, is_auto_name, sha256_hex,
};
