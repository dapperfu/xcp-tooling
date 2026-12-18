//! Build `fixture.c` with the host compiler, run it, and compare every address,
//! size and bit mask in the generated A2L with what the program printed.
//! Skipped when no C compiler can link a non-PIE host program.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use xcp_a2l::{Module, Options, generate};

struct Built {
    elf: PathBuf,
    map: PathBuf,
}

/// `swapped` reverses the objects on the link line to move every variable.
fn build(name: &str, extra: &[&str], swapped: bool) -> Option<Built> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let elf = out.join(format!("{name}.elf"));
    let map = out.join(format!("{name}.map"));
    let mut sources = [here.join("tests/fixture.c"), here.join("tests/fixture_b.c")];
    if swapped {
        sources.reverse();
    }
    let status = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()))
        .args(["-g", "-fno-pie", "-no-pie"])
        .args(extra)
        .arg("-I")
        .arg(here.join("../../server-reference/c/src"))
        .args(&sources)
        .arg(format!("-Wl,-Map,{}", map.display()))
        .arg("-o")
        .arg(&elf)
        .status()
        .ok()?;
    status.success().then_some(Built { elf, map })
}

struct Object {
    address: u64,
    length: usize,
    bit_mask: Option<u64>,
}

fn objects(module: &Module) -> HashMap<String, Object> {
    let m = module.measurements.iter().map(|m| {
        (
            m.name.clone(),
            Object {
                address: m.address,
                length: m.length,
                bit_mask: m.bit_mask,
            },
        )
    });
    let c = module.characteristics.iter().map(|c| {
        (
            c.name.clone(),
            Object {
                address: c.address,
                length: c.length,
                bit_mask: c.bit_mask,
            },
        )
    });
    m.chain(c).collect()
}

fn check(name: &str, extra: &[&str]) {
    let Some(built) = build(name, extra, false) else {
        eprintln!("no usable C compiler, skipped");
        return;
    };
    let generated = generate(&Options {
        elf: Some(&built.elf),
        map: Some(&built.map),
        ..Options::default()
    })
    .unwrap();
    // What comes out must also read back.
    let module = Module::parse(&generated.module.write()).unwrap();
    let got = objects(&module);

    let run = Command::new(&built.elf).output().unwrap();
    let mut rows = 0;
    let mut events = 0;
    for line in String::from_utf8(run.stdout).unwrap().lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        if t[0] == "event" {
            // Channels follow the slave: first use in the xcp_symbols section.
            let event = module
                .events
                .iter()
                .find(|e| e.name == t[1])
                .unwrap_or_else(|| panic!("{name}: event {} missing", t[1]));
            assert_eq!(
                event.channel,
                t[2].parse::<u16>().unwrap(),
                "{name}: channel of {}",
                t[1]
            );
            events += 1;
            continue;
        }
        if t[0] == "mask" {
            assert_eq!(
                got[t[1]].bit_mask,
                Some(t[2].parse().unwrap()),
                "{name}: bit mask of {}",
                t[1]
            );
            continue;
        }
        // The two statics named fx_static are told apart by source file.
        let key = if t[0] == "fx_static" {
            "fixture.fx_static"
        } else {
            t[0]
        };
        let object = got
            .get(key)
            .unwrap_or_else(|| panic!("{name}: {key} missing from the A2L"));
        assert_eq!(
            object.address,
            t[1].parse::<u64>().unwrap(),
            "{name}: address of {key}"
        );
        assert_eq!(
            object.length,
            t[2].parse::<usize>().unwrap(),
            "{name}: size of {key}"
        );
        rows += 1;
    }
    assert_eq!(rows, 24);
    assert_eq!((events, module.events.len()), (3, 3));
    assert_eq!(
        got.len(),
        rows,
        "{name}: only annotated variables are listed"
    );

    let m = &generated.module;
    assert!(m.characteristic("fx_gain").is_some() && m.characteristic("fx_pid.kp").is_some());
    assert!(m.measurement("fx_counter").is_some());
    assert_eq!(m.measurement("fx_matrix").unwrap().dims, [2, 3]);
    assert_eq!(m.measurement("fx_matrix").unwrap().datatype, "SBYTE");
    assert_eq!(m.measurement("fx_sign").unwrap().datatype, "SLONG");
    assert_eq!(m.measurement("fx_flag").unwrap().upper, 1.0);
    assert_eq!(m.characteristic("fx_table").unwrap().kind, "VAL_BLK");
    assert_eq!(m.characteristic("fx_pid.gear").unwrap().upper, 7.0);
    assert_eq!(module.measurement("fx_slow").unwrap().event, "100ms");
    let table = m.vtabs.iter().find(|v| v.name == "VT_mode_t_").unwrap();
    assert_eq!(
        table.pairs,
        [
            (0, "MODE_OFF".to_string()),
            (1, "MODE_RUN".to_string()),
            (7, "MODE_FAULT".to_string())
        ]
    );
    assert_eq!(
        m.vtabs.iter().find(|v| v.name == "VT_sign").unwrap().pairs[0],
        (-2, "NEG".to_string())
    );
    assert_eq!(m.measurement("fx_mode").unwrap().compu, "CM_mode_t_");
}

#[test]
fn matches_the_running_image() {
    check("default", &[]);
}

#[test]
fn matches_with_data_sections_and_optimization() {
    check("sections", &["-O2", "-fdata-sections"]);
}

#[test]
fn matches_with_dwarf_2() {
    check("dwarf2", &["-gdwarf-2", "-gstrict-dwarf"]);
}

#[test]
fn all_adds_unannotated_variables() {
    let Some(built) = build("all", &[], false) else {
        return;
    };
    let generated = generate(&Options {
        elf: Some(&built.elf),
        all: true,
        ..Options::default()
    })
    .unwrap();
    assert_eq!(
        generated.module.measurement("fx_plain").unwrap().datatype,
        "ULONG"
    );
    assert!(generated.module.characteristic("fx_gain").is_some());
}

#[test]
fn map_from_another_link_is_rejected() {
    let (Some(a), Some(b)) = (build("link_a", &[], false), build("link_b", &[], true)) else {
        return;
    };
    let err = generate(&Options {
        elf: Some(&a.elf),
        map: Some(&b.map),
        ..Options::default()
    })
    .err()
    .expect("stale map accepted");
    assert!(err.contains("not from the same link"), "{err}");
    assert!(
        generate(&Options {
            elf: Some(&a.elf),
            map: Some(&a.map),
            ..Options::default()
        })
        .is_ok()
    );
}

#[test]
fn map_alone_gives_addresses_and_sizes() {
    let Some(built) = build("map_only", &["-fdata-sections"], false) else {
        return;
    };
    let with_elf = generate(&Options {
        elf: Some(&built.elf),
        ..Options::default()
    })
    .unwrap()
    .module;
    let alone = generate(&Options {
        map: Some(&built.map),
        ..Options::default()
    })
    .unwrap();
    let counter = alone.module.measurement("fx_counter").unwrap();
    assert_eq!(
        counter.address,
        with_elf.measurement("fx_counter").unwrap().address
    );
    assert_eq!(counter.length, 4);
    assert_eq!(alone.module.measurement("fx_table").unwrap().length, 16);
    assert!(alone.warnings.iter().any(|w| w.contains("no ELF")));
}
