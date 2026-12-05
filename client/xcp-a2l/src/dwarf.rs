//! Variables of a linked ELF image: addresses from the symbol table and DWARF
//! locations, types from DWARF, measurement / calibration role and event from
//! the `xcp_symbols` section written by `XCP_MEAS` / `XCP_CAL`.

use crate::mapfile::datatype_for_size;
use crate::{RawSymbol, VerbTable};
use gimli::{AttributeValue, EndianSlice, Operation, RunTimeEndian, UnitOffset};
use object::{Object, ObjectSection, ObjectSymbol};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

/// Arrays of structures are expanded element by element up to this many elements.
const MAX_STRUCT_ELEMENTS: u64 = 256;
const MAX_TYPE_DEPTH: u32 = 32;

type Reader<'a> = EndianSlice<'a, RunTimeEndian>;

/// One linked variable and the A2L objects it expands to.
#[derive(Clone, Debug)]
pub struct Variable {
    pub name: String,
    pub address: u64,
    pub size: u64,
    /// One entry for a scalar or scalar array, one per member for a structure.
    pub leaves: Vec<RawSymbol>,
}

#[derive(Clone, Debug, Default)]
pub struct ElfInfo {
    pub little_endian: bool,
    pub variables: Vec<Variable>,
    /// Event names in slave channel order (first use in `xcp_symbols`).
    pub events: Vec<String>,
    /// The image carries `XCP_MEAS` / `XCP_CAL` records.
    pub annotated: bool,
    pub warnings: Vec<String>,
}

pub fn symbols_from_elf(path: &Path) -> Result<Vec<RawSymbol>, String> {
    Ok(read_elf(path, false)?
        .variables
        .into_iter()
        .flat_map(|v| v.leaves)
        .collect())
}

/// Read every variable. With `all` false and annotations present, only the
/// annotated variables are returned.
pub fn read_elf(path: &Path, all: bool) -> Result<ElfInfo, String> {
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let file = object::File::parse(&*data).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut info = ElfInfo {
        little_endian: file.is_little_endian(),
        ..ElfInfo::default()
    };
    let target = Target::of(&file);
    let ranges = data_ranges(&file);
    let in_data = |addr: u64, size: u64| {
        ranges
            .iter()
            .find(|r| addr >= r.start && addr + size.max(1) <= r.end)
    };

    // 1. Symbol table objects.
    let mut vars: BTreeMap<u64, Found> = BTreeMap::new();
    for sym in file.symbols() {
        if sym.is_undefined() || sym.kind() != object::SymbolKind::Data || sym.size() == 0 {
            continue;
        }
        let Ok(name) = sym.name() else { continue };
        if name.is_empty() || name.starts_with("xcp_sym_") {
            continue;
        }
        if in_data(sym.address(), sym.size()).is_none() {
            continue;
        }
        vars.entry(sym.address()).or_insert_with(|| Found {
            name: strip_local_suffix(name).to_string(),
            symbol: name.to_string(),
            size: sym.size(),
            ..Found::default()
        });
    }

    // 2. DWARF variables with a fixed address.
    let sections = DebugSections::load(&file);
    let dwarf = sections.dwarf(info.little_endian);
    let types = Types::new(&dwarf, info.little_endian);
    let has_dwarf = !types.units.is_empty();
    for dv in types.variables() {
        let size = dv.ty.size();
        if in_data(dv.address, size).is_none() {
            continue;
        }
        let found = vars.entry(dv.address).or_insert_with(|| Found {
            name: dv.name.clone(),
            symbol: dv.name.clone(),
            size,
            ..Found::default()
        });
        if found.ty.is_none() {
            // A symbol's size is what the linker placed; a flexible array's
            // DWARF size is zero.
            if found.size == 0 {
                found.size = size;
            }
            found.name = dv.name;
            found.unit = dv.unit;
            found.ty = Some(dv.ty);
        }
    }

    // 3. XCP_MEAS / XCP_CAL records.
    let records = annotation_records(&file, &target);
    info.annotated = !records.is_empty();
    for rec in &records {
        if rec.kind == 1 && !rec.event.is_empty() && !info.events.contains(&rec.event) {
            info.events.push(rec.event.clone());
        }
        let address = target.data_address(rec.address);
        let found = vars.entry(address).or_insert_with(|| Found {
            name: rec.name.clone(),
            symbol: rec.name.clone(),
            size: rec.size,
            ..Found::default()
        });
        if found.ty.is_none() && found.size != rec.size && rec.size != 0 {
            found.size = rec.size;
        }
        found.annotation = Some((rec.kind == 2, rec.event.clone()));
    }

    for (address, found) in vars {
        let (is_cal, event) = match &found.annotation {
            Some(a) => a.clone(),
            None if info.annotated && !all => continue,
            // Without DWARF for it this is toolchain or library data.
            None if has_dwarf && found.ty.is_none() => continue,
            None => (
                in_data(address, found.size)
                    .map(|r| r.read_only)
                    .unwrap_or(false),
                String::new(),
            ),
        };
        if !target.addressable(address) {
            info.warnings.push(format!(
                "{}: 0x{address:X} is not in data memory, skipped",
                found.name
            ));
            continue;
        }
        let ty = match found.ty {
            Some(ty) => ty,
            None => {
                info.warnings.push(format!(
                    "{}: no DWARF type, guessed from its size of {} bytes",
                    found.name, found.size
                ));
                guess_type(found.size)
            }
        };
        let mut leaves = Vec::new();
        let base = RawSymbol {
            address: target.xcp_address(address),
            is_cal,
            event,
            unit: found.unit.clone(),
            symbol: found.symbol.clone(),
            ..RawSymbol::default()
        };
        expand(
            &found.name,
            0,
            &ty,
            None,
            &base,
            &mut leaves,
            &mut info.warnings,
        );
        if leaves.is_empty() {
            info.warnings.push(format!(
                "{}: type has no scalar members, skipped",
                found.name
            ));
            continue;
        }
        info.variables.push(Variable {
            name: found.name,
            address: target.xcp_address(address),
            size: found.size,
            leaves,
        });
    }
    if !has_dwarf {
        info.warnings.push(
            "ELF has no DWARF (.debug_info): types are guessed from symbol sizes; compile with -g"
                .into(),
        );
    }
    Ok(info)
}

#[derive(Default)]
struct Found {
    name: String,
    symbol: String,
    unit: String,
    size: u64,
    ty: Option<Ty>,
    annotation: Option<(bool, String)>,
}

/// GCC names function-local statics `name.1234`.
fn strip_local_suffix(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((head, tail))
            if !head.is_empty() && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) =>
        {
            head
        }
        _ => name,
    }
}

fn guess_type(size: u64) -> Ty {
    match size {
        1 | 2 | 4 | 8 => Ty::Scalar {
            datatype: datatype_for_size(size),
            size,
            is_bool: false,
        },
        _ => Ty::Array {
            elem: Box::new(Ty::Scalar {
                datatype: "UBYTE".into(),
                size: 1,
                is_bool: false,
            }),
            dims: vec![size],
        },
    }
}

// ---- target quirks ---------------------------------------------------------

struct Target {
    /// Bytes of a data pointer in `xcp_symbol_t`.
    pointer: usize,
    little_endian: bool,
    /// AVR: data space sits at 0x800000 in the ELF, the ECU sees 16 bits.
    avr: bool,
}

const AVR_DATA: u64 = 0x80_0000;

impl Target {
    fn of(file: &object::File) -> Self {
        let avr = file.architecture() == object::Architecture::Avr;
        let pointer = match file.architecture() {
            object::Architecture::Avr | object::Architecture::Msp430 => 2,
            _ if file.is_64() => 8,
            _ => 4,
        };
        Target {
            pointer,
            little_endian: file.is_little_endian(),
            avr,
        }
    }

    /// ELF address of a data pointer read from target memory.
    fn data_address(&self, pointer: u64) -> u64 {
        if self.avr {
            pointer | AVR_DATA
        } else {
            pointer
        }
    }

    /// Address the XCP slave uses for an ELF address.
    fn xcp_address(&self, address: u64) -> u64 {
        if self.avr { address & 0xFFFF } else { address }
    }

    fn addressable(&self, address: u64) -> bool {
        !self.avr || (AVR_DATA..AVR_DATA + 0x1_0000).contains(&address)
    }

    fn uint(&self, bytes: &[u8]) -> u64 {
        let mut v = 0u64;
        if self.little_endian {
            for b in bytes.iter().rev() {
                v = (v << 8) | *b as u64;
            }
        } else {
            for b in bytes {
                v = (v << 8) | *b as u64;
            }
        }
        v
    }
}

struct DataRange {
    start: u64,
    end: u64,
    read_only: bool,
}

/// Allocated, non-executable, non-TLS sections other than `xcp_symbols`.
fn data_ranges(file: &object::File) -> Vec<DataRange> {
    const SHF_WRITE: u64 = 1;
    const SHF_ALLOC: u64 = 2;
    const SHF_EXECINSTR: u64 = 4;
    const SHF_TLS: u64 = 0x400;
    let mut out = Vec::new();
    for section in file.sections() {
        if section.size() == 0 || section.name() == Ok("xcp_symbols") {
            continue;
        }
        let read_only = match section.flags() {
            object::SectionFlags::Elf { sh_flags, .. } => {
                let sh_flags = sh_flags.0;
                if sh_flags & SHF_ALLOC == 0 || sh_flags & (SHF_EXECINSTR | SHF_TLS) != 0 {
                    continue;
                }
                sh_flags & SHF_WRITE == 0
            }
            _ => match section.kind() {
                object::SectionKind::Data | object::SectionKind::UninitializedData => false,
                object::SectionKind::ReadOnlyData | object::SectionKind::ReadOnlyDataWithRel => {
                    true
                }
                _ => continue,
            },
        };
        out.push(DataRange {
            start: section.address(),
            end: section.address() + section.size(),
            read_only,
        });
    }
    out
}

// ---- XCP_MEAS / XCP_CAL records ---------------------------------------------

struct Record {
    name: String,
    event: String,
    kind: u8,
    size: u64,
    address: u64,
}

/// `xcp_symbol_t { const char *name, *event; uint8_t kind, type_tag; uint16_t size; const void *addr; }`
fn annotation_records(file: &object::File, target: &Target) -> Vec<Record> {
    let Some(section) = file.section_by_name("xcp_symbols") else {
        return Vec::new();
    };
    let Ok(data) = section.uncompressed_data() else {
        return Vec::new();
    };
    let mut bytes = data.into_owned();
    apply_dynamic_relocations(file, section.address(), &mut bytes, target);
    let ptr = target.pointer;
    let addr_off = (ptr * 2 + 4).next_multiple_of(ptr);
    let stride = addr_off + ptr;
    let mut out = Vec::new();
    for rec in bytes.chunks_exact(stride) {
        let name =
            read_cstr(file, target.data_address(target.uint(&rec[..ptr]))).unwrap_or_default();
        let event = read_cstr(file, target.data_address(target.uint(&rec[ptr..ptr * 2])))
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        out.push(Record {
            name,
            event,
            kind: rec[ptr * 2],
            size: target.uint(&rec[ptr * 2 + 2..ptr * 2 + 4]),
            address: target.uint(&rec[addr_off..stride]),
        });
    }
    out
}

/// A position-independent image keeps the record pointers in `.rela.dyn`.
fn apply_dynamic_relocations(file: &object::File, base: u64, bytes: &mut [u8], target: &Target) {
    let Some(relocations) = file.dynamic_relocations() else {
        return;
    };
    let dynamic: HashMap<usize, u64> = file
        .dynamic_symbols()
        .map(|s| (s.index().0, s.address()))
        .collect();
    for (offset, rel) in relocations {
        if rel.has_implicit_addend() || offset < base {
            continue;
        }
        let at = (offset - base) as usize;
        if at + target.pointer > bytes.len() {
            continue;
        }
        let symbol = match rel.target() {
            object::RelocationTarget::Symbol(index) => dynamic.get(&index.0).copied().unwrap_or(0),
            _ => 0,
        };
        let value = symbol.wrapping_add(rel.addend() as u64);
        for i in 0..target.pointer {
            let shift = if target.little_endian {
                i
            } else {
                target.pointer - 1 - i
            };
            bytes[at + i] = (value >> (8 * shift)) as u8;
        }
    }
}

fn read_cstr(file: &object::File, addr: u64) -> Option<String> {
    for section in file.sections() {
        let start = section.address();
        if start == 0 || addr < start {
            continue;
        }
        let Ok(data) = section.uncompressed_data() else {
            continue;
        };
        if addr >= start + data.len() as u64 {
            continue;
        }
        let i = (addr - start) as usize;
        let end = data[i..].iter().position(|b| *b == 0)?;
        return Some(String::from_utf8_lossy(&data[i..i + end]).into_owned());
    }
    None
}

// ---- DWARF -------------------------------------------------------------------

struct DebugSections {
    sections: gimli::DwarfSections<Vec<u8>>,
}

impl DebugSections {
    fn load(file: &object::File) -> Self {
        let load = |id: gimli::SectionId| -> Result<Vec<u8>, gimli::Error> {
            Ok(file
                .section_by_name(id.name())
                .and_then(|s| s.uncompressed_data().ok())
                .map(Cow::into_owned)
                .unwrap_or_default())
        };
        let sections = gimli::DwarfSections::load(load).unwrap_or_else(|_| {
            gimli::DwarfSections::load(|_| Ok::<_, gimli::Error>(Vec::new())).unwrap()
        });
        DebugSections { sections }
    }

    fn dwarf(&self, little_endian: bool) -> gimli::Dwarf<Reader<'_>> {
        let endian = if little_endian {
            RunTimeEndian::Little
        } else {
            RunTimeEndian::Big
        };
        self.sections.borrow(|s| EndianSlice::new(s, endian))
    }
}

#[derive(Clone, Debug)]
enum Ty {
    Scalar {
        datatype: String,
        size: u64,
        is_bool: bool,
    },
    Enum {
        datatype: String,
        size: u64,
        name: String,
        pairs: Vec<(i64, String)>,
    },
    Array {
        elem: Box<Ty>,
        dims: Vec<u64>,
    },
    Record {
        size: u64,
        members: Vec<Member>,
    },
    Opaque {
        size: u64,
    },
}

#[derive(Clone, Debug)]
struct Member {
    name: String,
    offset: u64,
    ty: Ty,
    /// Bit-field: (shift from the least significant bit, width).
    bits: Option<(u64, u64)>,
}

impl Ty {
    fn size(&self) -> u64 {
        match self {
            Ty::Scalar { size, .. }
            | Ty::Enum { size, .. }
            | Ty::Record { size, .. }
            | Ty::Opaque { size } => *size,
            Ty::Array { elem, dims } => elem.size() * dims.iter().product::<u64>(),
        }
    }
}

struct DwarfVariable {
    name: String,
    unit: String,
    address: u64,
    ty: Ty,
}

struct Types<'a> {
    dwarf: &'a gimli::Dwarf<Reader<'a>>,
    units: Vec<gimli::Unit<Reader<'a>>>,
    little_endian: bool,
}

impl<'a> Types<'a> {
    fn new(dwarf: &'a gimli::Dwarf<Reader<'a>>, little_endian: bool) -> Self {
        let mut units = Vec::new();
        let mut headers = dwarf.units();
        while let Ok(Some(header)) = headers.next() {
            if let Ok(unit) = dwarf.unit(header) {
                units.push(unit);
            }
        }
        Types {
            dwarf,
            units,
            little_endian,
        }
    }

    fn string(&self, ui: usize, value: Option<AttributeValue<Reader<'a>>>) -> Option<String> {
        let s = self.dwarf.attr_string(&self.units[ui], value?).ok()?;
        Some(s.to_string_lossy().into_owned())
    }

    /// Unit and offset a reference attribute points at.
    fn follow(
        &self,
        ui: usize,
        value: Option<AttributeValue<Reader<'a>>>,
    ) -> Option<(usize, UnitOffset)> {
        match value? {
            AttributeValue::UnitRef(off) => Some((ui, off)),
            AttributeValue::DebugInfoRef(off) => self
                .units
                .iter()
                .enumerate()
                .find_map(|(i, u)| off.to_unit_offset(&u.header).map(|o| (i, o))),
            _ => None,
        }
    }

    fn variables(&self) -> Vec<DwarfVariable> {
        let mut out = Vec::new();
        let unit_names: Vec<String> = self
            .units
            .iter()
            .map(|unit| {
                let name = unit
                    .name
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                Path::new(&name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        for (ui, unit) in self.units.iter().enumerate() {
            let mut unit_name = &unit_names[ui];
            let mut entries = unit.entries();
            while let Ok(Some(entry)) = entries.next_dfs() {
                if entry.tag() != gimli::DW_TAG_variable {
                    continue;
                }
                let Some(address) =
                    self.static_address(unit, entry.attr_value(gimli::DW_AT_location))
                else {
                    continue;
                };
                // A definition may point at its declaration for name and type.
                let mut name = self.string(ui, entry.attr_value(gimli::DW_AT_name));
                let mut ty = self.follow(ui, entry.attr_value(gimli::DW_AT_type));
                let origin = entry
                    .attr_value(gimli::DW_AT_specification)
                    .or_else(|| entry.attr_value(gimli::DW_AT_abstract_origin));
                if let Some((oi, off)) = self.follow(ui, origin)
                    && let Ok(decl) = self.units[oi].entry(off)
                {
                    // With LTO the definition sits in an artificial unit.
                    unit_name = &unit_names[oi];
                    name = name.or_else(|| self.string(oi, decl.attr_value(gimli::DW_AT_name)));
                    ty = ty.or_else(|| self.follow(oi, decl.attr_value(gimli::DW_AT_type)));
                }
                let (Some(name), Some((ti, toff))) = (name, ty) else {
                    continue;
                };
                out.push(DwarfVariable {
                    name,
                    unit: unit_name.clone(),
                    address,
                    ty: self.resolve(ti, toff, 0),
                });
            }
        }
        out
    }

    /// `DW_OP_addr` / `DW_OP_addrx` as the whole location expression.
    fn static_address(
        &self,
        unit: &gimli::Unit<Reader<'a>>,
        value: Option<AttributeValue<Reader<'a>>>,
    ) -> Option<u64> {
        let AttributeValue::Exprloc(expr) = value? else {
            return None;
        };
        let mut ops = expr.operations(unit.encoding());
        let address = match ops.next().ok()?? {
            Operation::Address { address } => address,
            Operation::AddressIndex { index } => self.dwarf.address(unit, index).ok()?,
            _ => return None,
        };
        matches!(ops.next(), Ok(None)).then_some(address)
    }

    fn resolve(&self, ui: usize, off: UnitOffset, depth: u32) -> Ty {
        let unit = &self.units[ui];
        let Ok(entry) = unit.entry(off) else {
            return Ty::Opaque { size: 0 };
        };
        if depth > MAX_TYPE_DEPTH {
            return Ty::Opaque { size: 0 };
        }
        let byte_size = entry
            .attr_value(gimli::DW_AT_byte_size)
            .and_then(|a| a.udata_value());
        let inner = |this: &Self| match this.follow(ui, entry.attr_value(gimli::DW_AT_type)) {
            Some((ti, toff)) => this.resolve(ti, toff, depth + 1),
            None => Ty::Opaque { size: 0 },
        };
        match entry.tag() {
            // `typedef enum { .. } mode_t;` names the enumeration.
            gimli::DW_TAG_typedef => match inner(self) {
                Ty::Enum {
                    datatype,
                    size,
                    name,
                    pairs,
                } if name.is_empty() => {
                    let name = self
                        .string(ui, entry.attr_value(gimli::DW_AT_name))
                        .unwrap_or_default();
                    Ty::Enum {
                        datatype,
                        size,
                        name,
                        pairs,
                    }
                }
                ty => ty,
            },
            gimli::DW_TAG_const_type
            | gimli::DW_TAG_volatile_type
            | gimli::DW_TAG_restrict_type
            | gimli::DW_TAG_atomic_type => inner(self),
            gimli::DW_TAG_base_type => {
                let size = byte_size.unwrap_or(0);
                let encoding = match entry.attr_value(gimli::DW_AT_encoding) {
                    Some(AttributeValue::Encoding(enc)) => enc,
                    _ => gimli::DW_ATE_unsigned,
                };
                match scalar_datatype(encoding, size) {
                    Some(datatype) => Ty::Scalar {
                        datatype: datatype.into(),
                        size,
                        is_bool: encoding == gimli::DW_ATE_boolean,
                    },
                    None => Ty::Opaque { size },
                }
            }
            gimli::DW_TAG_pointer_type
            | gimli::DW_TAG_reference_type
            | gimli::DW_TAG_rvalue_reference_type
            | gimli::DW_TAG_ptr_to_member_type => {
                let size = byte_size.unwrap_or(unit.encoding().address_size as u64);
                match scalar_datatype(gimli::DW_ATE_unsigned, size) {
                    Some(datatype) => Ty::Scalar {
                        datatype: datatype.into(),
                        size,
                        is_bool: false,
                    },
                    None => Ty::Opaque { size },
                }
            }
            gimli::DW_TAG_enumeration_type => {
                let mut pairs = Vec::new();
                self.children(ui, off, |child| {
                    if child.tag() != gimli::DW_TAG_enumerator {
                        return;
                    }
                    let value = child.attr_value(gimli::DW_AT_const_value);
                    let value = value.as_ref().and_then(|v| {
                        v.sdata_value()
                            .or_else(|| v.udata_value().map(|u| u as i64))
                    });
                    if let (Some(label), Some(value)) =
                        (self.string(ui, child.attr_value(gimli::DW_AT_name)), value)
                    {
                        pairs.push((value, label));
                    }
                });
                let underlying = match inner(self) {
                    Ty::Scalar { datatype, size, .. } => Some((datatype, size)),
                    _ => None,
                };
                let size = byte_size.or(underlying.as_ref().map(|u| u.1)).unwrap_or(4);
                let signed = pairs.iter().any(|p| p.0 < 0);
                let datatype = match underlying {
                    Some((datatype, usize_)) if usize_ == size => datatype,
                    _ => match scalar_datatype(
                        if signed {
                            gimli::DW_ATE_signed
                        } else {
                            gimli::DW_ATE_unsigned
                        },
                        size,
                    ) {
                        Some(d) => d.to_string(),
                        None => return Ty::Opaque { size },
                    },
                };
                // An unsigned enumerator above i64::MAX / a signed one read as
                // unsigned: bring the values into the range of the datatype.
                let bits = size * 8;
                if bits < 64 {
                    let is_signed =
                        matches!(datatype.as_str(), "SBYTE" | "SWORD" | "SLONG" | "A_INT64");
                    for pair in &mut pairs {
                        let raw = (pair.0 as u64) & ((1u64 << bits) - 1);
                        pair.0 = if is_signed && raw >> (bits - 1) == 1 {
                            raw as i64 - (1i64 << bits)
                        } else {
                            raw as i64
                        };
                    }
                }
                let name = self
                    .string(ui, entry.attr_value(gimli::DW_AT_name))
                    .unwrap_or_default();
                Ty::Enum {
                    datatype,
                    size,
                    name,
                    pairs,
                }
            }
            gimli::DW_TAG_array_type => {
                let mut dims = Vec::new();
                self.children(ui, off, |child| {
                    if child.tag() != gimli::DW_TAG_subrange_type {
                        return;
                    }
                    let count = child
                        .attr_value(gimli::DW_AT_count)
                        .and_then(|a| a.udata_value());
                    let upper = child.attr_value(gimli::DW_AT_upper_bound).and_then(|a| {
                        a.sdata_value()
                            .or_else(|| a.udata_value().map(|u| u as i64))
                    });
                    dims.push(count.or(upper.map(|u| (u + 1).max(0) as u64)).unwrap_or(0));
                });
                if dims.is_empty() {
                    dims.push(0);
                }
                match inner(self) {
                    Ty::Array {
                        elem,
                        dims: inner_dims,
                    } => {
                        dims.extend(inner_dims);
                        Ty::Array { elem, dims }
                    }
                    elem => Ty::Array {
                        elem: Box::new(elem),
                        dims,
                    },
                }
            }
            gimli::DW_TAG_structure_type | gimli::DW_TAG_class_type | gimli::DW_TAG_union_type => {
                let mut members = Vec::new();
                self.children(ui, off, |child| {
                    if child.tag() != gimli::DW_TAG_member
                        && child.tag() != gimli::DW_TAG_inheritance
                    {
                        return;
                    }
                    if child.attr_value(gimli::DW_AT_external).is_some()
                        || child.attr_value(gimli::DW_AT_declaration).is_some()
                    {
                        return;
                    }
                    let Some((ti, toff)) = self.follow(ui, child.attr_value(gimli::DW_AT_type))
                    else {
                        return;
                    };
                    let ty = self.resolve(ti, toff, depth + 1);
                    let mut offset = match child.attr_value(gimli::DW_AT_data_member_location) {
                        // DWARF 2/3 write the offset as `DW_OP_plus_uconst n`.
                        Some(AttributeValue::Exprloc(expr)) => {
                            let mut ops = expr.operations(unit.encoding());
                            match (ops.next(), ops.next()) {
                                (Ok(Some(Operation::PlusConstant { value })), Ok(None)) => value,
                                _ => return,
                            }
                        }
                        Some(AttributeValue::LocationListsRef(_)) => return,
                        Some(v) => v.udata_value().unwrap_or(0),
                        None => 0,
                    };
                    let mut bits = None;
                    if let Some(width) = child
                        .attr_value(gimli::DW_AT_bit_size)
                        .and_then(|a| a.udata_value())
                    {
                        let storage = child
                            .attr_value(gimli::DW_AT_byte_size)
                            .and_then(|a| a.udata_value())
                            .unwrap_or(ty.size());
                        let storage_bits = storage * 8;
                        if storage_bits == 0 || width == 0 || width > storage_bits {
                            return;
                        }
                        if let Some(bit) = child
                            .attr_value(gimli::DW_AT_data_bit_offset)
                            .and_then(|a| a.udata_value())
                        {
                            // DWARF 4+: bit offset from the start of the structure.
                            offset = bit / storage_bits * storage;
                            let within = bit % storage_bits;
                            if within + width > storage_bits {
                                return;
                            }
                            bits = Some((
                                if self.little_endian {
                                    within
                                } else {
                                    storage_bits - within - width
                                },
                                width,
                            ));
                        } else {
                            // DWARF 2/3: offset from the most significant bit of the storage unit.
                            let from_msb = child
                                .attr_value(gimli::DW_AT_bit_offset)
                                .and_then(|a| a.udata_value())
                                .unwrap_or(0);
                            if from_msb + width > storage_bits {
                                return;
                            }
                            bits = Some((storage_bits - from_msb - width, width));
                        }
                    }
                    let name = if child.tag() == gimli::DW_TAG_inheritance {
                        String::new()
                    } else {
                        self.string(ui, child.attr_value(gimli::DW_AT_name))
                            .unwrap_or_default()
                    };
                    members.push(Member {
                        name,
                        offset,
                        ty,
                        bits,
                    });
                });
                Ty::Record {
                    size: byte_size.unwrap_or(0),
                    members,
                }
            }
            _ => Ty::Opaque {
                size: byte_size.unwrap_or(0),
            },
        }
    }

    fn children(
        &self,
        ui: usize,
        off: UnitOffset,
        mut each: impl FnMut(&gimli::DebuggingInformationEntry<Reader<'a>>),
    ) {
        let unit = &self.units[ui];
        let Ok(mut tree) = unit.entries_tree(Some(off)) else {
            return;
        };
        let Ok(root) = tree.root() else { return };
        let mut children = root.children();
        while let Ok(Some(node)) = children.next() {
            each(node.entry());
        }
    }
}

fn scalar_datatype(encoding: gimli::DwAte, size: u64) -> Option<&'static str> {
    Some(match (encoding, size) {
        (gimli::DW_ATE_float, 2) => "FLOAT16_IEEE",
        (gimli::DW_ATE_float, 4) => "FLOAT32_IEEE",
        (gimli::DW_ATE_float, 8) => "FLOAT64_IEEE",
        (gimli::DW_ATE_float, _) | (gimli::DW_ATE_complex_float, _) => return None,
        (gimli::DW_ATE_signed, 1) | (gimli::DW_ATE_signed_char, 1) => "SBYTE",
        (gimli::DW_ATE_signed, 2) => "SWORD",
        (gimli::DW_ATE_signed, 4) => "SLONG",
        (gimli::DW_ATE_signed, 8) => "A_INT64",
        (_, 1) => "UBYTE",
        (_, 2) => "UWORD",
        (_, 4) => "ULONG",
        (_, 8) => "A_UINT64",
        _ => return None,
    })
}

/// Flatten a type into A2L objects named `var`, `var.member`, `var[2].member`.
fn expand(
    name: &str,
    offset: u64,
    ty: &Ty,
    bits: Option<(u64, u64)>,
    base: &RawSymbol,
    out: &mut Vec<RawSymbol>,
    warnings: &mut Vec<String>,
) {
    let leaf = |datatype: &str, size: u64, dims: &[u64]| RawSymbol {
        name: name.to_string(),
        address: base.address + offset,
        size: size * dims.iter().product::<u64>(),
        datatype: datatype.to_string(),
        dims: dims.iter().map(|d| *d as usize).collect(),
        bit_mask: bits.map(|(shift, width)| (u64::MAX >> (64 - width)) << shift),
        symbol_offset: offset,
        ..base.clone()
    };
    match ty {
        Ty::Scalar {
            datatype,
            size,
            is_bool,
        } => {
            let mut s = leaf(datatype, *size, &[]);
            s.is_bool = *is_bool;
            out.push(s);
        }
        Ty::Enum {
            datatype,
            size,
            name: enum_name,
            pairs,
        } => {
            let mut s = leaf(datatype, *size, &[]);
            if !pairs.is_empty() {
                let label = if enum_name.is_empty() {
                    name
                } else {
                    enum_name
                };
                s.vtab = Some(VerbTable {
                    name: format!("VT_{}", sanitize(label)),
                    pairs: pairs.clone(),
                });
            }
            out.push(s);
        }
        Ty::Array { elem, dims } => {
            let count: u64 = dims.iter().product();
            if count == 0 {
                warnings.push(format!("{name}: array without a length, skipped"));
                return;
            }
            match elem.as_ref() {
                Ty::Scalar {
                    datatype,
                    size,
                    is_bool,
                } => {
                    let mut s = leaf(datatype, *size, dims);
                    s.is_bool = *is_bool;
                    out.push(s);
                }
                Ty::Enum {
                    datatype,
                    size,
                    name: enum_name,
                    pairs,
                } => {
                    let mut s = leaf(datatype, *size, dims);
                    if !pairs.is_empty() {
                        let label = if enum_name.is_empty() {
                            name
                        } else {
                            enum_name
                        };
                        s.vtab = Some(VerbTable {
                            name: format!("VT_{}", sanitize(label)),
                            pairs: pairs.clone(),
                        });
                    }
                    out.push(s);
                }
                Ty::Record { size, .. } => {
                    if count > MAX_STRUCT_ELEMENTS {
                        warnings.push(format!("{name}: {count} structures, only the first {MAX_STRUCT_ELEMENTS} are listed"));
                    }
                    for i in 0..count.min(MAX_STRUCT_ELEMENTS) {
                        let mut index = String::new();
                        let mut rest = i;
                        let mut stride = count;
                        for d in dims {
                            stride /= d;
                            index.push_str(&format!("[{}]", rest / stride));
                            rest %= stride;
                        }
                        expand(
                            &format!("{name}{index}"),
                            offset + i * size,
                            elem,
                            None,
                            base,
                            out,
                            warnings,
                        );
                    }
                }
                _ => warnings.push(format!("{name}: array of an unsupported type, skipped")),
            }
        }
        Ty::Record { members, .. } => {
            for m in members {
                let child = if m.name.is_empty() {
                    name.to_string()
                } else {
                    format!("{name}.{}", m.name)
                };
                if m.bits.is_some() && !matches!(m.ty, Ty::Scalar { .. } | Ty::Enum { .. }) {
                    continue;
                }
                expand(
                    &child,
                    offset + m.offset,
                    &m.ty,
                    m.bits,
                    base,
                    out,
                    warnings,
                );
            }
        }
        Ty::Opaque { size } => {
            warnings.push(format!("{name}: unsupported type of {size} bytes, skipped"))
        }
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}
