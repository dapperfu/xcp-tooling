//! Linker map files: GNU ld (`-Wl,-Map`) and LLVM lld, plus `nm -S` listings.
//!
//! A map carries addresses and the memory regions but no types. With an ELF it
//! is the cross-check that both files come from the same link and the source of
//! `MEMORY_SEGMENT`; alone it yields variables whose type is guessed from size.

use crate::{MemorySegment, RawSymbol};

#[derive(Clone, Debug, Default)]
pub struct MapInfo {
    pub symbols: Vec<RawSymbol>,
    pub segments: Vec<MemorySegment>,
}

pub fn symbols_from_map(text: &str) -> Vec<RawSymbol> {
    parse_map(text).symbols
}

pub fn parse_map(text: &str) -> MapInfo {
    let lld = text.lines().take(3).any(|l| {
        let t: Vec<&str> = l.split_whitespace().collect();
        t.first() == Some(&"VMA") && t.contains(&"Symbol")
    });
    if lld {
        parse_lld(text)
    } else {
        parse_gnu(text)
    }
}

fn parse_gnu(text: &str) -> MapInfo {
    #[derive(PartialEq)]
    enum Part {
        Preamble,
        Memory,
        Layout,
    }
    let mut info = MapInfo::default();
    // A map without the section headers is taken as layout lines only.
    let mut part = if text.contains("Linker script and memory map") {
        Part::Preamble
    } else {
        Part::Layout
    };
    // Input section whose address is on the next line.
    let mut wrapped: Option<String> = None;
    // Input section the following symbol lines belong to.
    let mut input: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim_end();
        if trimmed == "Memory Configuration" {
            part = Part::Memory;
            continue;
        }
        if trimmed == "Linker script and memory map" {
            part = Part::Layout;
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        match part {
            Part::Preamble => {}
            Part::Memory => {
                if tokens.len() >= 3
                    && is_hex(tokens[1])
                    && is_hex(tokens[2])
                    && tokens[0] != "*default*"
                {
                    let attrs = tokens.get(3).copied().unwrap_or("");
                    info.segments.push(MemorySegment {
                        name: tokens[0].to_string(),
                        address: parse_hex(tokens[1]),
                        size: parse_hex(tokens[2]),
                        writable: attrs.contains('w') || attrs.is_empty(),
                        executable: attrs.contains('x'),
                    });
                }
            }
            Part::Layout => {
                if tokens.is_empty() {
                    continue;
                }
                if tokens[0].starts_with("OUTPUT(") || trimmed == "Cross Reference Table" {
                    break;
                }
                let indent = line.len() - line.trim_start().len();
                if is_hex(tokens[0]) {
                    if let Some(name) = wrapped.take() {
                        // ` .bss.name\n   0xADDR 0xSIZE file.o`
                        if tokens.len() >= 2 && is_hex(tokens[1]) {
                            section_symbol(
                                &mut info.symbols,
                                &name,
                                parse_hex(tokens[0]),
                                parse_hex(tokens[1]),
                            );
                            input = Some(name);
                            continue;
                        }
                    }
                    if tokens.len() == 2
                        && is_ident(tokens[1])
                        && input.as_deref().is_some_and(is_data_section)
                    {
                        // `   0xADDR   symbol`
                        push_symbol(&mut info.symbols, tokens[1], parse_hex(tokens[0]), 0);
                    } else if tokens.len() == 3
                        && is_hex(tokens[1])
                        && is_ident(tokens[2])
                        && input.is_none()
                    {
                        // `0xADDR 0xSIZE symbol`, the hand-written short form.
                        push_symbol(
                            &mut info.symbols,
                            tokens[2],
                            parse_hex(tokens[0]),
                            parse_hex(tokens[1]),
                        );
                    }
                    continue;
                }
                wrapped = None;
                if indent == 0 {
                    // Output section or a linker script statement.
                    input = None;
                    continue;
                }
                if indent == 1 && !tokens[0].starts_with('*') {
                    if tokens.len() == 1 {
                        wrapped = Some(tokens[0].to_string());
                        input = None;
                    } else if tokens.len() >= 3 && is_hex(tokens[1]) && is_hex(tokens[2]) {
                        section_symbol(
                            &mut info.symbols,
                            tokens[0],
                            parse_hex(tokens[1]),
                            parse_hex(tokens[2]),
                        );
                        input = Some(tokens[0].to_string());
                    }
                }
            }
        }
    }
    info
}

/// lld: `VMA LMA Size Align Out In Symbol`, nesting shown by indentation.
fn parse_lld(text: &str) -> MapInfo {
    let mut info = MapInfo::default();
    let mut data = false;
    for line in text.lines().skip(1) {
        let mut rest = line;
        let mut fields = [""; 4];
        for field in &mut fields {
            rest = rest.trim_start();
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            *field = &rest[..end];
            rest = &rest[end..];
        }
        // One separating space, then 0 / 8 / 16 spaces for out / in / symbol.
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        let indent = rest.len() - rest.trim_start().len();
        let item = rest.trim();
        let (Ok(address), Ok(size)) = (
            u64::from_str_radix(fields[0], 16),
            u64::from_str_radix(fields[2], 16),
        ) else {
            continue;
        };
        if indent < 8 {
            data = false;
        } else if indent < 16 {
            // `file.o:(.data.name)`
            let section = item
                .rsplit_once(":(")
                .map(|(_, s)| s.trim_end_matches(')'))
                .unwrap_or(item);
            data = is_data_section(section);
        } else if data && is_ident(item) {
            push_symbol(&mut info.symbols, item, address, size);
        }
    }
    info
}

const DATA_PREFIXES: [&str; 12] = [
    ".data.rel.ro.local.",
    ".data.rel.ro.",
    ".data.rel.local.",
    ".data.rel.",
    ".data.",
    ".bss.",
    ".rodata.",
    ".sdata2.",
    ".sdata.",
    ".sbss2.",
    ".sbss.",
    ".noinit.",
];

const CODE_PREFIXES: [&str; 26] = [
    ".text",
    ".init",
    ".fini",
    ".plt",
    ".vectors",
    ".isr_vector",
    ".literal",
    ".iram",
    ".glue",
    ".vfp11",
    ".ARM",
    ".eh_frame",
    ".debug",
    ".comment",
    ".stab",
    ".note",
    ".gnu",
    ".rel",
    ".dyn",
    ".hash",
    ".interp",
    ".got",
    ".jcr",
    ".ctors",
    ".dtors",
    ".preinit_array",
];

fn is_data_section(name: &str) -> bool {
    name != "xcp_symbols" && !CODE_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// With `-fdata-sections` the input section `.bss.counter` is the variable
/// `counter`, also for statics the map does not list by name.
fn section_symbol(out: &mut Vec<RawSymbol>, section: &str, address: u64, size: u64) {
    // `.rodata.str1.1` and `.rodata.cst8` are merged literals, not variables.
    if size == 0 || section.starts_with(".rodata.str") || section.starts_with(".rodata.cst") {
        return;
    }
    let Some(name) = DATA_PREFIXES.iter().find_map(|p| section.strip_prefix(p)) else {
        return;
    };
    // Function-local statics: `.bss.name.1234`.
    let name = match name.rsplit_once('.') {
        Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => name,
    };
    if is_ident(name) {
        push_symbol(out, name, address, size);
    }
}

fn push_symbol(out: &mut Vec<RawSymbol>, name: &str, address: u64, size: u64) {
    if address == 0 || !is_ident(name) {
        return;
    }
    if let Some(existing) = out
        .iter_mut()
        .find(|s| s.name == name && s.address == address)
    {
        if existing.size == 0 {
            existing.size = size;
            existing.datatype = datatype_for_size(size);
        }
        return;
    }
    out.push(RawSymbol {
        name: name.to_string(),
        symbol: name.to_string(),
        address,
        size,
        datatype: datatype_for_size(size),
        ..RawSymbol::default()
    });
}

fn is_ident(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

/// `nm -S` lines: `address size type name`.
pub fn symbols_from_nm(text: &str) -> Vec<RawSymbol> {
    let mut out = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() == 4 && parts[2].chars().all(|c| "bBdDgGsSrRcC".contains(c)) {
            push_symbol(&mut out, parts[3], parse_hex(parts[0]), parse_hex(parts[1]));
        }
    }
    out
}

fn is_hex(s: &str) -> bool {
    s.strip_prefix("0x")
        .is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn parse_hex(s: &str) -> u64 {
    let s = s.trim_start_matches("0x").trim_start_matches("0X");
    u64::from_str_radix(s, 16).unwrap_or(0)
}

pub fn datatype_for_size(size: u64) -> String {
    match size {
        1 => "UBYTE",
        2 => "UWORD",
        4 => "ULONG",
        8 => "A_UINT64",
        _ => "UBYTE",
    }
    .into()
}
