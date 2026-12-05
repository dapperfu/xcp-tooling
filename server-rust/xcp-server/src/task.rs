//! A server run by two threads, the counterpart of the C server's FreeRTOS
//! port (`xcp_freertos.c`): a command thread reads a byte stream with
//! `LEN | CTR` framing, and an event thread samples the DAQ lists when
//! another thread asks for it. A mutex keeps the two apart.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::frame::{self, Deframer};
use crate::{Transmit, Xcp};

/// How long the command thread waits for bytes before it drops a partial
/// frame.
const IDLE: Duration = Duration::from_millis(100);

struct FrameSender<W> {
    writer: W,
    ctr: u16,
}

impl<W: Write> Transmit for FrameSender<W> {
    fn send(&mut self, packet: &[u8]) {
        let header = frame::header(packet.len() as u16, &mut self.ctr);
        let _ = self
            .writer
            .write_all(&header)
            .and_then(|()| self.writer.write_all(packet));
        let _ = self.writer.flush();
    }
}

struct Inner<S, W> {
    server: S,
    tx: FrameSender<W>,
}

/// A running server (`xcp_freertos_start()`). Dropping it stops the threads
/// after their current wait.
pub struct Service<S, W> {
    inner: Arc<Mutex<Inner<S, W>>>,
    events: Option<Sender<u16>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl<S: Xcp + Send + 'static, W: Write + Send + 'static> Service<S, W> {
    /// Starts the command thread and the event thread.
    ///
    /// `read` waits up to the given time for bytes from the master and
    /// returns how many it stored, 0 for none. `writer` takes the frames to
    /// the master.
    pub fn start(
        server: S,
        mut read: impl FnMut(&mut [u8], Duration) -> usize + Send + 'static,
        writer: W,
    ) -> Self {
        let inner = Arc::new(Mutex::new(Inner {
            server,
            tx: FrameSender { writer, ctr: 0 },
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (events, event_rx) = mpsc::channel::<u16>();

        let command = {
            let (inner, stop) = (inner.clone(), stop.clone());
            thread::spawn(move || {
                let mut deframer = Deframer::<255>::new();
                let mut buf = [0u8; 32];
                while !stop.load(Ordering::Relaxed) {
                    let n = read(&mut buf, IDLE);
                    if n == 0 {
                        deframer.reset(); // idle: drop a partial frame
                        continue;
                    }
                    deframer.feed(&buf[..n], |packet| {
                        let mut g = inner.lock().unwrap_or_else(PoisonError::into_inner);
                        let Inner { server, tx } = &mut *g;
                        if packet.len() <= server.max_cto() {
                            server.command(packet, tx);
                        }
                    });
                }
            })
        };

        let event = {
            let inner = inner.clone();
            thread::spawn(move || {
                // Ends when the Service, which holds the sender, is dropped.
                for channel in event_rx {
                    let mut g = inner.lock().unwrap_or_else(PoisonError::into_inner);
                    let Inner { server, tx } = &mut *g;
                    server.event(channel, tx);
                }
            })
        };

        Self {
            inner,
            events: Some(events),
            stop,
            threads: vec![command, event],
        }
    }

    /// Asks the event thread to sample event channel `channel`; returns at
    /// once (`xcp_freertos_event_from_isr()`).
    pub fn trigger(&self, channel: u16) {
        if let Some(events) = &self.events {
            let _ = events.send(channel);
        }
    }

    /// Samples event channel `channel` in the calling thread (`xcp_event()`
    /// from a task).
    pub fn event(&self, channel: u16) {
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Inner { server, tx } = &mut *g;
        server.event(channel, tx);
    }

    /// Runs `f` on the server, with the lock held.
    pub fn with<R>(&self, f: impl FnOnce(&mut S) -> R) -> R {
        f(&mut self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .server)
    }
}

impl<S, W> Drop for Service<S, W> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.events = None;
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
