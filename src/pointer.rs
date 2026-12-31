//! Application-owned pointer. UI Automation is preferred. Window messages are
//! used for native fallbacks and never reposition the Windows system cursor.
use crate::desktop::Target;
use anyhow::{ensure, Result};
#[repr(C)]
#[derive(Copy, Clone)]
struct Point {
    x: i32,
    y: i32,
}
#[repr(C)]
#[derive(Default)]
struct Bounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> isize;
    fn GetAncestor(hwnd: isize, flags: u32) -> isize;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn WindowFromPoint(pt: Point) -> isize;
    fn ScreenToClient(hwnd: isize, pt: *mut Point) -> i32;
    fn GetClientRect(hwnd: isize, rect: *mut Bounds) -> i32;
    fn ClientToScreen(hwnd: isize, pt: *mut Point) -> i32;
    fn SendMessageTimeoutW(
        hwnd: isize,
        msg: u32,
        w: usize,
        l: isize,
        flags: u32,
        ms: u32,
        out: *mut usize,
    ) -> isize;
}
fn pack(x: i32, y: i32) -> Result<isize> {
    let x = i16::try_from(x)? as u16;
    let y = i16::try_from(y)? as u16;
    Ok((x as u32 | ((y as u32) << 16)) as isize)
}
fn send(hwnd: isize, msg: u32, wp: usize, lp: isize) -> Result<()> {
    let mut ignored = 0;
    ensure!(
        unsafe { SendMessageTimeoutW(hwnd, msg, wp, lp, 0x22, 180, &mut ignored) } != 0,
        "Target did not accept the secondary pointer. Check the result before trying again."
    );
    Ok(())
}
fn surface(t: &Target, x: i32, y: i32) -> Result<isize> {
    let mut pid = 0;
    unsafe {
        ensure!(
            t.id != 0 && GetForegroundWindow() == t.id,
            "Target lost focus"
        );
        GetWindowThreadProcessId(t.id, &mut pid);
        ensure!(
            pid != 0 && pid == t.pid && pid != std::process::id(),
            "Target changed"
        );
        let child = WindowFromPoint(Point { x, y });
        ensure!(
            child != 0 && GetAncestor(child, 2) == t.id,
            "Pointer is outside the target or another window covers it"
        );
        Ok(child)
    }
}
fn local(hwnd: isize, x: i32, y: i32) -> Result<isize> {
    let mut pt = Point { x, y };
    let mut r = Bounds::default();
    unsafe {
        ensure!(
            ScreenToClient(hwnd, &mut pt) != 0 && GetClientRect(hwnd, &mut r) != 0,
            "Window unavailable"
        );
    }
    ensure!(
        (r.left..r.right).contains(&pt.x) && (r.top..r.bottom).contains(&pt.y),
        "Point outside target content"
    );
    pack(pt.x, pt.y)
}
pub fn center(t: &Target) -> Result<(i32, i32)> {
    let mut r = Bounds::default();
    unsafe {
        ensure!(GetClientRect(t.id, &mut r) != 0, "Cannot locate window");
        let mut p = Point {
            x: r.right / 2,
            y: r.bottom / 2,
        };
        ensure!(ClientToScreen(t.id, &mut p) != 0, "Cannot locate window");
        Ok((p.x, p.y))
    }
}
pub fn click(t: &Target, x: i32, y: i32, right: bool, double: bool) -> Result<()> {
    t.focus()?;
    let h = surface(t, x, y)?;
    let lp = local(h, x, y)?;
    let (down, up, mask) = if right {
        (0x204, 0x205, 2)
    } else {
        (0x201, 0x202, 1)
    };
    send(h, 0x200, 0, lp)?;
    ensure!(
        surface(t, x, y)? == h && local(h, x, y)? == lp,
        "Target moved before click"
    );
    send(h, down, mask, lp)?;
    send(h, up, 0, lp)?;
    if double {
        ensure!(
            surface(t, x, y)? == h && local(h, x, y)? == lp,
            "Target changed after first click"
        );
        send(h, down + 2, mask, lp)?;
        send(h, up, 0, lp)?;
    }
    Ok(())
}
pub fn scroll(t: &Target, x: i32, y: i32, dir: &str, amount: i32) -> Result<()> {
    t.focus()?;
    let h = surface(t, x, y)?;
    local(h, x, y)?;
    let ticks = amount.clamp(1, 20) * 120;
    let (msg, delta) = match dir {
        "up" => (0x20a, ticks),
        "left" => (0x20e, -ticks),
        "right" => (0x20e, ticks),
        _ => (0x20a, -ticks),
    };
    send(h, msg, (delta as u16 as usize) << 16, pack(x, y)?)
}
pub fn drag(t: &Target, start: (i32, i32), end: (i32, i32)) -> Result<()> {
    t.focus()?;
    let h = surface(t, start.0, start.1)?;
    ensure!(
        surface(t, end.0, end.1)? == h,
        "Secondary drag requires one control"
    );
    let points = (0..=12)
        .map(|i| {
            let x = start.0 + (end.0 - start.0) * i / 12;
            let y = start.1 + (end.1 - start.1) * i / 12;
            local(h, x, y)
        })
        .collect::<Result<Vec<_>>>()?;
    send(h, 0x201, 1, points[0])?;
    let mut last = points[0];
    let result = points.into_iter().try_for_each(|p| {
        ensure!(
            unsafe { GetForegroundWindow() } == t.id,
            "Target lost focus"
        );
        send(h, 0x200, 1, p)?;
        last = p;
        Ok::<(), anyhow::Error>(())
    });
    send(h, 0x202, 0, last)?;
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_coords() {
        assert_eq!(pack(-2, 12).unwrap(), 0x000cfffe);
        assert!(pack(32768, 0).is_err());
    }
    #[test]
    fn missing_target_is_refused() {
        assert!(click(&Target::default(), 1, 1, false, false).is_err());
    }
}
