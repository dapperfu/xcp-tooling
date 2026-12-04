//! `xcp-a2l --map app.map --elf app.elf --sym app.sym --out app.a2l`
//!
//! An existing `--a2l` file is parsed on its own, or used to keep descriptions
//! when a map or ELF is also passed.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use xcp_a2l::load_paths;

fn main() -> ExitCode {
    let mut map = None;
    let mut elf = None;
    let mut sym = None;
    let mut a2l = None;
    let mut out = None;
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let val = args.get(i + 1).cloned();
        match flag {
            "--map" => map = val.map(PathBuf::from),
            "--elf" => elf = val.map(PathBuf::from),
            "--sym" => sym = val.map(PathBuf::from),
            "--a2l" => a2l = val.map(PathBuf::from),
            "--out" | "-o" => out = val,
            "-h" | "--help" => {
                eprintln!("xcp-a2l --map app.map --elf app.elf --sym app.sym --a2l in.a2l --out app.a2l");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument {other}");
                return ExitCode::from(2);
            }
        }
        i += 2;
    }
    match load_paths(map.as_deref(), elf.as_deref(), sym.as_deref(), a2l.as_deref()) {
        Ok(module) => {
            let text = module.write();
            if let Some(path) = out {
                if let Err(e) = fs::write(&path, text) {
                    eprintln!("{e}");
                    return ExitCode::from(1);
                }
            } else {
                print!("{text}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}
