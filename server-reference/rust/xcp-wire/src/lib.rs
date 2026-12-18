//! The packets of the XCP protocol layer, for a server and for a master:
//! [`Command`] and [`Response`] with `parse` and `encode` in either
//! [`ByteOrder`], and the numbers under them: command codes, error codes,
//! packet identifiers and the bit masks of the fields.
//!
//! ```
//! use xcp_wire::{ByteOrder, Command, Response};
//!
//! // The master asks for four bytes at an address ...
//! let ask = Command::ShortUpload { count: 4, address: 0x2000_0010, extension: 0 };
//! let mut packet = [0u8; 8];
//! let n = ask.encode(ByteOrder::Big, &mut packet).unwrap();
//! assert_eq!(packet[..n], [0xF4, 4, 0, 0, 0x20, 0x00, 0x00, 0x10]);
//! // ... the server reads the packet ...
//! assert_eq!(Command::parse(&packet[..n], ByteOrder::Big), Ok(ask));
//! // ... and the master reads its answer.
//! let answer = [0xFF, 1, 2, 3, 4];
//! assert_eq!(Response::parse(&ask, &answer, ByteOrder::Big), Ok(Response::Data(&[1, 2, 3, 4])));
//! ```
//!
//! The command and error numbers are those of the public pyxcp constants
//! (<https://github.com/christoph2/pyxcp>), as in `server-reference/c/CONTRACT.md`. The
//! layouts are those of the C server (`server-reference/c/src/xcp_core.c`), for address
//! granularity BYTE.

#![no_std]

mod command;
mod order;
mod response;

pub use command::{Command, DaqElement, DaqElements, TooShort};
pub use order::ByteOrder;
pub use response::{
    Checksum, CommModeInfo, Connect, DaqEventInfo, DaqListMode, DaqProcessorInfo,
    DaqResolutionInfo, Id, PacketKind, ReplyError, Response, Seed, Status, encode_error,
};

/// Command codes: the first byte of a command packet (CTO).
pub mod cmd {
    pub const CONNECT: u8 = 0xFF;
    pub const DISCONNECT: u8 = 0xFE;
    pub const GET_STATUS: u8 = 0xFD;
    pub const SYNCH: u8 = 0xFC;
    pub const GET_COMM_MODE_INFO: u8 = 0xFB;
    pub const GET_ID: u8 = 0xFA;
    pub const SET_REQUEST: u8 = 0xF9;
    pub const GET_SEED: u8 = 0xF8;
    pub const UNLOCK: u8 = 0xF7;
    pub const SET_MTA: u8 = 0xF6;
    pub const UPLOAD: u8 = 0xF5;
    pub const SHORT_UPLOAD: u8 = 0xF4;
    pub const BUILD_CHECKSUM: u8 = 0xF3;
    pub const TRANSPORT_LAYER_CMD: u8 = 0xF2;
    pub const USER_CMD: u8 = 0xF1;
    pub const DOWNLOAD: u8 = 0xF0;
    pub const DOWNLOAD_NEXT: u8 = 0xEF;
    pub const DOWNLOAD_MAX: u8 = 0xEE;
    pub const SHORT_DOWNLOAD: u8 = 0xED;
    pub const MODIFY_BITS: u8 = 0xEC;
    pub const SET_CAL_PAGE: u8 = 0xEB;
    pub const GET_CAL_PAGE: u8 = 0xEA;
    pub const GET_PAG_PROCESSOR_INFO: u8 = 0xE9;
    pub const GET_SEGMENT_INFO: u8 = 0xE8;
    pub const GET_PAGE_INFO: u8 = 0xE7;
    pub const SET_SEGMENT_MODE: u8 = 0xE6;
    pub const GET_SEGMENT_MODE: u8 = 0xE5;
    pub const COPY_CAL_PAGE: u8 = 0xE4;
    pub const CLEAR_DAQ_LIST: u8 = 0xE3;
    pub const SET_DAQ_PTR: u8 = 0xE2;
    pub const WRITE_DAQ: u8 = 0xE1;
    pub const SET_DAQ_LIST_MODE: u8 = 0xE0;
    pub const GET_DAQ_LIST_MODE: u8 = 0xDF;
    pub const START_STOP_DAQ_LIST: u8 = 0xDE;
    pub const START_STOP_SYNCH: u8 = 0xDD;
    pub const GET_DAQ_CLOCK: u8 = 0xDC;
    pub const READ_DAQ: u8 = 0xDB;
    pub const GET_DAQ_PROCESSOR_INFO: u8 = 0xDA;
    pub const GET_DAQ_RESOLUTION_INFO: u8 = 0xD9;
    pub const GET_DAQ_LIST_INFO: u8 = 0xD8;
    pub const GET_DAQ_EVENT_INFO: u8 = 0xD7;
    pub const FREE_DAQ: u8 = 0xD6;
    pub const ALLOC_DAQ: u8 = 0xD5;
    pub const ALLOC_ODT: u8 = 0xD4;
    pub const ALLOC_ODT_ENTRY: u8 = 0xD3;
    /// The first (highest) code of the programming commands.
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
    /// The last (lowest) code of the programming commands.
    pub const PROGRAM_VERIFY: u8 = 0xC8;
    pub const WRITE_DAQ_MULTIPLE: u8 = 0xC7;
    pub const TIME_CORRELATION_PROPERTIES: u8 = 0xC6;
}

/// Packet identifiers of the packets a server sends. A first byte below
/// [`pid::SERV`] is a DAQ packet, and the byte is its absolute ODT number.
pub mod pid {
    /// Positive response.
    pub const RES: u8 = 0xFF;
    /// Error response; the error code follows.
    pub const ERR: u8 = 0xFE;
    /// Event packet.
    pub const EV: u8 = 0xFD;
    /// Service request packet.
    pub const SERV: u8 = 0xFC;
}

/// The error code of an error response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ErrorCode {
    /// Answer to SYNCH.
    CmdSynch = 0x00,
    CmdBusy = 0x10,
    DaqActive = 0x11,
    PgmActive = 0x12,
    CmdUnknown = 0x20,
    CmdSyntax = 0x21,
    OutOfRange = 0x22,
    WriteProtected = 0x23,
    AccessDenied = 0x24,
    AccessLocked = 0x25,
    PageNotValid = 0x26,
    ModeNotValid = 0x27,
    SegmentNotValid = 0x28,
    Sequence = 0x29,
    DaqConfig = 0x2A,
    MemoryOverflow = 0x30,
    Generic = 0x31,
    Verify = 0x32,
    ResourceTemporaryNotAccessible = 0x33,
}

impl ErrorCode {
    /// The code as it is sent.
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// The error of a code in an error response; `None` for a code that is
    /// not in this list.
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0x00 => Self::CmdSynch,
            0x10 => Self::CmdBusy,
            0x11 => Self::DaqActive,
            0x12 => Self::PgmActive,
            0x20 => Self::CmdUnknown,
            0x21 => Self::CmdSyntax,
            0x22 => Self::OutOfRange,
            0x23 => Self::WriteProtected,
            0x24 => Self::AccessDenied,
            0x25 => Self::AccessLocked,
            0x26 => Self::PageNotValid,
            0x27 => Self::ModeNotValid,
            0x28 => Self::SegmentNotValid,
            0x29 => Self::Sequence,
            0x2A => Self::DaqConfig,
            0x30 => Self::MemoryOverflow,
            0x31 => Self::Generic,
            0x32 => Self::Verify,
            0x33 => Self::ResourceTemporaryNotAccessible,
            _ => return None,
        })
    }

    /// The name of the error in the standard, as `ERR_OUT_OF_RANGE`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::CmdSynch => "ERR_CMD_SYNCH",
            Self::CmdBusy => "ERR_CMD_BUSY",
            Self::DaqActive => "ERR_DAQ_ACTIVE",
            Self::PgmActive => "ERR_PGM_ACTIVE",
            Self::CmdUnknown => "ERR_CMD_UNKNOWN",
            Self::CmdSyntax => "ERR_CMD_SYNTAX",
            Self::OutOfRange => "ERR_OUT_OF_RANGE",
            Self::WriteProtected => "ERR_WRITE_PROTECTED",
            Self::AccessDenied => "ERR_ACCESS_DENIED",
            Self::AccessLocked => "ERR_ACCESS_LOCKED",
            Self::PageNotValid => "ERR_PAGE_NOT_VALID",
            Self::ModeNotValid => "ERR_MODE_NOT_VALID",
            Self::SegmentNotValid => "ERR_SEGMENT_NOT_VALID",
            Self::Sequence => "ERR_SEQUENCE",
            Self::DaqConfig => "ERR_DAQ_CONFIG",
            Self::MemoryOverflow => "ERR_MEMORY_OVERFLOW",
            Self::Generic => "ERR_GENERIC",
            Self::Verify => "ERR_VERIFY",
            Self::ResourceTemporaryNotAccessible => "ERR_RESOURCE_TEMPORARY_NOT_ACCESSIBLE",
        }
    }
}

/// Resource bits (CONNECT, GET_STATUS).
pub mod resource {
    pub const CAL_PAG: u8 = 0x01;
    pub const DAQ: u8 = 0x04;
    pub const STIM: u8 = 0x08;
    pub const PGM: u8 = 0x10;
}

/// Session status bits (GET_STATUS) and the request bits of SET_REQUEST.
pub mod session {
    pub const STORE_CAL_REQ: u8 = 0x01;
    pub const STORE_DAQ_REQ: u8 = 0x04;
    pub const CLEAR_DAQ_REQ: u8 = 0x08;
    pub const DAQ_RUNNING: u8 = 0x40;
    pub const RESUME: u8 = 0x80;
}

/// Checksum types (BUILD_CHECKSUM).
pub mod checksum {
    /// The sum of the bytes, as a byte.
    pub const ADD_11: u8 = 0x01;
}

/// DAQ properties (GET_DAQ_PROCESSOR_INFO).
pub mod daq_property {
    /// Lists are allocated by the master.
    pub const DYNAMIC: u8 = 0x01;
    pub const PRESCALER: u8 = 0x02;
    pub const RESUME: u8 = 0x04;
    pub const BIT_STIM: u8 = 0x08;
    pub const TIMESTAMP: u8 = 0x10;
    pub const PID_OFF: u8 = 0x20;
}

/// Event channel properties (GET_DAQ_EVENT_INFO).
pub mod event_property {
    /// The channel can drive DAQ lists.
    pub const DAQ: u8 = 0x04;
    /// The channel can drive STIM lists.
    pub const STIM: u8 = 0x08;
}

/// DAQ list mode bits (SET_DAQ_LIST_MODE, GET_DAQ_LIST_MODE).
pub mod daq_mode {
    pub const SELECTED: u8 = 0x01;
    pub const DIRECTION: u8 = 0x02;
    pub const TIMESTAMP: u8 = 0x10;
    pub const PID_OFF: u8 = 0x20;
    pub const RUNNING: u8 = 0x40;
}

/// ASAM time unit codes, for event cycle times and the DAQ timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Unit {
    Ns1 = 0,
    Ns10 = 1,
    Ns100 = 2,
    Us1 = 3,
    Us10 = 4,
    Us100 = 5,
    Ms1 = 6,
    Ms10 = 7,
    Ms100 = 8,
    S1 = 9,
}

impl Unit {
    /// The code as it is sent.
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// Size of the header in front of a packet on Ethernet and SxI:
/// `LEN u16 LE | CTR u16 LE`.
pub const FRAME_HEADER: usize = 4;
