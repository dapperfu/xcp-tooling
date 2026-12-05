use crate::{Module, datatype_size};

/// A2L number: integers in full, everything else in exponent form.
fn num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{v:.0}")
    } else {
        format!("{v:e}")
    }
}

fn text(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn dims(d: &[usize]) -> String {
    d.iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn write_a2l(module: &Module) -> String {
    let mut out = String::new();
    out.push_str("ASAP2_VERSION 1 71\n");
    out.push_str(&format!(
        "/begin PROJECT {} \"{}\"\n",
        module.name,
        text(&module.description)
    ));
    out.push_str(&format!(
        "  /begin MODULE {} \"{}\"\n",
        module.name,
        text(&module.description)
    ));
    out.push_str("    /begin MOD_COMMON \"\"\n");
    out.push_str(if module.little_endian {
        "      BYTE_ORDER MSB_LAST\n"
    } else {
        "      BYTE_ORDER MSB_FIRST\n"
    });
    out.push_str("    /end MOD_COMMON\n");
    if !module.segments.is_empty() {
        out.push_str("    /begin MOD_PAR \"\"\n");
        for seg in &module.segments {
            let (prg, memory) = match (seg.writable, seg.executable && !seg.writable) {
                (true, _) => ("VARIABLES", "RAM"),
                (false, true) => ("CODE", "FLASH"),
                (false, false) => ("DATA", "FLASH"),
            };
            out.push_str(&format!(
                "      /begin MEMORY_SEGMENT {} \"\" {prg} {memory} INTERN 0x{:08X} 0x{:X} -1 -1 -1 -1 -1 /end MEMORY_SEGMENT\n",
                seg.name, seg.address, seg.size
            ));
        }
        out.push_str("    /end MOD_PAR\n");
    }
    out.push_str("    /begin IF_DATA XCP\n");
    out.push_str("      /begin DAQ DYNAMIC 0 2 0 OPTIMISATION_TYPE_DEFAULT ADDRESS_EXTENSION_FREE IDENTIFICATION_FIELD_TYPE_ABSOLUTE GRANULARITY_ODT_ENTRY_SIZE_DAQ_BYTE 0xF8 NO_OVERLOAD_INDICATION\n");
    for ev in &module.events {
        out.push_str(&format!(
            "        /begin EVENT \"{}\" \"{}\" {} DAQ 0xFF {} 6 0 /end EVENT\n",
            text(&ev.name),
            text(&ev.name),
            ev.channel,
            ev.cycle
        ));
    }
    out.push_str("      /end DAQ\n");
    out.push_str("    /end IF_DATA\n");
    for c in &module.compu {
        if c.vtab.is_empty() {
            out.push_str(&format!(
                "    /begin COMPU_METHOD {} \"\" LINEAR \"%6.3\" \"{}\"\n      COEFFS_LINEAR {} {}\n    /end COMPU_METHOD\n",
                c.name,
                text(&c.unit),
                c.factor,
                c.offset
            ));
        } else {
            out.push_str(&format!(
                "    /begin COMPU_METHOD {} \"\" TAB_VERB \"%.0\" \"\"\n      COMPU_TAB_REF {}\n    /end COMPU_METHOD\n",
                c.name, c.vtab
            ));
        }
    }
    for table in &module.vtabs {
        out.push_str(&format!(
            "    /begin COMPU_VTAB {} \"\" TAB_VERB {}\n",
            table.name,
            table.pairs.len()
        ));
        for (value, label) in &table.pairs {
            out.push_str(&format!("      {value} \"{}\"\n", text(label)));
        }
        out.push_str("    /end COMPU_VTAB\n");
    }
    let mut layouts: Vec<&str> = Vec::new();
    for c in &module.characteristics {
        if !layouts.contains(&c.datatype.as_str()) {
            layouts.push(&c.datatype);
        }
    }
    for dtype in &layouts {
        out.push_str(&format!(
            "    /begin RECORD_LAYOUT RL_{dtype} FNC_VALUES 1 {dtype} ROW_DIR DIRECT /end RECORD_LAYOUT\n"
        ));
    }
    for m in &module.measurements {
        out.push_str(&format!(
            "    /begin MEASUREMENT {} \"{}\" {} {} 0 0 {} {}\n      ECU_ADDRESS 0x{:08X}\n",
            m.name,
            text(&m.description),
            m.datatype,
            m.compu,
            num(m.lower),
            num(m.upper),
            m.address
        ));
        if !m.unit.is_empty() {
            out.push_str(&format!("      PHYS_UNIT \"{}\"\n", text(&m.unit)));
        }
        if !m.dims.is_empty() {
            out.push_str(&format!("      MATRIX_DIM {}\n", dims(&m.dims)));
        } else {
            // A parsed A2L only kept the byte length.
            let count = m.length / datatype_size(&m.datatype).max(1);
            if count > 1 {
                out.push_str(&format!("      MATRIX_DIM {count}\n"));
            }
        }
        if let Some(mask) = m.bit_mask {
            out.push_str(&format!("      BIT_MASK 0x{mask:X}\n"));
        }
        if !m.symbol.is_empty() {
            out.push_str(&format!(
                "      SYMBOL_LINK \"{}\" {}\n",
                text(&m.symbol),
                m.symbol_offset
            ));
        }
        if let Some(ev) = module.events.iter().find(|e| e.name == m.event) {
            out.push_str(&format!(
                "      /begin IF_DATA XCP /begin DAQ_EVENT FIXED_EVENT_LIST EVENT {} /end DAQ_EVENT /end IF_DATA\n",
                ev.channel
            ));
        }
        out.push_str("    /end MEASUREMENT\n");
    }
    for c in &module.characteristics {
        out.push_str(&format!(
            "    /begin CHARACTERISTIC {} \"{}\" {} 0x{:08X} RL_{} 0 {} {} {}\n",
            c.name,
            text(&c.description),
            c.kind,
            c.address,
            c.datatype,
            c.compu,
            num(c.lower),
            num(c.upper)
        ));
        if !c.dims.is_empty() {
            out.push_str(&format!("      MATRIX_DIM {}\n", dims(&c.dims)));
        }
        if let Some(mask) = c.bit_mask {
            out.push_str(&format!("      BIT_MASK 0x{mask:X}\n"));
        }
        if !c.symbol.is_empty() {
            out.push_str(&format!(
                "      SYMBOL_LINK \"{}\" {}\n",
                text(&c.symbol),
                c.symbol_offset
            ));
        }
        out.push_str("    /end CHARACTERISTIC\n");
    }
    out.push_str("  /end MODULE\n/end PROJECT\n");
    out
}
