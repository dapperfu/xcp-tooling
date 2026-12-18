//! Response packets (server to master), and the kinds of packet a server
//! sends.
//!
//! A positive response does not say which command it answers; the master
//! knows what it asked. So [`Response::parse`] takes the command.
//!
//! The responses to GET_SEGMENT_INFO, GET_SEGMENT_MODE and
//! TIME_CORRELATION_PROPERTIES are not modelled: they are
//! [`Response::Data`], the bytes as they are.

use crate::{ByteOrder, Command, DaqElement, pid};

/// What a packet from a server is, by its first byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketKind {
    /// A positive response.
    Response,
    /// An error response.
    Error,
    /// An event packet.
    Event,
    /// A service request packet.
    Service,
    /// A DAQ packet; with the servers here the byte is the absolute ODT
    /// number.
    Daq(u8),
}

impl PacketKind {
    /// The kind of a packet with the first byte `first`.
    pub const fn of(first: u8) -> Self {
        match first {
            pid::RES => Self::Response,
            pid::ERR => Self::Error,
            pid::EV => Self::Event,
            pid::SERV => Self::Service,
            odt => Self::Daq(odt),
        }
    }
}

/// CONNECT: what the server is and how to talk to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connect {
    /// Bits of [`resource`](crate::resource).
    pub resource: u8,
    /// Bit 0 of COMM_MODE_BASIC: the byte order of every multi-byte field,
    /// `max_dto` here included.
    pub byte_order: ByteOrder,
    /// COMM_MODE_BASIC without bit 0.
    pub comm_mode: u8,
    pub max_cto: u8,
    pub max_dto: u16,
    pub protocol_version: u8,
    pub transport_version: u8,
}

/// GET_STATUS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    /// Bits of [`session`](crate::session).
    pub session: u8,
    /// The resources that are locked, bits of [`resource`](crate::resource).
    pub protection: u8,
    pub session_id: u16,
}

/// GET_COMM_MODE_INFO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommModeInfo {
    /// COMM_MODE_OPTIONAL: bit 0 block mode, bit 1 interleaved mode.
    pub optional: u8,
    pub max_bs: u8,
    pub min_st: u8,
    pub queue_size: u8,
    /// High nibble major, low nibble minor.
    pub driver_version: u8,
}

/// GET_ID: the identification is read with UPLOAD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Id {
    pub mode: u8,
    pub length: u32,
}

/// BUILD_CHECKSUM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checksum {
    /// The algorithm, as [`checksum`](crate::checksum).
    pub kind: u8,
    pub value: u32,
}

/// GET_SEED.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seed<'a> {
    /// The length of the seed that remains, this part included; 0 when the
    /// resource is not protected.
    pub remaining: u8,
    pub seed: &'a [u8],
}

/// SET_DAQ_LIST_MODE read back with GET_DAQ_LIST_MODE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DaqListMode {
    /// Bits of [`daq_mode`](crate::daq_mode).
    pub mode: u8,
    pub event: u16,
    pub prescaler: u8,
    pub priority: u8,
}

/// GET_DAQ_PROCESSOR_INFO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DaqProcessorInfo {
    /// Bits of [`daq_property`](crate::daq_property).
    pub properties: u8,
    pub max_daq: u16,
    pub max_event: u16,
    pub min_daq: u8,
    /// DAQ_KEY_BYTE: how a DAQ packet is identified.
    pub key: u8,
}

/// GET_DAQ_RESOLUTION_INFO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DaqResolutionInfo {
    pub granularity_daq: u8,
    pub max_size_daq: u8,
    pub granularity_stim: u8,
    pub max_size_stim: u8,
    /// Bits 0..2 the size of the timestamp in bytes, bits 4..7 its unit
    /// ([`Unit`](crate::Unit)).
    pub timestamp_mode: u8,
    pub timestamp_ticks: u16,
}

/// GET_DAQ_EVENT_INFO: the name is read with UPLOAD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DaqEventInfo {
    pub properties: u8,
    pub max_daq_list: u8,
    pub name_length: u8,
    pub cycle: u8,
    /// The unit of `cycle`, a code of [`Unit`](crate::Unit).
    pub unit: u8,
    pub priority: u8,
}

/// A positive response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response<'a> {
    /// The packet identifier alone.
    Ok,
    Connect(Connect),
    Status(Status),
    CommModeInfo(CommModeInfo),
    Id(Id),
    /// The bytes after the packet identifier as they are: the data of
    /// UPLOAD and SHORT_UPLOAD, and the responses that are not modelled.
    Data(&'a [u8]),
    Checksum(Checksum),
    /// GET_CAL_PAGE: the page.
    CalPage(u8),
    Seed(Seed<'a>),
    /// UNLOCK: the resources still locked.
    Protection(u8),
    DaqListMode(DaqListMode),
    /// START_STOP_DAQ_LIST: the identifier of the list's first DAQ packet.
    FirstPid(u8),
    /// GET_DAQ_CLOCK: the timestamp now.
    DaqClock(u32),
    DaqProcessorInfo(DaqProcessorInfo),
    DaqResolutionInfo(DaqResolutionInfo),
    DaqEventInfo(DaqEventInfo),
    /// GET_PAG_PROCESSOR_INFO.
    PagProcessorInfo {
        max_segment: u8,
        properties: u8,
    },
    /// GET_PAGE_INFO.
    PageInfo {
        properties: u8,
        init_segment: u8,
    },
    /// READ_DAQ.
    DaqEntry(DaqElement),
}

/// Why a packet is not the positive response to a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyError {
    /// An error response, with its code (see
    /// [`ErrorCode::from_code`](crate::ErrorCode::from_code)).
    Negative(u8),
    /// Not a response: an event, a service request or a DAQ packet.
    NotAResponse,
    /// Shorter than the response to the command.
    TooShort,
}

impl<'a> Response<'a> {
    /// The length of the packet.
    pub const fn len(&self) -> usize {
        match self {
            Self::Ok => 1,
            Self::Data(data) => 1 + data.len(),
            Self::Seed(seed) => 2 + seed.seed.len(),
            Self::Protection(_) | Self::FirstPid(_) => 2,
            Self::PagProcessorInfo { .. } | Self::PageInfo { .. } => 3,
            Self::CalPage(_) => 4,
            Self::Status(_) => 6,
            Self::DaqEventInfo(_) => 7,
            Self::Connect(_)
            | Self::CommModeInfo(_)
            | Self::Id(_)
            | Self::Checksum(_)
            | Self::DaqListMode(_)
            | Self::DaqClock(_)
            | Self::DaqProcessorInfo(_)
            | Self::DaqResolutionInfo(_)
            | Self::DaqEntry(_) => 8,
        }
    }

    /// A response is never empty: it has its packet identifier.
    pub const fn is_empty(&self) -> bool {
        false
    }

    /// Writes the packet into `out` and returns its length, or `None` when
    /// `out` is shorter than [`len`](Self::len). Reserved bytes are 0.
    /// [`Response::Connect`] is written in the byte order it names.
    pub fn encode(&self, order: ByteOrder, out: &mut [u8]) -> Option<usize> {
        let len = self.len();
        let r = out.get_mut(..len)?;
        r.fill(0);
        r[0] = pid::RES;
        match *self {
            Self::Ok => {}
            Self::Connect(c) => {
                r[1] = c.resource;
                r[2] = (c.comm_mode & !1) | matches!(c.byte_order, ByteOrder::Big) as u8;
                r[3] = c.max_cto;
                c.byte_order.put16(r, 4, c.max_dto);
                r[6] = c.protocol_version;
                r[7] = c.transport_version;
            }
            Self::Status(s) => {
                r[1] = s.session;
                r[2] = s.protection;
                order.put16(r, 4, s.session_id);
            }
            Self::CommModeInfo(c) => {
                r[2] = c.optional;
                r[4] = c.max_bs;
                r[5] = c.min_st;
                r[6] = c.queue_size;
                r[7] = c.driver_version;
            }
            Self::Id(id) => {
                r[1] = id.mode;
                order.put32(r, 4, id.length);
            }
            Self::Data(data) => r[1..].copy_from_slice(data),
            Self::Checksum(c) => {
                r[1] = c.kind;
                order.put32(r, 4, c.value);
            }
            Self::CalPage(page) => r[3] = page,
            Self::Seed(seed) => {
                r[1] = seed.remaining;
                r[2..].copy_from_slice(seed.seed);
            }
            Self::Protection(status) => r[1] = status,
            Self::DaqListMode(m) => {
                r[1] = m.mode;
                order.put16(r, 4, m.event);
                r[6] = m.prescaler;
                r[7] = m.priority;
            }
            Self::FirstPid(first) => r[1] = first,
            Self::DaqClock(timestamp) => order.put32(r, 4, timestamp),
            Self::DaqProcessorInfo(i) => {
                r[1] = i.properties;
                order.put16(r, 2, i.max_daq);
                order.put16(r, 4, i.max_event);
                r[6] = i.min_daq;
                r[7] = i.key;
            }
            Self::DaqResolutionInfo(i) => {
                r[1] = i.granularity_daq;
                r[2] = i.max_size_daq;
                r[3] = i.granularity_stim;
                r[4] = i.max_size_stim;
                r[5] = i.timestamp_mode;
                order.put16(r, 6, i.timestamp_ticks);
            }
            Self::DaqEventInfo(i) => {
                r[1] = i.properties;
                r[2] = i.max_daq_list;
                r[3] = i.name_length;
                r[4] = i.cycle;
                r[5] = i.unit;
                r[6] = i.priority;
            }
            Self::PagProcessorInfo {
                max_segment,
                properties,
            } => {
                r[1] = max_segment;
                r[2] = properties;
            }
            Self::PageInfo {
                properties,
                init_segment,
            } => {
                r[1] = properties;
                r[2] = init_segment;
            }
            Self::DaqEntry(e) => {
                r[1] = e.bit;
                r[2] = e.size;
                r[3] = e.extension;
                order.put32(r, 4, e.address);
            }
        }
        Some(len)
    }

    /// Reads the response to `command`. `order` is the byte order of the
    /// server; the response to CONNECT carries its own.
    pub fn parse(
        command: &Command,
        packet: &'a [u8],
        order: ByteOrder,
    ) -> Result<Self, ReplyError> {
        let r = packet;
        match r.first().map(|&first| PacketKind::of(first)) {
            None => return Err(ReplyError::TooShort),
            Some(PacketKind::Response) => {}
            Some(PacketKind::Error) => {
                return r
                    .get(1)
                    .map_or(Err(ReplyError::TooShort), |&e| Err(ReplyError::Negative(e)));
            }
            Some(_) => return Err(ReplyError::NotAResponse),
        }
        let need = |n: usize| {
            if r.len() < n {
                Err(ReplyError::TooShort)
            } else {
                Ok(())
            }
        };
        Ok(match command {
            Command::Connect { .. } => {
                need(8)?;
                let byte_order = if r[2] & 1 != 0 {
                    ByteOrder::Big
                } else {
                    ByteOrder::Little
                };
                Self::Connect(Connect {
                    resource: r[1],
                    byte_order,
                    comm_mode: r[2] & !1,
                    max_cto: r[3],
                    max_dto: byte_order.get16(r, 4),
                    protocol_version: r[6],
                    transport_version: r[7],
                })
            }
            Command::GetStatus => {
                need(6)?;
                Self::Status(Status {
                    session: r[1],
                    protection: r[2],
                    session_id: order.get16(r, 4),
                })
            }
            Command::GetCommModeInfo => {
                need(8)?;
                Self::CommModeInfo(CommModeInfo {
                    optional: r[2],
                    max_bs: r[4],
                    min_st: r[5],
                    queue_size: r[6],
                    driver_version: r[7],
                })
            }
            Command::GetId { .. } => {
                need(8)?;
                Self::Id(Id {
                    mode: r[1],
                    length: order.get32(r, 4),
                })
            }
            Command::Upload { count } | Command::ShortUpload { count, .. } => {
                need(1 + *count as usize)?;
                Self::Data(&r[1..1 + *count as usize])
            }
            Command::BuildChecksum { .. } => {
                need(8)?;
                Self::Checksum(Checksum {
                    kind: r[1],
                    value: order.get32(r, 4),
                })
            }
            Command::GetCalPage { .. } => {
                need(4)?;
                Self::CalPage(r[3])
            }
            Command::GetSeed { .. } => {
                need(2)?;
                let rest = &r[2..];
                Self::Seed(Seed {
                    remaining: r[1],
                    seed: &rest[..rest.len().min(r[1] as usize)],
                })
            }
            Command::Unlock { .. } => {
                need(2)?;
                Self::Protection(r[1])
            }
            Command::GetDaqListMode { .. } => {
                need(8)?;
                Self::DaqListMode(DaqListMode {
                    mode: r[1],
                    event: order.get16(r, 4),
                    prescaler: r[6],
                    priority: r[7],
                })
            }
            Command::StartStopDaqList { .. } => {
                need(2)?;
                Self::FirstPid(r[1])
            }
            Command::GetDaqClock => {
                need(8)?;
                Self::DaqClock(order.get32(r, 4))
            }
            Command::GetDaqProcessorInfo => {
                need(8)?;
                Self::DaqProcessorInfo(DaqProcessorInfo {
                    properties: r[1],
                    max_daq: order.get16(r, 2),
                    max_event: order.get16(r, 4),
                    min_daq: r[6],
                    key: r[7],
                })
            }
            Command::GetDaqResolutionInfo => {
                need(8)?;
                Self::DaqResolutionInfo(DaqResolutionInfo {
                    granularity_daq: r[1],
                    max_size_daq: r[2],
                    granularity_stim: r[3],
                    max_size_stim: r[4],
                    timestamp_mode: r[5],
                    timestamp_ticks: order.get16(r, 6),
                })
            }
            Command::GetDaqEventInfo { .. } => {
                need(7)?;
                Self::DaqEventInfo(DaqEventInfo {
                    properties: r[1],
                    max_daq_list: r[2],
                    name_length: r[3],
                    cycle: r[4],
                    unit: r[5],
                    priority: r[6],
                })
            }
            Command::GetPagProcessorInfo => {
                need(3)?;
                Self::PagProcessorInfo {
                    max_segment: r[1],
                    properties: r[2],
                }
            }
            Command::GetPageInfo { .. } => {
                need(3)?;
                Self::PageInfo {
                    properties: r[1],
                    init_segment: r[2],
                }
            }
            Command::ReadDaq => {
                need(8)?;
                Self::DaqEntry(DaqElement {
                    bit: r[1],
                    size: r[2],
                    extension: r[3],
                    address: order.get32(r, 4),
                })
            }
            // Not modelled, or a command of another kind: the bytes.
            Command::GetSegmentInfo { .. }
            | Command::GetSegmentMode { .. }
            | Command::TimeCorrelationProperties { .. }
            | Command::TransportLayerCmd { .. }
            | Command::UserCmd { .. }
            | Command::Program { .. }
            | Command::GetDaqListInfo { .. }
            | Command::Unknown { .. } => Self::Data(&r[1..]),
            // The commands with nothing to report.
            Command::Disconnect
            | Command::Synch
            | Command::SetRequest { .. }
            | Command::SetMta { .. }
            | Command::Download { .. }
            | Command::DownloadNext { .. }
            | Command::DownloadMax { .. }
            | Command::ShortDownload { .. }
            | Command::ModifyBits { .. }
            | Command::SetCalPage { .. }
            | Command::SetSegmentMode { .. }
            | Command::CopyCalPage { .. }
            | Command::ClearDaqList { .. }
            | Command::SetDaqPtr { .. }
            | Command::WriteDaq(_)
            | Command::SetDaqListMode { .. }
            | Command::StartStopSynch { .. }
            | Command::FreeDaq
            | Command::AllocDaq { .. }
            | Command::AllocOdt { .. }
            | Command::AllocOdtEntry { .. }
            | Command::WriteDaqMultiple { .. } => Self::Ok,
        })
    }
}

/// Writes the error response for `code` into `out` and returns its length,
/// 2. `None` when `out` is shorter.
pub fn encode_error(code: crate::ErrorCode, out: &mut [u8]) -> Option<usize> {
    out.get_mut(..2)?.copy_from_slice(&[pid::ERR, code.code()]);
    Some(2)
}
