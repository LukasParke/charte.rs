//! Command implementations. Each module owns one CLI subcommand and is the
//! single place that command's logic may live.

pub mod census;
pub mod check;
pub mod compare;
pub mod context_pack;
pub mod coverage;
pub mod diff;
pub mod examples;
pub mod ingest;
pub mod ledger;
pub mod lint;
pub mod mcp;
pub mod sdk;
pub mod serve;

use serde::Serialize;

/// Process exit semantics for a command: most commands print results and exit
/// 0; gate-style commands (`diff`, `coverage`, `lint`, `check`) return
/// `Fail` when their quality bar is not met so CI can enforce them.
#[derive(Debug)]
pub enum Outcome {
    Ok,
    Fail(u32),
}

impl Outcome {
    pub fn code(self) -> i32 {
        match self {
            Outcome::Ok => 0,
            Outcome::Fail(code) => code as i32,
        }
    }
}

/// Shared JSON printing helper: pretty + trailing newline.
pub fn print_json<T: Serialize>(value: &T) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    println!("{text}");
    Ok(())
}
