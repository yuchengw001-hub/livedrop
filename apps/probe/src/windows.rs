use std::io;
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static MOUSE: AtomicUsize = AtomicUsize::new(0);
static KEYBOARD: AtomicUsize = AtomicUsize::new(0);
static OWN_MOUSE: AtomicUsize = AtomicUsize::new(0);
static OWN_KEYS: AtomicUsize = AtomicUsize::new(0);
static OWN_KEY_DOWN: AtomicUsize = AtomicUsize::new(0);
static OWN_KEY_UP: AtomicUsize = AtomicUsize::new(0);
static HOTKEYS: AtomicUsize = AtomicUsize::new(0);
const TAG: usize = 0x4c445030;
const HOTKEY_ID: i32 = 0x4c44;

// These callbacks only count categories. They never log or suppress physical input.
unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let e = &*(l as *const MSLLHOOKSTRUCT);
        if e.flags & LLMHF_INJECTED == 0 {
            MOUSE.fetch_add(1, Ordering::Relaxed);
        } else if e.dwExtraInfo == TAG {
            OWN_MOUSE.fetch_add(1, Ordering::Relaxed);
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}
unsafe extern "system" fn keyboard_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let e = &*(l as *const KBDLLHOOKSTRUCT);
        if e.flags & LLKHF_INJECTED == 0 {
            KEYBOARD.fetch_add(1, Ordering::Relaxed);
        } else if e.dwExtraInfo == TAG {
            OWN_KEYS.fetch_add(1, Ordering::Relaxed);
            if e.flags & LLKHF_UP != 0 {
                OWN_KEY_UP.fetch_add(1, Ordering::Relaxed);
            } else {
                OWN_KEY_DOWN.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w, l)
}
struct Hooks {
    mouse: HHOOK,
    keyboard: HHOOK,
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
            UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
        }
    }
}
unsafe fn hooks() -> io::Result<Hooks> {
    let module = GetModuleHandleW(std::ptr::null());
    let mut hooks = Hooks {
        mouse: std::ptr::null_mut(),
        keyboard: std::ptr::null_mut(),
    };
    hooks.mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
    if hooks.mouse.is_null() {
        return Err(io::Error::last_os_error());
    }
    hooks.keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0);
    if hooks.keyboard.is_null() {
        return Err(io::Error::last_os_error());
    }
    if RegisterHotKey(
        std::ptr::null_mut(),
        HOTKEY_ID,
        MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
        VK_F10 as u32,
    ) == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(hooks)
}
unsafe extern "system" fn monitor_info(monitor: HMONITOR, _: HDC, _: *mut RECT, _: LPARAM) -> i32 {
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(monitor, &mut info) == 0 {
        return 0;
    }
    let mut x = 0;
    let mut y = 0;
    let dpi_result = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    println!(
        "monitor physical_bounds=({},{})-({},{}) primary={} dpi_query={} dpi=({},{})",
        info.rcMonitor.left,
        info.rcMonitor.top,
        info.rcMonitor.right,
        info.rcMonitor.bottom,
        info.dwFlags & MONITORINFOF_PRIMARY != 0,
        dpi_result,
        x,
        y
    );
    1
}
unsafe fn inspect() -> io::Result<()> {
    // Must run before any GUI. Failure is reported; no assumption of DPI awareness.
    if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
        return Err(io::Error::last_os_error());
    }
    println!("platform=windows dpi_awareness=per-monitor-v2");
    if EnumDisplayMonitors(
        std::ptr::null_mut(),
        std::ptr::null(),
        Some(monitor_info),
        0,
    ) == 0
    {
        return Err(io::Error::last_os_error());
    }
    println!("limitations=UIPI, secure desktop, login screen; no elevation requested");
    Ok(())
}
unsafe fn pump(duration: Duration) -> bool {
    let until = Instant::now() + duration;
    while Instant::now() < until {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            if msg.message == WM_HOTKEY && msg.wParam == HOTKEY_ID as usize {
                HOTKEYS.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            if msg.message == WM_QUIT {
                return false;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}
unsafe fn inject_mouse() -> io::Result<()> {
    // A short symmetric motion avoids Windows dropping a zero-distance event.
    // No clicks; MOVE_NOCOALESCE preserves both tagged events for observation.
    let event = |dx| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy: 0,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE,
                time: 0,
                dwExtraInfo: TAG,
            },
        },
    };
    let events = [event(1), event(-1)];
    if SendInput(2, events.as_ptr(), std::mem::size_of::<INPUT>() as i32) != 2 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
unsafe fn inject_keyboard() -> io::Result<()> {
    if GetAsyncKeyState(VK_F24 as i32) < 0 {
        return Err(io::Error::other("F24 already held; no test input sent"));
    }
    let event = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_F24,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: TAG,
            },
        },
    };
    let events = [event(0), event(KEYEVENTF_KEYUP)];
    let sent = SendInput(2, events.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    if sent != 2 {
        let error = io::Error::last_os_error();
        // Best-effort release even if SendInput accepted only the down event.
        let release = event(KEYEVENTF_KEYUP);
        if SendInput(1, &release, std::mem::size_of::<INPUT>() as i32) != 1 {
            eprintln!(
                "F24 release failed; release F24 physically if held. Input test is incomplete."
            );
        }
        return Err(error);
    }
    Ok(())
}

fn key_input(key: u16, down: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: if down { 0 } else { KEYEVENTF_KEYUP },
                time: 0,
                dwExtraInfo: TAG,
            },
        },
    }
}
unsafe fn send_key(key: u16, down: bool) -> io::Result<()> {
    if SendInput(
        1,
        &key_input(key, down),
        std::mem::size_of::<INPUT>() as i32,
    ) != 1
    {
        return Err(io::Error::other(format!(
            "SendInput failed (UIPI may not report a specific error): {}",
            io::Error::last_os_error()
        )));
    }
    Ok(())
}
/// Best-effort cleanup on all ordinary error/unwind paths. Only keys introduced
/// by this local test are tracked. A forcibly killed process is a separate risk.
#[derive(Default)]
struct OwnedKeys(Vec<u16>);
impl OwnedKeys {
    unsafe fn press(&mut self, key: u16) -> io::Result<()> {
        if GetAsyncKeyState(key as i32) < 0 {
            return Err(io::Error::other(
                "test key already held; refusing to interfere",
            ));
        }
        self.0.push(key);
        send_key(key, true)
    }
    unsafe fn release(&mut self, key: u16) -> io::Result<()> {
        if !self.0.contains(&key) {
            return Err(io::Error::other("release does not belong to this probe"));
        }
        send_key(key, false)?;
        self.0.retain(|k| *k != key);
        Ok(())
    }
}
impl Drop for OwnedKeys {
    fn drop(&mut self) {
        unsafe {
            for key in self.0.iter().rev() {
                if send_key(*key, false).is_err() {
                    eprintln!("Native test key cleanup failed; local test incomplete");
                }
            }
        }
    }
}
unsafe fn apply_releases(
    keys: &mut OwnedKeys,
    releases: Vec<livedrop_input_core::Pressed>,
) -> io::Result<()> {
    for release in releases {
        match release {
            livedrop_input_core::Pressed::Key(key) => keys.release(key)?,
            livedrop_input_core::Pressed::Mouse(_) => {
                return Err(io::Error::other(
                    "mouse-button recovery is not part of this local test",
                ))
            }
        }
    }
    Ok(())
}
unsafe fn recovery_case(reason: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use livedrop_input_core::{ControlSession, Pressed};
    let before_down = OWN_KEY_DOWN.load(Ordering::Relaxed);
    let before_up = OWN_KEY_UP.load(Ordering::Relaxed);
    // The loopback socket only generates a local loss-of-connection signal.
    // It does not accept remote key instructions or bypass the TLS trust model.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let peer = TcpStream::connect(listener.local_addr()?)?;
    let (mut socket, _) = listener.accept()?;
    socket.set_nonblocking(true)?;
    let mut session = ControlSession::default();
    session.activate(true, true, Instant::now())?;
    session.press(Pressed::Key(VK_F24))?;
    let mut keys = OwnedKeys::default();
    keys.press(VK_F24)?;
    // Native down must be observed AND reflected in async state before inducing loss.
    if !pump(Duration::from_millis(30)) {
        return Err("emergency return during recovery test".into());
    }
    if GetAsyncKeyState(VK_F24 as i32) >= 0
        || OWN_KEY_DOWN.load(Ordering::Relaxed) != before_down + 1
    {
        return Err("F24 down was not observed before recovery trigger".into());
    }
    let peer = if reason == "eof" {
        drop(peer);
        None
    } else {
        Some(peer)
    };
    let deadline = Instant::now() + Duration::from_millis(500);
    while session.is_remote() {
        if !pump(Duration::from_millis(2)) {
            apply_releases(&mut keys, session.return_local())?;
            return Err("emergency return during recovery test".into());
        }
        match socket.read(&mut [0; 1]) {
            Ok(0) => {
                if reason != "eof" {
                    return Err("unexpected disconnect in timeout case".into());
                }
                apply_releases(&mut keys, session.return_local())?;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if reason == "timeout" {
                    apply_releases(
                        &mut keys,
                        session.tick(Instant::now(), Duration::from_millis(100)),
                    )?;
                }
            }
            Err(e) => return Err(e.into()),
            Ok(_) => return Err("unexpected data in local recovery test".into()),
        }
        if Instant::now() >= deadline {
            return Err("native recovery missed deadline".into());
        }
    }
    if !pump(Duration::from_millis(30)) {
        return Err("emergency return after recovery".into());
    }
    if OWN_KEY_UP.load(Ordering::Relaxed) != before_up + 1
        || GetAsyncKeyState(VK_F24 as i32) < 0
        || !keys.0.is_empty()
    {
        return Err("native recovery did not release F24".into());
    }
    drop(peer);
    println!("PASS: local {reason} -> native F24 release observed, final state up");
    Ok(())
}
unsafe fn hotkey_case() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Never release an existing physical modifier. Refuse test if any are held.
    for key in [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_F10] {
        if GetAsyncKeyState(key as i32) < 0 {
            return Err("release modifiers/F10 before the hotkey test".into());
        }
    }
    let before = HOTKEYS.load(Ordering::Relaxed);
    let mut guard = OwnedKeys(vec![VK_CONTROL, VK_MENU, VK_F10]);
    let events = [
        key_input(VK_CONTROL, true),
        key_input(VK_MENU, true),
        key_input(VK_F10, true),
        key_input(VK_F10, false),
        key_input(VK_MENU, false),
        key_input(VK_CONTROL, false),
    ];
    if SendInput(
        events.len() as u32,
        events.as_ptr(),
        std::mem::size_of::<INPUT>() as i32,
    ) != events.len() as u32
    {
        return Err("hotkey injection incomplete; cleanup attempted".into());
    }
    guard.0.clear();
    if pump(Duration::from_millis(500)) || HOTKEYS.load(Ordering::Relaxed) != before + 1 {
        return Err("OS emergency WM_HOTKEY was not observed".into());
    }
    for key in [VK_CONTROL, VK_MENU, VK_F10] {
        if GetAsyncKeyState(key as i32) < 0 {
            return Err("hotkey modifier release not observed".into());
        }
    }
    println!("PASS: injected Ctrl+Alt+F10 -> OS WM_HOTKEY observed, modifiers released");
    Ok(())
}
unsafe fn error_cleanup_case() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let before_down = OWN_KEY_DOWN.load(Ordering::Relaxed);
    let before_up = OWN_KEY_UP.load(Ordering::Relaxed);
    let outcome = (|| -> io::Result<()> {
        let mut key = OwnedKeys::default();
        key.press(VK_F24)?;
        if !pump(Duration::from_millis(30)) || GetAsyncKeyState(VK_F24 as i32) >= 0 {
            return Err(io::Error::other("test interrupted before controlled fault"));
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "controlled probe fault",
        ))
        // `key` must release F24 while propagating this ordinary error.
    })();
    if outcome.as_ref().err().map(io::Error::kind) != Some(io::ErrorKind::InvalidData) {
        return Err("error cleanup test did not reach controlled fault".into());
    }
    if !pump(Duration::from_millis(30))
        || OWN_KEY_DOWN.load(Ordering::Relaxed) != before_down + 1
        || OWN_KEY_UP.load(Ordering::Relaxed) != before_up + 1
        || GetAsyncKeyState(VK_F24 as i32) < 0
    {
        return Err("error-path native key cleanup failed".into());
    }
    println!("PASS: ordinary error path -> native F24 release observed, final state up");
    Ok(())
}
pub fn run(command: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    unsafe {
        inspect()?;
        if command == "inspect" {
            return Ok(());
        }
        if command == "request-permissions" {
            println!("Windows: no macOS-style permission grant. Use normal user desktop; UIPI remains enforced.");
            return Ok(());
        }
        println!("Local native probe only; no remote control. Ctrl+Alt+F10 ends this probe.");
        if command == "keyboard-test" || command == "safety-test" {
            println!("Controlled native test: F24 down/up; safety-test also injects Ctrl+Alt+F10. Close test-key bindings. Type TEST then Enter.");
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            if line.trim() != "TEST" {
                return Err("native test cancelled".into());
            }
        }
        let _hooks = hooks()?;
        match command {
            "capture" => {
                println!("Observe for 10 seconds; only aggregate event counts retained.");
                if !pump(Duration::from_secs(10)) {
                    return Err("probe stopped by emergency hotkey".into());
                }
            }
            "inject-test" => {
                inject_mouse()?;
                if !pump(Duration::from_millis(500)) {
                    return Err("probe stopped by emergency hotkey".into());
                }
                if OWN_MOUSE.load(Ordering::Relaxed) == 0 {
                    return Err(
                        "SendInput returned success but hook did not observe tagged mouse event"
                            .into(),
                    );
                }
            }
            "keyboard-test" => {
                inject_keyboard()?;
                if !pump(Duration::from_millis(500)) {
                    return Err("probe stopped by emergency hotkey".into());
                }
                if OWN_KEY_DOWN.load(Ordering::Relaxed) != 1
                    || OWN_KEY_UP.load(Ordering::Relaxed) != 1
                    || GetAsyncKeyState(VK_F24 as i32) < 0
                {
                    return Err("F24 down/up not both observed".into());
                }
            }
            "safety-test" => {
                recovery_case("eof")?;
                recovery_case("timeout")?;
                error_cleanup_case()?;
                hotkey_case()?;
                drop(_hooks);
                // Re-registering after destruction proves hotkey resource cleanup.
                let _fresh_hooks = hooks()?;
                println!("PASS: hooks and emergency hotkey can be registered again after cleanup");
            }
            _ => return Err("unknown native command".into()),
        }
        println!(
            "counts physical_mouse={} physical_keyboard={} tagged_mouse={} tagged_keyboard={}",
            MOUSE.load(Ordering::Relaxed),
            KEYBOARD.load(Ordering::Relaxed),
            OWN_MOUSE.load(Ordering::Relaxed),
            OWN_KEYS.load(Ordering::Relaxed)
        );
        println!(
            "tagged_key_down={} tagged_key_up={}",
            OWN_KEY_DOWN.load(Ordering::Relaxed),
            OWN_KEY_UP.load(Ordering::Relaxed)
        );
        println!("PASS: probe completed; hooks/hotkey removed on exit. Physical input was never blocked.");
        Ok(())
    }
}
