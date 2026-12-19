//! `xcp-a2l --elf app.elf --map app.map --out app.a2l`
//!
//! The ELF gives addresses, DWARF types and the `XCP_MEAS` / `XCP_CAL` records.
//! The map gives the memory regions and is checked against the ELF, so a stale
//! file fails the run. `--sym` takes an `nm -S` listing for the same check.
//! `--all` lists every variable with debug info, not only the annotated ones.
//! An existing `--a2l` is parsed on its own, or keeps its descriptions,
//! conversions and limits when a map or ELF is also passed.
//!
//! With no input flags, `xcp-a2l [dir]` scans `dir` (default `.`) for one
//! `*.elf` and uses the `.map`, `.sys` (`nm -S` listing) and `.a2l` files of
//! the same stem, writing `<stem>.a2l` there.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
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
    let mut dir: Option<PathBuf> = None;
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
       xcp-a2l [dir]     scan dir (default .) for <name>.elf, .map, .sys
                         and write <name>.a2l there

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
            other if !other.starts_with('-') && dir.is_none() => {
                dir = Some(PathBuf::from(other));
                i += 1;
                continue;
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
    if map.is_none() && elf.is_none() && sym.is_none() && a2l.is_none() {
        let dir = dir.unwrap_or_else(|| PathBuf::from("."));
        match scan(&dir) {
            Ok(found) => {
                if !quiet {
                    eprintln!("using {}", found.elf.display());
                }
                elf = Some(found.elf);
                map = found.map;
                sym = found.sym;
                a2l = found.a2l;
                if out.is_none() {
                    out = Some(found.out.to_string_lossy().into_owned());
                }
            }
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        }
    } else if let Some(d) = dir {
        eprintln!("unknown argument {}", d.display());
        return ExitCode::from(2);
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

struct Found {
    elf: PathBuf,
    map: Option<PathBuf>,
    sym: Option<PathBuf>,
    a2l: Option<PathBuf>,
    out: PathBuf,
}

/// Find the single `*.elf` in `dir` and its same-stem companions.
fn scan(dir: &Path) -> Result<Found, String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut elfs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "elf"))
        .collect();
    elfs.sort();
    let elf = match elfs.len() {
        0 => return Err(format!("no .elf file in {}", dir.display())),
        1 => elfs.remove(0),
        _ => {
            let names: Vec<String> = elfs.iter().map(|p| p.display().to_string()).collect();
            return Err(format!(
                "several .elf files in {}: {}; pass --elf",
                dir.display(),
                names.join(", ")
            ));
        }
    };
    let with = |ext: &str| Some(elf.with_extension(ext)).filter(|p| p.is_file());
    Ok(Found {
        map: with("map"),
        sym: with("sys"),
        a2l: with("a2l"),
        out: elf.with_extension("a2l"),
        elf,
    })
}
