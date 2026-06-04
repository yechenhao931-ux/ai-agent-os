use super::CharDevice;
use crate::drivers::bus::virtio::VirtioHal;
use crate::sync::{Condvar, UPIntrFreeCell};
use crate::task::schedule;
use alloc::collections::VecDeque;
use virtio_drivers::{VirtIOConsole, VirtIOHeader};

const VIRTIO_CONSOLE: usize = 0x10003000;

struct VirtIOConsoleInner {
    console: VirtIOConsole<'static, VirtioHal>,
    read_buffer: VecDeque<u8>,
}

pub struct VirtIOConsoleWrapper {
    inner: UPIntrFreeCell<VirtIOConsoleInner>,
    condvar: Condvar,
}

impl VirtIOConsoleWrapper {
    pub fn new() -> Self {
        let console = unsafe {
            VirtIOConsole::<VirtioHal>::new(&mut *(VIRTIO_CONSOLE as *mut VirtIOHeader))
                .expect("can't create virtio-console")
        };
        let inner = VirtIOConsoleInner {
            console,
            read_buffer: VecDeque::new(),
        };
        Self {
            inner: unsafe { UPIntrFreeCell::new(inner) },
            condvar: Condvar::new(),
        }
    }
}

impl CharDevice for VirtIOConsoleWrapper {
    fn init(&self) {
        // VirtIOConsole::new already runs the device init handshake and posts
        // the first rx descriptor, so there is nothing to do here. Kept as a
        // no-op so callers can mirror the NS16550a startup sequence.
    }

    fn read(&self) -> u8 {
        loop {
            let mut inner = self.inner.exclusive_access();
            if let Some(ch) = inner.read_buffer.pop_front() {
                return ch;
            } else {
                let task_cx_ptr = self.condvar.wait_no_sched();
                drop(inner);
                schedule(task_cx_ptr);
            }
        }
    }

    fn write(&self, ch: u8) {
        let mut inner = self.inner.exclusive_access();
        inner.console.send(ch).expect("virtio-console send failed");
    }

    fn handle_irq(&self) {
        let mut count = 0;
        self.inner.exclusive_session(|inner| {
            if !inner.console.ack_interrupt().unwrap_or(false) {
                return;
            }
            // ack_interrupt loaded the next batch into the device's internal
            // buffer; drain it through recv(pop=true) which re-posts the rx
            // descriptor once exhausted.
            while let Ok(Some(ch)) = inner.console.recv(true) {
                inner.read_buffer.push_back(ch);
                count += 1;
            }
        });
        if count > 0 {
            self.condvar.signal();
        }
    }
}
