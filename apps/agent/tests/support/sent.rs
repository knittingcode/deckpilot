//! The mock devices, with every image the agent writes recorded in order:
//! what a key was shown, not only its last state (`MockBackend::frames`)
//! and not what a thread woken by the mock happened to see.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use deckpilot_device::mock::MockBackend;
use deckpilot_device::{
    ControlId, ControlInput, DeviceBackend, DeviceError, DeviceHandle, DeviceId, DiscoveredDevice,
    Frame,
};

/// Every image the agent sent, in order.
pub type Sent = Arc<Mutex<Vec<(ControlId, Frame)>>>;

/// The mock devices, with every image written recorded in [`Sent`]. Pass
/// it to `TestAgent::start_with_backend`.
pub struct Recording {
    pub mock: MockBackend,
    pub sent: Sent,
}

struct RecordingHandle {
    inner: Box<dyn DeviceHandle>,
    sent: Sent,
}

impl DeviceBackend for Recording {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn discover(&mut self) -> Result<Vec<DiscoveredDevice>, DeviceError> {
        self.mock.discover()
    }

    fn open(&mut self, device: &DeviceId) -> Result<Box<dyn DeviceHandle>, DeviceError> {
        Ok(Box::new(RecordingHandle {
            inner: self.mock.open(device)?,
            sent: self.sent.clone(),
        }))
    }
}

impl DeviceHandle for RecordingHandle {
    fn id(&self) -> &DeviceId {
        self.inner.id()
    }

    fn read_input(
        &mut self,
        timeout: Duration,
    ) -> Result<Vec<(ControlId, ControlInput)>, DeviceError> {
        self.inner.read_input(timeout)
    }

    fn set_image(&mut self, control: ControlId, frame: &Frame) -> Result<(), DeviceError> {
        self.sent.lock().unwrap().push((control, frame.clone()));
        self.inner.set_image(control, frame)
    }

    fn clear_image(&mut self, control: ControlId) -> Result<(), DeviceError> {
        self.inner.clear_image(control)
    }

    fn set_brightness(&mut self, percent: u8) -> Result<(), DeviceError> {
        self.inner.set_brightness(percent)
    }

    fn flush(&mut self) -> Result<(), DeviceError> {
        self.inner.flush()
    }
}
