//! The protocol layer: session, memory transfer, calibration and dynamic DAQ.
//!
//! [`Server`] is the Rust counterpart of `server/src/xcp_core.c`, with the
//! same commands, responses and error codes. It does no input or output:
//! [`Server::command`] takes one command packet and [`Server::event`] samples
//! the running DAQ lists of an event channel, and both hand their packets to
//! a [`Transmit`]. Multi-byte protocol fields are in the target's byte order,
//! which CONNECT announces, as XCP specifies.

use core::ffi::CStr;

use xcp_wire::{ErrorCode, cmd, daq_mode, pid, resource};

use crate::memory::{Address, Memory};
use crate::{Clock, Transmit};

/// An event channel, as GET_DAQ_EVENT_INFO describes it.
///
/// Declare each as a `static` and list them in [`Config::events`]; the
/// position in that list is the channel number.
#[derive(Debug, PartialEq, Eq)]
pub struct Event {
    /// The name the master shows.
    pub name: &'static CStr,
    /// Cycle time in `unit`, 0 for a sporadic event.
    pub cycle: u8,
    /// The unit of `cycle`.
    pub unit: xcp_wire::Unit,
}

impl Event {
    /// An event channel: `Event::new(c"10ms", 10, Unit::Ms1)`.
    pub const fn new(name: &'static CStr, cycle: u8, unit: xcp_wire::Unit) -> Self {
        Self { name, cycle, unit }
    }
}

/// What a server is told when it is created (`xcp_cfg.h` of the C server;
/// the sizes are the const parameters of [`Server`]).
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// What GET_ID returns: the name of the A2L file without path
    /// (`XCP_STATION_ID`).
    pub station_id: &'static str,
    /// The event channels, in channel order (`xcp_set_events()`).
    pub events: &'static [&'static Event],
    /// The number of event channels reported while `events` is empty
    /// (`XCP_MAX_EVENT`).
    pub max_event: u16,
}

impl Config {
    /// A configuration with this station identifier, no named event
    /// channels and four unnamed ones.
    pub const fn new(station_id: &'static str) -> Self {
        Self {
            station_id,
            events: &[],
            max_event: 4,
        }
    }

    /// The same with these event channels.
    pub const fn events(mut self, events: &'static [&'static Event]) -> Self {
        self.events = events;
        self
    }

    /// The same with this number of unnamed event channels.
    pub const fn max_event(mut self, max_event: u16) -> Self {
        self.max_event = max_event;
        self
    }
}

/// The memory transfer address. GET_ID and GET_DAQ_EVENT_INFO point it at
/// text of the server, which only UPLOAD reads; every other command points
/// it at the target's memory.
#[derive(Clone, Copy)]
enum Mta {
    Target(Address),
    /// The text and the offset of the next byte.
    Text(&'static [u8], usize),
}

#[derive(Clone, Copy)]
struct Entry {
    at: Address,
    size: u8,
}

const NO_ENTRY: Entry = Entry {
    at: Address::new(0),
    size: 0,
};

#[derive(Clone, Copy)]
struct Odt {
    first_entry: u16,
    n_entries: u8,
}

const NO_ODT: Odt = Odt {
    first_entry: 0,
    n_entries: 0,
};

#[derive(Clone, Copy)]
struct Daq {
    event: u16,
    first_odt: u8,
    n_odt: u8,
    /// `daq_mode` bits
    mode: u8,
    prescaler: u8,
    ps_count: u8,
}

const NO_DAQ: Daq = Daq {
    event: 0,
    first_odt: 0,
    n_odt: 0,
    mode: 0,
    prescaler: 0,
    ps_count: 0,
};

/// The XCP server.
///
/// - `M` is the target's memory ([`Memory`]) and `C` its DAQ clock
///   ([`Clock`]; [`NoClock`](crate::NoClock) for none).
/// - `CTO` and `DTO` are the largest command and DAQ packets in bytes
///   (`XCP_MAX_CTO`, 8..=255, and `XCP_MAX_DTO`, 8..=65535). Classic CAN is
///   8 and 8.
/// - `DAQ`, `ODT` and `ENTRY` are the pool the master allocates from: DAQ
///   lists, ODTs of all lists together (at most 252) and ODT entries of all
///   ODTs together (`XCP_MAX_DAQ`, `XCP_MAX_ODT`, `XCP_MAX_ODT_ENTRY`).
///
/// A server belongs to one context. When commands and events come from
/// different ones (main loop and interrupt, two tasks), put it behind a lock:
/// [`Shared`](crate::Shared), or a mutex of the operating system.
pub struct Server<
    M,
    C,
    const CTO: usize,
    const DTO: usize,
    const DAQ: usize,
    const ODT: usize,
    const ENTRY: usize,
> {
    config: Config,
    memory: M,
    clock: C,

    connected: bool,
    /// SET_REQUEST bits reported by GET_STATUS.
    session: u8,
    /// Number of running DAQ lists.
    running: u8,
    mta: Mta,

    n_daq: u16,
    n_odt: u16,
    n_entry: u16,
    /// SET_DAQ_PTR cursor.
    wr_entry: u16,
    wr_end: u16,

    daq: [Daq; DAQ],
    odt: [Odt; ODT],
    entry: [Entry; ENTRY],

    /// The DAQ packet under construction: kept here, not on the stack of
    /// the caller, as it can be large.
    dto: [u8; DTO],
}

fn get16(p: &[u8]) -> u16 {
    u16::from_ne_bytes([p[0], p[1]])
}

fn get32(p: &[u8]) -> u32 {
    u32::from_ne_bytes([p[0], p[1], p[2], p[3]])
}

fn put16(p: &mut [u8], v: u16) {
    p[..2].copy_from_slice(&v.to_ne_bytes());
}

fn put32(p: &mut [u8], v: u32) {
    p[..4].copy_from_slice(&v.to_ne_bytes());
}

/// An error response when the command packet is shorter than `n` bytes.
fn need(c: &[u8], n: usize) -> Result<(), ErrorCode> {
    if c.len() < n {
        Err(ErrorCode::CmdSyntax)
    } else {
        Ok(())
    }
}

impl<
    M,
    C,
    const CTO: usize,
    const DTO: usize,
    const DAQ: usize,
    const ODT: usize,
    const ENTRY: usize,
> Server<M, C, CTO, DTO, DAQ, ODT, ENTRY>
where
    M: Memory,
    C: Clock,
{
    /// Size of the timestamp in the first ODT of a list.
    const TS_SIZE: usize = if C::ENABLED { 4 } else { 0 };

    /// Largest ODT entry: what fits beside the PID and the timestamp.
    const MAX_ENTRY_SIZE: u8 = {
        // The limits of the C server; the absolute ODT number is the PID,
        // and 0xFC..=0xFF are taken.
        assert!(CTO >= 8 && CTO <= 255, "CTO must be 8..=255");
        assert!(DTO >= 8 && DTO <= 65535, "DTO must be 8..=65535");
        assert!(ODT <= 252, "ODT must be at most 252");
        assert!(DAQ <= 0xFFFF && ENTRY <= 0xFFFF);
        let room = DTO - 1 - Self::TS_SIZE;
        if room > 255 { 255 } else { room as u8 }
    };

    /// A server that is not connected (`xcp_init()`).
    pub const fn new(config: Config, memory: M, clock: C) -> Self {
        let _ = Self::MAX_ENTRY_SIZE; // checks the sizes at compile time
        Self {
            config,
            memory,
            clock,
            connected: false,
            session: 0,
            running: 0,
            mta: Mta::Target(Address::new(0)),
            n_daq: 0,
            n_odt: 0,
            n_entry: 0,
            wr_entry: 0,
            wr_end: 0,
            daq: [NO_DAQ; DAQ],
            odt: [NO_ODT; ODT],
            entry: [NO_ENTRY; ENTRY],
            dto: [0; DTO],
        }
    }

    /// The target's memory.
    pub fn memory(&mut self) -> &mut M {
        &mut self.memory
    }

    /// The DAQ clock.
    pub fn clock(&mut self) -> &mut C {
        &mut self.clock
    }

    /// The channel number of an event of [`Config::events`], or 0 if it is
    /// not among them.
    pub fn event_id(&self, event: &Event) -> u16 {
        self.config
            .events
            .iter()
            .position(|e| core::ptr::eq(*e, event) || **e == *event)
            .unwrap_or(0) as u16
    }

    /// The channel number of the event with this name, or 0 if there is none
    /// (`xcp_event_by_name()`).
    pub fn event_by_name(&self, name: &str) -> u16 {
        self.config
            .events
            .iter()
            .position(|e| e.name.to_bytes() == name.as_bytes())
            .unwrap_or(0) as u16
    }

    /// Whether a master is connected (`xcp_is_connected()`).
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// The number of running DAQ lists (`xcp_daq_running()`).
    pub fn daq_running(&self) -> u8 {
        self.running
    }

    /// The transport lost the master: stops the DAQ lists and ends the
    /// session (`xcp_disconnect()`).
    pub fn disconnect(&mut self) {
        self.daq_stop_all();
        self.connected = false;
    }

    fn event_count(&self) -> u16 {
        if self.config.events.is_empty() {
            self.config.max_event
        } else {
            self.config.events.len() as u16
        }
    }

    fn daq_free(&mut self) {
        self.running = 0;
        self.n_daq = 0;
        self.n_odt = 0;
        self.n_entry = 0;
        self.wr_entry = 0;
        self.wr_end = 0;
    }

    fn daq_stop_all(&mut self) {
        for d in &mut self.daq[..self.n_daq as usize] {
            d.mode &= !(daq_mode::RUNNING | daq_mode::SELECTED);
        }
        self.running = 0;
    }

    /// A list can be started when each of its ODTs fits into one packet.
    fn daq_valid(&self, d: usize) -> bool {
        let d = &self.daq[d];
        for o in 0..d.n_odt as usize {
            let odt = &self.odt[d.first_odt as usize + o];
            let mut len = 1;
            if o == 0 && d.mode & daq_mode::TIMESTAMP != 0 {
                len += Self::TS_SIZE;
            }
            for e in 0..odt.n_entries as usize {
                len += self.entry[odt.first_entry as usize + e].size as usize;
            }
            if len > DTO {
                return false;
            }
        }
        true
    }

    fn daq_start(&mut self, d: usize) {
        let d = &mut self.daq[d];
        if d.mode & daq_mode::RUNNING == 0 {
            d.mode |= daq_mode::RUNNING;
            d.ps_count = 0;
            self.running += 1;
        }
    }

    fn daq_stop(&mut self, d: usize) {
        let d = &mut self.daq[d];
        if d.mode & daq_mode::RUNNING != 0 {
            d.mode &= !daq_mode::RUNNING;
            self.running -= 1;
        }
    }

    /// Samples and sends the running DAQ lists of event channel `event`
    /// (`xcp_event()`).
    pub fn event<T: Transmit + ?Sized>(&mut self, event: u16, tx: &mut T) {
        if self.running == 0 {
            return;
        }
        let ts = if C::ENABLED {
            self.clock.timestamp()
        } else {
            0
        };
        for i in 0..self.n_daq as usize {
            let d = &mut self.daq[i];
            if d.mode & daq_mode::RUNNING == 0 || d.event != event {
                continue;
            }
            d.ps_count = d.ps_count.wrapping_add(1);
            if d.ps_count < d.prescaler {
                continue;
            }
            d.ps_count = 0;
            let d = *d;
            for o in 0..d.n_odt as usize {
                let odt = self.odt[d.first_odt as usize + o];
                let mut len = 1;
                self.dto[0] = (d.first_odt as usize + o) as u8;
                if C::ENABLED && o == 0 && d.mode & daq_mode::TIMESTAMP != 0 {
                    put32(&mut self.dto[len..], ts);
                    len += 4;
                }
                for e in 0..odt.n_entries as usize {
                    let en = self.entry[odt.first_entry as usize + e];
                    let end = len + en.size as usize;
                    if end > DTO {
                        // A list changed after it was selected; the C server
                        // overruns its buffer here.
                        break;
                    }
                    // SAFETY: WRITE_DAQ stored only what the memory allowed.
                    unsafe { self.memory.read(en.at, &mut self.dto[len..end]) };
                    len = end;
                }
                tx.send(&self.dto[..len]);
            }
        }
    }

    /// Runs one command packet from the master and sends the response
    /// (`xcp_command()`). Only CONNECT is answered while not connected.
    pub fn command<T: Transmit + ?Sized>(&mut self, c: &[u8], tx: &mut T) {
        if c.is_empty() {
            return;
        }
        let mut r = [0u8; CTO];
        let result = if c[0] == cmd::CONNECT {
            self.connect(c, &mut r)
        } else if !self.connected {
            // Not connected: stay silent, as the standard requires.
            return;
        } else {
            self.connected_command(c, &mut r)
        };
        let len = match result {
            Ok(len) => {
                r[0] = pid::RES;
                len
            }
            Err(err) => {
                r[0] = pid::ERR;
                r[1] = err.code();
                2
            }
        };
        tx.send(&r[..len]);
    }

    fn connect(&mut self, c: &[u8], r: &mut [u8; CTO]) -> Result<usize, ErrorCode> {
        need(c, 2)?;
        self.daq_stop_all();
        self.daq_free();
        self.connected = true;
        self.mta = Mta::Target(Address::new(0));
        r[1] = resource::CAL_PAG | resource::DAQ;
        r[2] = cfg!(target_endian = "big") as u8; // bit 0 byte order, AG = BYTE
        r[3] = CTO as u8;
        put16(&mut r[4..], DTO as u16);
        r[6] = 1; // protocol layer version
        r[7] = 1; // transport layer version
        Ok(8)
    }

    /// UPLOAD: copies `out.len()` bytes at the MTA and moves it on.
    fn upload(&mut self, out: &mut [u8]) -> Result<(), ErrorCode> {
        let n = out.len();
        match &mut self.mta {
            Mta::Target(at) => {
                if !self.memory.read_allowed(*at, n as u32) {
                    return Err(ErrorCode::AccessDenied);
                }
                // SAFETY: the memory allowed the read.
                unsafe { self.memory.read(*at, out) };
                *at = at.offset(n as u32);
            }
            Mta::Text(text, pos) => {
                let end = pos
                    .checked_add(n)
                    .filter(|&end| end <= text.len())
                    .ok_or(ErrorCode::AccessDenied)?;
                out.copy_from_slice(&text[*pos..end]);
                *pos = end;
            }
        }
        Ok(())
    }

    /// DOWNLOAD: copies `data` to the MTA and moves it on.
    fn download(&mut self, data: &[u8]) -> Result<(), ErrorCode> {
        let Mta::Target(at) = &mut self.mta else {
            return Err(ErrorCode::WriteProtected);
        };
        if !self.memory.write_allowed(*at, data.len() as u32) {
            return Err(ErrorCode::WriteProtected);
        }
        // SAFETY: the memory allowed the write.
        unsafe { self.memory.write(*at, data) };
        *at = at.offset(data.len() as u32);
        Ok(())
    }

    /// Stores one ODT entry at the SET_DAQ_PTR cursor (WRITE_DAQ and each
    /// element of WRITE_DAQ_MULTIPLE).
    fn write_daq(&mut self, size: u8, at: Address) -> Result<(), ErrorCode> {
        if self.wr_entry >= self.wr_end {
            return Err(ErrorCode::Sequence);
        }
        if self.running != 0 {
            return Err(ErrorCode::DaqConfig);
        }
        if size > Self::MAX_ENTRY_SIZE {
            return Err(ErrorCode::OutOfRange);
        }
        if !self.memory.read_allowed(at, size as u32) {
            return Err(ErrorCode::AccessDenied);
        }
        self.entry[self.wr_entry as usize] = Entry { at, size };
        self.wr_entry += 1;
        Ok(())
    }

    /// The DAQ list number of a command, checked against the allocated lists.
    fn daq_number(&self, c: &[u8]) -> Result<usize, ErrorCode> {
        let d = get16(&c[2..]);
        if d >= self.n_daq {
            Err(ErrorCode::OutOfRange)
        } else {
            Ok(d as usize)
        }
    }

    /// Every command but CONNECT. `Ok` is the length of the response in `r`.
    fn connected_command(&mut self, c: &[u8], r: &mut [u8; CTO]) -> Result<usize, ErrorCode> {
        match c[0] {
            cmd::DISCONNECT => {
                self.daq_stop_all();
                self.connected = false;
                Ok(1)
            }

            cmd::GET_STATUS => {
                r[1] = (if self.running != 0 { 0x40 } else { 0x00 }) | self.session;
                // r[2]: nothing protected
                Ok(6)
            }

            cmd::SYNCH => Err(ErrorCode::CmdSynch),

            cmd::GET_COMM_MODE_INFO => {
                r[7] = 0x10; // driver version 1.0
                Ok(8)
            }

            cmd::GET_ID => {
                need(c, 2)?;
                if c[1] <= 1 {
                    // 0: ASCII id, 1: A2L name without path. UPLOAD reads it.
                    let id = self.config.station_id.as_bytes();
                    self.mta = Mta::Text(id, 0);
                    put32(&mut r[4..], id.len() as u32);
                }
                Ok(8)
            }

            cmd::SET_MTA => {
                need(c, 8)?;
                self.mta = Mta::Target(Address::with_extension(get32(&c[4..]), c[3]));
                Ok(1)
            }

            cmd::UPLOAD | cmd::SHORT_UPLOAD => {
                need(c, if c[0] == cmd::UPLOAD { 2 } else { 8 })?;
                let n = c[1] as usize;
                if n > CTO - 1 {
                    return Err(ErrorCode::OutOfRange);
                }
                if c[0] == cmd::SHORT_UPLOAD {
                    self.mta = Mta::Target(Address::with_extension(get32(&c[4..]), c[3]));
                }
                self.upload(&mut r[1..1 + n])?;
                Ok(1 + n)
            }

            cmd::BUILD_CHECKSUM => {
                need(c, 8)?;
                let n = get32(&c[4..]);
                let mut sum: u32 = 0;
                match &mut self.mta {
                    Mta::Target(at) => {
                        if !self.memory.read_allowed(*at, n) {
                            return Err(ErrorCode::AccessDenied);
                        }
                        let mut left = n;
                        let mut chunk = [0u8; 32];
                        while left != 0 {
                            let k = left.min(chunk.len() as u32) as usize;
                            // SAFETY: the memory allowed the read.
                            unsafe { self.memory.read(*at, &mut chunk[..k]) };
                            for &b in &chunk[..k] {
                                sum = sum.wrapping_add(b as u32);
                            }
                            *at = at.offset(k as u32);
                            left -= k as u32;
                        }
                    }
                    Mta::Text(text, pos) => {
                        let end = pos
                            .checked_add(n as usize)
                            .filter(|&end| end <= text.len())
                            .ok_or(ErrorCode::AccessDenied)?;
                        for &b in &text[*pos..end] {
                            sum = sum.wrapping_add(b as u32);
                        }
                        *pos = end;
                    }
                }
                r[1] = 0x01; // XCP_ADD_11
                put32(&mut r[4..], sum & 0xFF);
                Ok(8)
            }

            cmd::DOWNLOAD | cmd::SHORT_DOWNLOAD => {
                let header = if c[0] == cmd::DOWNLOAD { 2 } else { 8 };
                need(c, header)?;
                let n = c[1] as usize;
                if n > CTO - header {
                    return Err(ErrorCode::OutOfRange);
                }
                need(c, header + n)?;
                if c[0] == cmd::SHORT_DOWNLOAD {
                    self.mta = Mta::Target(Address::with_extension(get32(&c[4..]), c[3]));
                }
                self.download(&c[header..header + n])?;
                Ok(1)
            }

            cmd::SET_CAL_PAGE => {
                // A single page: segment 0, page 0.
                need(c, 4)?;
                if c[2] != 0 || c[3] != 0 {
                    return Err(ErrorCode::OutOfRange);
                }
                Ok(1)
            }

            cmd::GET_CAL_PAGE => Ok(4),

            // ---- DAQ ----
            cmd::FREE_DAQ => {
                self.daq_free();
                Ok(1)
            }

            cmd::ALLOC_DAQ => {
                need(c, 4)?;
                let n = get16(&c[2..]);
                if self.n_daq != 0 || self.n_odt != 0 {
                    return Err(ErrorCode::Sequence);
                }
                if n as usize > DAQ {
                    return Err(ErrorCode::MemoryOverflow);
                }
                for d in &mut self.daq[..n as usize] {
                    *d = Daq {
                        prescaler: 1,
                        ..NO_DAQ
                    };
                }
                self.n_daq = n;
                Ok(1)
            }

            cmd::ALLOC_ODT => {
                need(c, 5)?;
                let d = self.daq_number(c)?;
                let n = c[4];
                if self.daq[d].n_odt != 0 || self.n_entry != 0 {
                    return Err(ErrorCode::Sequence);
                }
                if self.n_odt as usize + n as usize > ODT {
                    return Err(ErrorCode::MemoryOverflow);
                }
                self.daq[d].first_odt = self.n_odt as u8;
                self.daq[d].n_odt = n;
                self.odt[self.n_odt as usize..][..n as usize].fill(NO_ODT);
                self.n_odt += n as u16;
                Ok(1)
            }

            cmd::ALLOC_ODT_ENTRY => {
                need(c, 6)?;
                let d = self.daq_number(c)?;
                let n = c[5];
                if c[4] >= self.daq[d].n_odt {
                    return Err(ErrorCode::OutOfRange);
                }
                let o = self.daq[d].first_odt as usize + c[4] as usize;
                if self.odt[o].n_entries != 0 {
                    return Err(ErrorCode::Sequence);
                }
                if self.n_entry as usize + n as usize > ENTRY {
                    return Err(ErrorCode::MemoryOverflow);
                }
                self.odt[o] = Odt {
                    first_entry: self.n_entry,
                    n_entries: n,
                };
                self.entry[self.n_entry as usize..][..n as usize].fill(NO_ENTRY);
                self.n_entry += n as u16;
                Ok(1)
            }

            cmd::SET_DAQ_PTR => {
                need(c, 6)?;
                let d = self.daq_number(c)?;
                if c[4] >= self.daq[d].n_odt {
                    return Err(ErrorCode::OutOfRange);
                }
                let odt = self.odt[self.daq[d].first_odt as usize + c[4] as usize];
                if c[5] >= odt.n_entries {
                    return Err(ErrorCode::OutOfRange);
                }
                self.wr_entry = odt.first_entry + c[5] as u16;
                self.wr_end = odt.first_entry + odt.n_entries as u16;
                Ok(1)
            }

            cmd::WRITE_DAQ => {
                need(c, 8)?;
                self.write_daq(c[2], Address::with_extension(get32(&c[4..]), c[3]))?;
                Ok(1)
            }

            cmd::SET_DAQ_LIST_MODE => {
                need(c, 8)?;
                let d = self.daq_number(c)?;
                if c[1] & (daq_mode::DIRECTION | daq_mode::PID_OFF) != 0 {
                    return Err(ErrorCode::ModeNotValid); // no STIM, PID always present
                }
                if !C::ENABLED && c[1] & daq_mode::TIMESTAMP != 0 {
                    return Err(ErrorCode::ModeNotValid);
                }
                let dq = &mut self.daq[d];
                if dq.mode & daq_mode::RUNNING != 0 {
                    return Err(ErrorCode::DaqConfig);
                }
                dq.mode = (dq.mode & daq_mode::SELECTED) | (c[1] & daq_mode::TIMESTAMP);
                dq.event = get16(&c[4..]);
                dq.prescaler = if c[6] != 0 { c[6] } else { 1 };
                Ok(1)
            }

            cmd::GET_DAQ_LIST_MODE => {
                need(c, 4)?;
                let dq = self.daq[self.daq_number(c)?];
                r[1] = dq.mode;
                put16(&mut r[4..], dq.event);
                r[6] = dq.prescaler;
                Ok(8)
            }

            cmd::START_STOP_DAQ_LIST => {
                need(c, 4)?;
                let d = self.daq_number(c)?;
                match c[1] {
                    0 => self.daq_stop(d),
                    1 | 2 => {
                        if !self.daq_valid(d) {
                            return Err(ErrorCode::DaqConfig);
                        }
                        if c[1] == 1 {
                            self.daq_start(d);
                        } else {
                            self.daq[d].mode |= daq_mode::SELECTED;
                        }
                    }
                    _ => return Err(ErrorCode::ModeNotValid),
                }
                r[1] = self.daq[d].first_odt; // FIRST_PID
                Ok(2)
            }

            cmd::START_STOP_SYNCH => {
                need(c, 2)?;
                match c[1] {
                    0 => self.daq_stop_all(),
                    1 | 2 => {
                        for d in 0..self.n_daq as usize {
                            if self.daq[d].mode & daq_mode::SELECTED != 0 {
                                self.daq[d].mode &= !daq_mode::SELECTED;
                                if c[1] == 1 {
                                    self.daq_start(d);
                                } else {
                                    self.daq_stop(d);
                                }
                            }
                        }
                    }
                    _ => return Err(ErrorCode::ModeNotValid),
                }
                Ok(1)
            }

            cmd::GET_DAQ_CLOCK => {
                put32(
                    &mut r[4..],
                    if C::ENABLED {
                        self.clock.timestamp()
                    } else {
                        0
                    },
                );
                Ok(8)
            }

            cmd::GET_DAQ_PROCESSOR_INFO => {
                // dynamic configuration, prescaler, optional timestamp
                r[1] = 0x01 | 0x02 | if C::ENABLED { 0x10 } else { 0x00 };
                put16(&mut r[2..], self.n_daq); // MAX_DAQ: currently allocated
                put16(&mut r[4..], self.event_count());
                // r[6]: MIN_DAQ 0; r[7]: key, absolute ODT number
                Ok(8)
            }

            cmd::GET_DAQ_RESOLUTION_INFO => {
                r[1] = 1;
                r[2] = Self::MAX_ENTRY_SIZE;
                r[3] = 1;
                if C::ENABLED {
                    r[5] = 0x04 | (C::UNIT.code() << 4);
                    put16(&mut r[6..], C::TICKS);
                }
                Ok(8)
            }

            cmd::GET_DAQ_EVENT_INFO => {
                need(c, 4)?;
                let ev = get16(&c[2..]);
                if ev >= self.event_count() {
                    return Err(ErrorCode::OutOfRange);
                }
                r[1] = 0x04; // DAQ direction supported
                r[2] = 0xFF; // MAX_DAQ_LIST: no limit
                if let Some(e) = self.config.events.get(ev as usize) {
                    let name = e.name.to_bytes();
                    r[3] = name.len() as u8;
                    r[4] = e.cycle;
                    r[5] = e.unit.code();
                    self.mta = Mta::Text(name, 0); // UPLOAD reads the name
                }
                Ok(7)
            }

            cmd::SET_REQUEST => {
                // Mode bits 0..2 are the store and clear requests.
                need(c, 4)?;
                self.session = c[1] & 0x07;
                Ok(1)
            }

            cmd::GET_SEED => {
                // No resource is protected: the seed length is 0.
                need(c, 3)?;
                Ok(2)
            }

            cmd::UNLOCK => {
                // Nothing is locked; the protection status stays 0.
                need(c, 2)?;
                Ok(2)
            }

            // No transport layer or user commands are defined.
            cmd::TRANSPORT_LAYER_CMD | cmd::USER_CMD => Err(ErrorCode::OutOfRange),

            // Block transfer is not announced in GET_COMM_MODE_INFO.
            cmd::DOWNLOAD_NEXT | cmd::DOWNLOAD_MAX => Err(ErrorCode::Sequence),

            cmd::MODIFY_BITS => {
                need(c, 6)?;
                let s = c[1];
                if s > 31 {
                    return Err(ErrorCode::OutOfRange);
                }
                let Mta::Target(at) = self.mta else {
                    return Err(ErrorCode::AccessDenied);
                };
                if !self.memory.read_allowed(at, 4) || !self.memory.write_allowed(at, 4) {
                    return Err(ErrorCode::AccessDenied);
                }
                let and_mask = get16(&c[2..]) as u32;
                let xor_mask = get16(&c[4..]) as u32;
                let mut b = [0u8; 4];
                // SAFETY: the memory allowed the read and the write.
                unsafe { self.memory.read(at, &mut b) };
                let v = (u32::from_le_bytes(b) & !(and_mask << s)) ^ (xor_mask << s);
                unsafe { self.memory.write(at, &v.to_le_bytes()) };
                Ok(1)
            }

            cmd::GET_PAG_PROCESSOR_INFO => {
                r[1] = 1; // one segment, no freeze
                Ok(3)
            }

            cmd::GET_SEGMENT_INFO => {
                need(c, 3)?;
                if c[2] != 0 {
                    return Err(ErrorCode::OutOfRange);
                }
                if c[1] == 0 {
                    r[2] = 1; // MAX_PAGES
                } else if c[1] > 2 {
                    return Err(ErrorCode::OutOfRange);
                }
                Ok(8)
            }

            cmd::GET_PAGE_INFO => {
                need(c, 4)?;
                if c[2] != 0 || c[3] != 0 {
                    return Err(ErrorCode::PageNotValid);
                }
                Ok(3)
            }

            cmd::SET_SEGMENT_MODE => {
                need(c, 3)?;
                if c[1] != 0 || c[2] != 0 {
                    return Err(ErrorCode::ModeNotValid);
                }
                Ok(1)
            }

            cmd::GET_SEGMENT_MODE => {
                need(c, 3)?;
                if c[2] != 0 {
                    return Err(ErrorCode::OutOfRange);
                }
                Ok(2)
            }

            cmd::COPY_CAL_PAGE => {
                need(c, 5)?;
                if c[1] != 0 || c[3] != 0 {
                    return Err(ErrorCode::OutOfRange);
                }
                if c[2] != 0 || c[4] != 0 {
                    return Err(ErrorCode::PageNotValid);
                }
                Ok(1)
            }

            cmd::CLEAR_DAQ_LIST => {
                need(c, 4)?;
                let d = self.daq_number(c)?;
                self.daq_stop(d);
                self.daq[d].mode = 0;
                let dq = self.daq[d];
                for o in 0..dq.n_odt as usize {
                    let odt = self.odt[dq.first_odt as usize + o];
                    self.entry[odt.first_entry as usize..][..odt.n_entries as usize].fill(NO_ENTRY);
                }
                Ok(1)
            }

            cmd::READ_DAQ => {
                if self.wr_entry >= self.wr_end {
                    return Err(ErrorCode::Sequence);
                }
                let en = self.entry[self.wr_entry as usize];
                r[1] = 0xFF;
                r[2] = en.size;
                put32(&mut r[4..], en.at.address);
                self.wr_entry += 1;
                Ok(8)
            }

            // Dynamic DAQ only: there are no predefined lists.
            cmd::GET_DAQ_LIST_INFO => Err(ErrorCode::OutOfRange),

            cmd::WRITE_DAQ_MULTIPLE => {
                need(c, 2)?;
                let n = c[1] as usize;
                if n == 0 || 2 + n * 7 > c.len() {
                    return Err(ErrorCode::OutOfRange);
                }
                for e in c[2..2 + n * 7].chunks_exact(7) {
                    self.write_daq(e[1], Address::with_extension(get32(&e[3..]), e[2]))?;
                }
                Ok(1)
            }

            cmd::TIME_CORRELATION_PROPERTIES => {
                // One free-running clock: no grandmaster, no synchronisation.
                r[1] = 0x01;
                r[2] = 0x01;
                Ok(8)
            }

            // PROGRAM_START down to PROGRAM_VERIFY: the PGM resource is not
            // set in CONNECT, so these are unavailable rather than unknown.
            cmd::PROGRAM_VERIFY..=cmd::PROGRAM_START => {
                Err(ErrorCode::ResourceTemporaryNotAccessible)
            }

            _ => Err(ErrorCode::CmdUnknown),
        }
    }
}

impl<
    M,
    C,
    const CTO: usize,
    const DTO: usize,
    const DAQ: usize,
    const ODT: usize,
    const ENTRY: usize,
> crate::Xcp for Server<M, C, CTO, DTO, DAQ, ODT, ENTRY>
where
    M: Memory,
    C: Clock,
{
    fn command(&mut self, packet: &[u8], tx: &mut dyn Transmit) {
        Server::command(self, packet, tx);
    }

    fn event(&mut self, event: u16, tx: &mut dyn Transmit) {
        Server::event(self, event, tx);
    }

    fn disconnect(&mut self) {
        Server::disconnect(self);
    }

    fn is_connected(&self) -> bool {
        Server::is_connected(self)
    }

    fn max_cto(&self) -> usize {
        CTO
    }
}
