//! Command packets (CTO, master to server).

use crate::{ByteOrder, cmd};

/// A command packet is shorter than its command needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooShort {
    /// The command code, the first byte of the packet; 0 for an empty packet.
    pub code: u8,
}

impl TooShort {
    /// Whether the packet was a CONNECT, the one command a server answers
    /// while it is not connected.
    pub const fn is_connect(&self) -> bool {
        self.code == cmd::CONNECT
    }
}

/// One element of WRITE_DAQ_MULTIPLE, and the response to READ_DAQ: an ODT
/// entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DaqElement {
    /// Bit offset, 0xFF for none.
    pub bit: u8,
    /// Size in bytes.
    pub size: u8,
    pub extension: u8,
    pub address: u32,
}

impl DaqElement {
    /// Size of an element in WRITE_DAQ_MULTIPLE.
    pub const SIZE: usize = 7;

    /// The element as WRITE_DAQ_MULTIPLE carries it.
    pub fn encode(&self, order: ByteOrder) -> [u8; Self::SIZE] {
        let a = order.bytes32(self.address);
        [self.bit, self.size, self.extension, a[0], a[1], a[2], a[3]]
    }
}

/// The elements of a WRITE_DAQ_MULTIPLE packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DaqElements<'a> {
    bytes: &'a [u8],
    order: ByteOrder,
}

impl<'a> DaqElements<'a> {
    /// Elements from their bytes, [`DaqElement::SIZE`] each; bytes after
    /// the last whole element are ignored.
    pub fn new(bytes: &'a [u8], order: ByteOrder) -> Self {
        Self {
            bytes: &bytes[..bytes.len() - bytes.len() % DaqElement::SIZE],
            order,
        }
    }

    /// The number of whole elements in the packet.
    pub fn len(&self) -> usize {
        self.bytes.len() / DaqElement::SIZE
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = DaqElement> + 'a {
        let order = self.order;
        self.bytes
            .chunks_exact(DaqElement::SIZE)
            .map(move |e| DaqElement {
                bit: e[0],
                size: e[1],
                extension: e[2],
                address: order.get32(e, 3),
            })
    }
}

/// A command packet.
///
/// The layouts are for address granularity BYTE, the only one the servers
/// here have. [`Command::parse`] asks of each command the length the C
/// server asks (`server-reference/c/src/xcp_core.c`), which for some is less than the
/// whole packet of the standard; a field in the part that may be missing
/// then reads as 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command<'a> {
    Connect {
        /// 0 normal, 1 user defined.
        mode: u8,
    },
    Disconnect,
    GetStatus,
    Synch,
    GetCommModeInfo,
    GetId {
        /// The identification type: 0 ASCII text, 1 A2L file name.
        kind: u8,
    },
    SetRequest {
        mode: u8,
        session_id: u16,
    },
    GetSeed {
        /// 0 the first part of the seed, 1 the next.
        mode: u8,
        resource: u8,
    },
    Unlock {
        /// The length of the key that remains, this part included.
        remaining: u8,
        /// The part of the key in this packet.
        key: &'a [u8],
    },
    SetMta {
        address: u32,
        extension: u8,
    },
    Upload {
        /// The number of bytes to read at the MTA.
        count: u8,
    },
    ShortUpload {
        count: u8,
        address: u32,
        extension: u8,
    },
    BuildChecksum {
        /// The size of the block at the MTA.
        size: u32,
    },
    TransportLayerCmd {
        /// The packet after the command code.
        data: &'a [u8],
    },
    UserCmd {
        /// The packet after the command code.
        data: &'a [u8],
    },
    Download {
        /// The number of bytes to write at the MTA.
        count: u8,
        /// The bytes in the packet: `count` of them, or fewer when the
        /// packet is cut off.
        data: &'a [u8],
    },
    DownloadNext {
        /// The packet after the command code.
        data: &'a [u8],
    },
    DownloadMax {
        /// The packet after the command code.
        data: &'a [u8],
    },
    ShortDownload {
        count: u8,
        address: u32,
        extension: u8,
        /// As in [`Command::Download`].
        data: &'a [u8],
    },
    ModifyBits {
        shift: u8,
        and_mask: u16,
        xor_mask: u16,
    },
    SetCalPage {
        mode: u8,
        segment: u8,
        page: u8,
    },
    GetCalPage {
        mode: u8,
        segment: u8,
    },
    GetPagProcessorInfo,
    GetSegmentInfo {
        mode: u8,
        segment: u8,
        info: u8,
        mapping: u8,
    },
    GetPageInfo {
        segment: u8,
        page: u8,
    },
    SetSegmentMode {
        mode: u8,
        segment: u8,
    },
    GetSegmentMode {
        segment: u8,
    },
    CopyCalPage {
        source_segment: u8,
        source_page: u8,
        destination_segment: u8,
        destination_page: u8,
    },
    ClearDaqList {
        daq: u16,
    },
    SetDaqPtr {
        daq: u16,
        odt: u8,
        entry: u8,
    },
    /// Writes the ODT entry at the SET_DAQ_PTR position.
    WriteDaq(DaqElement),
    SetDaqListMode {
        /// Bits of [`daq_mode`](crate::daq_mode).
        mode: u8,
        daq: u16,
        event: u16,
        prescaler: u8,
        priority: u8,
    },
    GetDaqListMode {
        daq: u16,
    },
    StartStopDaqList {
        /// 0 stop, 1 start, 2 select.
        mode: u8,
        daq: u16,
    },
    StartStopSynch {
        /// 0 stop all, 1 start the selected lists, 2 stop the selected.
        mode: u8,
    },
    GetDaqClock,
    ReadDaq,
    GetDaqProcessorInfo,
    GetDaqResolutionInfo,
    GetDaqListInfo {
        daq: u16,
    },
    GetDaqEventInfo {
        event: u16,
    },
    FreeDaq,
    AllocDaq {
        count: u16,
    },
    AllocOdt {
        daq: u16,
        count: u8,
    },
    AllocOdtEntry {
        daq: u16,
        odt: u8,
        count: u8,
    },
    /// A programming command, [`cmd::PROGRAM_START`] down to
    /// [`cmd::PROGRAM_VERIFY`]. Their packets are not modelled.
    Program {
        code: u8,
        /// The packet after the command code.
        data: &'a [u8],
    },
    WriteDaqMultiple {
        /// The number of elements the packet announces.
        count: u8,
        /// The whole elements in the packet: `count` of them, or fewer
        /// when the packet is cut off.
        elements: DaqElements<'a>,
    },
    TimeCorrelationProperties {
        /// The packet after the command code; it is not modelled.
        data: &'a [u8],
    },
    /// A code that is no command.
    Unknown {
        code: u8,
        /// The packet after the code.
        data: &'a [u8],
    },
}

/// The byte at `at`, 0 when the packet ends before it.
fn optional(packet: &[u8], at: usize) -> u8 {
    packet.get(at).copied().unwrap_or(0)
}

impl<'a> Command<'a> {
    /// Reads a command packet. `order` is the byte order of the server.
    pub fn parse(packet: &'a [u8], order: ByteOrder) -> Result<Self, TooShort> {
        let c = packet;
        let Some(&code) = c.first() else {
            return Err(TooShort { code: 0 });
        };
        let need = |n: usize| {
            if c.len() < n {
                Err(TooShort { code })
            } else {
                Ok(())
            }
        };
        // The bytes after `header`, at most `count` of them.
        let counted = |header: usize, count: u8| {
            let rest = &c[header..];
            &rest[..rest.len().min(count as usize)]
        };
        Ok(match code {
            cmd::CONNECT => {
                need(2)?;
                Self::Connect { mode: c[1] }
            }
            cmd::DISCONNECT => Self::Disconnect,
            cmd::GET_STATUS => Self::GetStatus,
            cmd::SYNCH => Self::Synch,
            cmd::GET_COMM_MODE_INFO => Self::GetCommModeInfo,
            cmd::GET_ID => {
                need(2)?;
                Self::GetId { kind: c[1] }
            }
            cmd::SET_REQUEST => {
                need(4)?;
                Self::SetRequest {
                    mode: c[1],
                    session_id: order.get16(c, 2),
                }
            }
            cmd::GET_SEED => {
                need(3)?;
                Self::GetSeed {
                    mode: c[1],
                    resource: c[2],
                }
            }
            cmd::UNLOCK => {
                need(2)?;
                Self::Unlock {
                    remaining: c[1],
                    key: counted(2, c[1]),
                }
            }
            cmd::SET_MTA => {
                need(8)?;
                Self::SetMta {
                    address: order.get32(c, 4),
                    extension: c[3],
                }
            }
            cmd::UPLOAD => {
                need(2)?;
                Self::Upload { count: c[1] }
            }
            cmd::SHORT_UPLOAD => {
                need(8)?;
                Self::ShortUpload {
                    count: c[1],
                    address: order.get32(c, 4),
                    extension: c[3],
                }
            }
            cmd::BUILD_CHECKSUM => {
                need(8)?;
                Self::BuildChecksum {
                    size: order.get32(c, 4),
                }
            }
            cmd::TRANSPORT_LAYER_CMD => Self::TransportLayerCmd { data: &c[1..] },
            cmd::USER_CMD => Self::UserCmd { data: &c[1..] },
            cmd::DOWNLOAD => {
                need(2)?;
                Self::Download {
                    count: c[1],
                    data: counted(2, c[1]),
                }
            }
            cmd::DOWNLOAD_NEXT => Self::DownloadNext { data: &c[1..] },
            cmd::DOWNLOAD_MAX => Self::DownloadMax { data: &c[1..] },
            cmd::SHORT_DOWNLOAD => {
                need(8)?;
                Self::ShortDownload {
                    count: c[1],
                    address: order.get32(c, 4),
                    extension: c[3],
                    data: counted(8, c[1]),
                }
            }
            cmd::MODIFY_BITS => {
                need(6)?;
                Self::ModifyBits {
                    shift: c[1],
                    and_mask: order.get16(c, 2),
                    xor_mask: order.get16(c, 4),
                }
            }
            cmd::SET_CAL_PAGE => {
                need(4)?;
                Self::SetCalPage {
                    mode: c[1],
                    segment: c[2],
                    page: c[3],
                }
            }
            cmd::GET_CAL_PAGE => Self::GetCalPage {
                mode: optional(c, 1),
                segment: optional(c, 2),
            },
            cmd::GET_PAG_PROCESSOR_INFO => Self::GetPagProcessorInfo,
            cmd::GET_SEGMENT_INFO => {
                need(3)?;
                Self::GetSegmentInfo {
                    mode: c[1],
                    segment: c[2],
                    info: optional(c, 3),
                    mapping: optional(c, 4),
                }
            }
            cmd::GET_PAGE_INFO => {
                need(4)?;
                Self::GetPageInfo {
                    segment: c[2],
                    page: c[3],
                }
            }
            cmd::SET_SEGMENT_MODE => {
                need(3)?;
                Self::SetSegmentMode {
                    mode: c[1],
                    segment: c[2],
                }
            }
            cmd::GET_SEGMENT_MODE => {
                need(3)?;
                Self::GetSegmentMode { segment: c[2] }
            }
            cmd::COPY_CAL_PAGE => {
                need(5)?;
                Self::CopyCalPage {
                    source_segment: c[1],
                    source_page: c[2],
                    destination_segment: c[3],
                    destination_page: c[4],
                }
            }
            cmd::CLEAR_DAQ_LIST => {
                need(4)?;
                Self::ClearDaqList {
                    daq: order.get16(c, 2),
                }
            }
            cmd::SET_DAQ_PTR => {
                need(6)?;
                Self::SetDaqPtr {
                    daq: order.get16(c, 2),
                    odt: c[4],
                    entry: c[5],
                }
            }
            cmd::WRITE_DAQ => {
                need(8)?;
                Self::WriteDaq(DaqElement {
                    bit: c[1],
                    size: c[2],
                    extension: c[3],
                    address: order.get32(c, 4),
                })
            }
            cmd::SET_DAQ_LIST_MODE => {
                need(8)?;
                Self::SetDaqListMode {
                    mode: c[1],
                    daq: order.get16(c, 2),
                    event: order.get16(c, 4),
                    prescaler: c[6],
                    priority: c[7],
                }
            }
            cmd::GET_DAQ_LIST_MODE => {
                need(4)?;
                Self::GetDaqListMode {
                    daq: order.get16(c, 2),
                }
            }
            cmd::START_STOP_DAQ_LIST => {
                need(4)?;
                Self::StartStopDaqList {
                    mode: c[1],
                    daq: order.get16(c, 2),
                }
            }
            cmd::START_STOP_SYNCH => {
                need(2)?;
                Self::StartStopSynch { mode: c[1] }
            }
            cmd::GET_DAQ_CLOCK => Self::GetDaqClock,
            cmd::READ_DAQ => Self::ReadDaq,
            cmd::GET_DAQ_PROCESSOR_INFO => Self::GetDaqProcessorInfo,
            cmd::GET_DAQ_RESOLUTION_INFO => Self::GetDaqResolutionInfo,
            cmd::GET_DAQ_LIST_INFO => Self::GetDaqListInfo {
                daq: if c.len() >= 4 { order.get16(c, 2) } else { 0 },
            },
            cmd::GET_DAQ_EVENT_INFO => {
                need(4)?;
                Self::GetDaqEventInfo {
                    event: order.get16(c, 2),
                }
            }
            cmd::FREE_DAQ => Self::FreeDaq,
            cmd::ALLOC_DAQ => {
                need(4)?;
                Self::AllocDaq {
                    count: order.get16(c, 2),
                }
            }
            cmd::ALLOC_ODT => {
                need(5)?;
                Self::AllocOdt {
                    daq: order.get16(c, 2),
                    count: c[4],
                }
            }
            cmd::ALLOC_ODT_ENTRY => {
                need(6)?;
                Self::AllocOdtEntry {
                    daq: order.get16(c, 2),
                    odt: c[4],
                    count: c[5],
                }
            }
            cmd::PROGRAM_VERIFY..=cmd::PROGRAM_START => Self::Program {
                code,
                data: &c[1..],
            },
            cmd::WRITE_DAQ_MULTIPLE => {
                need(2)?;
                let whole = (c.len() - 2) / DaqElement::SIZE;
                let bytes = &c[2..2 + whole.min(c[1] as usize) * DaqElement::SIZE];
                Self::WriteDaqMultiple {
                    count: c[1],
                    elements: DaqElements::new(bytes, order),
                }
            }
            cmd::TIME_CORRELATION_PROPERTIES => Self::TimeCorrelationProperties { data: &c[1..] },
            _ => Self::Unknown {
                code,
                data: &c[1..],
            },
        })
    }

    /// The command code: the first byte of the packet.
    pub const fn code(&self) -> u8 {
        match self {
            Self::Connect { .. } => cmd::CONNECT,
            Self::Disconnect => cmd::DISCONNECT,
            Self::GetStatus => cmd::GET_STATUS,
            Self::Synch => cmd::SYNCH,
            Self::GetCommModeInfo => cmd::GET_COMM_MODE_INFO,
            Self::GetId { .. } => cmd::GET_ID,
            Self::SetRequest { .. } => cmd::SET_REQUEST,
            Self::GetSeed { .. } => cmd::GET_SEED,
            Self::Unlock { .. } => cmd::UNLOCK,
            Self::SetMta { .. } => cmd::SET_MTA,
            Self::Upload { .. } => cmd::UPLOAD,
            Self::ShortUpload { .. } => cmd::SHORT_UPLOAD,
            Self::BuildChecksum { .. } => cmd::BUILD_CHECKSUM,
            Self::TransportLayerCmd { .. } => cmd::TRANSPORT_LAYER_CMD,
            Self::UserCmd { .. } => cmd::USER_CMD,
            Self::Download { .. } => cmd::DOWNLOAD,
            Self::DownloadNext { .. } => cmd::DOWNLOAD_NEXT,
            Self::DownloadMax { .. } => cmd::DOWNLOAD_MAX,
            Self::ShortDownload { .. } => cmd::SHORT_DOWNLOAD,
            Self::ModifyBits { .. } => cmd::MODIFY_BITS,
            Self::SetCalPage { .. } => cmd::SET_CAL_PAGE,
            Self::GetCalPage { .. } => cmd::GET_CAL_PAGE,
            Self::GetPagProcessorInfo => cmd::GET_PAG_PROCESSOR_INFO,
            Self::GetSegmentInfo { .. } => cmd::GET_SEGMENT_INFO,
            Self::GetPageInfo { .. } => cmd::GET_PAGE_INFO,
            Self::SetSegmentMode { .. } => cmd::SET_SEGMENT_MODE,
            Self::GetSegmentMode { .. } => cmd::GET_SEGMENT_MODE,
            Self::CopyCalPage { .. } => cmd::COPY_CAL_PAGE,
            Self::ClearDaqList { .. } => cmd::CLEAR_DAQ_LIST,
            Self::SetDaqPtr { .. } => cmd::SET_DAQ_PTR,
            Self::WriteDaq(_) => cmd::WRITE_DAQ,
            Self::SetDaqListMode { .. } => cmd::SET_DAQ_LIST_MODE,
            Self::GetDaqListMode { .. } => cmd::GET_DAQ_LIST_MODE,
            Self::StartStopDaqList { .. } => cmd::START_STOP_DAQ_LIST,
            Self::StartStopSynch { .. } => cmd::START_STOP_SYNCH,
            Self::GetDaqClock => cmd::GET_DAQ_CLOCK,
            Self::ReadDaq => cmd::READ_DAQ,
            Self::GetDaqProcessorInfo => cmd::GET_DAQ_PROCESSOR_INFO,
            Self::GetDaqResolutionInfo => cmd::GET_DAQ_RESOLUTION_INFO,
            Self::GetDaqListInfo { .. } => cmd::GET_DAQ_LIST_INFO,
            Self::GetDaqEventInfo { .. } => cmd::GET_DAQ_EVENT_INFO,
            Self::FreeDaq => cmd::FREE_DAQ,
            Self::AllocDaq { .. } => cmd::ALLOC_DAQ,
            Self::AllocOdt { .. } => cmd::ALLOC_ODT,
            Self::AllocOdtEntry { .. } => cmd::ALLOC_ODT_ENTRY,
            Self::Program { code, .. } | Self::Unknown { code, .. } => *code,
            Self::WriteDaqMultiple { .. } => cmd::WRITE_DAQ_MULTIPLE,
            Self::TimeCorrelationProperties { .. } => cmd::TIME_CORRELATION_PROPERTIES,
        }
    }

    /// Writes the packet into `out` and returns its length, or `None` when
    /// `out` is too short for it. Reserved bytes are 0.
    pub fn encode(&self, order: ByteOrder, out: &mut [u8]) -> Option<usize> {
        // Fixed layouts are built here and copied; none is longer.
        let mut p = [0u8; 8];
        p[0] = self.code();
        let (len, tail): (usize, &[u8]) = match *self {
            Self::Connect { mode } => {
                p[1] = mode;
                (2, &[])
            }
            Self::Disconnect
            | Self::GetStatus
            | Self::Synch
            | Self::GetCommModeInfo
            | Self::GetPagProcessorInfo
            | Self::GetDaqClock
            | Self::ReadDaq
            | Self::GetDaqProcessorInfo
            | Self::GetDaqResolutionInfo
            | Self::FreeDaq => (1, &[]),
            Self::GetId { kind } => {
                p[1] = kind;
                (2, &[])
            }
            Self::SetRequest { mode, session_id } => {
                p[1] = mode;
                order.put16(&mut p, 2, session_id);
                (4, &[])
            }
            Self::GetSeed { mode, resource } => {
                p[1] = mode;
                p[2] = resource;
                (3, &[])
            }
            Self::Unlock { remaining, key } => {
                p[1] = remaining;
                (2, key)
            }
            Self::SetMta { address, extension } => {
                p[3] = extension;
                order.put32(&mut p, 4, address);
                (8, &[])
            }
            Self::Upload { count } => {
                p[1] = count;
                (2, &[])
            }
            Self::ShortUpload {
                count,
                address,
                extension,
            } => {
                p[1] = count;
                p[3] = extension;
                order.put32(&mut p, 4, address);
                (8, &[])
            }
            Self::BuildChecksum { size } => {
                order.put32(&mut p, 4, size);
                (8, &[])
            }
            Self::TransportLayerCmd { data }
            | Self::UserCmd { data }
            | Self::DownloadNext { data }
            | Self::DownloadMax { data }
            | Self::Program { data, .. }
            | Self::TimeCorrelationProperties { data }
            | Self::Unknown { data, .. } => (1, data),
            Self::Download { count, data } => {
                p[1] = count;
                (2, data)
            }
            Self::ShortDownload {
                count,
                address,
                extension,
                data,
            } => {
                p[1] = count;
                p[3] = extension;
                order.put32(&mut p, 4, address);
                (8, data)
            }
            Self::ModifyBits {
                shift,
                and_mask,
                xor_mask,
            } => {
                p[1] = shift;
                order.put16(&mut p, 2, and_mask);
                order.put16(&mut p, 4, xor_mask);
                (6, &[])
            }
            Self::SetCalPage {
                mode,
                segment,
                page,
            } => {
                p[1] = mode;
                p[2] = segment;
                p[3] = page;
                (4, &[])
            }
            Self::GetCalPage { mode, segment } => {
                p[1] = mode;
                p[2] = segment;
                (3, &[])
            }
            Self::GetSegmentInfo {
                mode,
                segment,
                info,
                mapping,
            } => {
                p[1] = mode;
                p[2] = segment;
                p[3] = info;
                p[4] = mapping;
                (5, &[])
            }
            Self::GetPageInfo { segment, page } => {
                p[2] = segment;
                p[3] = page;
                (4, &[])
            }
            Self::SetSegmentMode { mode, segment } => {
                p[1] = mode;
                p[2] = segment;
                (3, &[])
            }
            Self::GetSegmentMode { segment } => {
                p[2] = segment;
                (3, &[])
            }
            Self::CopyCalPage {
                source_segment,
                source_page,
                destination_segment,
                destination_page,
            } => {
                p[1] = source_segment;
                p[2] = source_page;
                p[3] = destination_segment;
                p[4] = destination_page;
                (5, &[])
            }
            Self::ClearDaqList { daq }
            | Self::GetDaqListMode { daq }
            | Self::GetDaqListInfo { daq } => {
                order.put16(&mut p, 2, daq);
                (4, &[])
            }
            Self::SetDaqPtr { daq, odt, entry } => {
                order.put16(&mut p, 2, daq);
                p[4] = odt;
                p[5] = entry;
                (6, &[])
            }
            Self::WriteDaq(e) => {
                p[1] = e.bit;
                p[2] = e.size;
                p[3] = e.extension;
                order.put32(&mut p, 4, e.address);
                (8, &[])
            }
            Self::SetDaqListMode {
                mode,
                daq,
                event,
                prescaler,
                priority,
            } => {
                p[1] = mode;
                order.put16(&mut p, 2, daq);
                order.put16(&mut p, 4, event);
                p[6] = prescaler;
                p[7] = priority;
                (8, &[])
            }
            Self::StartStopDaqList { mode, daq } => {
                p[1] = mode;
                order.put16(&mut p, 2, daq);
                (4, &[])
            }
            Self::StartStopSynch { mode } => {
                p[1] = mode;
                (2, &[])
            }
            Self::GetDaqEventInfo { event } => {
                order.put16(&mut p, 2, event);
                (4, &[])
            }
            Self::AllocDaq { count } => {
                order.put16(&mut p, 2, count);
                (4, &[])
            }
            Self::AllocOdt { daq, count } => {
                order.put16(&mut p, 2, daq);
                p[4] = count;
                (5, &[])
            }
            Self::AllocOdtEntry { daq, odt, count } => {
                order.put16(&mut p, 2, daq);
                p[4] = odt;
                p[5] = count;
                (6, &[])
            }
            Self::WriteDaqMultiple { count, elements } => {
                p[1] = count;
                if elements.order != order {
                    // The elements were read in the other byte order.
                    let total = 2 + elements.bytes.len();
                    let out = out.get_mut(..total)?;
                    out[..2].copy_from_slice(&p[..2]);
                    for (slot, e) in out[2..]
                        .chunks_exact_mut(DaqElement::SIZE)
                        .zip(elements.iter())
                    {
                        slot.copy_from_slice(&e.encode(order));
                    }
                    return Some(total);
                }
                (2, elements.bytes)
            }
        };
        let out = out.get_mut(..len + tail.len())?;
        out[..len].copy_from_slice(&p[..len]);
        out[len..].copy_from_slice(tail);
        Some(out.len())
    }
}
