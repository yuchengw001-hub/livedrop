use crate::{
    engine::{self, Desktop, Hook, Shared},
    protocol::{Input, Screen, LOCAL, PENDING, RECEIVING, SENDING},
    Result,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    io, ptr,
    sync::{
        atomic::{AtomicIsize, Ordering::*},
        mpsc::SyncSender,
        Arc, Mutex, OnceLock,
    },
};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*},
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
pub const TAG: usize = 0x4c443031;
pub const DRAG_WAKE: u32 = WM_APP + 4;
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn screen() -> Screen {
    unsafe {
        Screen {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}
#[derive(Default)]
struct Held {
    keys: BTreeSet<(u16, u16, bool)>,
    buttons: BTreeSet<u8>,
}
#[derive(Default)]
pub struct WinDesktop {
    pub ole_ready: std::sync::atomic::AtomicBool,
    held: Mutex<Held>,
    pub window: AtomicIsize,
    pub physical: OnceLock<Arc<Shared>>,
}
fn key(vk: u16, scan: u16, extended: bool, down: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: if scan == 0 { vk } else { 0 },
                wScan: scan,
                dwFlags: if scan != 0 { KEYEVENTF_SCANCODE } else { 0 }
                    | if extended { KEYEVENTF_EXTENDEDKEY } else { 0 }
                    | if down { 0 } else { KEYEVENTF_KEYUP },
                time: 0,
                dwExtraInfo: TAG,
            },
        },
    }
}
fn mouse(flags: u32, data: u32, x: i32, y: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: x,
                dy: y,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: TAG,
            },
        },
    }
}
fn send(input: INPUT) -> Result<()> {
    if unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) } != 1 {
        return Err("SendInput rejected; UIPI/protected desktop may block injection".into());
    }
    Ok(())
}
fn button(button: u8, down: bool) -> Result<INPUT> {
    Ok(match button {
        1 => mouse(
            if down {
                MOUSEEVENTF_LEFTDOWN
            } else {
                MOUSEEVENTF_LEFTUP
            },
            0,
            0,
            0,
        ),
        2 => mouse(
            if down {
                MOUSEEVENTF_RIGHTDOWN
            } else {
                MOUSEEVENTF_RIGHTUP
            },
            0,
            0,
            0,
        ),
        3 => mouse(
            if down {
                MOUSEEVENTF_MIDDLEDOWN
            } else {
                MOUSEEVENTF_MIDDLEUP
            },
            0,
            0,
            0,
        ),
        4 | 5 => mouse(
            if down {
                MOUSEEVENTF_XDOWN
            } else {
                MOUSEEVENTF_XUP
            },
            if button == 4 {
                XBUTTON1 as u32
            } else {
                XBUTTON2 as u32
            },
            0,
            0,
        ),
        _ => return Err("invalid mouse button".into()),
    })
}
impl Desktop for WinDesktop {
    fn prepare_local_drag(&self) -> Result<bool> {
        let down = || {
            self.physical
                .get()
                .is_some_and(|s| s.physical_buttons.load(SeqCst) & 1 != 0)
        };
        Ok(down())
    }
    fn begin_local_drag(&self) -> Result<()> {
        send(button(1, true)?)
    }
    fn end_local_drag(&self) -> Result<()> {
        send(button(1, false)?)
    }
    fn notify_drag(&self) {
        let window = self.window.load(SeqCst) as HWND;
        if !window.is_null() {
            unsafe {
                PostMessageW(window, DRAG_WAKE, 0, 0);
            }
        }
    }
    fn native_drag_available(&self) -> bool {
        self.ole_ready.load(SeqCst)
    }
    fn can_switch_drag(&self) -> bool {
        unsafe {
            GetAsyncKeyState(VK_LBUTTON as i32) < 0 && (2..=254).all(|vk| GetAsyncKeyState(vk) >= 0)
        }
    }
    fn cancel_source_drag(&self) -> Result<()> {
        send(key(VK_ESCAPE, 0, false, true))?;
        send(key(VK_ESCAPE, 0, false, false))
    }
    fn can_switch(&self) -> bool {
        if self.physical.get().is_some_and(|s| {
            s.physical_buttons.load(SeqCst) != 0
                || s.physical_keys.iter().any(|v| v.load(SeqCst) != 0)
        }) {
            return false;
        }
        unsafe { (1..=254).all(|key| GetAsyncKeyState(key) >= 0) }
    }
    fn screen(&self) -> Screen {
        screen()
    }
    fn cursor(&self) -> (i32, i32) {
        unsafe {
            let mut p = POINT::default();
            GetCursorPos(&mut p);
            (p.x, p.y)
        }
    }
    fn warp(&self, x: i32, y: i32) -> Result<()> {
        if unsafe { SetCursorPos(x, y) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
    fn inject(&self, event: &Input) -> Result<()> {
        let screen = screen();
        if !event.valid(screen) {
            return Err("invalid native input".into());
        }
        let mut held = self.held.lock().unwrap();
        match *event {
            Input::Move { x, y } => send(mouse(
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                0,
                (x as i64 * 65535 / (screen.width - 1) as i64) as i32,
                (y as i64 * 65535 / (screen.height - 1) as i64) as i32,
            ))?,
            Input::Key {
                vk,
                scan,
                extended,
                down,
            } => {
                let k = (vk, scan, extended);
                if down {
                    held.keys.insert(k);
                } else if !held.keys.contains(&k) {
                    return Ok(());
                }
                send(key(vk, scan, extended, down))?;
                if !down {
                    held.keys.remove(&k);
                }
            }
            Input::Button { button: b, down } => {
                if down {
                    held.buttons.insert(b);
                } else if !held.buttons.contains(&b) {
                    return Ok(());
                }
                send(button(b, down)?)?;
                if !down {
                    held.buttons.remove(&b);
                }
            }
            Input::Wheel { delta, horizontal } => send(mouse(
                if horizontal {
                    MOUSEEVENTF_HWHEEL
                } else {
                    MOUSEEVENTF_WHEEL
                },
                delta as i32 as u32,
                0,
                0,
            ))?,
        }
        Ok(())
    }
    fn release_all(&self) {
        let mut held = self.held.lock().unwrap();
        held.keys.retain(|(vk, scan, ext)| {
            if self.physical.get().is_some_and(|s| {
                s.physical_keys[*vk as usize / 64].load(SeqCst) & (1u64 << (*vk as usize % 64)) != 0
            }) {
                return false;
            }
            send(key(*vk, *scan, *ext, false)).is_err()
        });
        held.buttons.retain(|b| {
            if self
                .physical
                .get()
                .is_some_and(|s| s.physical_buttons.load(SeqCst) & (1 << (*b - 1)) != 0)
            {
                return false;
            }
            button(*b, false).and_then(send).is_err()
        });
    }
    fn clipboard_sequence(&self) -> u64 {
        unsafe { GetClipboardSequenceNumber() as u64 }
    }
    fn clipboard_get(&self) -> Result<Option<String>> {
        unsafe {
            if IsClipboardFormatAvailable(15) != 0 {
                return Ok(None);
            }
            if IsClipboardFormatAvailable(13) == 0 {
                return Ok(None);
            }
            let _guard = ClipboardGuard::open(self.window.load(Relaxed) as HWND)?;
            let handle = GetClipboardData(13);
            if handle.is_null() {
                return Err("clipboard text unavailable".into());
            }
            let size = GlobalSize(handle);
            if size > 131074 {
                return Err("clipboard text exceeds limit".into());
            }
            let pointer = GlobalLock(handle) as *const u16;
            if pointer.is_null() {
                return Err("clipboard memory unavailable".into());
            }
            let words = std::slice::from_raw_parts(pointer, size / 2);
            let end = words.iter().position(|c| *c == 0).unwrap_or(words.len());
            let text = String::from_utf16(&words[..end]);
            GlobalUnlock(handle);
            let text = text?;
            if text.len() > crate::protocol::MAX_TEXT {
                return Err("clipboard UTF-8 text exceeds limit".into());
            }
            Ok(Some(text))
        }
    }
    fn clipboard_set(&self, text: &str) -> Result<()> {
        unsafe {
            if text.len() > crate::protocol::MAX_TEXT || text.contains('\0') {
                return Err("invalid clipboard text".into());
            }
            let data = wide(text);
            let memory = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
            if memory.is_null() {
                return Err("clipboard allocation failed".into());
            }
            let pointer = GlobalLock(memory) as *mut u16;
            if pointer.is_null() {
                GlobalFree(memory);
                return Err("clipboard memory lock failed".into());
            }
            ptr::copy_nonoverlapping(data.as_ptr(), pointer, data.len());
            GlobalUnlock(memory);
            let result = (|| {
                let _guard = ClipboardGuard::open(self.window.load(Relaxed) as HWND)?;
                if EmptyClipboard() == 0 || SetClipboardData(13, memory).is_null() {
                    return Err("clipboard write failed".into());
                }
                Ok(())
            })();
            if result.is_err() {
                GlobalFree(memory);
            }
            result
        }
    }
    fn clipboard_files_get(&self) -> Result<Option<Vec<std::path::PathBuf>>> {
        unsafe {
            use windows_sys::Win32::UI::Shell::DragQueryFileW;
            if IsClipboardFormatAvailable(15) == 0 {
                return Ok(None);
            }
            let _guard = ClipboardGuard::open(self.window.load(Relaxed) as HWND)?;
            let preferred = RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr());
            if preferred != 0 && IsClipboardFormatAvailable(preferred) != 0 {
                let h = GetClipboardData(preferred);
                if !h.is_null() && GlobalSize(h) >= 4 {
                    let p = GlobalLock(h) as *const u32;
                    if !p.is_null() {
                        let effect = ptr::read_unaligned(p);
                        GlobalUnlock(h);
                        if effect & !1 != 0 {
                            return Err("cut clipboard is not supported; use copy".into());
                        }
                    }
                }
            }
            let h = GetClipboardData(15);
            if h.is_null() {
                return Err("file clipboard unavailable".into());
            }
            let count = DragQueryFileW(h, u32::MAX, ptr::null_mut(), 0);
            if count == 0 || count > 100 {
                return Err("file clipboard exceeds limit".into());
            }
            let mut paths = Vec::new();
            for i in 0..count {
                let n = DragQueryFileW(h, i, ptr::null_mut(), 0);
                if n == 0 || n > 32767 {
                    return Err("file clipboard exceeds limit".into());
                }
                let mut text = vec![0u16; n as usize + 1];
                if DragQueryFileW(h, i, text.as_mut_ptr(), n + 1) != n {
                    return Err("file clipboard changed".into());
                }
                let path = std::path::PathBuf::from(String::from_utf16(&text[..n as usize])?);
                if !path.is_absolute() {
                    return Err("invalid file clipboard path".into());
                }
                paths.push(path);
            }
            Ok(Some(paths))
        }
    }
    fn clipboard_files_set(&self, paths: &[std::path::PathBuf]) -> Result<()> {
        use std::os::windows::ffi::OsStrExt;
        if paths.is_empty() || paths.len() > 100 {
            return Err("invalid clipboard roots".into());
        }
        let mut bytes = vec![0u8; 20];
        bytes[..4].copy_from_slice(&20u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&1u32.to_le_bytes());
        for path in paths {
            if !path.is_absolute() {
                return Err("invalid clipboard roots".into());
            }
            let name: Vec<_> = path.as_os_str().encode_wide().collect();
            if name.is_empty() || name.len() > 32767 || name.contains(&0) {
                return Err("invalid clipboard roots".into());
            }
            for word in name.into_iter().chain(Some(0)) {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        if bytes.len() > 1024 * 1024 {
            return Err("file clipboard exceeds limit".into());
        }
        unsafe {
            let allocate = |data: &[u8]| -> Result<*mut std::ffi::c_void> {
                let h = GlobalAlloc(GMEM_MOVEABLE, data.len());
                if h.is_null() {
                    return Err("clipboard allocation failed".into());
                }
                let p = GlobalLock(h);
                if p.is_null() {
                    GlobalFree(h);
                    return Err("clipboard memory unavailable".into());
                }
                ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len());
                GlobalUnlock(h);
                Ok(h)
            };
            let _guard = ClipboardGuard::open(self.window.load(Relaxed) as HWND)?;
            let format = RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr());
            if format == 0 {
                return Err("clipboard format unavailable".into());
            }
            let files = allocate(&bytes)?;
            let effect = match allocate(&1u32.to_le_bytes()) {
                Ok(h) => h,
                Err(e) => {
                    GlobalFree(files);
                    return Err(e);
                }
            };
            if EmptyClipboard() == 0 {
                GlobalFree(files);
                GlobalFree(effect);
                return Err("clipboard write failed".into());
            }
            if SetClipboardData(15, files).is_null() {
                GlobalFree(files);
                GlobalFree(effect);
                return Err("clipboard write failed".into());
            }
            if SetClipboardData(format, effect).is_null() {
                GlobalFree(effect);
                EmptyClipboard();
                return Err("clipboard write failed".into());
            }
            Ok(())
        }
    }
}
struct ClipboardGuard;
impl ClipboardGuard {
    unsafe fn open(owner: HWND) -> Result<Self> {
        if owner.is_null() {
            return Err("clipboard owner window is not ready".into());
        }
        if OpenClipboard(owner) == 0 {
            return Err("clipboard is busy".into());
        }
        Ok(Self)
    }
}
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

struct Context {
    s: Arc<Shared>,
    tx: SyncSender<Hook>,
    edge_since: Cell<u64>,
    mods: Cell<u8>,
    eat_f10: Cell<bool>,
}
thread_local! {static CONTEXT:RefCell<Option<Context>>=const{RefCell::new(None)};}
fn publish(ctx: &Context, event: Hook) -> bool {
    if ctx.tx.try_send(event).is_err() {
        ctx.s.local();
        ctx.s.cut.store(true, SeqCst);
        false
    } else {
        true
    }
}
fn edge_due(since: &Cell<u64>, now: u64, delay: u64) -> bool {
    if delay == 0 {
        since.set(0);
        return true;
    }
    if since.get() == 0 {
        since.set(now.max(1));
        return false;
    }
    now.saturating_sub(since.get()) >= delay
}
unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code != HC_ACTION as i32 {
        return CallNextHookEx(ptr::null_mut(), code, w, l);
    }
    let event = &*(l as *const MSLLHOOKSTRUCT);
    if event.flags & LLMHF_INJECTED != 0 {
        return CallNextHookEx(ptr::null_mut(), code, w, l);
    }
    let blocked = CONTEXT.with(|cell| {
        let ctx = cell.borrow();
        let Some(ctx) = ctx.as_ref() else {
            return false;
        };
        let s = &ctx.s;
        let button_change = match w as u32 {
            WM_LBUTTONDOWN => Some((1, true)),
            WM_LBUTTONUP => Some((1, false)),
            WM_RBUTTONDOWN => Some((2, true)),
            WM_RBUTTONUP => Some((2, false)),
            WM_MBUTTONDOWN => Some((3, true)),
            WM_MBUTTONUP => Some((3, false)),
            WM_XBUTTONDOWN | WM_XBUTTONUP => Some((
                if event.mouseData >> 16 == 1 { 4 } else { 5 },
                w as u32 == WM_XBUTTONDOWN,
            )),
            _ => None,
        };
        if let Some((button, down)) = button_change {
            if button == 1 && s.drag_phase.load(SeqCst) != crate::protocol::DRAG_IDLE {
                crate::diagnostics::trace(
                    "physical-drag-button",
                    [
                        down as u64,
                        s.mode.load(SeqCst) as u64,
                        s.drag_phase.load(SeqCst) as u64,
                    ],
                );
            }
            let mask = 1 << (button - 1);
            if down {
                s.physical_buttons.fetch_or(mask, SeqCst);
            } else {
                s.physical_buttons.fetch_and(!mask, SeqCst);
            }
        }
        if w as u32 == WM_LBUTTONUP && s.drag_phase.load(SeqCst) == crate::protocol::DRAG_PREPARING
        {
            s.drag_cancel.store(true, SeqCst);
        }
        if !s.connected.load(Relaxed) || !s.allow_input.load(Relaxed) || s.locked.load(Relaxed) {
            return false;
        }
        let mode = s.mode.load(SeqCst);
        if mode == RECEIVING {
            s.local();
            return false;
        }
        if mode == SENDING {
            let mapped = match w as u32 {
                WM_MOUSEMOVE => {
                    let x = s.remote_x.load(Relaxed) + event.pt.x - s.anchor_x.load(Relaxed);
                    let y = (s.remote_y.load(Relaxed) + event.pt.y - s.anchor_y.load(Relaxed))
                        .clamp(0, s.remote_h.load(Relaxed) - 1);
                    if ((s.peer_right.load(Relaxed) && x <= 0)
                        || (!s.peer_right.load(Relaxed) && x >= s.remote_w.load(Relaxed) - 1))
                        && !hold_remote_drag(s)
                    {
                        s.remote_y.store(y, Relaxed);
                        // FIFO keeps the preceding button-up ahead of return.
                        // The worker retires the lease after the target accepts
                        // the drop, so returning the mouse cannot abort a copy.
                        publish(ctx, Hook::Return);
                        return true;
                    }
                    let x = x.clamp(0, s.remote_w.load(Relaxed) - 1);
                    s.remote_x.store(x, Relaxed);
                    s.remote_y.store(y, Relaxed);
                    Input::Move { x, y }
                }
                WM_LBUTTONDOWN | WM_LBUTTONUP => Input::Button {
                    button: 1,
                    down: w as u32 == WM_LBUTTONDOWN,
                },
                WM_RBUTTONDOWN | WM_RBUTTONUP => Input::Button {
                    button: 2,
                    down: w as u32 == WM_RBUTTONDOWN,
                },
                WM_MBUTTONDOWN | WM_MBUTTONUP => Input::Button {
                    button: 3,
                    down: w as u32 == WM_MBUTTONDOWN,
                },
                WM_XBUTTONDOWN | WM_XBUTTONUP => Input::Button {
                    button: if event.mouseData >> 16 == 1 { 4 } else { 5 },
                    down: w as u32 == WM_XBUTTONDOWN,
                },
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Input::Wheel {
                    delta: (event.mouseData >> 16) as i16,
                    horizontal: w as u32 == WM_MOUSEHWHEEL,
                },
                _ => return true,
            };
            publish(ctx, Hook::Event(mapped));
            return true;
        }
        if mode == LOCAL
            && !s.native_drag_running.load(SeqCst)
            && w as u32 == WM_MOUSEMOVE
            && engine::ticks() >= s.cooldown.load(Relaxed)
        {
            let bounds = screen();
            let right = s.peer_right.load(Relaxed);
            let at_edge = if right {
                event.pt.x >= bounds.x + bounds.width - 1
            } else {
                event.pt.x <= bounds.x
            };
            let buttons = [
                VK_LBUTTON,
                VK_RBUTTON,
                VK_MBUTTON,
                VK_XBUTTON1,
                VK_XBUTTON2,
                VK_CONTROL,
                VK_MENU,
                VK_SHIFT,
                VK_LWIN,
                VK_RWIN,
            ];
            if at_edge && buttons.iter().all(|vk| GetAsyncKeyState(*vk as i32) >= 0) {
                let now = engine::ticks();
                if edge_due(&ctx.edge_since, now, s.edge_delay.load(Relaxed)) {
                    let fraction = ((event.pt.y - bounds.y).clamp(0, bounds.height - 1) as i64
                        * 65535
                        / (bounds.height - 1) as i64) as u16;
                    if s.mode
                        .compare_exchange(LOCAL, PENDING, SeqCst, SeqCst)
                        .is_ok()
                    {
                        publish(ctx, Hook::Begin { right, fraction });
                    }
                    ctx.edge_since.set(0);
                }
            } else {
                ctx.edge_since.set(0);
            }
        }
        false
    });
    if blocked {
        1
    } else {
        CallNextHookEx(ptr::null_mut(), code, w, l)
    }
}
// Keep forwarding the held pointer into the remote OLE edge target. Returning
// the lease here would destroy Explorer's drag before its real payload is read.
fn hold_remote_drag(s: &Shared) -> bool {
    s.allow_drag.load(Relaxed)
        && s.peer_drag.load(Relaxed)
        && s.physical_buttons.load(SeqCst) & 1 != 0
}
unsafe extern "system" fn keyboard_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code != HC_ACTION as i32 {
        return CallNextHookEx(ptr::null_mut(), code, w, l);
    }
    let event = &*(l as *const KBDLLHOOKSTRUCT);
    if event.flags & LLKHF_INJECTED != 0 {
        return CallNextHookEx(ptr::null_mut(), code, w, l);
    }
    let blocked = CONTEXT.with(|cell| {
        let ctx = cell.borrow();
        let Some(ctx) = ctx.as_ref() else {
            return false;
        };
        let down = event.flags & LLKHF_UP == 0;
        if event.vkCode == VK_ESCAPE as u32
            && down
            && ctx.s.drag_phase.load(SeqCst) != crate::protocol::DRAG_IDLE
        {
            ctx.s.drag_cancel.store(true, SeqCst);
            ctx.s.local();
        }
        if event.vkCode < 256 {
            let index = event.vkCode as usize / 64;
            let mask = 1u64 << (event.vkCode % 64);
            if down {
                ctx.s.physical_keys[index].fetch_or(mask, SeqCst);
            } else {
                ctx.s.physical_keys[index].fetch_and(!mask, SeqCst);
            }
        }
        let bit = match event.vkCode as u16 {
            VK_LCONTROL => 1,
            VK_RCONTROL => 2,
            VK_LMENU => 4,
            VK_RMENU => 8,
            VK_CONTROL => 16,
            VK_MENU => 32,
            _ => 0,
        };
        if bit != 0 {
            let old = ctx.mods.get();
            ctx.mods.set(if down { old | bit } else { old & !bit });
        }
        if event.vkCode == VK_F10 as u32
            && down
            && ctx.mods.get() & 19 != 0
            && ctx.mods.get() & 44 != 0
        {
            ctx.s.local();
            ctx.eat_f10.set(true);
            return true;
        }
        if event.vkCode == VK_F10 as u32 && !down && ctx.eat_f10.replace(false) {
            return true;
        }
        if ctx.s.mode.load(SeqCst) == RECEIVING {
            ctx.s.local();
            return false;
        }
        if ctx.s.mode.load(SeqCst) == SENDING {
            publish(
                ctx,
                Hook::Event(Input::Key {
                    vk: event.vkCode as u16,
                    scan: event.scanCode as u16,
                    extended: event.flags & LLKHF_EXTENDED != 0,
                    down,
                }),
            );
            return true;
        }
        false
    });
    if blocked {
        1
    } else {
        CallNextHookEx(ptr::null_mut(), code, w, l)
    }
}
struct ThreadHooks {
    mouse: HHOOK,
    keyboard: HHOOK,
}
impl ThreadHooks {
    /// Reinstall hooks after a foreign OLE loop. Windows can silently remove a
    /// low-level hook on timeout; keep the user's registered hotkeys and trust.
    pub fn rearm(&mut self, local_return: bool) -> Result<()> {
        unsafe {
            if !self.mouse.is_null() {
                UnhookWindowsHookEx(self.mouse);
                self.mouse = ptr::null_mut();
            }
            if !self.keyboard.is_null() {
                UnhookWindowsHookEx(self.keyboard);
                self.keyboard = ptr::null_mut();
            }
            let module = GetModuleHandleW(ptr::null());
            self.mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
            self.keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0);
            if self.mouse.is_null() || self.keyboard.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            CONTEXT.with(|slot| {
                if let Some(c) = slot.borrow().as_ref() {
                    c.edge_since.set(0);
                    if local_return {
                        c.s.physical_buttons.fetch_and(!1, SeqCst);
                        for vk in 8..=254usize {
                            if GetAsyncKeyState(vk as i32) >= 0 {
                                c.s.physical_keys[vk / 64].fetch_and(!(1u64 << (vk % 64)), SeqCst);
                            }
                        }
                        c.mods.set(0);
                        c.eat_f10.set(false);
                    }
                }
            });
        }
        Ok(())
    }
    pub fn install(s: Arc<Shared>, tx: SyncSender<Hook>) -> Result<Self> {
        unsafe {
            CONTEXT.with(|ctx| {
                *ctx.borrow_mut() = Some(Context {
                    s,
                    tx,
                    edge_since: Cell::new(0),
                    mods: Cell::new(0),
                    eat_f10: Cell::new(false),
                })
            });
            let mut hooks = Self {
                mouse: ptr::null_mut(),
                keyboard: ptr::null_mut(),
            };
            let module = GetModuleHandleW(ptr::null());
            hooks.mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
            if hooks.mouse.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            hooks.keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0);
            if hooks.keyboard.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            if RegisterHotKey(
                ptr::null_mut(),
                0x4c31,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_F10 as u32,
            ) == 0
            {
                return Err("Ctrl+Alt+F10 is occupied; cannot enable safe control".into());
            }
            if RegisterHotKey(
                ptr::null_mut(),
                0x4c32,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_F9 as u32,
            ) == 0
            {
                return Err("Ctrl+Alt+F9 is occupied; cannot enable switch hotkey".into());
            }
            Ok(hooks)
        }
    }
}
impl Drop for ThreadHooks {
    fn drop(&mut self) {
        unsafe {
            if !self.mouse.is_null() {
                UnhookWindowsHookEx(self.mouse);
            }
            if !self.keyboard.is_null() {
                UnhookWindowsHookEx(self.keyboard);
            }
            UnregisterHotKey(ptr::null_mut(), 0x4c31);
            UnregisterHotKey(ptr::null_mut(), 0x4c32);
        }
        CONTEXT.with(|ctx| {
            if let Some(ctx) = ctx.borrow_mut().take() {
                ctx.s.local();
                ctx.s.cut.store(true, SeqCst);
            }
        });
    }
}
// OLE and foreign Shell callbacks may block the GUI STA. Low-level hooks must
// keep pumping on their own thread or Windows can silently remove them and a
// physical mouse-up will never reach the native drag state.
pub struct Hooks {
    thread_id: u32,
    thread: Option<std::thread::JoinHandle<()>>,
    rearm_tx: std::sync::mpsc::Sender<(bool, SyncSender<std::result::Result<(), String>>)>,
}
impl Hooks {
    pub fn install(s: Arc<Shared>, tx: SyncSender<Hook>) -> Result<Self> {
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        const REARM: u32 = WM_APP + 70;
        let parent = unsafe { GetCurrentThreadId() };
        // Ensure the GUI queue exists before the hook thread forwards hotkeys.
        unsafe {
            let mut message = MSG::default();
            PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_NOREMOVE);
        }
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let (rearm_tx, rearm_rx) =
            std::sync::mpsc::channel::<(bool, SyncSender<std::result::Result<(), String>>)>();
        let thread = std::thread::Builder::new()
            .name("livedrop-input".into())
            .spawn(move || unsafe {
                let mut message = MSG::default();
                PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_NOREMOVE);
                let mut hooks = match ThreadHooks::install(s.clone(), tx) {
                    Ok(hooks) => hooks,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error.to_string()));
                        return;
                    }
                };
                if ready_tx.send(Ok(GetCurrentThreadId())).is_err() {
                    return;
                }
                while GetMessageW(&mut message, ptr::null_mut(), 0, 0) > 0 {
                    if message.message == REARM {
                        while let Ok((local, reply)) = rearm_rx.try_recv() {
                            let _ = reply.send(hooks.rearm(local).map_err(|e| e.to_string()));
                        }
                    } else if message.message == WM_HOTKEY {
                        if message.wParam == 0x4c31 {
                            s.local();
                        }
                        PostThreadMessageW(parent, WM_HOTKEY, message.wParam, message.lParam);
                    } else {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            })?;
        match ready_rx.recv()? {
            Ok(thread_id) => Ok(Self {
                thread_id,
                thread: Some(thread),
                rearm_tx,
            }),
            Err(error) => {
                let _ = thread.join();
                Err(error.into())
            }
        }
    }
    pub fn rearm(&mut self, local_return: bool) -> Result<()> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.rearm_tx.send((local_return, tx))?;
        if unsafe { PostThreadMessageW(self.thread_id, WM_APP + 70, 0, 0) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        rx.recv_timeout(std::time::Duration::from_secs(2))?
            .map_err(Into::into)
    }
}
impl Drop for Hooks {
    fn drop(&mut self) {
        unsafe {
            PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
pub fn dpi() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;
    #[test]
    #[ignore = "Installs pass-through hooks and hotkeys on a dedicated thread; no input injected"]
    fn input_thread_handles_emergency_return_while_owner_does_not_pump() {
        let shared = Arc::new(Shared::new(&crate::engine::Settings::default()));
        let (tx, _rx) = std::sync::mpsc::sync_channel(8);
        let mut hooks = Hooks::install(shared.clone(), tx).unwrap();
        assert_ne!(hooks.thread_id, unsafe {
            windows_sys::Win32::System::Threading::GetCurrentThreadId()
        });
        // The owning GUI thread deliberately does not dispatch any messages.
        // This models a slow Shell callback, without injecting system input.
        shared.mode.store(SENDING, SeqCst);
        unsafe {
            assert_ne!(PostThreadMessageW(hooks.thread_id, WM_HOTKEY, 0x4c31, 0), 0);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while shared.mode.load(SeqCst) != LOCAL {
            assert!(
                std::time::Instant::now() < deadline,
                "emergency return depends on GUI pump"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        shared.physical_buttons.store(1, SeqCst);
        hooks.rearm(true).unwrap();
        assert_eq!(shared.physical_buttons.load(SeqCst), 0);
        assert!(!shared.cut.load(SeqCst));
        drop(hooks);
        assert!(shared.cut.load(SeqCst));
        // Ignore the forwarded test hotkey; never dispatch it to another app.
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(
                &mut message,
                ptr::null_mut(),
                WM_HOTKEY,
                WM_HOTKEY,
                PM_REMOVE,
            ) != 0
            {}
        }
    }
    #[test]
    fn held_return_moves_do_not_cancel_native_handoff() {
        let s = Arc::new(Shared::new(&crate::engine::Settings::default()));
        s.connected.store(true, SeqCst);
        s.allow_input.store(true, SeqCst);
        s.allow_drag.store(true, SeqCst);
        s.peer_drag.store(true, SeqCst);
        s.physical_buttons.store(1, SeqCst);
        s.peer_right.store(true, SeqCst);
        s.remote_w.store(1920, SeqCst);
        s.remote_h.store(1080, SeqCst);
        let (tx, rx) = std::sync::mpsc::sync_channel(16);
        CONTEXT.with(|slot| {
            *slot.borrow_mut() = Some(Context {
                s: s.clone(),
                tx,
                edge_since: Cell::new(0),
                mods: Cell::new(0),
                eat_f10: Cell::new(false),
            })
        });
        for phase in [
            crate::protocol::DRAG_IDLE,
            crate::protocol::DRAG_PREPARING,
            crate::protocol::DRAG_ARMING,
            crate::protocol::DRAG_ACTIVE,
        ] {
            s.mode.store(SENDING, SeqCst);
            s.drag_phase.store(phase, SeqCst);
            s.remote_x.store(0, SeqCst);
            let event = MSLLHOOKSTRUCT::default();
            assert_eq!(
                unsafe {
                    mouse_hook(
                        HC_ACTION as i32,
                        WM_MOUSEMOVE as usize,
                        &event as *const _ as isize,
                    )
                },
                1
            );
            assert_eq!(s.mode.load(SeqCst), SENDING);
            assert!(!s.drag_cancel.load(SeqCst));
            assert!(matches!(
                rx.try_recv().unwrap(),
                Hook::Event(Input::Move { .. })
            ));
        }
        CONTEXT.with(|slot| slot.borrow_mut().take());
    }
    #[test]
    #[ignore = "Installs and re-arms pass-through hooks on this test thread; no input injected"]
    fn rearm_restores_hooks_without_revoking_session() {
        let shared = Arc::new(Shared::new(&crate::engine::Settings::default()));
        shared.connected.store(true, SeqCst);
        shared.physical_buttons.store(1, SeqCst);
        let (tx, _) = std::sync::mpsc::sync_channel(8);
        CONTEXT.with(|slot| {
            *slot.borrow_mut() = Some(Context {
                s: shared.clone(),
                tx,
                edge_since: Cell::new(0),
                mods: Cell::new(0),
                eat_f10: Cell::new(false),
            })
        });
        let mut hooks = ThreadHooks {
            mouse: ptr::null_mut(),
            keyboard: ptr::null_mut(),
        };
        hooks.rearm(true).unwrap();
        assert!(!hooks.mouse.is_null() && !hooks.keyboard.is_null());
        assert_eq!(shared.physical_buttons.load(SeqCst) & 1, 0);
        assert!(shared.connected.load(SeqCst));
        assert!(!shared.cut.load(SeqCst));
        hooks.rearm(true).unwrap();
        assert!(shared.connected.load(SeqCst));
        assert!(!shared.cut.load(SeqCst));
    }
    #[test]
    fn local_drag_does_not_inject_after_physical_release() {
        let s = Arc::new(Shared::new(&crate::engine::Settings::default()));
        let native = WinDesktop::default();
        assert!(native.physical.set(s).is_ok());
        assert!(!native.prepare_local_drag().unwrap());
        assert!(native.held.lock().unwrap().buttons.is_empty());
    }
    #[test]
    fn return_edge_waits_for_payload_only_for_consented_held_left_button() {
        let s = Shared::new(&crate::engine::Settings::default());
        s.physical_buttons.store(1, SeqCst);
        assert!(!hold_remote_drag(&s));
        s.allow_drag.store(true, SeqCst);
        s.peer_drag.store(true, SeqCst);
        assert!(hold_remote_drag(&s));
        s.physical_buttons.store(0, SeqCst);
        assert!(!hold_remote_drag(&s));
        s.physical_buttons.store(2, SeqCst);
        assert!(!hold_remote_drag(&s));
        s.physical_buttons.store(1, SeqCst);
        for phase in [
            crate::protocol::DRAG_PREPARING,
            crate::protocol::DRAG_ARMING,
            crate::protocol::DRAG_ACTIVE,
        ] {
            s.drag_phase.store(phase, SeqCst);
            assert!(
                hold_remote_drag(&s),
                "held return pointer must survive handoff phase {phase}"
            );
        }
    }
    #[test]
    fn immediate_edge_fires_on_first_event_and_optional_dwell_is_preserved() {
        let entered = Cell::new(0);
        assert!(edge_due(&entered, 0, 0));
        assert!(edge_due(&entered, 100, 0));
        assert!(!edge_due(&entered, 200, 60));
        assert!(!edge_due(&entered, 259, 60));
        assert!(edge_due(&entered, 260, 60));
        entered.set(0); // leaving the edge resets the optional dwell
        assert!(!edge_due(&entered, 300, 60));
    }
}
