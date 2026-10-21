//! C ABI for the real production core. Tested with native-independent callbacks;
//! compiling this on Windows does not verify AppKit/TCC or a Mac executable.
#![allow(clippy::missing_safety_doc)] // The FFI ownership contract is in LiveDropCore.h.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use livedrop_session_core::{
    engine::*,
    link::{Identity, Peer},
    protocol::{Input, Screen, LOCAL, PENDING, RECEIVING, SENDING},
    Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    ffi::{c_char, c_void, CStr, CString},
    panic::{catch_unwind, AssertUnwindSafe},
    path::PathBuf,
    sync::{atomic::Ordering::*, Arc, Mutex},
    time::Instant,
};

type Invoke = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char;
type Release = unsafe extern "C" fn(*mut c_void, *mut c_char);
struct Native {
    context: usize,
    invoke: Invoke,
    release: Release,
}
impl Native {
    fn call(&self, request: Value) -> Result<Value> {
        let request = CString::new(serde_json::to_vec(&request)?)?;
        let response = unsafe { (self.invoke)(self.context as _, request.as_ptr()) };
        if response.is_null() {
            return Err("native callback unavailable".into());
        }
        let bytes = unsafe { CStr::from_ptr(response).to_bytes().to_vec() };
        unsafe {
            (self.release)(self.context as _, response);
        }
        if bytes.len() > 1024 * 1024 {
            return Err("native response exceeds limit".into());
        }
        let v: Value = serde_json::from_slice(&bytes)?;
        if v.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err("native operation denied or failed".into());
        }
        Ok(v.get("value").cloned().unwrap_or(Value::Null))
    }
}
impl Desktop for Native {
    fn screen(&self) -> Screen {
        self.call(json!({"op":"screen"}))
            .ok()
            .and_then(|v| serde_json::from_value(v).ok())
            .filter(|v: &Screen| v.valid())
            .unwrap_or(Screen {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            })
    }
    fn cursor(&self) -> (i32, i32) {
        self.call(json!({"op":"cursor"}))
            .ok()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or((0, 0))
    }
    fn can_switch(&self) -> bool {
        self.call(json!({"op":"can_switch"}))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
    fn warp(&self, x: i32, y: i32) -> Result<()> {
        self.call(json!({"op":"warp","x":x,"y":y})).map(|_| ())
    }
    fn inject(&self, event: &Input) -> Result<()> {
        self.call(json!({"op":"inject","event":event})).map(|_| ())
    }
    fn release_all(&self) {
        let _ = self.call(json!({"op":"release_all"}));
    }
    fn clipboard_sequence(&self) -> u64 {
        self.call(json!({"op":"clipboard_sequence"}))
            .ok()
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
    }
    fn clipboard_get(&self) -> Result<Option<String>> {
        Ok(serde_json::from_value(
            self.call(json!({"op":"clipboard_get"}))?,
        )?)
    }
    fn clipboard_set(&self, text: &str) -> Result<()> {
        self.call(json!({"op":"clipboard_set","text":text}))
            .map(|_| ())
    }
    fn clipboard_files_get(&self) -> Result<Option<Vec<PathBuf>>> {
        Ok(serde_json::from_value(
            self.call(json!({"op":"clipboard_files_get"}))?,
        )?)
    }
    fn clipboard_files_set(&self, paths: &[PathBuf]) -> Result<()> {
        self.call(json!({"op":"clipboard_files_set","paths":paths}))
            .map(|_| ())
    }
    // Finder dragging is deliberately unavailable until the AppKit adapter is
    // connected and physically tested. Never advertise Win32 OLE as Mac support.
}
#[derive(Serialize, Deserialize)]
struct Profile {
    identity: Identity,
    settings: Settings,
    peer: Option<Peer>,
}
struct Handle {
    engine: Engine,
    settings: Mutex<Settings>,
    native: Arc<Native>,
    capture: Mutex<Capture>,
}
#[derive(Default)]
struct Capture {
    buttons: u8,
    keys: std::collections::BTreeSet<u16>,
    edge_since: Option<Instant>,
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum UserCommand {
    Connect,
    Disconnect,
    Return,
    Forget,
    Settings { settings: Settings },
    Pair { code: String, fingerprint: String },
    Files { paths: Vec<PathBuf> },
    Accept { id: String, yes: bool },
    Cancel { id: String },
    Clipboard,
    Switch,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Physical {
    Move { x: i32, y: i32 },
    Button { button: u8, down: bool },
    Key { vk: u16, down: bool },
    Wheel { delta: i16, horizontal: bool },
}
fn encode(value: Value) -> *mut c_char {
    CString::new(value.to_string())
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}
unsafe fn read(pointer: *const c_char, max: usize) -> Result<String> {
    if pointer.is_null() {
        return Err("null argument".into());
    }
    let value = CStr::from_ptr(pointer).to_str()?;
    if value.len() > max {
        return Err("argument exceeds limit".into());
    }
    Ok(value.to_owned())
}
#[no_mangle]
pub extern "C" fn ld_profile_new() -> *mut c_char {
    catch_unwind(|| {
        let identity = Identity::generate().ok()?;
        serde_json::to_value(Profile {
            identity,
            settings: Settings::default(),
            peer: None,
        })
        .ok()
        .map(encode)
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn ld_local_info(profile: *const c_char) -> *mut c_char {
    catch_unwind(|| -> Result<*mut c_char> {
        let p: Profile = serde_json::from_str(&read(profile, 65536)?)?;
        let peer = Peer {
            name: p.settings.name,
            address: p.settings.listen,
            cert: STANDARD.encode(&p.identity.cert),
        };
        Ok(encode(
            json!({"code":peer.code()?,"fingerprint":p.identity.fingerprint()}),
        ))
    })
    .ok()
    .and_then(std::result::Result::ok)
    .unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn ld_peer_preview(code: *const c_char) -> *mut c_char {
    catch_unwind(|| -> Result<*mut c_char> {
        let p = Peer::parse(&read(code, 8192)?)?;
        Ok(encode(
            json!({"name":p.name,"address":p.address.to_string(),"fingerprint":p.fingerprint()?}),
        ))
    })
    .ok()
    .and_then(std::result::Result::ok)
    .unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn ld_start(
    profile: *const c_char,
    context: *mut c_void,
    invoke: Invoke,
    release: Release,
) -> *mut c_void {
    catch_unwind(|| -> Result<*mut c_void> {
        let mut p: Profile = serde_json::from_str(&read(profile, 65536)?)?;
        if !p.settings.receive_dir.is_absolute()
            || !livedrop_session_core::link::lan(p.settings.listen.ip())
            || p.settings.listen.port() == 0
        {
            return Err("invalid local settings".into());
        }
        p.settings.allow_input = false;
        p.settings.allow_drag = false;
        if let Some(peer) = &p.peer {
            Peer::parse(&peer.code()?)?;
        }
        let native = Arc::new(Native {
            context: context as usize,
            invoke,
            release,
        });
        let screen: Screen = serde_json::from_value(native.call(json!({"op":"screen"}))?)?;
        if !screen.valid() {
            return Err("screen unavailable".into());
        }
        let engine = Engine::start(p.identity, p.settings.clone(), p.peer, native.clone());
        engine.shared.ui_watchdog.store(true, SeqCst);
        Ok(Box::into_raw(Box::new(Handle {
            engine,
            settings: Mutex::new(p.settings),
            native,
            capture: Mutex::new(Capture::default()),
        })) as _)
    })
    .ok()
    .and_then(std::result::Result::ok)
    .unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn ld_command(handle: *mut c_void, command: *const c_char) -> bool {
    catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        let h = (handle as *mut Handle).as_ref().ok_or("null handle")?;
        let command: UserCommand = serde_json::from_str(&read(command, 65536)?)?;
        let c = match command {
            UserCommand::Connect => Command::Connect,
            UserCommand::Disconnect => Command::Disconnect,
            UserCommand::Forget => Command::Forget,
            UserCommand::Return => {
                h.engine.shared.local();
                return Ok(());
            }
            UserCommand::Settings { mut settings } => {
                if !settings.receive_dir.is_absolute()
                    || !livedrop_session_core::link::lan(settings.listen.ip())
                    || settings.listen.port() == 0
                    || settings.clipboard > 4
                {
                    return Err("invalid settings".into());
                }
                settings.allow_drag = false;
                if settings.allow_input
                    && !h
                        .native
                        .call(json!({"op":"permissions"}))?
                        .as_bool()
                        .unwrap_or(false)
                {
                    return Err("permission required".into());
                }
                *h.settings.lock().unwrap() = settings.clone();
                Command::Settings(settings)
            }
            UserCommand::Pair { code, fingerprint } => {
                let p = Peer::parse(&code)?;
                if p.fingerprint()? != fingerprint {
                    return Err("fingerprint mismatch".into());
                }
                Command::Pair(p)
            }
            UserCommand::Files { paths } => {
                if paths.is_empty() || paths.len() > 100 || paths.iter().any(|p| !p.is_absolute()) {
                    return Err("invalid file list".into());
                }
                Command::Files(paths)
            }
            UserCommand::Accept { id, yes } => Command::Accept(id, yes),
            UserCommand::Cancel { id } => Command::Cancel(id),
            UserCommand::Clipboard => Command::Clipboard,
            UserCommand::Switch => {
                if h.engine.shared.connected.load(SeqCst)
                    && h.engine.shared.allow_input.load(SeqCst)
                    && !h.engine.shared.locked.load(SeqCst)
                {
                    h.engine.hooks.try_send(Hook::Begin {
                        right: h.engine.shared.peer_right.load(SeqCst),
                        fraction: 32768,
                    })?;
                }
                return Ok(());
            }
        };
        h.engine.commands.try_send(c)?;
        Ok(())
    }))
    .ok()
    .is_some_and(|r| r.is_ok())
}
fn capture(h: &Handle, event: Physical) -> Result<bool> {
    let s = &h.engine.shared;
    let mut c = h.capture.lock().unwrap();
    match &event {
        Physical::Button { button, down } if (1..=5).contains(button) => {
            let mask = 1 << (button - 1);
            if *down {
                c.buttons |= mask;
            } else {
                c.buttons &= !mask;
            }
            s.physical_buttons.store(c.buttons, SeqCst);
        }
        Physical::Key { vk, down } if (8..=254).contains(vk) => {
            if *down {
                c.keys.insert(*vk);
            } else {
                c.keys.remove(vk);
            }
            let mask = 1u64 << (vk % 64);
            if *down {
                s.physical_keys[*vk as usize / 64].fetch_or(mask, SeqCst);
            } else {
                s.physical_keys[*vk as usize / 64].fetch_and(!mask, SeqCst);
            }
        }
        Physical::Button { .. } | Physical::Key { .. } => {
            return Err("invalid physical input".into())
        }
        _ => {}
    }
    if !s.connected.load(SeqCst) || !s.allow_input.load(SeqCst) || s.locked.load(SeqCst) {
        return Ok(false);
    }
    let mode = s.mode.load(SeqCst);
    if mode == RECEIVING {
        s.local();
        return Ok(false);
    }
    if mode == SENDING {
        let event = match event {
            Physical::Move { x, y } => {
                let x = s.remote_x.load(Relaxed) + x - s.anchor_x.load(Relaxed);
                let y = (s.remote_y.load(Relaxed) + y - s.anchor_y.load(Relaxed))
                    .clamp(0, s.remote_h.load(Relaxed) - 1);
                if (s.peer_right.load(Relaxed) && x <= 0)
                    || (!s.peer_right.load(Relaxed) && x >= s.remote_w.load(Relaxed) - 1)
                {
                    s.remote_y.store(y, Relaxed);
                    s.local();
                    return Ok(true);
                }
                let x = x.clamp(0, s.remote_w.load(Relaxed) - 1);
                s.remote_x.store(x, Relaxed);
                s.remote_y.store(y, Relaxed);
                Input::Move { x, y }
            }
            Physical::Button { button, down } => Input::Button { button, down },
            Physical::Key { vk, down } => Input::Key {
                vk,
                scan: 0,
                extended: matches!(vk,0x21..=0x28|0x2d..=0x2e|0x5b..=0x5c|0xa3|0xa5),
                down,
            },
            Physical::Wheel { delta, horizontal } => Input::Wheel { delta, horizontal },
        };
        if h.engine.hooks.try_send(Hook::Event(event)).is_err() {
            s.local();
            s.cut.store(true, SeqCst);
        }
        return Ok(true);
    }
    if mode == LOCAL && ticks() >= s.cooldown.load(Relaxed) {
        if let Physical::Move { x, y } = event {
            let screen = h.native.screen();
            let right = s.peer_right.load(Relaxed);
            let edge = if right {
                x >= screen.x + screen.width - 1
            } else {
                x <= screen.x
            };
            if edge && c.buttons == 0 && c.keys.is_empty() {
                let since = c.edge_since.get_or_insert_with(Instant::now);
                if since.elapsed().as_millis() >= s.edge_delay.load(Relaxed) as u128
                    && s.mode
                        .compare_exchange(LOCAL, PENDING, SeqCst, SeqCst)
                        .is_ok()
                {
                    let fraction = ((y - screen.y).clamp(0, screen.height - 1) as i64 * 65535
                        / (screen.height - 1) as i64) as u16;
                    if h.engine
                        .hooks
                        .try_send(Hook::Begin { right, fraction })
                        .is_err()
                    {
                        s.local();
                    }
                    c.edge_since = None;
                }
            } else {
                c.edge_since = None;
            }
        }
    }
    Ok(false)
}
#[no_mangle]
pub unsafe extern "C" fn ld_capture(handle: *mut c_void, event: *const c_char) -> bool {
    catch_unwind(AssertUnwindSafe(|| -> Result<bool> {
        let h = (handle as *mut Handle).as_ref().ok_or("null handle")?;
        capture(h, serde_json::from_str(&read(event, 1024)?)?)
    }))
    .ok()
    .and_then(std::result::Result::ok)
    .unwrap_or(false)
}
#[no_mangle]
pub unsafe extern "C" fn ld_snapshot(handle: *mut c_void) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| ->Result<*mut c_char>{let h=(handle as *mut Handle).as_ref().ok_or("null handle")?;let s=&h.engine.shared;
        s.ui_pulse.store(ticks(),SeqCst);let v=s.view.lock().unwrap();
        let transfers:Vec<_>=v.transfers.iter().map(|t|json!({"id":t.id,"name":t.name,"size":t.size,"progress":t.progress,"state":t.state})).collect();
        Ok(encode(json!({"status":v.status,"error":v.error,"connected":s.connected.load(SeqCst),"mode":s.mode.load(SeqCst),"allow_input":s.allow_input.load(SeqCst),"peer":v.peer,"listener":v.listener,"rtt":v.network_rtt_ms,"transfers":transfers,"offers":v.offers,"file_clipboard_peer":s.peer_file_clipboard.load(SeqCst)})))
    })).ok().and_then(std::result::Result::ok).unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn ld_free_string(text: *mut c_char) {
    if !text.is_null() {
        drop(CString::from_raw(text));
    }
}
#[no_mangle]
pub unsafe extern "C" fn ld_stop(handle: *mut c_void) {
    if handle.is_null() {
        return;
    }
    let h = Box::from_raw(handle as *mut Handle);
    std::thread::spawn(move || {
        let native = h.native.clone();
        drop(h);
        let _ = native.call(json!({"op":"shutdown"}));
    });
}
