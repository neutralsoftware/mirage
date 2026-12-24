//! Prints what the engine finds: `dump <binary> [function...]`.
//!
//! `RAW=1` skips the study of the whole program, `TYPES=1` prints the types and `FAILURES=1` the
//! functions that cannot be decompiled.
//! `STRINGS=1` prints the strings instead, `LISTING=1` adds the instructions with their references and `GRAPH=1` draws the flow graph.

use std::path::Path;
use std::time::{Duration, Instant};

use mirage_core::{AnalysisEngine, FunctionOrigin};
use mirage_ghidra::GhidraEngine;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: dump <binary> [function...]");
    let wanted: Vec<String> = args.collect();
    let mut engine = GhidraEngine::new();
    if path == "processors" {
        for p in engine.processors() {
            println!("{:<44} {}", p.id, p.description);
        }
        return;
    }
    let start = Instant::now();
    engine.load_binary(Path::new(&path)).unwrap();
    let loading = start.elapsed();
    let info = engine.binary_info().unwrap();
    if std::env::var_os("RAW").is_none() {
        let start = Instant::now();
        let progress = engine.settle(Duration::from_secs(600)).unwrap();
        println!(
            "studied {} functions in {:?}",
            progress.done,
            start.elapsed()
        );
    }
    let functions = engine.functions().unwrap();
    println!(
        "{:?} {:?} {} | {} functions, {} unnamed | {} xrefs, {} strings, {} imports, {} types | {:?} | {loading:?}",
        info.format,
        info.arch,
        info.language_id,
        functions.len(),
        functions.iter().filter(|f| f.is_auto_named()).count(),
        engine.xrefs().unwrap().len(),
        engine.strings().unwrap().len(),
        engine.imports().unwrap().len(),
        engine.types().unwrap().types.len(),
        info.debug_info,
    );
    if std::env::var_os("STRINGS").is_some() {
        let xrefs = engine.xrefs().unwrap();
        for s in engine.strings().unwrap().iter() {
            let from: Vec<String> = xrefs
                .to_range(s.address, s.address + s.size)
                .iter()
                .map(|x| format!("{:x}->{:x}", x.from, x.to))
                .collect();
            println!("{:#x} {:?} {}", s.address, s.text, from.join(" "));
        }
        return;
    }
    if std::env::var_os("TYPES").is_some() {
        for def in engine.types().unwrap().types.values() {
            println!("{}\n", def.definition());
        }
    }
    if std::env::var_os("FAILURES").is_some() {
        let own = functions
            .iter()
            .filter(|f| f.origin != FunctionOrigin::ImportStub);
        let (mut count, mut failed) = (0, 0);
        for f in own {
            count += 1;
            if let Err(problem) = engine.decompile(f.address) {
                failed += 1;
                println!("{problem} {}", f.name);
            }
        }
        println!("{failed} of {count} functions cannot be read");
        return;
    }
    if wanted.is_empty() {
        for f in functions.iter().take(60) {
            println!(
                "{:#x} {:>6} {:?} {} {}",
                f.address,
                f.size_hint.unwrap_or(0),
                f.origin,
                f.signature.as_deref().unwrap_or(&f.name),
                f.hint.as_deref().unwrap_or(""),
            );
        }
    }
    for name in wanted {
        let Some(f) = functions
            .iter()
            .find(|f| f.name == name || format!("{:x}", f.address) == name)
        else {
            println!("no function {name}");
            continue;
        };
        let start = Instant::now();
        match engine.decompile_function(f.address) {
            Ok(code) => {
                println!(
                    "// {name} in {:?}, {:?}",
                    start.elapsed(),
                    engine.source_location(f.address)
                );
                println!("{}", code.text());
                if std::env::var_os("LISTING").is_some() {
                    let xrefs = engine.xrefs().unwrap();
                    for i in engine.disassemble(f.address, 4096).unwrap() {
                        let to: Vec<String> = xrefs
                            .from_range(i.address, i.address + 1)
                            .iter()
                            .map(|x| format!("{:?} {:x}", x.kind, x.to))
                            .collect();
                        let to = to.join(", ");
                        println!("{:x}  {:<8} {:<30} {to}", i.address, i.mnemonic, i.operands);
                    }
                }
                if std::env::var_os("GRAPH").is_some() {
                    let listing = engine.disassemble(f.address, 4096).unwrap();
                    let flow = mirage_core::FlowGraph::build(&listing);
                    let line = |i: &mirage_core::Instruction| {
                        format!("{:x}  {:<6} {}", i.address, i.mnemonic, i.operands)
                    };
                    let texts: Vec<Vec<String>> = flow
                        .blocks
                        .iter()
                        .map(|b| listing[b.instructions.clone()].iter().map(line).collect())
                        .collect();
                    let edges: Vec<_> = flow
                        .blocks
                        .iter()
                        .enumerate()
                        .flat_map(|(n, b)| {
                            b.successors.iter().map(move |&(to, kind)| (n, to, kind))
                        })
                        .collect();
                    let start = Instant::now();
                    let graph = mirage_core::TextGraph::draw(&texts, &edges);
                    println!("{graph}// {} blocks in {:?}", texts.len(), start.elapsed());
                }
                for local in &code.locals {
                    println!("//   {} : {} [{}]", local.name, local.ty, local.storage);
                }
            }
            Err(err) => println!("{name}: {err}"),
        }
    }
}
