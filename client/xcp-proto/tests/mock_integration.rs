//! End-to-end tests of the master against the in-process mock slave.

use std::time::{Duration, Instant};
use xcp_proto::mock::{self, MockConfig, MockTcpServer, MockTransport};
use xcp_proto::{DaqDecoder, DaqPlan, DaqSignal, TcpTransport, XcpMaster};

fn tcp_master(cfg: MockConfig) -> (MockTcpServer, XcpMaster) {
    let srv = MockTcpServer::start(cfg, 0).unwrap();
    let t = TcpTransport::connect(&srv.addr.to_string(), Duration::from_secs(1)).unwrap();
    let mut m = XcpMaster::new(Box::new(t));
    m.connect().unwrap();
    (srv, m)
}

#[test]
fn tcp_connect_read_write() {
    let (_srv, mut m) = tcp_master(MockConfig::default());
    assert_eq!(m.info.max_cto, 64);
    assert!(m.info.supports_daq());
    assert_eq!(m.get_id(1).unwrap(), "xcp_mock");

    let gain = m.read_memory(mock::ADDR_GAIN, 0, 4).unwrap();
    assert_eq!(f32::from_le_bytes(gain.try_into().unwrap()), 1.0);
    m.write_memory(mock::ADDR_GAIN, 0, &2.5f32.to_le_bytes())
        .unwrap();
    let gain = m.read_memory(mock::ADDR_GAIN, 0, 4).unwrap();
    assert_eq!(f32::from_le_bytes(gain.try_into().unwrap()), 2.5);

    let c1 = u32::from_le_bytes(
        m.read_memory(mock::ADDR_COUNTER, 0, 4)
            .unwrap()
            .try_into()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(60));
    let c2 = u32::from_le_bytes(
        m.read_memory(mock::ADDR_COUNTER, 0, 4)
            .unwrap()
            .try_into()
            .unwrap(),
    );
    assert!(c2 > c1, "counter must advance ({c1} -> {c2})");

    // Out of range address -> ERR_ACCESS_DENIED.
    assert!(matches!(
        m.read_memory(0x1000, 0, 4),
        Err(xcp_proto::XcpError::Slave { code: 0x24, .. })
    ));
    m.disconnect().unwrap();
}

#[test]
fn small_cto_block_transfer_big_endian() {
    let cfg = MockConfig {
        max_cto: 8,
        max_dto: 8,
        big_endian: true,
        timestamps: true,
    };
    let (_srv, mut m) = tcp_master(cfg);
    assert!(m.info.big_endian);
    // 32 byte curve: needs SET_MTA + 5 UPLOADs at MAX_CTO 8.
    let curve = m.read_memory(mock::ADDR_CURVE, 0, 32).unwrap();
    assert_eq!(f32::from_be_bytes(curve[12..16].try_into().unwrap()), 9.0);
    let new: Vec<u8> = (0..8)
        .flat_map(|i| (i as f32 * 1.5).to_be_bytes())
        .collect();
    m.write_memory(mock::ADDR_CURVE, 0, &new).unwrap();
    assert_eq!(m.read_memory(mock::ADDR_CURVE, 0, 32).unwrap(), new);
}

fn run_daq(mut m: XcpMaster, big_endian: bool) {
    let info = m.get_daq_info().unwrap();
    assert!(info.dynamic());
    let events = m.get_daq_events(&info);
    assert_eq!(
        events.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        vec!["10ms", "100ms"]
    );
    assert_eq!(events[0].cycle_seconds(), Some(0.01));

    let signals = vec![
        DaqSignal {
            id: 0,
            addr: mock::ADDR_COUNTER,
            ext: 0,
            size: 4,
            event: 0,
            prescaler: 1,
        },
        DaqSignal {
            id: 1,
            addr: mock::ADDR_SINE,
            ext: 0,
            size: 4,
            event: 0,
            prescaler: 1,
        },
        DaqSignal {
            id: 2,
            addr: mock::ADDR_ARRAY,
            ext: 0,
            size: 16,
            event: 0,
            prescaler: 1,
        },
        DaqSignal {
            id: 3,
            addr: mock::ADDR_RAMP,
            ext: 0,
            size: 2,
            event: 1,
            prescaler: 1,
        },
    ];
    let mut plan =
        DaqPlan::build(&signals, &info, m.info.max_dto as usize, m.info.big_endian).unwrap();
    plan.start(&mut m).unwrap();
    let mut dec = DaqDecoder::new(plan);
    let mut samples = Vec::new();
    let end = Instant::now() + Duration::from_millis(600);
    while Instant::now() < end {
        m.poll(Duration::from_millis(20)).unwrap();
        while let Some((_, p)) = m.pop_dto() {
            dec.decode(&p, &mut samples);
        }
        // Commands must keep working while DAQ is streaming.
        m.read_memory(mock::ADDR_GAIN, 0, 4).unwrap();
    }
    DaqPlan::stop(&mut m).unwrap();
    assert_eq!(dec.unknown_packets, 0);
    assert_eq!(dec.dropped_cycles, 0);

    let u32_of = |d: &[u8]| {
        let a: [u8; 4] = d.try_into().unwrap();
        if big_endian {
            u32::from_be_bytes(a)
        } else {
            u32::from_le_bytes(a)
        }
    };
    let counters: Vec<(f64, u32)> = samples
        .iter()
        .filter(|s| s.id == 0)
        .map(|s| (s.timestamp.unwrap(), u32_of(&s.data)))
        .collect();
    assert!(
        counters.len() >= 30,
        "expected ~60 samples at 10 ms, got {}",
        counters.len()
    );
    for w in counters.windows(2) {
        assert_eq!(w[1].1, w[0].1 + 1, "no sample lost");
        assert!(
            (w[1].0 - w[0].0 - 0.01).abs() < 1e-9,
            "slave timestamps are 10 ms apart"
        );
    }
    let ramps = samples.iter().filter(|s| s.id == 3).count();
    assert!((3..=8).contains(&ramps), "100 ms event: {ramps} samples");
    let arr = samples.iter().find(|s| s.id == 2).unwrap();
    assert_eq!(arr.data.len(), 16);
    assert_eq!(arr.data[1], arr.data[0].wrapping_add(16));
    let sines: Vec<f32> = samples
        .iter()
        .filter(|s| s.id == 1)
        .map(|s| {
            let a: [u8; 4] = s.data.clone().try_into().unwrap();
            if big_endian {
                f32::from_be_bytes(a)
            } else {
                f32::from_le_bytes(a)
            }
        })
        .collect();
    assert!(sines.iter().all(|v| v.abs() <= 1.0001));
    assert!(sines.iter().any(|v| v.abs() > 0.5));
}

#[test]
fn daq_over_tcp() {
    let (_srv, m) = tcp_master(MockConfig::default());
    run_daq(m, false);
}

#[test]
fn daq_small_dto_big_endian_in_memory() {
    // MAX_DTO 8 forces multi-ODT lists and array splitting.
    let cfg = MockConfig {
        max_cto: 8,
        max_dto: 8,
        big_endian: true,
        timestamps: true,
    };
    let mut m = XcpMaster::new(Box::new(MockTransport::new(cfg)));
    m.connect().unwrap();
    run_daq(m, true);
}

#[test]
fn daq_without_timestamps() {
    let cfg = MockConfig {
        timestamps: false,
        ..Default::default()
    };
    let mut m = XcpMaster::new(Box::new(MockTransport::new(cfg)));
    m.connect().unwrap();
    let info = m.get_daq_info().unwrap();
    assert!(!info.timestamp_supported());
    let sig = [DaqSignal {
        id: 7,
        addr: mock::ADDR_RAMP,
        ext: 0,
        size: 2,
        event: 0,
        prescaler: 2,
    }];
    let mut plan = DaqPlan::build(&sig, &info, 64, false).unwrap();
    plan.start(&mut m).unwrap();
    let mut dec = DaqDecoder::new(plan);
    let mut out = Vec::new();
    let end = Instant::now() + Duration::from_millis(300);
    while Instant::now() < end {
        m.poll(Duration::from_millis(20)).unwrap();
        while let Some((_, p)) = m.pop_dto() {
            dec.decode(&p, &mut out);
        }
    }
    assert!(
        out.len() >= 8 && out.len() <= 20,
        "prescaler 2 => ~15 samples, got {}",
        out.len()
    );
    assert!(out.iter().all(|s| s.timestamp.is_none() && s.id == 7));
}
