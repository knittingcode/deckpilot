//! Whether some app records from a microphone on macOS, from Core Audio's
//! object properties (`AudioObjectGetPropertyData`). Nothing here opens a
//! device or reads audio, and no prompt is shown; but on macOS 27.2
//! `coreaudiod` runs TCC preflight checks (microphone, screen capture)
//! about the reading process, and what it reveals about other processes
//! may depend on them. Whether the agent's own process reads a real
//! recording is an owner check (`docs/calls.md`).
//!
//! 1. **Process objects** (macOS 14.2 and later): the system object's
//!    `kAudioHardwarePropertyProcessObjectList`, and of each process its
//!    `kAudioProcessPropertyIsRunningInput`. Input only, so music playing
//!    is never taken for a recording. The agent's own process is skipped;
//!    no process id or bundle id is kept.
//! 2. **Input devices**, where there are no process objects: each device
//!    with input streams and its `kAudioDevicePropertyDeviceIsRunningSomewhere`,
//!    combined by [`crate::from_devices`] (a device that also plays makes
//!    the answer unknown).
//!
//! The only unsafe code is the two Core Audio calls, each given a buffer
//! of the size it was asked to fill.

#![allow(unsafe_code)]

use std::ffi::c_void;

use deckpilot_calls::FailureCode;
use deckpilot_calls::os_signals::{Signals, SourceError};
use deckpilot_calls::provider::Tri;

use crate::{InputDevice, any_recording, from_devices, microphone};

type AudioObjectId = u32;
type OsStatus = i32;

#[repr(C)]
struct PropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: AudioObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> OsStatus;
    fn AudioObjectGetPropertyData(
        object: AudioObjectId,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> OsStatus;
}

const fn code(c: [u8; 4]) -> u32 {
    u32::from_be_bytes(c)
}

/// `kAudioObjectSystemObject`.
const SYSTEM_OBJECT: AudioObjectId = 1;
const SCOPE_GLOBAL: u32 = code(*b"glob");
const SCOPE_INPUT: u32 = code(*b"inpt");
const SCOPE_OUTPUT: u32 = code(*b"outp");
/// `kAudioHardwarePropertyProcessObjectList` (macOS 14.2).
const PROCESS_OBJECT_LIST: u32 = code(*b"prs#");
/// `kAudioProcessPropertyPID`.
const PROCESS_PID: u32 = code(*b"ppid");
/// `kAudioProcessPropertyIsRunningInput`.
const PROCESS_IS_RUNNING_INPUT: u32 = code(*b"piri");
/// `kAudioHardwarePropertyDevices`.
const DEVICES: u32 = code(*b"dev#");
/// `kAudioDevicePropertyStreams`.
const STREAMS: u32 = code(*b"stm#");
/// `kAudioDevicePropertyDeviceIsRunningSomewhere`.
const IS_RUNNING_SOMEWHERE: u32 = code(*b"gone");

/// Most objects of a list read (a list longer than this is cut: far more
/// processes than any machine has audio clients).
const MAX_OBJECTS: usize = 4096;

fn address(selector: u32, scope: u32) -> PropertyAddress {
    PropertyAddress {
        selector,
        scope,
        // `kAudioObjectPropertyElementMain`.
        element: 0,
    }
}

/// A property that is a list of object ids.
fn object_list(object: AudioObjectId, selector: u32, scope: u32) -> Option<Vec<AudioObjectId>> {
    let address = address(selector, scope);
    let mut size: u32 = 0;
    // SAFETY: `address` and `size` are valid for the call; no qualifier.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            object,
            &raw const address,
            0,
            std::ptr::null(),
            &raw mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let count = (size as usize / size_of::<AudioObjectId>()).min(MAX_OBJECTS);
    let mut ids: Vec<AudioObjectId> = vec![0; count];
    let mut size = u32::try_from(count * size_of::<AudioObjectId>()).ok()?;
    // SAFETY: `ids` holds `size` bytes; Core Audio writes at most `size`
    // bytes and sets `size` to what it wrote.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &raw const address,
            0,
            std::ptr::null(),
            &raw mut size,
            ids.as_mut_ptr().cast(),
        )
    };
    if status != 0 {
        return None;
    }
    ids.truncate(size as usize / size_of::<AudioObjectId>());
    Some(ids)
}

/// A 32-bit property (a `UInt32` flag, a `pid_t`).
fn u32_property(object: AudioObjectId, selector: u32, scope: u32) -> Option<u32> {
    let address = address(selector, scope);
    let mut value: u32 = 0;
    let mut size = u32::try_from(size_of::<u32>()).ok()?;
    // SAFETY: `value` holds the 4 bytes `size` names.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &raw const address,
            0,
            std::ptr::null(),
            &raw mut size,
            (&raw mut value).cast(),
        )
    };
    (status == 0 && size as usize == size_of::<u32>()).then_some(value)
}

/// Whether some process other than this one runs audio input, from the
/// process objects; `None` where there are none (before macOS 14.2). A
/// process whose state cannot be read makes the answer unknown unless
/// another one records: never a guessed "no".
fn from_processes() -> Option<Tri> {
    let processes = object_list(SYSTEM_OBJECT, PROCESS_OBJECT_LIST, SCOPE_GLOBAL)?;
    let own = std::process::id();
    let states = processes.into_iter().filter_map(|process| {
        let pid = u32_property(process, PROCESS_PID, SCOPE_GLOBAL);
        (pid != Some(own)).then(|| {
            u32_property(process, PROCESS_IS_RUNNING_INPUT, SCOPE_GLOBAL)
                .map_or(Tri::Unknown, |running| Tri::Known(running != 0))
        })
    });
    Some(any_recording(states))
}

/// Whether some app records, from the input devices.
fn from_input_devices() -> Option<Tri> {
    let devices = object_list(SYSTEM_OBJECT, DEVICES, SCOPE_GLOBAL)?;
    let inputs: Vec<InputDevice> = devices
        .into_iter()
        .filter(|&device| {
            object_list(device, STREAMS, SCOPE_INPUT).is_some_and(|streams| !streams.is_empty())
        })
        .map(|device| InputDevice {
            has_output: object_list(device, STREAMS, SCOPE_OUTPUT)
                .is_none_or(|streams| !streams.is_empty()),
            // Unreadable: unknown, never a guessed yes or no.
            running: u32_property(device, IS_RUNNING_SOMEWHERE, SCOPE_GLOBAL)
                .map_or(Tri::Unknown, |running| Tri::Known(running != 0)),
        })
        .collect();
    Some(from_devices(&inputs))
}

/// One sample: whether some app records from a microphone now.
pub fn sample_microphone() -> Result<Signals, SourceError> {
    from_processes()
        .or_else(from_input_devices)
        .map(microphone)
        .ok_or_else(|| SourceError(FailureCode::new("core-audio-unavailable")))
}
