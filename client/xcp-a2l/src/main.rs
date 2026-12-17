//! `xcp-a2l --elf app.elf --map app.map --out app.a2l`
//!
//! The ELF gives addresses, DWARF types and the `XCP_MEAS` / `XCP_CAL` records.
//! The map gives the memory regions and is checked against the ELF, so a stale
//! file fails the run. `--sym` takes an `nm -S` listing for the same check.
//! `--all` lists every variable with debug info, not only the annotated ones.
//! An existing `--a2l` is parsed on its own, or keeps its descriptions,
//! conversions and limits when a map or ELF is also passed.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use xcp_a2l::{Options, generate};

fn main() -> ExitCode {
    let mut map = None;
    let mut elf = None;
    let mut sym = None;
    let mut a2l = None;
    let mut out = None;
    let mut all = false;
    let mut quiet = false;
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let val = args.get(i + 1).cloned();
        let missing = val.is_none();
        match flag {
            "--all" | "--quiet" | "-q" => {
                if flag == "--all" {
                    all = true;
                } else {
                    quiet = true;
                }
                i += 1;
                continue;
            }
            "--map" => map = val.map(PathBuf::from),
            "--elf" => elf = val.map(PathBuf::from),
            "--sym" => sym = val.map(PathBuf::from),
            "--a2l" => a2l = val.map(PathBuf::from),
            "--out" | "-o" => out = val,
            "-h" | "--help" => {
                println!(
                    "Usage: xcp-a2l --elf app.elf [options]

Options:
  --elf <file>      ELF with DWARF debug info to read variables from
  --map <file>      linker map file to cross-check addresses
  --sym <file>      `nm -S` listing to cross-check addresses
  --a2l <file>      existing A2L to parse or keep descriptions from
  --all             list every variable with debug info, not only annotated ones
  -q, --quiet       suppress progress output
  -o, --out <file>  write the A2L here (default: stdout)
  -h, --help        show this help"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument {other}");
                return ExitCode::from(2);
            }
        }
        if missing {
            eprintln!("{flag} needs a value");
            return ExitCode::from(2);
        }
        i += 2;
    }
    let opts = Options {
        map: map.as_deref(),
        elf: elf.as_deref(),
        sym: sym.as_deref(),
        a2l: a2l.as_deref(),
        all,
    };
    match generate(&opts) {
        Ok(generated) => {
            let module = generated.module;
            if !quiet {
                for w in &generated.warnings {
                    eprintln!("warning: {w}");
                }
                eprintln!(
                    "{} measurements, {} characteristics, {} events",
                    module.measurements.len(),
                    module.characteristics.len(),
                    module.events.len()
                );
            }
            let text = module.write();
            if let Some(path) = out {
                if let Err(e) = fs::write(&path, text) {
                    eprintln!("{path}: {e}");
                    return ExitCode::from(1);
                }
            } else {
                print!("{text}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}
