//! The Rust core against the C core (`server-reference/c/src/xcp_core.c`).
//!
//! Random streams of commands, events and disconnects go to both, each with
//! the same memory window. Every response, every DAQ packet and the memory
//! afterwards must be the same. The C core is compiled here with the system
//! C compiler (`CC`, default `cc`), once per configuration.
//!
//! One difference is kept out of the streams. After GET_ID and
//! GET_DAQ_EVENT_INFO the C core points the MTA at a text in its own image,
//! and a master could then read on past the end of the text. The Rust core
//! refuses that. So a stream reads no more than the text and then sets the
//! MTA again.
#![cfg(target_os = "linux")]

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, Once};

use xcp_server::{Address, Clock, Config, Event, Memory, NoClock, Server, Transmit, Unit, Xcp};

const BASE: u32 = 0x1000_0000;
const SIZE: u32 = 0x1_0000;

/// The window is one per process: one test at a time.
static WINDOW: Mutex<()> = Mutex::new(());

fn window() -> &'static mut [u8] {
    static MAP: Once = Once::new();
    MAP.call_once(|| {
        // SAFETY: a new anonymous mapping; it fails if the range is in use.
        let p = unsafe {
            libc::mmap(
                BASE as usize as *mut libc::c_void,
                SIZE as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
                -1,
                0,
            )
        };
        assert_eq!(p as usize, BASE as usize, "cannot map the memory window");
    });
    // SAFETY: mapped above for the life of the process; the callers hold
    // WINDOW.
    unsafe { std::slice::from_raw_parts_mut(BASE as usize as *mut u8, SIZE as usize) }
}

/// The window: all of it readable, the lower half writable.
struct Window;

fn in_range(a: u32, len: u32, size: u32) -> bool {
    a >= BASE && len <= size && a - BASE <= size - len
}

// SAFETY: the window is mapped and nothing else uses it during a run.
unsafe impl Memory for Window {
    fn read_allowed(&self, at: Address, len: u32) -> bool {
        in_range(at.address, len, SIZE)
    }

    fn write_allowed(&self, at: Address, len: u32) -> bool {
        in_range(at.address, len, SIZE / 2)
    }
}

/// The clock of the C driver: 10 ms further at each reading.
struct StepClock(u32);

impl Clock for StepClock {
    fn timestamp(&mut self) -> u32 {
        self.0 = self.0.wrapping_add(10_000);
        self.0
    }
}

static EV_10MS: Event = Event::new(c"10ms", 10, Unit::Ms1);
static EV_100MS: Event = Event::new(c"100ms", 100, Unit::Ms1);
static EVENTS: [&Event; 2] = [&EV_10MS, &EV_100MS];
/// The shortest of the texts an UPLOAD can read: an event name.
const TEXT: u8 = 4;

fn config() -> Config {
    Config::new("xcp_diff").events(&EVENTS).max_event(2)
}

enum Op {
    Command(Vec<u8>),
    Event(u8),
    Disconnect,
}

struct Log(String);

impl Transmit for Log {
    fn send(&mut self, packet: &[u8]) {
        self.0.push('T');
        for b in packet {
            write!(self.0, " {b:02x}").unwrap();
        }
        self.0.push('\n');
    }
}

/// What the Rust core does with a stream, in the C driver's words.
fn run_rust(server: &mut dyn Xcp, ops: &[Op]) -> String {
    let memory = window();
    for (i, b) in memory.iter_mut().enumerate() {
        *b = (i as u32 * 7 + 3) as u8;
    }
    let mut log = Log(String::new());
    for op in ops {
        match op {
            Op::Command(c) => {
                log.0.push_str("C\n");
                server.command(c, &mut log);
            }
            Op::Event(e) => {
                log.0.push_str("E\n");
                server.event(*e as u16, &mut log);
            }
            Op::Disconnect => {
                log.0.push_str("D\n");
                server.disconnect();
            }
        }
    }
    let hash = memory
        .iter()
        .fold(0u64, |s, &b| s.wrapping_mul(31).wrapping_add(b as u64));
    writeln!(log.0, "MEM {hash:x}").unwrap();
    log.0
}

fn run_c(driver: &Path, ops: &[Op]) -> String {
    let mut input = Vec::new();
    for op in ops {
        match op {
            Op::Command(c) => {
                input.push(b'C');
                input.extend_from_slice(&(c.len() as u16).to_le_bytes());
                input.extend_from_slice(c);
            }
            Op::Event(e) => input.extend_from_slice(&[b'E', *e]),
            Op::Disconnect => input.push(b'D'),
        }
    }
    let mut child = Command::new(driver)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the C driver");
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child.wait_with_output().expect("run the C driver");
    writer.join().unwrap().expect("write to the C driver");
    assert!(out.status.success(), "the C driver failed: {}", out.status);
    String::from_utf8(out.stdout).unwrap()
}

/// Compile the C core with a configuration.
fn build_c(
    cto: usize,
    dto: usize,
    daq: usize,
    odt: usize,
    entry: usize,
    timestamp: bool,
) -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let c = here.join("../../c/src");
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "xcp_c_{cto}_{dto}_{daq}_{odt}_{entry}_{}",
        timestamp as u8
    ));
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let status = Command::new(cc)
        .args([
            "-O1",
            "-std=gnu99",
            "-no-pie",
            "-DXCP_CFG_HEADER=\"diff_cfg.h\"",
        ])
        .arg(format!("-DDIFF_CTO={cto}"))
        .arg(format!("-DDIFF_DTO={dto}"))
        .arg(format!("-DDIFF_DAQ={daq}"))
        .arg(format!("-DDIFF_ODT={odt}"))
        .arg(format!("-DDIFF_ENTRY={entry}"))
        .arg(format!("-DDIFF_TIMESTAMP={}", timestamp as u8))
        .arg("-I")
        .arg(&c)
        .arg("-I")
        .arg(here.join("tests/c"))
        .arg(here.join("tests/c/driver.c"))
        .arg(c.join("xcp_core.c"))
        .arg(c.join("xcp_symbols.c"))
        .arg("-o")
        .arg(&out)
        .status()
        .expect("run the C compiler");
    assert!(status.success(), "the C core did not compile");
    out
}

// ---------------------------------------------------------------- streams

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u32) -> u32 {
        ((self.next() >> 33) % n as u64) as u32
    }

    fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u32) as usize]
    }
}

/// Every command code the C core knows, and one it does not.
const COMMANDS: [u8; 52] = [
    0xFF, 0xFE, 0xFD, 0xFC, 0xFB, 0xFA, 0xF9, 0xF8, 0xF7, 0xF6, 0xF5, 0xF4, 0xF3, 0xF2, 0xF1, 0xF0,
    0xEF, 0xEE, 0xED, 0xEC, 0xEB, 0xEA, 0xE9, 0xE8, 0xE7, 0xE6, 0xE5, 0xE4, 0xE3, 0xE2, 0xE1, 0xE0,
    0xDF, 0xDE, 0xDD, 0xDC, 0xDB, 0xDA, 0xD9, 0xD8, 0xD7, 0xD6, 0xD5, 0xD4, 0xD3, 0xD2, 0xCC, 0xC8,
    0xC7, 0xC6, 0xC0, 0x10,
];

struct Generator {
    rng: Rng,
    cto: usize,
    ops: Vec<Op>,
}

impl Generator {
    /// An address: mostly in the window, often at one of its edges, and
    /// sometimes outside, but never in the image of the C driver.
    fn address(&mut self) -> u32 {
        match self.rng.below(100) {
            0..70 => BASE + self.rng.below(SIZE),
            70..85 => {
                BASE + self
                    .rng
                    .pick(&[0x7FFC, 0x7FFF, 0x8000, 0xFFFC, 0xFFFF, 0x1_0000])
            }
            85..90 => self.rng.below(0x1_0000),
            _ => 0x0FFF_0000 + self.rng.below(0xF001_0000),
        }
    }

    fn small(&mut self) -> u8 {
        let any = self.rng.below(256) as u8;
        self.rng.pick(&[0, 0, 0, 1, 1, 2, 3, 4, any])
    }

    fn command(&mut self, bytes: &[u8]) {
        self.ops.push(Op::Command(bytes.to_vec()));
        // The MTA may now be at a text (see the top of this file).
        if matches!(bytes[0], 0xFA | 0xD7) {
            let mut left = TEXT;
            while left != 0 && self.rng.chance(60) {
                let n = 1 + self.rng.below(left as u32) as u8;
                left -= n;
                if self.rng.chance(80) {
                    self.ops.push(Op::Command(vec![0xF5, n]));
                } else {
                    self.ops.push(Op::Command(vec![0xF3, 0, 0, 0, n, 0, 0, 0]));
                }
            }
            let at = BASE + self.rng.below(SIZE);
            let mut set_mta = vec![0xF6, 0, 0, 0];
            set_mta.extend_from_slice(&at.to_ne_bytes());
            self.ops.push(Op::Command(set_mta));
        }
    }

    fn length(&mut self) -> usize {
        if self.cto > 8 && self.rng.chance(15) {
            1 + self.rng.below(self.cto as u32) as usize
        } else {
            self.rng.pick(&[1, 2, 3, 4, 5, 6, 7, 8, 8, 8, 8, 8, 8, 8])
        }
    }

    /// A command with any code and mostly small arguments.
    fn random(&mut self) {
        let code = self.rng.pick(&COMMANDS);
        let n = self.length();
        let mut b = vec![code];
        for _ in 1..n {
            let v = self.small();
            b.push(v);
        }
        if n >= 8 && matches!(code, 0xF6 | 0xF4 | 0xE1 | 0xED) && self.rng.chance(90) {
            let at = self.address();
            b[4..8].copy_from_slice(&at.to_ne_bytes());
        }
        if code == 0xF3 && n >= 8 {
            let len: u32 = self.rng.pick(&[0, 1, 5, 100, 3000, 0x1_0000, 0x1_0001]);
            b[4..8].copy_from_slice(&len.to_ne_bytes());
        }
        if matches!(code, 0xF5 | 0xF4 | 0xF0) && n > 1 && self.rng.chance(70) {
            b[1] = match self.rng.below(10) {
                0 => (n - 2) as u8,
                1 => self.rng.below(self.cto as u32 + 2) as u8,
                _ => self.rng.below(9) as u8,
            };
        }
        if code == 0xE1 && n >= 8 {
            b[2] = self.rng.pick(&[0, 1, 2, 3, 3, 4]);
        }
        if code == 0xEC && n > 1 && self.rng.chance(80) {
            b[1] = self.rng.below(34) as u8;
        }
        if code == 0xC7 && n > 1 {
            // WRITE_DAQ_MULTIPLE: bit, size, extension, address per element.
            let count = self.rng.below(4) as u8;
            b.truncate(1);
            b.push(count);
            let elements = if self.rng.chance(85) {
                count
            } else {
                self.rng.below(4) as u8
            };
            for _ in 0..elements {
                let size = self.rng.pick(&[1, 1, 2, 4, 4, 9]);
                let at = self.address();
                b.extend_from_slice(&[0xFF, size, 0]);
                b.extend_from_slice(&at.to_ne_bytes());
            }
            b.truncate(self.cto);
        }
        self.command(&b);
    }

    /// A whole DAQ configuration, mostly valid, and its start.
    fn daq(&mut self) {
        let u16b = |v: u32| (v as u16).to_ne_bytes();
        self.command(&[0xD6]);
        let lists = self.rng.pick(&[1u32, 2, 2, 3]);
        let [a, b] = u16b(lists);
        self.command(&[0xD5, 0, a, b]);
        for d in 0..lists {
            let [a, b] = u16b(d);
            let odts = self.rng.pick(&[1, 2, 3, 8, 17]);
            self.command(&[0xD4, 0, a, b, odts]);
        }
        for d in 0..lists {
            let [a, b] = u16b(d);
            for o in 0..self.rng.pick(&[1u8, 2, 3]) {
                let entries = self.rng.pick(&[1, 2, 3, 4, 30, 70]);
                self.command(&[0xD3, 0, a, b, o, entries]);
            }
        }
        for _ in 0..1 + self.rng.below(11) {
            let [a, b] = u16b(self.rng.below(lists));
            let (odt, entry) = (self.rng.below(3) as u8, self.rng.below(4) as u8);
            self.command(&[0xE2, 0, a, b, odt, entry]);
            for _ in 0..1 + self.rng.below(3) {
                let size = self.rng.pick(&[1, 1, 2, 3, 3, 4]);
                let at = self.address().to_ne_bytes();
                self.command(&[0xE1, 0xFF, size, 0, at[0], at[1], at[2], at[3]]);
                if self.rng.chance(10) {
                    self.command(&[0xDB]);
                }
            }
        }
        for d in 0..lists {
            let [a, b] = u16b(d);
            let mode = self.rng.pick(&[0, 0x10, 0x10, 0x20, 2]);
            let [e0, e1] = u16b(self.rng.pick(&[0, 0, 0, 1]));
            let prescaler = self.rng.pick(&[0, 1, 1, 2, 3]);
            self.command(&[0xE0, mode, a, b, e0, e1, prescaler, 0]);
            let start = self.rng.pick(&[0, 1, 1, 2, 2, 3]);
            self.command(&[0xDE, start, a, b]);
        }
        if self.rng.chance(70) {
            let mode = self.rng.pick(&[0, 1, 1, 2, 3]);
            self.command(&[0xDD, mode]);
        }
    }
}

fn stream(seed: u64, cto: usize, steps: usize) -> Vec<Op> {
    let mut g = Generator {
        rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        cto,
        ops: Vec::new(),
    };
    g.command(&[0xFF, 0]);
    for _ in 0..steps {
        match g.rng.below(100) {
            0..3 => g.command(&[0xFF, 0]),
            3 => g.ops.push(Op::Disconnect),
            4..12 => g.daq(),
            12..35 => {
                let e = g.rng.pick(&[0, 0, 0, 1, 1, 2]);
                g.ops.push(Op::Event(e));
            }
            _ => g.random(),
        }
    }
    g.ops
}

// ------------------------------------------------------------------ tests

const STREAMS: u64 = 150;
const STEPS: usize = 400;

/// Compare the cores for one configuration over many streams.
fn compare(driver: &Path, cto: usize, mut new: impl FnMut() -> Box<dyn Xcp>) {
    let _one = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    let (mut responses, mut dtos) = (0usize, 0usize);
    for seed in 1..=STREAMS {
        let ops = stream(seed, cto, STEPS);
        let rust = run_rust(&mut *new(), &ops);
        let c = run_c(driver, &ops);
        if let Some((line, (r, c))) = rust
            .lines()
            .zip(c.lines())
            .enumerate()
            .find(|(_, (r, c))| r != c)
        {
            panic!("seed {seed}, line {line}:\n  Rust: {r}\n  C:    {c}");
        }
        assert_eq!(rust.len(), c.len(), "seed {seed}: one output is longer");
        responses += rust
            .lines()
            .filter(|l| l.starts_with("T ff") || l.starts_with("T fe"))
            .count();
        dtos += rust.lines().filter(|l| l.starts_with('T')).count();
    }
    dtos -= responses;
    // The streams must reach the interesting parts.
    assert!(
        responses > 1000 && dtos > 100,
        "{responses} responses, {dtos} DAQ packets"
    );
}

macro_rules! differential {
    ($name:ident, $cto:literal, $dto:literal, $daq:literal, $odt:literal, $entry:literal, clock) => {
        #[test]
        fn $name() {
            let driver = build_c($cto, $dto, $daq, $odt, $entry, true);
            compare(&driver, $cto, || {
                Box::new(
                    Server::<Window, StepClock, $cto, $dto, $daq, $odt, $entry>::new(
                        config(),
                        Window,
                        StepClock(0),
                    ),
                )
            });
        }
    };
    ($name:ident, $cto:literal, $dto:literal, $daq:literal, $odt:literal, $entry:literal, no_clock) => {
        #[test]
        fn $name() {
            let driver = build_c($cto, $dto, $daq, $odt, $entry, false);
            compare(&driver, $cto, || {
                Box::new(
                    Server::<Window, NoClock, $cto, $dto, $daq, $odt, $entry>::new(
                        config(),
                        Window,
                        NoClock,
                    ),
                )
            });
        }
    };
}

// Classic CAN, as on the DEVKIT-MPC5744P.
differential!(can, 8, 8, 2, 16, 64, clock);
differential!(can_without_clock, 8, 8, 2, 16, 64, no_clock);
// A small target: the pools run out.
differential!(small, 16, 32, 2, 4, 16, clock);
differential!(small_without_clock, 16, 32, 1, 3, 8, no_clock);
// CAN FD sizes.
differential!(can_fd, 64, 64, 4, 16, 128, clock);
// The POSIX demo.
differential!(ethernet, 248, 1400, 16, 64, 1024, clock);
