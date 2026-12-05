//! The master against a demo ECU: the C server's `xcp_demo` or the Rust
//! server's `posix_demo`, which have the same variables.
//!
//! Set `XCP_DEMO` to the program; without it the test does nothing. The
//! addresses of the variables are read from the program with `nm`.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use xcp_proto::{TcpTransport, XcpError, XcpMaster};

const PORT: u16 = 15_570;

struct Ecu(Child);

impl Drop for Ecu {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn address(nm: &str, name: &str) -> u32 {
    let line = nm
        .lines()
        .find(|l| l.split_whitespace().nth(2) == Some(name))
        .unwrap_or_else(|| panic!("{name} is not in the program"));
    u32::from_str_radix(line.split_whitespace().next().unwrap(), 16).unwrap()
}

fn rejected(result: Result<impl std::fmt::Debug, XcpError>) -> u8 {
    match result {
        Err(XcpError::Slave { code, .. }) => code,
        other => panic!("not an error response: {other:?}"),
    }
}

#[test]
fn master_against_the_demo_ecu() {
    let Some(demo) = std::env::var_os("XCP_DEMO") else {
        eprintln!("XCP_DEMO is not set: nothing tested");
        return;
    };
    let nm = Command::new("nm").arg(&demo).output().expect("run nm");
    let nm = String::from_utf8(nm.stdout).unwrap();
    let (counter, gain) = (address(&nm, "demo_counter"), address(&nm, "demo_gain"));
    let (sine, enable) = (address(&nm, "demo_sine"), address(&nm, "demo_enable"));

    let _ecu = Ecu(Command::new(&demo)
        .arg(PORT.to_string())
        .stdout(Stdio::null())
        .spawn()
        .expect("start the demo ECU"));
    let deadline = Instant::now() + Duration::from_secs(5);
    let transport = loop {
        match TcpTransport::connect(&format!("127.0.0.1:{PORT}"), Duration::from_secs(1)) {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("the demo ECU does not listen: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let mut m = XcpMaster::new(Box::new(transport));

    // Session.
    let info = m.connect().unwrap();
    assert!(info.supports_cal() && info.supports_daq() && !info.big_endian);
    assert_eq!((info.max_cto, info.max_dto), (248, 1400));
    assert_eq!(m.get_id(0).unwrap(), "xcp_demo");
    assert_eq!(m.get_status().unwrap(), (0, 0, 0));
    m.synch().unwrap();
    m.set_request(0, 0).unwrap();
    assert!(m.get_seed(0, 1).unwrap().is_empty());
    assert_eq!(m.unlock(&[]).unwrap(), 0);

    // Memory: a calibration is read, written and read back; a long read is
    // split.
    assert_eq!(m.read_memory(gain, 0, 4).unwrap(), 1.0f32.to_le_bytes());
    m.write_memory(gain, 0, &2.5f32.to_le_bytes()).unwrap();
    assert_eq!(m.read_memory(gain, 0, 4).unwrap(), 2.5f32.to_le_bytes());
    m.write_memory(gain, 0, &1.0f32.to_le_bytes()).unwrap();
    assert_eq!(m.read_memory(enable, 0, 1).unwrap(), [1]);
    let start = counter.min(gain).min(sine).min(enable) & !0xFFF;
    assert_eq!(m.read_memory(start, 0, 600).unwrap().len(), 600);
    assert_eq!(rejected(m.read_memory(0x10, 0, 4)), 0x24);
    m.set_mta(enable, 0).unwrap();
    m.modify_bits(1, 0, 1).unwrap(); // set bit 1
    assert_eq!(m.read_memory(enable, 0, 1).unwrap(), [3]);
    m.write_memory(enable, 0, &[1]).unwrap();

    // Pages: one segment, one page.
    assert_eq!(m.get_pag_processor_info().unwrap(), (1, 0));
    assert_eq!(m.get_page_info(0, 0).unwrap(), (0, 0));
    assert_eq!(rejected(m.get_page_info(0, 1)), 0x26);
    assert_eq!(m.get_segment_mode(0).unwrap(), 0);
    assert_eq!(m.get_segment_info(1, 0).unwrap().len(), 8);
    m.set_segment_mode(0, 0).unwrap();
    m.copy_cal_page(0, 0, 0, 0).unwrap();

    // What the server does not have.
    assert_eq!(rejected(m.transport_layer_cmd(&[0])), 0x22);
    assert_eq!(rejected(m.user_cmd(&[0])), 0x22);
    assert_eq!(rejected(m.download_next(&[1])), 0x29);
    assert_eq!(rejected(m.download_max(&[1])), 0x29);
    assert_eq!(rejected(m.get_daq_list_info(0)), 0x22);
    assert_eq!(
        rejected(m.program_command(xcp_proto::cmd::PROGRAM_START, &[])),
        0x33
    );
    assert_eq!(m.time_correlation_properties().unwrap().len(), 8);

    // DAQ: the description of the server, then two lists.
    let daq = m.get_daq_info().unwrap();
    assert!(daq.dynamic() && daq.timestamp_supported());
    assert_eq!((daq.timestamp_size(), daq.max_event_channel), (4, 2));
    assert!((daq.timestamp_resolution() - 1e-6).abs() < 1e-12);
    let events = m.get_daq_events(&daq);
    let names: Vec<&str> = events.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["10ms", "100ms"]);
    assert_eq!(events[0].cycle_seconds(), Some(0.01));
    let t0 = m.get_daq_clock().unwrap();

    m.free_daq().unwrap();
    m.alloc_daq(2).unwrap();
    m.alloc_odt(0, 1).unwrap();
    m.alloc_odt(1, 1).unwrap();
    m.alloc_odt_entry(0, 0, 2).unwrap();
    m.alloc_odt_entry(1, 0, 1).unwrap();
    m.set_daq_ptr(0, 0, 0).unwrap();
    m.write_daq(4, 0, counter).unwrap();
    m.write_daq(4, 0, sine).unwrap();
    m.set_daq_ptr(0, 0, 0).unwrap();
    assert_eq!(m.read_daq().unwrap(), (0xFF, 4, 0, counter));
    m.set_daq_ptr(1, 0, 0).unwrap();
    m.write_daq_multiple(&[(0xFF, 1, 0, enable)]).unwrap();
    m.set_daq_list_mode(0x10, 0, 0, 1, 0).unwrap();
    m.set_daq_list_mode(0x00, 1, 1, 1, 0).unwrap();
    assert_eq!(m.start_stop_daq_list(2, 0).unwrap(), 0);
    assert_eq!(m.start_stop_daq_list(2, 1).unwrap(), 1);
    m.start_stop_synch(1).unwrap();
    assert_eq!(m.get_status().unwrap().0 & 0x40, 0x40);

    let (mut fast, mut slow) = (Vec::new(), 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    while (fast.len() < 20 || slow < 2) && Instant::now() < deadline {
        m.poll(Duration::from_millis(50)).unwrap();
        while let Some((_, dto)) = m.pop_dto() {
            match dto[0] {
                // PID, timestamp, counter, sine
                0 => {
                    assert_eq!(dto.len(), 13);
                    fast.push(u32::from_le_bytes(dto[5..9].try_into().unwrap()));
                }
                // PID, enable
                1 => {
                    assert_eq!(dto, [1, 1]);
                    slow += 1;
                }
                other => panic!("DAQ packet {other}"),
            }
        }
    }
    assert!(
        fast.len() >= 20 && slow >= 2,
        "{} fast, {slow} slow",
        fast.len()
    );
    assert!(
        fast.windows(2).all(|w| w[1] == w[0] + 1),
        "the counter skips: {fast:?}"
    );

    m.start_stop_synch(0).unwrap();
    m.clear_daq_list(0).unwrap();
    assert!(m.get_daq_clock().unwrap() > t0);
    m.disconnect().unwrap();
    assert!(!m.is_connected());
}
