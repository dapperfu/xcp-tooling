//! Commands and responses: known packets, both byte orders, and that what
//! `encode` writes is what `parse` reads.

use xcp_wire::{
    ByteOrder, Checksum, CommModeInfo, Command, Connect, DaqElement, DaqElements, DaqEventInfo,
    DaqListMode, DaqProcessorInfo, DaqResolutionInfo, ErrorCode, Id, PacketKind, ReplyError,
    Response, Seed, Status, TooShort, encode_error,
};

const ORDERS: [ByteOrder; 2] = [ByteOrder::Little, ByteOrder::Big];

fn encoded(command: &Command, order: ByteOrder) -> Vec<u8> {
    let mut buf = [0u8; 300];
    let n = command
        .encode(order, &mut buf)
        .expect("the buffer is long enough");
    buf[..n].to_vec()
}

#[test]
fn commands_have_the_layouts_of_the_c_server() {
    use ByteOrder::{Big, Little};
    let entry = DaqElement {
        bit: 0xFF,
        size: 2,
        extension: 1,
        address: 0x1234_5678,
    };
    let cases: [(Command, ByteOrder, &[u8]); 16] = [
        (Command::Connect { mode: 0 }, Little, &[0xFF, 0]),
        (Command::Disconnect, Big, &[0xFE]),
        (
            Command::SetMta {
                address: 0x1234_5678,
                extension: 1,
            },
            Little,
            &[0xF6, 0, 0, 1, 0x78, 0x56, 0x34, 0x12],
        ),
        (
            Command::SetMta {
                address: 0x1234_5678,
                extension: 1,
            },
            Big,
            &[0xF6, 0, 0, 1, 0x12, 0x34, 0x56, 0x78],
        ),
        (Command::Upload { count: 4 }, Big, &[0xF5, 4]),
        (
            Command::BuildChecksum { size: 0x100 },
            Big,
            &[0xF3, 0, 0, 0, 0, 0, 1, 0],
        ),
        (
            Command::Download {
                count: 2,
                data: b"XY",
            },
            Little,
            &[0xF0, 2, b'X', b'Y'],
        ),
        (
            Command::ShortDownload {
                count: 1,
                address: 0x10,
                extension: 0,
                data: &[9],
            },
            Little,
            &[0xED, 1, 0, 0, 0x10, 0, 0, 0, 9],
        ),
        (
            Command::ModifyBits {
                shift: 3,
                and_mask: 0x00FF,
                xor_mask: 0x0102,
            },
            Big,
            &[0xEC, 3, 0x00, 0xFF, 0x01, 0x02],
        ),
        (Command::AllocDaq { count: 2 }, Little, &[0xD5, 0, 2, 0]),
        (
            Command::AllocOdt { daq: 1, count: 3 },
            Big,
            &[0xD4, 0, 0, 1, 3],
        ),
        (
            Command::AllocOdtEntry {
                daq: 1,
                odt: 2,
                count: 4,
            },
            Little,
            &[0xD3, 0, 1, 0, 2, 4],
        ),
        (
            Command::SetDaqPtr {
                daq: 0x0102,
                odt: 3,
                entry: 4,
            },
            Big,
            &[0xE2, 0, 1, 2, 3, 4],
        ),
        (
            Command::WriteDaq(entry),
            Little,
            &[0xE1, 0xFF, 2, 1, 0x78, 0x56, 0x34, 0x12],
        ),
        (
            Command::SetDaqListMode {
                mode: 0x10,
                daq: 1,
                event: 2,
                prescaler: 3,
                priority: 4,
            },
            Big,
            &[0xE0, 0x10, 0, 1, 0, 2, 3, 4],
        ),
        (
            Command::StartStopDaqList { mode: 2, daq: 1 },
            Little,
            &[0xDE, 2, 1, 0],
        ),
    ];
    for (command, order, packet) in cases {
        assert_eq!(encoded(&command, order), packet, "{command:?}");
        assert_eq!(Command::parse(packet, order), Ok(command));
        assert_eq!(command.code(), packet[0]);
    }
}

#[test]
fn a_command_needs_the_length_the_c_server_asks() {
    // (code, the shortest packet that is read)
    let need: [(u8, usize); 30] = [
        (0xFF, 2),
        (0xFA, 2),
        (0xF9, 4),
        (0xF8, 3),
        (0xF7, 2),
        (0xF6, 8),
        (0xF5, 2),
        (0xF4, 8),
        (0xF3, 8),
        (0xF0, 2),
        (0xED, 8),
        (0xEC, 6),
        (0xEB, 4),
        (0xE8, 3),
        (0xE7, 4),
        (0xE6, 3),
        (0xE5, 3),
        (0xE4, 5),
        (0xE3, 4),
        (0xE2, 6),
        (0xE1, 8),
        (0xE0, 8),
        (0xDF, 4),
        (0xDE, 4),
        (0xDD, 2),
        (0xD7, 4),
        (0xD5, 4),
        (0xD4, 5),
        (0xD3, 6),
        (0xC7, 2),
    ];
    for code in 0..=255u8 {
        let n = need.iter().find(|(c, _)| *c == code).map_or(1, |&(_, n)| n);
        let packet = [code, 0, 0, 0, 0, 0, 0, 0];
        for len in 1..=8 {
            let parsed = Command::parse(&packet[..len], ByteOrder::Little);
            if len < n {
                assert_eq!(
                    parsed,
                    Err(TooShort { code }),
                    "code {code:02x}, length {len}"
                );
            } else {
                assert_eq!(
                    parsed.map(|c| c.code()),
                    Ok(code),
                    "code {code:02x}, length {len}"
                );
            }
        }
    }
    assert_eq!(
        Command::parse(&[], ByteOrder::Little),
        Err(TooShort { code: 0 })
    );
    assert!(TooShort { code: 0xFF }.is_connect());
    assert!(!TooShort { code: 0xF6 }.is_connect());
}

#[test]
fn cut_off_data_is_reported_with_its_count() {
    let order = ByteOrder::Little;
    // DOWNLOAD of 4 bytes with 2 in the packet, then with 6.
    assert_eq!(
        Command::parse(&[0xF0, 4, 1, 2], order),
        Ok(Command::Download {
            count: 4,
            data: &[1, 2]
        })
    );
    assert_eq!(
        Command::parse(&[0xF0, 4, 1, 2, 3, 4, 5, 6], order),
        Ok(Command::Download {
            count: 4,
            data: &[1, 2, 3, 4]
        })
    );
    // WRITE_DAQ_MULTIPLE of 2 elements with one and a half in the packet.
    let mut packet = vec![0xC7, 2];
    packet.extend(
        DaqElement {
            bit: 0xFF,
            size: 4,
            extension: 0,
            address: 0x1000,
        }
        .encode(order),
    );
    packet.extend([0xFF, 1, 0]);
    let Ok(Command::WriteDaqMultiple { count: 2, elements }) = Command::parse(&packet, order)
    else {
        panic!("not WRITE_DAQ_MULTIPLE");
    };
    assert_eq!(elements.len(), 1);
    assert!(!elements.is_empty());
    assert_eq!(
        elements.iter().collect::<Vec<_>>(),
        [DaqElement {
            bit: 0xFF,
            size: 4,
            extension: 0,
            address: 0x1000
        }]
    );
    // Optional bytes read as 0.
    assert_eq!(
        Command::parse(&[0xEA], order),
        Ok(Command::GetCalPage {
            mode: 0,
            segment: 0
        })
    );
    assert_eq!(
        Command::parse(&[0xD8, 0], order),
        Ok(Command::GetDaqListInfo { daq: 0 })
    );
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 24) as u32
    }
}

#[test]
fn encode_writes_what_parse_reads() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let mut read = 0;
    for round in 0..40_000 {
        let mut packet = [0u8; 40];
        for b in &mut packet {
            *b = rng.next() as u8;
        }
        packet[0] = (round % 256) as u8; // every code
        if rng.next() % 2 == 0 {
            packet[1] = (rng.next() % 6) as u8; // counts that fit
        }
        let len = 1 + (rng.next() as usize % 40);
        for order in ORDERS {
            let Ok(command) = Command::parse(&packet[..len], order) else {
                continue;
            };
            read += 1;
            // The same command again from its own packet ...
            let own = encoded(&command, order);
            assert_eq!(
                Command::parse(&own, order),
                Ok(command),
                "{:02x?}",
                &packet[..len]
            );
            assert_eq!(own[0], command.code());
            // ... and from its packet in the other byte order.
            let other = if order == ByteOrder::Little {
                ByteOrder::Big
            } else {
                ByteOrder::Little
            };
            let swapped = encoded(&command, other);
            assert_eq!(swapped.len(), own.len());
            let again = Command::parse(&swapped, other).unwrap();
            assert_eq!(encoded(&again, order), own, "{command:?}");
        }
    }
    assert!(read > 60_000, "{read} packets read");
}

#[test]
fn encode_refuses_a_buffer_that_is_too_short() {
    let command = Command::SetMta {
        address: 1,
        extension: 0,
    };
    assert_eq!(command.encode(ByteOrder::Little, &mut [0; 7]), None);
    assert_eq!(command.encode(ByteOrder::Little, &mut [0; 8]), Some(8));
    let elements = [DaqElement {
        bit: 0xFF,
        size: 1,
        extension: 0,
        address: 0x0102_0304,
    }
    .encode(ByteOrder::Big)];
    let multiple = Command::WriteDaqMultiple {
        count: 1,
        elements: DaqElements::new(elements.as_flattened(), ByteOrder::Big),
    };
    assert_eq!(multiple.encode(ByteOrder::Little, &mut [0; 8]), None);
    let mut buf = [0u8; 9];
    assert_eq!(multiple.encode(ByteOrder::Little, &mut buf), Some(9));
    assert_eq!(buf, [0xC7, 1, 0xFF, 1, 0, 4, 3, 2, 1]);

    assert_eq!(Response::Ok.encode(ByteOrder::Little, &mut []), None);
    assert_eq!(
        Response::Data(&[1, 2]).encode(ByteOrder::Little, &mut [0; 2]),
        None
    );
}

#[test]
fn responses_have_the_layouts_of_the_c_server() {
    use ByteOrder::{Big, Little};
    let connect = |byte_order| Connect {
        resource: 0x05,
        byte_order,
        comm_mode: 0,
        max_cto: 248,
        max_dto: 1400,
        protocol_version: 1,
        transport_version: 1,
    };
    let cases: [(Command, Response, ByteOrder, &[u8]); 21] = [
        (Command::Disconnect, Response::Ok, Little, &[0xFF]),
        // CONNECT is in the byte order it names, whatever the caller says.
        (
            Command::Connect { mode: 0 },
            Response::Connect(connect(Little)),
            Big,
            &[0xFF, 5, 0, 248, 0x78, 0x05, 1, 1],
        ),
        (
            Command::Connect { mode: 0 },
            Response::Connect(connect(Big)),
            Little,
            &[0xFF, 5, 1, 248, 0x05, 0x78, 1, 1],
        ),
        (
            Command::GetStatus,
            Response::Status(Status {
                session: 0x40,
                protection: 0,
                session_id: 0x0102,
            }),
            Big,
            &[0xFF, 0x40, 0, 0, 1, 2],
        ),
        (
            Command::GetCommModeInfo,
            Response::CommModeInfo(CommModeInfo {
                optional: 1,
                max_bs: 2,
                min_st: 3,
                queue_size: 4,
                driver_version: 0x10,
            }),
            Little,
            &[0xFF, 0, 1, 0, 2, 3, 4, 0x10],
        ),
        (
            Command::GetId { kind: 0 },
            Response::Id(Id { mode: 0, length: 8 }),
            Little,
            &[0xFF, 0, 0, 0, 8, 0, 0, 0],
        ),
        (
            Command::Upload { count: 3 },
            Response::Data(b"abc"),
            Big,
            b"\xffabc",
        ),
        (
            Command::ShortUpload {
                count: 2,
                address: 0,
                extension: 0,
            },
            Response::Data(b"ab"),
            Little,
            b"\xffab",
        ),
        (
            Command::BuildChecksum { size: 4 },
            Response::Checksum(Checksum {
                kind: 1,
                value: 0xAB,
            }),
            Big,
            &[0xFF, 1, 0, 0, 0, 0, 0, 0xAB],
        ),
        (
            Command::GetCalPage {
                mode: 1,
                segment: 0,
            },
            Response::CalPage(2),
            Little,
            &[0xFF, 0, 0, 2],
        ),
        (
            Command::GetSeed {
                mode: 0,
                resource: 1,
            },
            Response::Seed(Seed {
                remaining: 0,
                seed: &[],
            }),
            Little,
            &[0xFF, 0],
        ),
        (
            Command::GetSeed {
                mode: 0,
                resource: 1,
            },
            Response::Seed(Seed {
                remaining: 2,
                seed: &[7, 8],
            }),
            Little,
            &[0xFF, 2, 7, 8],
        ),
        (
            Command::Unlock {
                remaining: 0,
                key: &[],
            },
            Response::Protection(0),
            Little,
            &[0xFF, 0],
        ),
        (
            Command::GetDaqListMode { daq: 0 },
            Response::DaqListMode(DaqListMode {
                mode: 0x50,
                event: 1,
                prescaler: 2,
                priority: 0,
            }),
            Big,
            &[0xFF, 0x50, 0, 0, 0, 1, 2, 0],
        ),
        (
            Command::StartStopDaqList { mode: 2, daq: 1 },
            Response::FirstPid(3),
            Little,
            &[0xFF, 3],
        ),
        (
            Command::GetDaqClock,
            Response::DaqClock(0x0102_0304),
            Little,
            &[0xFF, 0, 0, 0, 4, 3, 2, 1],
        ),
        (
            Command::GetDaqProcessorInfo,
            Response::DaqProcessorInfo(DaqProcessorInfo {
                properties: 0x13,
                max_daq: 2,
                max_event: 3,
                min_daq: 0,
                key: 0,
            }),
            Big,
            &[0xFF, 0x13, 0, 2, 0, 3, 0, 0],
        ),
        (
            Command::GetDaqResolutionInfo,
            Response::DaqResolutionInfo(DaqResolutionInfo {
                granularity_daq: 1,
                max_size_daq: 248,
                granularity_stim: 1,
                max_size_stim: 0,
                timestamp_mode: 0x34,
                timestamp_ticks: 1,
            }),
            Little,
            &[0xFF, 1, 248, 1, 0, 0x34, 1, 0],
        ),
        (
            Command::GetDaqEventInfo { event: 0 },
            Response::DaqEventInfo(DaqEventInfo {
                properties: 4,
                max_daq_list: 0xFF,
                name_length: 4,
                cycle: 10,
                unit: 6,
                priority: 0,
            }),
            Big,
            &[0xFF, 4, 0xFF, 4, 10, 6, 0],
        ),
        (
            Command::GetPagProcessorInfo,
            Response::PagProcessorInfo {
                max_segment: 1,
                properties: 0,
            },
            Little,
            &[0xFF, 1, 0],
        ),
        (
            Command::ReadDaq,
            Response::DaqEntry(DaqElement {
                bit: 0xFF,
                size: 4,
                extension: 0,
                address: 0x1000,
            }),
            Big,
            &[0xFF, 0xFF, 4, 0, 0, 0, 0x10, 0],
        ),
    ];
    for (command, response, order, packet) in cases {
        let mut buf = [0xAAu8; 16];
        let n = response.encode(order, &mut buf).unwrap();
        assert_eq!(&buf[..n], packet, "{response:?}");
        assert_eq!(n, response.len());
        assert!(!response.is_empty());
        assert_eq!(Response::parse(&command, packet, order), Ok(response));
        // One byte less is not the response.
        if n > 1 && !matches!(response, Response::Seed(_)) {
            assert_eq!(
                Response::parse(&command, &packet[..n - 1], order),
                Err(ReplyError::TooShort)
            );
        }
    }
    // GET_PAGE_INFO, and a response that is not modelled.
    let page = Response::PageInfo {
        properties: 1,
        init_segment: 2,
    };
    assert_eq!(
        Response::parse(
            &Command::GetPageInfo {
                segment: 0,
                page: 0
            },
            &[0xFF, 1, 2],
            Little
        ),
        Ok(page)
    );
    assert_eq!(
        Response::parse(&Command::GetSegmentMode { segment: 0 }, &[0xFF, 0], Little),
        Ok(Response::Data(&[0]))
    );
}

#[test]
fn what_is_not_a_positive_response() {
    let ask = Command::Upload { count: 1 };
    let mut buf = [0u8; 2];
    assert_eq!(encode_error(ErrorCode::AccessDenied, &mut buf), Some(2));
    assert_eq!(buf, [0xFE, 0x24]);
    assert_eq!(encode_error(ErrorCode::AccessDenied, &mut [0]), None);
    assert_eq!(
        Response::parse(&ask, &buf, ByteOrder::Little),
        Err(ReplyError::Negative(0x24))
    );
    assert_eq!(
        Response::parse(&ask, &[0xFE], ByteOrder::Little),
        Err(ReplyError::TooShort)
    );
    assert_eq!(
        Response::parse(&ask, &[], ByteOrder::Little),
        Err(ReplyError::TooShort)
    );
    assert_eq!(
        Response::parse(&ask, &[0xFD, 0], ByteOrder::Little),
        Err(ReplyError::NotAResponse)
    );
    assert_eq!(
        Response::parse(&ask, &[3, 1, 2], ByteOrder::Little),
        Err(ReplyError::NotAResponse)
    );

    assert_eq!(PacketKind::of(0xFF), PacketKind::Response);
    assert_eq!(PacketKind::of(0xFE), PacketKind::Error);
    assert_eq!(PacketKind::of(0xFD), PacketKind::Event);
    assert_eq!(PacketKind::of(0xFC), PacketKind::Service);
    assert_eq!(PacketKind::of(0xFB), PacketKind::Daq(0xFB));

    for code in 0..=255u8 {
        if let Some(error) = ErrorCode::from_code(code) {
            assert_eq!(error.code(), code);
        }
    }
    assert_eq!(ErrorCode::from_code(0x24), Some(ErrorCode::AccessDenied));
    assert_eq!(ErrorCode::from_code(0x34), None);
    assert_eq!(ErrorCode::OutOfRange.name(), "ERR_OUT_OF_RANGE");
}

#[test]
fn byte_order() {
    assert_eq!(ByteOrder::Little.u16([1, 2]), 0x0201);
    assert_eq!(ByteOrder::Big.u16([1, 2]), 0x0102);
    assert_eq!(ByteOrder::Little.u32([1, 2, 3, 4]), 0x0403_0201);
    assert_eq!(ByteOrder::Big.u32([1, 2, 3, 4]), 0x0102_0304);
    assert_eq!(ByteOrder::Little.bytes16(0x0102), [2, 1]);
    assert_eq!(ByteOrder::Big.bytes32(0x0102_0304), [1, 2, 3, 4]);
    assert_eq!(
        ByteOrder::NATIVE.u32(0x0102_0304u32.to_ne_bytes()),
        0x0102_0304
    );
}
