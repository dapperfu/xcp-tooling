//! The framing and the transports around the core: the stream deframer,
//! TCP and UDP, the task service, and the embedded-io and embedded-can
//! adapters with stand-ins for the drivers.

use std::io::{Read as _, Write as _};
use std::net::{TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use xcp_server::frame::{self, Deframer};
use xcp_server::net::Ethernet;
use xcp_server::task::Service;
use xcp_server::{Address, Config, Event, Memory, NoClock, Server, Unit};

static EV: Event = Event::new(c"10ms", 10, Unit::Ms1);
static EVENTS: [&Event; 1] = [&EV];

/// Sixteen bytes of target memory at XCP address 0x1000.
struct Cells(usize);

const CELLS: u32 = 0x1000;

impl Cells {
    fn new() -> Self {
        let cells: &'static mut [u8; 16] = Box::leak(Box::new(*b"0123456789abcdef"));
        Self(cells.as_mut_ptr() as usize)
    }

    fn allowed(at: Address, len: u32) -> bool {
        at.address >= CELLS && len <= 16 && at.address - CELLS <= 16 - len
    }
}

// SAFETY: the allowed addresses map into the leaked array.
unsafe impl Memory for Cells {
    fn read_allowed(&self, at: Address, len: u32) -> bool {
        Self::allowed(at, len)
    }

    fn write_allowed(&self, at: Address, len: u32) -> bool {
        Self::allowed(at, len)
    }

    fn pointer(&self, at: Address) -> *mut u8 {
        (self.0 + (at.address - CELLS) as usize) as *mut u8
    }
}

type TestServer<const CTO: usize, const DTO: usize> = Server<Cells, NoClock, CTO, DTO, 2, 4, 8>;

fn server<const CTO: usize, const DTO: usize>() -> TestServer<CTO, DTO> {
    Server::new(
        Config::new("xcp_test").events(&EVENTS),
        Cells::new(),
        NoClock,
    )
}

fn framed(packet: &[u8], ctr: &mut u16) -> Vec<u8> {
    let mut buf = [0u8; 300];
    frame::frame(&mut buf, packet, ctr).to_vec()
}

const CONNECT: [u8; 2] = [0xFF, 0];
/// SHORT_UPLOAD of four bytes at CELLS + 4.
const SHORT_UPLOAD: [u8; 8] = [0xF4, 4, 0, 0, 0x04, 0x10, 0, 0];

/// The commands that set up and start one DAQ list on event 0, measuring
/// two bytes at CELLS + 2, without timestamp. Native byte order.
fn daq_setup() -> Vec<Vec<u8>> {
    let at = (CELLS + 2).to_ne_bytes();
    vec![
        vec![0xD6],                                         // FREE_DAQ
        vec![0xD5, 0, 1, 0],                                // ALLOC_DAQ 1
        vec![0xD4, 0, 0, 0, 1],                             // ALLOC_ODT
        vec![0xD3, 0, 0, 0, 0, 1],                          // ALLOC_ODT_ENTRY
        vec![0xE2, 0, 0, 0, 0, 0],                          // SET_DAQ_PTR
        vec![0xE1, 0xFF, 2, 0, at[0], at[1], at[2], at[3]], // WRITE_DAQ
        vec![0xE0, 0, 0, 0, 0, 0, 1, 0],                    // SET_DAQ_LIST_MODE
        vec![0xDE, 2, 0, 0],                                // START_STOP_DAQ_LIST: select
        vec![0xDD, 1],                                      // START_STOP_SYNCH: start selected
    ]
}

#[test]
fn deframer_finds_frames_in_any_split() {
    let mut ctr = 0;
    let mut stream = framed(&CONNECT, &mut ctr);
    stream.extend(framed(&SHORT_UPLOAD, &mut ctr));
    stream.extend(framed(&[0xFE], &mut ctr));
    assert_eq!(&stream[..6], &[2, 0, 0, 0, 0xFF, 0]);
    assert_eq!(&stream[6..10], &[8, 0, 1, 0]);

    for chunk in [1, 2, 3, 5, 7, stream.len()] {
        let mut d = Deframer::<8>::new();
        let mut packets = Vec::new();
        for part in stream.chunks(chunk) {
            d.feed(part, |p| packets.push(p.to_vec()));
        }
        assert_eq!(
            packets,
            [CONNECT.to_vec(), SHORT_UPLOAD.to_vec(), vec![0xFE]],
            "chunks of {chunk}"
        );
        assert!(!d.is_busy());
    }
}

#[test]
fn deframer_swallows_a_frame_that_is_too_long() {
    let mut ctr = 0;
    let mut stream = framed(&[0xAA; 9], &mut ctr);
    stream.extend(framed(&CONNECT, &mut ctr));
    let mut d = Deframer::<8>::new();
    let mut packets = Vec::new();
    d.feed(&stream[..5], |p| packets.push(p.to_vec()));
    assert!(d.is_busy());
    d.feed(&stream[5..], |p| packets.push(p.to_vec()));
    assert_eq!(packets, [CONNECT.to_vec()]);

    // After a reset the rest of a cut-off frame is not waited for.
    d.feed(&stream[..3], |_| panic!("no packet yet"));
    d.reset();
    assert!(!d.is_busy());
}

#[test]
fn datagram_holds_whole_frames() {
    let mut ctr = 0;
    let mut data = framed(&CONNECT, &mut ctr);
    data.extend(framed(&SHORT_UPLOAD, &mut ctr));
    assert_eq!(
        frame::datagram(&data, 8).collect::<Vec<_>>(),
        [&CONNECT[..], &SHORT_UPLOAD[..]]
    );
    // Cut off, or longer than the server takes: the rest is dropped.
    assert_eq!(frame::datagram(&data[..data.len() - 1], 8).count(), 1);
    assert_eq!(frame::datagram(&data, 4).count(), 1);
    assert_eq!(frame::datagram(&[0, 0, 0, 0], 8).count(), 0);
}

fn read_frame(tcp: &mut TcpStream) -> Vec<u8> {
    let mut header = [0u8; 4];
    tcp.read_exact(&mut header).unwrap();
    let mut packet = vec![0u8; u16::from_le_bytes([header[0], header[1]]) as usize];
    tcp.read_exact(&mut packet).unwrap();
    packet
}

#[test]
fn ethernet_serves_tcp_and_udp() {
    const PORT: u16 = 15_611;
    let stop = Arc::new(AtomicBool::new(false));
    let mut eth = Ethernet::bind(PORT).unwrap();
    let ecu = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut server = server::<248, 1400>();
            while !stop.load(Ordering::Relaxed) {
                eth.poll(&mut server, Duration::from_millis(5)).unwrap();
                server.event(0, eth.sender());
            }
        })
    };

    // TCP: commands, then DAQ packets driven by the loop above.
    let mut tcp = TcpStream::connect(("127.0.0.1", PORT)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ctr = 0;
    tcp.write_all(&framed(&CONNECT, &mut ctr)).unwrap();
    let r = read_frame(&mut tcp);
    assert_eq!(
        (r[0], r[3], u16::from_ne_bytes([r[4], r[5]])),
        (0xFF, 248, 1400)
    );
    // Two commands in one segment, the second split from its end.
    let mut two = framed(&SHORT_UPLOAD, &mut ctr);
    two.extend(framed(&SHORT_UPLOAD, &mut ctr));
    tcp.write_all(&two[..15]).unwrap();
    tcp.flush().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    tcp.write_all(&two[15..]).unwrap();
    assert_eq!(read_frame(&mut tcp), b"\xff4567");
    assert_eq!(read_frame(&mut tcp), b"\xff4567");
    for c in daq_setup() {
        tcp.write_all(&framed(&c, &mut ctr)).unwrap();
        assert_eq!(read_frame(&mut tcp)[0], 0xFF, "command {:02x}", c[0]);
    }
    for _ in 0..3 {
        assert_eq!(read_frame(&mut tcp), b"\x0023");
    }
    tcp.write_all(&framed(&[0xFE], &mut ctr)).unwrap();
    drop(tcp);

    // UDP: the datagram's sender becomes the peer.
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ctr = 0;
    let mut buf = [0u8; 64];
    let mut exchange = |packet: &[u8]| {
        udp.send_to(&framed(packet, &mut ctr), ("127.0.0.1", PORT))
            .unwrap();
        let n = udp.recv(&mut buf).unwrap();
        assert_eq!(u16::from_le_bytes([buf[0], buf[1]]) as usize, n - 4);
        buf[4..n].to_vec()
    };
    assert_eq!(exchange(&CONNECT)[0], 0xFF);
    assert_eq!(exchange(&SHORT_UPLOAD), b"\xff4567");
    // DOWNLOAD through the MTA, and read back.
    assert_eq!(exchange(&[0xF6, 0, 0, 0, 0x04, 0x10, 0, 0]), [0xFF]);
    assert_eq!(exchange(&[0xF0, 2, b'X', b'Y']), [0xFF]);
    assert_eq!(exchange(&SHORT_UPLOAD), b"\xffXY67");

    stop.store(true, Ordering::Relaxed);
    ecu.join().unwrap();
}

/// A writer the test can read back.
#[derive(Clone, Default)]
struct Wire(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Wire {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Wire {
    /// Waits for `count` frames and returns their packets.
    fn frames(&self, count: usize) -> Vec<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let data = self.0.lock().unwrap().clone();
            let packets: Vec<Vec<u8>> = frame::datagram(&data, 255).map(<[u8]>::to_vec).collect();
            if packets.len() >= count {
                return packets;
            }
            assert!(
                Instant::now() < deadline,
                "{} of {count} frames",
                packets.len()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[test]
fn task_service_runs_commands_and_events_in_threads() {
    let (to_ecu, from_master) = mpsc::channel::<Vec<u8>>();
    let wire = Wire::default();
    let service = Service::start(
        server::<8, 8>(),
        move |buf: &mut [u8], timeout: Duration| match from_master.recv_timeout(timeout) {
            Ok(bytes) => {
                buf[..bytes.len()].copy_from_slice(&bytes);
                bytes.len()
            }
            Err(_) => 0,
        },
        wire.clone(),
    );

    let mut ctr = 0;
    let mut commands = vec![CONNECT.to_vec()];
    commands.extend(daq_setup());
    for (i, c) in commands.iter().enumerate() {
        // A frame in two parts, as a UART delivers it.
        let f = framed(c, &mut ctr);
        to_ecu.send(f[..3].to_vec()).unwrap();
        to_ecu.send(f[3..].to_vec()).unwrap();
        assert_eq!(wire.frames(i + 1)[i][0], 0xFF, "command {:02x}", c[0]);
    }
    assert!(service.with(|s| s.is_connected()));
    assert_eq!(service.with(|s| s.daq_running()), 1);

    service.event(0); // in this thread
    service.trigger(0); // in the event thread
    let all = wire.frames(commands.len() + 2);
    assert_eq!(
        &all[commands.len()..],
        [b"\x0023".to_vec(), b"\x0023".to_vec()]
    );
    // The counter of the frames goes on over responses and DAQ packets.
    let raw = wire.0.lock().unwrap().clone();
    let last = raw.len() - 7;
    assert_eq!(
        u16::from_le_bytes([raw[last + 2], raw[last + 3]]) as usize,
        commands.len() + 1
    );
    drop(service); // joins both threads
}

#[cfg(feature = "embedded-io")]
mod sxi {
    use std::collections::VecDeque;
    use std::convert::Infallible;

    use super::*;
    use xcp_server::sxi::Sxi;

    /// One direction of a UART.
    #[derive(Default)]
    struct Uart(VecDeque<u8>);

    impl embedded_io::ErrorType for Uart {
        type Error = Infallible;
    }

    impl embedded_io::Read for &mut Uart {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, Infallible> {
            let n = buf.len().min(self.0.len()).min(5);
            for b in &mut buf[..n] {
                *b = self.0.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    impl embedded_io::ReadReady for &mut Uart {
        fn read_ready(&mut self) -> Result<bool, Infallible> {
            Ok(!self.0.is_empty())
        }
    }

    impl embedded_io::Write for &mut Uart {
        fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
            // A short write: the adapter has to write the rest itself.
            let n = buf.len().min(3);
            self.0.extend(&buf[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> Result<(), Infallible> {
            Ok(())
        }
    }

    #[test]
    fn serial_line_with_embedded_io() {
        let (mut rx, mut tx) = (Uart::default(), Uart::default());
        let mut ctr = 0;
        rx.0.extend(framed(&CONNECT, &mut ctr));
        rx.0.extend(framed(&SHORT_UPLOAD, &mut ctr));
        let cut = framed(&SHORT_UPLOAD, &mut ctr);
        rx.0.extend(&cut[..6]);

        let mut server = server::<8, 8>();
        let mut line = Sxi::<_, _, 8>::new(&mut rx, &mut tx);
        assert_eq!(line.poll(&mut server).unwrap(), 6 + 12 + 6);
        assert!(line.is_busy());
        line.resync();
        assert!(!line.is_busy());
        assert!(!line.tx().take_failed());

        let out: Vec<u8> = tx.0.into();
        let packets: Vec<&[u8]> = frame::datagram(&out, 8).collect();
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0][0], 0xFF);
        assert_eq!(packets[1], b"\xff4567");
    }
}

#[cfg(feature = "embedded-can")]
mod can {
    use embedded_can::{Frame as _, Id, StandardId};

    use super::*;
    use xcp_server::can::{CanTransmit, receive};

    #[derive(Clone, Debug, PartialEq)]
    struct Frame {
        id: Id,
        remote: bool,
        data: Vec<u8>,
    }

    impl embedded_can::Frame for Frame {
        fn new(id: impl Into<Id>, data: &[u8]) -> Option<Self> {
            (data.len() <= 8).then(|| Self {
                id: id.into(),
                remote: false,
                data: data.to_vec(),
            })
        }

        fn new_remote(id: impl Into<Id>, dlc: usize) -> Option<Self> {
            (dlc <= 8).then(|| Self {
                id: id.into(),
                remote: true,
                data: vec![0; dlc],
            })
        }

        fn is_extended(&self) -> bool {
            matches!(self.id, Id::Extended(_))
        }

        fn is_remote_frame(&self) -> bool {
            self.remote
        }

        fn id(&self) -> Id {
            self.id
        }

        fn dlc(&self) -> usize {
            self.data.len()
        }

        fn data(&self) -> &[u8] {
            &self.data
        }
    }

    #[derive(Debug)]
    struct BusOff;

    impl embedded_can::Error for BusOff {
        fn kind(&self) -> embedded_can::ErrorKind {
            embedded_can::ErrorKind::Other
        }
    }

    /// A controller that keeps what it was asked to send.
    #[derive(Default)]
    struct Controller {
        sent: Vec<Frame>,
        bus_off: bool,
    }

    impl embedded_can::blocking::Can for Controller {
        type Frame = Frame;
        type Error = BusOff;

        fn transmit(&mut self, frame: &Frame) -> Result<(), BusOff> {
            if self.bus_off {
                return Err(BusOff);
            }
            self.sent.push(frame.clone());
            Ok(())
        }

        fn receive(&mut self) -> Result<Frame, BusOff> {
            Err(BusOff)
        }
    }

    #[test]
    fn can_with_embedded_can() {
        let res = StandardId::new(0x7E1).unwrap();
        let cmd = StandardId::new(0x7E0).unwrap();
        let mut server = server::<8, 8>();
        let mut tx = CanTransmit::new(Controller::default(), res);

        receive(&mut server, &Frame::new(cmd, &CONNECT).unwrap(), &mut tx);
        receive(
            &mut server,
            &Frame::new(cmd, &SHORT_UPLOAD).unwrap(),
            &mut tx,
        );
        // Not commands: a remote frame and an empty one.
        receive(&mut server, &Frame::new_remote(cmd, 2).unwrap(), &mut tx);
        receive(&mut server, &Frame::new(cmd, &[]).unwrap(), &mut tx);
        assert!(!tx.take_failed());

        tx.can().bus_off = true;
        receive(
            &mut server,
            &Frame::new(cmd, &SHORT_UPLOAD).unwrap(),
            &mut tx,
        );
        assert!(tx.take_failed());
        assert!(!tx.take_failed());

        let sent = tx.free().sent;
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|f| f.id == Id::Standard(res)));
        assert_eq!((sent[0].data[0], sent[0].data.len()), (0xFF, 8));
        assert_eq!(sent[1].data, b"\xff4567");
    }
}
