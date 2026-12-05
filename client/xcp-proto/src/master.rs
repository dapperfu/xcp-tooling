//! XCP master command layer.

use crate::transport::Transport;
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::time::{Duration, Instant};

/// XCP command codes (ASAM MCD-1 XCP, standard + DAQ commands).
pub mod cmd {
    pub const CONNECT: u8 = 0xFF;
    pub const DISCONNECT: u8 = 0xFE;
    pub const GET_STATUS: u8 = 0xFD;
    pub const SYNCH: u8 = 0xFC;
    pub const GET_COMM_MODE_INFO: u8 = 0xFB;
    pub const GET_ID: u8 = 0xFA;
    pub const SET_MTA: u8 = 0xF6;
    pub const UPLOAD: u8 = 0xF5;
    pub const SHORT_UPLOAD: u8 = 0xF4;
    pub const BUILD_CHECKSUM: u8 = 0xF3;
    pub const DOWNLOAD: u8 = 0xF0;
    pub const DOWNLOAD_NEXT: u8 = 0xEF;
    pub const SHORT_DOWNLOAD: u8 = 0xED;
    pub const CLEAR_DAQ_LIST: u8 = 0xE3;
    pub const SET_DAQ_PTR: u8 = 0xE2;
    pub const WRITE_DAQ: u8 = 0xE1;
    pub const SET_DAQ_LIST_MODE: u8 = 0xE0;
    pub const START_STOP_DAQ_LIST: u8 = 0xDE;
    pub const START_STOP_SYNCH: u8 = 0xDD;
    pub const GET_DAQ_CLOCK: u8 = 0xDC;
    pub const GET_DAQ_PROCESSOR_INFO: u8 = 0xDA;
    pub const GET_DAQ_RESOLUTION_INFO: u8 = 0xD9;
    pub const GET_DAQ_EVENT_INFO: u8 = 0xD7;
    pub const FREE_DAQ: u8 = 0xD6;
    pub const ALLOC_DAQ: u8 = 0xD5;
    pub const ALLOC_ODT: u8 = 0xD4;
    pub const ALLOC_ODT_ENTRY: u8 = 0xD3;
    pub const SET_REQUEST: u8 = 0xF9;
    pub const GET_SEED: u8 = 0xF8;
    pub const UNLOCK: u8 = 0xF7;
    pub const TRANSPORT_LAYER_CMD: u8 = 0xF2;
    pub const USER_CMD: u8 = 0xF1;
    pub const DOWNLOAD_MAX: u8 = 0xEE;
    pub const MODIFY_BITS: u8 = 0xEC;
    pub const SET_CAL_PAGE: u8 = 0xEB;
    pub const GET_CAL_PAGE: u8 = 0xEA;
    pub const GET_PAG_PROCESSOR_INFO: u8 = 0xE9;
    pub const GET_SEGMENT_INFO: u8 = 0xE8;
    pub const GET_PAGE_INFO: u8 = 0xE7;
    pub const SET_SEGMENT_MODE: u8 = 0xE6;
    pub const GET_SEGMENT_MODE: u8 = 0xE5;
    pub const COPY_CAL_PAGE: u8 = 0xE4;
    pub const READ_DAQ: u8 = 0xDB;
    pub const GET_DAQ_LIST_MODE: u8 = 0xDF;
    pub const GET_DAQ_LIST_INFO: u8 = 0xD8;
    pub const PROGRAM_START: u8 = 0xD2;
    pub const PROGRAM_CLEAR: u8 = 0xD1;
    pub const PROGRAM: u8 = 0xD0;
    pub const PROGRAM_RESET: u8 = 0xCF;
    pub const GET_PGM_PROCESSOR_INFO: u8 = 0xCE;
    pub const GET_SECTOR_INFO: u8 = 0xCD;
    pub const PROGRAM_PREPARE: u8 = 0xCC;
    pub const PROGRAM_FORMAT: u8 = 0xCB;
    pub const PROGRAM_NEXT: u8 = 0xCA;
    pub const PROGRAM_MAX: u8 = 0xC9;
    pub const PROGRAM_VERIFY: u8 = 0xC8;
    pub const WRITE_DAQ_MULTIPLE: u8 = 0xC7;
    pub const TIME_CORRELATION_PROPERTIES: u8 = 0xC6;

    /// Packet identifiers slave -> master.
    pub const PID_RES: u8 = 0xFF;
    pub const PID_ERR: u8 = 0xFE;
    pub const PID_EV: u8 = 0xFD;
    pub const PID_SERV: u8 = 0xFC;
}

/// Name of an XCP error code (ERR_*).
pub fn error_name(code: u8) -> &'static str {
    match code {
        0x00 => "ERR_CMD_SYNCH",
        0x10 => "ERR_CMD_BUSY",
        0x11 => "ERR_DAQ_ACTIVE",
        0x12 => "ERR_PGM_ACTIVE",
        0x20 => "ERR_CMD_UNKNOWN",
        0x21 => "ERR_CMD_SYNTAX",
        0x22 => "ERR_OUT_OF_RANGE",
        0x23 => "ERR_WRITE_PROTECTED",
        0x24 => "ERR_ACCESS_DENIED",
        0x25 => "ERR_ACCESS_LOCKED",
        0x26 => "ERR_PAGE_NOT_VALID",
        0x27 => "ERR_MODE_NOT_VALID",
        0x28 => "ERR_SEGMENT_NOT_VALID",
        0x29 => "ERR_SEQUENCE",
        0x2A => "ERR_DAQ_CONFIG",
        0x30 => "ERR_MEMORY_OVERFLOW",
        0x31 => "ERR_GENERIC",
        0x32 => "ERR_VERIFY",
        0x33 => "ERR_RESOURCE_TEMPORARY_NOT_ACCESSIBLE",
        _ => "ERR_UNKNOWN_CODE",
    }
}

#[derive(Debug)]
pub enum XcpError {
    Io(io::Error),
    /// No response within the command timeout.
    Timeout {
        command: u8,
    },
    /// Negative response (ERR packet) from the slave.
    Slave {
        command: u8,
        code: u8,
    },
    /// Response too short or otherwise malformed.
    Malformed {
        command: u8,
        detail: String,
    },
    NotConnected,
    /// The request cannot be expressed with the slave's limits.
    Unsupported(String),
}

impl fmt::Display for XcpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            XcpError::Io(e) => write!(f, "transport error: {e}"),
            XcpError::Timeout { command } => {
                write!(f, "timeout waiting for response to command 0x{command:02X}")
            }
            XcpError::Slave { command, code } => {
                write!(
                    f,
                    "slave rejected command 0x{command:02X}: {} (0x{code:02X})",
                    error_name(*code)
                )
            }
            XcpError::Malformed { command, detail } => {
                write!(f, "malformed response to 0x{command:02X}: {detail}")
            }
            XcpError::NotConnected => write!(f, "not connected"),
            XcpError::Unsupported(s) => write!(f, "unsupported: {s}"),
        }
    }
}
impl std::error::Error for XcpError {}
impl From<io::Error> for XcpError {
    fn from(e: io::Error) -> Self {
        XcpError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, XcpError>;

/// Slave properties from the CONNECT response.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConnectInfo {
    pub resource: u8,
    pub comm_mode_basic: u8,
    pub big_endian: bool,
    /// Address granularity in bytes (1, 2 or 4).
    pub address_granularity: u8,
    pub max_cto: u8,
    pub max_dto: u16,
    pub protocol_version: u8,
    pub transport_version: u8,
}

impl ConnectInfo {
    pub fn supports_daq(&self) -> bool {
        self.resource & 0x04 != 0
    }
    pub fn supports_cal(&self) -> bool {
        self.resource & 0x01 != 0
    }
}

/// DAQ processor + resolution info.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DaqInfo {
    pub properties: u8,
    pub max_daq: u16,
    pub max_event_channel: u16,
    pub min_daq: u8,
    pub key_byte: u8,
    pub granularity_odt_entry: u8,
    pub max_odt_entry_size: u8,
    pub timestamp_mode: u8,
    pub timestamp_ticks: u16,
}

impl DaqInfo {
    pub fn dynamic(&self) -> bool {
        self.properties & 0x01 != 0
    }
    pub fn timestamp_supported(&self) -> bool {
        self.properties & 0x10 != 0 && self.timestamp_size() > 0
    }
    /// Timestamp field size in bytes (0, 1, 2 or 4).
    pub fn timestamp_size(&self) -> u8 {
        match self.timestamp_mode & 0x07 {
            1 => 1,
            2 => 2,
            4 => 4,
            _ => 0,
        }
    }
    /// Seconds per timestamp tick.
    pub fn timestamp_resolution(&self) -> f64 {
        let unit = (self.timestamp_mode >> 4) as i32; // 0 = 1ns ... 9 = 1s
        self.timestamp_ticks.max(1) as f64 * 10f64.powi(unit - 9)
    }
    /// Identification field type: 0 = absolute ODT number, 1 = rel ODT + DAQ byte,
    /// 2 = rel ODT + DAQ word, 3 = rel ODT + fill + DAQ word.
    pub fn id_field_type(&self) -> u8 {
        self.key_byte >> 6
    }
    /// Bytes of the DTO identification field.
    pub fn id_field_size(&self) -> usize {
        match self.id_field_type() {
            0 => 1,
            1 => 2,
            2 => 3,
            _ => 4,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DaqEventInfo {
    pub channel: u16,
    pub name: String,
    pub properties: u8,
    pub max_daq_list: u8,
    pub time_cycle: u8,
    pub time_unit: u8,
    pub priority: u8,
}

impl DaqEventInfo {
    /// Event cycle time in seconds, if the event is cyclic.
    pub fn cycle_seconds(&self) -> Option<f64> {
        if self.time_cycle == 0 {
            return None;
        }
        Some(self.time_cycle as f64 * 10f64.powi(self.time_unit as i32 - 9))
    }
}

/// XCP master bound to one transport.
pub struct XcpMaster {
    transport: Box<dyn Transport>,
    pub info: ConnectInfo,
    connected: bool,
    pub timeout: Duration,
    /// DTO packets received while waiting for command responses or in [`XcpMaster::poll`].
    dto_queue: VecDeque<(Instant, Vec<u8>)>,
    /// EV packets received (event code + payload).
    pub events: VecDeque<Vec<u8>>,
    /// Total commands sent / responses received (diagnostics).
    pub stats_commands: u64,
}

impl XcpMaster {
    pub fn new(transport: Box<dyn Transport>) -> Self {
        Self {
            transport,
            info: ConnectInfo {
                max_cto: 8,
                max_dto: 8,
                address_granularity: 1,
                ..Default::default()
            },
            connected: false,
            timeout: Duration::from_millis(1000),
            dto_queue: VecDeque::new(),
            events: VecDeque::new(),
            stats_commands: 0,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }
    pub fn transport_name(&self) -> String {
        self.transport.describe()
    }

    // ------------------------------------------------------------ byte order helpers
    pub fn put_u16(&self, v: u16) -> [u8; 2] {
        if self.info.big_endian {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }
    pub fn put_u32(&self, v: u32) -> [u8; 4] {
        if self.info.big_endian {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }
    pub fn get_u16(&self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        if self.info.big_endian {
            u16::from_be_bytes(a)
        } else {
            u16::from_le_bytes(a)
        }
    }
    pub fn get_u32(&self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        if self.info.big_endian {
            u32::from_be_bytes(a)
        } else {
            u32::from_le_bytes(a)
        }
    }

    // ------------------------------------------------------------ core exchange

    /// Send a command packet and wait for its positive response.
    /// DTOs and events arriving meanwhile are queued.
    pub fn command(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        let command = packet[0];
        self.transport.send(packet)?;
        self.stats_commands += 1;
        let deadline = Instant::now() + self.timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(XcpError::Timeout { command });
            }
            let Some(p) = self.transport.recv(left)? else {
                return Err(XcpError::Timeout { command });
            };
            match p[0] {
                cmd::PID_RES => return Ok(p),
                cmd::PID_ERR => {
                    return Err(XcpError::Slave {
                        command,
                        code: p.get(1).copied().unwrap_or(0x31),
                    });
                }
                cmd::PID_EV => self.events.push_back(p),
                cmd::PID_SERV => {}
                _ => self.dto_queue.push_back((Instant::now(), p)),
            }
        }
    }

    fn expect_len(command: u8, r: &[u8], n: usize) -> Result<()> {
        if r.len() < n {
            return Err(XcpError::Malformed {
                command,
                detail: format!("{} bytes, expected >= {n}", r.len()),
            });
        }
        Ok(())
    }

    /// Receive pending DTO packets for up to `timeout` (returns early once
    /// something arrived and the line went idle).
    pub fn poll(&mut self, timeout: Duration) -> Result<()> {
        let mut wait = timeout;
        loop {
            match self.transport.recv(wait)? {
                Some(p) => {
                    match p[0] {
                        cmd::PID_EV => self.events.push_back(p),
                        cmd::PID_RES | cmd::PID_ERR | cmd::PID_SERV => {} // stray response
                        _ => self.dto_queue.push_back((Instant::now(), p)),
                    }
                    wait = Duration::ZERO;
                    if self.dto_queue.len() > 4096 {
                        return Ok(());
                    }
                }
                None => return Ok(()),
            }
        }
    }

    /// Take one queued DTO packet (arrival time, raw packet including PID).
    pub fn pop_dto(&mut self) -> Option<(Instant, Vec<u8>)> {
        self.dto_queue.pop_front()
    }
    pub fn clear_dto_queue(&mut self) {
        self.dto_queue.clear();
    }

    // ------------------------------------------------------------ standard commands

    pub fn connect(&mut self) -> Result<ConnectInfo> {
        let r = self.command(&[cmd::CONNECT, 0x00])?;
        Self::expect_len(cmd::CONNECT, &r, 8)?;
        let big_endian = r[2] & 0x01 != 0;
        let max_dto = if big_endian {
            u16::from_be_bytes([r[4], r[5]])
        } else {
            u16::from_le_bytes([r[4], r[5]])
        };
        self.info = ConnectInfo {
            resource: r[1],
            comm_mode_basic: r[2],
            big_endian,
            address_granularity: 1 << ((r[2] >> 1) & 0x03),
            max_cto: r[3].max(8),
            max_dto: max_dto.max(8),
            protocol_version: r[6],
            transport_version: r[7],
        };
        self.connected = true;
        Ok(self.info.clone())
    }

    pub fn disconnect(&mut self) -> Result<()> {
        let r = self.command(&[cmd::DISCONNECT]);
        self.connected = false;
        r.map(|_| ())
    }

    /// Returns (session status, protection status, session configuration id).
    pub fn get_status(&mut self) -> Result<(u8, u8, u16)> {
        let r = self.command(&[cmd::GET_STATUS])?;
        Self::expect_len(cmd::GET_STATUS, &r, 6)?;
        Ok((r[1], r[2], self.get_u16(&r[4..6])))
    }

    /// SYNCH: the slave always answers with ERR_CMD_SYNCH, which is success here.
    pub fn synch(&mut self) -> Result<()> {
        match self.command(&[cmd::SYNCH]) {
            Ok(_) | Err(XcpError::Slave { code: 0x00, .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// GET_ID: identification string (type 1 = ASAM-MC2 file name without path).
    pub fn get_id(&mut self, id_type: u8) -> Result<String> {
        let r = self.command(&[cmd::GET_ID, id_type])?;
        Self::expect_len(cmd::GET_ID, &r, 8)?;
        let len = self.get_u32(&r[4..8]) as usize;
        let data = if r[1] & 0x01 != 0 {
            r.get(8..8 + len).map(|s| s.to_vec()).unwrap_or_default()
        } else {
            self.upload(len)?
        };
        Ok(String::from_utf8_lossy(&data)
            .trim_end_matches('\0')
            .to_string())
    }

    pub fn set_mta(&mut self, addr: u32, ext: u8) -> Result<()> {
        let a = self.put_u32(addr);
        self.command(&[cmd::SET_MTA, 0, 0, ext, a[0], a[1], a[2], a[3]])
            .map(|_| ())
    }

    /// Largest UPLOAD payload per packet.
    pub fn max_upload_chunk(&self) -> usize {
        (self.info.max_cto as usize - 1).min(255)
    }
    /// Largest DOWNLOAD payload per packet.
    pub fn max_download_chunk(&self) -> usize {
        (self.info.max_cto as usize - 2).min(255)
    }

    /// UPLOAD `len` bytes from the current MTA, split into MAX_CTO sized packets.
    pub fn upload(&mut self, len: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let n = (len - out.len()).min(self.max_upload_chunk());
            let r = self.command(&[cmd::UPLOAD, n as u8])?;
            Self::expect_len(cmd::UPLOAD, &r, 1 + n)?;
            out.extend_from_slice(&r[1..1 + n]);
        }
        Ok(out)
    }

    /// Read `len` bytes at `addr`. Uses SHORT_UPLOAD when it fits in one packet,
    /// SET_MTA + UPLOAD sequence otherwise.
    pub fn read_memory(&mut self, addr: u32, ext: u8, len: usize) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        if len <= self.max_upload_chunk() {
            let a = self.put_u32(addr);
            let r =
                self.command(&[cmd::SHORT_UPLOAD, len as u8, 0, ext, a[0], a[1], a[2], a[3]])?;
            Self::expect_len(cmd::SHORT_UPLOAD, &r, 1 + len)?;
            return Ok(r[1..1 + len].to_vec());
        }
        self.set_mta(addr, ext)?;
        self.upload(len)
    }

    /// Write `data` at `addr` using SET_MTA + DOWNLOAD, split into MAX_CTO sized packets.
    pub fn write_memory(&mut self, addr: u32, ext: u8, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        self.set_mta(addr, ext)?;
        for chunk in data.chunks(self.max_download_chunk()) {
            let mut p = Vec::with_capacity(chunk.len() + 2);
            p.push(cmd::DOWNLOAD);
            p.push(chunk.len() as u8);
            p.extend_from_slice(chunk);
            self.command(&p)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ DAQ commands

    pub fn get_daq_info(&mut self) -> Result<DaqInfo> {
        let r = self.command(&[cmd::GET_DAQ_PROCESSOR_INFO])?;
        Self::expect_len(cmd::GET_DAQ_PROCESSOR_INFO, &r, 8)?;
        let mut d = DaqInfo {
            properties: r[1],
            max_daq: self.get_u16(&r[2..4]),
            max_event_channel: self.get_u16(&r[4..6]),
            min_daq: r[6],
            key_byte: r[7],
            granularity_odt_entry: 1,
            max_odt_entry_size: 0xFF,
            ..Default::default()
        };
        // Resolution info is optional; keep permissive defaults if it is missing.
        if let Ok(r) = self.command(&[cmd::GET_DAQ_RESOLUTION_INFO])
            && r.len() >= 8
        {
            d.granularity_odt_entry = r[1].max(1);
            d.max_odt_entry_size = r[2].max(1);
            d.timestamp_mode = r[5];
            d.timestamp_ticks = self.get_u16(&r[6..8]);
        }
        Ok(d)
    }

    pub fn get_daq_event_info(&mut self, channel: u16) -> Result<DaqEventInfo> {
        let c = self.put_u16(channel);
        let r = self.command(&[cmd::GET_DAQ_EVENT_INFO, 0, c[0], c[1]])?;
        Self::expect_len(cmd::GET_DAQ_EVENT_INFO, &r, 7)?;
        let name_len = r[3] as usize;
        let name = if name_len > 0 {
            match self.upload(name_len) {
                Ok(b) => String::from_utf8_lossy(&b)
                    .trim_end_matches('\0')
                    .to_string(),
                Err(_) => String::new(),
            }
        } else {
            String::new()
        };
        Ok(DaqEventInfo {
            channel,
            name: if name.is_empty() {
                format!("event_{channel}")
            } else {
                name
            },
            properties: r[1],
            max_daq_list: r[2],
            time_cycle: r[4],
            time_unit: r[5],
            priority: r[6],
        })
    }

    /// Query all event channels announced by GET_DAQ_PROCESSOR_INFO.
    pub fn get_daq_events(&mut self, info: &DaqInfo) -> Vec<DaqEventInfo> {
        (0..info.max_event_channel)
            .filter_map(|c| self.get_daq_event_info(c).ok())
            .collect()
    }

    pub fn free_daq(&mut self) -> Result<()> {
        self.command(&[cmd::FREE_DAQ]).map(|_| ())
    }
    pub fn alloc_daq(&mut self, count: u16) -> Result<()> {
        let c = self.put_u16(count);
        self.command(&[cmd::ALLOC_DAQ, 0, c[0], c[1]]).map(|_| ())
    }
    pub fn alloc_odt(&mut self, daq: u16, odt_count: u8) -> Result<()> {
        let d = self.put_u16(daq);
        self.command(&[cmd::ALLOC_ODT, 0, d[0], d[1], odt_count])
            .map(|_| ())
    }
    pub fn alloc_odt_entry(&mut self, daq: u16, odt: u8, entries: u8) -> Result<()> {
        let d = self.put_u16(daq);
        self.command(&[cmd::ALLOC_ODT_ENTRY, 0, d[0], d[1], odt, entries])
            .map(|_| ())
    }
    pub fn set_daq_ptr(&mut self, daq: u16, odt: u8, entry: u8) -> Result<()> {
        let d = self.put_u16(daq);
        self.command(&[cmd::SET_DAQ_PTR, 0, d[0], d[1], odt, entry])
            .map(|_| ())
    }
    pub fn write_daq(&mut self, size: u8, ext: u8, addr: u32) -> Result<()> {
        let a = self.put_u32(addr);
        self.command(&[cmd::WRITE_DAQ, 0xFF, size, ext, a[0], a[1], a[2], a[3]])
            .map(|_| ())
    }
    pub fn set_daq_list_mode(
        &mut self,
        mode: u8,
        daq: u16,
        event: u16,
        prescaler: u8,
        priority: u8,
    ) -> Result<()> {
        let d = self.put_u16(daq);
        let e = self.put_u16(event);
        self.command(&[
            cmd::SET_DAQ_LIST_MODE,
            mode,
            d[0],
            d[1],
            e[0],
            e[1],
            prescaler.max(1),
            priority,
        ])
        .map(|_| ())
    }
    /// mode: 0 = stop, 1 = start, 2 = select. Returns FIRST_PID.
    pub fn start_stop_daq_list(&mut self, mode: u8, daq: u16) -> Result<u8> {
        let d = self.put_u16(daq);
        let r = self.command(&[cmd::START_STOP_DAQ_LIST, mode, d[0], d[1]])?;
        Ok(r.get(1).copied().unwrap_or(0))
    }
    /// mode: 0 = stop all, 1 = start selected, 2 = stop selected.
    pub fn start_stop_synch(&mut self, mode: u8) -> Result<()> {
        self.command(&[cmd::START_STOP_SYNCH, mode]).map(|_| ())
    }
    pub fn get_daq_clock(&mut self) -> Result<u32> {
        let r = self.command(&[cmd::GET_DAQ_CLOCK])?;
        Self::expect_len(cmd::GET_DAQ_CLOCK, &r, 8)?;
        Ok(self.get_u32(&r[4..8]))
    }

    /// SET_REQUEST. `mode` bits 0..2 are the store/clear requests.
    pub fn set_request(&mut self, mode: u8, session_id: u16) -> Result<()> {
        let id = self.put_u16(session_id);
        self.command(&[cmd::SET_REQUEST, mode, id[0], id[1]])
            .map(|_| ())
    }

    /// GET_SEED. Returns the seed bytes. An empty seed means the resource is not protected.
    pub fn get_seed(&mut self, mode: u8, resource: u8) -> Result<Vec<u8>> {
        let r = self.command(&[cmd::GET_SEED, mode, resource])?;
        Self::expect_len(cmd::GET_SEED, &r, 2)?;
        let n = r[1] as usize;
        if r.len() >= 2 + n {
            Ok(r[2..2 + n].to_vec())
        } else {
            self.upload(n)
        }
    }

    /// UNLOCK. Returns the protection status byte.
    pub fn unlock(&mut self, key: &[u8]) -> Result<u8> {
        let mut p = Vec::with_capacity(2 + key.len());
        p.push(cmd::UNLOCK);
        p.push(key.len() as u8);
        p.extend_from_slice(key);
        let r = self.command(&p)?;
        Self::expect_len(cmd::UNLOCK, &r, 2)?;
        Ok(r[1])
    }

    pub fn transport_layer_cmd(&mut self, sub: &[u8]) -> Result<Vec<u8>> {
        let mut p = vec![cmd::TRANSPORT_LAYER_CMD];
        p.extend_from_slice(sub);
        self.command(&p)
    }

    pub fn user_cmd(&mut self, sub: &[u8]) -> Result<Vec<u8>> {
        let mut p = vec![cmd::USER_CMD];
        p.extend_from_slice(sub);
        self.command(&p)
    }

    pub fn download_next(&mut self, data: &[u8]) -> Result<()> {
        let mut p = vec![cmd::DOWNLOAD_NEXT, data.len() as u8];
        p.extend_from_slice(data);
        self.command(&p).map(|_| ())
    }

    pub fn download_max(&mut self, data: &[u8]) -> Result<()> {
        let mut p = vec![cmd::DOWNLOAD_MAX];
        p.extend_from_slice(data);
        self.command(&p).map(|_| ())
    }

    /// MODIFY_BITS at the current MTA. `shift` is 0..31.
    pub fn modify_bits(&mut self, shift: u8, and_mask: u16, xor_mask: u16) -> Result<()> {
        let a = self.put_u16(and_mask);
        let x = self.put_u16(xor_mask);
        self.command(&[cmd::MODIFY_BITS, shift, a[0], a[1], x[0], x[1]])
            .map(|_| ())
    }

    /// GET_PAG_PROCESSOR_INFO: (max segments, properties).
    pub fn get_pag_processor_info(&mut self) -> Result<(u8, u8)> {
        let r = self.command(&[cmd::GET_PAG_PROCESSOR_INFO])?;
        Self::expect_len(cmd::GET_PAG_PROCESSOR_INFO, &r, 3)?;
        Ok((r[1], r[2]))
    }

    pub fn get_segment_info(&mut self, mode: u8, segment: u8) -> Result<Vec<u8>> {
        let r = self.command(&[cmd::GET_SEGMENT_INFO, mode, segment, 0, 0, 0])?;
        Self::expect_len(cmd::GET_SEGMENT_INFO, &r, 8)?;
        Ok(r)
    }

    pub fn get_page_info(&mut self, segment: u8, page: u8) -> Result<(u8, u8)> {
        let r = self.command(&[cmd::GET_PAGE_INFO, 0, segment, page])?;
        Self::expect_len(cmd::GET_PAGE_INFO, &r, 3)?;
        Ok((r[1], r[2]))
    }

    pub fn set_segment_mode(&mut self, mode: u8, segment: u8) -> Result<()> {
        self.command(&[cmd::SET_SEGMENT_MODE, mode, segment])
            .map(|_| ())
    }

    pub fn get_segment_mode(&mut self, segment: u8) -> Result<u8> {
        let r = self.command(&[cmd::GET_SEGMENT_MODE, 0, segment])?;
        Self::expect_len(cmd::GET_SEGMENT_MODE, &r, 2)?;
        Ok(r[1])
    }

    pub fn copy_cal_page(
        &mut self,
        src_seg: u8,
        src_page: u8,
        dst_seg: u8,
        dst_page: u8,
    ) -> Result<()> {
        self.command(&[cmd::COPY_CAL_PAGE, src_seg, src_page, dst_seg, dst_page])
            .map(|_| ())
    }

    pub fn clear_daq_list(&mut self, daq: u16) -> Result<()> {
        let d = self.put_u16(daq);
        self.command(&[cmd::CLEAR_DAQ_LIST, 0, d[0], d[1]])
            .map(|_| ())
    }

    /// READ_DAQ at the current DAQ pointer. Returns (bit offset, size, extension, address).
    pub fn read_daq(&mut self) -> Result<(u8, u8, u8, u32)> {
        let r = self.command(&[cmd::READ_DAQ])?;
        Self::expect_len(cmd::READ_DAQ, &r, 8)?;
        Ok((r[1], r[2], r[3], self.get_u32(&r[4..8])))
    }

    pub fn get_daq_list_info(&mut self, daq: u16) -> Result<Vec<u8>> {
        let d = self.put_u16(daq);
        self.command(&[cmd::GET_DAQ_LIST_INFO, 0, d[0], d[1]])
    }

    /// PROGRAM_START through PROGRAM_VERIFY. This slave does not offer PGM.
    pub fn program_command(&mut self, command: u8, payload: &[u8]) -> Result<Vec<u8>> {
        let mut p = vec![command];
        p.extend_from_slice(payload);
        self.command(&p)
    }

    pub fn write_daq_multiple(&mut self, entries: &[(u8, u8, u8, u32)]) -> Result<()> {
        let mut p = vec![cmd::WRITE_DAQ_MULTIPLE, entries.len() as u8];
        for &(bit, size, ext, addr) in entries {
            let a = self.put_u32(addr);
            p.extend_from_slice(&[bit, size, ext, a[0], a[1], a[2], a[3]]);
        }
        self.command(&p).map(|_| ())
    }

    /// TIME_CORRELATION_PROPERTIES. Returns the raw positive response.
    pub fn time_correlation_properties(&mut self) -> Result<Vec<u8>> {
        let r = self.command(&[cmd::TIME_CORRELATION_PROPERTIES])?;
        Self::expect_len(cmd::TIME_CORRELATION_PROPERTIES, &r, 8)?;
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Scripted transport: records sent packets, replays canned responses.
    struct Script {
        sent: Arc<Mutex<Vec<Vec<u8>>>>,
        replies: VecDeque<Vec<u8>>,
    }
    impl Transport for Script {
        fn send(&mut self, p: &[u8]) -> io::Result<()> {
            self.sent.lock().unwrap().push(p.to_vec());
            Ok(())
        }
        fn recv(&mut self, _t: Duration) -> io::Result<Option<Vec<u8>>> {
            Ok(self.replies.pop_front())
        }
        fn describe(&self) -> String {
            "script".into()
        }
    }
    fn master(replies: Vec<Vec<u8>>) -> (XcpMaster, Arc<Mutex<Vec<Vec<u8>>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let mut m = XcpMaster::new(Box::new(Script {
            sent: sent.clone(),
            replies: replies.into(),
        }));
        m.timeout = Duration::from_millis(20);
        (m, sent)
    }

    #[test]
    fn connect_decodes_little_and_big_endian() {
        let (mut m, sent) = master(vec![vec![0xFF, 0x05, 0x00, 0x08, 0x00, 0x01, 1, 1]]);
        let i = m.connect().unwrap();
        assert_eq!(sent.lock().unwrap()[0], vec![0xFF, 0x00]);
        assert!(
            !i.big_endian
                && i.max_cto == 8
                && i.max_dto == 256
                && i.supports_daq()
                && i.supports_cal()
        );

        let (mut m, _) = master(vec![vec![0xFF, 0x04, 0x01, 0x40, 0x01, 0x00, 1, 1]]);
        let i = m.connect().unwrap();
        assert!(i.big_endian);
        assert_eq!(i.max_dto, 256);
        assert_eq!(m.put_u32(0x11223344), [0x11, 0x22, 0x33, 0x44]);
    }

    #[test]
    fn short_upload_encoding() {
        let (mut m, sent) = master(vec![vec![0xFF, 1, 2, 3, 4]]);
        let d = m.read_memory(0x20001000, 0, 4).unwrap();
        assert_eq!(d, vec![1, 2, 3, 4]);
        assert_eq!(
            sent.lock().unwrap()[0],
            vec![0xF4, 4, 0, 0, 0x00, 0x10, 0x00, 0x20]
        );
    }

    #[test]
    fn long_read_is_split_by_max_cto() {
        // MAX_CTO = 8 -> 7 bytes per UPLOAD. 16 bytes => SET_MTA + 3 UPLOADs (7,7,2).
        let (mut m, sent) = master(vec![
            vec![0xFF],
            vec![0xFF, 0, 1, 2, 3, 4, 5, 6],
            vec![0xFF, 7, 8, 9, 10, 11, 12, 13],
            vec![0xFF, 14, 15],
        ]);
        let d = m.read_memory(0x100, 0, 16).unwrap();
        assert_eq!(d, (0u8..16).collect::<Vec<_>>());
        let s = sent.lock().unwrap();
        assert_eq!(s[0][0], cmd::SET_MTA);
        assert_eq!(s[1], vec![cmd::UPLOAD, 7]);
        assert_eq!(s[3], vec![cmd::UPLOAD, 2]);
    }

    #[test]
    fn download_is_split_by_max_cto() {
        let (mut m, sent) = master(vec![vec![0xFF]; 4]);
        m.write_memory(0x100, 0, &[9; 13]).unwrap(); // 6 bytes per DOWNLOAD at MAX_CTO 8
        let s = sent.lock().unwrap();
        assert_eq!(s.len(), 4);
        assert_eq!(s[1], vec![cmd::DOWNLOAD, 6, 9, 9, 9, 9, 9, 9]);
        assert_eq!(s[3], vec![cmd::DOWNLOAD, 1, 9]);
    }

    #[test]
    fn error_and_timeout_and_dto_interleave() {
        let (mut m, _) = master(vec![vec![0x00, 0xAA], vec![0xFE, 0x22]]);
        match m.read_memory(0, 0, 1) {
            Err(XcpError::Slave { code: 0x22, .. }) => {}
            other => panic!("{other:?}"),
        }
        assert_eq!(m.pop_dto().unwrap().1, vec![0x00, 0xAA]);
        assert!(matches!(m.get_status(), Err(XcpError::Timeout { .. })));
        assert_eq!(error_name(0x22), "ERR_OUT_OF_RANGE");
    }

    #[test]
    fn timestamp_resolution() {
        let d = DaqInfo {
            timestamp_mode: 0x34,
            timestamp_ticks: 10,
            properties: 0x10,
            ..Default::default()
        };
        assert_eq!(d.timestamp_size(), 4);
        assert!((d.timestamp_resolution() - 10e-6).abs() < 1e-12); // unit 3 = 1us, 10 ticks
    }
}
