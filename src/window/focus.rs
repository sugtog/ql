//! 起動前に前面だった端末へ、図を閉じた後の入力フォーカスを戻す。
//!
//! フォーカスの取得は OS ごとに制約があるため、ここでは失敗しても表示自体を
//! 失敗させない。Wayland には他クライアントの前面窓を問い合わせる API がない。
use winit::window::Window;

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2::{
        class, msg_send,
        runtime::{AnyObject, Bool},
    };

    /// `NSRunningApplication` の processIdentifier。PID はこのプロセス内でのみ
    /// 保存し、アプリケーションのオブジェクト自体は保持しない。
    #[derive(Clone, Copy)]
    pub struct Previous {
        pid: i32,
    }

    pub(super) fn capture() -> Option<Previous> {
        // NSWorkspace の frontmostApplication は起動した Terminal の実体を返す。
        // nil になるログイン画面などでは、フォーカスを復帰しない。
        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return None;
            }
            let app: *mut AnyObject = msg_send![&*workspace, frontmostApplication];
            (!app.is_null()).then(|| Previous {
                pid: msg_send![&*app, processIdentifier],
            })
        }
    }

    pub(super) fn restore(previous: Previous, _window: &Window) {
        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            let current: *mut AnyObject = if workspace.is_null() {
                std::ptr::null_mut()
            } else {
                msg_send![&*workspace, frontmostApplication]
            };
            let current_app: *mut AnyObject =
                msg_send![class!(NSRunningApplication), currentApplication];
            let current_pid: i32 = if current.is_null() {
                0
            } else {
                msg_send![&*current, processIdentifier]
            };
            let current_app_pid: i32 = if current_app.is_null() {
                0
            } else {
                msg_send![&*current_app, processIdentifier]
            };
            // ユーザーが Viloka の表示中に別のアプリへ移った場合は、その選択を尊重する。
            if current.is_null() || current_app.is_null() || current_pid != current_app_pid {
                return;
            }
            let app: *mut AnyObject = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: previous.pid
            ];
            if app.is_null() {
                return;
            }
            if objc2::available!(macos = 14.0) {
                // macOS 14以降は元のアプリに前面を譲り、相手を指定して復帰を求める。
                let own: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                let Some(own) = own.as_ref() else { return };
                let _: () = msg_send![own, yieldActivationToApplication: &*app];
                let _: Bool =
                    msg_send![&*app, activateFromApplication: &*current_app, options: 0usize];
            } else {
                // 以前の macOS では NSApplicationActivateIgnoringOtherApps。
                let _: Bool = msg_send![&*app, activateWithOptions: 2usize];
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use libloading::Library;
    use std::{
        ffi::{c_char, c_int, c_ulong, c_void},
        ptr,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    type OpenDisplay = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type CloseDisplay = unsafe extern "C" fn(*mut c_void) -> c_int;
    type GetInputFocus = unsafe extern "C" fn(*mut c_void, *mut c_ulong, *mut c_int) -> c_int;
    type SetInputFocus = unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_ulong) -> c_int;
    type RaiseWindow = unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int;
    type Flush = unsafe extern "C" fn(*mut c_void) -> c_int;
    type Sync = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
    type ErrorHandler = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
    type SetErrorHandler = unsafe extern "C" fn(Option<ErrorHandler>) -> Option<ErrorHandler>;

    struct X11 {
        _library: Library,
        display: *mut c_void,
        close_display: CloseDisplay,
        get_input_focus: GetInputFocus,
        set_input_focus: SetInputFocus,
        raise_window: RaiseWindow,
        flush: Flush,
        sync: Sync,
        set_error_handler: SetErrorHandler,
        previous: c_ulong,
        first_frame: bool,
    }

    impl Drop for X11 {
        fn drop(&mut self) {
            // SAFETY: `display` came from XOpenDisplay and is closed once here.
            unsafe {
                (self.close_display)(self.display);
            }
        }
    }

    /// `1` is PointerRoot and `0` is None, not an input window.
    const POINTER_ROOT: c_ulong = 1;

    pub struct Previous(X11);

    pub(super) fn capture() -> Option<Previous> {
        // Do not link libX11 into the binary just for this optional convenience. This
        // also leaves Wayland-only installations working when libX11 is absent.
        let library = unsafe {
            Library::new("libX11.so.6")
                .or_else(|_| Library::new("libX11.so"))
                .ok()?
        };
        let open_display = unsafe { symbol::<OpenDisplay>(&library, b"XOpenDisplay\0")? };
        let close_display = unsafe { symbol::<CloseDisplay>(&library, b"XCloseDisplay\0")? };
        let get_input_focus = unsafe { symbol::<GetInputFocus>(&library, b"XGetInputFocus\0")? };
        let set_input_focus = unsafe { symbol::<SetInputFocus>(&library, b"XSetInputFocus\0")? };
        let raise_window = unsafe { symbol::<RaiseWindow>(&library, b"XRaiseWindow\0")? };
        let flush = unsafe { symbol::<Flush>(&library, b"XFlush\0")? };
        let sync = unsafe { symbol::<Sync>(&library, b"XSync\0")? };
        let set_error_handler =
            unsafe { symbol::<SetErrorHandler>(&library, b"XSetErrorHandler\0")? };
        // SAFETY: a null display name asks Xlib to use DISPLAY, as xterm and winit do.
        let display = unsafe { open_display(ptr::null()) };
        if display.is_null() {
            return None;
        }
        let mut previous = 0;
        let mut revert = 0;
        // SAFETY: `display` is an open Xlib connection and both output pointers are valid.
        if unsafe { get_input_focus(display, &mut previous, &mut revert) } == 0
            || previous <= POINTER_ROOT
        {
            // SAFETY: `display` was opened above and no target will own it on this path.
            unsafe {
                close_display(display);
            }
            return None;
        }
        Some(Previous(X11 {
            _library: library,
            display,
            close_display,
            get_input_focus,
            set_input_focus,
            raise_window,
            flush,
            sync,
            set_error_handler,
            previous,
            first_frame: true,
        }))
    }

    impl Previous {
        pub(crate) fn on_first_frame(&mut self, window: &Window) {
            let x11 = &mut self.0;
            // X11 のウィンドウマネージャーが起動時の要求を処理しない場合、
            // ウィンドウが実際に表示された後に一度だけフォーカスを移す。
            if std::mem::take(&mut x11.first_frame)
                && let Some(current_window) = native_window(window)
            {
                x11.move_focus(x11.previous, current_window);
            }
        }
    }

    pub(super) fn restore(previous: Previous, window: &Window) {
        if let Some(current_window) = native_window(window) {
            previous.0.move_focus(current_window, previous.0.previous);
        }
    }

    impl X11 {
        fn move_focus(&self, from: c_ulong, to: c_ulong) {
            let mut current = 0;
            let mut revert = 0;
            // 起動・終了の途中で別の窓へ移った場合は、その選択を優先する。
            // SAFETY: display は存続中で、両出力は書き込み可能。
            if unsafe { (self.get_input_focus)(self.display, &mut current, &mut revert) } == 0
                || current != from
            {
                return;
            }
            // SAFETY: 同じ X サーバーの窓。先に閉じられた窓や最小化した
            // 窓への BadWindow / BadMatch はここで同期して無視する。
            unsafe {
                let old_handler = (self.set_error_handler)(Some(ignore_x_error));
                (self.raise_window)(self.display, to);
                (self.set_input_focus)(self.display, to, 2, 0);
                (self.sync)(self.display, 0);
                (self.set_error_handler)(old_handler);
                (self.flush)(self.display);
            }
        }
    }

    unsafe extern "C" fn ignore_x_error(_: *mut c_void, _: *mut c_void) -> c_int {
        0
    }

    unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Option<T> {
        // SAFETY: the caller supplies the exact C ABI function type for each symbol.
        Some(*unsafe { library.get::<T>(name) }.ok()?)
    }

    fn native_window(window: &Window) -> Option<c_ulong> {
        let handle = window.window_handle().ok()?.as_raw();
        match handle {
            RawWindowHandle::Xlib(handle) => Some(handle.window),
            RawWindowHandle::Xcb(handle) => Some(c_ulong::from(handle.window.get())),
            _ => None,
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use super::*;

    pub struct Previous;

    pub(super) fn capture() -> Option<Previous> {
        None
    }

    pub(super) fn restore(_: Previous, _: &Window) {}
}

pub(super) use platform::Previous;

pub(super) fn capture() -> Option<Previous> {
    platform::capture()
}

pub(super) fn restore(previous: Previous, window: &Window) {
    platform::restore(previous, window)
}
