//! XCP master command layer.

use crate::transport::Transport;
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::time::{Duration, Instant};
use xcp_wire::{
    ByteOrder, Command, DaqElement, DaqElements, ErrorCode, PacketKind, ReplyError, Response,
};

/// The command codes and the packet identifiers, from `xcp-wire`.
pub use xcp_wire::{cmd, pid};

/// Name of an XCP error code (ERR_*).
pub fn error_name(code: u8) -> &'static str {
    ErrorCode::from_code(code).map_or("ERR_UNKNOWN_CODE", ErrorCode::name)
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
    /// The byte order of the slave, known after CONNECT.
    pub fn byte_order(&self) -> ByteOrder {
        if self.info.big_endian {
            ByteOrder::Big
        } else {
            ByteOrder::Little
        }
    }
    pub fn put_u16(&self, v: u16) -> [u8; 2] {
        self.byte_order().bytes16(v)
    }
    pub fn put_u32(&self, v: u32) -> [u8; 4] {
        self.byte_order().bytes32(v)
    }
    pub fn get_u16(&self, b: &[u8]) -> u16 {
        self.byte_order().u16([b[0], b[1]])
    }
    pub fn get_u32(&self, b: &[u8]) -> u32 {
        self.byte_order().u32([b[0], b[1], b[2], b[3]])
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
            match PacketKind::of(p[0]) {
                PacketKind::Response => return Ok(p),
                PacketKind::Error => {
                    return Err(XcpError::Slave {
                        command,
                        code: p.get(1).copied().unwrap_or(ErrorCode::Generic.code()),
                    });
                }
                PacketKind::Event => self.events.push_back(p),
                PacketKind::Service => {}
                PacketKind::Daq(_) => self.dto_queue.push_back((Instant::now(), p)),
            }
        }
    }

    /// Send a command and wait for its positive response, which is returned
    /// as it came. The command is written in the slave's byte order.
    pub fn request(&mut self, command: &Command) -> Result<Vec<u8>> {
        // The longest: WRITE_DAQ_MULTIPLE with 255 elements.
        let mut packet = [0u8; 2 + 255 * DaqElement::SIZE];
        let n = command
            .encode(self.byte_order(), &mut packet)
            .ok_or_else(|| XcpError::Unsupported("command longer than a packet".into()))?;
        self.command(&packet[..n])
    }

    /// Read the response `packet` to `command`.
    fn reply<'a>(&self, command: &Command, packet: &'a [u8]) -> Result<Response<'a>> {
        Response::parse(command, packet, self.byte_order()).map_err(|e| match e {
            ReplyError::Negative(code) => XcpError::Slave {
                command: command.code(),
                code,
            },
            ReplyError::TooShort | ReplyError::NotAResponse => XcpError::Malformed {
                command: command.code(),
                detail: format!("{} bytes: too short", packet.len()),
            },
        })
    }

    /// Send a command, read its response and take from it what `pick`
    /// wants.
    fn ask<T>(&mut self, command: Command, pick: impl FnOnce(Response) -> Option<T>) -> Result<T> {
        let packet = self.request(&command)?;
        let response = self.reply(&command, &packet)?;
        pick(response).ok_or_else(|| XcpError::Malformed {
            command: command.code(),
            detail: "not the response to this command".into(),
        })
    }

    /// Send a command whose response carries nothing.
    fn tell(&mut self, command: Command) -> Result<()> {
        self.request(&command).map(|_| ())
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
                    match PacketKind::of(p[0]) {
                        PacketKind::Event => self.events.push_back(p),
                        // a stray response
                        PacketKind::Response | PacketKind::Error | PacketKind::Service => {}
                        PacketKind::Daq(_) => self.dto_queue.push_back((Instant::now(), p)),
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
        let c = self.ask(Command::Connect { mode: 0 }, |r| match r {
            Response::Connect(c) => Some(c),
            _ => None,
        })?;
        let big_endian = c.byte_order == ByteOrder::Big;
        self.info = ConnectInfo {
            resource: c.resource,
            comm_mode_basic: c.comm_mode | big_endian as u8,
            big_endian,
            address_granularity: 1 << ((c.comm_mode >> 1) & 0x03),
            max_cto: c.max_cto.max(8),
            max_dto: c.max_dto.max(8),
            protocol_version: c.protocol_version,
            transport_version: c.transport_version,
        };
        self.connected = true;
        Ok(self.info.clone())
    }

    pub fn disconnect(&mut self) -> Result<()> {
        let r = self.tell(Command::Disconnect);
        self.connected = false;
        r
    }

    /// Returns (session status, protection status, session configuration id).
    pub fn get_status(&mut self) -> Result<(u8, u8, u16)> {
        self.ask(Command::GetStatus, |r| match r {
            Response::Status(s) => Some((s.session, s.protection, s.session_id)),
            _ => None,
        })
    }

    /// SYNCH: the slave always answers with ERR_CMD_SYNCH, which is success here.
    pub fn synch(&mut self) -> Result<()> {
        match self.tell(Command::Synch) {
            Ok(()) => Ok(()),
            Err(XcpError::Slave { code, .. }) if code == ErrorCode::CmdSynch.code() => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// GET_ID: identification string (type 1 = ASAM-MC2 file name without path).
    pub fn get_id(&mut self, id_type: u8) -> Result<String> {
        let command = Command::GetId { kind: id_type };
        let packet = self.request(&command)?;
        let Response::Id(id) = self.reply(&command, &packet)? else {
            unreachable!("the response to GET_ID is an Id");
        };
        let len = id.length as usize;
        let data = if id.mode & 0x01 != 0 {
            // Transfer mode: the identification follows in this packet.
            packet
                .get(8..8 + len)
                .map(|s| s.to_vec())
                .unwrap_or_default()
        } else {
            self.upload(len)?
        };
        Ok(String::from_utf8_lossy(&data)
            .trim_end_matches('\0')
            .to_string())
    }

    pub fn set_mta(&mut self, addr: u32, ext: u8) -> Result<()> {
        self.tell(Command::SetMta {
            address: addr,
            extension: ext,
        })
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
            let part = self.ask(Command::Upload { count: n as u8 }, |r| match r {
                Response::Data(d) => Some(d.to_vec()),
                _ => None,
            })?;
            out.extend(part);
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
            let command = Command::ShortUpload {
                count: len as u8,
                address: addr,
                extension: ext,
            };
            return self.ask(command, |r| match r {
                Response::Data(d) => Some(d.to_vec()),
                _ => None,
            });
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
            self.tell(Command::Download {
                count: chunk.len() as u8,
                data: chunk,
            })?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ DAQ commands

    pub fn get_daq_info(&mut self) -> Result<DaqInfo> {
        let p = self.ask(Command::GetDaqProcessorInfo, |r| match r {
            Response::DaqProcessorInfo(p) => Some(p),
            _ => None,
        })?;
        let mut d = DaqInfo {
            properties: p.properties,
            max_daq: p.max_daq,
            max_event_channel: p.max_event,
            min_daq: p.min_daq,
            key_byte: p.key,
            granularity_odt_entry: 1,
            max_odt_entry_size: 0xFF,
            ..Default::default()
        };
        // Resolution info is optional; keep permissive defaults if it is missing.
        if let Ok(r) = self.ask(Command::GetDaqResolutionInfo, |r| match r {
            Response::DaqResolutionInfo(r) => Some(r),
            _ => None,
        }) {
            d.granularity_odt_entry = r.granularity_daq.max(1);
            d.max_odt_entry_size = r.max_size_daq.max(1);
            d.timestamp_mode = r.timestamp_mode;
            d.timestamp_ticks = r.timestamp_ticks;
        }
        Ok(d)
    }

    pub fn get_daq_event_info(&mut self, channel: u16) -> Result<DaqEventInfo> {
        let e = self.ask(Command::GetDaqEventInfo { event: channel }, |r| match r {
            Response::DaqEventInfo(e) => Some(e),
            _ => None,
        })?;
        let name_len = e.name_length as usize;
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
            properties: e.properties,
            max_daq_list: e.max_daq_list,
            time_cycle: e.cycle,
            time_unit: e.unit,
            priority: e.priority,
        })
    }

    /// Query all event channels announced by GET_DAQ_PROCESSOR_INFO.
    pub fn get_daq_events(&mut self, info: &DaqInfo) -> Vec<DaqEventInfo> {
        (0..info.max_event_channel)
            .filter_map(|c| self.get_daq_event_info(c).ok())
            .collect()
    }

    pub fn free_daq(&mut self) -> Result<()> {
        self.tell(Command::FreeDaq)
    }
    pub fn alloc_daq(&mut self, count: u16) -> Result<()> {
        self.tell(Command::AllocDaq { count })
    }
    pub fn alloc_odt(&mut self, daq: u16, odt_count: u8) -> Result<()> {
        self.tell(Command::AllocOdt {
            daq,
            count: odt_count,
        })
    }
    pub fn alloc_odt_entry(&mut self, daq: u16, odt: u8, entries: u8) -> Result<()> {
        self.tell(Command::AllocOdtEntry {
            daq,
            odt,
            count: entries,
        })
    }
    pub fn set_daq_ptr(&mut self, daq: u16, odt: u8, entry: u8) -> Result<()> {
        self.tell(Command::SetDaqPtr { daq, odt, entry })
    }
    pub fn write_daq(&mut self, size: u8, ext: u8, addr: u32) -> Result<()> {
        self.tell(Command::WriteDaq(DaqElement {
            bit: 0xFF,
            size,
            extension: ext,
            address: addr,
        }))
    }
    pub fn set_daq_list_mode(
        &mut self,
        mode: u8,
        daq: u16,
        event: u16,
        prescaler: u8,
        priority: u8,
    ) -> Result<()> {
        self.tell(Command::SetDaqListMode {
            mode,
            daq,
            event,
            prescaler: prescaler.max(1),
            priority,
        })
    }
    /// mode: 0 = stop, 1 = start, 2 = select. Returns FIRST_PID.
    pub fn start_stop_daq_list(&mut self, mode: u8, daq: u16) -> Result<u8> {
        let command = Command::StartStopDaqList { mode, daq };
        let packet = self.request(&command)?;
        // A slave that leaves FIRST_PID out is taken to mean 0.
        Ok(match self.reply(&command, &packet) {
            Ok(Response::FirstPid(first)) => first,
            _ => 0,
        })
    }
    /// mode: 0 = stop all, 1 = start selected, 2 = stop selected.
    pub fn start_stop_synch(&mut self, mode: u8) -> Result<()> {
        self.tell(Command::StartStopSynch { mode })
    }
    pub fn get_daq_clock(&mut self) -> Result<u32> {
        self.ask(Command::GetDaqClock, |r| match r {
            Response::DaqClock(t) => Some(t),
            _ => None,
        })
    }

    /// SET_REQUEST. `mode` bits 0..2 are the store/clear requests.
    pub fn set_request(&mut self, mode: u8, session_id: u16) -> Result<()> {
        self.tell(Command::SetRequest { mode, session_id })
    }

    /// GET_SEED. Returns the seed bytes. An empty seed means the resource is not protected.
    pub fn get_seed(&mut self, mode: u8, resource: u8) -> Result<Vec<u8>> {
        let (remaining, seed) = self.ask(Command::GetSeed { mode, resource }, |r| match r {
            Response::Seed(s) => Some((s.remaining as usize, s.seed.to_vec())),
            _ => None,
        })?;
        if seed.len() >= remaining {
            Ok(seed)
        } else {
            self.upload(remaining)
        }
    }

    /// UNLOCK. Returns the protection status byte.
    pub fn unlock(&mut self, key: &[u8]) -> Result<u8> {
        let command = Command::Unlock {
            remaining: key.len() as u8,
            key,
        };
        self.ask(command, |r| match r {
            Response::Protection(status) => Some(status),
            _ => None,
        })
    }

    pub fn transport_layer_cmd(&mut self, sub: &[u8]) -> Result<Vec<u8>> {
        self.request(&Command::TransportLayerCmd { data: sub })
    }

    pub fn user_cmd(&mut self, sub: &[u8]) -> Result<Vec<u8>> {
        self.request(&Command::UserCmd { data: sub })
    }

    pub fn download_next(&mut self, data: &[u8]) -> Result<()> {
        let mut counted = vec![data.len() as u8];
        counted.extend_from_slice(data);
        self.tell(Command::DownloadNext { data: &counted })
    }

    pub fn download_max(&mut self, data: &[u8]) -> Result<()> {
        self.tell(Command::DownloadMax { data })
    }

    /// MODIFY_BITS at the current MTA. `shift` is 0..31.
    pub fn modify_bits(&mut self, shift: u8, and_mask: u16, xor_mask: u16) -> Result<()> {
        self.tell(Command::ModifyBits {
            shift,
            and_mask,
            xor_mask,
        })
    }

    /// GET_PAG_PROCESSOR_INFO: (max segments, properties).
    pub fn get_pag_processor_info(&mut self) -> Result<(u8, u8)> {
        self.ask(Command::GetPagProcessorInfo, |r| match r {
            Response::PagProcessorInfo {
                max_segment,
                properties,
            } => Some((max_segment, properties)),
            _ => None,
        })
    }

    /// GET_SEGMENT_INFO. Returns the raw positive response: `xcp-wire` does
    /// not model it.
    pub fn get_segment_info(&mut self, mode: u8, segment: u8) -> Result<Vec<u8>> {
        let command = Command::GetSegmentInfo {
            mode,
            segment,
            info: 0,
            mapping: 0,
        };
        let r = self.request(&command)?;
        Self::expect_len(command.code(), &r, 8)?;
        Ok(r)
    }

    pub fn get_page_info(&mut self, segment: u8, page: u8) -> Result<(u8, u8)> {
        self.ask(Command::GetPageInfo { segment, page }, |r| match r {
            Response::PageInfo {
                properties,
                init_segment,
            } => Some((properties, init_segment)),
            _ => None,
        })
    }

    pub fn set_segment_mode(&mut self, mode: u8, segment: u8) -> Result<()> {
        self.tell(Command::SetSegmentMode { mode, segment })
    }

    /// GET_SEGMENT_MODE. The mode is taken from the byte after the packet
    /// identifier, where the C server puts it.
    pub fn get_segment_mode(&mut self, segment: u8) -> Result<u8> {
        let command = Command::GetSegmentMode { segment };
        let r = self.request(&command)?;
        Self::expect_len(command.code(), &r, 2)?;
        Ok(r[1])
    }

    pub fn copy_cal_page(
        &mut self,
        src_seg: u8,
        src_page: u8,
        dst_seg: u8,
        dst_page: u8,
    ) -> Result<()> {
        self.tell(Command::CopyCalPage {
            source_segment: src_seg,
            source_page: src_page,
            destination_segment: dst_seg,
            destination_page: dst_page,
        })
    }

    pub fn clear_daq_list(&mut self, daq: u16) -> Result<()> {
        self.tell(Command::ClearDaqList { daq })
    }

    /// READ_DAQ at the current DAQ pointer. Returns (bit offset, size, extension, address).
    pub fn read_daq(&mut self) -> Result<(u8, u8, u8, u32)> {
        self.ask(Command::ReadDaq, |r| match r {
            Response::DaqEntry(e) => Some((e.bit, e.size, e.extension, e.address)),
            _ => None,
        })
    }

    pub fn get_daq_list_info(&mut self, daq: u16) -> Result<Vec<u8>> {
        self.request(&Command::GetDaqListInfo { daq })
    }

    /// PROGRAM_START through PROGRAM_VERIFY. This slave does not offer PGM.
    pub fn program_command(&mut self, command: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.request(&Command::Program {
            code: command,
            data: payload,
        })
    }

    pub fn write_daq_multiple(&mut self, entries: &[(u8, u8, u8, u32)]) -> Result<()> {
        let order = self.byte_order();
        let bytes: Vec<u8> = entries
            .iter()
            .flat_map(|&(bit, size, extension, address)| {
                DaqElement {
                    bit,
                    size,
                    extension,
                    address,
                }
                .encode(order)
            })
            .collect();
        self.tell(Command::WriteDaqMultiple {
            count: entries.len() as u8,
            elements: DaqElements::new(&bytes, order),
        })
    }

    /// TIME_CORRELATION_PROPERTIES. Returns the raw positive response.
    pub fn time_correlation_properties(&mut self) -> Result<Vec<u8>> {
        let command = Command::TimeCorrelationProperties { data: &[] };
        let r = self.request(&command)?;
        Self::expect_len(command.code(), &r, 8)?;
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
