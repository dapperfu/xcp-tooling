//! XCP on SxI (a serial line) with `embedded-io`: the byte stream carries
//! `LEN | CTR | packet` frames without a checksum, as in the C server's
//! Arduino and bare-metal examples.

use embedded_io::{Read, ReadReady, Write};

use crate::frame::{self, Deframer};
use crate::{Transmit, Xcp};

/// Sends the server's packets as frames on a writer.
pub struct FrameWriter<W> {
    writer: W,
    ctr: u16,
    failed: bool,
}

impl<W: Write> FrameWriter<W> {
    /// Frames go to `writer`; the counter starts at 0.
    pub fn new(writer: W) -> Self {
        Self {
            writer,
            ctr: 0,
            failed: false,
        }
    }

    /// Whether a frame could not be written since the last call.
    pub fn take_failed(&mut self) -> bool {
        core::mem::take(&mut self.failed)
    }

    /// Releases the writer.
    pub fn free(self) -> W {
        self.writer
    }
}

impl<W: Write> Transmit for FrameWriter<W> {
    fn send(&mut self, packet: &[u8]) {
        let header = frame::header(packet.len() as u16, &mut self.ctr);
        let sent = self.writer.write_all(&header).is_ok()
            && self.writer.write_all(packet).is_ok()
            && self.writer.flush().is_ok();
        self.failed |= !sent;
    }
}

/// A serial line: the reader with its deframer, and the writer. `CTO` is
/// the server's largest command packet.
pub struct Sxi<R, W, const CTO: usize> {
    reader: R,
    deframer: Deframer<CTO>,
    tx: FrameWriter<W>,
}

impl<R: Read + ReadReady, W: Write, const CTO: usize> Sxi<R, W, CTO> {
    /// A line on the two halves of a UART.
    pub fn new(reader: R, writer: W) -> Self {
        Self {
            reader,
            deframer: Deframer::new(),
            tx: FrameWriter::new(writer),
        }
    }

    /// Reads what has arrived and runs each complete command; does not
    /// wait. Returns the number of bytes read. Call it from the main loop
    /// (`XCP_POLL()` of the C server).
    pub fn poll(&mut self, server: &mut dyn Xcp) -> Result<usize, R::Error> {
        let mut total = 0;
        let mut buf = [0u8; 32];
        while self.reader.read_ready()? {
            let n = self.reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n;
            let tx = &mut self.tx;
            self.deframer
                .feed(&buf[..n], |packet| server.command(packet, tx));
        }
        Ok(total)
    }

    /// Whether a partial frame is waiting for its rest.
    pub fn is_busy(&self) -> bool {
        self.deframer.is_busy()
    }

    /// Drops a partial frame. Call it when [`Sxi::is_busy`] and nothing has
    /// arrived for 100 ms, to get back in step after a broken frame.
    pub fn resync(&mut self) {
        self.deframer.reset();
    }

    /// The transmit side, for [`Server::event`](crate::Server::event).
    pub fn tx(&mut self) -> &mut FrameWriter<W> {
        &mut self.tx
    }
}
