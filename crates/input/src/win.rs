#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread::JoinHandle;

use bms_model::{TimeSource, TimeUs};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Get_Device_Interface_PropertyW, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidP_GetButtonCaps,
    HidP_GetCaps, HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps, HidP_Input,
    PHIDP_PREPARSED_DATA,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPKEY_Device_InstanceId, DEVPROPTYPE,
};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, INFINITE,
    SetEvent, SetWaitableTimer, TIMER_ALL_ACCESS,
};
use windows::Win32::UI::Input::{
    GetRawInputBuffer, GetRawInputData, GetRawInputDeviceInfoW, GetRawInputDeviceList,
    GetRegisteredRawInputDevices, HRAWINPUT, RAWHID, RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICELIST,
    RAWINPUTHEADER, RAWKEYBOARD, RID_DEVICE_INFO, RID_DEVICE_INFO_HID, RID_INPUT, RIDEV_DEVNOTIFY,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIDI_DEVICEINFO, RIDI_DEVICENAME, RIDI_PREPARSEDDATA,
    RIM_TYPEHID, RIM_TYPEKEYBOARD, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GIDC_ARRIVAL, GIDC_REMOVAL,
    HWND_MESSAGE, MSG, MSG_WAIT_FOR_MULTIPLE_OBJECTS_EX_FLAGS, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, PM_NOREMOVE, PM_QS_SENDMESSAGE, PM_REMOVE, PeekMessageW,
    QS_RAWINPUT, QUEUE_STATUS_FLAGS, RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1, RIM_INPUTSINK,
    RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT, WM_INPUT_DEVICE_CHANGE, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

use crate::WakeReport;
use crate::cadence::{self, Boundary, Cadence, Driven, Phase, Wait, WaitFailed, Waiter, Woken};
use crate::capture::Capture;
use crate::gate::DeviceId;
use crate::hid::{
    AXIS_USAGES, AxisCap, ButtonGroup, CollectionSlot, DESKTOP_PAGE, Group, HidDevice, HidLayout,
    HidReport, MAX_AXES, MAX_REPORT_BYTES, MAX_REPORT_IDS, Placement, axis_cap, axis_control,
    axis_value, group_device, in_collection, place_collection, read_report, remove_collection,
    until_nul,
};
use crate::raw;
use crate::sources::{DeviceKind, SourceSet};
use crate::time::{QpcFrequency, qpc_to_us};

const _: () = {
    assert!(size_of::<RAWINPUTHEADER>() == raw::HEADER_SIZE);
    assert!(offset_of!(RAWINPUTHEADER, dwType) == 0);
    assert!(offset_of!(RAWINPUTHEADER, dwSize) == 4);
    assert!(offset_of!(RAWINPUTHEADER, hDevice) == 8);
    assert!(offset_of!(RAWINPUTHEADER, wParam) == 8 + size_of::<usize>());
    assert!(offset_of!(RAWINPUT, data) == raw::HEADER_SIZE);
    assert!(size_of::<RAWKEYBOARD>() == raw::KEYBOARD_SIZE);
    assert!(offset_of!(RAWKEYBOARD, MakeCode) == 0);
    assert!(offset_of!(RAWKEYBOARD, Flags) == 2);
    assert!(offset_of!(RAWKEYBOARD, VKey) == 6);
    assert!(RIM_TYPEKEYBOARD.0 == raw::RIM_TYPEKEYBOARD);
    assert!(RIM_TYPEHID.0 == raw::RIM_TYPEHID);
    assert!(offset_of!(RAWHID, dwSizeHid) == 0);
    assert!(offset_of!(RAWHID, dwCount) == 4);
    assert!(offset_of!(RAWHID, bRawData) == raw::HID_HEADER_SIZE);
    assert!(RIM_INPUTSINK as usize == raw::RIM_INPUTSINK);
    assert!(RI_KEY_BREAK as u16 == raw::RI_KEY_BREAK);
    assert!(RI_KEY_E0 as u16 == raw::RI_KEY_E0);
    assert!(RI_KEY_E1 as u16 == raw::RI_KEY_E1);
};

#[derive(Debug, thiserror::Error)]
pub enum InputError {
    #[error("{call} failed")]
    Os {
        call: &'static str,
        #[source]
        error: windows::core::Error,
    },
    #[error("spawning the input thread failed")]
    Spawn(#[source] std::io::Error),
    #[error("the input thread panicked")]
    Panicked,
    #[error("the input thread cannot join itself")]
    StopFromWorker,
}

impl InputError {
    const fn os(call: &'static str, error: windows::core::Error) -> Self {
        Self::Os { call, error }
    }
}

fn read_qpc() -> i64 {
    let mut ticks = 0;
    // SAFETY: writes one i64.
    let read = unsafe { QueryPerformanceCounter(&mut ticks) };
    #[expect(
        clippy::expect_used,
        reason = "QueryPerformanceCounter cannot fail on Windows XP and later"
    )]
    read.expect("QueryPerformanceCounter");
    ticks
}

#[expect(
    clippy::expect_used,
    reason = "QueryPerformanceFrequency cannot fail and gives a positive frequency on Windows XP and later"
)]
fn qpc_frequency() -> QpcFrequency {
    static FREQUENCY: OnceLock<QpcFrequency> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut hz = 0;
        // SAFETY: writes one i64.
        let read = unsafe { QueryPerformanceFrequency(&mut hz) };
        read.expect("QueryPerformanceFrequency");
        QpcFrequency::new(hz).expect("the QPC frequency is positive")
    })
}

#[derive(Clone, Copy, Debug)]
pub struct QpcClock {
    origin: i64,
    frequency: QpcFrequency,
    #[cfg(feature = "dev-tools")]
    hold: Option<&'static ClockHold>,
}

impl QpcClock {
    #[must_use]
    pub fn start() -> Self {
        Self {
            origin: read_qpc(),
            frequency: qpc_frequency(),
            #[cfg(feature = "dev-tools")]
            hold: None,
        }
    }

    #[must_use]
    pub const fn frequency(&self) -> QpcFrequency {
        self.frequency
    }

    #[must_use]
    pub const fn origin(&self) -> i64 {
        self.origin
    }

    #[must_use]
    pub fn from_qpc(&self, ticks: i64) -> TimeUs {
        qpc_to_us(ticks, self.origin, self.frequency)
    }
}

impl TimeSource for QpcClock {
    fn now(&self) -> TimeUs {
        let now = qpc_to_us(read_qpc(), self.origin, self.frequency);
        #[cfg(feature = "dev-tools")]
        if let Some(hold) = self.hold {
            return hold.read(now);
        }
        now
    }
}

#[cfg(feature = "dev-tools")]
#[derive(Debug)]
pub struct ClockHold {
    state: std::sync::Mutex<HoldState>,
    #[cfg(test)]
    gate: ReadGate,
}

#[cfg(feature = "dev-tools")]
#[derive(Debug, Default)]
struct HoldState {
    held: Option<i64>,
    behind: i64,
    last: i64,
}

#[cfg(feature = "dev-tools")]
impl HoldState {
    fn at(&self, real: TimeUs) -> i64 {
        match self.held {
            Some(held) => held,
            None => real.0.saturating_sub(self.behind).max(self.last),
        }
    }
}

#[cfg(feature = "dev-tools")]
impl ClockHold {
    fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(HoldState::default()),
            #[cfg(test)]
            gate: ReadGate::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HoldState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn read(&self, real: TimeUs) -> TimeUs {
        #[cfg(test)]
        self.gate.pass();
        let mut s = self.lock();
        let t = s.at(real);
        s.last = t;
        TimeUs(t)
    }

    fn hold(&self, real: TimeUs) -> TimeUs {
        let mut s = self.lock();
        let t = s.at(real);
        s.held = Some(t);
        s.last = t;
        TimeUs(t)
    }

    fn set(&self, t: TimeUs) {
        let mut s = self.lock();
        assert!(s.held.is_some(), "the clock runs");
        let last = s.last;
        assert!(
            t.0 >= last,
            "the clock moved back from {last} to {} µs",
            t.0
        );
        s.held = Some(t.0);
        s.last = t.0;
    }

    fn run(&self, real: TimeUs) {
        let mut s = self.lock();
        if let Some(held) = s.held.take() {
            s.behind = real.0.saturating_sub(held);
        }
    }
}

#[cfg(all(feature = "dev-tools", test))]
#[derive(Debug)]
struct ReadGate {
    armed: AtomicBool,
    parked: std::sync::Barrier,
    release: std::sync::Barrier,
}

#[cfg(all(feature = "dev-tools", test))]
impl Default for ReadGate {
    fn default() -> Self {
        Self {
            armed: AtomicBool::new(false),
            parked: std::sync::Barrier::new(2),
            release: std::sync::Barrier::new(2),
        }
    }
}

#[cfg(all(feature = "dev-tools", test))]
impl ReadGate {
    fn pass(&self) {
        if self.armed.swap(false, Ordering::SeqCst) {
            self.parked.wait();
            self.release.wait();
        }
    }
}

#[cfg(feature = "dev-tools")]
impl QpcClock {
    #[must_use]
    pub fn holdable() -> Self {
        Self {
            hold: Some(Box::leak(Box::new(ClockHold::new()))),
            ..Self::start()
        }
    }

    fn real(&self) -> TimeUs {
        qpc_to_us(read_qpc(), self.origin, self.frequency)
    }

    #[expect(clippy::expect_used, reason = "a test's misuse")]
    pub fn hold(&self) -> TimeUs {
        self.hold.expect("a holdable clock").hold(self.real())
    }

    #[expect(clippy::expect_used, reason = "a test's misuse")]
    pub fn set(&self, t: TimeUs) {
        self.hold.expect("a holdable clock").set(t);
    }

    #[expect(clippy::expect_used, reason = "a test's misuse")]
    pub fn run(&self) {
        self.hold.expect("a holdable clock").run(self.real());
    }
}

struct Timer(HANDLE);

impl Timer {
    fn new() -> Result<Self, InputError> {
        // SAFETY: plain timer creation; the handle is owned by the value.
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .map_err(|e| InputError::os("CreateWaitableTimerExW", e))?;
        Ok(Self(handle))
    }

    // Setting the timer clears a signal left from before.
    fn set(&self, left_us: i64) -> windows::core::Result<()> {
        // Relative due time in 100 ns units.
        let due = -left_us.saturating_mul(10);
        // SAFETY: a valid timer handle and no completion routine.
        unsafe { SetWaitableTimer(self.0, &due, 0, None, None, false) }
    }
}

#[derive(Debug)]
struct Event(HANDLE);

// SAFETY: an event handle may be signaled, waited on and closed from any
// thread; it is closed once, when the last owner drops it.
unsafe impl Send for Event {}
// SAFETY: as above; `SetEvent` and waits need no exclusive access.
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Clone, Debug)]
pub struct Waker(Arc<Event>);

impl Waker {
    pub fn new() -> Result<Self, InputError> {
        // SAFETY: an unnamed auto-reset event, owned by the value.
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map_err(|e| InputError::os("CreateEventW", e))?;
        Ok(Self(Arc::new(Event(handle))))
    }

    pub fn wake(&self) {
        // SAFETY: a valid event handle. It fails only for an invalid one.
        let _ = unsafe { SetEvent(self.0.0) };
    }

    fn handle(&self) -> HANDLE {
        self.0.0
    }
}

struct OsWaiter<'a> {
    clock: QpcClock,
    timer: &'a Timer,
    event: HANDLE,
    failed: Option<(&'static str, windows::core::Error)>,
}

impl Waiter for OsWaiter<'_> {
    fn wait(&mut self, wait: Wait) -> Result<Woken, WaitFailed> {
        let handles = [self.event, self.timer.0];
        let mut count = 1;
        if let Some(deadline) = wait.deadline {
            let left = deadline.0.saturating_sub(self.clock.now().0);
            if left <= 0 {
                return Ok(Woken::Timer);
            }
            if let Err(e) = self.timer.set(left) {
                self.failed = Some(("SetWaitableTimer", e));
                return Err(WaitFailed);
            }
            count = 2;
        }
        let (mask, flags) = if wait.input {
            (QS_RAWINPUT, MWMO_INPUTAVAILABLE)
        } else {
            (
                QUEUE_STATUS_FLAGS(0),
                MSG_WAIT_FOR_MULTIPLE_OBJECTS_EX_FLAGS(0),
            )
        };
        // QS_RAWINPUT also covers WM_INPUT_DEVICE_CHANGE, and MWMO_INPUTAVAILABLE also wakes for
        // input already seen but not yet read.
        // SAFETY: valid handles that outlive the call.
        let woke =
            unsafe { MsgWaitForMultipleObjectsEx(handles.get(..count), INFINITE, mask, flags) };
        let index = woke.0.wrapping_sub(WAIT_OBJECT_0.0);
        match cadence::classify(index, count as u32, wait.input) {
            Ok(Woken::Queue) => {
                // Messages sent to this thread are handled by peeking;
                // nothing is removed, so held Raw Input stays queued.
                let mut msg = MSG::default();
                // SAFETY: peeking this thread's own messages.
                let _ =
                    unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE) };
                Ok(Woken::Queue)
            }
            Ok(woken) => Ok(woken),
            Err(WaitFailed) => {
                self.failed = Some((
                    "MsgWaitForMultipleObjectsEx",
                    windows::core::Error::from_thread(),
                ));
                Err(WaitFailed)
            }
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct Mmcss(HANDLE);

impl Mmcss {
    fn games() -> Option<Self> {
        let mut task_index = 0;
        // SAFETY: a static task name and one u32 written.
        unsafe { AvSetMmThreadCharacteristicsW(w!("Games"), &mut task_index) }
            .ok()
            .map(Self)
    }
}

impl Drop for Mmcss {
    fn drop(&mut self) {
        // SAFETY: the handle came from AvSetMmThreadCharacteristicsW on this
        // thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

unsafe extern "system" fn receiver_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: forwarding the arguments the system passed.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn device_id(handle: HANDLE) -> DeviceId {
    DeviceId(handle.0 as usize as u64)
}

const ONE_WORDS: usize = (raw::HEADER_SIZE + raw::HID_HEADER_SIZE + MAX_REPORT_BYTES).div_ceil(8);
const MANY_WORDS: usize = 8192;
const HEADER_BYTES: u32 = raw::HEADER_SIZE as u32;
const MIN_PACKET_BYTES: usize = {
    let hid = raw::HID_HEADER_SIZE + 1;
    let body = if raw::KEYBOARD_SIZE < hid {
        raw::KEYBOARD_SIZE
    } else {
        hid
    };
    (raw::HEADER_SIZE + body).next_multiple_of(8)
};

fn as_bytes(words: &[u64]) -> &[u8] {
    // SAFETY: any u64 is valid as 8 bytes, and the length is in bytes.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), words.len() * 8) }
}

const USAGES: [u16; 3] = [0x06, 0x04, 0x05];

const fn is_controller(page: u16, usage: u16) -> bool {
    page == DESKTOP_PAGE && (usage == 0x04 || usage == 0x05)
}

const MAX_CONTROLLERS: usize = 8;
const PREPARSED_WORDS: usize = 4096;
const MAX_CAPS: usize = 64;
const USAGE_LIST: usize = 256;
const PATH_CHARS: usize = 1024;
// Windows gives this container to the devices it enumerates itself: it groups nothing.
const NO_CONTAINER: u128 = 0x0000_0000_0000_0000_ffff_ffff_ffff_ffff;

#[derive(Clone, Copy, Debug, Default)]
struct AxisRead {
    page: u16,
    usage: u16,
    bits: u16,
    signed: bool,
    min: i32,
    max: i32,
}

#[derive(Debug)]
struct Controller {
    handle: Option<isize>,
    group: Option<Group>,
    collection: u8,
    usage: (u16, u16),
    report_ids: bool,
    preparsed: Box<[u64]>,
    reads: [AxisRead; MAX_AXES],
    state: HidDevice,
}

impl CollectionSlot for Controller {
    fn key(&self) -> Option<u64> {
        self.handle.map(|h| h as u64)
    }

    fn state(&self) -> &HidDevice {
        &self.state
    }

    fn free(&mut self) {
        self.handle = None;
        self.group = None;
        self.state = HidDevice::new(DeviceId(0), &EMPTY_LAYOUT);
    }
}

const EMPTY_LAYOUT: HidLayout<'static> = HidLayout {
    collection: 0,
    axes: &[],
    buttons: &[],
};

impl Controller {
    fn data(&self) -> PHIDP_PREPARSED_DATA {
        PHIDP_PREPARSED_DATA(self.preparsed.as_ptr() as isize)
    }
}

#[derive(Debug)]
struct Controllers {
    slots: Vec<Controller>,
    usages: Box<[u16]>,
    report: Box<[u8]>,
    path: Box<[u16]>,
    instance: Box<[u16]>,
}

impl Controllers {
    fn new() -> Self {
        let empty = HidLayout {
            collection: 0,
            axes: &[],
            buttons: &[],
        };
        Self {
            slots: (0..MAX_CONTROLLERS)
                .map(|_| Controller {
                    handle: None,
                    group: None,
                    collection: 0,
                    usage: (0, 0),
                    report_ids: false,
                    preparsed: vec![0; PREPARSED_WORDS].into_boxed_slice(),
                    reads: [AxisRead::default(); MAX_AXES],
                    state: HidDevice::new(DeviceId(0), &empty),
                })
                .collect(),
            usages: vec![0; USAGE_LIST].into_boxed_slice(),
            report: vec![0; MAX_REPORT_BYTES].into_boxed_slice(),
            path: vec![0; PATH_CHARS].into_boxed_slice(),
            instance: vec![0; PATH_CHARS].into_boxed_slice(),
        }
    }

    fn connect(&mut self, handle: HANDLE, sources: &mut SourceSet) {
        let key = handle.0 as isize;
        if self.slots.iter().any(|s| s.handle == Some(key)) {
            return;
        }
        let len = read_path(handle, &mut self.path).map(<[u16]>::len);
        let container = len
            .and_then(|_| container_of(&self.path, &mut self.instance))
            .filter(|&c| c != NO_CONTAINER);
        let ids = hid_info(handle).and_then(|hid| {
            Some((
                u16::try_from(hid.dwVendorId).ok()?,
                u16::try_from(hid.dwProductId).ok()?,
            ))
        });
        let Placement {
            group,
            collection,
            product,
        } = place_collection(
            len.and_then(|n| self.path.get(..n)),
            container,
            ids,
            self.slots
                .iter()
                .filter(|s| s.handle.is_some())
                .map(|s| (s.group, s.collection)),
        );
        let Some(slot) = self.slots.iter_mut().find(|s| s.handle.is_none()) else {
            sources.connect_unread(device_id(handle), DeviceKind::Controller);
            return;
        };
        let mut size = (slot.preparsed.len() * 8) as u32;
        // SAFETY: `preparsed` holds `size` bytes.
        let got = unsafe {
            GetRawInputDeviceInfoW(
                Some(handle),
                RIDI_PREPARSEDDATA,
                Some(slot.preparsed.as_mut_ptr().cast::<c_void>()),
                &mut size,
            )
        };
        if got == 0 || got == u32::MAX {
            sources.connect_unread(device_id(handle), DeviceKind::Controller);
            return;
        }
        let mut caps = [AxisCap {
            control: eval::ControlId(0),
            relative: false,
            wrap: 0,
            min: 0,
            max: 0,
            bits: 0,
            signed: false,
        }; MAX_AXES];
        let mut groups = [ButtonGroup {
            report_id: 0,
            buttons: 0,
        }; MAX_REPORT_IDS];
        let data = slot.data();
        let (n_axes, axis_ids) = read_axes(data, collection, &mut slot.reads, &mut caps);
        let (n_groups, button_ids) = read_buttons(data, &mut groups);
        let device = group.map_or(device_id(handle), group_device);
        sources.forget_unread(device_id(handle));
        sources.connect(device, DeviceKind::Controller);
        if let Some(product) = product {
            sources.set_product(device, product);
        }
        #[expect(
            clippy::indexing_slicing,
            reason = "`read_axes` returns at most MAX_AXES, the table's length"
        )]
        let kept = sources.add_axes(device, &caps[..n_axes]);
        let mut n = 0;
        #[expect(
            clippy::indexing_slicing,
            reason = "`read_axes` returns at most MAX_AXES, the length of these tables, and `n` stays at most `i`"
        )]
        for i in 0..n_axes {
            if kept[i] {
                caps[n] = caps[i];
                slot.reads[n] = slot.reads[i];
                n += 1;
            }
        }
        slot.handle = Some(key);
        slot.group = group;
        slot.collection = collection;
        slot.usage = hid_usage(handle).unwrap_or((0, 0));
        slot.report_ids = axis_ids || button_ids;
        #[expect(
            clippy::indexing_slicing,
            reason = "`n` is at most `n_axes`, and `read_buttons` returns at most MAX_REPORT_IDS, the tables' lengths"
        )]
        {
            slot.state = HidDevice::new(
                device,
                &HidLayout {
                    collection,
                    axes: &caps[..n],
                    buttons: &groups[..n_groups],
                },
            )
            .with_product(product);
        }
    }

    fn disconnect(&mut self, handle: HANDLE, sources: &mut SourceSet) -> bool {
        remove_collection(&mut self.slots, handle.0 as isize as u64, sources)
    }

    fn deliver(&mut self, block: &raw::HidBlock<'_>, capture: &Capture, sources: &mut SourceSet) {
        let key = block.device.0 as isize;
        let Some(slot) = self.slots.iter_mut().find(|s| s.handle == Some(key)) else {
            return;
        };
        let data = slot.data();
        for bytes in block.reports() {
            let Some(report) = read_report(bytes, &mut self.report, sources) else {
                continue;
            };
            let id = if slot.report_ids {
                report.first().copied().unwrap_or(0)
            } else {
                0
            };
            let mut len = self.usages.len() as u32;
            // SAFETY: `usages` holds `len` entries; the report and the
            // preparsed data are the device's.
            let status = unsafe {
                HidP_GetUsages(
                    HidP_Input,
                    crate::hid::BUTTON_PAGE,
                    None,
                    self.usages.as_mut_ptr(),
                    &mut len,
                    data,
                    report,
                )
            };
            let buttons = (status == HIDP_STATUS_SUCCESS)
                .then(|| self.usages.get(..len as usize))
                .flatten();
            let mut values = [None; MAX_AXES];
            let axes = slot.state.axes().len();
            for (value, read) in values.iter_mut().zip(&slot.reads).take(axes) {
                let mut raw_value = 0;
                // SAFETY: one u32 written; the report and the preparsed
                // data are the device's.
                let status = unsafe {
                    HidP_GetUsageValue(
                        HidP_Input,
                        read.page,
                        None,
                        read.usage,
                        &mut raw_value,
                        data,
                        report,
                    )
                };
                if status == HIDP_STATUS_SUCCESS {
                    *value = Some(axis_value(raw_value, read.bits, read.signed));
                }
            }
            #[expect(
                clippy::indexing_slicing,
                reason = "the state's axes are at most MAX_AXES, the length of `values`"
            )]
            let report = HidReport {
                id,
                buttons,
                axes: &values[..axes],
            };
            slot.state
                .report(&report, block.background, capture, sources);
        }
    }
}

fn read_path(handle: HANDLE, buf: &mut [u16]) -> Option<&[u16]> {
    let mut chars = buf.len() as u32;
    // SAFETY: `buf` holds `chars` characters.
    let got = unsafe {
        GetRawInputDeviceInfoW(
            Some(handle),
            RIDI_DEVICENAME,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            &mut chars,
        )
    };
    if got == 0 || got == u32::MAX {
        return None;
    }
    until_nul(buf)
}

fn container_of(path: &[u16], instance: &mut [u16]) -> Option<u128> {
    let mut kind = DEVPROPTYPE(0);
    let mut bytes = (instance.len() * 2) as u32;
    // SAFETY: `path` is nul-terminated; `instance` holds `bytes` bytes.
    let found = unsafe {
        CM_Get_Device_Interface_PropertyW(
            PCWSTR(path.as_ptr()),
            &DEVPKEY_Device_InstanceId,
            &mut kind,
            Some(instance.as_mut_ptr().cast::<u8>()),
            &mut bytes,
            0,
        )
    };
    if found != CR_SUCCESS {
        return None;
    }
    let mut node = 0;
    // SAFETY: `instance` now holds a nul-terminated instance id.
    let located = unsafe {
        CM_Locate_DevNodeW(
            &mut node,
            PCWSTR(instance.as_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        )
    };
    if located != CR_SUCCESS {
        return None;
    }
    let mut guid = windows::core::GUID::zeroed();
    let mut bytes = size_of::<windows::core::GUID>() as u32;
    // SAFETY: `guid` holds `bytes` bytes.
    let read = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_ContainerId,
            &mut kind,
            Some((&raw mut guid).cast::<u8>()),
            &mut bytes,
            0,
        )
    };
    (read == CR_SUCCESS).then(|| guid.to_u128())
}

fn read_axes(
    data: PHIDP_PREPARSED_DATA,
    collection: u8,
    reads: &mut [AxisRead; MAX_AXES],
    caps: &mut [AxisCap; MAX_AXES],
) -> (usize, bool) {
    let mut info = HIDP_CAPS::default();
    // SAFETY: the preparsed data was filled by the system; one struct
    // written.
    if unsafe { HidP_GetCaps(data, &mut info) } != HIDP_STATUS_SUCCESS {
        return (0, false);
    }
    let mut values = [HIDP_VALUE_CAPS::default(); MAX_CAPS];
    let mut len = info.NumberInputValueCaps.min(MAX_CAPS as u16);
    // SAFETY: `values` holds `len` entries.
    let status = unsafe { HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut len, data) };
    if status != HIDP_STATUS_SUCCESS {
        return (0, false);
    }
    #[expect(
        clippy::indexing_slicing,
        reason = "`len` starts at most MAX_CAPS, the table's length, and the call only lowers it"
    )]
    let values = &values[..usize::from(len)];
    let ids = values.iter().any(|v| v.ReportID != 0);
    let mut n = 0;
    for v in values {
        if v.UsagePage != DESKTOP_PAGE {
            continue;
        }
        // SAFETY: the union holds the variant `IsRange` names.
        let (min, max) = unsafe {
            if v.IsRange {
                (v.Anonymous.Range.UsageMin, v.Anonymous.Range.UsageMax)
            } else {
                (v.Anonymous.NotRange.Usage, v.Anonymous.NotRange.Usage)
            }
        };
        let axes = min.max(*AXIS_USAGES.start())..=max.min(*AXIS_USAGES.end());
        for usage in axes {
            let control = in_collection(axis_control(v.UsagePage, usage), collection);
            let Some(cap) = axis_cap(control, v.IsAbsolute, v.LogicalMin, v.LogicalMax, v.BitSize)
            else {
                continue;
            };
            if n == MAX_AXES || caps.iter().take(n).any(|c| c.control == control) {
                continue;
            }
            #[expect(
                clippy::indexing_slicing,
                reason = "the check above skips the axis once `n` reaches MAX_AXES, the length of both tables"
            )]
            {
                reads[n] = AxisRead {
                    page: v.UsagePage,
                    usage,
                    bits: v.BitSize,
                    signed: v.LogicalMin < 0,
                    min: v.LogicalMin,
                    max: v.LogicalMax,
                };
                caps[n] = cap;
            }
            n += 1;
        }
    }
    (n, ids)
}

fn read_buttons(
    data: PHIDP_PREPARSED_DATA,
    groups: &mut [ButtonGroup; MAX_REPORT_IDS],
) -> (usize, bool) {
    let mut info = HIDP_CAPS::default();
    // SAFETY: the preparsed data was filled by the system; one struct
    // written.
    if unsafe { HidP_GetCaps(data, &mut info) } != HIDP_STATUS_SUCCESS {
        return (0, false);
    }
    let mut buttons = [HIDP_BUTTON_CAPS::default(); MAX_CAPS];
    let mut len = info.NumberInputButtonCaps.min(MAX_CAPS as u16);
    // SAFETY: `buttons` holds `len` entries.
    let status = unsafe { HidP_GetButtonCaps(HidP_Input, buttons.as_mut_ptr(), &mut len, data) };
    if status != HIDP_STATUS_SUCCESS {
        return (0, false);
    }
    #[expect(
        clippy::indexing_slicing,
        reason = "`len` starts at most MAX_CAPS, the table's length, and the call only lowers it"
    )]
    let buttons = &buttons[..usize::from(len)];
    let ids = buttons.iter().any(|b| b.ReportID != 0);
    let mut n = 0;
    for b in buttons
        .iter()
        .filter(|b| b.UsagePage == crate::hid::BUTTON_PAGE)
    {
        // SAFETY: the union holds the variant `IsRange` names.
        let (min, max) = unsafe {
            if b.IsRange {
                (b.Anonymous.Range.UsageMin, b.Anonymous.Range.UsageMax)
            } else {
                (b.Anonymous.NotRange.Usage, b.Anonymous.NotRange.Usage)
            }
        };
        let bits = (min.max(1)..=max.min(crate::hid::MAX_BUTTON))
            .fold(0_u128, |bits, u| bits | 1 << (u - 1));
        if let Some(g) = groups
            .iter_mut()
            .take(n)
            .find(|g| g.report_id == b.ReportID)
        {
            g.buttons |= bits;
        } else if n < MAX_REPORT_IDS {
            #[expect(
                clippy::indexing_slicing,
                reason = "the branch requires `n` below MAX_REPORT_IDS"
            )]
            {
                groups[n] = ButtonGroup {
                    report_id: b.ReportID,
                    buttons: bits,
                };
            }
            n += 1;
        }
    }
    (n, ids)
}

// Windows ties a window to the thread that creates it: only that thread polls and destroys it.
#[derive(Debug)]
struct RawInput {
    hwnd: HWND,
    clock: QpcClock,
    capture: Capture,
    // `GetRawInputBuffer` requires an 8-byte aligned buffer.
    one: Box<[u64]>,
    many: Box<[u64]>,
    controllers: Controllers,
}

impl RawInput {
    fn new(clock: QpcClock, capture: Capture) -> Result<Self, InputError> {
        let class = w!("tapestry-raw-input");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(receiver_proc),
            lpszClassName: class,
            ..Default::default()
        };
        // SAFETY: the class name and window procedure are static. It
        // returns 0 when an earlier adapter registered the class already.
        unsafe { RegisterClassW(&wc) };
        // SAFETY: a message-only window of the class registered above.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .map_err(|e| InputError::os("CreateWindowExW", e))?;
        let devices = USAGES.map(|usage| RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: usage,
            dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
            hwndTarget: hwnd,
        });
        // SAFETY: valid device descriptions.
        let registered =
            unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32) };
        if let Err(e) = registered {
            // SAFETY: the window was created on this thread above.
            let _ = unsafe { DestroyWindow(hwnd) };
            return Err(InputError::os("RegisterRawInputDevices", e));
        }
        Ok(Self {
            hwnd,
            clock,
            capture,
            one: vec![0; ONE_WORDS].into_boxed_slice(),
            many: vec![0; MANY_WORDS].into_boxed_slice(),
            controllers: Controllers::new(),
        })
    }

    // The Raw Input registration also announces the devices present as arrivals, which then
    // change nothing.
    fn connect_present(&mut self, sources: &mut SourceSet) -> Result<(), InputError> {
        for d in device_list()? {
            self.connect(d.hDevice, sources);
        }
        Ok(())
    }

    fn connect(&mut self, handle: HANDLE, sources: &mut SourceSet) {
        match device_kind(handle) {
            Some(DeviceKind::Keyboard) => sources.connect(device_id(handle), DeviceKind::Keyboard),
            Some(DeviceKind::Controller) => self.controllers.connect(handle, sources),
            None => {}
        }
    }

    fn read_one(&mut self, handle: HRAWINPUT, sources: &mut SourceSet) {
        let mut size = (self.one.len() * 8) as u32;
        // SAFETY: `one` holds `size` bytes.
        let got = unsafe {
            GetRawInputData(
                handle,
                RID_INPUT,
                Some(self.one.as_mut_ptr().cast::<c_void>()),
                &mut size,
                HEADER_BYTES,
            )
        };
        if got == u32::MAX {
            sources.input_lost();
            return;
        }
        if got == 0 {
            return;
        }
        if let Some(block) = as_bytes(&self.one).get(..got as usize) {
            deliver(block, &self.capture, &mut self.controllers, sources);
        }
    }

    fn drain(&mut self, sources: &mut SourceSet, budget: u32) -> u32 {
        let mut read = 0;
        while read < budget {
            let room = ((budget - read) as usize)
                .saturating_mul(MIN_PACKET_BYTES)
                .min(self.many.len() * 8);
            let mut size = room as u32;
            // SAFETY: `many` holds at least `size` bytes and is 8-byte
            // aligned.
            let count = unsafe {
                GetRawInputBuffer(
                    Some(self.many.as_mut_ptr().cast::<RAWINPUT>()),
                    &mut size,
                    HEADER_BYTES,
                )
            };
            // On failure, such as a next packet larger than the room offered, the packets stay queued
            // and arrive as their own `WM_INPUT` or at the next drain.
            if count == 0 || count == u32::MAX {
                break;
            }
            for block in raw::blocks(as_bytes(&self.many), count as usize) {
                deliver(block, &self.capture, &mut self.controllers, sources);
            }
            read += count;
        }
        read
    }

    fn device_change(&mut self, change: u32, handle: HANDLE, sources: &mut SourceSet) {
        match change {
            GIDC_ARRIVAL => self.connect(handle, sources),
            GIDC_REMOVAL if !self.controllers.disconnect(handle, sources) => {
                sources.disconnect(device_id(handle));
            }
            _ => {}
        }
    }
}

fn hid_usage(handle: HANDLE) -> Option<(u16, u16)> {
    hid_info(handle).map(|hid| (hid.usUsagePage, hid.usUsage))
}

fn hid_info(handle: HANDLE) -> Option<RID_DEVICE_INFO_HID> {
    let mut info = RID_DEVICE_INFO {
        cbSize: size_of::<RID_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    let mut size = info.cbSize;
    // SAFETY: `info` holds `size` bytes.
    let got = unsafe {
        GetRawInputDeviceInfoW(
            Some(handle),
            RIDI_DEVICEINFO,
            Some((&raw mut info).cast::<c_void>()),
            &mut size,
        )
    };
    if got == u32::MAX || info.dwType != RIM_TYPEHID {
        return None;
    }
    // SAFETY: the system filled the HID variant.
    Some(unsafe { info.Anonymous.hid })
}

fn device_kind(handle: HANDLE) -> Option<DeviceKind> {
    let mut info = RID_DEVICE_INFO {
        cbSize: size_of::<RID_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    let mut size = info.cbSize;
    // SAFETY: `info` holds `size` bytes.
    let got = unsafe {
        GetRawInputDeviceInfoW(
            Some(handle),
            RIDI_DEVICEINFO,
            Some((&raw mut info).cast::<c_void>()),
            &mut size,
        )
    };
    if got == u32::MAX {
        return None;
    }
    if info.dwType == RIM_TYPEKEYBOARD {
        return Some(DeviceKind::Keyboard);
    }
    // SAFETY: the system filled the variant `dwType` names.
    let hid = unsafe { info.Anonymous.hid };
    (info.dwType == RIM_TYPEHID && is_controller(hid.usUsagePage, hid.usUsage))
        .then_some(DeviceKind::Controller)
}

fn deliver(
    block: &[u8],
    capture: &Capture,
    controllers: &mut Controllers,
    sources: &mut SourceSet,
) {
    if let Some(packet) = raw::decode_keyboard(block) {
        capture.offer(&packet, DeviceKind::Keyboard, sources.is_recording());
        sources.packet(&packet);
    } else if let Some(hid) = raw::decode_hid(block) {
        controllers.deliver(&hid, capture, sources);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionInfo {
    pub grouped: bool,
    pub collection: u8,
    pub usage: (u16, u16),
    pub axes: Vec<AxisCap>,
    pub declared: Vec<(i32, i32, u16)>,
    pub device: DeviceId,
}

pub fn controller_layouts() -> Result<Vec<CollectionInfo>, InputError> {
    let list = device_list()?;
    let mut controllers = Controllers::new();
    #[expect(
        clippy::expect_used,
        reason = "listing outside play: MAX_CONTROLLERS is within the source limit"
    )]
    let mut sources = SourceSet::new(crate::SourceConfig {
        max_devices: MAX_CONTROLLERS,
        max_sources: MAX_CONTROLLERS,
        max_held: 1,
        queue_capacity: 1,
        max_arrivals: 1,
    })
    .expect("the controllers are within the limit");
    for d in &list {
        if device_kind(d.hDevice) == Some(DeviceKind::Controller) {
            controllers.connect(d.hDevice, &mut sources);
        }
    }
    Ok(controllers
        .slots
        .iter()
        .filter(|s| s.handle.is_some())
        .map(|s| CollectionInfo {
            grouped: s.group.is_some(),
            collection: s.collection,
            usage: s.usage,
            axes: s.state.axes().to_vec(),
            declared: s
                .reads
                .iter()
                .take(s.state.axes().len())
                .map(|r| (r.min, r.max, r.bits))
                .collect(),
            device: s.state.device(),
        })
        .collect())
}

pub fn hid_usages() -> Result<Vec<(u16, u16, bool)>, InputError> {
    Ok(device_list()?
        .iter()
        .filter(|d| d.dwType == RIM_TYPEHID)
        .filter_map(|d| hid_usage(d.hDevice))
        .map(|(page, usage)| (page, usage, is_controller(page, usage)))
        .collect())
}

fn device_list() -> Result<Vec<RAWINPUTDEVICELIST>, InputError> {
    let entry = size_of::<RAWINPUTDEVICELIST>() as u32;
    let failed = || InputError::os("GetRawInputDeviceList", windows::core::Error::from_thread());
    let mut count = 0;
    // SAFETY: a null list asks for the count only.
    if unsafe { GetRawInputDeviceList(None, &mut count, entry) } == u32::MAX {
        return Err(failed());
    }
    // Room for devices that arrive between the two calls.
    let mut list = vec![RAWINPUTDEVICELIST::default(); count as usize + 8];
    let mut count = list.len() as u32;
    // SAFETY: `list` holds `count` entries.
    let got = unsafe { GetRawInputDeviceList(Some(list.as_mut_ptr()), &mut count, entry) };
    if got == u32::MAX {
        return Err(failed());
    }
    list.truncate(got as usize);
    Ok(list)
}

impl RawInput {
    fn poll(&mut self, now: TimeUs, read: bool, sources: &mut SourceSet) -> (TimeUs, Option<u32>) {
        let clock = self.clock;
        cadence::batch(&clock, sources, now, read, |sources, budget| {
            self.next(sources, budget)
        })
    }

    fn next(&mut self, sources: &mut SourceSet, budget: u32) -> u32 {
        let mut msg = MSG::default();
        // No message filter, so WM_INPUT_DEVICE_CHANGE is never dropped.
        // SAFETY: pumping this thread's own messages.
        if !unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            return 0;
        }
        let mut read = 1;
        match msg.message {
            WM_INPUT => {
                self.read_one(HRAWINPUT(msg.lParam.0 as *mut c_void), sources);
                read += self.drain(sources, budget.saturating_sub(1));
            }
            WM_INPUT_DEVICE_CHANGE => self.device_change(
                msg.wParam.0 as u32,
                HANDLE(msg.lParam.0 as *mut c_void),
                sources,
            ),
            _ => {}
        }
        // SAFETY: a message just retrieved; for WM_INPUT this lets
        // DefWindowProc clean up.
        unsafe { DispatchMessageW(&msg) };
        read
    }
}

impl Drop for RawInput {
    fn drop(&mut self) {
        let devices = USAGES.map(|usage| RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: usage,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: HWND::default(),
        });
        // SAFETY: removes this process's registrations, then destroys the
        // window this thread created.
        unsafe {
            let _ = RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn wake_loop(
    clock: QpcClock,
    driven: Driven,
    timer: &Timer,
    waker: &Waker,
    stop: &AtomicBool,
    wake: impl FnMut(TimeUs, bool) -> Boundary,
) -> Result<WakeReport, InputError> {
    let mmcss = Mmcss::games();
    let mut report = WakeReport::new();
    report.mmcss = mmcss.is_some();
    let mut waiter = OsWaiter {
        clock,
        timer,
        event: waker.handle(),
        failed: None,
    };
    let mut cadence = Cadence::new(driven, clock.now());
    let ran = cadence::run(&clock, &mut waiter, stop, &mut cadence, &mut report, wake);
    drop(mmcss);
    match (ran, waiter.failed) {
        (Ok(()), _) => Ok(report),
        (Err(WaitFailed), Some((call, error))) => Err(InputError::os(call, error)),
        (Err(WaitFailed), None) => Err(InputError::os(
            "MsgWaitForMultipleObjectsEx",
            windows::core::Error::from_thread(),
        )),
    }
}

#[derive(Debug)]
struct Worker {
    stop: Arc<AtomicBool>,
    waker: Waker,
    handle: Option<JoinHandle<Result<WakeReport, InputError>>>,
}

impl Worker {
    fn shutdown(&mut self) -> Result<WakeReport, InputError> {
        self.stop.store(true, Ordering::Release);
        self.waker.wake();
        let handle = self.handle.take().ok_or(InputError::Panicked)?;
        if handle.thread().id() == std::thread::current().id() {
            return Err(InputError::StopFromWorker);
        }
        handle.join().map_err(|_| InputError::Panicked)?
    }

    fn detach(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.waker.wake();
        drop(self.handle.take());
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

type Setup<W> = Result<(Timer, usize, W), InputError>;

fn spawn_worker<S, W>(
    name: &str,
    clock: QpcClock,
    driven: Driven,
    waker: &Waker,
    setup: S,
) -> Result<(Worker, usize), InputError>
where
    S: FnOnce() -> Setup<W> + Send + 'static,
    W: FnMut(TimeUs, bool) -> Boundary,
{
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let thread_waker = waker.clone();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let handle = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || match setup() {
            Ok((timer, value, wake)) => {
                let _ = ready_tx.send(Ok(value));
                wake_loop(clock, driven, &timer, &thread_waker, &thread_stop, wake)
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                Ok(WakeReport::default())
            }
        })
        .map_err(InputError::Spawn)?;
    match ready_rx.recv() {
        Ok(Ok(value)) => Ok((
            Worker {
                stop,
                waker: waker.clone(),
                handle: Some(handle),
            },
            value,
        )),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err(InputError::Panicked),
    }
}

#[derive(Debug)]
pub struct InputThread {
    worker: Worker,
    receiver: usize,
}

impl InputThread {
    pub fn spawn<F>(
        clock: QpcClock,
        mut sources: SourceSet,
        capture: Capture,
        waker: &Waker,
        mut on_wake: F,
    ) -> Result<Self, InputError>
    where
        F: FnMut(&mut SourceSet, TimeUs) -> Phase + Send + 'static,
    {
        let (worker, receiver) = spawn_worker("input", clock, Driven::Input, waker, move || {
            let mut raw = RawInput::new(clock, capture)?;
            raw.connect_present(&mut sources)?;
            let timer = Timer::new()?;
            let receiver = raw.hwnd.0 as usize;
            Ok((timer, receiver, move |now, may_read| {
                let (published, read) = raw.poll(now, may_read, &mut sources);
                let now = clock.now();
                let phase = on_wake(&mut sources, now);
                sources.tick_presentation(now);
                Boundary {
                    published,
                    read,
                    phase,
                    due: sources.next_due(),
                }
            }))
        })?;
        Ok(Self { worker, receiver })
    }

    #[must_use]
    pub const fn receiver(&self) -> usize {
        self.receiver
    }

    pub fn stop(mut self) -> Result<WakeReport, InputError> {
        self.worker.shutdown()
    }

    pub fn detach(mut self) {
        self.worker.detach();
    }
}

#[derive(Debug)]
pub struct ClockedThread {
    worker: Worker,
}

impl ClockedThread {
    pub fn spawn<F>(
        clock: QpcClock,
        mut sources: SourceSet,
        waker: &Waker,
        mut on_wake: F,
    ) -> Result<Self, InputError>
    where
        F: FnMut(&mut SourceSet, TimeUs) -> Phase + Send + 'static,
    {
        let (worker, _) = spawn_worker("clocked input", clock, Driven::Timer, waker, move || {
            Ok((Timer::new()?, 0, move |now, _| {
                let phase = on_wake(&mut sources, now);
                sources.tick_presentation(now);
                Boundary {
                    published: now,
                    read: None,
                    phase,
                    due: sources.next_due(),
                }
            }))
        })?;
        Ok(Self { worker })
    }

    pub fn stop(mut self) -> Result<WakeReport, InputError> {
        self.worker.shutdown()
    }

    pub fn detach(mut self) {
        self.worker.detach();
    }
}

// Raw Input registration is per process: another keyboard registration, such as a window
// library's, replaces the input thread's.
#[must_use]
pub fn keyboard_target() -> Option<usize> {
    let entry = size_of::<RAWINPUTDEVICE>() as u32;
    let mut list = [RAWINPUTDEVICE::default(); 16];
    let mut count = list.len() as u32;
    // SAFETY: `list` holds `count` entries.
    let got = unsafe { GetRegisteredRawInputDevices(Some(list.as_mut_ptr()), &mut count, entry) };
    if got == u32::MAX {
        return None;
    }
    list.iter()
        .take(got as usize)
        .find(|d| d.usUsagePage == 0x01 && d.usUsage == 0x06)
        .map(|d| d.hwndTarget.0 as usize)
        .filter(|&h| h != 0)
}

#[cfg(test)]
mod qpc_tests {
    use bms_model::TimeSource;

    use super::{QpcClock, read_qpc};

    #[test]
    fn raw_qpc_converts_onto_the_clock() {
        let clock = QpcClock::start();
        let before = clock.now();
        let ticks = read_qpc();
        let after = clock.now();
        let t = clock.from_qpc(ticks);
        assert!(before <= t && t <= after, "{before:?} {t:?} {after:?}");
        let later = clock.from_qpc(ticks + clock.frequency().hz());
        assert_eq!(later.0 - t.0, 1_000_000);
    }
}

#[cfg(all(test, feature = "dev-tools"))]
mod hold_tests {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use bms_model::TimeUs;

    use super::ClockHold;

    #[test]
    fn a_read_parked_across_a_hold_reads_the_held_time() {
        let hold = Arc::new(ClockHold::new());
        hold.gate.armed.store(true, Ordering::SeqCst);
        let reader = {
            let hold = Arc::clone(&hold);
            std::thread::spawn(move || hold.read(TimeUs(1_000)))
        };
        hold.gate.parked.wait();
        let held = hold.hold(TimeUs(500));
        assert_eq!(held, TimeUs(500));
        hold.gate.release.wait();
        assert_eq!(reader.join().unwrap(), held, "the parked read");
        assert_eq!(hold.read(TimeUs(2_000)), held, "a later read");
        hold.set(TimeUs(600));
        assert_eq!(hold.read(TimeUs(3_000)), TimeUs(600));
        hold.run(TimeUs(3_000));
        assert_eq!(hold.read(TimeUs(3_100)), TimeUs(700));
    }
}

#[cfg(test)]
mod clocked_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use bms_model::{TimeSource, TimeUs};

    use super::{ClockedThread, QpcClock, Waker};
    use crate::cadence::HEARTBEAT;
    use crate::{AUTOPLAY_DEVICE, DeviceKind, Phase, SourceConfig, SourceSet};

    fn set() -> SourceSet {
        SourceSet::new(SourceConfig {
            max_devices: 1,
            max_sources: 1,
            max_held: 1,
            queue_capacity: 1,
            max_arrivals: 1,
        })
        .unwrap()
    }

    struct DropFlag(Arc<AtomicBool>);

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    fn the_clocked_thread_wakes_with_the_clock_and_its_sources() {
        const WAKES: u64 = 50;
        let clock = QpcClock::start();
        let mut set = set();
        set.connect(AUTOPLAY_DEVICE, DeviceKind::Keyboard);
        let calls = Arc::new(AtomicU64::new(0));
        let first = Arc::new(AtomicI64::new(i64::MIN));
        let last = Arc::new(AtomicI64::new(i64::MIN));
        let (seen_calls, seen_first, seen_last) =
            (Arc::clone(&calls), Arc::clone(&first), Arc::clone(&last));
        let (enough_tx, enough) = mpsc::sync_channel(1);
        let start = clock.now();
        let waker = Waker::new().unwrap();
        let thread = ClockedThread::spawn(clock, set, &waker, move |s, now| {
            assert_eq!(s.devices().count(), 1);
            let previous = seen_last.swap(now.0, Ordering::AcqRel);
            assert!(now.0 > previous, "{now:?} after {previous}");
            let seen = seen_calls.fetch_add(1, Ordering::AcqRel) + 1;
            if seen == 1 {
                seen_first.store(now.0, Ordering::Release);
            }
            if seen == WAKES {
                let _ = enough_tx.try_send(());
            }
            Phase::Tail
        })
        .unwrap();
        enough.recv_timeout(Duration::from_secs(60)).unwrap();
        let report = thread.stop().unwrap();
        let wakes = calls.load(Ordering::Acquire);
        let (first, last) = (first.load(Ordering::Acquire), last.load(Ordering::Acquire));
        assert!(wakes >= WAKES);
        assert!(TimeUs(first) > start && TimeUs(last) <= clock.now());
        let span = i64::try_from(wakes - 2).unwrap() * HEARTBEAT.0;
        assert!(last - first > span, "{wakes} wakes in {} µs", last - first);
        assert_eq!(report.causes.heartbeat, wakes);
        assert_eq!(report.causes.total(), wakes);
        assert_eq!(report.lateness.count(), wakes);
    }

    #[test]
    fn stop_and_drop_join_an_idle_worker() {
        for by_drop in [false, true] {
            let waker = Waker::new().unwrap();
            let dropped = Arc::new(AtomicBool::new(false));
            let flag = DropFlag(Arc::clone(&dropped));
            let (idle_tx, idle_rx) = mpsc::channel();
            let thread = ClockedThread::spawn(QpcClock::start(), set(), &waker, move |_, _| {
                let _keep = &flag;
                let _ = idle_tx.send(());
                Phase::Idle
            })
            .unwrap();
            idle_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            assert!(idle_rx.try_recv().is_err(), "an idle worker woke");
            let (done_tx, done_rx) = mpsc::channel();
            let begun = Instant::now();
            let stopper = std::thread::spawn(move || {
                let waits = if by_drop {
                    drop(thread);
                    None
                } else {
                    Some(thread.stop().unwrap().waits)
                };
                let _ = done_tx.send(waits);
            });
            let waits = done_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("the idle worker was not joined (drop: {by_drop})"));
            assert!(
                begun.elapsed() < Duration::from_secs(1),
                "{:?}",
                begun.elapsed()
            );
            assert!(dropped.load(Ordering::Acquire));
            if let Some(waits) = waits {
                assert!(waits <= 3, "{waits}");
            }
            stopper.join().unwrap();
        }
    }

    #[test]
    fn detach_returns_while_a_wake_is_blocked() {
        let clock = QpcClock::start();
        let (entered_tx, entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let (_ended_tx, ended) = mpsc::channel::<()>();
        let waker = Waker::new().unwrap();
        let thread = ClockedThread::spawn(clock, set(), &waker, move |_, _| {
            let _held = &_ended_tx;
            let _ = entered_tx.send(());
            let _ = released.recv_timeout(Duration::from_secs(10));
            Phase::Tail
        })
        .unwrap();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        let start = Instant::now();
        thread.detach();
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        release.send(()).unwrap();
        assert_eq!(
            ended.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}

#[cfg(test)]
mod error_tests {
    use std::error::Error as _;

    use windows::Win32::Foundation::E_FAIL;

    use super::InputError;

    #[test]
    fn os_and_spawn_failures_are_sources_printed_once() {
        let error = windows::core::Error::from_hresult(E_FAIL);
        let e = InputError::os("RegisterRawInputDevices", error.clone());
        assert_eq!(e.to_string(), "RegisterRawInputDevices failed");
        let source = e.source().expect("the OS error is the source");
        assert_eq!(
            source
                .downcast_ref::<windows::core::Error>()
                .map(windows::core::Error::code),
            Some(error.code())
        );
        assert!(!e.to_string().contains(&source.to_string()));

        let e = InputError::Spawn(std::io::Error::other("no threads"));
        assert_eq!(e.to_string(), "spawning the input thread failed");
        let source = e.source().expect("the spawn error is the source");
        assert_eq!(
            source
                .downcast_ref::<std::io::Error>()
                .map(ToString::to_string),
            Some("no threads".to_owned())
        );
        assert!(!e.to_string().contains(&source.to_string()));

        assert!(InputError::Panicked.source().is_none());
        assert!(InputError::StopFromWorker.source().is_none());
    }
}

#[cfg(test)]
mod deliver_tests {
    use bms_model::TimeUs;
    use eval::ControlId;

    use super::{Controllers, deliver};
    use crate::capture::Capture;
    use crate::{
        AdjustmentBindings, DeviceId, DeviceKind, PanelLevel, SourceConfig, SourceSet, TapControl,
        adjustment_queue, raw,
    };

    const E: u16 = 0x12;
    const W: u16 = 0x11;
    const HANDLE: u64 = 0xC0DE;
    const BREAK: u16 = 1;

    fn block(device: u64, make: u16, down: bool) -> Vec<u8> {
        let vkey: u16 = if make == E { 0x45 } else { 0x57 };
        let (flags, message): (u16, u32) = if down { (0, 0x100) } else { (BREAK, 0x101) };
        let mut b = Vec::with_capacity(40);
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&device.to_le_bytes());
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&make.to_le_bytes());
        b.extend_from_slice(&flags.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&vkey.to_le_bytes());
        b.extend_from_slice(&message.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b
    }

    fn rig() -> (SourceSet, PanelLevel) {
        let mut set = SourceSet::new(SourceConfig {
            max_devices: 2,
            max_sources: 2,
            max_held: 8,
            queue_capacity: 16,
            max_arrivals: 2,
        })
        .unwrap();
        set.begin_batch(TimeUs(0));
        set.connect(DeviceId(HANDLE), DeviceKind::Keyboard);
        set.end_batch(TimeUs(1));
        let (mut tap, _rx) = adjustment_queue(AdjustmentBindings {
            controls: vec![
                (TapControl::Key(ControlId(E.into())), 0),
                (TapControl::Key(ControlId(W.into())), 1),
            ],
            latched: 0b11,
            ..AdjustmentBindings::default()
        })
        .unwrap();
        tap.set_panel_roles(0b01, 0b10);
        let level = tap.panel_level();
        set.set_adjustment(tap);
        (set, level)
    }

    fn batch(set: &mut SourceSet, at: i64, blocks: &[Vec<u8>]) {
        let capture = Capture::new();
        let mut controllers = Controllers::new();
        set.begin_batch(TimeUs(at));
        for b in blocks {
            deliver(b, &capture, &mut controllers, set);
        }
        set.end_batch(TimeUs(at + 1));
        set.adjustment_mut().unwrap().publish_panels(true, 0);
    }

    fn held(level: &PanelLevel) -> (bool, bool, Option<usize>) {
        let p = level.read();
        (p.start, p.select, p.open())
    }

    #[test]
    fn device_keys_open_panel_3_between_make_and_break() {
        let (mut set, level) = rig();
        batch(
            &mut set,
            10,
            &[block(HANDLE, E, true), block(HANDLE, W, true)],
        );
        assert_eq!(held(&level), (true, true, Some(2)));
        batch(
            &mut set,
            20,
            &[block(HANDLE, E, false), block(HANDLE, W, false)],
        );
        assert_eq!(held(&level), (false, false, None));
    }

    #[test]
    fn injected_keys_open_no_panel() {
        let (mut set, level) = rig();
        let made = [block(0, E, true), block(0, W, true)];
        for b in &made {
            assert_eq!(raw::decode_keyboard(b), None, "a null handle decodes");
        }
        let before = level.read();
        batch(&mut set, 10, &made);
        assert_eq!(held(&level), (false, false, None));
        assert_eq!(level.read().generation, before.generation);
    }
}
