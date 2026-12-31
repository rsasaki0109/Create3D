//! Create3D MCP server: JSON-RPC 2.0 over stdio, one message per line.
//!
//! Stdout carries protocol messages only; diagnostics go to stderr.

use std::io::{self, BufRead, Write};

fn main() -> io::Result<()> {
    create3d_mcp::explain_breakdowns();
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = create3d_mcp::reply(&line) {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
    Ok(())
}
