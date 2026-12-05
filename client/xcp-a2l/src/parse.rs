use crate::{
    Characteristic, CompuMethod, Event, Measurement, MemorySegment, Module, VerbTable,
    datatype_size,
};

pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            continue;
        }
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b[i] == b'"' {
            i += 1;
            let start = i;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = i.min(b.len());
            out.push(
                String::from_utf8_lossy(&b[start..i])
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\"),
            );
            i = (i + 1).min(b.len());
            continue;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() {
            i += 1;
        }
        out.push(String::from_utf8_lossy(&b[start..i]).into_owned());
    }
    out
}

fn take_until<'a>(tokens: &'a [String], i: &mut usize, end: &str) -> &'a [String] {
    let start = *i;
    let mut depth = 1;
    while *i + 1 < tokens.len() {
        if tokens[*i] == "/begin" {
            depth += 1;
        } else if tokens[*i] == "/end" {
            depth -= 1;
            if depth == 0 && tokens[*i + 1] == end {
                let body = &tokens[start..*i];
                *i += 2;
                return body;
            }
        }
        *i += 1;
    }
    *i = tokens.len();
    &tokens[start..]
}

fn parse_num(s: &str) -> f64 {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).unwrap_or(0) as f64
    } else {
        s.parse().unwrap_or(0.0)
    }
}

/// Optional keywords MEASUREMENT and CHARACTERISTIC share.
#[derive(Default)]
struct Extra {
    dims: Vec<usize>,
    bit_mask: Option<u64>,
    symbol: String,
    symbol_offset: u64,
}

impl Extra {
    /// Consume the keyword at `body[*k]` when it is one of ours.
    fn take(&mut self, body: &[String], k: &mut usize) -> bool {
        match body[*k].as_str() {
            "MATRIX_DIM" => {
                *k += 1;
                self.dims.clear();
                while *k < body.len()
                    && body[*k].bytes().all(|b| b.is_ascii_digit())
                    && !body[*k].is_empty()
                {
                    self.dims.push(body[*k].parse().unwrap_or(1));
                    *k += 1;
                }
                true
            }
            "BIT_MASK" if *k + 1 < body.len() => {
                self.bit_mask = Some(parse_addr(&body[*k + 1]));
                *k += 2;
                true
            }
            "SYMBOL_LINK" if *k + 2 < body.len() => {
                self.symbol = body[*k + 1].clone();
                self.symbol_offset = parse_addr(&body[*k + 2]);
                *k += 3;
                true
            }
            _ => false,
        }
    }
}

fn parse_addr(s: &str) -> u64 {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).unwrap_or(0),
        None => s.parse().unwrap_or_else(|_| parse_num(s) as u64),
    }
}

pub fn parse_a2l(text: &str) -> Result<Module, String> {
    let tokens = tokenize(text);
    let mut module = Module {
        name: "MODULE".into(),
        description: String::new(),
        little_endian: true,
        compu: Vec::new(),
        vtabs: Vec::new(),
        segments: Vec::new(),
        measurements: Vec::new(),
        characteristics: Vec::new(),
        events: Vec::new(),
    };
    let mut layouts = Vec::new();
    walk(&tokens, &mut module, &mut layouts);
    if module.measurements.is_empty()
        && module.characteristics.is_empty()
        && module.compu.is_empty()
    {
        return Err("no MEASUREMENT, CHARACTERISTIC, or COMPU_METHOD in A2L".into());
    }
    for m in &mut module.measurements {
        // `#3` is the channel of a FIXED_EVENT_LIST read before the events.
        if let Some(channel) = m
            .event
            .strip_prefix('#')
            .and_then(|c| c.parse::<u16>().ok())
        {
            m.event = module
                .events
                .iter()
                .find(|e| e.channel == channel)
                .map(|e| e.name.clone())
                .unwrap_or_default();
        }
        if m.event.is_empty() {
            m.event = module
                .events
                .first()
                .map(|e| e.name.clone())
                .unwrap_or_else(|| "10ms".into());
        }
    }
    Ok(module)
}

fn walk(tokens: &[String], module: &mut Module, layouts: &mut Vec<(String, String)>) {
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i] == "/begin" && i + 1 < tokens.len() {
            let kind = tokens[i + 1].clone();
            i += 2;
            let body = take_until(tokens, &mut i, &kind);
            apply_block(&kind, body, module, layouts);
        } else {
            i += 1;
        }
    }
}

fn apply_block(
    kind: &str,
    body: &[String],
    module: &mut Module,
    layouts: &mut Vec<(String, String)>,
) {
    match kind {
        "MOD_COMMON" => {
            if body
                .iter()
                .any(|t| t == "MSB_LAST" || t == "BYTE_ORDER_MSB_LAST")
            {
                module.little_endian = true;
            }
            if body
                .iter()
                .any(|t| t == "MSB_FIRST" || t == "BYTE_ORDER_MSB_FIRST")
            {
                module.little_endian = false;
            }
        }
        "COMPU_METHOD" if body.len() >= 5 => {
            let mut factor = 1.0;
            let mut offset = 0.0;
            if let Some(p) = body.iter().position(|t| t == "COEFFS_LINEAR")
                && p + 2 < body.len()
            {
                factor = parse_num(&body[p + 1]);
                offset = parse_num(&body[p + 2]);
            }
            let vtab = body
                .iter()
                .position(|t| t == "COMPU_TAB_REF")
                .and_then(|p| body.get(p + 1))
                .cloned()
                .unwrap_or_default();
            module.compu.push(CompuMethod {
                name: body[0].clone(),
                unit: body[4].clone(),
                factor,
                offset,
                vtab,
            });
        }
        "COMPU_VTAB" if body.len() >= 4 => {
            let pairs = body[4..]
                .as_chunks::<2>()
                .0
                .iter()
                .take(parse_num(&body[3]) as usize)
                .map(|p| (parse_num(&p[0]) as i64, p[1].clone()))
                .collect();
            module.vtabs.push(VerbTable {
                name: body[0].clone(),
                pairs,
            });
        }
        "MEMORY_SEGMENT" if body.len() >= 7 => {
            module.segments.push(MemorySegment {
                name: body[0].clone(),
                address: parse_addr(&body[5]),
                size: parse_addr(&body[6]),
                writable: body[3] == "RAM",
                executable: body[2] == "CODE",
            });
        }
        "RECORD_LAYOUT" if !body.is_empty() => {
            // Skip the name: `RL_FLOAT32_IEEE` is not the datatype.
            let dtype = body[1..]
                .iter()
                .find(|t| {
                    let t = t.as_str();
                    t.contains("FLOAT")
                        || matches!(
                            t,
                            "UBYTE"
                                | "SBYTE"
                                | "UWORD"
                                | "SWORD"
                                | "ULONG"
                                | "SLONG"
                                | "A_UINT64"
                                | "A_INT64"
                        )
                })
                .cloned()
                .unwrap_or_else(|| "UBYTE".into());
            layouts.push((body[0].clone(), dtype));
        }
        "MEASUREMENT" if body.len() >= 8 => {
            let mut address = 0u64;
            let mut length = datatype_size(&body[2]);
            let mut unit = String::new();
            let mut event = String::new();
            let mut extra = Extra::default();
            let mut k = 8;
            while k < body.len() {
                if body[k] == "ECU_ADDRESS" && k + 1 < body.len() {
                    address = parse_addr(&body[k + 1]);
                    k += 2;
                } else if body[k] == "FIXED_EVENT_LIST"
                    && k + 2 < body.len()
                    && body[k + 1] == "EVENT"
                {
                    event = format!("#{}", parse_num(&body[k + 2]) as u16);
                    k += 3;
                } else if extra.take(body, &mut k) {
                    if !extra.dims.is_empty() {
                        length = datatype_size(&body[2]) * extra.dims.iter().product::<usize>();
                    }
                } else if body[k] == "PHYS_UNIT" && k + 1 < body.len() {
                    unit = body[k + 1].clone();
                    k += 2;
                } else {
                    k += 1;
                }
            }
            module.measurements.push(Measurement {
                name: body[0].clone(),
                description: body[1].clone(),
                datatype: body[2].clone(),
                compu: body[3].clone(),
                unit,
                address,
                length,
                lower: parse_num(&body[6]),
                upper: parse_num(&body[7]),
                event,
                dims: extra.dims,
                bit_mask: extra.bit_mask,
                symbol: extra.symbol,
                symbol_offset: extra.symbol_offset,
            });
        }
        "CHARACTERISTIC" if body.len() >= 9 => {
            let layout = &body[4];
            let found = layouts
                .iter()
                .find(|(n, _)| n == layout)
                .map(|(_, t)| t.clone());
            let datatype = found.unwrap_or_else(|| "FLOAT32_IEEE".into());
            let mut extra = Extra::default();
            let mut k = 9;
            while k < body.len() {
                if body[k] == "NUMBER" && k + 1 < body.len() {
                    extra.dims = vec![parse_num(&body[k + 1]) as usize];
                    k += 2;
                } else if !extra.take(body, &mut k) {
                    k += 1;
                }
            }
            module.characteristics.push(Characteristic {
                name: body[0].clone(),
                description: body[1].clone(),
                kind: body[2].clone(),
                datatype: datatype.clone(),
                compu: body[6].clone(),
                address: parse_addr(&body[3]),
                length: datatype_size(&datatype) * extra.dims.iter().product::<usize>().max(1),
                lower: parse_num(&body[7]),
                upper: parse_num(&body[8]),
                dims: extra.dims,
                bit_mask: extra.bit_mask,
                symbol: extra.symbol,
                symbol_offset: extra.symbol_offset,
            });
        }
        "EVENT" if body.len() >= 3 => {
            module.events.push(Event {
                name: body[0].clone(),
                channel: parse_num(&body[2]) as u16,
                cycle: body.get(5).map(|s| parse_num(s) as u32).unwrap_or(0),
            });
        }
        "MODULE" if body.len() >= 2 => {
            module.name = body[0].clone();
            module.description = body[1].clone();
            walk(&body[2..], module, layouts);
        }
        "PROJECT" | "MODULE" | "MOD_PAR" | "IF_DATA" | "DAQ" => walk(body, module, layouts),
        _ => {}
    }
}
