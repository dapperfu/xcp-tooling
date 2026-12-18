//! XCP on CAN with Linux SocketCAN (`xcp_socketcan.c` of the C server): one
//! packet per classic CAN frame, so the server's `CTO` and `DTO` are 8. The
//! usual identifiers are 0x7E0 for commands and 0x7E1 for responses and DAQ
//! packets.

use std::ffi::CString;
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

use crate::{Transmit, Xcp};

/// The transmit side of [`SocketCan`].
pub struct Sender {
    fd: OwnedFd,
    res_id: u32,
}

impl Transmit for Sender {
    fn send(&mut self, packet: &[u8]) {
        let len = packet.len().min(8);
        // SAFETY: can_frame is plain data; all zeroes is a valid frame.
        let mut frame: libc::can_frame = unsafe { std::mem::zeroed() };
        frame.can_id = self.res_id;
        frame.can_dlc = len as u8;
        frame.data[..len].copy_from_slice(&packet[..len]);
        // SAFETY: writes one frame from a valid object.
        unsafe {
            libc::write(
                self.fd.as_raw_fd(),
                (&raw const frame).cast(),
                size_of::<libc::can_frame>(),
            );
        }
    }
}

/// A raw CAN socket that receives the command identifier.
pub struct SocketCan {
    sender: Sender,
}

impl SocketCan {
    /// Opens interface `ifname` (`can0`, `vcan0`). Frames with standard
    /// identifier `cmd_id` are commands; the server sends on `res_id`
    /// (`xcp_socketcan_init()`).
    pub fn open(ifname: &str, cmd_id: u32, res_id: u32) -> io::Result<Self> {
        let name = CString::new(ifname).map_err(|_| ErrorKind::InvalidInput)?;
        // SAFETY: plain socket calls on values that live through the call.
        unsafe {
            let index = libc::if_nametoindex(name.as_ptr());
            if index == 0 {
                return Err(io::Error::last_os_error());
            }
            let raw = libc::socket(libc::PF_CAN, libc::SOCK_RAW, libc::CAN_RAW);
            if raw < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(raw);
            let mut addr: libc::sockaddr_can = std::mem::zeroed();
            addr.can_family = libc::AF_CAN as libc::sa_family_t;
            addr.can_ifindex = index as libc::c_int;
            if libc::bind(
                raw,
                (&raw const addr).cast(),
                size_of::<libc::sockaddr_can>() as libc::socklen_t,
            ) < 0
            {
                return Err(io::Error::last_os_error());
            }
            let filter = libc::can_filter {
                can_id: cmd_id,
                can_mask: libc::CAN_SFF_MASK,
            };
            libc::setsockopt(
                raw,
                libc::SOL_CAN_RAW,
                libc::CAN_RAW_FILTER,
                (&raw const filter).cast(),
                size_of::<libc::can_filter>() as libc::socklen_t,
            );
            Ok(Self {
                sender: Sender { fd, res_id },
            })
        }
    }

    /// The transmit side, for [`Server::event`](crate::Server::event).
    pub fn sender(&mut self) -> &mut Sender {
        &mut self.sender
    }

    /// Waits up to `timeout` for a command frame and runs it
    /// (`xcp_socketcan_poll()`).
    pub fn poll(&mut self, server: &mut dyn Xcp, timeout: Duration) -> io::Result<()> {
        let fd = self.sender.fd.as_raw_fd();
        let mut p = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout_ms = timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
        // SAFETY: one valid pollfd, then a read into a valid frame.
        unsafe {
            if libc::poll(&mut p, 1, timeout_ms) <= 0 {
                return Ok(());
            }
            let mut frame: libc::can_frame = std::mem::zeroed();
            let n = libc::read(fd, (&raw mut frame).cast(), size_of::<libc::can_frame>());
            if n < 0 {
                let e = io::Error::last_os_error();
                return if e.kind() == ErrorKind::Interrupted {
                    Ok(())
                } else {
                    Err(e)
                };
            }
            if n as usize >= size_of::<libc::can_frame>() && frame.can_dlc > 0 {
                let dlc = (frame.can_dlc as usize).min(8);
                server.command(&frame.data[..dlc], &mut self.sender);
            }
        }
        Ok(())
    }
}
