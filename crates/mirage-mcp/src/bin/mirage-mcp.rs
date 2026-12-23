fn main() -> anyhow::Result<()> {
    let engine = Box::new(mirage_ghidra::GhidraEngine::new());
    mirage_mcp::cli::run(std::env::args().skip(1), engine)
}
