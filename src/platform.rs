//! Window behavior winit doesn't expose.

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::SizeMove;

/// Reports whether the user is dragging a window edge. Only Windows tells; elsewhere this is
/// always false.
#[cfg(not(windows))]
pub struct SizeMove;

#[cfg(not(windows))]
impl SizeMove {
    pub fn new(_window: &winit::window::Window) -> Self {
        SizeMove
    }

    pub fn resizing(&self) -> bool {
        false
    }
}
