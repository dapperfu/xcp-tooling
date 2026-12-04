use crate::{Module, datatype_size};

pub fn write_a2l(module: &Module) -> String {
    let mut out = String::new();
    out.push_str("ASAP2_VERSION 1 71\n");
    out.push_str(&format!("/begin PROJECT {} \"{}\"\n", module.name, module.description));
    out.push_str(&format!("  /begin MODULE {} \"{}\"\n", module.name, module.description));
    out.push_str("    /begin MOD_COMMON \"\"\n");
    out.push_str(if module.little_endian { "      BYTE_ORDER MSB_LAST\n" } else { "      BYTE_ORDER MSB_FIRST\n" });
    out.push_str("    /end MOD_COMMON\n");
    out.push_str("    /begin IF_DATA XCP\n");
    out.push_str("      /begin DAQ DYNAMIC 0 2 0 OPTIMISATION_TYPE_DEFAULT ADDRESS_EXTENSION_FREE IDENTIFICATION_FIELD_TYPE_ABSOLUTE GRANULARITY_ODT_ENTRY_SIZE_DAQ_BYTE 0xF8 NO_OVERLOAD_INDICATION\n");
    for ev in &module.events {
        out.push_str(&format!(
            "        /begin EVENT \"{}\" \"{}\" {} DAQ 0xFF {} 6 0 /end EVENT\n",
            ev.name, ev.name, ev.channel, ev.cycle
        ));
    }
    out.push_str("      /end DAQ\n");
    out.push_str("    /end IF_DATA\n");
    for c in &module.compu {
        out.push_str(&format!(
            "    /begin COMPU_METHOD {} \"\" LINEAR \"%6.3\" \"{}\"\n      COEFFS_LINEAR {} {}\n    /end COMPU_METHOD\n",
            c.name, c.unit, c.factor, c.offset
        ));
    }
    let mut layouts: Vec<String> = Vec::new();
    for item in module.characteristics.iter().map(|c| c.datatype.as_str()).chain(module.measurements.iter().map(|m| m.datatype.as_str())) {
        if !layouts.iter().any(|d| d == item) {
            layouts.push(item.to_string());
        }
    }
    for dtype in &layouts {
        out.push_str(&format!(
            "    /begin RECORD_LAYOUT RL_{dtype} FNC_VALUES 1 {dtype} ROW_DIR DIRECT /end RECORD_LAYOUT\n"
        ));
    }
    for m in &module.measurements {
        let count = (m.length / datatype_size(&m.datatype).max(1)).max(1);
        out.push_str(&format!(
            "    /begin MEASUREMENT {} \"{}\" {} {} 0 0 {} {}\n      ECU_ADDRESS 0x{:08X}\n",
            m.name, m.description, m.datatype, m.compu, m.lower, m.upper, m.address
        ));
        if !m.unit.is_empty() {
            out.push_str(&format!("      PHYS_UNIT \"{}\"\n", m.unit));
        }
        if count > 1 {
            out.push_str(&format!("      MATRIX_DIM {count}\n"));
        }
        out.push_str("    /end MEASUREMENT\n");
    }
    for c in &module.characteristics {
        out.push_str(&format!(
            "    /begin CHARACTERISTIC {} \"{}\" {} 0x{:08X} RL_{} 0 {} {} {}\n    /end CHARACTERISTIC\n",
            c.name, c.description, c.kind, c.address, c.datatype, c.compu, c.lower, c.upper
        ));
    }
    out.push_str("  /end MODULE\n/end PROJECT\n");
    out
}
