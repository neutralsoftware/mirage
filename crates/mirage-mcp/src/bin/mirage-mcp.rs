use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};
use mirage_core::{AnalysisEngine, ProjectDb};
use mirage_ghidra::GhidraEngine;
use mirage_mcp::McpServer;

fn parse_args() -> anyhow::Result<(PathBuf, PathBuf)> {
    let mut args = std::env::args().skip(1);
    let mut binary: Option<PathBuf> = None;
    let mut db: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--binary" => {
                let path = args
                    .next()
                    .context("expected path after --binary")?;
                binary = Some(PathBuf::from(path));
            }
            "--db" => {
                let path = args.next().context("expected path after --db")?;
                db = Some(PathBuf::from(path));
            }
            "--help" | "-h" => {
                eprintln!("usage: mirage-mcp --binary <path> [--db <path>]");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }

    let binary_path = binary.context("missing required --binary <path>")?;
    let db_path = db.unwrap_or_else(|| {
        let mut p = binary_path.as_os_str().to_os_string();
        p.push(".mirage.sqlite");
        PathBuf::from(p)
    });
    Ok((binary_path, db_path))
}

fn main() -> anyhow::Result<()> {
    let (binary_path, db_path) = parse_args()?;
    let mut engine = GhidraEngine::new();
    engine
        .load_binary(&binary_path)
        .with_context(|| format!("failed to load binary '{}'", binary_path.display()))?;
    let db = ProjectDb::open(&db_path)
        .with_context(|| format!("failed to open project db '{}'", db_path.display()))?;

    let server = McpServer::new(Arc::new(engine), Arc::new(Mutex::new(db)));
    let stdin = io::stdin();
    let stdout = io::stdout();
    server.serve_stdio(stdin.lock(), stdout.lock())
}
