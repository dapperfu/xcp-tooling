//! The frame of XCP on Ethernet and on SxI: `LEN u16 LE | CTR u16 LE |
//! packet`, without a checksum (`xcp_frame()` and `xcp_deframer_*()` of the
//! C server).

pub use xcp_wire::FRAME_HEADER as HEADER;

/// The header for a packet of `len` bytes. `ctr` counts the frames sent and
/// is moved on.
pub fn header(len: u16, ctr: &mut u16) -> [u8; HEADER] {
    let n = *ctr;
    *ctr = ctr.wrapping_add(1);
    let [l0, l1] = len.to_le_bytes();
    let [c0, c1] = n.to_le_bytes();
    [l0, l1, c0, c1]
}

/// Writes the frame of `packet` into `buf` and returns it.
///
/// # Panics
///
/// If `buf` is shorter than `HEADER + packet.len()`.
pub fn frame<'a>(buf: &'a mut [u8], packet: &[u8], ctr: &mut u16) -> &'a [u8] {
    let end = HEADER + packet.len();
    buf[..HEADER].copy_from_slice(&header(packet.len() as u16, ctr));
    buf[HEADER..end].copy_from_slice(packet);
    &buf[..end]
}

/// Splits a datagram into its packets: one or more complete frames. Stops at
/// the first frame that is empty, longer than `max_cto` or cut off.
pub fn datagram(mut data: &[u8], max_cto: usize) -> impl Iterator<Item = &[u8]> {
    core::iter::from_fn(move || {
        if data.len() < HEADER {
            return None;
        }
        let len = u16::from_le_bytes([data[0], data[1]]) as usize;
        if len == 0 || len > max_cto || HEADER + len > data.len() {
            return None;
        }
        let (frame, rest) = data.split_at(HEADER + len);
        data = rest;
        Some(&frame[HEADER..])
    })
}

/// Finds the frames in a byte stream. `CTO` is the largest packet; longer
/// frames are swallowed, so that the stream stays in step.
#[derive(Clone, Debug)]
pub struct Deframer<const CTO: usize> {
    buf: [u8; CTO],
    hdr: [u8; HEADER],
    /// Packet length of the frame in progress.
    len: u16,
    /// Bytes received of it so far, with the header.
    pos: u16,
}

impl<const CTO: usize> Default for Deframer<CTO> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const CTO: usize> Deframer<CTO> {
    /// A deframer at the start of a frame.
    pub const fn new() -> Self {
        Self {
            buf: [0; CTO],
            hdr: [0; HEADER],
            len: 0,
            pos: 0,
        }
    }

    /// Drops a partial frame: for a serial line that was idle, to get back
    /// in step after a broken frame.
    pub fn reset(&mut self) {
        self.pos = 0;
        self.len = 0;
    }

    /// Whether a partial frame is buffered.
    pub fn is_busy(&self) -> bool {
        self.pos != 0
    }

    /// Takes received bytes; each complete packet is passed to `on_packet`.
    pub fn feed(&mut self, data: &[u8], mut on_packet: impl FnMut(&[u8])) {
        for &b in data {
            if (self.pos as usize) < HEADER {
                self.hdr[self.pos as usize] = b;
                self.pos += 1;
                if self.pos as usize == HEADER {
                    self.len = u16::from_le_bytes([self.hdr[0], self.hdr[1]]);
                    if self.len == 0 {
                        self.pos = 0;
                    }
                }
                continue;
            }
            let i = self.pos as usize - HEADER;
            if i < CTO {
                self.buf[i] = b;
            }
            self.pos = self.pos.wrapping_add(1);
            if self.pos.wrapping_sub(HEADER as u16) == self.len {
                let len = self.len as usize;
                self.pos = 0;
                if len <= CTO {
                    on_packet(&self.buf[..len]);
                }
            }
        }
    }
}
