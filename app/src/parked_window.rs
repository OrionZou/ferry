//! On macOS Ferry keeps running when its last window is closed (unless "Quit when all windows are
//! closed" is on). Closing that window used to throw away all of its tabs, so the next window, and
//! the next launch, started from a single empty tab. Instead the window is hidden ("parked") with
//! its tabs and programs intact, and shown again the next time a window is asked for. Quitting
//! while it is parked saves it like any other window, so it comes back after a restart.
//!
//! Closing the last tab (or `exit` in it) still really closes the window.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use warpui::{AppContext, WindowId};

thread_local! {
    static PARKED: Cell<Option<WindowId>> = const { Cell::new(None) };
    static CLOSING_ON_PURPOSE: RefCell<HashSet<WindowId>> = RefCell::new(HashSet::new());
}

/// Marks a window as closing because its last tab was closed: it is closed, not parked.
pub fn close_on_purpose(window_id: WindowId) {
    CLOSING_ON_PURPOSE.with(|windows| windows.borrow_mut().insert(window_id));
}

/// Whether the window, about to close as the last one, should be parked instead. Forgets a mark
/// left by [`close_on_purpose`].
pub fn should_park(window_id: WindowId) -> bool {
    !CLOSING_ON_PURPOSE.with(|windows| windows.borrow_mut().remove(&window_id))
}

/// Hides the window instead of closing it.
pub fn park(window_id: WindowId, ctx: &mut AppContext) {
    log::info!("Hiding the last window instead of closing it");
    ctx.windows().hide_window(window_id);
    PARKED.with(|parked| parked.set(Some(window_id)));
}

/// Shows the parked window again, if there is one. Returns whether it did.
pub fn unpark(ctx: &mut AppContext) -> bool {
    let Some(window_id) = PARKED.with(Cell::take) else {
        return false;
    };
    if !ctx.is_window_open(window_id) {
        return false;
    }
    log::info!("Showing the hidden last window again");
    ctx.windows().show_window_and_focus_app(window_id);
    true
}

#[cfg(test)]
#[path = "parked_window_tests.rs"]
mod tests;
