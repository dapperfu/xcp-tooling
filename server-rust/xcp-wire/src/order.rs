//! The byte order of the multi-byte fields in a packet.

/// The byte order of the multi-byte fields in a packet: that of the server,
/// which it reports in its CONNECT response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteOrder {
    /// Least significant byte first (Intel).
    Little,
    /// Most significant byte first (Motorola).
    Big,
}

impl ByteOrder {
    /// The byte order of the processor this code is compiled for: what a
    /// server uses.
    pub const NATIVE: Self = if cfg!(target_endian = "big") {
        Self::Big
    } else {
        Self::Little
    };

    /// Reads a `u16`.
    pub const fn u16(self, bytes: [u8; 2]) -> u16 {
        match self {
            Self::Little => u16::from_le_bytes(bytes),
            Self::Big => u16::from_be_bytes(bytes),
        }
    }

    /// Reads a `u32`.
    pub const fn u32(self, bytes: [u8; 4]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes(bytes),
            Self::Big => u32::from_be_bytes(bytes),
        }
    }

    /// The bytes of a `u16`.
    pub const fn bytes16(self, value: u16) -> [u8; 2] {
        match self {
            Self::Little => value.to_le_bytes(),
            Self::Big => value.to_be_bytes(),
        }
    }

    /// The bytes of a `u32`.
    pub const fn bytes32(self, value: u32) -> [u8; 4] {
        match self {
            Self::Little => value.to_le_bytes(),
            Self::Big => value.to_be_bytes(),
        }
    }

    /// A `u16` at `at` in `packet`. The caller has checked the length.
    pub(crate) fn get16(self, packet: &[u8], at: usize) -> u16 {
        self.u16([packet[at], packet[at + 1]])
    }

    /// A `u32` at `at` in `packet`. The caller has checked the length.
    pub(crate) fn get32(self, packet: &[u8], at: usize) -> u32 {
        self.u32([packet[at], packet[at + 1], packet[at + 2], packet[at + 3]])
    }

    pub(crate) fn put16(self, packet: &mut [u8], at: usize, value: u16) {
        packet[at..at + 2].copy_from_slice(&self.bytes16(value));
    }

    pub(crate) fn put32(self, packet: &mut [u8], at: usize, value: u32) {
        packet[at..at + 4].copy_from_slice(&self.bytes32(value));
    }
}
