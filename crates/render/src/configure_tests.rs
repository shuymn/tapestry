use std::num::NonZeroIsize;

use wgpu::rwh::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle,
    Win32WindowHandle, WindowHandle,
};
use windows::Win32::Foundation::{GENERIC_ALL, HWND};
use windows::Win32::System::StationsAndDesktops::{
    CreateDesktopW, DESKTOP_CONTROL_FLAGS, SetThreadDesktop,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use super::{Output, Renderer, Target};
use crate::{AdapterChoice, RenderError};

/// Windows on a desktop of their own show on no screen and take no foreground.
fn own_desktop() {
    let name: Vec<u16> = format!("tapestry-render-test-{}", std::process::id())
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let desktop = unsafe {
        CreateDesktopW(
            PCWSTR(name.as_ptr()),
            PCWSTR::null(),
            None,
            DESKTOP_CONTROL_FLAGS(0),
            GENERIC_ALL.0,
            None,
        )
    }
    .unwrap();
    // SAFETY: the desktop was just made, and this thread has no window or
    // hook.
    unsafe { SetThreadDesktop(desktop) }.unwrap();
}

struct Popup(HWND);

impl Popup {
    fn new(width: i32, height: i32) -> Self {
        // SAFETY: a predefined class, no parent, menu or creation data.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("render test"),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                width,
                height,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        Self(hwnd)
    }

    fn target(&self, width: u32, height: u32) -> Target {
        Target::Window {
            window: Handle(NonZeroIsize::new(self.0.0 as isize).unwrap()).into(),
            width,
            height,
        }
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        // SAFETY: the window was created on this thread and is destroyed
        // once, after the renderer using it.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct Handle(NonZeroIsize);

impl HasWindowHandle for Handle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(self.0));
        // SAFETY: each test's window outlives its renderer.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for Handle {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

fn on_own_desktop(f: impl FnOnce() + Send) {
    std::thread::scope(|s| {
        s.spawn(|| {
            own_desktop();
            f();
        })
        .join()
        .unwrap();
    });
}

#[test]
fn a_refused_configure_is_an_error() {
    on_own_desktop(|| {
        let popup = Popup::new(320, 180);
        let mut r = Renderer::new(popup.target(320, 180), AdapterChoice::Warp).unwrap();
        let gpu = r.gpu.clone();
        let Output::Window(w) = &mut r.output else {
            panic!("a window renderer has a window");
        };
        w.config.view_formats = vec![wgpu::TextureFormat::Rgba16Float];
        let e = w.configure(&gpu).unwrap_err();
        assert!(
            matches!(
                e,
                RenderError::SurfaceConfigure {
                    retryable: false,
                    ..
                }
            ),
            "{e:?}"
        );
        drop(r);
    });
}

#[test]
fn a_configure_on_a_lost_device_is_an_error() {
    on_own_desktop(|| {
        let popup = Popup::new(320, 180);
        let mut r = Renderer::new(popup.target(320, 180), AdapterChoice::Warp).unwrap();
        let gpu = r.gpu.clone();
        // A destroyed device is lost at its next maintenance, which calls
        // its lost callback, as a device the system removed is at once.
        gpu.device().destroy();
        let _ = gpu.device().poll(wgpu::PollType::Poll);
        assert!(gpu.lost(), "the device's loss was not reported");
        let Output::Window(w) = &mut r.output else {
            panic!("a window renderer has a window");
        };
        let e = w.configure(&gpu).unwrap_err();
        assert!(matches!(e, RenderError::ConfigureDeviceLost), "{e:?}");
        assert!(e.is_retryable_configure());
        drop(r);
    });
}

#[test]
fn a_refused_resize_keeps_the_old_size() {
    on_own_desktop(|| {
        let popup = Popup::new(320, 180);
        let mut r = Renderer::new(popup.target(320, 180), AdapterChoice::Warp).unwrap();
        crate::refuse_configures(1);
        r.resize(160, 90);
        assert_eq!(r.size(), (320, 180));
        let e = r.surface_refused.take().unwrap();
        assert!(e.is_retryable_configure(), "{e:?}");
        let Output::Window(w) = &r.output else {
            panic!("a window renderer has a window");
        };
        assert_eq!((w.config.width, w.config.height), (320, 180));
        r.resize(160, 90);
        assert_eq!(r.size(), (160, 90));
        assert!(r.surface_refused.is_none());
        drop(r);
    });
}

#[test]
fn an_injected_refusal_reaches_the_caller() {
    on_own_desktop(|| {
        let popup = Popup::new(320, 180);
        crate::refuse_configures(1);
        let e = Renderer::new(popup.target(320, 180), AdapterChoice::Warp)
            .err()
            .unwrap();
        assert!(
            matches!(
                e,
                RenderError::SurfaceConfigure {
                    retryable: true,
                    ..
                }
            ),
            "{e:?}"
        );
        let r = Renderer::new(popup.target(320, 180), AdapterChoice::Warp).unwrap();
        drop(r);
    });
}
