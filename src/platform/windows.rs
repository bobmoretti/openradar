use std::cell::Cell;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_NCDESTROY, WM_SIZE,
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

const SUBCLASS_ID: usize = 1;

#[derive(Default)]
struct State {
    in_size_move: Cell<bool>,
    resizing: Cell<bool>,
}

/// Reports whether the user is dragging a window edge, by watching the window's
/// WM_ENTERSIZEMOVE / WM_SIZE / WM_EXITSIZEMOVE messages. Moving the window by its title bar
/// doesn't count.
pub struct SizeMove {
    hwnd: HWND,
    // Boxed so the address handed to the subclass stays put.
    state: Box<State>,
}

impl SizeMove {
    pub fn new(window: &Window) -> Self {
        let hwnd = match window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
            _ => 0,
        };
        let state = Box::<State>::default();
        if hwnd != 0 {
            let data = &*state as *const State as usize;
            if unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, data) } == 0 {
                log::warn!("Couldn't watch the window for resizes; frames draw during them.");
            }
        }
        SizeMove { hwnd, state }
    }

    /// True from the first size change after the user grabs a window edge until they let go.
    pub fn resizing(&self) -> bool {
        self.state.resizing.get()
    }
}

impl Drop for SizeMove {
    fn drop(&mut self) {
        // Fails harmlessly if the window is already gone; WM_NCDESTROY removed it then.
        unsafe { RemoveWindowSubclass(self.hwnd, Some(subclass_proc), SUBCLASS_ID) };
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let state = unsafe { &*(data as *const State) };
    match msg {
        WM_ENTERSIZEMOVE => state.in_size_move.set(true),
        WM_SIZE if state.in_size_move.get() => state.resizing.set(true),
        WM_EXITSIZEMOVE => {
            state.in_size_move.set(false);
            state.resizing.set(false);
        }
        WM_NCDESTROY => unsafe {
            RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
        },
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}
