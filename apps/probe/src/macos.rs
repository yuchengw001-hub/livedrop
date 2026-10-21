//! Raw platform probe, deliberately independent of any cross-platform input library.
//! Must be compiled and exercised on a real Mac before claiming support.
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

type Ref = *mut c_void;
#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}
#[repr(C)]
struct Rect {
    origin: Point,
    size: Size,
}
type Callback = unsafe extern "C" fn(Ref, u32, Ref, Ref) -> Ref;
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> Rect;
    fn CGDisplayPixelsWide(display: u32) -> usize;
    fn CGDisplayPixelsHigh(display: u32) -> usize;
    fn CGEventTapCreate(
        location: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: Callback,
        info: Ref,
    ) -> Ref;
    fn CGEventTapEnable(tap: Ref, enabled: bool);
    fn CGEventCreate(source: Ref) -> Ref;
    fn CGEventGetLocation(event: Ref) -> Point;
    fn CGEventCreateMouseEvent(source: Ref, kind: u32, position: Point, button: u32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventGetIntegerValueField(event: Ref, field: u32) -> i64;
    fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    fn CGEventGetFlags(event: Ref) -> u64;
    fn CGEventPost(location: u32, event: Ref);
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: Ref;
    fn CFRelease(object: Ref);
    fn CFMachPortCreateRunLoopSource(allocator: Ref, port: Ref, order: isize) -> Ref;
    fn CFMachPortInvalidate(port: Ref);
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: Ref);
    fn CFRunLoopRemoveSource(run_loop: Ref, source: Ref, mode: Ref);
    fn CFRunLoopRunInMode(mode: Ref, seconds: f64, return_after_source: u8) -> i32;
}
const TAG: i64 = 0x4c445030;
const SOURCE_USER_DATA: u32 = 42;
static PHYSICAL_MOUSE: AtomicUsize = AtomicUsize::new(0);
static PHYSICAL_KEYS: AtomicUsize = AtomicUsize::new(0);
static OWN_MOUSE: AtomicUsize = AtomicUsize::new(0);
static OWN_KEYS: AtomicUsize = AtomicUsize::new(0);
static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn callback(_: Ref, kind: u32, event: Ref, _: Ref) -> Ref {
    if kind >= 0xffff_fffe {
        STOP.store(true, Ordering::Relaxed);
        return event;
    }
    if event.is_null() {
        return event;
    }
    let own = CGEventGetIntegerValueField(event, SOURCE_USER_DATA) == TAG;
    if kind == 10 || kind == 11 || kind == 12 {
        if own {
            OWN_KEYS.fetch_add(1, Ordering::Relaxed);
        } else {
            PHYSICAL_KEYS.fetch_add(1, Ordering::Relaxed);
        }
        let flags = CGEventGetFlags(event);
        if !own
            && kind == 10
            && CGEventGetIntegerValueField(event, 9) == 109
            && flags & ((1 << 18) | (1 << 19)) == ((1 << 18) | (1 << 19))
        {
            STOP.store(true, Ordering::Relaxed);
        }
    } else if own {
        OWN_MOUSE.fetch_add(1, Ordering::Relaxed);
    } else {
        PHYSICAL_MOUSE.fetch_add(1, Ordering::Relaxed);
    }
    event // Never suppress physical events in this feasibility probe.
}
struct Tap {
    port: Ref,
    source: Ref,
}
impl Drop for Tap {
    fn drop(&mut self) {
        unsafe {
            CGEventTapEnable(self.port, false);
            CFRunLoopRemoveSource(CFRunLoopGetCurrent(), self.source, kCFRunLoopDefaultMode);
            CFMachPortInvalidate(self.port);
            CFRelease(self.source);
            CFRelease(self.port);
        }
    }
}
unsafe fn tap() -> Result<Tap, &'static str> {
    // Active-capable session tap; callback intentionally returns all events unchanged.
    let mask = [1u32, 2, 3, 4, 5, 6, 7, 10, 11, 12, 22, 25, 26, 27]
        .iter()
        .fold(0u64, |m, k| m | (1u64 << k));
    let port = CGEventTapCreate(1, 0, 0, mask, callback, std::ptr::null_mut());
    if port.is_null() {
        return Err("CGEventTapCreate denied; check Accessibility/Input Monitoring and restart");
    }
    let source = CFMachPortCreateRunLoopSource(std::ptr::null_mut(), port, 0);
    if source.is_null() {
        CFMachPortInvalidate(port);
        CFRelease(port);
        return Err("cannot create event tap run loop source");
    }
    CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopDefaultMode);
    CGEventTapEnable(port, true);
    Ok(Tap { port, source })
}
unsafe fn pump(duration: Duration) -> Result<(), &'static str> {
    let until = Instant::now() + duration;
    while Instant::now() < until {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, 1);
        if STOP.load(Ordering::Relaxed) {
            return Err("emergency return or event tap disabled; probe stopped");
        }
        if !AXIsProcessTrusted() || !CGPreflightPostEventAccess() {
            return Err("permission revoked during probe");
        }
    }
    Ok(())
}
unsafe fn post(event: Ref) -> Result<(), &'static str> {
    if event.is_null() {
        return Err("cannot allocate input event");
    }
    CGEventSetIntegerValueField(event, SOURCE_USER_DATA, TAG);
    CGEventPost(1, event);
    CFRelease(event);
    Ok(())
}
pub fn run(command: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    unsafe {
        if command == "safety-test" {
            return Err(
                "safety-test is Windows-only; macOS native recovery has not been validated".into(),
            );
        }
        println!(
            "platform=macos accessibility={} input_monitoring={} post_access={}",
            AXIsProcessTrusted(),
            CGPreflightListenEventAccess(),
            CGPreflightPostEventAccess()
        );
        let mut count = 0;
        if CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut count) != 0 {
            return Err("display enumeration failed".into());
        }
        let mut displays = vec![0; count as usize];
        if CGGetActiveDisplayList(count, displays.as_mut_ptr(), &mut count) != 0 {
            return Err("display enumeration failed".into());
        }
        for id in displays.into_iter().take(count as usize) {
            let b = CGDisplayBounds(id);
            println!(
                "display={id} logical_bounds=({},{},{},{}) pixels=({},{})",
                b.origin.x,
                b.origin.y,
                b.size.width,
                b.size.height,
                CGDisplayPixelsWide(id),
                CGDisplayPixelsHigh(id)
            );
        }
        if command == "inspect" {
            return Ok(());
        }
        if command == "request-permissions" {
            println!("macOS will ask for consent. Accessibility must also be enabled manually in System Settings > Privacy & Security. Re-run inspect after granting/revoking. No permission is silently granted.");
            println!(
                "listen_request={} post_request={}",
                CGRequestListenEventAccess(),
                CGRequestPostEventAccess()
            );
            return Ok(());
        }
        if !AXIsProcessTrusted() || !CGPreflightListenEventAccess() || !CGPreflightPostEventAccess()
        {
            return Err("permissions missing; use request-permissions then grant in System Settings and re-run inspect".into());
        }
        if command == "keyboard-test" {
            println!("F20 down/up may activate an F20 binding. Type TEST then Enter to proceed.");
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            if line.trim() != "TEST" {
                return Err("keyboard test cancelled".into());
            }
        }
        println!("Local probe; physical input always passes through. Ctrl+Option+F10 stops; auto-exit <=10s.");
        let _tap = tap()?;
        match command {
            "capture" => pump(Duration::from_secs(10))?,
            "inject-test" => {
                let current = CGEventCreate(std::ptr::null_mut());
                if current.is_null() {
                    return Err("cannot read current pointer".into());
                }
                let position = CGEventGetLocation(current);
                CFRelease(current);
                post(CGEventCreateMouseEvent(
                    std::ptr::null_mut(),
                    5,
                    position,
                    0,
                ))?;
                pump(Duration::from_millis(500))?;
                if OWN_MOUSE.load(Ordering::Relaxed) == 0 {
                    return Err("posted mouse event not observed".into());
                }
            }
            "keyboard-test" => {
                // Allocate release first so allocation failure cannot strand a down event.
                let up = CGEventCreateKeyboardEvent(std::ptr::null_mut(), 90, false);
                if up.is_null() {
                    return Err("cannot allocate key release".into());
                }
                let down = CGEventCreateKeyboardEvent(std::ptr::null_mut(), 90, true);
                if down.is_null() {
                    CFRelease(up);
                    return Err("cannot allocate key down".into());
                }
                post(down)?;
                post(up)?;
                pump(Duration::from_millis(500))?;
                if OWN_KEYS.load(Ordering::Relaxed) < 2 {
                    return Err("posted key down/up not both observed".into());
                }
            }
            _ => return Err("unknown native command".into()),
        }
        println!(
            "counts physical_mouse={} physical_keyboard={} tagged_mouse={} tagged_keyboard={}",
            PHYSICAL_MOUSE.load(Ordering::Relaxed),
            PHYSICAL_KEYS.load(Ordering::Relaxed),
            OWN_MOUSE.load(Ordering::Relaxed),
            OWN_KEYS.load(Ordering::Relaxed)
        );
        println!(
            "PASS: local probe complete; event tap removed on exit; no remote control enabled"
        );
        Ok(())
    }
}
