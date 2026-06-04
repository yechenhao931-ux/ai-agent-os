mod ns16550a;
mod virtio_console;

use crate::board::CharDeviceImpl;
use alloc::sync::Arc;
use lazy_static::*;
pub use ns16550a::NS16550a;
pub use virtio_console::VirtIOConsoleWrapper;

pub trait CharDevice {
    fn init(&self);
    fn read(&self) -> u8;
    fn write(&self, ch: u8);
    fn handle_irq(&self);
}

lazy_static! {
    pub static ref UART: Arc<CharDeviceImpl> = Arc::new(CharDeviceImpl::new());
    pub static ref UART2: Arc<VirtIOConsoleWrapper> = Arc::new(VirtIOConsoleWrapper::new());
}
