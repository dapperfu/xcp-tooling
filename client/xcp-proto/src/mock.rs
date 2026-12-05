//! An in-process XCP slave with a small simulated ECU memory.
//!
//! Used by the integration tests and as the "built-in simulator" of the GUI,
//! so the client can be exercised without any hardware or the C server.

use crate::transport::{FrameDecoder, Framing, Transport};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use xcp_wire::{
    self as wire, ByteOrder, Command, ErrorCode, Response, daq_mode, daq_property, event_property,
    resource, session,
};

pub const BASE: u32 = 0x2000_0000;
pub const ADDR_COUNTER: u32 = BASE; // u32
pub const ADDR_GAIN: u32 = BASE + 4; // f32
pub const ADDR_SINE: u32 = BASE + 8; // f32
pub const ADDR_OFFSET: u32 = BASE + 12; // f32
pub const ADDR_RAMP: u32 = BASE + 16; // u16
pub const ADDR_STATE: u32 = BASE + 18; // u8
pub const ADDR_ENABLE: u32 = BASE + 19; // u8
pub const ADDR_TEMP: u32 = BASE + 20; // i16, 0.1 degC / bit
pub const ADDR_COSINE: u32 = BASE + 24; // f64
pub const ADDR_ARRAY: u32 = BASE + 32; // u8[16]
pub const ADDR_CURVE: u32 = BASE + 48; // f32[8]
pub const ADDR_MAP: u32 = BASE + 80; // u8[4][4]
pub const ADDR_AXIS: u32 = BASE + 96; // f32[8]
const MEM_SIZE: usize = 160;

/// Tick period of the simulation (event 0); event 1 fires every 10th tick.
pub const TICK: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug)]
pub struct MockConfig {
    pub max_cto: u8,
    pub max_dto: u16,
    pub big_endian: bool,
    pub timestamps: bool,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            max_cto: 64,
            max_dto: 64,
            big_endian: false,
            timestamps: true,
        }
    }
}

#[derive(Default, Clone)]
struct DaqList {
    odts: Vec<Vec<(u32, u8)>>,
    event: u16,
    prescaler: u8,
    timestamp: bool,
    selected: bool,
    running: bool,
    counter: u8,
    first_pid: u8,
}

/// Transport independent XCP slave core.
pub struct MockSlave {
    pub cfg: MockConfig,
    mem: Vec<u8>,
    mta: u32,
    connected: bool,
    lists: Vec<DaqList>,
    ptr: (usize, usize, usize),
    ticks: u64,
    event_name_pending: Option<Vec<u8>>,
}

impl MockSlave {
    pub fn new(cfg: MockConfig) -> Self {
        let mut s = Self {
            cfg,
            mem: vec![0; MEM_SIZE],
            mta: 0,
            connected: false,
            lists: vec![],
            ptr: (0, 0, 0),
            ticks: 0,
            event_name_pending: None,
        };
        s.set_f32(ADDR_GAIN, 1.0);
        s.mem[(ADDR_ENABLE - BASE) as usize] = 1;
        for i in 0..8 {
            s.set_f32(ADDR_CURVE + 4 * i, (i * i) as f32);
            s.set_f32(ADDR_AXIS + 4 * i, i as f32 * 500.0);
        }
        for i in 0..16u32 {
            s.mem[(ADDR_MAP - BASE + i) as usize] = (10 * (i / 4) + i % 4) as u8;
        }
        s.update_vars();
        s
    }

    fn be(&self) -> bool {
        self.cfg.big_endian
    }
    fn off(&self, addr: u32) -> usize {
        (addr - BASE) as usize
    }
    fn put(&mut self, addr: u32, le: &[u8]) {
        let o = self.off(addr);
        for (i, b) in le.iter().enumerate() {
            let j = if self.be() { le.len() - 1 - i } else { i };
            self.mem[o + j] = *b;
        }
    }
    fn get<const N: usize>(&self, addr: u32) -> [u8; N] {
        let o = self.off(addr);
        let mut a = [0u8; N];
        for i in 0..N {
            a[i] = self.mem[o + if self.be() { N - 1 - i } else { i }];
        }
        a
    }
    fn set_f32(&mut self, addr: u32, v: f32) {
        self.put(addr, &v.to_le_bytes());
    }
    /// Read a simulated f32 variable (test helper).
    pub fn f32_at(&self, addr: u32) -> f32 {
        f32::from_le_bytes(self.get::<4>(addr))
    }

    fn update_vars(&mut self) {
        let t = self.ticks as f64 * TICK.as_secs_f64();
        let gain = self.f32_at(ADDR_GAIN) as f64;
        let offset = self.f32_at(ADDR_OFFSET) as f64;
        let enable = self.mem[self.off(ADDR_ENABLE)] != 0;
        let phase = 2.0 * std::f64::consts::PI * t;
        self.put(ADDR_COUNTER, &(self.ticks as u32).to_le_bytes());
        if enable {
            self.set_f32(ADDR_SINE, (gain * phase.sin() + offset) as f32);
            self.put(
                ADDR_COSINE,
                &(gain * (phase * 0.5).cos() + offset).to_le_bytes(),
            );
        }
        self.put(ADDR_RAMP, &((self.ticks % 1000) as u16).to_le_bytes());
        let st = self.off(ADDR_STATE);
        self.mem[st] = ((self.ticks / 100) % 4) as u8;
        let temp = (250.0 + 50.0 * (phase * 0.1).sin()) as i16;
        self.put(ADDR_TEMP, &temp.to_le_bytes());
        let a = self.off(ADDR_ARRAY);
        for i in 0..16 {
            self.mem[a + i] = (self.ticks as usize + i * 16) as u8;
        }
    }

    /// The byte order of the simulated ECU.
    fn order(&self) -> ByteOrder {
        if self.be() {
            ByteOrder::Big
        } else {
            ByteOrder::Little
        }
    }
    fn valid(&self, addr: u32, len: usize) -> bool {
        addr >= BASE && (addr - BASE) as usize + len <= self.mem.len()
    }
    fn err(code: ErrorCode) -> Vec<u8> {
        let mut r = [0u8; 2];
        wire::encode_error(code, &mut r);
        r.to_vec()
    }
    /// The packet of a positive response.
    fn res(&self, response: Response) -> Vec<u8> {
        let mut r = vec![0u8; response.len()];
        response.encode(self.order(), &mut r);
        r
    }

    /// Process one command packet and return the response packet.
    pub fn handle(&mut self, c: &[u8]) -> Vec<u8> {
        let command = match Command::parse(c, self.order()) {
            Ok(command) => command,
            // Too short for its command; a slave that is not connected
            // says so first.
            Err(short) if self.connected || short.is_connect() || c.is_empty() => {
                return Self::err(ErrorCode::CmdSyntax);
            }
            Err(_) => return Self::err(ErrorCode::Sequence),
        };
        if !self.connected && !matches!(command, Command::Connect { .. }) {
            return Self::err(ErrorCode::Sequence);
        }
        if c.len() > self.cfg.max_cto as usize {
            return Self::err(ErrorCode::OutOfRange);
        }
        match self.run(command) {
            Ok(packet) => packet,
            Err(code) => Self::err(code),
        }
    }

    /// Run a command; `Ok` is the packet of the positive response.
    fn run(&mut self, command: Command) -> Result<Vec<u8>, ErrorCode> {
        let max_cto = self.cfg.max_cto as usize;
        let response = match command {
            Command::Connect { .. } => {
                self.connected = true;
                self.lists.clear();
                Response::Connect(wire::Connect {
                    resource: resource::CAL_PAG | resource::DAQ,
                    byte_order: self.order(),
                    comm_mode: 0,
                    max_cto: self.cfg.max_cto,
                    max_dto: self.cfg.max_dto,
                    protocol_version: 1,
                    transport_version: 1,
                })
            }
            Command::Disconnect => {
                self.connected = false;
                self.lists.clear();
                Response::Ok
            }
            Command::GetStatus => {
                let running = self.lists.iter().any(|l| l.running);
                Response::Status(wire::Status {
                    session: if running { session::DAQ_RUNNING } else { 0 },
                    protection: 0,
                    session_id: 0,
                })
            }
            Command::Synch => return Err(ErrorCode::CmdSynch),
            Command::GetId { .. } => {
                let name = b"xcp_mock";
                self.event_name_pending = Some(name.to_vec());
                Response::Id(wire::Id {
                    mode: 0,
                    length: name.len() as u32,
                })
            }
            Command::SetMta { address, .. } => {
                self.mta = address;
                self.event_name_pending = None;
                Response::Ok
            }
            Command::Upload { count } => {
                let n = count as usize;
                if n + 1 > max_cto {
                    return Err(ErrorCode::OutOfRange);
                }
                if let Some(mut name) = self.event_name_pending.take() {
                    let rest = name.split_off(n.min(name.len()));
                    if !rest.is_empty() {
                        self.event_name_pending = Some(rest);
                    }
                    name.resize(n, 0);
                    return Ok(self.res(Response::Data(&name)));
                }
                if !self.valid(self.mta, n) {
                    return Err(ErrorCode::AccessDenied);
                }
                let o = self.off(self.mta);
                self.mta += n as u32;
                return Ok(self.res(Response::Data(&self.mem[o..o + n])));
            }
            Command::ShortUpload { count, address, .. } => {
                let n = count as usize;
                if n + 1 > max_cto {
                    return Err(ErrorCode::OutOfRange);
                }
                if !self.valid(address, n) {
                    return Err(ErrorCode::AccessDenied);
                }
                self.mta = address + n as u32;
                let o = self.off(address);
                return Ok(self.res(Response::Data(&self.mem[o..o + n])));
            }
            Command::Download { count, data } => {
                let n = count as usize;
                if data.len() < n {
                    return Err(ErrorCode::CmdSyntax);
                }
                if !self.valid(self.mta, n) {
                    return Err(ErrorCode::AccessDenied);
                }
                let o = self.off(self.mta);
                self.mem[o..o + n].copy_from_slice(data);
                self.mta += n as u32;
                Response::Ok
            }
            Command::GetDaqProcessorInfo => Response::DaqProcessorInfo(wire::DaqProcessorInfo {
                properties: daq_property::DYNAMIC
                    | if self.cfg.timestamps {
                        daq_property::TIMESTAMP
                    } else {
                        0
                    },
                max_daq: 0,
                max_event: 2,
                min_daq: 0,
                key: 0,
            }),
            Command::GetDaqResolutionInfo => Response::DaqResolutionInfo(wire::DaqResolutionInfo {
                granularity_daq: 1,
                max_size_daq: 0xF8,
                granularity_stim: 1,
                max_size_stim: 0xF8,
                // Four bytes, unit 1 us.
                timestamp_mode: if self.cfg.timestamps { 0x34 } else { 0 },
                timestamp_ticks: 1,
            }),
            Command::GetDaqEventInfo { event } => {
                let (name, cycle): (&[u8], u8) = match event {
                    0 => (b"10ms", 10),
                    1 => (b"100ms", 100),
                    _ => return Err(ErrorCode::OutOfRange),
                };
                self.event_name_pending = Some(name.to_vec());
                Response::DaqEventInfo(wire::DaqEventInfo {
                    properties: event_property::DAQ,
                    max_daq_list: 0xFF,
                    name_length: name.len() as u8,
                    cycle,
                    unit: wire::Unit::Ms1.code(),
                    priority: 0,
                })
            }
            Command::GetDaqClock => Response::DaqClock((self.ticks * 10_000) as u32),
            Command::FreeDaq => {
                self.lists.clear();
                Response::Ok
            }
            Command::AllocDaq { count } => {
                self.lists = vec![
                    DaqList {
                        prescaler: 1,
                        ..Default::default()
                    };
                    count as usize
                ];
                Response::Ok
            }
            Command::AllocOdt { daq, count } => {
                let l = self.lists.get_mut(daq as usize);
                l.ok_or(ErrorCode::OutOfRange)?.odts = vec![vec![]; count as usize];
                Response::Ok
            }
            Command::AllocOdtEntry { daq, odt, count } => {
                let o = self
                    .lists
                    .get_mut(daq as usize)
                    .and_then(|l| l.odts.get_mut(odt as usize));
                *o.ok_or(ErrorCode::OutOfRange)? = vec![(0, 0); count as usize];
                Response::Ok
            }
            Command::SetDaqPtr { daq, odt, entry } => {
                let ok = self
                    .lists
                    .get(daq as usize)
                    .and_then(|l| l.odts.get(odt as usize))
                    .map(|o| (entry as usize) < o.len())
                    .unwrap_or(false);
                if !ok {
                    return Err(ErrorCode::OutOfRange);
                }
                self.ptr = (daq as usize, odt as usize, entry as usize);
                Response::Ok
            }
            Command::WriteDaq(element) => {
                if !self.valid(element.address, element.size as usize) {
                    return Err(ErrorCode::AccessDenied);
                }
                let (d, o, e) = self.ptr;
                let entry = self
                    .lists
                    .get_mut(d)
                    .and_then(|l| l.odts.get_mut(o))
                    .and_then(|o| o.get_mut(e));
                *entry.ok_or(ErrorCode::DaqConfig)? = (element.address, element.size);
                self.ptr.2 += 1;
                Response::Ok
            }
            Command::SetDaqListMode {
                mode,
                daq,
                event,
                prescaler,
                ..
            } => {
                if event > 1 {
                    return Err(ErrorCode::OutOfRange);
                }
                let l = self
                    .lists
                    .get_mut(daq as usize)
                    .ok_or(ErrorCode::OutOfRange)?;
                l.timestamp = mode & daq_mode::TIMESTAMP != 0;
                l.event = event;
                l.prescaler = prescaler.max(1);
                Response::Ok
            }
            Command::StartStopDaqList { mode, daq } => {
                let d = daq as usize;
                let first: usize = self.lists.iter().take(d).map(|l| l.odts.len()).sum();
                let l = self.lists.get_mut(d).ok_or(ErrorCode::OutOfRange)?;
                l.first_pid = first as u8;
                match mode {
                    0 => l.running = false,
                    1 => l.running = true,
                    _ => l.selected = true,
                }
                Response::FirstPid(first as u8)
            }
            Command::StartStopSynch { mode } => {
                for l in &mut self.lists {
                    match mode {
                        0 => l.running = false,
                        1 if l.selected => {
                            l.running = true;
                            l.selected = false;
                        }
                        2 if l.selected => {
                            l.running = false;
                            l.selected = false;
                        }
                        _ => {}
                    }
                }
                Response::Ok
            }

            // Commands outside the XCPlite-style subset. Responses match
            // the C slave.
            Command::SetRequest { .. }
            | Command::ModifyBits { .. }
            | Command::CopyCalPage { .. }
            | Command::ClearDaqList { .. } => Response::Ok,
            Command::GetSeed { .. } => Response::Seed(wire::Seed {
                remaining: 0,
                seed: &[],
            }),
            Command::Unlock { .. } => Response::Protection(0),
            Command::TransportLayerCmd { .. } | Command::UserCmd { .. } => {
                return Err(ErrorCode::OutOfRange);
            }
            Command::DownloadNext { .. } | Command::DownloadMax { .. } => {
                return Err(ErrorCode::Sequence);
            }
            Command::GetPagProcessorInfo => Response::PagProcessorInfo {
                max_segment: 1,
                properties: 0,
            },
            Command::GetSegmentInfo { mode, segment, .. } => {
                if segment != 0 || mode > 2 {
                    return Err(ErrorCode::OutOfRange);
                }
                // The bytes of the C slave; xcp-wire does not model them.
                Response::Data(if mode == 0 {
                    &[0, 1, 0, 0, 0, 0, 0]
                } else {
                    &[0; 7]
                })
            }
            Command::GetPageInfo { segment, page } => {
                if segment != 0 || page != 0 {
                    return Err(ErrorCode::PageNotValid);
                }
                Response::PageInfo {
                    properties: 0,
                    init_segment: 0,
                }
            }
            Command::SetSegmentMode { mode, segment } => {
                if mode != 0 || segment != 0 {
                    return Err(ErrorCode::ModeNotValid);
                }
                Response::Ok
            }
            Command::GetSegmentMode { segment } => {
                if segment != 0 {
                    return Err(ErrorCode::OutOfRange);
                }
                Response::Data(&[0])
            }
            Command::ReadDaq => return Err(ErrorCode::Sequence),
            Command::GetDaqListInfo { .. } => return Err(ErrorCode::OutOfRange),
            Command::WriteDaqMultiple { .. } => return Err(ErrorCode::DaqConfig),
            Command::TimeCorrelationProperties { .. } => Response::Data(&[1, 1, 0, 0, 0, 0, 0]),
            Command::Program { .. } => return Err(ErrorCode::ResourceTemporaryNotAccessible),
            // Not in this slave.
            Command::GetCommModeInfo
            | Command::BuildChecksum { .. }
            | Command::ShortDownload { .. }
            | Command::SetCalPage { .. }
            | Command::GetCalPage { .. }
            | Command::GetDaqListMode { .. }
            | Command::Unknown { .. } => return Err(ErrorCode::CmdUnknown),
        };
        Ok(self.res(response))
    }

    /// Advance the simulation by one 10 ms tick and return the DTOs produced.
    pub fn tick(&mut self) -> Vec<Vec<u8>> {
        self.ticks += 1;
        self.update_vars();
        let mut out = Vec::new();
        if !self.connected {
            return out;
        }
        let ts = self.order().bytes32((self.ticks * 10_000) as u32);
        let with_ts = self.cfg.timestamps;
        for li in 0..self.lists.len() {
            let fire = {
                let l = &mut self.lists[li];
                if !l.running || (l.event == 1 && !self.ticks.is_multiple_of(10)) {
                    false
                } else {
                    l.counter += 1;
                    if l.counter >= l.prescaler {
                        l.counter = 0;
                        true
                    } else {
                        false
                    }
                }
            };
            if !fire {
                continue;
            }
            let l = &self.lists[li];
            for (oi, odt) in l.odts.iter().enumerate() {
                let mut p = vec![l.first_pid + oi as u8];
                if oi == 0 && with_ts && l.timestamp {
                    p.extend_from_slice(&ts);
                }
                for &(addr, size) in odt {
                    let o = (addr - BASE) as usize;
                    p.extend_from_slice(&self.mem[o..o + size as usize]);
                }
                out.push(p);
            }
        }
        out
    }
}

/// Direct in-memory transport to a [`MockSlave`], paced by wall-clock time.
pub struct MockTransport {
    slave: MockSlave,
    queue: VecDeque<Vec<u8>>,
    start: Instant,
    ticks_done: u64,
}

impl MockTransport {
    pub fn new(cfg: MockConfig) -> Self {
        Self {
            slave: MockSlave::new(cfg),
            queue: VecDeque::new(),
            start: Instant::now(),
            ticks_done: 0,
        }
    }
    fn advance(&mut self) {
        let due = (self.start.elapsed().as_micros() / TICK.as_micros()) as u64;
        // Never simulate more than 2 s of backlog.
        if due > self.ticks_done + 200 {
            self.ticks_done = due - 200;
        }
        while self.ticks_done < due {
            self.ticks_done += 1;
            self.queue.extend(self.slave.tick());
        }
    }
}

impl Transport for MockTransport {
    fn send(&mut self, packet: &[u8]) -> io::Result<()> {
        self.advance();
        let r = self.slave.handle(packet);
        self.queue.push_back(r);
        Ok(())
    }
    fn recv(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + timeout;
        loop {
            self.advance();
            if let Some(p) = self.queue.pop_front() {
                return Ok(Some(p));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(1)));
        }
    }
    fn describe(&self) -> String {
        "simulator".into()
    }
}

/// Handle of a mock slave served over TCP (XCP on Ethernet framing).
pub struct MockTcpServer {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MockTcpServer {
    /// Start a mock slave on `127.0.0.1:port` (port 0 = any free port).
    pub fn start(cfg: MockConfig, port: u16) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stop2.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = serve(stream, cfg, &stop2);
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Ok(Self {
            addr,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for MockTcpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve(mut stream: std::net::TcpStream, cfg: MockConfig, stop: &AtomicBool) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_millis(1)))?;
    let mut slave = MockSlave::new(cfg);
    let mut dec = FrameDecoder::new(Framing::ETHERNET);
    let mut ctr = 0u16;
    let start = Instant::now();
    let mut ticks = 0u64;
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::Relaxed) {
        match stream.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => dec.push(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e),
        }
        let mut out = Vec::new();
        while let Some(p) = dec.next_packet() {
            let r = slave.handle(&p);
            out.extend(Framing::ETHERNET.encode(&r, ctr));
            ctr = ctr.wrapping_add(1);
        }
        let due = (start.elapsed().as_micros() / TICK.as_micros()) as u64;
        while ticks < due {
            ticks += 1;
            for p in slave.tick() {
                out.extend(Framing::ETHERNET.encode(&p, ctr));
                ctr = ctr.wrapping_add(1);
            }
        }
        if !out.is_empty() {
            stream.write_all(&out)?;
        }
    }
    Ok(())
}

/// A2L description of the simulated ECU (little-endian configuration).
pub fn demo_a2l() -> String {
    format!(
        r#"ASAP2_VERSION 1 71
/begin PROJECT XcpMock "XCP mock slave"
  /begin MODULE Sim "Simulated ECU"
    /begin MOD_COMMON ""
      BYTE_ORDER MSB_LAST
    /end MOD_COMMON
    /begin IF_DATA XCP
      /begin PROTOCOL_LAYER 0x0104 1000 2000 0 0 0 0 0 64 64 BYTE_ORDER_MSB_LAST ADDRESS_GRANULARITY_BYTE /end PROTOCOL_LAYER
      /begin DAQ DYNAMIC 0 2 0 OPTIMISATION_TYPE_DEFAULT ADDRESS_EXTENSION_FREE IDENTIFICATION_FIELD_TYPE_ABSOLUTE GRANULARITY_ODT_ENTRY_SIZE_DAQ_BYTE 0xF8 NO_OVERLOAD_INDICATION
        /begin TIMESTAMP_SUPPORTED 1 SIZE_DWORD UNIT_1US /end TIMESTAMP_SUPPORTED
        /begin EVENT "10ms" "10ms" 0 DAQ 0xFF 10 6 0 /end EVENT
        /begin EVENT "100ms" "100ms" 1 DAQ 0xFF 100 6 0 /end EVENT
      /end DAQ
      /begin XCP_ON_TCP_IP 0x0100 5555 ADDRESS "127.0.0.1" /end XCP_ON_TCP_IP
    /end IF_DATA

    /begin COMPU_METHOD CM_Temp "0.1 degC per bit" LINEAR "%6.1" "degC"
      COEFFS_LINEAR 0.1 0
    /end COMPU_METHOD
    /begin COMPU_METHOD CM_State "state names" TAB_VERB "%d" ""
      COMPU_TAB_REF VT_State
    /end COMPU_METHOD
    /begin COMPU_VTAB VT_State "" TAB_VERB 4
      0 "IDLE" 1 "RAMP" 2 "HOLD" 3 "COOL"
      DEFAULT_VALUE "?"
    /end COMPU_VTAB
    /begin COMPU_METHOD CM_Rpm "rpm" RAT_FUNC "%8.1" "rpm"
      COEFFS 0 1 0 0 0 1
    /end COMPU_METHOD

    /begin RECORD_LAYOUT RL_F32 FNC_VALUES 1 FLOAT32_IEEE ROW_DIR DIRECT /end RECORD_LAYOUT
    /begin RECORD_LAYOUT RL_U8 FNC_VALUES 1 UBYTE ROW_DIR DIRECT /end RECORD_LAYOUT
    /begin RECORD_LAYOUT RL_AX_F32 AXIS_PTS_X 1 FLOAT32_IEEE INDEX_INCR DIRECT /end RECORD_LAYOUT

    /begin MEASUREMENT demo_counter "tick counter" ULONG NO_COMPU_METHOD 0 0 0 4294967295
      ECU_ADDRESS 0x{counter:08X}
    /end MEASUREMENT
    /begin MEASUREMENT demo_sine "gain*sin(2*pi*t)+offset" FLOAT32_IEEE NO_COMPU_METHOD 0 0 -1000 1000
      ECU_ADDRESS 0x{sine:08X}
      PHYS_UNIT "V"
    /end MEASUREMENT
    /begin MEASUREMENT demo_cosine "slow cosine" FLOAT64_IEEE NO_COMPU_METHOD 0 0 -1000 1000
      ECU_ADDRESS 0x{cosine:08X}
    /end MEASUREMENT
    /begin MEASUREMENT demo_ramp "0..999 ramp" UWORD NO_COMPU_METHOD 0 0 0 65535
      ECU_ADDRESS 0x{ramp:08X}
    /end MEASUREMENT
    /begin MEASUREMENT demo_state "state machine" UBYTE CM_State 0 0 0 3
      ECU_ADDRESS 0x{state:08X}
    /end MEASUREMENT
    /begin MEASUREMENT demo_temperature "temperature" SWORD CM_Temp 0 0 -40 150
      ECU_ADDRESS 0x{temp:08X}
    /end MEASUREMENT
    /begin MEASUREMENT demo_array "byte array" UBYTE NO_COMPU_METHOD 0 0 0 255
      ECU_ADDRESS 0x{array:08X}
      MATRIX_DIM 16
    /end MEASUREMENT

    /begin CHARACTERISTIC demo_gain "sine gain" VALUE 0x{gain:08X} RL_F32 0 NO_COMPU_METHOD -100 100
    /end CHARACTERISTIC
    /begin CHARACTERISTIC demo_offset "sine offset" VALUE 0x{offset:08X} RL_F32 0 NO_COMPU_METHOD -100 100
    /end CHARACTERISTIC
    /begin CHARACTERISTIC demo_enable "enable generator" VALUE 0x{enable:08X} RL_U8 0 NO_COMPU_METHOD 0 1
    /end CHARACTERISTIC
    /begin CHARACTERISTIC demo_curve "curve over rpm" CURVE 0x{curve:08X} RL_F32 0 NO_COMPU_METHOD -1000 1000
      /begin AXIS_DESCR COM_AXIS NO_INPUT_QUANTITY CM_Rpm 8 0 10000
        AXIS_PTS_REF demo_curve_axis
      /end AXIS_DESCR
    /end CHARACTERISTIC
    /begin AXIS_PTS demo_curve_axis "rpm axis" 0x{axis:08X} NO_INPUT_QUANTITY RL_AX_F32 0 CM_Rpm 8 0 10000
    /end AXIS_PTS
    /begin CHARACTERISTIC demo_map "4x4 map" MAP 0x{map:08X} RL_U8 0 NO_COMPU_METHOD 0 255
      /begin AXIS_DESCR FIX_AXIS NO_INPUT_QUANTITY NO_COMPU_METHOD 4 0 3
        FIX_AXIS_PAR_DIST 0 1 4
      /end AXIS_DESCR
      /begin AXIS_DESCR FIX_AXIS NO_INPUT_QUANTITY NO_COMPU_METHOD 4 0 30
        FIX_AXIS_PAR_DIST 0 10 4
      /end AXIS_DESCR
    /end CHARACTERISTIC

    /begin GROUP Measurements "all measurements" ROOT
      /begin REF_MEASUREMENT demo_counter demo_sine demo_cosine demo_ramp demo_state demo_temperature demo_array /end REF_MEASUREMENT
    /end GROUP
    /begin GROUP Calibration "all parameters" ROOT
      /begin REF_CHARACTERISTIC demo_gain demo_offset demo_enable demo_curve demo_map /end REF_CHARACTERISTIC
    /end GROUP
  /end MODULE
/end PROJECT
"#,
        counter = ADDR_COUNTER,
        sine = ADDR_SINE,
        cosine = ADDR_COSINE,
        ramp = ADDR_RAMP,
        state = ADDR_STATE,
        temp = ADDR_TEMP,
        array = ADDR_ARRAY,
        gain = ADDR_GAIN,
        offset = ADDR_OFFSET,
        enable = ADDR_ENABLE,
        curve = ADDR_CURVE,
        axis = ADDR_AXIS,
        map = ADDR_MAP,
    )
}

#[cfg(test)]
mod standard_cmd_tests {
    use super::*;
    use xcp_wire::{cmd, pid};

    #[test]
    fn every_standard_command_is_recognized() {
        let mut slave = MockSlave::new(MockConfig::default());
        assert_eq!(slave.handle(&[cmd::CONNECT, 0])[0], 0xFF);
        let known = [
            cmd::SET_REQUEST,
            cmd::GET_SEED,
            cmd::UNLOCK,
            cmd::TRANSPORT_LAYER_CMD,
            cmd::USER_CMD,
            cmd::DOWNLOAD_NEXT,
            cmd::DOWNLOAD_MAX,
            cmd::MODIFY_BITS,
            cmd::GET_PAG_PROCESSOR_INFO,
            cmd::GET_SEGMENT_INFO,
            cmd::GET_PAGE_INFO,
            cmd::SET_SEGMENT_MODE,
            cmd::GET_SEGMENT_MODE,
            cmd::COPY_CAL_PAGE,
            cmd::CLEAR_DAQ_LIST,
            cmd::READ_DAQ,
            cmd::GET_DAQ_LIST_INFO,
            cmd::PROGRAM_START,
            cmd::PROGRAM_VERIFY,
            cmd::WRITE_DAQ_MULTIPLE,
            cmd::TIME_CORRELATION_PROPERTIES,
        ];
        for command in known {
            let r = slave.handle(&[command, 0, 0, 0, 0, 0, 0, 0]);
            assert!(r.len() >= 2 || r == [0xFF], "{command:#04x} -> {r:?}");
            if r[0] == pid::ERR {
                assert_ne!(r[1], 0x20, "{command:#04x} must not be ERR_CMD_UNKNOWN");
            }
        }
        assert_eq!(slave.handle(&[0xC5])[1], 0x20);
        let pages = slave.handle(&[cmd::GET_PAG_PROCESSOR_INFO]);
        assert_eq!(&pages[..3], &[0xFF, 1, 0]);
        let pgm = slave.handle(&[cmd::PROGRAM_START]);
        assert_eq!(&pgm[..2], &[pid::ERR, 0x33]);
    }
}
