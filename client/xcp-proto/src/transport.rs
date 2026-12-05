//! XCP transport layers: TCP, UDP, serial (SxI) and a CAN stub.
//!
//! Every transport moves whole XCP packets (CTO/DTO). Framing (header, counter,
//! optional checksum) is handled here and never seen by the protocol layer.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// A packet-oriented XCP transport.
pub trait Transport: Send {
    /// Send one XCP packet (the transport adds its own header/tail).
    fn send(&mut self, packet: &[u8]) -> io::Result<()>;
    /// Receive one XCP packet, waiting at most `timeout`. `Ok(None)` on timeout.
    fn recv(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>>;
    /// Human readable description for status lines.
    fn describe(&self) -> String;
}

/// Checksum appended to a framed message (XCP on SxI).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checksum {
    None,
    /// 8-bit sum over header + packet.
    Byte,
    /// 16-bit sum of little-endian words over header + packet (+ fill byte).
    Word,
}

/// Header layout of a framed stream message: `LEN [CTR] packet [fill] [checksum]`.
/// Header fields are always little-endian (Intel), as in XCP on Ethernet/SxI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Framing {
    /// Size of the LEN field in bytes (1 or 2).
    pub len_bytes: u8,
    /// Size of the CTR field in bytes (0, 1 or 2).
    pub ctr_bytes: u8,
    pub checksum: Checksum,
}

impl Framing {
    /// XCP on Ethernet: LEN (u16 LE), CTR (u16 LE), no tail.
    pub const ETHERNET: Framing = Framing {
        len_bytes: 2,
        ctr_bytes: 2,
        checksum: Checksum::None,
    };
    /// XCP on SxI, HEADER_LEN_CTR_WORD, no checksum (default for serial here:
    /// identical to the Ethernet header so one slave implementation serves both).
    pub const SXI_LEN_CTR_WORD: Framing = Framing::ETHERNET;
    /// XCP on SxI, HEADER_LEN_BYTE, no counter, byte checksum.
    pub const SXI_LEN_BYTE_CS: Framing = Framing {
        len_bytes: 1,
        ctr_bytes: 0,
        checksum: Checksum::Byte,
    };

    fn header_len(&self) -> usize {
        (self.len_bytes + self.ctr_bytes) as usize
    }
    fn tail_len(&self, packet_len: usize) -> usize {
        match self.checksum {
            Checksum::None => 0,
            Checksum::Byte => 1,
            Checksum::Word => 2 + ((self.header_len() + packet_len) & 1),
        }
    }

    /// Encode one packet into a framed message.
    pub fn encode(&self, packet: &[u8], ctr: u16) -> Vec<u8> {
        let mut out = Vec::with_capacity(packet.len() + 8);
        match self.len_bytes {
            1 => out.push(packet.len() as u8),
            _ => out.extend_from_slice(&(packet.len() as u16).to_le_bytes()),
        }
        match self.ctr_bytes {
            0 => {}
            1 => out.push(ctr as u8),
            _ => out.extend_from_slice(&ctr.to_le_bytes()),
        }
        out.extend_from_slice(packet);
        match self.checksum {
            Checksum::None => {}
            Checksum::Byte => {
                let s = out.iter().fold(0u8, |a, b| a.wrapping_add(*b));
                out.push(s);
            }
            Checksum::Word => {
                if out.len() & 1 == 1 {
                    out.push(0);
                }
                let s = word_sum(&out);
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
        out
    }
}

fn word_sum(data: &[u8]) -> u16 {
    data.chunks(2).fold(0u16, |a, c| {
        a.wrapping_add(u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)]))
    })
}

/// Incremental decoder for framed byte streams.
#[derive(Debug)]
pub struct FrameDecoder {
    framing: Framing,
    buf: Vec<u8>,
    /// Number of messages dropped because of a bad checksum.
    pub checksum_errors: u64,
}

impl FrameDecoder {
    pub fn new(framing: Framing) -> Self {
        Self {
            framing,
            buf: Vec::new(),
            checksum_errors: 0,
        }
    }
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }
    pub fn clear(&mut self) {
        self.buf.clear();
    }
    /// Pop the next complete packet, if any.
    pub fn next_packet(&mut self) -> Option<Vec<u8>> {
        loop {
            let f = self.framing;
            let h = f.header_len();
            if self.buf.len() < h {
                return None;
            }
            let len = match f.len_bytes {
                1 => self.buf[0] as usize,
                _ => u16::from_le_bytes([self.buf[0], self.buf[1]]) as usize,
            };
            let total = h + len + f.tail_len(len);
            if self.buf.len() < total {
                return None;
            }
            let ok = match f.checksum {
                Checksum::None => true,
                Checksum::Byte => {
                    let s = self.buf[..total - 1]
                        .iter()
                        .fold(0u8, |a, b| a.wrapping_add(*b));
                    s == self.buf[total - 1]
                }
                Checksum::Word => {
                    let s = word_sum(&self.buf[..total - 2]);
                    s == u16::from_le_bytes([self.buf[total - 2], self.buf[total - 1]])
                }
            };
            if !ok {
                // Resynchronise byte by byte.
                self.checksum_errors += 1;
                self.buf.remove(0);
                continue;
            }
            let pkt = self.buf[h..h + len].to_vec();
            self.buf.drain(..total);
            if pkt.is_empty() {
                continue;
            }
            return Some(pkt);
        }
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

/// Generic framed transport over any blocking byte stream with a settable read timeout.
struct StreamCore {
    dec: FrameDecoder,
    framing: Framing,
    ctr: u16,
}

impl StreamCore {
    fn new(framing: Framing) -> Self {
        Self {
            dec: FrameDecoder::new(framing),
            framing,
            ctr: 0,
        }
    }
    fn frame(&mut self, packet: &[u8]) -> Vec<u8> {
        let m = self.framing.encode(packet, self.ctr);
        self.ctr = self.ctr.wrapping_add(1);
        m
    }
}

// ---------------------------------------------------------------- TCP

/// XCP on Ethernet (TCP).
pub struct TcpTransport {
    stream: TcpStream,
    core: StreamCore,
    peer: String,
}

impl TcpTransport {
    pub fn connect(addr: &str, timeout: Duration) -> io::Result<Self> {
        let sa = addr.to_socket_addrs()?.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "address did not resolve")
        })?;
        let stream = TcpStream::connect_timeout(&sa, timeout)?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            core: StreamCore::new(Framing::ETHERNET),
            peer: addr.to_string(),
        })
    }
}

impl Transport for TcpTransport {
    fn send(&mut self, packet: &[u8]) -> io::Result<()> {
        let m = self.core.frame(packet);
        self.stream.write_all(&m)
    }
    fn recv(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + timeout;
        let mut tmp = [0u8; 4096];
        loop {
            if let Some(p) = self.core.dec.next_packet() {
                return Ok(Some(p));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            self.stream
                .set_read_timeout(Some(left.max(Duration::from_micros(200))))?;
            match self.stream.read(&mut tmp) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "connection closed by slave",
                    ));
                }
                Ok(n) => self.core.dec.push(&tmp[..n]),
                Err(e) if is_timeout(&e) => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
    fn describe(&self) -> String {
        format!("tcp://{}", self.peer)
    }
}

// ---------------------------------------------------------------- UDP

/// XCP on Ethernet (UDP). One datagram may carry several XCP messages.
pub struct UdpTransport {
    sock: UdpSocket,
    ctr: u16,
    pending: std::collections::VecDeque<Vec<u8>>,
    peer: String,
}

impl UdpTransport {
    pub fn connect(addr: &str) -> io::Result<Self> {
        let sa = addr.to_socket_addrs()?.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "address did not resolve")
        })?;
        let bind = if sa.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        let sock = UdpSocket::bind(bind)?;
        sock.connect(sa)?;
        Ok(Self {
            sock,
            ctr: 0,
            pending: Default::default(),
            peer: addr.to_string(),
        })
    }
}

impl Transport for UdpTransport {
    fn send(&mut self, packet: &[u8]) -> io::Result<()> {
        let m = Framing::ETHERNET.encode(packet, self.ctr);
        self.ctr = self.ctr.wrapping_add(1);
        self.sock.send(&m).map(|_| ())
    }
    fn recv(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        if let Some(p) = self.pending.pop_front() {
            return Ok(Some(p));
        }
        let deadline = Instant::now() + timeout;
        let mut tmp = [0u8; 65536];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            self.sock
                .set_read_timeout(Some(left.max(Duration::from_micros(200))))?;
            match self.sock.recv(&mut tmp) {
                Ok(n) => {
                    let mut dec = FrameDecoder::new(Framing::ETHERNET);
                    dec.push(&tmp[..n]);
                    while let Some(p) = dec.next_packet() {
                        self.pending.push_back(p);
                    }
                    if let Some(p) = self.pending.pop_front() {
                        return Ok(Some(p));
                    }
                }
                Err(e) if is_timeout(&e) => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
    fn describe(&self) -> String {
        format!("udp://{}", self.peer)
    }
}

// ---------------------------------------------------------------- Serial

/// XCP on SxI (UART / USB-CDC), e.g. an Arduino `Serial` port.
pub struct SerialTransport {
    port: Box<dyn serialport::SerialPort>,
    core: StreamCore,
    name: String,
}

impl SerialTransport {
    pub fn open(port: &str, baud: u32, framing: Framing) -> io::Result<Self> {
        let p = serialport::new(port, baud)
            .timeout(Duration::from_millis(10))
            .open()
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Self {
            port: p,
            core: StreamCore::new(framing),
            name: format!("{port}@{baud}"),
        })
    }
    /// Discard any stale input (e.g. boot messages printed by the target).
    pub fn flush_input(&mut self) {
        let _ = self.port.clear(serialport::ClearBuffer::Input);
        self.core.dec.clear();
    }
}

impl Transport for SerialTransport {
    fn send(&mut self, packet: &[u8]) -> io::Result<()> {
        let m = self.core.frame(packet);
        self.port.write_all(&m)?;
        self.port.flush()
    }
    fn recv(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + timeout;
        let mut tmp = [0u8; 1024];
        loop {
            if let Some(p) = self.core.dec.next_packet() {
                return Ok(Some(p));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            self.port
                .set_timeout(left.clamp(Duration::from_millis(1), Duration::from_millis(50)))
                .map_err(|e| io::Error::other(e.to_string()))?;
            match self.port.read(&mut tmp) {
                Ok(0) => {}
                Ok(n) => self.core.dec.push(&tmp[..n]),
                Err(e) if is_timeout(&e) => {}
                Err(e) => return Err(e),
            }
            if Instant::now() >= deadline {
                return Ok(self.core.dec.next_packet());
            }
        }
    }
    fn describe(&self) -> String {
        format!("serial://{}", self.name)
    }
}

/// List serial ports present on this machine.
pub fn list_serial_ports() -> Vec<String> {
    let mut v: Vec<String> = serialport::available_ports()
        .map(|l| l.into_iter().map(|p| p.port_name).collect())
        .unwrap_or_default();
    // Without libudev enumeration may be empty on Linux: fall back to a /dev scan.
    #[cfg(unix)]
    if v.is_empty()
        && let Ok(rd) = std::fs::read_dir("/dev")
    {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("ttyUSB") || n.starts_with("ttyACM") || n.starts_with("cu.usb") {
                v.push(format!("/dev/{n}"));
            }
        }
    }
    v.sort();
    v
}

// ---------------------------------------------------------------- CAN (stub)

/// A raw CAN frame as needed by XCP on CAN.
#[derive(Clone, Debug)]
pub struct CanFrame {
    pub id: u32,
    pub extended: bool,
    pub data: Vec<u8>,
}

/// Minimal CAN driver abstraction. Implement this for SocketCAN, PCAN, a
/// SLCAN adapter... and wrap it in [`CanTransport`].
pub trait CanDriver: Send {
    fn send(&mut self, frame: &CanFrame) -> io::Result<()>;
    fn recv(&mut self, timeout: Duration) -> io::Result<Option<CanFrame>>;
}

/// XCP on CAN: one XCP packet per CAN frame, no header. No driver ships with
/// this crate yet; this adapter is complete given a [`CanDriver`].
pub struct CanTransport<D: CanDriver> {
    pub driver: D,
    /// CAN id used master -> slave (CMD/STIM).
    pub tx_id: u32,
    /// CAN id used slave -> master (RES/ERR/EV/SERV/DAQ).
    pub rx_id: u32,
    pub extended: bool,
    /// Pad frames to 8 bytes (MAX_DLC_REQUIRED).
    pub pad: bool,
}

impl<D: CanDriver> Transport for CanTransport<D> {
    fn send(&mut self, packet: &[u8]) -> io::Result<()> {
        let mut data = packet.to_vec();
        if self.pad && data.len() < 8 {
            data.resize(8, 0);
        }
        self.driver.send(&CanFrame {
            id: self.tx_id,
            extended: self.extended,
            data,
        })
    }
    fn recv(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.driver.recv(left)? {
                Some(f) if f.id == self.rx_id && !f.data.is_empty() => return Ok(Some(f.data)),
                Some(_) => {}
                None => return Ok(None),
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }
    fn describe(&self) -> String {
        format!("can://tx={:X},rx={:X}", self.tx_id, self.rx_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ethernet_frame_roundtrip() {
        let m = Framing::ETHERNET.encode(&[0xFF, 0x00], 7);
        assert_eq!(m, vec![2, 0, 7, 0, 0xFF, 0x00]);
        let mut d = FrameDecoder::new(Framing::ETHERNET);
        d.push(&m[..3]);
        assert!(d.next_packet().is_none());
        d.push(&m[3..]);
        d.push(&m);
        assert_eq!(d.next_packet().unwrap(), vec![0xFF, 0x00]);
        assert_eq!(d.next_packet().unwrap(), vec![0xFF, 0x00]);
        assert!(d.next_packet().is_none());
    }

    #[test]
    fn sxi_checksum_roundtrip_and_resync() {
        for f in [
            Framing::SXI_LEN_BYTE_CS,
            Framing {
                len_bytes: 2,
                ctr_bytes: 2,
                checksum: Checksum::Word,
            },
            Framing {
                len_bytes: 1,
                ctr_bytes: 1,
                checksum: Checksum::Word,
            },
        ] {
            let pkt = [0xF4u8, 4, 0, 0, 0x10, 0x20, 0x30];
            let m = f.encode(&pkt, 3);
            let mut d = FrameDecoder::new(f);
            if f == Framing::SXI_LEN_BYTE_CS {
                d.push(&[0x01]); // garbage byte before the frame
            }
            d.push(&m);
            assert_eq!(d.next_packet().unwrap(), pkt.to_vec(), "{f:?}");
        }
    }
}
