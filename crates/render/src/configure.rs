use std::cell::Cell;
#[cfg(any(test, feature = "dev-tools"))]
use std::sync::atomic::{AtomicU32, Ordering};

use wgpu::wgc::present::ConfigureSurfaceError as Refusal;

use crate::RenderError;
use crate::gpu::Gpu;

thread_local! {
    static CONFIGURING: Cell<bool> = const { Cell::new(false) };
}

#[must_use]
pub fn configuring() -> bool {
    CONFIGURING.try_with(Cell::get).unwrap_or(false)
}

pub fn while_configuring<R>(f: impl FnOnce() -> R) -> R {
    struct Leave(bool);
    impl Drop for Leave {
        fn drop(&mut self) {
            let _ = CONFIGURING.try_with(|c| c.set(self.0));
        }
    }
    let _leave = Leave(configuring());
    let _ = CONFIGURING.try_with(|c| c.set(true));
    f()
}

/// wgpu panics on a zero side, on one past the device's largest texture and on a refusal
/// outside an error scope; a lost device is reported only through its lost callback.
pub(crate) fn configure(
    surface: &wgpu::Surface<'_>,
    gpu: &Gpu,
    config: &wgpu::SurfaceConfiguration,
) -> Result<(), RenderError> {
    let device = gpu.device();
    let max = device.limits().max_texture_dimension_2d;
    if config.width == 0 || config.height == 0 {
        return Err(RenderError::surface_configure(refusal(Refusal::ZeroArea)));
    }
    if config.width > max || config.height > max {
        return Err(RenderError::surface_configure(refusal(Refusal::TooLarge {
            width: config.width,
            height: config.height,
            max_texture_dimension_2d: max,
        })));
    }
    #[cfg(any(test, feature = "dev-tools"))]
    if take_fault() {
        return Err(RenderError::surface_configure(refusal(
            Refusal::InvalidSurface,
        )));
    }
    let ((), refused) = while_configuring(|| {
        crate::skin_atlas::scoped(device, || surface.configure(device, config))
    });
    match refused {
        Some(e) => Err(RenderError::surface_configure(e)),
        None if gpu.lost() => Err(RenderError::ConfigureDeviceLost),
        None => Ok(()),
    }
}

/// wgpu-core reports an outdated, lost, occluded or timed-out surface and a refused swap
/// chain creation as `InvalidSurface`.
pub(crate) fn retryable(e: &wgpu::Error) -> bool {
    let mut next: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(cause) = next {
        if let Some(r) = cause.downcast_ref::<Refusal>() {
            return matches!(
                r,
                Refusal::InvalidSurface | Refusal::GpuWaitTimeout | Refusal::Device(_)
            );
        }
        next = cause.source();
    }
    false
}

pub(crate) fn refusal(reason: Refusal) -> wgpu::Error {
    let description = reason.to_string();
    wgpu::Error::Validation {
        source: Box::new(wgpu::wgc::error::ContextError {
            fn_ident: "Surface::configure",
            source: Box::new(reason),
            label: String::new(),
        }),
        description,
    }
}

#[cfg(any(test, feature = "dev-tools"))]
static FAULTS: AtomicU32 = AtomicU32::new(0);

#[cfg(any(test, feature = "dev-tools"))]
pub fn refuse_configures(n: u32) {
    FAULTS.store(n, Ordering::SeqCst);
}

#[cfg(any(test, feature = "dev-tools"))]
fn take_fault() -> bool {
    FAULTS
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}

#[cfg(feature = "dev-tools")]
static BEFORE_FIRST: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

#[cfg(feature = "dev-tools")]
pub fn on_first_configure(hook: Box<dyn Fn() + Send + Sync>) {
    let _ = BEFORE_FIRST.set(hook);
}

#[cfg(feature = "dev-tools")]
pub(crate) fn before_first_configure() {
    if let Some(hook) = BEFORE_FIRST.get() {
        hook();
    }
}

#[cfg(test)]
mod tests {
    use super::{Refusal, refusal, retryable};
    use crate::RenderError;

    #[test]
    fn configure_refusals_are_classified() {
        let format = wgpu::TextureFormat::Bgra8Unorm;
        let cases = [
            (Refusal::InvalidSurface, true),
            (Refusal::GpuWaitTimeout, true),
            (Refusal::Device(wgpu::wgc::device::DeviceError::Lost), true),
            (Refusal::ZeroArea, false),
            (
                Refusal::TooLarge {
                    width: 9,
                    height: 9,
                    max_texture_dimension_2d: 8,
                },
                false,
            ),
            (Refusal::PreviousOutputExists, false),
            (Refusal::UnsupportedQueueFamily, false),
            (
                Refusal::InvalidViewFormat(wgpu::TextureFormat::Rgba16Float, format),
                false,
            ),
        ];
        for (reason, expected) in cases {
            let text = reason.to_string();
            let e = RenderError::surface_configure(refusal(reason));
            assert!(
                matches!(e, RenderError::SurfaceConfigure { retryable: r, .. } if r == expected),
                "{text}: {e:?}"
            );
            assert_eq!(e.is_retryable_configure(), expected, "{text}");
        }
        let other = wgpu::Error::Validation {
            source: Box::new(std::io::Error::other("elsewhere")),
            description: "elsewhere".to_owned(),
        };
        assert!(!retryable(&other));
    }
}
