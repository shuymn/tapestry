#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bms_model::TimeUs;
use windows::Win32::Foundation::{CloseHandle, HMODULE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS7, D3D12_FEATURE_DATA_D3D12_OPTIONS7, D3D12_FENCE_FLAG_NONE,
    D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT, D3D12_HEAP_FLAG_CREATE_NOT_ZEROED, D3D12_HEAP_FLAGS,
    D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESIDENCY_FLAG_NONE,
    D3D12_RESIDENCY_FLAGS, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATES,
    D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12Device, ID3D12Device3, ID3D12Device8, ID3D12Fence,
    ID3D12Pageable, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
};
use windows::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, w};

pub const CREATE_BOUND: TimeUs = TimeUs(2_000_000);

pub(crate) const REMOVED: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativeCreate {
    pub(crate) side: u32,
    pub(crate) layers: u32,
    pub(crate) levels: u32,
}

impl NativeCreate {
    pub(crate) const fn heap_flags(self) -> D3D12_HEAP_FLAGS {
        D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT
    }

    pub(crate) const fn residency_flags(self) -> D3D12_RESIDENCY_FLAGS {
        D3D12_RESIDENCY_FLAG_NONE
    }

    pub(crate) fn heap_properties(self) -> D3D12_HEAP_PROPERTIES {
        D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..D3D12_HEAP_PROPERTIES::default()
        }
    }

    pub(crate) const fn initial_state(self) -> D3D12_RESOURCE_STATES {
        D3D12_RESOURCE_STATE_COPY_DEST
    }

    pub(crate) fn resource_desc(self) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: u64::from(self.side),
            Height: self.side,
            DepthOrArraySize: u16::try_from(self.layers).unwrap_or(u16::MAX),
            MipLevels: u16::try_from(self.levels).unwrap_or(u16::MAX),
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        }
    }

    pub(crate) fn zeroed(self) -> bool {
        !self
            .heap_flags()
            .contains(D3D12_HEAP_FLAG_CREATE_NOT_ZEROED)
    }

    pub(crate) fn matches(self, d: &wgpu::TextureDescriptor<'_>) -> bool {
        let allowed = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC;
        let r = self.resource_desc();
        d.format == wgpu::TextureFormat::Rgba8Unorm
            && r.Format == DXGI_FORMAT_R8G8B8A8_UNORM
            && d.dimension == wgpu::TextureDimension::D2
            && d.size.width == self.side
            && d.size.height == self.side
            && u64::from(d.size.width) == r.Width
            && d.size.height == r.Height
            && d.size.depth_or_array_layers == u32::from(r.DepthOrArraySize)
            && d.mip_level_count == u32::from(r.MipLevels)
            && d.sample_count == r.SampleDesc.Count
            && allowed.contains(d.usage)
            && d.usage.contains(wgpu::TextureUsages::COPY_DST)
            && d.view_formats.is_empty()
            && r.Flags == D3D12_RESOURCE_FLAG_NONE
    }

    pub(crate) fn bytes(self) -> u64 {
        (0..self.levels)
            .fold(0_u64, |sum, l| {
                let s = u64::from(self.side >> l);
                sum.saturating_add(s.saturating_mul(s).saturating_mul(4))
            })
            .saturating_mul(u64::from(self.layers))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Completion {
    Pending,
    Done,
    Removed,
}

#[must_use]
pub(crate) const fn completion(completed: u64, value: u64) -> Completion {
    if completed == REMOVED {
        Completion::Removed
    } else if completed >= value {
        Completion::Done
    } else {
        Completion::Pending
    }
}

#[derive(Debug)]
pub(crate) struct FenceValues {
    next: u64,
}

impl FenceValues {
    pub(crate) const fn new() -> Self {
        Self { next: 1 }
    }

    pub(crate) const fn left(&self) -> bool {
        self.next < REMOVED
    }

    pub(crate) const fn take(&mut self) -> Option<u64> {
        if !self.left() {
            return None;
        }
        let v = self.next;
        self.next += 1;
        Some(v)
    }

    #[cfg(test)]
    pub(crate) const fn set_next(&mut self, next: u64) {
        self.next = next;
    }
}

pub(crate) trait FenceRead: Send + Sync {
    fn completed(&self) -> u64;
    fn removed(&self) -> bool;
    fn wait(&self, value: u64, timeout: Duration) -> bool;
}

pub(crate) type Fence = Arc<dyn FenceRead>;

pub(crate) enum Native {
    D3d12(ID3D12Resource),
    #[cfg(any(test, feature = "dev-tools"))]
    Fake(fake::FakeNative),
}

impl Native {
    const fn d3d12(&self) -> Option<&ID3D12Resource> {
        match self {
            Self::D3d12(r) => Some(r),
            #[cfg(any(test, feature = "dev-tools"))]
            Self::Fake(_) => None,
        }
    }

    fn into_d3d12(self) -> Option<ID3D12Resource> {
        match self {
            Self::D3d12(r) => Some(r),
            #[cfg(any(test, feature = "dev-tools"))]
            Self::Fake(_) => None,
        }
    }
}

pub(crate) struct Residing {
    #[expect(dead_code, reason = "an owner held for its release, never read")]
    pub(crate) native: Native,
    pub(crate) fence: Fence,
    pub(crate) value: u64,
    pub(crate) bytes: u64,
    pub(crate) charge: u64,
    pub(crate) requested: TimeUs,
    pub(crate) deadline: bms_model::Deadline,
    pub(crate) deferred: AtomicBool,
}

impl Residing {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn completion(&self) -> Completion {
        completion(self.fence.completed(), self.value)
    }

    pub(crate) fn done(&self) -> bool {
        self.completion() == Completion::Done
    }

    pub(crate) fn device_removed(&self) -> bool {
        self.completion() == Completion::Removed && self.fence.removed()
    }

    pub(crate) fn deferred_at(&self, now: TimeUs) -> bool {
        if self.deferred.load(Ordering::Relaxed) {
            return true;
        }
        let deferred = !self.done() && self.deadline.passed(now);
        if deferred {
            self.deferred.store(true, Ordering::Relaxed);
        }
        deferred
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Unsupported,
    Failed,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub budget: u64,
    pub usage: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeoutPhase {
    Room,
    Residency,
}

impl std::fmt::Display for TimeoutPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Room => "room",
            Self::Residency => "residency",
        })
    }
}

#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum ResidencyError {
    #[error("the array's {phase} took longer than {} ms", CREATE_BOUND.0 / 1_000)]
    Timeout { phase: TimeoutPhase },
    #[error("the device refused the array's residency")]
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResidencyEvent {
    Request,
    Ready,
    TimedOut { elapsed: TimeUs },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidencyLine {
    pub event: ResidencyEvent,
    pub native: u64,
    pub logical: u64,
    pub budget: Option<Budget>,
}

impl std::fmt::Display for ResidencyLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const MIB: u64 = 1 << 20;
        f.write_str("render: array residency ")?;
        match self.event {
            ResidencyEvent::Request => f.write_str("request")?,
            ResidencyEvent::Ready => f.write_str("ready")?,
            ResidencyEvent::TimedOut { elapsed } => {
                write!(f, "timeout after {} ms", elapsed.0 / 1_000)?;
            }
        }
        write!(
            f,
            " {} MiB (logical {} MiB)",
            self.native / MIB,
            self.logical / MIB,
        )?;
        match self.budget {
            Some(b) => write!(
                f,
                ": budget {} MiB, usage {} MiB",
                b.budget / MIB,
                b.usage / MIB
            ),
            None => f.write_str(": budget unread"),
        }
    }
}

#[must_use]
pub const fn timeout(phase: TimeoutPhase) -> crate::RenderError {
    crate::RenderError::Atlas(crate::UploadError::Residency(ResidencyError::Timeout {
        phase,
    }))
}

pub(crate) trait Residency: Send {
    fn create(&mut self, n: NativeCreate) -> Result<Native, Refusal>;
    fn enqueue(
        &mut self,
        native: &Native,
        value: u64,
        flags: D3D12_RESIDENCY_FLAGS,
    ) -> Result<(), Refusal>;
    fn fence(&self) -> &Fence;
    fn budget(&self) -> Option<Budget>;
    fn native_size(&self, n: NativeCreate) -> u64;
    fn import(
        &mut self,
        device: &wgpu::Device,
        native: Native,
        desc: &wgpu::TextureDescriptor<'_>,
    ) -> wgpu::Texture;
}

pub(crate) const fn capable(
    device3: bool,
    device8: bool,
    options7: bool,
) -> Result<(), &'static str> {
    if !device3 {
        return Err("no ID3D12Device3");
    }
    if !(device8 || options7) {
        return Err("no ID3D12Device8 or D3D12_OPTIONS7");
    }
    Ok(())
}

pub(crate) enum Path {
    Sync(&'static str),
    Async(Box<dyn Residency>),
}

impl Path {
    pub(crate) const fn describe(&self) -> (&'static str, &'static str) {
        match self {
            Self::Sync(why) => ("sync", why),
            Self::Async(_) => ("residency", "ID3D12Device3 and the not-resident heap flag"),
        }
    }
}

#[cfg(test)]
pub(crate) fn test_fence(device: &wgpu::Device) -> Option<(ID3D12Fence, Fence)> {
    // SAFETY: as in `path`.
    let raw = unsafe { device.as_hal::<wgpu_hal::api::Dx12>() }.map(|d| d.raw_device().clone())?;
    // SAFETY: a fence made on the live device.
    let fence = unsafe { raw.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
    let read: Fence = Arc::new(D3d12Fence {
        fence: fence.clone(),
        device: raw,
    });
    Some((fence, read))
}

pub(crate) fn path(device: &wgpu::Device, adapter: Option<IDXGIAdapter3>) -> Path {
    // SAFETY: the raw device is cloned (AddRef) and the guard dropped at
    // once; nothing of wgpu's state is touched.
    let raw = unsafe { device.as_hal::<wgpu_hal::api::Dx12>() }.map(|d| d.raw_device().clone());
    let Some(raw) = raw else {
        return Path::Sync("not a D3D12 device");
    };
    let device3 = raw.cast::<ID3D12Device3>().ok();
    let device8 = raw.cast::<ID3D12Device8>().is_ok();
    let mut o7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
    // SAFETY: a feature query into a local of the size passed.
    let options7 = unsafe {
        raw.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS7,
            std::ptr::from_mut(&mut o7).cast(),
            u32::try_from(size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS7>()).unwrap_or(0),
        )
    }
    .is_ok();
    if let Err(why) = capable(device3.is_some(), device8, options7) {
        return Path::Sync(why);
    }
    let Some(device3) = device3 else {
        return Path::Sync("no ID3D12Device3");
    };
    if !pin_libraries() {
        return Path::Sync("d3d12.dll or dxgi.dll not pinned");
    }
    // SAFETY: a fence made on the live device.
    let Ok(fence) = (unsafe { raw.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }) else {
        return Path::Sync("no residency fence");
    };
    let shared: Fence = Arc::new(D3d12Fence {
        fence: fence.clone(),
        device: raw.clone(),
    });
    Path::Async(Box::new(D3d12 {
        device: raw,
        device3,
        raw_fence: fence,
        fence: shared,
        adapter,
    }))
}

/// `wgpu` unloads `d3d12.dll` and `dxgi.dll` with its last instance, so a
/// `Release` of a reference that outlives it would call into unmapped code.
fn pin_libraries() -> bool {
    [w!("d3d12.dll"), w!("dxgi.dll")].into_iter().all(|name| {
        let mut module = HMODULE::default();
        // SAFETY: a lookup of a module `wgpu` has loaded, by a static name,
        // into a local; pinning only adds a reference the process keeps.
        unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN, name, &raw mut module) }.is_ok()
    })
}

struct D3d12Fence {
    fence: ID3D12Fence,
    device: ID3D12Device,
}

// SAFETY: D3D12 fences and devices are free-threaded; the reads below are
// `GetCompletedValue` and `GetDeviceRemovedReason`.
unsafe impl Sync for D3d12Fence {}
// SAFETY: as above.
unsafe impl Send for D3d12Fence {}

impl FenceRead for D3d12Fence {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn completed(&self) -> u64 {
        // SAFETY: a read of the fence's completed value.
        unsafe { self.fence.GetCompletedValue() }
    }

    fn removed(&self) -> bool {
        // SAFETY: a read of the device's removal reason.
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }

    fn wait(&self, value: u64, timeout: Duration) -> bool {
        match completion(self.completed(), value) {
            Completion::Done => return true,
            Completion::Removed => return false,
            Completion::Pending => {}
        }
        // SAFETY: an unnamed auto-reset event, closed below.
        let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
            return false;
        };
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the event outlives the wait; the fence signals it once
        // `value` completes.
        let armed = unsafe { self.fence.SetEventOnCompletion(value, event) }.is_ok();
        // SAFETY: a bounded wait on the event made above.
        let signalled = armed && unsafe { WaitForSingleObject(event, ms) } == WAIT_OBJECT_0;
        // SAFETY: the event made above, closed once.
        let _ = unsafe { CloseHandle(event) };
        signalled && completion(self.completed(), value) == Completion::Done
    }
}

struct D3d12 {
    device: ID3D12Device,
    device3: ID3D12Device3,
    raw_fence: ID3D12Fence,
    fence: Fence,
    adapter: Option<IDXGIAdapter3>,
}

impl D3d12 {
    fn failed(&self) -> Refusal {
        if self.fence.removed() {
            Refusal::Removed
        } else {
            Refusal::Failed
        }
    }
}

fn unsupported(e: &windows::core::Error) -> bool {
    e.code() == windows::Win32::Foundation::E_NOTIMPL
        || e.code() == windows::Win32::Foundation::E_INVALIDARG
}

impl Residency for D3d12 {
    fn create(&mut self, n: NativeCreate) -> Result<Native, Refusal> {
        let heap = n.heap_properties();
        let desc = n.resource_desc();
        let mut res: Option<ID3D12Resource> = None;
        // SAFETY: plain descriptions on the stack; the result is written to
        // a local.
        let made = unsafe {
            self.device.CreateCommittedResource(
                &raw const heap,
                n.heap_flags(),
                &raw const desc,
                n.initial_state(),
                None,
                &raw mut res,
            )
        };
        match (made, res) {
            (Ok(()), Some(r)) => Ok(Native::D3d12(r)),
            (Err(e), _) if unsupported(&e) => Err(Refusal::Unsupported),
            _ => Err(self.failed()),
        }
    }

    fn enqueue(
        &mut self,
        native: &Native,
        value: u64,
        flags: D3D12_RESIDENCY_FLAGS,
    ) -> Result<(), Refusal> {
        let Some(r) = native.d3d12() else {
            return Err(Refusal::Failed);
        };
        let Ok(pageable) = r.cast::<ID3D12Pageable>() else {
            return Err(Refusal::Failed);
        };
        // SAFETY: a live resource and fence of this device.
        let queued = unsafe {
            self.device3
                .EnqueueMakeResident(flags, &[Some(pageable)], &self.raw_fence, value)
        };
        match queued {
            Ok(()) => Ok(()),
            Err(e) if unsupported(&e) => Err(Refusal::Unsupported),
            Err(_) => Err(self.failed()),
        }
    }

    fn fence(&self) -> &Fence {
        &self.fence
    }

    fn budget(&self) -> Option<Budget> {
        let a = self.adapter.as_ref()?;
        let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: a plain query of the adapter's memory use into a local.
        unsafe { a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut i) }.ok()?;
        Some(Budget {
            budget: i.Budget,
            usage: i.CurrentUsage,
        })
    }

    fn native_size(&self, n: NativeCreate) -> u64 {
        let desc = n.resource_desc();
        // SAFETY: a size query of a description on the stack.
        unsafe { self.device.GetResourceAllocationInfo(0, &[desc]) }.SizeInBytes
    }

    fn import(
        &mut self,
        device: &wgpu::Device,
        native: Native,
        desc: &wgpu::TextureDescriptor<'_>,
    ) -> wgpu::Texture {
        let Some(resource) = native.into_d3d12() else {
            return device.create_texture(desc);
        };
        // SAFETY: `resource` was created on this device as `desc` describes
        // (`NativeCreate::matches`), in a zeroed heap (`NativeCreate::zeroed`)
        // whose residency completed, and is in `COPY_DEST`, its initial
        // state, with no work of ours on it.
        unsafe {
            let hal = wgpu_hal::dx12::Device::texture_from_raw(
                resource,
                desc.format,
                desc.dimension,
                desc.size,
                desc.mip_level_count,
                desc.sample_count,
            );
            device.create_texture_from_hal::<wgpu_hal::api::Dx12>(
                hal,
                desc,
                wgpu::TextureUses::COPY_DST,
            )
        }
    }
}

#[derive(Clone, Default)]
pub struct ResidencyHolder {
    held: Arc<Mutex<Held>>,
}

const FINAL_WAIT: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Held(Vec<Residing>);

impl Drop for Held {
    fn drop(&mut self) {
        let end = Instant::now() + FINAL_WAIT;
        for r in self.0.drain(..) {
            let left = end.saturating_duration_since(Instant::now());
            if r.fence.wait(r.value, left) || r.device_removed() {
                drop(r);
            } else {
                std::mem::forget(r);
            }
        }
    }
}

impl std::fmt::Debug for ResidencyHolder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResidencyHolder")
            .field("pending", &self.pending())
            .finish()
    }
}

impl ResidencyHolder {
    fn lock(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn hold(&self, r: Residing) {
        self.lock().0.push(r);
    }

    #[must_use]
    pub fn pending(&self) -> usize {
        self.lock().0.len()
    }

    pub(crate) fn charge(&self) -> u64 {
        self.lock()
            .0
            .iter()
            .fold(0, |sum, r| sum.saturating_add(r.charge))
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.lock()
            .0
            .iter()
            .fold(0, |sum, r| sum.saturating_add(r.bytes))
    }

    pub(crate) fn releasable(&self) -> bool {
        self.lock().0.iter().any(|r| r.done() || r.device_removed())
    }

    pub(crate) fn release_one(&self) -> bool {
        let mut held = self.lock();
        let Some(i) = held.0.iter().position(|r| r.done() || r.device_removed()) else {
            return false;
        };
        drop(held.0.swap_remove(i));
        true
    }

    #[must_use]
    pub fn oldest(&self) -> Option<(usize, TimeUs)> {
        let held = self.lock();
        let oldest = held.0.iter().map(|r| r.requested).min()?;
        Some((held.0.len(), oldest))
    }
}

#[cfg(any(test, feature = "dev-tools"))]
pub mod fake {
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESIDENCY_FLAG_DENY_OVERBUDGET, D3D12_RESIDENCY_FLAGS,
    };

    use super::{Budget, Fence, FenceRead, Native, NativeCreate, Refusal, Residency};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Call {
        Create(NativeCreate),
        Enqueue {
            id: u64,
            value: u64,
            flags: D3D12_RESIDENCY_FLAGS,
        },
        Import(u64),
    }

    #[derive(Debug, Default)]
    pub(crate) struct State {
        pub(crate) completed: u64,
        pub(crate) removed: bool,
        pub(crate) refuse_create: Option<Refusal>,
        pub(crate) refuse_enqueue: Option<Refusal>,
        pub(crate) budget: Option<Budget>,
        pub(crate) calls: Vec<Call>,
        pub(crate) released: Vec<u64>,
        pub(crate) reads: u64,
        next_id: u64,
    }

    pub(crate) struct FakeNative {
        pub(crate) id: u64,
        state: Fake,
        armed: bool,
    }

    impl FakeNative {
        fn into_id(mut self) -> u64 {
            self.armed = false;
            self.id
        }
    }

    impl Drop for FakeNative {
        fn drop(&mut self) {
            if self.armed {
                let id = self.id;
                self.state.state().released.push(id);
            }
        }
    }

    #[derive(Clone, Default)]
    pub struct Fake(Arc<Mutex<State>>);

    impl Fake {
        pub(crate) fn state(&self) -> MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }

        pub fn complete(&self, v: u64) {
            self.state().completed = v;
        }

        #[cfg(feature = "dev-tools")]
        pub fn remove(&self) {
            let mut s = self.state();
            s.completed = super::REMOVED;
            s.removed = true;
        }

        #[cfg(feature = "dev-tools")]
        #[must_use]
        pub fn calls(&self) -> usize {
            self.state().calls.len()
        }

        #[cfg(test)]
        pub(crate) fn enqueued(&self) -> Vec<u64> {
            self.state()
                .calls
                .iter()
                .filter_map(|c| match c {
                    Call::Enqueue { value, .. } => Some(*value),
                    _ => None,
                })
                .collect()
        }

        #[cfg(test)]
        pub(crate) fn creates(&self) -> Vec<NativeCreate> {
            self.state()
                .calls
                .iter()
                .filter_map(|c| match c {
                    Call::Create(n) => Some(*n),
                    _ => None,
                })
                .collect()
        }

        #[cfg(test)]
        pub(crate) fn native(&self, id: u64) -> Native {
            Native::Fake(FakeNative {
                id,
                state: self.clone(),
                armed: true,
            })
        }

        #[cfg(test)]
        pub(crate) fn released(&self) -> Vec<u64> {
            self.state().released.clone()
        }

        #[cfg(test)]
        pub(crate) fn reads(&self) -> u64 {
            self.state().reads
        }

        #[cfg(test)]
        pub(crate) fn imports(&self) -> usize {
            self.state()
                .calls
                .iter()
                .filter(|c| matches!(c, Call::Import(_)))
                .count()
        }

        pub(crate) fn residency(&self) -> Box<dyn Residency> {
            Box::new(FakeResidency {
                state: self.clone(),
                fence: Arc::new(FakeFence(self.clone())),
            })
        }
    }

    struct FakeFence(Fake);

    impl FenceRead for FakeFence {
        fn completed(&self) -> u64 {
            let mut s = self.0.state();
            s.reads += 1;
            s.completed
        }

        fn removed(&self) -> bool {
            self.0.state().removed
        }

        fn wait(&self, value: u64, _timeout: std::time::Duration) -> bool {
            super::completion(self.completed(), value) == super::Completion::Done
        }
    }

    struct FakeResidency {
        state: Fake,
        fence: Fence,
    }

    impl Residency for FakeResidency {
        fn create(&mut self, n: NativeCreate) -> Result<Native, Refusal> {
            let mut s = self.state.state();
            s.calls.push(Call::Create(n));
            if let Some(r) = s.refuse_create {
                return Err(r);
            }
            s.next_id += 1;
            let id = s.next_id;
            drop(s);
            Ok(Native::Fake(FakeNative {
                id,
                state: self.state.clone(),
                armed: true,
            }))
        }

        fn enqueue(
            &mut self,
            native: &Native,
            value: u64,
            flags: D3D12_RESIDENCY_FLAGS,
        ) -> Result<(), Refusal> {
            let id = match native {
                Native::Fake(f) => f.id,
                Native::D3d12(_) => 0,
            };
            let mut s = self.state.state();
            s.calls.push(Call::Enqueue { id, value, flags });
            if let Some(r) = s.refuse_enqueue {
                return Err(r);
            }
            if flags.contains(D3D12_RESIDENCY_FLAG_DENY_OVERBUDGET)
                && s.budget.is_some_and(|b| b.usage > b.budget)
            {
                return Err(Refusal::Failed);
            }
            Ok(())
        }

        fn fence(&self) -> &Fence {
            &self.fence
        }

        fn budget(&self) -> Option<Budget> {
            self.state.state().budget
        }

        fn native_size(&self, n: NativeCreate) -> u64 {
            n.bytes()
        }

        fn import(
            &mut self,
            device: &wgpu::Device,
            native: Native,
            desc: &wgpu::TextureDescriptor<'_>,
        ) -> wgpu::Texture {
            let id = match native {
                Native::Fake(f) => f.into_id(),
                Native::D3d12(_) => 0,
            };
            self.state.state().calls.push(Call::Import(id));
            device.create_texture(desc)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use bms_model::{Deadline, TimeUs};
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT, D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
        D3D12_HEAP_TYPE_DEFAULT, D3D12_RESIDENCY_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST,
    };

    use super::fake::Fake;
    use super::{
        CREATE_BOUND, Completion, Fence, FenceRead, FenceValues, NativeCreate, REMOVED,
        ResidencyHolder, Residing, capable, completion,
    };

    const KEY: NativeCreate = NativeCreate {
        side: 1_024,
        layers: 3,
        levels: 4,
    };

    #[derive(Default)]
    struct Moved {
        completed: AtomicU64,
        removed: AtomicBool,
        reads: AtomicU64,
    }

    impl FenceRead for Moved {
        fn completed(&self) -> u64 {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.completed.load(Ordering::SeqCst)
        }

        fn removed(&self) -> bool {
            self.removed.load(Ordering::SeqCst)
        }

        fn wait(&self, value: u64, _timeout: std::time::Duration) -> bool {
            completion(self.completed(), value) == Completion::Done
        }
    }

    fn residing_of(fake: &Fake, fence: &Arc<Moved>, value: u64, charge: u64) -> Residing {
        let f: Fence = Arc::clone(fence) as Fence;
        Residing {
            native: fake.native(value),
            fence: f,
            value,
            bytes: KEY.bytes(),
            charge,
            requested: TimeUs(0),
            deadline: Deadline::after(TimeUs(0), CREATE_BOUND),
            deferred: AtomicBool::new(false),
        }
    }

    fn residing(fence: &Arc<Moved>, value: u64, charge: u64) -> Residing {
        residing_of(&Fake::default(), fence, value, charge)
    }

    #[test]
    fn native_create_flags_are_not_resident() {
        assert!(
            KEY.heap_flags()
                .contains(D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT)
        );
        assert_eq!(KEY.heap_properties().Type, D3D12_HEAP_TYPE_DEFAULT);
        assert_eq!(KEY.initial_state(), D3D12_RESOURCE_STATE_COPY_DEST);
    }

    #[test]
    fn native_create_is_zeroed() {
        assert!(!KEY.heap_flags().contains(D3D12_HEAP_FLAG_CREATE_NOT_ZEROED));
        assert!(KEY.zeroed());
    }

    #[test]
    fn native_create_residency_flag_is_none() {
        assert_eq!(KEY.residency_flags(), D3D12_RESIDENCY_FLAG_NONE);
    }

    #[test]
    fn native_create_matches_the_descriptor() {
        let d = crate::skin_atlas::descriptor(KEY.side, KEY.layers, KEY.levels);
        assert!(KEY.matches(&d));
        let r = KEY.resource_desc();
        assert_eq!(r.Width, u64::from(KEY.side));
        assert_eq!(r.Height, KEY.side);
        assert_eq!(u32::from(r.DepthOrArraySize), KEY.layers);
        assert_eq!(u32::from(r.MipLevels), KEY.levels);
        let mut other = d.clone();
        other.size.width += 1;
        assert!(!KEY.matches(&other), "width");
        let mut other = d.clone();
        other.size.depth_or_array_layers += 1;
        assert!(!KEY.matches(&other), "layers");
        let mut other = d.clone();
        other.mip_level_count += 1;
        assert!(!KEY.matches(&other), "levels");
        let mut other = d.clone();
        other.format = wgpu::TextureFormat::Bgra8Unorm;
        assert!(!KEY.matches(&other), "format");
        let mut other = d.clone();
        other.usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        assert!(!KEY.matches(&other), "usage");
        let mut other = d;
        other.sample_count = 4;
        assert!(!KEY.matches(&other), "samples");
    }

    #[test]
    fn a_removed_device_is_not_a_completion() {
        assert_eq!(completion(REMOVED, 1), Completion::Removed);
        assert_eq!(completion(REMOVED, REMOVED - 1), Completion::Removed);
        assert_eq!(completion(0, 1), Completion::Pending);
    }

    #[test]
    fn fence_values_near_the_top_are_completions() {
        assert_eq!(completion(REMOVED - 1, REMOVED - 1), Completion::Done);
        assert_eq!(completion(REMOVED - 1, 5), Completion::Done);
        let high = 1_u64 << 63;
        assert_eq!(completion(high, high), Completion::Done);
        assert_eq!(completion(high + 7, high), Completion::Done);
        assert_eq!(completion(high, high + 1), Completion::Pending);
        let mut v = FenceValues::new();
        v.set_next(REMOVED - 1);
        assert_eq!(v.take(), Some(REMOVED - 1));
        assert!(!v.left(), "the reserved value is never given");
        assert_eq!(v.take(), None);
    }

    #[test]
    fn a_missing_device3_falls_back_to_sync() {
        assert!(capable(false, true, true).is_err());
    }

    #[test]
    fn a_missing_device8_falls_back_to_sync() {
        assert!(capable(true, false, false).is_err());
        assert!(capable(true, true, false).is_ok());
        assert!(capable(true, false, true).is_ok());
    }

    #[test]
    fn a_confirmed_removal_permits_terminal_cleanup() {
        let fence = Arc::new(Moved::default());
        let h = ResidencyHolder::default();
        h.hold(residing(&fence, 1, 10));
        h.hold(residing(&fence, 2, 20));
        assert_eq!(h.charge(), 30);
        assert!(!h.releasable());
        assert!(!h.release_one());
        fence.completed.store(REMOVED, Ordering::SeqCst);
        assert!(!h.releasable(), "the reading alone is no removal");
        assert!(!h.release_one());
        fence.removed.store(true, Ordering::SeqCst);
        assert!(h.release_one());
        assert!(h.release_one());
        assert_eq!(h.pending(), 0);
        assert_eq!(h.charge(), 0);
    }

    #[test]
    fn the_holder_releases_each_once_its_fence_completes() {
        let fence = Arc::new(Moved::default());
        let h = ResidencyHolder::default();
        h.hold(residing(&fence, 1, 10));
        h.hold(residing(&fence, 2, 20));
        assert_eq!(h.oldest(), Some((2, TimeUs(0))));
        fence.completed.store(1, Ordering::SeqCst);
        assert!(h.release_one());
        assert!(!h.release_one(), "value 2 is still in flight");
        assert_eq!(h.charge(), 20);
        fence.completed.store(2, Ordering::SeqCst);
        assert!(h.release_one());
        assert_eq!(h.oldest(), None);
    }

    #[test]
    fn the_final_owner_keeps_what_is_in_flight() {
        let fake = Fake::default();
        let fence = Arc::new(Moved::default());
        let h = ResidencyHolder::default();
        h.hold(residing_of(&fake, &fence, 1, 10));
        h.hold(residing_of(&fake, &fence, 2, 20));
        fence.completed.store(1, Ordering::SeqCst);
        drop(h.clone());
        assert!(fake.released().is_empty(), "a clone is no final owner");
        drop(h);
        assert_eq!(fake.released(), vec![1], "value 2 is still in flight");
    }

    #[test]
    fn the_final_owner_releases_on_a_confirmed_removal() {
        let fake = Fake::default();
        let fence = Arc::new(Moved::default());
        let h = ResidencyHolder::default();
        h.hold(residing_of(&fake, &fence, 1, 10));
        h.hold(residing_of(&fake, &fence, 2, 20));
        fence.completed.store(REMOVED, Ordering::SeqCst);
        fence.removed.store(true, Ordering::SeqCst);
        drop(h);
        assert_eq!(fake.released(), vec![1, 2]);
    }

    #[test]
    fn a_deferred_residency_is_latched_without_fence_reads() {
        let fence = Arc::new(Moved::default());
        let r = residing(&fence, 1, 10);
        let before = TimeUs(CREATE_BOUND.0 - 1);
        let past = TimeUs(CREATE_BOUND.0 + 1);
        assert!(!r.deferred_at(before), "within its deadline");
        assert!(r.deferred_at(past));
        let reads = fence.reads.load(Ordering::SeqCst);
        fence.completed.store(1, Ordering::SeqCst);
        for _ in 0..4 {
            assert!(r.deferred_at(past), "latched");
        }
        assert_eq!(fence.reads.load(Ordering::SeqCst), reads, "no fence read");
    }
}
