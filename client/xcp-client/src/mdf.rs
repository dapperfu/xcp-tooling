//! Minimal streaming MDF 4.10 writer.
//!
//! One data group holds one channel group per signal (unsorted, 2-byte
//! record IDs). Each record is `[u16 id][f64 time][f64 value]`, so samples
//! stream to disk as they arrive. The file is written as "UnFinMF " and
//! finalized on `finish` (cycle counts and DT length patched in place), so a
//! crash still leaves a file MDF tools can recover.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// One recorded signal: its name and unit.
pub struct MdfSignal {
    pub name: String,
    pub unit: String,
}

pub struct MdfWriter {
    out: BufWriter<File>,
    /// File offset of each channel group's cycle_count field.
    cycle_pos: Vec<u64>,
    cycles: Vec<u64>,
    dt_pos: u64,
    dt_len: u64,
}

const REC_DATA: u32 = 16;

fn header(buf: &mut Vec<u8>, id: &[u8; 4], len: u64, links: u64) {
    buf.extend_from_slice(id);
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(&links.to_le_bytes());
}

fn tx(buf: &mut Vec<u8>, text: &str) -> u64 {
    let at = buf.len() as u64;
    let mut body = text.as_bytes().to_vec();
    body.push(0);
    while body.len() % 8 != 0 {
        body.push(0);
    }
    header(buf, b"##TX", 24 + body.len() as u64, 0);
    buf.extend_from_slice(&body);
    at
}

fn u64s(buf: &mut Vec<u8>, v: &[u64]) {
    for x in v {
        buf.extend_from_slice(&x.to_le_bytes());
    }
}

/// Channel block: f64 little-endian at `byte_offset`, master (time) or value.
fn cn(buf: &mut Vec<u8>, next: u64, name: u64, unit: u64, master: bool, byte_offset: u32) {
    header(buf, b"##CN", 160, 8);
    u64s(buf, &[next, 0, name, 0, 0, 0, unit, 0]);
    buf.push(if master { 2 } else { 0 }); // cn_type
    buf.push(if master { 1 } else { 0 }); // sync_type: time
    buf.push(4); // IEEE 754 LE
    buf.push(0); // bit_offset
    buf.extend_from_slice(&byte_offset.to_le_bytes());
    buf.extend_from_slice(&64u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // flags
    buf.extend_from_slice(&0u32.to_le_bytes()); // inval_bit_pos
    buf.extend_from_slice(&[0, 0, 0, 0]); // precision, reserved, attachment_count
    buf.extend_from_slice(&[0u8; 48]); // ranges and limits
}

impl MdfWriter {
    /// Create `path` and write the header blocks for `signals`.
    /// `start_ns` is the UTC start time in ns since 1970; `tz_min` the local
    /// offset in minutes.
    pub fn create(
        path: &Path,
        signals: &[MdfSignal],
        start_ns: u64,
        tz_min: i16,
    ) -> std::io::Result<Self> {
        let mut b = Vec::new();
        // ID block
        b.extend_from_slice(b"UnFinMF 4.10    xcp-clnt");
        b.extend_from_slice(&[0u8; 4]);
        b.extend_from_slice(&410u16.to_le_bytes());
        b.extend_from_slice(&[0u8; 30]);
        b.extend_from_slice(&0x0005u16.to_le_bytes()); // cycle counts + DT length
        b.extend_from_slice(&0u16.to_le_bytes());
        // HD at 64, DG at 168
        let dg_at = 64 + 104;
        let cg_first = dg_at + 64;
        header(&mut b, b"##HD", 104, 6);
        u64s(&mut b, &[dg_at, 0, 0, 0, 0, 0]);
        b.extend_from_slice(&start_ns.to_le_bytes());
        b.extend_from_slice(&tz_min.to_le_bytes());
        b.extend_from_slice(&0i16.to_le_bytes());
        b.push(2); // offsets valid
        b.extend_from_slice(&[0, 0, 0]);
        b.extend_from_slice(&[0u8; 16]);
        // DG; data link patched once the blocks before DT are laid out.
        header(&mut b, b"##DG", 64, 4);
        let dg_data_field = b.len() + 16;
        u64s(&mut b, &[0, cg_first, 0, 0]);
        b.push(2); // rec_id_size
        b.extend_from_slice(&[0u8; 7]);

        // Per signal: CG, time CN, value CN, TX name, TX time, TX unit
        let mut cycle_pos = Vec::new();
        let mut at = cg_first;
        for (i, s) in signals.iter().enumerate() {
            let cg_at = at;
            let mut blk = Vec::new();
            let time_cn = cg_at + 104;
            let value_cn = time_cn + 160;
            let tx_base = value_cn + 160;
            let mut texts = Vec::new();
            let name_tx = tx_base + tx(&mut texts, &s.name) as u64;
            let time_tx = tx_base + tx(&mut texts, "time") as u64;
            let s_tx = tx_base + tx(&mut texts, "s") as u64;
            let unit_tx = if s.unit.is_empty() {
                0
            } else {
                tx_base + tx(&mut texts, &s.unit) as u64
            };
            let next = tx_base + texts.len() as u64;
            let last = i + 1 == signals.len();
            header(&mut blk, b"##CG", 104, 6);
            u64s(
                &mut blk,
                &[if last { 0 } else { next }, time_cn, name_tx, 0, 0, 0],
            );
            blk.extend_from_slice(&(i as u64 + 1).to_le_bytes()); // record_id
            cycle_pos.push(cg_at + blk.len() as u64);
            blk.extend_from_slice(&0u64.to_le_bytes()); // cycle_count
            blk.extend_from_slice(&0u16.to_le_bytes()); // flags
            blk.extend_from_slice(&0u16.to_le_bytes()); // path separator
            blk.extend_from_slice(&0u32.to_le_bytes());
            blk.extend_from_slice(&REC_DATA.to_le_bytes());
            blk.extend_from_slice(&0u32.to_le_bytes()); // inval_bytes
            cn(&mut blk, value_cn, time_tx, s_tx, true, 0);
            cn(&mut blk, 0, name_tx, unit_tx, false, 8);
            blk.extend_from_slice(&texts);
            at = next;
            b.extend_from_slice(&blk);
        }
        let dt_pos = at;
        b[dg_data_field..dg_data_field + 8].copy_from_slice(&dt_pos.to_le_bytes());
        header(&mut b, b"##DT", 24, 0);
        let mut out = BufWriter::new(File::create(path)?);
        out.write_all(&b)?;
        Ok(Self {
            out,
            cycles: vec![0; cycle_pos.len()],
            cycle_pos,
            dt_pos,
            dt_len: 24,
        })
    }

    /// Append one sample of signal `index` (position in the `create` list).
    pub fn write(&mut self, index: usize, t: f64, v: f64) -> std::io::Result<()> {
        let mut rec = [0u8; 18];
        rec[0..2].copy_from_slice(&(index as u16 + 1).to_le_bytes());
        rec[2..10].copy_from_slice(&t.to_le_bytes());
        rec[10..18].copy_from_slice(&v.to_le_bytes());
        self.out.write_all(&rec)?;
        self.cycles[index] += 1;
        self.dt_len += 18;
        Ok(())
    }

    /// Patch counts and DT length, mark the file finalized, close it.
    pub fn finish(mut self) -> std::io::Result<u64> {
        let out = &mut self.out;
        out.flush()?;
        let f = out.get_mut();
        f.seek(SeekFrom::Start(0))?;
        f.write_all(b"MDF     ")?;
        f.seek(SeekFrom::Start(60))?;
        f.write_all(&0u16.to_le_bytes())?;
        for (pos, n) in self.cycle_pos.iter().zip(&self.cycles) {
            f.seek(SeekFrom::Start(*pos))?;
            f.write_all(&n.to_le_bytes())?;
        }
        f.seek(SeekFrom::Start(self.dt_pos + 8))?;
        f.write_all(&self.dt_len.to_le_bytes())?;
        f.sync_all()?;
        Ok(self.cycles.iter().sum())
    }
}

/// Expand `{date}` (YYYY-MM-DD), `{time}` (HH-MM-SS) and `{datetime}` in a
/// recording filename pattern; `.mf4` is appended when no extension is given.
pub fn expand_filename(pattern: &str, now: &chrono::DateTime<chrono::Local>) -> String {
    let mut s = pattern
        .replace("{datetime}", &now.format("%Y-%m-%d_%H-%M-%S").to_string())
        .replace("{date}", &now.format("%Y-%m-%d").to_string())
        .replace("{time}", &now.format("%H-%M-%S").to_string());
    if Path::new(&s).extension().is_none() {
        s.push_str(".mf4");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rd(b: &[u8], at: u64) -> u64 {
        u64::from_le_bytes(b[at as usize..at as usize + 8].try_into().unwrap())
    }

    #[test]
    fn writes_finalized_mdf4() {
        let dir = std::env::temp_dir().join(format!("mdf-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.mf4");
        let sigs = vec![
            MdfSignal {
                name: "a".into(),
                unit: "V".into(),
            },
            MdfSignal {
                name: "b".into(),
                unit: String::new(),
            },
        ];
        let mut w = MdfWriter::create(&path, &sigs, 0, 60).unwrap();
        w.write(0, 0.0, 1.0).unwrap();
        w.write(1, 0.1, 2.0).unwrap();
        w.write(0, 0.2, 3.0).unwrap();
        assert_eq!(w.finish().unwrap(), 3);
        let b = std::fs::read(&path).unwrap();
        assert_eq!(&b[0..16], b"MDF     4.10    ");
        assert_eq!(u16::from_le_bytes([b[28], b[29]]), 410);
        assert_eq!(&b[64..68], b"##HD");
        let dg = rd(&b, 64 + 24);
        assert_eq!(&b[dg as usize..dg as usize + 4], b"##DG");
        let cg = rd(&b, dg + 32);
        assert_eq!(&b[cg as usize..cg as usize + 4], b"##CG");
        assert_eq!(rd(&b, cg + 80), 2); // cycle count of "a"
        let cg2 = rd(&b, cg + 24);
        assert_eq!(rd(&b, cg2 + 72), 2); // record id
        assert_eq!(rd(&b, cg2 + 80), 1);
        let dt = rd(&b, dg + 40);
        assert_eq!(&b[dt as usize..dt as usize + 4], b"##DT");
        assert_eq!(rd(&b, dt + 8), 24 + 3 * 18);
        assert_eq!(dt + 24 + 3 * 18, b.len() as u64);
        let last = (dt + 24 + 2 * 18 + 10) as usize;
        assert_eq!(
            f64::from_le_bytes(b[last..last + 8].try_into().unwrap()),
            3.0
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn expands_pattern() {
        use chrono::TimeZone;
        let t = chrono::Local
            .with_ymd_and_hms(2026, 12, 18, 9, 5, 7)
            .unwrap();
        assert_eq!(
            expand_filename("{date}_{time}_Demo.mdf", &t),
            "2026-12-18_09-05-07_Demo.mdf"
        );
        assert_eq!(
            expand_filename("run_{datetime}", &t),
            "run_2026-12-18_09-05-07.mf4"
        );
    }
}
