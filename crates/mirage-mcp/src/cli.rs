//! The command line of the server, which is a program of its own and a part of the app.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};
use mirage_core::{AnalysisEngine, CoreError, LoadOptions, ProjectDb, sha256_hex};

use crate::McpServer;

const USAGE: &str = "usage: mirage-mcp --binary <path> [options]

  --db <path>           project database (default: <binary>.mirage.sqlite)
  --processor <id>      read raw bytes as this processor, such as ARM:LE:32:Cortex:default
  --base <address>      address of the first raw byte (default: 0)
  --signatures <folder> library signatures made by Mirage
  --processors          list every processor and exit";

struct Args {
    binary: PathBuf,
    db: PathBuf,
    /// Without any, the program is read the way it was in the app.
    options: Option<LoadOptions>,
    signatures: Option<PathBuf>,
}

fn parse_args(
    mut args: impl Iterator<Item = String>,
    engine: &dyn AnalysisEngine,
) -> anyhow::Result<Args> {
    let mut binary: Option<PathBuf> = None;
    let mut db: Option<PathBuf> = None;
    let mut signatures = None;
    let mut options: Option<LoadOptions> = None;

    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .with_context(|| format!("expected a value after {arg}"))
        };
        match arg.as_str() {
            "--binary" => binary = Some(value()?.into()),
            "--db" => db = Some(value()?.into()),
            "--signatures" => signatures = Some(value()?.into()),
            "--processor" => options.get_or_insert_default().processor = Some(value()?),
            "--base" => {
                let text = value()?;
                let digits = text.strip_prefix("0x").unwrap_or(&text);
                options.get_or_insert_default().base = u64::from_str_radix(digits, 16)
                    .with_context(|| format!("{text} is not a hexadecimal address"))?;
            }
            "--processors" => {
                for processor in engine.processors() {
                    println!("{:<45}{}", processor.id, processor.description);
                }
                std::process::exit(0);
            }
            "--help" | "-h" => {
                eprintln!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }

    let binary = binary.context("missing required --binary <path>")?;
    let db = db.unwrap_or_else(|| {
        let mut p = binary.as_os_str().to_os_string();
        p.push(".mirage.sqlite");
        PathBuf::from(p)
    });
    Ok(Args {
        binary,
        db,
        options,
        signatures,
    })
}

fn saved_options(db: &ProjectDb, binary: &Path) -> anyhow::Result<LoadOptions> {
    Ok(db.load_options(&sha256_hex(&std::fs::read(binary)?))?)
}

/// Serves one program on standard input and output until the client hangs up.
pub fn run(
    args: impl Iterator<Item = String>,
    mut engine: Box<dyn AnalysisEngine>,
) -> anyhow::Result<()> {
    let args = parse_args(args, engine.as_ref())?;
    let binary = args.binary.display();
    if !args.binary.is_file() {
        bail!("there is no file '{binary}'");
    }
    let db = ProjectDb::open(&args.db)
        .with_context(|| format!("failed to open project db '{}'", args.db.display()))?;
    let options = match args.options {
        Some(options) => options,
        None => saved_options(&db, &args.binary)?,
    };
    if let Some(folder) = &args.signatures {
        engine.use_signatures(folder);
    }
    match engine.load_with(&args.binary, &options) {
        Err(CoreError::UnknownFormat { .. }) => {
            bail!(
                "'{binary}' does not say what it is. Choose a --processor; --processors lists them"
            )
        }
        result => result.with_context(|| format!("failed to load binary '{binary}'"))?,
    }
    let hash = engine.binary_info().map(|info| info.binary_hash.clone());
    if let Some(symbols) = db.setting::<PathBuf>(&hash.unwrap_or_default(), "symbols")? {
        // The file may be gone by now, and the program is still worth a look without it.
        if let Err(err) = engine.load_debug_info(&symbols) {
            eprintln!("could not read {}: {err}", symbols.display());
        }
    }

    let server = McpServer::new(Arc::from(engine), Arc::new(Mutex::new(db)));
    let stdin = io::stdin();
    let stdout = io::stdout();
    server.serve_stdio(stdin.lock(), stdout.lock())
}
