use crate::RawSymbol;
use crate::mapfile::datatype_for_size;
use gimli::{EndianSlice, RunTimeEndian};
use object::{Object, ObjectSection, ObjectSymbol};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub fn symbols_from_elf(path: &Path) -> Result<Vec<RawSymbol>, String> {
    let data = fs::read(path).map_err(|e| e.to_string())?;
    let file = object::File::parse(&*data).map_err(|e| e.to_string())?;
    let types = dwarf_types(&file);
    let mut section_syms = symbols_from_xcp_section(&file);
    let mut out = Vec::new();
    for sym in file.symbols() {
        if sym.is_undefined() {
            continue;
        }
        let name = match sym.name() {
            Ok(n) if !n.is_empty() && !n.starts_with('.') => n.to_string(),
            _ => continue,
        };
        let size = sym.size();
        if size == 0 || size > 4096 {
            continue;
        }
        if name.starts_with("xcp_sym_") {
            continue;
        }
        let extra = section_syms.iter().find(|s| s.name == name);
        let datatype = types
            .get(&name)
            .map(|(dtype, _)| dtype.clone())
            .or_else(|| extra.map(|s| s.datatype.clone()))
            .unwrap_or_else(|| datatype_for_size(size));
        let is_cal = extra.map(|s| s.is_cal).unwrap_or(false);
        let event = extra.map(|s| s.event.clone()).unwrap_or_default();
        if let Some(existing) = section_syms.iter_mut().find(|s| s.name == name) {
            existing.address = sym.address();
            existing.size = size;
            existing.datatype = datatype.clone();
        }
        out.push(RawSymbol {
            name,
            address: sym.address(),
            size,
            datatype,
            is_cal,
            event,
        });
    }
    for extra in section_syms {
        if !out.iter().any(|s| s.name == extra.name) {
            out.push(extra);
        }
    }
    Ok(out)
}

fn symbols_from_xcp_section(file: &object::File) -> Vec<RawSymbol> {
    let Some(section) = file.section_by_name("xcp_symbols") else {
        return Vec::new();
    };
    let Ok(bytes) = section.data() else {
        return Vec::new();
    };
    let ptr = if file.is_64() { 8 } else { 4 };
    let endian_le = file.is_little_endian();
    let header = ptr * 2 + 4;
    let aligned = (header + ptr - 1) & !(ptr - 1);
    let stride = aligned + ptr;
    let mut out = Vec::new();
    let mut off = 0;
    while off + stride <= bytes.len() {
        let name_ptr = read_uint(&bytes[off..off + ptr], endian_le);
        let event_ptr = read_uint(&bytes[off + ptr..off + ptr * 2], endian_le);
        let kind = bytes[off + ptr * 2];
        let size = u16::from_le_bytes([bytes[off + ptr * 2 + 2], bytes[off + ptr * 2 + 3]]) as u64;
        let addr = read_uint(&bytes[off + ptr * 2 + 4..off + stride], endian_le);
        let name = read_cstr(file, name_ptr).unwrap_or_default();
        let event = read_cstr(file, event_ptr).unwrap_or_default();
        if !name.is_empty() {
            out.push(RawSymbol {
                name,
                address: addr,
                size,
                datatype: datatype_for_size(size),
                is_cal: kind == 2,
                event,
            });
        }
        off += stride;
    }
    out
}

fn read_uint(bytes: &[u8], le: bool) -> u64 {
    if bytes.len() == 8 {
        if le { u64::from_le_bytes(bytes.try_into().unwrap()) } else { u64::from_be_bytes(bytes.try_into().unwrap()) }
    } else if bytes.len() == 4 {
        if le { u32::from_le_bytes(bytes.try_into().unwrap()) as u64 } else { u32::from_be_bytes(bytes.try_into().unwrap()) as u64 }
    } else {
        0
    }
}

fn read_cstr(file: &object::File, addr: u64) -> Option<String> {
    for section in file.sections() {
        let start = section.address();
        let Ok(data) = section.data() else { continue };
        if addr < start || addr >= start + data.len() as u64 {
            continue;
        }
        let i = (addr - start) as usize;
        let end = data[i..].iter().position(|b| *b == 0).unwrap_or(data.len() - i);
        return Some(String::from_utf8_lossy(&data[i..i + end]).into_owned());
    }
    None
}

fn dwarf_types(file: &object::File) -> HashMap<String, (String, u64)> {
    let endian = if file.is_little_endian() { RunTimeEndian::Little } else { RunTimeEndian::Big };
    let load = |id: gimli::SectionId| -> Result<Cow<[u8]>, gimli::Error> {
        Ok(match file.section_by_name(id.name()) {
            Some(s) => Cow::Owned(s.data().unwrap_or(&[]).to_vec()),
            None => Cow::Borrowed(&[]),
        })
    };
    let Ok(dwarf_owned) = gimli::Dwarf::load(load) else {
        return HashMap::new();
    };
    #[allow(deprecated)]
    let dwarf = dwarf_owned.borrow(|s| EndianSlice::new(s, endian));
    let mut map = HashMap::new();
    let mut units = dwarf.units();
    while let Ok(Some(header)) = units.next() {
        let Ok(unit) = dwarf.unit(header) else { continue };
        let mut entries = unit.entries();
        while let Ok(Some(entry)) = entries.next_dfs() {
            if entry.tag() != gimli::DW_TAG_variable {
                continue;
            }
            let Some(name) = entry.attr_value(gimli::DW_AT_name).and_then(|a| dwarf.attr_string(&unit, a).ok()) else {
                continue;
            };
            let name = name.to_string_lossy().to_string();
            let Some(type_attr) = entry.attr_value(gimli::DW_AT_type) else { continue };
            let gimli::AttributeValue::UnitRef(off) = type_attr else { continue };
            if let Some(info) = base_type(&unit, off) {
                map.insert(name, info);
            }
        }
    }
    map
}

fn base_type(unit: &gimli::Unit<EndianSlice<RunTimeEndian>>, mut off: gimli::UnitOffset) -> Option<(String, u64)> {
    for _ in 0..8 {
        let entry = unit.entry(off).ok()?;
        if entry.tag() == gimli::DW_TAG_base_type {
            let size = entry.attr_value(gimli::DW_AT_byte_size).and_then(|a| a.udata_value()).unwrap_or(0);
            let encoding = match entry.attr_value(gimli::DW_AT_encoding) {
                Some(gimli::AttributeValue::Encoding(enc)) => enc.0 as u64,
                Some(other) => other.udata_value().unwrap_or(0),
                None => 0,
            };
            let dtype = match (encoding, size) {
                (4, 4) => "FLOAT32_IEEE",
                (4, 8) => "FLOAT64_IEEE",
                (5, 1) | (6, 1) => "SBYTE",
                (5, 2) | (6, 2) => "SWORD",
                (5, 4) | (6, 4) => "SLONG",
                (5, 8) | (6, 8) => "A_INT64",
                (_, 1) => "UBYTE",
                (_, 2) => "UWORD",
                (_, 4) => "ULONG",
                (_, 8) => "A_UINT64",
                _ => "UBYTE",
            };
            return Some((dtype.into(), size));
        }
        let next = entry.attr_value(gimli::DW_AT_type)?;
        let gimli::AttributeValue::UnitRef(n) = next else { return None };
        off = n;
    }
    None
}
