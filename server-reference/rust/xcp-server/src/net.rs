//! XCP on Ethernet for hosts: TCP and UDP on the same port
//! (`xcp_posix.c` of the C server), and a monotonic clock.
//!
//! A frame is `LEN u16 LE | CTR u16 LE | packet`. The counter of the frames
//! the server sends counts responses and DAQ packets together. One master is
//! served at a time: the newest TCP connection wins, and on UDP only a
//! CONNECT moves the session to another peer.

#![cfg(unix)]

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsRawFd, RawFd};
use std::time::Duration;

use xcp_wire::cmd;

use crate::frame::{self, Deframer};
use crate::{Clock, Transmit, Xcp};

/// Microseconds of the monotonic clock, as the C server's POSIX port.
#[derive(Clone, Copy, Debug, Default)]
pub struct MonotonicClock;

impl Clock for MonotonicClock {
    fn timestamp(&mut self) -> u32 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: ts is a valid timespec.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        (ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000) as u32
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    None,
    Udp,
    Tcp,
}

/// The transmit side of [`Ethernet`]: sends to the master that is connected.
pub struct Sender {
    udp: UdpSocket,
    tcp: Option<TcpStream>,
    active: Link,
    udp_peer: Option<SocketAddr>,
    ctr: u16,
    buf: Vec<u8>,
}

fn wait(fd: RawFd, events: libc::c_short, timeout_ms: i32) -> bool {
    let mut p = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    // SAFETY: one valid pollfd.
    unsafe { libc::poll(&mut p, 1, timeout_ms) > 0 }
}

impl Transmit for Sender {
    fn send(&mut self, packet: &[u8]) {
        self.buf.resize(frame::HEADER + packet.len(), 0);
        frame::frame(&mut self.buf, packet, &mut self.ctr);
        match self.active {
            Link::Udp => {
                if let Some(peer) = self.udp_peer {
                    let _ = self.udp.send_to(&self.buf, peer);
                }
            }
            Link::Tcp => {
                let Some(tcp) = self.tcp.as_mut() else { return };
                let mut rest = &self.buf[..];
                while !rest.is_empty() {
                    match tcp.write(rest) {
                        Ok(n) => rest = &rest[n..],
                        Err(e) if e.kind() == ErrorKind::Interrupted => {}
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            if !wait(tcp.as_raw_fd(), libc::POLLOUT, 100) {
                                return; // the master is not reading: drop
                            }
                        }
                        Err(_) => return,
                    }
                }
            }
            Link::None => {}
        }
    }
}

/// The server's sockets.
pub struct Ethernet {
    listener: TcpListener,
    rx: Deframer<255>,
    sender: Sender,
}

impl Ethernet {
    /// Binds UDP and TCP port `port` on every interface
    /// (`xcp_posix_init()`).
    pub fn bind(port: u16) -> io::Result<Self> {
        let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
        let udp = UdpSocket::bind(addr)?;
        let listener = TcpListener::bind(addr)?;
        udp.set_nonblocking(true)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            rx: Deframer::new(),
            sender: Sender {
                udp,
                tcp: None,
                active: Link::None,
                udp_peer: None,
                ctr: 0,
                buf: Vec::new(),
            },
        })
    }

    /// The transmit side, for [`Server::event`](crate::Server::event).
    pub fn sender(&mut self) -> &mut Sender {
        &mut self.sender
    }

    fn tcp_drop(&mut self, server: &mut dyn Xcp) {
        self.sender.tcp = None;
        if self.sender.active == Link::Tcp {
            self.sender.active = Link::None;
            server.disconnect();
        }
    }

    /// Waits up to `timeout` for a command, a connection or a hang-up, and
    /// handles what is there (`xcp_posix_poll()`).
    pub fn poll(&mut self, server: &mut dyn Xcp, timeout: Duration) -> io::Result<()> {
        let mut fds = [
            libc::pollfd {
                fd: self.sender.udp.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: -1,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        if let Some(tcp) = &self.sender.tcp {
            fds[2].fd = tcp.as_raw_fd();
        }
        let timeout_ms = timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
        // SAFETY: three valid pollfds; a negative fd is ignored.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), 3, timeout_ms) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == ErrorKind::Interrupted {
                Ok(())
            } else {
                Err(e)
            };
        }
        if rc == 0 {
            return Ok(());
        }

        if fds[0].revents & libc::POLLIN != 0 {
            self.poll_udp(server);
        }

        if fds[1].revents & libc::POLLIN != 0 {
            if let Ok((stream, _)) = self.listener.accept() {
                self.tcp_drop(server); // the newest master wins
                let _ = stream.set_nonblocking(true);
                let _ = stream.set_nodelay(true);
                self.sender.tcp = Some(stream);
                self.rx.reset();
            }
        }

        if fds[2].fd >= 0 && fds[2].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            self.poll_tcp(server);
        }
        Ok(())
    }

    fn poll_udp(&mut self, server: &mut dyn Xcp) {
        let max_cto = server.max_cto();
        let mut buf = [0u8; 255 + frame::HEADER + 64];
        let Ok((n, from)) = self
            .sender
            .udp
            .recv_from(&mut buf[..max_cto + frame::HEADER + 64])
        else {
            return;
        };
        // A datagram carries one or more complete frames.
        for packet in frame::datagram(&buf[..n], max_cto) {
            if self.sender.active == Link::Tcp && packet[0] != cmd::CONNECT {
                break; // the TCP session owns the server
            }
            if self.sender.active != Link::Udp || self.sender.udp_peer != Some(from) {
                // Only CONNECT may move the session to a new UDP peer.
                if server.is_connected() && packet[0] != cmd::CONNECT {
                    break;
                }
                self.sender.udp_peer = Some(from);
                self.sender.active = Link::Udp;
            }
            server.command(packet, &mut self.sender);
        }
    }

    fn poll_tcp(&mut self, server: &mut dyn Xcp) {
        let mut buf = [0u8; 512];
        let Some(tcp) = self.sender.tcp.as_mut() else {
            return;
        };
        match tcp.read(&mut buf) {
            Ok(0) => self.tcp_drop(server),
            Ok(n) => {
                if self.sender.active != Link::Tcp {
                    if self.sender.active == Link::Udp {
                        server.disconnect();
                    }
                    self.sender.active = Link::Tcp;
                }
                let max_cto = server.max_cto();
                let sender = &mut self.sender;
                self.rx.feed(&buf[..n], |packet| {
                    if packet.len() <= max_cto {
                        server.command(packet, sender);
                    }
                });
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(_) => self.tcp_drop(server),
        }
    }
}
