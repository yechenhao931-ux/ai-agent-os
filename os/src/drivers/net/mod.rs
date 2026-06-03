use core::any::Any;

use crate::drivers::bus::virtio::VirtioHal;
use crate::sync::UPIntrFreeCell;
use alloc::sync::Arc;
use lazy_static::*;
use virtio_drivers::{VirtIOHeader, VirtIONet};

const VIRTIO8: usize = 0x10004000;

lazy_static! {
    pub static ref NET_DEVICE: Arc<dyn NetDevice> = Arc::new(VirtIONetWrapper::new());
}

pub trait NetDevice: Send + Sync + Any {
    fn transmit(&self, data: &[u8]);
    /// Non-blocking receive. Returns `Some(n)` if a packet was pulled out of
    /// the rx ring, `None` if no packet is currently ready. After this call
    /// the driver has re-posted a fresh rx descriptor when `Some` was
    /// returned, so subsequent calls keep working.
    fn try_receive(&self, buf: &mut [u8]) -> Option<usize>;
    fn can_recv(&self) -> bool;
    /// Acknowledge a pending device-side interrupt. Returns true if there
    /// was actually an interrupt to ack.
    fn ack_interrupt(&self) -> bool;
}

pub struct VirtIONetWrapper(UPIntrFreeCell<VirtIONet<'static, VirtioHal>>);

impl NetDevice for VirtIONetWrapper {
    fn transmit(&self, data: &[u8]) {
        self.0
            .exclusive_access()
            .send(data)
            .expect("can't send data")
    }

    fn try_receive(&self, buf: &mut [u8]) -> Option<usize> {
        self.0
            .exclusive_access()
            .try_recv(buf)
            .expect("virtio-net try_recv failed")
    }

    fn can_recv(&self) -> bool {
        self.0.exclusive_access().can_recv()
    }

    fn ack_interrupt(&self) -> bool {
        self.0.exclusive_access().ack_interrupt()
    }
}

impl VirtIONetWrapper {
    pub fn new() -> Self {
        unsafe {
            let mut virtio = VirtIONet::<VirtioHal>::new(&mut *(VIRTIO8 as *mut VirtIOHeader))
                .expect("can't create net device by virtio");
            // Prime the rx ring so the device actually has a buffer to DMA
            // into when the first packet arrives. Without this, no IRQ ever
            // fires because the device sees no available descriptor.
            let mut scratch = [0u8; 1];
            let _ = virtio.try_recv(&mut scratch);
            VirtIONetWrapper(UPIntrFreeCell::new(virtio))
        }
    }
}
