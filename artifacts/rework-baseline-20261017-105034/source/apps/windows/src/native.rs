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
            let mask = 1 << (button - 1);
            if down {
                s.physical_buttons.fetch_or(mask, SeqCst);
            } else {
                s.physical_buttons.fetch_and(!mask, SeqCst);
            }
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
                    if (s.peer_right.load(Relaxed) && x <= 0)
                        || (!s.peer_right.load(Relaxed) && x >= s.remote_w.load(Relaxed) - 1)
                    {
                        s.remote_y.store(y, Relaxed);
                        s.local();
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
        if mode == LOCAL && w as u32 == WM_MOUSEMOVE && engine::ticks() >= s.cooldown.load(Relaxed)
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
                let since = ctx.edge_since.get();
                let now = engine::ticks();
                if since == 0 {
                    ctx.edge_since.set(now.max(1));
                } else if now.saturating_sub(since) >= s.edge_delay.load(Relaxed) {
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
pub struct Hooks {
    mouse: HHOOK,
    keyboard: HHOOK,
}
impl Hooks {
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
impl Drop for Hooks {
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
pub fn dpi() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}
