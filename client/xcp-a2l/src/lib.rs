//! Read an A2L subset, a GNU linker map, or ELF/DWARF, and write an A2L.
//!
//! The subset is the one the egui client needs for measurement and calibration:
//! `MOD_COMMON`, `COMPU_METHOD`, `RECORD_LAYOUT`, `MEASUREMENT`, `CHARACTERISTIC`,
//! and `EVENT` names inside `IF_DATA`.

use std::fs;
use std::path::Path;

mod dwarf;
mod emit;
mod mapfile;
mod parse;

pub use dwarf::symbols_from_elf;
pub use mapfile::{symbols_from_map, symbols_from_nm};

#[derive(Clone, Debug, PartialEq)]
pub struct CompuMethod {
    pub name: String,
    pub unit: String,
    pub factor: f64,
    pub offset: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Measurement {
    pub name: String,
    pub description: String,
    pub datatype: String,
    pub compu: String,
    pub unit: String,
    pub address: u64,
    pub length: usize,
    pub lower: f64,
    pub upper: f64,
    pub event: String,
}

#[derive(Clone, Debug, PartialEq)]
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
}

#[derive(Clone, Debug)]
pub struct RawSymbol {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub datatype: String,
    pub is_cal: bool,
    pub event: String,
}

/// Merge map, nm, and ELF views. Map addresses win. ELF types win.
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

pub fn module_from_symbols(name: &str, symbols: &[RawSymbol]) -> Module {
    let mut events = Vec::new();
    for s in symbols {
        if s.event.is_empty() {
            continue;
        }
        if events.iter().any(|e: &Event| e.name == s.event) {
            continue;
        }
        events.push(Event { name: s.event.clone(), channel: events.len() as u16, cycle: 10 });
    }
    if events.is_empty() {
        events.push(Event { name: "10ms".into(), channel: 0, cycle: 10 });
    }
    let mut measurements = Vec::new();
    let mut characteristics = Vec::new();
    for s in symbols {
        let length = (s.size as usize).max(datatype_size(&s.datatype));
        if s.is_cal {
            characteristics.push(Characteristic {
                name: s.name.clone(),
                description: s.name.clone(),
                kind: "VALUE".into(),
                datatype: s.datatype.clone(),
                compu: "NO_COMPU_METHOD".into(),
                address: s.address,
                length,
                lower: 0.0,
                upper: 0.0,
                });
        } else {
            measurements.push(Measurement {
                name: s.name.clone(),
                description: s.name.clone(),
                datatype: s.datatype.clone(),
                compu: "NO_COMPU_METHOD".into(),
                unit: String::new(),
                address: s.address,
                length,
                lower: 0.0,
                upper: 0.0,
                event: if s.event.is_empty() { events[0].name.clone() } else { s.event.clone() },
            });
        }
    }
    Module {
        name: name.into(),
        description: "generated from map and ELF".into(),
        little_endian: true,
        compu: Vec::new(),
        measurements,
        characteristics,
        events,
    }
}

pub fn datatype_size(datatype: &str) -> usize {
    match datatype {
        "UBYTE" | "SBYTE" => 1,
        "UWORD" | "SWORD" => 2,
        "ULONG" | "SLONG" | "FLOAT32_IEEE" => 4,
        "A_UINT64" | "A_INT64" | "FLOAT64_IEEE" => 8,
        _ => 1,
    }
}

pub fn load_paths(map: Option<&Path>, elf: Option<&Path>, sym: Option<&Path>, a2l: Option<&Path>) -> Result<Module, String> {
    if let Some(path) = a2l {
        if map.is_none() && elf.is_none() && sym.is_none() {
            return Module::parse(&fs::read_to_string(path).map_err(|e| e.to_string())?);
        }
    }
    let mut parts = Vec::new();
    if let Some(path) = map {
        let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
        parts.push(symbols_from_map(&text));
    }
    if let Some(path) = sym {
        let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
        parts.push(symbols_from_nm(&text));
    }
    if let Some(path) = elf {
        parts.push(symbols_from_elf(path)?);
    }
    if parts.is_empty() {
        return Err("pass --a2l, --map, --sym, or --elf".into());
    }
    let mut symbols = merge_symbols(&parts);
    if map.is_some() || sym.is_some() {
        let mut named = std::collections::HashSet::new();
        if let Some(path) = map {
            if let Ok(text) = fs::read_to_string(path) {
                named.extend(symbols_from_map(&text).into_iter().map(|s| s.name));
            }
        }
        if let Some(path) = sym {
            if let Ok(text) = fs::read_to_string(path) {
                named.extend(symbols_from_nm(&text).into_iter().map(|s| s.name));
            }
        }
        symbols.retain(|s| named.contains(&s.name));
    }
    let stem = map.or(elf).or(sym).and_then(|p| p.file_stem()).and_then(|s| s.to_str()).unwrap_or("ecu");
    let mut module = module_from_symbols(stem, &symbols);
    if let Some(path) = a2l {
        let existing = Module::parse(&fs::read_to_string(path).map_err(|e| e.to_string())?)?;
        for m in &mut module.measurements {
            if let Some(prev) = existing.measurement(&m.name) {
                m.description = prev.description.clone();
                m.compu = prev.compu.clone();
                m.unit = prev.unit.clone();
                m.event = prev.event.clone();
                if prev.address != 0 {
                    m.address = prev.address;
                }
            }
        }
    }
    Ok(module)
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
        assert_eq!(merged[0].address, 0x402000);
        assert_eq!(merged[0].size, 4);
        let module = module_from_symbols("ecu", &merged);
        assert!(module.write().contains("ECU_ADDRESS 0x00402000"));
    }

    #[test]
    fn elf_demo_types() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../server/build/xcp_demo");
        if !path.exists() {
            return;
        }
        let symbols = symbols_from_elf(&path).unwrap_or_else(|e| panic!("{e}"));
        let gain = symbols.iter().find(|s| s.name == "demo_gain").expect("demo_gain");
        assert_eq!(gain.datatype, "FLOAT32_IEEE");
        assert!(gain.is_cal);
        let counter = symbols.iter().find(|s| s.name == "demo_counter").unwrap();
        assert_eq!(counter.event, "10ms");
    }
}
