//! The protocol layer: session, memory transfer, calibration and dynamic DAQ.
//!
//! [`Server`] is the Rust counterpart of `server-reference/c/src/xcp_core.c`, with the
//! same commands, responses and error codes. It does no input or output:
//! [`Server::command`] takes one command packet and [`Server::event`] samples
//! the running DAQ lists of an event channel, and both hand their packets to
//! a [`Transmit`]. Multi-byte protocol fields are in the target's byte order,
//! which CONNECT announces, as XCP specifies.

use core::ffi::CStr;

use xcp_wire::{
    self as wire, ByteOrder, Command, DaqElement, ErrorCode, Response, checksum, daq_mode,
    daq_property, event_property, resource, session,
};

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
                    self.dto[len..len + 4].copy_from_slice(&ByteOrder::NATIVE.bytes32(ts));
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
    pub fn command<T: Transmit + ?Sized>(&mut self, packet: &[u8], tx: &mut T) {
        if packet.is_empty() {
            return;
        }
        // Where UPLOAD puts what it read, for the response to borrow.
        let mut data = [0u8; CTO];
        let result = match Command::parse(packet, ByteOrder::NATIVE) {
            Ok(command) if self.connected || matches!(command, Command::Connect { .. }) => {
                self.run(command, &mut data)
            }
            Err(short) if self.connected || short.is_connect() => Err(ErrorCode::CmdSyntax),
            // Not connected: stay silent, as the standard requires.
            Ok(_) | Err(_) => return,
        };
        let mut r = [0u8; CTO];
        let len = match result {
            Ok(response) => response.encode(ByteOrder::NATIVE, &mut r),
            Err(error) => xcp_wire::encode_error(error, &mut r),
        };
        // No response is longer than CTO: new() checked that it is 8 or
        // more, and UPLOAD that its data fits.
        if let Some(len) = len {
            tx.send(&r[..len]);
        }
    }

    fn connect(&mut self) -> Response<'static> {
        self.daq_stop_all();
        self.daq_free();
        self.connected = true;
        self.mta = Mta::Target(Address::new(0));
        Response::Connect(wire::Connect {
            resource: resource::CAL_PAG | resource::DAQ,
            byte_order: ByteOrder::NATIVE,
            comm_mode: 0, // address granularity BYTE, no block mode
            max_cto: CTO as u8,
            max_dto: DTO as u16,
            protocol_version: 1,
            transport_version: 1,
        })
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

    /// A DAQ list number of a command, checked against the allocated lists.
    fn daq_number(&self, daq: u16) -> Result<usize, ErrorCode> {
        if daq >= self.n_daq {
            Err(ErrorCode::OutOfRange)
        } else {
            Ok(daq as usize)
        }
    }

    /// BUILD_CHECKSUM: the sum of `size` bytes at the MTA, which moves on.
    fn checksum(&mut self, size: u32) -> Result<u32, ErrorCode> {
        let mut sum: u32 = 0;
        match &mut self.mta {
            Mta::Target(at) => {
                if !self.memory.read_allowed(*at, size) {
                    return Err(ErrorCode::AccessDenied);
                }
                let mut left = size;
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
                    .checked_add(size as usize)
                    .filter(|&end| end <= text.len())
                    .ok_or(ErrorCode::AccessDenied)?;
                for &b in &text[*pos..end] {
                    sum = sum.wrapping_add(b as u32);
                }
                *pos = end;
            }
        }
        Ok(sum)
    }

    /// Runs a command. `data` is where a response's data goes.
    fn run<'a>(
        &mut self,
        command: Command<'_>,
        data: &'a mut [u8; CTO],
    ) -> Result<Response<'a>, ErrorCode> {
        Ok(match command {
            Command::Connect { .. } => self.connect(),

            Command::Disconnect => {
                self.daq_stop_all();
                self.connected = false;
                Response::Ok
            }

            Command::GetStatus => Response::Status(wire::Status {
                session: (if self.running != 0 {
                    session::DAQ_RUNNING
                } else {
                    0
                }) | self.session,
                protection: 0, // nothing protected
                session_id: 0,
            }),

            Command::Synch => return Err(ErrorCode::CmdSynch),

            Command::GetCommModeInfo => Response::CommModeInfo(wire::CommModeInfo {
                optional: 0, // no block transfer, no interleaved mode
                max_bs: 0,
                min_st: 0,
                queue_size: 0,
                driver_version: 0x10, // 1.0
            }),

            Command::GetId { kind } => {
                let mut length = 0;
                if kind <= 1 {
                    // 0: ASCII id, 1: A2L name without path. UPLOAD reads it.
                    let id = self.config.station_id.as_bytes();
                    self.mta = Mta::Text(id, 0);
                    length = id.len() as u32;
                }
                Response::Id(wire::Id { mode: 0, length })
            }

            Command::SetMta { address, extension } => {
                self.mta = Mta::Target(Address::with_extension(address, extension));
                Response::Ok
            }

            Command::Upload { count } => {
                let out = data
                    .get_mut(..count as usize)
                    .filter(|_| (count as usize) < CTO);
                let out = out.ok_or(ErrorCode::OutOfRange)?;
                self.upload(out)?;
                Response::Data(out)
            }

            Command::ShortUpload {
                count,
                address,
                extension,
            } => {
                let out = data
                    .get_mut(..count as usize)
                    .filter(|_| (count as usize) < CTO);
                let out = out.ok_or(ErrorCode::OutOfRange)?;
                self.mta = Mta::Target(Address::with_extension(address, extension));
                self.upload(out)?;
                Response::Data(out)
            }

            Command::BuildChecksum { size } => Response::Checksum(wire::Checksum {
                kind: checksum::ADD_11,
                value: self.checksum(size)? & 0xFF,
            }),

            Command::Download { count, data } => {
                // The command code and the count come before the data.
                if count as usize > CTO - 2 {
                    return Err(ErrorCode::OutOfRange);
                }
                if data.len() < count as usize {
                    return Err(ErrorCode::CmdSyntax);
                }
                self.download(data)?;
                Response::Ok
            }

            Command::ShortDownload {
                count,
                address,
                extension,
                data,
            } => {
                // Eight bytes come before the data.
                if count as usize > CTO - 8 {
                    return Err(ErrorCode::OutOfRange);
                }
                if data.len() < count as usize {
                    return Err(ErrorCode::CmdSyntax);
                }
                self.mta = Mta::Target(Address::with_extension(address, extension));
                self.download(data)?;
                Response::Ok
            }

            Command::SetCalPage { segment, page, .. } => {
                // A single page: segment 0, page 0.
                if segment != 0 || page != 0 {
                    return Err(ErrorCode::OutOfRange);
                }
                Response::Ok
            }

            Command::GetCalPage { .. } => Response::CalPage(0),

            // ---- DAQ ----
            Command::FreeDaq => {
                self.daq_free();
                Response::Ok
            }

            Command::AllocDaq { count } => {
                if self.n_daq != 0 || self.n_odt != 0 {
                    return Err(ErrorCode::Sequence);
                }
                if count as usize > DAQ {
                    return Err(ErrorCode::MemoryOverflow);
                }
                for d in &mut self.daq[..count as usize] {
                    *d = Daq {
                        prescaler: 1,
                        ..NO_DAQ
                    };
                }
                self.n_daq = count;
                Response::Ok
            }

            Command::AllocOdt { daq, count } => {
                let d = self.daq_number(daq)?;
                if self.daq[d].n_odt != 0 || self.n_entry != 0 {
                    return Err(ErrorCode::Sequence);
                }
                if self.n_odt as usize + count as usize > ODT {
                    return Err(ErrorCode::MemoryOverflow);
                }
                self.daq[d].first_odt = self.n_odt as u8;
                self.daq[d].n_odt = count;
                self.odt[self.n_odt as usize..][..count as usize].fill(NO_ODT);
                self.n_odt += count as u16;
                Response::Ok
            }

            Command::AllocOdtEntry { daq, odt, count } => {
                let d = self.daq_number(daq)?;
                if odt >= self.daq[d].n_odt {
                    return Err(ErrorCode::OutOfRange);
                }
                let o = self.daq[d].first_odt as usize + odt as usize;
                if self.odt[o].n_entries != 0 {
                    return Err(ErrorCode::Sequence);
                }
                if self.n_entry as usize + count as usize > ENTRY {
                    return Err(ErrorCode::MemoryOverflow);
                }
                self.odt[o] = Odt {
                    first_entry: self.n_entry,
                    n_entries: count,
                };
                self.entry[self.n_entry as usize..][..count as usize].fill(NO_ENTRY);
                self.n_entry += count as u16;
                Response::Ok
            }

            Command::SetDaqPtr { daq, odt, entry } => {
                let d = self.daq_number(daq)?;
                if odt >= self.daq[d].n_odt {
                    return Err(ErrorCode::OutOfRange);
                }
                let odt = self.odt[self.daq[d].first_odt as usize + odt as usize];
                if entry >= odt.n_entries {
                    return Err(ErrorCode::OutOfRange);
                }
                self.wr_entry = odt.first_entry + entry as u16;
                self.wr_end = odt.first_entry + odt.n_entries as u16;
                Response::Ok
            }

            Command::WriteDaq(e) => {
                self.write_daq(e.size, Address::with_extension(e.address, e.extension))?;
                Response::Ok
            }

            Command::SetDaqListMode {
                mode,
                daq,
                event,
                prescaler,
                ..
            } => {
                let d = self.daq_number(daq)?;
                if mode & (daq_mode::DIRECTION | daq_mode::PID_OFF) != 0 {
                    return Err(ErrorCode::ModeNotValid); // no STIM, PID always present
                }
                if !C::ENABLED && mode & daq_mode::TIMESTAMP != 0 {
                    return Err(ErrorCode::ModeNotValid);
                }
                let dq = &mut self.daq[d];
                if dq.mode & daq_mode::RUNNING != 0 {
                    return Err(ErrorCode::DaqConfig);
                }
                dq.mode = (dq.mode & daq_mode::SELECTED) | (mode & daq_mode::TIMESTAMP);
                dq.event = event;
                dq.prescaler = if prescaler != 0 { prescaler } else { 1 };
                Response::Ok
            }

            Command::GetDaqListMode { daq } => {
                let dq = self.daq[self.daq_number(daq)?];
                Response::DaqListMode(wire::DaqListMode {
                    mode: dq.mode,
                    event: dq.event,
                    prescaler: dq.prescaler,
                    priority: 0,
                })
            }

            Command::StartStopDaqList { mode, daq } => {
                let d = self.daq_number(daq)?;
                match mode {
                    0 => self.daq_stop(d),
                    1 | 2 => {
                        if !self.daq_valid(d) {
                            return Err(ErrorCode::DaqConfig);
                        }
                        if mode == 1 {
                            self.daq_start(d);
                        } else {
                            self.daq[d].mode |= daq_mode::SELECTED;
                        }
                    }
                    _ => return Err(ErrorCode::ModeNotValid),
                }
                Response::FirstPid(self.daq[d].first_odt)
            }

            Command::StartStopSynch { mode } => {
                match mode {
                    0 => self.daq_stop_all(),
                    1 | 2 => {
                        for d in 0..self.n_daq as usize {
                            if self.daq[d].mode & daq_mode::SELECTED != 0 {
                                self.daq[d].mode &= !daq_mode::SELECTED;
                                if mode == 1 {
                                    self.daq_start(d);
                                } else {
                                    self.daq_stop(d);
                                }
                            }
                        }
                    }
                    _ => return Err(ErrorCode::ModeNotValid),
                }
                Response::Ok
            }

            Command::GetDaqClock => Response::DaqClock(if C::ENABLED {
                self.clock.timestamp()
            } else {
                0
            }),

            Command::GetDaqProcessorInfo => Response::DaqProcessorInfo(wire::DaqProcessorInfo {
                properties: daq_property::DYNAMIC
                    | daq_property::PRESCALER
                    | if C::ENABLED {
                        daq_property::TIMESTAMP
                    } else {
                        0
                    },
                max_daq: self.n_daq, // currently allocated
                max_event: self.event_count(),
                min_daq: 0,
                key: 0, // absolute ODT number
            }),

            Command::GetDaqResolutionInfo => Response::DaqResolutionInfo(wire::DaqResolutionInfo {
                granularity_daq: 1,
                max_size_daq: Self::MAX_ENTRY_SIZE,
                granularity_stim: 1,
                max_size_stim: 0,
                // Four bytes, in the clock's unit.
                timestamp_mode: if C::ENABLED {
                    0x04 | (C::UNIT.code() << 4)
                } else {
                    0
                },
                timestamp_ticks: if C::ENABLED { C::TICKS } else { 0 },
            }),

            Command::GetDaqEventInfo { event } => {
                if event >= self.event_count() {
                    return Err(ErrorCode::OutOfRange);
                }
                let mut info = wire::DaqEventInfo {
                    properties: event_property::DAQ,
                    max_daq_list: 0xFF, // no limit
                    name_length: 0,
                    cycle: 0,
                    unit: 0,
                    priority: 0,
                };
                if let Some(e) = self.config.events.get(event as usize) {
                    let name = e.name.to_bytes();
                    info.name_length = name.len() as u8;
                    info.cycle = e.cycle;
                    info.unit = e.unit.code();
                    self.mta = Mta::Text(name, 0); // UPLOAD reads the name
                }
                Response::DaqEventInfo(info)
            }

            Command::SetRequest { mode, .. } => {
                // Mode bits 0..2 are the store and clear requests.
                self.session = mode & 0x07;
                Response::Ok
            }

            // No resource is protected: the seed length is 0.
            Command::GetSeed { .. } => Response::Seed(wire::Seed {
                remaining: 0,
                seed: &[],
            }),

            // Nothing is locked; the protection status stays 0.
            Command::Unlock { .. } => Response::Protection(0),

            // No transport layer or user commands are defined.
            Command::TransportLayerCmd { .. } | Command::UserCmd { .. } => {
                return Err(ErrorCode::OutOfRange);
            }

            // Block transfer is not announced in GET_COMM_MODE_INFO.
            Command::DownloadNext { .. } | Command::DownloadMax { .. } => {
                return Err(ErrorCode::Sequence);
            }

            Command::ModifyBits {
                shift,
                and_mask,
                xor_mask,
            } => {
                if shift > 31 {
                    return Err(ErrorCode::OutOfRange);
                }
                let Mta::Target(at) = self.mta else {
                    return Err(ErrorCode::AccessDenied);
                };
                if !self.memory.read_allowed(at, 4) || !self.memory.write_allowed(at, 4) {
                    return Err(ErrorCode::AccessDenied);
                }
                let mut b = [0u8; 4];
                // SAFETY: the memory allowed the read and the write.
                unsafe { self.memory.read(at, &mut b) };
                let v = (u32::from_le_bytes(b) & !((and_mask as u32) << shift))
                    ^ ((xor_mask as u32) << shift);
                unsafe { self.memory.write(at, &v.to_le_bytes()) };
                Response::Ok
            }

            // One segment, no freeze.
            Command::GetPagProcessorInfo => Response::PagProcessorInfo {
                max_segment: 1,
                properties: 0,
            },

            // The layouts of the next two are those of the C server, byte
            // for byte; xcp-wire does not model them.
            Command::GetSegmentInfo { mode, segment, .. } => {
                if segment != 0 {
                    return Err(ErrorCode::OutOfRange);
                }
                match mode {
                    0 => Response::Data(&[0, 1, 0, 0, 0, 0, 0]), // MAX_PAGES 1
                    1 | 2 => Response::Data(&[0; 7]),
                    _ => return Err(ErrorCode::OutOfRange),
                }
            }

            Command::GetSegmentMode { segment } => {
                if segment != 0 {
                    return Err(ErrorCode::OutOfRange);
                }
                Response::Data(&[0])
            }

            Command::GetPageInfo { segment, page } => {
                if segment != 0 || page != 0 {
                    return Err(ErrorCode::PageNotValid);
                }
                Response::PageInfo {
                    properties: 0,
                    init_segment: 0,
                }
            }

            Command::SetSegmentMode { mode, segment } => {
                if mode != 0 || segment != 0 {
                    return Err(ErrorCode::ModeNotValid);
                }
                Response::Ok
            }

            Command::CopyCalPage {
                source_segment,
                source_page,
                destination_segment,
                destination_page,
            } => {
                if source_segment != 0 || destination_segment != 0 {
                    return Err(ErrorCode::OutOfRange);
                }
                if source_page != 0 || destination_page != 0 {
                    return Err(ErrorCode::PageNotValid);
                }
                Response::Ok
            }

            Command::ClearDaqList { daq } => {
                let d = self.daq_number(daq)?;
                self.daq_stop(d);
                self.daq[d].mode = 0;
                let dq = self.daq[d];
                for o in 0..dq.n_odt as usize {
                    let odt = self.odt[dq.first_odt as usize + o];
                    self.entry[odt.first_entry as usize..][..odt.n_entries as usize].fill(NO_ENTRY);
                }
                Response::Ok
            }

            Command::ReadDaq => {
                if self.wr_entry >= self.wr_end {
                    return Err(ErrorCode::Sequence);
                }
                let en = self.entry[self.wr_entry as usize];
                self.wr_entry += 1;
                // As the C server: no bit offset, and no address extension.
                Response::DaqEntry(DaqElement {
                    bit: 0xFF,
                    size: en.size,
                    extension: 0,
                    address: en.at.address,
                })
            }

            // Dynamic DAQ only: there are no predefined lists.
            Command::GetDaqListInfo { .. } => return Err(ErrorCode::OutOfRange),

            Command::WriteDaqMultiple { count, elements } => {
                if count == 0 || elements.len() < count as usize {
                    return Err(ErrorCode::OutOfRange);
                }
                for e in elements.iter() {
                    self.write_daq(e.size, Address::with_extension(e.address, e.extension))?;
                }
                Response::Ok
            }

            // One free-running clock: no grandmaster, no synchronisation.
            // The layout is that of the C server; xcp-wire does not model it.
            Command::TimeCorrelationProperties { .. } => Response::Data(&[1, 1, 0, 0, 0, 0, 0]),

            // The PGM resource is not set in CONNECT, so the programming
            // commands are unavailable rather than unknown.
            Command::Program { .. } => return Err(ErrorCode::ResourceTemporaryNotAccessible),

            Command::Unknown { .. } => return Err(ErrorCode::CmdUnknown),
        })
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
