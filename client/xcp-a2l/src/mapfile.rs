use crate::RawSymbol;

/// GNU ld map lines: `0xADDR  0xSIZE  symbol` or a bare address line for a symbol.
pub fn symbols_from_map(text: &str) -> Vec<RawSymbol> {
    let mut out = Vec::new();
    let mut section: Option<String> = None;
    let mut section_addr = 0u64;
    let mut section_size = 0u64;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if let Some(name) = parts.first().and_then(|p| data_section_name(p)) {
            section = Some(name.to_string());
            section_addr = 0;
            section_size = 0;
            continue;
        }
        if parts.len() >= 3 && parts[0].starts_with("0x") && parts[1].starts_with("0x") {
            if section.is_some() && section_size == 0 {
                section_addr = parse_hex(parts[0]);
                section_size = parse_hex(parts[1]);
            }
            if is_ident(parts[2]) {
                push_symbol(&mut out, parts[2], parse_hex(parts[0]), parse_hex(parts[1]));
            }
            continue;
        }
        if parts.len() == 2 && parts[0].starts_with("0x") && is_ident(parts[1]) {
            if section.as_deref() == Some(parts[1]) {
                let size = if section_size != 0 { section_size } else { 0 };
                push_symbol(&mut out, parts[1], parse_hex(parts[0]), size);
            }
        }
    }
    let _ = section_addr;
    out
}

fn data_section_name(token: &str) -> Option<&str> {
    for prefix in [".data.", ".bss.", ".rodata."] {
        if let Some(name) = token.strip_prefix(prefix) {
            if is_ident(name) {
                return Some(name);
            }
        }
    }
    None
}

fn push_symbol(out: &mut Vec<RawSymbol>, name: &str, address: u64, size: u64) {
    if address == 0 || !is_ident(name) {
        return;
    }
    push_unique(
        out,
        RawSymbol {
            name: name.to_string(),
            address,
            size,
            datatype: datatype_for_size(size),
            is_cal: false,
            event: String::new(),
        },
    );
}

fn is_ident(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => chars.all(|c| c.is_ascii_alphanumeric() || c == '_'),
        _ => false,
    }
}

/// `nm -S` lines: `address size type name`.
pub fn symbols_from_nm(text: &str) -> Vec<RawSymbol> {
    let mut out = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() == 4 && parts[2].chars().all(|c| "bBdDgGsS".contains(c)) {
            let size = parse_hex(parts[1]);
            push_unique(
                &mut out,
                RawSymbol {
                    name: parts[3].to_string(),
                    address: parse_hex(parts[0]),
                    size,
                    datatype: datatype_for_size(size),
                    is_cal: false,
                    event: String::new(),
                },
            );
        }
    }
    out
}

fn push_unique(out: &mut Vec<RawSymbol>, sym: RawSymbol) {
    if out.iter().any(|s| s.name == sym.name) {
        return;
    }
    out.push(sym);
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
