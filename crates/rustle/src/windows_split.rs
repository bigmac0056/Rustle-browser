//! Windows WebView2 children are sibling HWNDs. The expanded Shell may
//! receive input in the actual divider, never above either content pane.
use crate::{AppResult, backend::WryView};
use tao::{platform::windows::WindowExtWindows, window::Window};
use windows::Win32::Foundation::HWND as ComHwnd;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GW_HWNDPREV, GetParent, GetWindow, HWND_BOTTOM, IsWindowVisible, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SetWindowPos,
    },
};
use wry::WebViewExtWindows;

fn checked_child(parent: &Window, view: &WryView) -> AppResult<HWND> {
    let mut child = ComHwnd::default();
    // SAFETY: a live STA controller supplies its own Wry-owned child. Reject a
    // missing or reparented HWND before changing or inspecting window order.
    unsafe {
        view.web.controller().ParentWindow(&mut child)?;
        if child.0.is_null() || GetParent(child.0) != parent.hwnd() as HWND {
            return Err("WebView2 child is not owned by this Rustle window".into());
        }
    }
    Ok(child.0)
}

pub(super) fn keep_shell_behind(window: &Window, shell: &WryView) -> AppResult<()> {
    let hwnd = checked_child(window, shell)?;
    // SAFETY: typed, live HWND already checked against this window. Z-order
    // only; no geometry, activation, or input behavior is changed.
    let ok = unsafe {
        SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

pub(super) fn panes_above_shell(
    window: &Window,
    shell: &WryView,
    panes: [&WryView; 2],
) -> AppResult<bool> {
    let shell = checked_child(window, shell)?;
    let wanted = [
        checked_child(window, panes[0])?,
        checked_child(window, panes[1])?,
    ];
    if wanted[0] == wanted[1] || wanted.contains(&shell) {
        return Ok(false);
    }
    let mut found = [false; 2];
    let mut cursor = shell;
    // SAFETY: read-only traversal of native siblings on the owning UI thread.
    // Only the two checked Rustle-pane handles can satisfy this probe.
    unsafe {
        if IsWindowVisible(shell) == 0 {
            return Ok(false);
        }
        loop {
            cursor = GetWindow(cursor, GW_HWNDPREV);
            if cursor.is_null() {
                return Ok(found == [true; 2]);
            }
            for (i, pane) in wanted.iter().enumerate() {
                if cursor == *pane {
                    found[i] = IsWindowVisible(cursor) != 0;
                }
            }
            if found == [true; 2] {
                return Ok(true);
            }
        }
    }
}
