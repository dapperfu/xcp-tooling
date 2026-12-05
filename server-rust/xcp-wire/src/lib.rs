//! The numbers of the XCP protocol layer: command codes, error codes, packet
//! identifiers and the bit masks of the fields the server and a master
//! exchange.
//!
//! The command and error numbers are those of the public pyxcp constants
//! (<https://github.com/christoph2/pyxcp>), as in `server/CONTRACT.md`.

#![no_std]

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
    CmdUnknown = 0x20,
    CmdSyntax = 0x21,
    OutOfRange = 0x22,
    WriteProtected = 0x23,
    AccessDenied = 0x24,
    PageNotValid = 0x26,
    ModeNotValid = 0x27,
    Sequence = 0x29,
    DaqConfig = 0x2A,
    MemoryOverflow = 0x30,
    ResourceTemporaryNotAccessible = 0x33,
}

impl ErrorCode {
    /// The code as it is sent.
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// Resource bits (CONNECT, GET_STATUS).
pub mod resource {
    pub const CAL_PAG: u8 = 0x01;
    pub const DAQ: u8 = 0x04;
    pub const STIM: u8 = 0x08;
    pub const PGM: u8 = 0x10;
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
