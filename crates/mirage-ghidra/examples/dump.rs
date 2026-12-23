//! Prints what the engine finds: `dump <binary> [function...]`.

use std::path::Path;
use std::time::Instant;

use mirage_core::AnalysisEngine;
use mirage_ghidra::GhidraEngine;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: dump <binary> [function...]");
    let wanted: Vec<String> = args.collect();
    let mut engine = GhidraEngine::new();
    let start = Instant::now();
    engine.load_binary(Path::new(&path)).unwrap();
    let loading = start.elapsed();
    let info = engine.binary_info().unwrap();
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
