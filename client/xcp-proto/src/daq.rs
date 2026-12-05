//! DAQ list planning, slave configuration and DTO decoding.

use crate::master::{DaqInfo, Result, XcpError, XcpMaster};
use std::collections::HashMap;

/// One memory object to acquire.
#[derive(Clone, Debug, PartialEq)]
pub struct DaqSignal {
    /// Caller-defined identifier returned in [`DaqSample::id`].
    pub id: usize,
    pub addr: u32,
    pub ext: u8,
    /// Total size in bytes (arrays are acquired as one block, split over ODT entries as needed).
    pub size: usize,
    /// Event channel that samples this signal.
    pub event: u16,
    /// Event prescaler (1 = every event).
    pub prescaler: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OdtEntry {
    /// Index into the signal list handed to [`DaqPlan::build`].
    pub signal: usize,
    /// Byte offset inside the signal covered by this entry.
    pub offset: usize,
    pub addr: u32,
    pub ext: u8,
    pub size: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DaqListPlan {
    pub event: u16,
    pub prescaler: u8,
    pub odts: Vec<Vec<OdtEntry>>,
    /// Absolute PID of the first ODT (filled in from START_STOP_DAQ_LIST).
    pub first_pid: u8,
    /// Signals (indices) fully contained in this list.
    pub signals: Vec<usize>,
}

/// A DAQ configuration: one DAQ list per (event, prescaler) pair.
#[derive(Clone, Debug, PartialEq)]
pub struct DaqPlan {
    pub signals: Vec<DaqSignal>,
    pub lists: Vec<DaqListPlan>,
    pub timestamps: bool,
    pub ts_size: usize,
    pub ts_resolution: f64,
    pub id_field_type: u8,
    pub big_endian: bool,
}

impl DaqPlan {
    /// Distribute signals over DAQ lists and ODTs respecting MAX_DTO and the
    /// maximum ODT entry size.
    pub fn build(
        signals: &[DaqSignal],
        info: &DaqInfo,
        max_dto: usize,
        big_endian: bool,
    ) -> Result<DaqPlan> {
        let timestamps = info.timestamp_supported();
        let ts_size = if timestamps {
            info.timestamp_size() as usize
        } else {
            0
        };
        let id_size = info.id_field_size();
        let max_entry = (info.max_odt_entry_size as usize).clamp(1, 255);
        if max_dto <= id_size + ts_size {
            return Err(XcpError::Unsupported(format!(
                "MAX_DTO {max_dto} too small for DAQ"
            )));
        }
        let mut lists: Vec<DaqListPlan> = Vec::new();
        for (si, s) in signals.iter().enumerate() {
            if s.size == 0 {
                continue;
            }
            let pre = s.prescaler.max(1);
            let li = match lists
                .iter()
                .position(|l| l.event == s.event && l.prescaler == pre)
            {
                Some(i) => i,
                None => {
                    lists.push(DaqListPlan {
                        event: s.event,
                        prescaler: pre,
                        odts: vec![],
                        first_pid: 0,
                        signals: vec![],
                    });
                    lists.len() - 1
                }
            };
            let list = &mut lists[li];
            list.signals.push(si);
            let mut off = 0usize;
            while off < s.size {
                // Remaining room in the current ODT (first ODT also carries the timestamp).
                let room = |odts: &Vec<Vec<OdtEntry>>| -> usize {
                    match odts.last() {
                        None => 0,
                        Some(o) => {
                            let cap = max_dto - id_size - if odts.len() == 1 { ts_size } else { 0 };
                            cap - o.iter().map(|e| e.size as usize).sum::<usize>()
                        }
                    }
                };
                // Scalars (<= 8 bytes) are never split across ODTs.
                let want = (s.size - off).min(max_entry);
                let mut r = room(&list.odts);
                let atomic = s.size <= 8;
                let has_entries = list.odts.last().map(|o| !o.is_empty()).unwrap_or(false);
                if r == 0 || (atomic && r < want && has_entries) {
                    // Start a new ODT. A scalar that does not even fit into an
                    // empty ODT (tiny MAX_DTO) is split; the decoder reassembles it.
                    list.odts.push(Vec::new());
                    r = room(&list.odts);
                }
                let n = want.min(r);
                list.odts.last_mut().unwrap().push(OdtEntry {
                    signal: si,
                    offset: off,
                    addr: s.addr.wrapping_add(off as u32),
                    ext: s.ext,
                    size: n as u8,
                });
                off += n;
            }
        }
        let total_odts: usize = lists.iter().map(|l| l.odts.len()).sum();
        if info.id_field_type() == 0 && total_odts > 0xFC {
            return Err(XcpError::Unsupported(format!(
                "{total_odts} ODTs exceed the absolute PID range"
            )));
        }
        if info.max_daq != 0 && lists.len() > info.max_daq as usize {
            return Err(XcpError::Unsupported(format!(
                "{} DAQ lists needed, slave supports {}",
                lists.len(),
                info.max_daq
            )));
        }
        Ok(DaqPlan {
            signals: signals.to_vec(),
            lists,
            timestamps,
            ts_size,
            ts_resolution: info.timestamp_resolution(),
            id_field_type: info.id_field_type(),
            big_endian,
        })
    }

    /// Configure the slave with dynamic DAQ lists and start acquisition.
    pub fn start(&mut self, m: &mut XcpMaster) -> Result<()> {
        m.free_daq()?;
        if self.lists.is_empty() {
            return Ok(());
        }
        m.alloc_daq(self.lists.len() as u16)?;
        for (li, l) in self.lists.iter().enumerate() {
            m.alloc_odt(li as u16, l.odts.len() as u8)?;
        }
        for (li, l) in self.lists.iter().enumerate() {
            for (oi, o) in l.odts.iter().enumerate() {
                m.alloc_odt_entry(li as u16, oi as u8, o.len() as u8)?;
            }
        }
        for (li, l) in self.lists.iter().enumerate() {
            for (oi, o) in l.odts.iter().enumerate() {
                m.set_daq_ptr(li as u16, oi as u8, 0)?;
                for e in o {
                    m.write_daq(e.size, e.ext, e.addr)?;
                }
            }
        }
        let mode = if self.timestamps { 0x10 } else { 0x00 };
        let mut next_pid = 0u8;
        for (li, l) in self.lists.iter_mut().enumerate() {
            m.set_daq_list_mode(mode, li as u16, l.event, l.prescaler, 0)?;
            let pid = m.start_stop_daq_list(2, li as u16)?;
            // Slaves that do not report FIRST_PID (always 0) number ODTs consecutively.
            l.first_pid = if pid == 0 && li > 0 { next_pid } else { pid };
            next_pid = l.first_pid.wrapping_add(l.odts.len() as u8);
        }
        m.clear_dto_queue();
        m.start_stop_synch(1)
    }

    /// Stop all DAQ lists (errors ignored by callers that are tearing down).
    pub fn stop(m: &mut XcpMaster) -> Result<()> {
        m.start_stop_synch(0)
    }
}

/// One decoded sample of one signal.
#[derive(Clone, Debug, PartialEq)]
pub struct DaqSample {
    /// [`DaqSignal::id`].
    pub id: usize,
    /// Slave timestamp in seconds since the first DTO of the measurement
    /// (None if the slave sends no timestamps).
    pub timestamp: Option<f64>,
    /// Raw bytes in slave byte order, `DaqSignal::size` long.
    pub data: Vec<u8>,
}

struct ListState {
    /// Assembly buffers per signal in this list.
    bufs: HashMap<usize, Vec<u8>>,
    next_odt: usize,
    ts: Option<f64>,
    last_raw_ts: u64,
    ts_high: u64,
}

/// Stateful decoder turning DTO packets into [`DaqSample`]s.
pub struct DaqDecoder {
    plan: DaqPlan,
    states: Vec<ListState>,
    ts_base: Option<u64>,
    /// DTOs whose PID did not match any configured ODT.
    pub unknown_packets: u64,
    /// Cycles discarded because an ODT was missing / out of order (lost packets).
    pub dropped_cycles: u64,
    /// Completed list cycles.
    pub cycles: u64,
}

impl DaqDecoder {
    pub fn new(plan: DaqPlan) -> Self {
        let states = plan
            .lists
            .iter()
            .map(|l| ListState {
                bufs: l
                    .signals
                    .iter()
                    .map(|&s| (s, vec![0u8; plan.signals[s].size]))
                    .collect(),
                next_odt: 0,
                ts: None,
                last_raw_ts: 0,
                ts_high: 0,
            })
            .collect();
        Self {
            plan,
            states,
            ts_base: None,
            unknown_packets: 0,
            dropped_cycles: 0,
            cycles: 0,
        }
    }

    pub fn plan(&self) -> &DaqPlan {
        &self.plan
    }

    fn u16_at(&self, b: &[u8]) -> u16 {
        if self.plan.big_endian {
            u16::from_be_bytes([b[0], b[1]])
        } else {
            u16::from_le_bytes([b[0], b[1]])
        }
    }

    /// Locate (list, odt, payload offset) for a packet.
    fn locate(&self, p: &[u8]) -> Option<(usize, usize, usize)> {
        match self.plan.id_field_type {
            0 => {
                let pid = p[0];
                for (li, l) in self.plan.lists.iter().enumerate() {
                    let rel = pid.wrapping_sub(l.first_pid) as usize;
                    if pid >= l.first_pid && rel < l.odts.len() {
                        return Some((li, rel, 1));
                    }
                }
                None
            }
            t => {
                let (daq, off) = match t {
                    1 => (*p.get(1)? as usize, 2),
                    2 => (self.u16_at(p.get(1..3)?) as usize, 3),
                    _ => (self.u16_at(p.get(2..4)?) as usize, 4),
                };
                let l = self.plan.lists.get(daq)?;
                if (p[0] as usize) < l.odts.len() {
                    Some((daq, p[0] as usize, off))
                } else {
                    None
                }
            }
        }
    }

    /// Decode one DTO packet. Samples are appended to `out` when the last ODT
    /// of a DAQ list has been received.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<DaqSample>) {
        if packet.is_empty() {
            return;
        }
        let Some((li, oi, mut pos)) = self.locate(packet) else {
            self.unknown_packets += 1;
            return;
        };
        let big = self.plan.big_endian;
        let ts_size = self.plan.ts_size;
        let ts_res = self.plan.ts_resolution;
        let list = &self.plan.lists[li];
        let st = &mut self.states[li];
        if oi == 0 {
            if st.next_odt != 0 {
                self.dropped_cycles += 1;
            }
            st.next_odt = 0;
            st.ts = None;
            if ts_size > 0 {
                let Some(b) = packet.get(pos..pos + ts_size) else {
                    self.unknown_packets += 1;
                    return;
                };
                let mut raw = 0u64;
                for i in 0..ts_size {
                    let byte = if big { b[i] } else { b[ts_size - 1 - i] };
                    raw = (raw << 8) | byte as u64;
                }
                // Unroll counter wrap-around.
                if raw < st.last_raw_ts {
                    st.ts_high += 1u64 << (8 * ts_size);
                }
                st.last_raw_ts = raw;
                let full = st.ts_high + raw;
                let base = *self.ts_base.get_or_insert(full);
                st.ts = Some(full.wrapping_sub(base) as i64 as f64 * ts_res);
                pos += ts_size;
            }
        }
        if oi != st.next_odt {
            // Out of sequence: drop the partial cycle and wait for ODT 0.
            st.next_odt = usize::MAX;
            return;
        }
        for e in &list.odts[oi] {
            let n = e.size as usize;
            let Some(src) = packet.get(pos..pos + n) else {
                self.unknown_packets += 1;
                st.next_odt = usize::MAX;
                return;
            };
            if let Some(buf) = st.bufs.get_mut(&e.signal) {
                buf[e.offset..e.offset + n].copy_from_slice(src);
            }
            pos += n;
        }
        st.next_odt += 1;
        if st.next_odt == list.odts.len() {
            st.next_odt = 0;
            self.cycles += 1;
            for &s in &list.signals {
                out.push(DaqSample {
                    id: self.plan.signals[s].id,
                    timestamp: st.ts,
                    data: st.bufs[&s].clone(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(ts: bool) -> DaqInfo {
        DaqInfo {
            properties: 0x01 | if ts { 0x10 } else { 0 },
            max_daq: 0,
            max_event_channel: 2,
            key_byte: 0,
            granularity_odt_entry: 1,
            max_odt_entry_size: 255,
            timestamp_mode: if ts { 0x34 } else { 0 }, // 4 byte, unit 1us
            timestamp_ticks: 1,
            ..Default::default()
        }
    }
    fn sig(id: usize, addr: u32, size: usize, event: u16) -> DaqSignal {
        DaqSignal {
            id,
            addr,
            ext: 0,
            size,
            event,
            prescaler: 1,
        }
    }

    #[test]
    fn plan_packs_odts_and_splits_lists_by_event() {
        // MAX_DTO 8, ts 4 bytes: ODT0 holds 3 bytes, later ODTs 7.
        let s = vec![
            sig(10, 0x100, 2, 0),
            sig(11, 0x200, 4, 0),
            sig(12, 0x300, 1, 0),
            sig(13, 0x400, 4, 1),
        ];
        let p = DaqPlan::build(&s, &info(true), 8, false).unwrap();
        assert_eq!(p.lists.len(), 2);
        let l0 = &p.lists[0];
        assert_eq!(l0.odts.len(), 2);
        assert_eq!(l0.odts[0].len(), 1); // u16 only (u32 does not fit after ts)
        assert_eq!(
            l0.odts[1].iter().map(|e| e.size).collect::<Vec<_>>(),
            vec![4, 1]
        );
        assert_eq!(p.lists[1].event, 1);
        // 4 byte scalar with only 3 bytes after the timestamp: split 3 + 1.
        let sizes: Vec<Vec<u8>> = p.lists[1]
            .odts
            .iter()
            .map(|o| o.iter().map(|e| e.size).collect())
            .collect();
        assert_eq!(sizes, vec![vec![3], vec![1]]);
    }

    #[test]
    fn plan_splits_large_arrays() {
        let s = vec![sig(1, 0x1000, 20, 0)];
        let p = DaqPlan::build(&s, &info(false), 8, false).unwrap();
        let sizes: Vec<Vec<u8>> = p.lists[0]
            .odts
            .iter()
            .map(|o| o.iter().map(|e| e.size).collect())
            .collect();
        assert_eq!(sizes, vec![vec![7], vec![7], vec![6]]);
        assert_eq!(p.lists[0].odts[2][0].addr, 0x1000 + 14);
    }

    #[test]
    fn decode_with_timestamps_and_multi_odt() {
        let s = vec![sig(10, 0x100, 2, 0), sig(11, 0x200, 4, 0)];
        let mut p = DaqPlan::build(&s, &info(true), 8, false).unwrap();
        p.lists[0].first_pid = 5;
        let mut d = DaqDecoder::new(p);
        let mut out = vec![];
        d.decode(&[5, 0x10, 0x27, 0, 0, 0x34, 0x12], &mut out); // ts=10000, u16=0x1234
        assert!(out.is_empty());
        d.decode(&[6, 1, 2, 3, 4], &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[0],
            DaqSample {
                id: 10,
                timestamp: Some(0.0),
                data: vec![0x34, 0x12]
            }
        );
        assert_eq!(out[1].data, vec![1, 2, 3, 4]);
        out.clear();
        d.decode(&[5, 0x20, 0x4E, 0, 0, 1, 0], &mut out); // ts=20000 -> +10ms
        d.decode(&[6, 0, 0, 0, 0], &mut out);
        assert!((out[0].timestamp.unwrap() - 0.01).abs() < 1e-9);
        // Lost ODT 1: next ODT 0 counts one dropped cycle.
        d.decode(&[5, 0x30, 0x75, 0, 0, 1, 0], &mut out);
        d.decode(&[5, 0x40, 0x9C, 0, 0, 1, 0], &mut out);
        assert_eq!(d.dropped_cycles, 1);
        d.decode(&[0x77], &mut out);
        assert_eq!(d.unknown_packets, 1);
    }

    #[test]
    fn decode_relative_odt_with_daq_byte_big_endian() {
        let mut i = info(false);
        i.key_byte = 0x40;
        let s = vec![sig(1, 0, 2, 0), sig(2, 0, 2, 1)];
        let p = DaqPlan::build(&s, &i, 16, true).unwrap();
        let mut d = DaqDecoder::new(p);
        let mut out = vec![];
        d.decode(&[0, 1, 0xAB, 0xCD], &mut out);
        assert_eq!(
            out,
            vec![DaqSample {
                id: 2,
                timestamp: None,
                data: vec![0xAB, 0xCD]
            }]
        );
    }

    #[test]
    fn timestamp_wraps_are_unrolled() {
        let mut i = info(true);
        i.timestamp_mode = 0x32; // 2 byte
        let mut p = DaqPlan::build(&[sig(1, 0, 1, 0)], &i, 8, false).unwrap();
        p.lists[0].first_pid = 0;
        let mut d = DaqDecoder::new(p);
        let mut out = vec![];
        d.decode(&[0, 0xF0, 0xFF, 1], &mut out); // 65520
        d.decode(&[0, 0x10, 0x00, 1], &mut out); // 16 after wrap => +32 ticks
        assert!((out[1].timestamp.unwrap() - 32e-6).abs() < 1e-12);
    }
}
