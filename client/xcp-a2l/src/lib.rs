//! Generate an A2L from a linked ELF and its linker map, and read an A2L subset.
//!
//! The ELF is the image: symbol addresses and sizes, DWARF types (scalars,
//! arrays, structures, bit-fields, enumerations) and the `XCP_MEAS` / `XCP_CAL`
//! records that give each variable its role and event. The map gives the
//! memory regions and must agree with the ELF on every listed variable.
//!
//! The subset read back is the one the egui client needs: `MOD_COMMON`,
//! `COMPU_METHOD`, `COMPU_VTAB`, `RECORD_LAYOUT`, `MEASUREMENT`,
//! `CHARACTERISTIC`, `MEMORY_SEGMENT`, and `EVENT` inside `IF_DATA`.

use std::fs;
use std::path::Path;

mod dwarf;
mod emit;
mod mapfile;
mod parse;

pub use dwarf::{ElfInfo, Variable, read_elf, symbols_from_elf};
pub use mapfile::{MapInfo, parse_map, symbols_from_map, symbols_from_nm};

#[derive(Clone, Debug, PartialEq)]
pub struct CompuMethod {
    pub name: String,
    pub unit: String,
    pub factor: f64,
    pub offset: f64,
    /// `COMPU_VTAB` a `TAB_VERB` method refers to; empty for `LINEAR`.
    pub vtab: String,
}

/// `COMPU_VTAB`: the names of an enumeration.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VerbTable {
    pub name: String,
    pub pairs: Vec<(i64, String)>,
}

/// A linker memory region, written as `MEMORY_SEGMENT`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemorySegment {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub writable: bool,
    pub executable: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measurement {
    pub name: String,
    pub description: String,
    pub datatype: String,
    pub compu: String,
    pub unit: String,
    pub address: u64,
    /// Bytes of the whole object: element size times the element count.
    pub length: usize,
    pub lower: f64,
    pub upper: f64,
    pub event: String,
    /// Array dimensions, outermost first. Empty for a scalar.
    pub dims: Vec<usize>,
    pub bit_mask: Option<u64>,
    /// Linker symbol and byte offset into it, for `SYMBOL_LINK`.
    pub symbol: String,
    pub symbol_offset: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Characteristic {
    pub name: String,
    pub description: String,
    pub kind: String,
    pub datatype: String,
    pub compu: String,
    pub address: u64,
    pub length: usize,
    pub lower: f64,
    pub upper: f64,
    pub dims: Vec<usize>,
    pub bit_mask: Option<u64>,
    pub symbol: String,
    pub symbol_offset: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub name: String,
    pub channel: u16,
    pub cycle: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    pub name: String,
    pub description: String,
    pub little_endian: bool,
    pub compu: Vec<CompuMethod>,
    pub vtabs: Vec<VerbTable>,
    pub segments: Vec<MemorySegment>,
    pub measurements: Vec<Measurement>,
    pub characteristics: Vec<Characteristic>,
    pub events: Vec<Event>,
}

impl Module {
    pub fn parse(text: &str) -> Result<Self, String> {
        parse::parse_a2l(text)
    }

    pub fn write(&self) -> String {
        emit::write_a2l(self)
    }

    pub fn measurement(&self, name: &str) -> Option<&Measurement> {
        self.measurements.iter().find(|m| m.name == name)
    }

    pub fn characteristic(&self, name: &str) -> Option<&Characteristic> {
        self.characteristics.iter().find(|c| c.name == name)
    }
}

/// One A2L object before it is sorted into MEASUREMENT or CHARACTERISTIC.
#[derive(Clone, Debug, Default)]
pub struct RawSymbol {
    /// A2L name: `var`, `var.member`, `var[2].member`.
    pub name: String,
    pub address: u64,
    /// Bytes of the whole object.
    pub size: u64,
    pub datatype: String,
    pub is_cal: bool,
    pub event: String,
    pub dims: Vec<usize>,
    pub bit_mask: Option<u64>,
    pub is_bool: bool,
    /// Enumeration names.
    pub vtab: Option<VerbTable>,
    /// Source file stem of the compilation unit, to tell statics apart.
    pub unit: String,
    /// Linker symbol the object lives in and its byte offset there.
    pub symbol: String,
    pub symbol_offset: u64,
}

/// Merge map and nm views by name. Later addresses win, the first size stays.
pub fn merge_symbols(parts: &[Vec<RawSymbol>]) -> Vec<RawSymbol> {
    let mut out: Vec<RawSymbol> = Vec::new();
    for part in parts {
        for s in part {
            if let Some(existing) = out.iter_mut().find(|e| e.name == s.name) {
                if s.address != 0 {
                    existing.address = s.address;
                }
                if s.size != 0 && existing.size == 0 {
                    existing.size = s.size;
                }
                if s.datatype != "UBYTE" && !s.datatype.is_empty() {
                    existing.datatype = s.datatype.clone();
                }
                if s.is_cal {
                    existing.is_cal = true;
                }
                if !s.event.is_empty() {
                    existing.event = s.event.clone();
                }
            } else {
                out.push(s.clone());
            }
        }
    }
    out
}

/// `10ms` -> 10. The A2L time cycle is one byte in units of 1 ms; 0 is not cyclic.
fn event_cycle(name: &str) -> u32 {
    let ms = if let Some(n) = name.strip_suffix("ms") {
        n.parse::<u32>().ok()
    } else if let Some(n) = name.strip_suffix('s') {
        n.parse::<u32>().ok().and_then(|s| s.checked_mul(1000))
    } else {
        None
    };
    ms.filter(|m| *m <= 255).unwrap_or(0)
}

/// Raw value range of an A2L datatype.
pub fn datatype_limits(datatype: &str) -> (f64, f64) {
    match datatype {
        "UBYTE" => (0.0, u8::MAX as f64),
        "SBYTE" => (i8::MIN as f64, i8::MAX as f64),
        "UWORD" => (0.0, u16::MAX as f64),
        "SWORD" => (i16::MIN as f64, i16::MAX as f64),
        "ULONG" => (0.0, u32::MAX as f64),
        "SLONG" => (i32::MIN as f64, i32::MAX as f64),
        "A_UINT64" => (0.0, u64::MAX as f64),
        "A_INT64" => (i64::MIN as f64, i64::MAX as f64),
        "FLOAT16_IEEE" => (-65504.0, 65504.0),
        "FLOAT32_IEEE" => (f32::MIN as f64, f32::MAX as f64),
        "FLOAT64_IEEE" => (f64::MIN, f64::MAX),
        _ => (0.0, 0.0),
    }
}

fn limits(s: &RawSymbol) -> (f64, f64) {
    if let Some(mask) = s.bit_mask {
        let width = mask.count_ones();
        let signed = matches!(s.datatype.as_str(), "SBYTE" | "SWORD" | "SLONG" | "A_INT64");
        return if signed && !s.is_bool {
            (
                -(2f64.powi(width as i32 - 1)),
                2f64.powi(width as i32 - 1) - 1.0,
            )
        } else {
            (0.0, 2f64.powi(width as i32) - 1.0)
        };
    }
    if s.is_bool {
        return (0.0, 1.0);
    }
    datatype_limits(&s.datatype)
}

pub fn module_from_symbols(name: &str, symbols: &[RawSymbol]) -> Module {
    module_with_events(name, symbols, &[])
}

/// `event_order` is the slave's channel order; events only named by a symbol
/// follow it.
pub fn module_with_events(name: &str, symbols: &[RawSymbol], event_order: &[String]) -> Module {
    let mut events: Vec<Event> = Vec::new();
    for ev in event_order
        .iter()
        .chain(symbols.iter().filter(|s| !s.is_cal).map(|s| &s.event))
    {
        if ev.is_empty() || events.iter().any(|e| &e.name == ev) {
            continue;
        }
        events.push(Event {
            name: ev.clone(),
            channel: events.len() as u16,
            cycle: event_cycle(ev),
        });
    }
    if events.is_empty() {
        events.push(Event {
            name: "10ms".into(),
            channel: 0,
            cycle: 10,
        });
    }
    let mut compu: Vec<CompuMethod> = Vec::new();
    let mut vtabs: Vec<VerbTable> = Vec::new();
    let mut measurements = Vec::new();
    let mut characteristics = Vec::new();
    for s in symbols {
        let length = (s.size as usize).max(datatype_size(&s.datatype));
        let (lower, upper) = limits(s);
        let method = match &s.vtab {
            Some(table) => {
                // Two enumerations may share a name across compilation units.
                let mut table = table.clone();
                let base = table.name.clone();
                let mut n = 1;
                while vtabs
                    .iter()
                    .any(|v| v.name == table.name && v.pairs != table.pairs)
                {
                    n += 1;
                    table.name = format!("{base}_{n}");
                }
                let method = format!("CM_{}", table.name.trim_start_matches("VT_"));
                if !vtabs.contains(&table) {
                    compu.push(CompuMethod {
                        name: method.clone(),
                        unit: String::new(),
                        factor: 1.0,
                        offset: 0.0,
                        vtab: table.name.clone(),
                    });
                    vtabs.push(table);
                }
                method
            }
            None => "NO_COMPU_METHOD".into(),
        };
        if s.is_cal {
            characteristics.push(Characteristic {
                name: s.name.clone(),
                description: s.name.clone(),
                kind: if s.dims.is_empty() {
                    "VALUE".into()
                } else {
                    "VAL_BLK".into()
                },
                datatype: s.datatype.clone(),
                compu: method,
                address: s.address,
                length,
                lower,
                upper,
                dims: s.dims.clone(),
                bit_mask: s.bit_mask,
                symbol: s.symbol.clone(),
                symbol_offset: s.symbol_offset,
            });
        } else {
            measurements.push(Measurement {
                name: s.name.clone(),
                description: s.name.clone(),
                datatype: s.datatype.clone(),
                compu: method,
                unit: String::new(),
                address: s.address,
                length,
                lower,
                upper,
                event: if s.event.is_empty() {
                    events[0].name.clone()
                } else {
                    s.event.clone()
                },
                dims: s.dims.clone(),
                bit_mask: s.bit_mask,
                symbol: s.symbol.clone(),
                symbol_offset: s.symbol_offset,
            });
        }
    }
    Module {
        name: name.into(),
        description: "generated from map and ELF".into(),
        little_endian: true,
        compu,
        vtabs,
        segments: Vec::new(),
        measurements,
        characteristics,
        events,
    }
}

pub fn datatype_size(datatype: &str) -> usize {
    match datatype {
        "UBYTE" | "SBYTE" => 1,
        "UWORD" | "SWORD" | "FLOAT16_IEEE" => 2,
        "ULONG" | "SLONG" | "FLOAT32_IEEE" => 4,
        "A_UINT64" | "A_INT64" | "FLOAT64_IEEE" => 8,
        _ => 1,
    }
}

/// Inputs of one generator run.
#[derive(Clone, Debug, Default)]
pub struct Options<'a> {
    pub map: Option<&'a Path>,
    pub elf: Option<&'a Path>,
    pub sym: Option<&'a Path>,
    /// Existing A2L whose descriptions, conversions and limits are kept.
    pub a2l: Option<&'a Path>,
    /// List every variable with debug info, not only `XCP_MEAS` / `XCP_CAL`.
    pub all: bool,
}

pub struct Generated {
    pub module: Module,
    /// What the generator guessed or left out.
    pub warnings: Vec<String>,
}

pub fn load_paths(
    map: Option<&Path>,
    elf: Option<&Path>,
    sym: Option<&Path>,
    a2l: Option<&Path>,
) -> Result<Module, String> {
    generate(&Options {
        map,
        elf,
        sym,
        a2l,
        all: false,
    })
    .map(|g| g.module)
}

fn read(path: &Path) -> Result<String, String> {
    fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Names must be unique in an A2L. Statics of the same name get their source
/// file stem, then their address.
fn make_unique(symbols: &mut [RawSymbol], warnings: &mut Vec<String>) {
    use std::collections::HashMap;
    for pass in 0..2 {
        let mut count: HashMap<String, usize> = HashMap::new();
        for s in symbols.iter() {
            *count.entry(s.name.clone()).or_default() += 1;
        }
        for s in symbols.iter_mut() {
            if count[&s.name] < 2 {
                continue;
            }
            let renamed = if pass == 0 && !s.unit.is_empty() {
                format!(
                    "{}.{}",
                    s.unit
                        .replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "_"),
                    s.name
                )
            } else if pass == 1 {
                format!("{}_0x{:X}", s.name, s.address)
            } else {
                continue;
            };
            warnings.push(format!(
                "{}: name used more than once, listed as {renamed}",
                s.name
            ));
            s.name = renamed;
        }
    }
}

pub fn generate(opts: &Options) -> Result<Generated, String> {
    let Options {
        map,
        elf,
        sym,
        a2l,
        all,
    } = *opts;
    if let Some(path) = a2l
        && map.is_none()
        && elf.is_none()
        && sym.is_none()
    {
        return Ok(Generated {
            module: Module::parse(&read(path)?)?,
            warnings: Vec::new(),
        });
    }
    let mut warnings = Vec::new();
    let map_info = match map {
        Some(path) => {
            let info = mapfile::parse_map(&read(path)?);
            if info.symbols.is_empty() {
                warnings.push(format!(
                    "{}: no data symbols found; is this a GNU ld or lld map?",
                    path.display()
                ));
            }
            Some(info)
        }
        None => None,
    };
    let nm = match sym {
        Some(path) => Some(symbols_from_nm(&read(path)?)),
        None => None,
    };
    let stem = elf
        .or(map)
        .or(sym)
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("ecu");
    let name: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();

    let mut module = if let Some(path) = elf {
        let info = read_elf(path, all)?;
        warnings.extend(info.warnings.iter().cloned());
        // The ELF is the image; a map or nm listing that places a variable
        // elsewhere belongs to another link.
        let mut stale = Vec::new();
        for (label, listed) in [
            ("map", map_info.as_ref().map(|m| &m.symbols)),
            ("sym", nm.as_ref()),
        ] {
            let Some(listed) = listed else { continue };
            for v in &info.variables {
                let symbol = v
                    .leaves
                    .first()
                    .map(|l| l.symbol.as_str())
                    .unwrap_or(&v.name);
                let same: Vec<&RawSymbol> = listed
                    .iter()
                    .filter(|s| s.name == v.name || s.name == symbol)
                    .collect();
                if same.is_empty() {
                    continue;
                }
                let address_ok = same
                    .iter()
                    .any(|s| mask_avr(s.address, v.address) == v.address);
                let size_ok = same.iter().any(|s| {
                    mask_avr(s.address, v.address) == v.address && (s.size == 0 || s.size == v.size)
                });
                if !address_ok {
                    stale.push(format!(
                        "{} is at 0x{:X} in the ELF and 0x{:X} in the {label}",
                        v.name, v.address, same[0].address
                    ));
                } else if !size_ok {
                    stale.push(format!(
                        "{} is {} bytes in the ELF and {} in the {label}",
                        v.name, v.size, same[0].size
                    ));
                }
            }
        }
        if !stale.is_empty() {
            let shown = stale
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n  ");
            return Err(format!(
                "the ELF and the map / sym file are not from the same link ({} mismatches):\n  {shown}",
                stale.len()
            ));
        }
        if !info.annotated {
            warnings.push("no XCP_MEAS / XCP_CAL records in the ELF: every variable with debug info is listed, writable ones as MEASUREMENT, constants as CHARACTERISTIC".into());
        }
        let mut symbols: Vec<RawSymbol> =
            info.variables.into_iter().flat_map(|v| v.leaves).collect();
        make_unique(&mut symbols, &mut warnings);
        let mut module = module_with_events(&name, &symbols, &info.events);
        module.little_endian = info.little_endian;
        module
    } else {
        let mut parts = Vec::new();
        if let Some(info) = &map_info {
            parts.push(info.symbols.clone());
        }
        if let Some(listed) = &nm {
            parts.push(listed.clone());
        }
        if parts.is_empty() {
            return Err("pass --a2l, --map, --sym, or --elf".into());
        }
        // Statics of one name sit at several addresses; keep each.
        let mut symbols: Vec<RawSymbol> = Vec::new();
        for s in parts.into_iter().flatten() {
            match symbols
                .iter_mut()
                .find(|e| e.name == s.name && e.address == s.address)
            {
                Some(e) if e.size == 0 => {
                    e.size = s.size;
                    e.datatype = s.datatype;
                }
                Some(_) => {}
                None => symbols.push(s),
            }
        }
        let unsized_ = symbols.iter().filter(|s| s.size == 0).count();
        if unsized_ != 0 {
            warnings.push(format!("{unsized_} symbols have no size in the map and are listed as UBYTE; build with -fdata-sections or pass --elf"));
        }
        for s in &mut symbols {
            if !matches!(s.size, 1 | 2 | 4 | 8) && s.size != 0 {
                s.dims = vec![s.size as usize];
            }
        }
        make_unique(&mut symbols, &mut warnings);
        warnings.push("no ELF: datatypes are guessed from sizes (unsigned integers) and every variable is a MEASUREMENT; pass --elf for types, structures and XCP_CAL".into());
        module_from_symbols(&name, &symbols)
    };
    if let Some(info) = map_info {
        module.segments = info.segments;
    }
    for (name, address) in module
        .measurements
        .iter()
        .map(|m| (&m.name, m.address))
        .chain(module.characteristics.iter().map(|c| (&c.name, c.address)))
    {
        if address > u32::MAX as u64 {
            warnings.push(format!("{name}: 0x{address:X} does not fit XCP's 32-bit address; link the image non-PIE below 4 GiB"));
        }
    }
    if let Some(path) = a2l {
        let existing = Module::parse(&read(path)?)?;
        let keep_method = |compu: &str, module_compu: &mut Vec<CompuMethod>| {
            if let Some(method) = existing.compu.iter().find(|c| c.name == compu)
                && !module_compu.iter().any(|c| c.name == compu)
            {
                module_compu.push(method.clone());
            }
        };
        for m in &mut module.measurements {
            let Some(prev) = existing.measurement(&m.name) else {
                continue;
            };
            m.description = prev.description.clone();
            m.unit = prev.unit.clone();
            if prev.compu != "NO_COMPU_METHOD" {
                m.compu = prev.compu.clone();
                keep_method(&m.compu, &mut module.compu);
            }
            if prev.lower != prev.upper {
                (m.lower, m.upper) = (prev.lower, prev.upper);
            }
        }
        for c in &mut module.characteristics {
            let Some(prev) = existing.characteristic(&c.name) else {
                continue;
            };
            c.description = prev.description.clone();
            if prev.compu != "NO_COMPU_METHOD" {
                c.compu = prev.compu.clone();
                keep_method(&c.compu, &mut module.compu);
            }
            if prev.lower != prev.upper {
                (c.lower, c.upper) = (prev.lower, prev.upper);
            }
        }
    }
    Ok(Generated { module, warnings })
}

/// An AVR map lists data at 0x800000 + address; the ELF reader already masked it.
fn mask_avr(listed: u64, elf: u64) -> u64 {
    if listed & !0xFFFF == 0x80_0000 && elf <= 0xFFFF {
        listed & 0xFFFF
    } else {
        listed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_measurement_and_characteristic() {
        let text = r#"
            /begin MOD_COMMON ""
              BYTE_ORDER MSB_LAST
            /end MOD_COMMON
            /begin COMPU_METHOD CM_Temp "" LINEAR "%6.1" "degC"
              COEFFS_LINEAR 0.1 0
            /end COMPU_METHOD
            /begin MEASUREMENT demo_counter "tick" ULONG NO_COMPU_METHOD 0 0 0 4294967295
              ECU_ADDRESS 0x20000000
            /end MEASUREMENT
            /begin CHARACTERISTIC demo_gain "sine gain" VALUE 0x20000004 RL_F32 0 NO_COMPU_METHOD -100 100
            /end CHARACTERISTIC
            /begin RECORD_LAYOUT RL_F32 FNC_VALUES 1 FLOAT32_IEEE ROW_DIR DIRECT /end RECORD_LAYOUT
            /begin EVENT "10ms" "10ms" 0 DAQ 0xFF 10 6 0 /end EVENT
        "#;
        let m = Module::parse(text).unwrap();
        assert!(m.little_endian);
        assert_eq!(m.measurements[0].address, 0x2000_0000);
        assert_eq!(m.measurements[0].datatype, "ULONG");
        assert_eq!(m.characteristics[0].name, "demo_gain");
        assert_eq!(m.characteristics[0].datatype, "FLOAT32_IEEE");
        assert!((m.compu[0].factor - 0.1).abs() < 1e-9);
        assert_eq!(m.events[0].name, "10ms");
        let again = Module::parse(&m.write()).unwrap();
        assert_eq!(again.measurements[0].name, "demo_counter");
        assert_eq!(again.characteristics[0].address, 0x2000_0004);
    }

    #[test]
    fn map_and_nm_merge() {
        let map = "                0x0000000000402000        0x4 demo_counter\n";
        let nm = "0000000000402000 0000000000000004 D demo_counter\n";
        let merged = merge_symbols(&[symbols_from_map(map), symbols_from_nm(nm)]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].datatype, "ULONG");
        assert_eq!(merged[0].address, 0x402000);
        assert_eq!(merged[0].size, 4);
        let module = module_from_symbols("ecu", &merged);
        assert!(module.write().contains("ECU_ADDRESS 0x00402000"));
    }

    #[test]
    fn gnu_map_sections_symbols_and_regions() {
        let map = "\
Discarded input sections

 .data.dropped  0x0000000000000000        0x4 main.o

Memory Configuration

Name             Origin             Length             Attributes
FLASH            0x0000000008000000 0x0000000000100000 xr
RAM              0x0000000020000000 0x0000000000020000 xrw
*default*        0x0000000000000000 0xffffffffffffffff

Linker script and memory map

.text           0x0000000008000000      0x100
 .text.main     0x0000000008000000       0x40 main.o
                0x0000000008000000                main
.data           0x0000000020000000       0x10 load address 0x0000000008000100
 .data.gain     0x0000000020000000        0x4 main.o
                0x0000000020000000                gain
 .data.a_static_with_a_long_name
                0x0000000020000004        0x2 main.o
 *fill*         0x0000000020000006        0x2
 .rodata.str1.1
                0x0000000020000008        0x5 main.o
                0x0000000020000010                _edata = .
.bss            0x0000000020000010        0x8
 COMMON         0x0000000020000010        0x8 main.o
                0x0000000020000010                common_a
                0x0000000020000014                common_b
OUTPUT(app.elf elf32-littlearm)
";
        let info = parse_map(map);
        let names: Vec<(&str, u64, u64)> = info
            .symbols
            .iter()
            .map(|s| (s.name.as_str(), s.address, s.size))
            .collect();
        assert_eq!(
            names,
            [
                ("gain", 0x2000_0000, 4),
                ("a_static_with_a_long_name", 0x2000_0004, 2),
                ("common_a", 0x2000_0010, 0),
                ("common_b", 0x2000_0014, 0),
            ]
        );
        assert_eq!(info.segments.len(), 2);
        assert_eq!(
            (
                info.segments[1].name.as_str(),
                info.segments[1].address,
                info.segments[1].writable
            ),
            ("RAM", 0x2000_0000, true)
        );
        let mut module = module_from_symbols("ecu", &info.symbols);
        module.segments = info.segments;
        let text = module.write();
        assert!(text.contains("/begin MEMORY_SEGMENT FLASH \"\" CODE FLASH INTERN 0x08000000 0x100000 -1 -1 -1 -1 -1 /end MEMORY_SEGMENT"));
        assert!(text.contains("/begin MEMORY_SEGMENT RAM \"\" VARIABLES RAM INTERN 0x20000000 0x20000 -1 -1 -1 -1 -1 /end MEMORY_SEGMENT"));
        let again = Module::parse(&text).unwrap();
        assert_eq!(again.segments[1].address, 0x2000_0000);
        assert!(again.segments[1].writable && !again.segments[0].writable);
    }

    #[test]
    fn lld_map_symbols() {
        let map = "\
             VMA              LMA     Size Align Out     In      Symbol
          201120           201120       40    16 .text
          201120           201120       40    16         main.o:(.text.main)
          201120           201120       40     1                 main
          203000           203000        c     4 .data
          203000           203000        4     4         main.o:(.data.gain)
          203000           203000        4     1                 gain
          203008           203008        2     2         main.o:(.bss.hidden)
          203008           203008        2     1                 hidden
";
        let names: Vec<(String, u64, u64)> = symbols_from_map(map)
            .into_iter()
            .map(|s| (s.name, s.address, s.size))
            .collect();
        assert_eq!(
            names,
            [
                ("gain".to_string(), 0x203000, 4),
                ("hidden".to_string(), 0x203008, 2)
            ]
        );
    }

    #[test]
    fn arrays_bit_masks_and_events_round_trip() {
        let symbols = [
            RawSymbol {
                name: "m".into(),
                address: 0x100,
                size: 12,
                datatype: "SWORD".into(),
                dims: vec![2, 3],
                event: "100ms".into(),
                ..RawSymbol::default()
            },
            RawSymbol {
                name: "s.bit".into(),
                address: 0x10C,
                size: 1,
                datatype: "UBYTE".into(),
                bit_mask: Some(0x0E),
                symbol: "s".into(),
                symbol_offset: 4,
                event: "10ms".into(),
                ..RawSymbol::default()
            },
            RawSymbol {
                name: "c".into(),
                address: 0x200,
                size: 16,
                datatype: "FLOAT32_IEEE".into(),
                dims: vec![4],
                is_cal: true,
                ..RawSymbol::default()
            },
        ];
        let module =
            module_with_events("ecu", &symbols, &["10ms".to_string(), "100ms".to_string()]);
        assert_eq!(
            (module.measurements[1].lower, module.measurements[1].upper),
            (0.0, 7.0)
        );
        assert_eq!(module.measurements[0].upper, 32767.0);
        let again = Module::parse(&module.write()).unwrap();
        assert_eq!(again, module);
        assert_eq!(again.measurements[0].event, "100ms");
        assert_eq!(again.events[1].channel, 1);
    }

    #[test]
    fn elf_demo_types() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../server-reference/c/build/xcp_demo");
        if !path.exists() {
            return;
        }
        let symbols = symbols_from_elf(&path).unwrap_or_else(|e| panic!("{e}"));
        let gain = symbols
            .iter()
            .find(|s| s.name == "demo_gain")
            .expect("demo_gain");
        assert_eq!(gain.datatype, "FLOAT32_IEEE");
        assert!(gain.is_cal);
        let counter = symbols.iter().find(|s| s.name == "demo_counter").unwrap();
        assert_eq!(counter.event, "10ms");
    }
}
