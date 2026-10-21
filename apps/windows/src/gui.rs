mod pages;
use crate::{
    engine::{Command, Desktop, Engine, Hook},
    link::Peer,
    native::{self, wide, WinDesktop},
    protocol::{LOCAL, PENDING, RECEIVING, SENDING},
    storage::{self, Profile},
    Result,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    cell::{Cell, RefCell},
    fs::OpenOptions,
    path::PathBuf,
    ptr,
    sync::{atomic::Ordering::*, Arc},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{Dialogs::*, *},
        HiDpi::GetDpiForSystem,
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        Shell::*,
        WindowsAndMessaging::*,
    },
};
const APPLY: i32 = 10;
const TRUST: i32 = 11;
const CONNECT: i32 = 12;
const DISCONNECT: i32 = 13;
const FORGET: i32 = 14;
const COPY: i32 = 15;
const SEND: i32 = 16;
const CLIP: i32 = 17;
const CANCEL: i32 = 18;
const LOCK: i32 = 19;
const CONTROL: i32 = 20;
const HOME: i32 = 21;
const PAIR_PAGE: i32 = 22;
const DESKTOP_PAGE: i32 = 23;
const SETTINGS_PAGE: i32 = 24;
const START: i32 = 25;
const RETURN: i32 = 26;
const SIDE: i32 = 27;
const CLIPBOARD: i32 = 28;
const STATUS: i32 = 29;
const DELAY: i32 = 30;
const DRAG_TOGGLE: i32 = 31;
const FILE_CLIPBOARD_TOGGLE: i32 = 32;
enum Dialog {
    NativeDrag(crate::engine::NativeDrag),
    Trust { peer: Peer, prompt: String },
    Files,
    Offer { id: String, prompt: String },
}
struct Placement {
    window: HWND,
    page: u8,
    rect: [i32; 4],
}
struct App {
    pending_close: bool,
    edge: Option<crate::native_drag::Edge>,
    drag_allow: HWND,
    file_clipboard: HWND,
    delay: HWND,
    engine: Engine,
    desktop: Arc<WinDesktop>,
    profile: Profile,
    directory: PathBuf,
    _lock: std::fs::File,
    hooks: Option<native::Hooks>,
    window: HWND,
    code: HWND,
    peer_code: HWND,
    address: HWND,
    receive: HWND,
    listener_status: HWND,
    side: HWND,
    clipboard: HWND,
    allow: HWND,
    auto: HWND,
    status: HWND,
    control_status: HWND,
    error: HWND,
    queue: HWND,
    overlay: HWND,
    placements: RefCell<Vec<Placement>>,
    building_page: Cell<u8>,
    page: u8,
    was_connected: bool,
    start: HWND,
    pause: HWND,
    screens: HWND,
    screen_peer: HWND,
    queue_empty: HWND,
    queue_has_rows: bool,
    scale: i32,
    font: HFONT,
    shown_offer: Option<String>,
    smoke: bool,
    switch_requested: bool,
    snapshot: Option<PathBuf>,
    pending_dialog: Option<Dialog>,
    dialog_active: bool,
}
thread_local! {static APP:RefCell<Option<App>>=const{RefCell::new(None)};}
unsafe fn text(window: HWND) -> String {
    let len = GetWindowTextLengthW(window).clamp(0, 8192);
    let mut data = vec![0; len as usize + 1];
    GetWindowTextW(window, data.as_mut_ptr(), data.len() as i32);
    String::from_utf16_lossy(&data[..len as usize])
}
unsafe fn set(window: HWND, value: &str) {
    if text(window) != value {
        SetWindowTextW(window, wide(value).as_ptr());
    }
}
#[allow(clippy::too_many_arguments)] // Mirrors CreateWindowEx geometry for native controls.
unsafe fn child(
    app: &App,
    class: &str,
    value: &str,
    style: u32,
    id: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> HWND {
    let handle = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(value).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        x * app.scale / 96,
        y * app.scale / 96,
        w * app.scale / 96,
        h * app.scale / 96,
        app.window,
        id as HMENU,
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    );
    SendMessageW(handle, WM_SETFONT, app.font as WPARAM, 1);
    app.placements.borrow_mut().push(Placement {
        window: handle,
        page: app.building_page.get(),
        rect: [x, y, w, h],
    });
    handle
}
unsafe fn layout(app: &App) {
    let mut area = RECT::default();
    GetClientRect(app.window, &mut area);
    let offset = ((area.right * 96 / app.scale - 720) / 2).max(16);
    for item in app.placements.borrow().iter() {
        let [x, y, w, h] = item.rect;
        MoveWindow(
            item.window,
            (x + offset) * app.scale / 96,
            y * app.scale / 96,
            w * app.scale / 96,
            h * app.scale / 96,
            1,
        );
        let visible = (item.page == 9 || item.page == app.page)
            && (item.window != app.queue || app.queue_has_rows)
            && (item.window != app.queue_empty || !app.queue_has_rows);
        ShowWindow(item.window, if visible { SW_SHOW } else { SW_HIDE });
    }
}
unsafe fn page(app: &mut App, next: u8) {
    app.page = next;
    layout(app);
    if let Some(first) =
        app.placements.borrow().iter().find(|p| {
            p.page == next && GetWindowLongW(p.window, GWL_STYLE) as u32 & WS_TABSTOP != 0
        })
    {
        SetFocus(first.window);
    }
    InvalidateRect(app.window, ptr::null(), 1);
}
unsafe fn label(app: &App, value: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
    child(app, "STATIC", value, 0, 0, x, y, w, h)
}
unsafe fn button(app: &App, value: &str, id: i32, x: i32, y: i32, w: i32) -> HWND {
    child(
        app,
        "BUTTON",
        value,
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        id,
        x,
        y,
        w,
        30,
    )
}
unsafe fn combo(app: &App, values: &[&str], x: i32, y: i32, w: i32, selected: usize) -> HWND {
    let handle = child(
        app,
        "COMBOBOX",
        "",
        WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
        0,
        x,
        y,
        w,
        180,
    );
    for value in values {
        SendMessageW(handle, CB_ADDSTRING, 0, wide(value).as_ptr() as LPARAM);
    }
    SendMessageW(handle, CB_SETCURSEL, selected, 0);
    handle
}
unsafe fn edit(app: &App, value: &str, x: i32, y: i32, w: i32, h: i32, multiline: bool) -> HWND {
    child(
        app,
        "EDIT",
        value,
        WS_TABSTOP
            | WS_BORDER
            | if multiline {
                ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | WS_VSCROLL
            } else {
                ES_AUTOHSCROLL as u32
            },
        0,
        x,
        y,
        w,
        h,
    )
}
unsafe fn checked(window: HWND) -> bool {
    SendMessageW(window, BM_GETCHECK, 0, 0) == BST_CHECKED as isize
}
fn command(app: &App, command: Command) {
    if app.engine.commands.try_send(command).is_err() {
        app.engine.shared.local();
        app.engine.shared.cut.store(true, SeqCst);
        app.engine.shared.error("操作队列已满，已安全停止");
    }
}
unsafe fn save(app: &App) -> Result<()> {
    storage::save(&app.directory, &app.profile)
}
unsafe fn refresh_code(app: &App) -> Result<()> {
    let code = Peer {
        name: app.profile.settings.name.clone(),
        address: app.profile.settings.listen,
        cert: STANDARD.encode(&app.profile.identity.cert),
    }
    .code()?;
    set(app.code, &code);
    Ok(())
}
unsafe fn apply(app: &mut App, advanced: bool) -> Result<()> {
    let mut settings = app.profile.settings.clone();
    if advanced {
        settings.listen = text(app.address).trim().parse()?;
        if !crate::link::lan(settings.listen.ip()) || settings.listen.port() == 0 {
            return Err("本机地址必须是有效局域网 IPv4:端口".into());
        }
        settings.receive_dir = PathBuf::from(text(app.receive).trim());
        if !settings.receive_dir.is_absolute() {
            return Err("接收目录必须是绝对路径".into());
        }
        settings.auto_accept = checked(app.auto);
        settings.allow_drag = checked(app.drag_allow);
        settings.file_clipboard = checked(app.file_clipboard);
    }
    settings.peer_right = SendMessageW(app.side, CB_GETCURSEL, 0, 0) == 1;
    settings.clipboard = SendMessageW(app.clipboard, CB_GETCURSEL, 0, 0) as u8;
    settings.allow_input = checked(app.allow);
    settings.edge_delay_ms = match SendMessageW(app.delay, CB_GETCURSEL, 0, 0) {
        0 => 0,
        1 => 60,
        2 => 150,
        _ => 250,
    };
    if settings.allow_input && app.hooks.is_none() {
        return Err("本机输入钩子不可用，不能启用控制".into());
    }
    app.profile.settings = settings.clone();
    save(app)?;
    app.engine.shared.local();
    command(app, Command::Settings(settings));
    refresh_code(app)?;
    Ok(())
}
unsafe fn pick_files(owner: HWND) -> Vec<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let filter = wide("所有文件\0*.*\0\0");
    let mut dialog: OPENFILENAMEW = std::mem::zeroed();
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = owner;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.lpstrFile = buffer.as_mut_ptr();
    dialog.nMaxFile = buffer.len() as u32;
    dialog.Flags = OFN_ALLOWMULTISELECT
        | OFN_EXPLORER
        | OFN_FILEMUSTEXIST
        | OFN_PATHMUSTEXIST
        | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut dialog) == 0 {
        return Vec::new();
    }
    let parts: Vec<String> = buffer
        .split(|n| *n == 0)
        .take_while(|p| !p.is_empty())
        .map(String::from_utf16_lossy)
        .collect();
    if parts.len() == 1 {
        vec![PathBuf::from(&parts[0])]
    } else if !parts.is_empty() {
        parts[1..]
            .iter()
            .map(|name| PathBuf::from(&parts[0]).join(name))
            .collect()
    } else {
        Vec::new()
    }
}
unsafe fn begin(app: &App) {
    let s = &app.engine.shared;
    if s.connected.load(Relaxed)
        && s.allow_input.load(Relaxed)
        && !s.locked.load(Relaxed)
        && s.mode
            .compare_exchange(LOCAL, PENDING, SeqCst, SeqCst)
            .is_ok()
    {
        if app
            .engine
            .hooks
            .try_send(Hook::Begin {
                right: s.peer_right.load(Relaxed),
                fraction: 32768,
            })
            .is_err()
        {
            s.local();
            s.cut.store(true, SeqCst);
        }
    } else {
        s.error("先连接，并在双方启用控制；锁定时不能切换");
    }
}
unsafe fn action(app: &mut App, id: i32) -> Result<()> {
    if app.dialog_active {
        return Ok(());
    }
    match id {
        HOME => page(
            app,
            if app.engine.shared.connected.load(Relaxed) {
                2
            } else {
                0
            },
        ),
        PAIR_PAGE => page(app, 1),
        DESKTOP_PAGE => page(app, 2),
        SETTINGS_PAGE => page(app, 3),
        RETURN => app.engine.shared.local(),
        SIDE | CLIPBOARD | DELAY => apply(app, false)?,
        DRAG_TOGGLE => {
            let previous = app.profile.settings.allow_drag;
            app.profile.settings.allow_drag = checked(app.drag_allow);
            if let Err(error) = save(app) {
                app.profile.settings.allow_drag = previous;
                SendMessageW(
                    app.drag_allow,
                    BM_SETCHECK,
                    if previous { BST_CHECKED } else { BST_UNCHECKED } as usize,
                    0,
                );
                return Err(error);
            }
            app.engine.shared.local();
            command(app, Command::Settings(app.profile.settings.clone()));
        }
        FILE_CLIPBOARD_TOGGLE => {
            let previous = app.profile.settings.file_clipboard;
            app.profile.settings.file_clipboard = checked(app.file_clipboard);
            if let Err(error) = save(app) {
                app.profile.settings.file_clipboard = previous;
                SendMessageW(
                    app.file_clipboard,
                    BM_SETCHECK,
                    if previous { BST_CHECKED } else { BST_UNCHECKED } as usize,
                    0,
                );
                return Err(error);
            }
            command(app, Command::Settings(app.profile.settings.clone()));
        }
        START => {
            if !app.engine.shared.connected.load(Relaxed) {
                return Err("请先完成双方配对并连接".into());
            }
            let enabled = !checked(app.allow);
            SendMessageW(
                app.allow,
                BM_SETCHECK,
                if enabled { BST_CHECKED } else { BST_UNCHECKED } as usize,
                0,
            );
            if let Err(error) = apply(app, false) {
                SendMessageW(app.allow, BM_SETCHECK, BST_UNCHECKED as usize, 0);
                return Err(error);
            }
            app.engine.shared.locked.store(false, SeqCst);
        }
        APPLY => apply(app, true)?,
        COPY => {
            refresh_code(app)?;
            app.desktop.clipboard_set(&text(app.code))?;
        }
        TRUST => {
            let peer = Peer::parse(&text(app.peer_code))?;
            let fingerprint = peer.fingerprint()?;
            if fingerprint == app.profile.identity.fingerprint() {
                return Err("这是本机配对码，不能与自己配对".into());
            }
            let prompt=format!("设备：{}（Windows）\n地址：{}\nSHA-256 指纹：\n{}\n\n请与对方屏幕的本机指纹逐字核对。配对码应通过可信渠道交换。\n确认后，该设备可在你开启对应功能时控制输入、同步文字和请求发送文件。是否信任？",peer.name,peer.address,fingerprint);
            app.pending_dialog = Some(Dialog::Trust { peer, prompt });
        }
        CONNECT => {
            apply(app, false)?;
            command(app, Command::Connect);
        }
        DISCONNECT => {
            app.engine.shared.local();
            command(app, Command::Disconnect);
        }
        FORGET => {
            app.engine.shared.local();
            app.profile.peer = None;
            save(app)?;
            command(app, Command::Forget);
        }
        SEND => app.pending_dialog = Some(Dialog::Files),
        CLIP => command(app, Command::Clipboard),
        CANCEL => {
            let index = SendMessageW(app.queue, LB_GETCURSEL, 0, 0);
            if index >= 0 {
                let id = app
                    .engine
                    .shared
                    .view
                    .lock()
                    .unwrap()
                    .transfers
                    .get(index as usize)
                    .map(|t| t.id.clone());
                if let Some(id) = id {
                    command(app, Command::Cancel(id));
                }
            }
        }
        LOCK => {
            let s = &app.engine.shared;
            let next = !s.locked.load(Relaxed);
            s.locked.store(next, SeqCst);
            s.local();
        }
        CONTROL => begin(app),
        _ => {}
    }
    Ok(())
}
// Modal Windows APIs run their own message loop. Never hold APP's RefMut
// across them: timers, accessibility, activation and painting must keep working.
unsafe fn dispatch_dialog() {
    let pending = APP.with(|cell| {
        let mut value = cell.borrow_mut();
        let app = value.as_mut()?;
        if app.dialog_active {
            return None;
        }
        let dialog = app.pending_dialog.take()?;
        app.dialog_active = true;
        let native = matches!(dialog, Dialog::NativeDrag(_));
        let was_locked = if native {
            app.engine.shared.locked.load(SeqCst)
        } else {
            app.engine.shared.locked.swap(true, SeqCst)
        };
        if !native {
            app.engine.shared.local();
        }
        Some((app.window, dialog, was_locked))
    });
    let Some((owner, dialog, was_locked)) = pending else {
        return;
    };
    if let Dialog::NativeDrag(job) = &dialog {
        let (shared, commands, desktop) = APP.with(|cell| {
            let value = cell.borrow();
            let app = value.as_ref().unwrap();
            (
                app.engine.shared.clone(),
                app.engine.commands.clone(),
                app.desktop.clone(),
            )
        });
        let result = crate::native_drag::perform(owner, job, shared, commands, desktop);
        APP.with(|cell| {
            if let Some(app) = cell.borrow_mut().as_mut() {
                app.dialog_active = false;
                app.engine
                    .shared
                    .drag_phase
                    .store(crate::protocol::DRAG_IDLE, SeqCst);
                let hooks_failed = app
                    .hooks
                    .as_mut()
                    .is_some_and(|hooks| hooks.rearm(job.local_pointer).is_err());
                if hooks_failed {
                    app.engine.shared.cut.store(true, SeqCst);
                    app.engine
                        .shared
                        .error("输入监听恢复失败，已安全断开；请重新连接");
                }
                if app.pending_close {
                    PostMessageW(app.window, WM_CLOSE, 0, 0);
                }
                let accepted = match result {
                    Ok(yes) => {
                        if !yes
                            && !hooks_failed
                            && app.engine.shared.view.lock().unwrap().error.is_empty()
                        {
                            app.engine
                                .shared
                                .error("此次文件交接未完成；已恢复输入监听，连接保留");
                        }
                        yes
                    }
                    Err(error) => {
                        if !hooks_failed {
                            app.engine
                                .shared
                                .error(&format!("Windows 原生拖放失败：{error}"));
                        }
                        false
                    }
                };
                if accepted
                    && job
                        .virtual_files
                        .as_ref()
                        .is_some_and(|v| v.in_operation.load(SeqCst) || v.finished.load(SeqCst))
                {
                    command(app, Command::DragDropped(job.id.clone()));
                } else {
                    command(app, Command::DragFinished(job.id.clone(), accepted));
                }
            }
        });
        return;
    }
    let mut files = Vec::new();
    let accepted = match &dialog {
        Dialog::Trust { prompt, .. } => confirm(owner, "确认设备身份", prompt),
        Dialog::Offer { prompt, .. } => confirm(owner, "接收文件", prompt),
        Dialog::Files => {
            files = pick_files(owner);
            false
        }
        Dialog::NativeDrag(_) => unreachable!(),
    };
    APP.with(|cell| {
        let mut value = cell.borrow_mut();
        let Some(app) = value.as_mut() else {
            return;
        };
        app.dialog_active = false;
        app.engine.shared.locked.store(was_locked, SeqCst);
        match dialog {
            Dialog::Trust { peer, .. } if accepted => {
                let previous = app.profile.peer.replace(peer.clone());
                match save(app) {
                    Ok(()) => command(app, Command::Pair(peer)),
                    Err(error) => {
                        app.profile.peer = previous;
                        app.engine
                            .shared
                            .error(&format!("未能保存设备信任：{error}；请重试"));
                    }
                }
            }
            Dialog::Offer { id, .. } => command(app, Command::Accept(id, accepted)),
            Dialog::Files if !files.is_empty() => command(app, Command::Files(files)),
            _ => {}
        }
    });
}
unsafe fn confirm(owner: HWND, title: &str, prompt: &str) -> bool {
    debug_assert!(APP.with(|cell| cell.try_borrow_mut().is_ok()));
    MessageBoxW(
        owner,
        wide(prompt).as_ptr(),
        wide(title).as_ptr(),
        MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
    ) == IDYES
}
unsafe fn refresh(app: &mut App) {
    if let Some(edge) = &app.edge {
        edge.update();
    }
    app.engine
        .shared
        .ui_pulse
        .store(crate::engine::ticks(), SeqCst);
    if app.switch_requested
        && [
            windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL,
            windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_MENU,
            windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F9,
        ]
        .iter()
        .all(|key| {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(*key as i32) >= 0
        })
    {
        app.switch_requested = false;
        if app.engine.shared.mode.load(SeqCst) == LOCAL {
            begin(app);
        } else {
            app.engine.shared.local();
        }
    }
    let s = &app.engine.shared;
    set(
        app.drag_allow,
        if app.profile.settings.allow_drag {
            if s.peer_drag.load(SeqCst) {
                "允许原生跨屏拖放（实验）· 双方已开启"
            } else {
                "允许原生跨屏拖放（实验）· 等待对方开启并保存"
            }
        } else {
            "允许原生跨屏拖放（实验，选择后立即保存）"
        },
    );
    let mode = s.mode.load(Relaxed);
    let state = match mode {
        SENDING => "正在控制对端 · Ctrl+Alt+F10 返回",
        RECEIVING => "正在被对端控制 · 动本机键鼠可夺回",
        PENDING => "等待控制确认…",
        _ => "鼠标在这台电脑",
    };
    let (status, error, rows, offer, peer, listener, listener_error) = {
        let v = s.view.lock().unwrap();
        (
            v.status.clone(),
            v.error.clone(),
            v.transfers.clone(),
            v.offers.first().cloned(),
            v.peer.clone(),
            v.listener,
            v.listener_error.clone(),
        )
    };
    set(
        app.listener_status,
        &match listener {
            Some(address) => format!("本机正在监听 {address} · 修改地址后需保存并重新交换配对码"),
            None => listener_error.unwrap_or_else(|| {
                "本机端口未就绪 · 请检查地址是否属于本机、端口是否被其他程序占用".into()
            }),
        },
    );
    let connected = s.connected.load(Relaxed);
    let enabled = s.allow_input.load(Relaxed);
    let paused = s.locked.load(Relaxed);
    let heading = if connected {
        format!(
            "已连接到 {peer}{}",
            if paused { " · 已暂停共享" } else { "" }
        )
    } else if status.starts_with("等待连接") {
        "未连接 · 请在两台电脑上打开 LiveDrop".into()
    } else {
        status.clone()
    };
    set(app.status, &heading);
    let rtt = s.view.lock().unwrap().network_rtt_ms;
    set(
        app.control_status,
        &match rtt {
            Some(ms) => format!("{state} · 网络往返 {ms} ms"),
            None => state.into(),
        },
    );
    EnableWindow(
        GetDlgItem(app.window, CONNECT),
        (!connected && app.profile.peer.is_some() && !s.connecting.load(Relaxed)) as i32,
    );
    EnableWindow(GetDlgItem(app.window, DESKTOP_PAGE), connected as i32);
    set(
        app.start,
        if enabled {
            "停止共享"
        } else {
            "开始共享鼠标键盘"
        },
    );
    set(
        app.pause,
        if paused {
            "继续共享"
        } else {
            "暂停共享"
        },
    );
    EnableWindow(app.start, connected as i32);
    EnableWindow(app.pause, (connected && enabled) as i32);
    EnableWindow(
        GetDlgItem(app.window, CONTROL),
        (connected && enabled && !paused) as i32,
    );
    set(
        app.screens,
        if app.profile.settings.peer_right {
            "\n这台电脑"
        } else {
            "\n另一台电脑"
        },
    );
    set(
        app.screen_peer,
        if app.profile.settings.peer_right {
            "\n另一台电脑"
        } else {
            "\n这台电脑"
        },
    );
    let drag_status = app.engine.shared.view.lock().unwrap().drag_status.clone();
    set(
        app.error,
        if error.is_empty() {
            &drag_status
        } else {
            &error
        },
    );
    if app.pending_dialog.is_none() && !app.dialog_active {
        let job = {
            let mut view = app.engine.shared.view.lock().unwrap();
            if view.native_drags.is_empty() {
                None
            } else {
                Some(view.native_drags.remove(0))
            }
        };
        if let Some(job) = job {
            app.pending_dialog = Some(Dialog::NativeDrag(job));
        }
    }
    let selection = SendMessageW(app.queue, LB_GETCURSEL, 0, 0);
    SendMessageW(app.queue, WM_SETREDRAW, 0, 0);
    SendMessageW(app.queue, LB_RESETCONTENT, 0, 0);
    let has_rows = !rows.is_empty();
    for row in rows {
        let percent = row
            .progress
            .saturating_mul(100)
            .checked_div(row.size)
            .unwrap_or(if row.state.starts_with("完成") {
                100
            } else {
                0
            });
        let speed = row.progress as f64 / row.started.elapsed().as_secs_f64().max(0.1) / 1048576.0;
        let text = format!(
            "{} {} | {}% ({:.1}/{:.1} MiB) | {:.1} MiB/s | {}",
            if row.receiving { "↓" } else { "↑" },
            row.name,
            percent,
            row.progress as f64 / 1048576.0,
            row.size as f64 / 1048576.0,
            speed,
            row.state
        );
        SendMessageW(app.queue, LB_ADDSTRING, 0, wide(&text).as_ptr() as LPARAM);
    }
    if selection >= 0 {
        SendMessageW(app.queue, LB_SETCURSEL, selection as WPARAM, 0);
    }
    SendMessageW(app.queue, WM_SETREDRAW, 1, 0);
    InvalidateRect(app.queue, ptr::null(), 1);
    let needs_layout = app.queue_has_rows != has_rows;
    app.queue_has_rows = has_rows;
    if connected && !app.was_connected {
        page(app, 2);
    } else if needs_layout {
        layout(app);
    }
    app.was_connected = connected;
    if app.engine.shared.drag_phase.load(SeqCst) == crate::protocol::DRAG_PREPARING {
        set(
            app.overlay,
            "LiveDrop · 准备文件/文件夹中，请保持按住鼠标；Esc 取消",
        );
        ShowWindow(app.overlay, SW_SHOWNOACTIVATE);
    } else if matches!(mode, SENDING | RECEIVING) {
        set(app.overlay, &format!("LiveDrop · {} · {}", peer, state));
        ShowWindow(app.overlay, SW_SHOWNOACTIVATE);
    } else {
        ShowWindow(app.overlay, SW_HIDE);
    }
    if app.smoke {
        RedrawWindow(
            app.window,
            ptr::null(),
            ptr::null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
        );
        if let Some(path) = app.snapshot.as_ref() {
            if let Err(error) = snapshot(app.window, path) {
                eprintln!("snapshot failed: {error}");
            }
        }
        PostMessageW(app.window, WM_CLOSE, 0, 0);
        return;
    }
    if let Some(offer) = offer {
        if app.shown_offer.as_deref() != Some(&offer.id)
            && app.pending_dialog.is_none()
            && !app.dialog_active
        {
            app.shown_offer = Some(offer.id.clone());
            let prompt=format!("来自已配对设备：{}\n文件：{}\n大小：{} 字节\n保存到：{}\n\n接收后校验 SHA-256，不自动打开。是否接收？",peer,offer.name,offer.size,app.profile.settings.receive_dir.display());
            app.pending_dialog = Some(Dialog::Offer {
                id: offer.id,
                prompt,
            });
        }
    }
}
unsafe extern "system" fn wndproc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_CTLCOLORSTATIC || message == WM_CTLCOLOREDIT {
        SetBkMode(w as HDC, OPAQUE as i32);
        SetBkColor(w as HDC, 0x00ffffff);
        SetTextColor(w as HDC, 0x00202020);
        return GetStockObject(WHITE_BRUSH) as LRESULT;
    }
    if message == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    let handled = APP.with(|cell| {
        let Ok(mut value) = cell.try_borrow_mut() else {
            // Default processing must still run for synchronous Win32 messages.
            return false;
        };
        let Some(app) = value.as_mut() else {
            return false;
        };
        match message {
            WM_DPICHANGED => {
                app.scale = ((w & 0xffff) as i32).max(96);
                let old = app.font;
                app.font = make_font(app.scale);
                for item in app.placements.borrow().iter() {
                    SendMessageW(item.window, WM_SETFONT, app.font as WPARAM, 1);
                }
                SendMessageW(app.overlay, WM_SETFONT, app.font as WPARAM, 1);
                DeleteObject(old as _);
                let rect = &*(l as *const RECT);
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                layout(app);
                true
            }
            WM_SIZE => {
                layout(app);
                true
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(l as *mut MINMAXINFO);
                info.ptMinTrackSize.x = 780 * app.scale / 96;
                info.ptMinTrackSize.y = 740 * app.scale / 96;
                true
            }
            WM_COMMAND => {
                let id = (w & 0xffff) as i32;
                let notification = (w >> 16) as u32;
                if matches!(id, SIDE | CLIPBOARD | DELAY) && notification != CBN_SELCHANGE {
                    return true;
                }
                if let Err(error) = action(app, id) {
                    app.engine.shared.error(&format!("操作失败：{error}"));
                }
                true
            }
            WM_TIMER | native::DRAG_WAKE => {
                crate::native_drag::pulse();
                refresh(app);
                true
            }
            WM_HOTKEY => {
                app.engine.shared.local();
                true
            }
            WM_DROPFILES => {
                let drop = w as HDROP;
                let n = DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0).min(100);
                let mut files = Vec::new();
                for i in 0..n {
                    let length = DragQueryFileW(drop, i, ptr::null_mut(), 0);
                    let mut buffer = vec![0; length as usize + 1];
                    DragQueryFileW(drop, i, buffer.as_mut_ptr(), buffer.len() as u32);
                    files.push(PathBuf::from(String::from_utf16_lossy(
                        &buffer[..length as usize],
                    )));
                }
                DragFinish(drop);
                command(app, Command::Files(files));
                true
            }
            WM_CLOSE => {
                app.engine.shared.local();
                command(app, Command::Disconnect);
                if app.engine.shared.native_drag_running.load(SeqCst) {
                    app.pending_close = true;
                    crate::native_drag::pulse();
                    return true;
                }
                DestroyWindow(hwnd);
                true
            }
            _ => false,
        }
    });
    if handled {
        0
    } else {
        DefWindowProcW(hwnd, message, w, l)
    }
}
unsafe fn make_font(scale: i32) -> HFONT {
    CreateFontW(
        -16 * scale / 96,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        wide("Microsoft YaHei UI").as_ptr(),
    )
}
pub fn run(directory: PathBuf, smoke: bool, snapshot_path: Option<PathBuf>) -> Result<()> {
    unsafe {
        native::dpi();
        std::fs::create_dir_all(&directory)?;
        use std::os::windows::fs::OpenOptionsExt;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(directory.join("running.lock"))
            .map_err(|_| "LiveDrop 已在运行，或配置目录无法写入")?;
        let mut profile = storage::load(&directory)?;
        profile.settings.allow_input = false; // explicit consent on each launch
        let desktop = Arc::new(WinDesktop::default());
        let engine = Engine::start(
            profile.identity.clone(),
            profile.settings.clone(),
            profile.peer.clone(),
            desktop.clone(),
        );
        let _ = desktop.physical.set(engine.shared.clone());
        engine.shared.ui_watchdog.store(true, SeqCst);
        let scale = GetDpiForSystem().max(96) as i32;
        let instance = GetModuleHandleW(ptr::null());
        let classname = wide("LiveDropDesktopV1");
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: GetStockObject(WHITE_BRUSH) as HBRUSH,
            lpszClassName: classname.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return Err("cannot register LiveDrop window".into());
        }
        let window = CreateWindowExW(
            0,
            classname.as_ptr(),
            wide(&format!(
                "LiveDrop · Windows 双机协作 {}",
                env!("CARGO_PKG_VERSION")
            ))
            .as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            800 * scale / 96,
            740 * scale / 96,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if window.is_null() {
            return Err("cannot create LiveDrop window".into());
        }
        desktop.window.store(window as isize, Relaxed);
        let font = make_font(scale);
        let mut app = App {
            pending_close: false,
            edge: None,
            drag_allow: ptr::null_mut(),
            file_clipboard: ptr::null_mut(),
            delay: ptr::null_mut(),
            engine,
            desktop,
            profile,
            directory,
            _lock: lock,
            hooks: None,
            window,
            code: ptr::null_mut(),
            peer_code: ptr::null_mut(),
            address: ptr::null_mut(),
            receive: ptr::null_mut(),
            listener_status: ptr::null_mut(),
            side: ptr::null_mut(),
            clipboard: ptr::null_mut(),
            allow: ptr::null_mut(),
            auto: ptr::null_mut(),
            status: ptr::null_mut(),
            control_status: ptr::null_mut(),
            error: ptr::null_mut(),
            queue: ptr::null_mut(),
            overlay: ptr::null_mut(),
            placements: RefCell::new(Vec::new()),
            building_page: Cell::new(9),
            page: 0,
            was_connected: false,
            start: ptr::null_mut(),
            pause: ptr::null_mut(),
            screens: ptr::null_mut(),
            screen_peer: ptr::null_mut(),
            queue_empty: ptr::null_mut(),
            queue_has_rows: false,
            scale,
            font,
            shown_offer: None,
            smoke,
            switch_requested: false,
            snapshot: snapshot_path,
            pending_dialog: None,
            dialog_active: false,
        };
        pages::build(&mut app);
        app.overlay = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            wide("STATIC").as_ptr(),
            wide("").as_ptr(),
            WS_POPUP | WS_BORDER | windows_sys::Win32::System::SystemServices::SS_CENTER,
            30 * scale / 96,
            15 * scale / 96,
            850 * scale / 96,
            34 * scale / 96,
            window,
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        SendMessageW(app.overlay, WM_SETFONT, font as WPARAM, 1);
        refresh_code(&app)?;
        match crate::native_drag::Edge::install(
            app.engine.shared.clone(),
            app.engine.commands.clone(),
        ) {
            Ok(edge) => {
                app.edge = Some(edge);
                app.desktop.ole_ready.store(true, SeqCst);
            }
            Err(_) => {
                app.engine
                    .shared
                    .error("原生拖放初始化失败；普通键鼠和窗口发送仍可用");
                EnableWindow(app.drag_allow, 0);
            }
        }
        match native::Hooks::install(app.engine.shared.clone(), app.engine.hooks.clone()) {
            Ok(hooks) => app.hooks = Some(hooks),
            Err(_) => app
                .engine
                .shared
                .error("全局钩子/紧急热键不可用，输入控制已禁用；文字与文件仍可使用"),
        }
        DragAcceptFiles(window, 1);
        SetTimer(window, 1, if smoke { 700 } else { 200 }, None);
        APP.with(|cell| *cell.borrow_mut() = Some(app));
        ShowWindow(window, SW_SHOW);
        if smoke {
            ShowWindow(window, SW_SHOWNOACTIVATE);
            SetWindowPos(
                window,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        UpdateWindow(window);
        let mut message: MSG = std::mem::zeroed();
        loop {
            let result = GetMessageW(&mut message, ptr::null_mut(), 0, 0);
            if result <= 0 {
                break;
            }
            if message.message == WM_HOTKEY {
                APP.with(|cell| {
                    if let Some(app) = cell.borrow_mut().as_mut() {
                        if message.wParam == 0x4c32 {
                            app.switch_requested = true;
                        } else {
                            app.engine.shared.local();
                        }
                    }
                });
                continue;
            }
            if IsDialogMessageW(window, &message) != 0 {
                dispatch_dialog();
                continue;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
            dispatch_dialog();
        }
        APP.with(|cell| {
            if let Some(mut app) = cell.borrow_mut().take() {
                app.hooks.take();
                app.desktop.release_all();
                DestroyWindow(app.overlay);
                DeleteObject(app.font as _);
            }
        });
        Ok(())
    }
}
unsafe fn snapshot(window: HWND, path: &std::path::Path) -> Result<()> {
    let mut rect = RECT::default();
    GetClientRect(window, &mut rect);
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 || width > 8192 || height > 8192 {
        return Err("invalid snapshot size".into());
    }
    let dc = GetDC(window);
    let memory = CreateCompatibleDC(dc);
    let bitmap = CreateCompatibleBitmap(dc, width, height);
    let old = SelectObject(memory, bitmap as _);
    let copied = BitBlt(memory, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    SelectObject(memory, old);
    let mut info: BITMAPINFO = std::mem::zeroed();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: 40,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..std::mem::zeroed()
    };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let lines = GetDIBits(
        memory,
        bitmap,
        0,
        height as u32,
        pixels.as_mut_ptr() as _,
        &mut info,
        DIB_RGB_COLORS,
    );
    DeleteObject(bitmap as _);
    DeleteDC(memory);
    ReleaseDC(window, dc);
    if copied == 0 || lines != height {
        return Err("window snapshot failed".into());
    }
    let mut bytes = b"BM".to_vec();
    bytes.extend_from_slice(&((54 + pixels.len()) as u32).to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&54u32.to_le_bytes());
    bytes.extend_from_slice(&40u32.to_le_bytes());
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&(-height).to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(&[0; 24]);
    bytes.extend_from_slice(&pixels);
    std::fs::write(path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::System::StationsAndDesktops::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

    unsafe fn wait_window(class: &str, title: &str) -> HWND {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let window = FindWindowW(wide(class).as_ptr(), wide(title).as_ptr());
            if !window.is_null() {
                return window;
            }
            assert!(Instant::now() < deadline, "window did not appear: {title}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    #[ignore = "Real pairing dialogs and DPAPI on a private window station; run explicitly outside sandbox"]
    fn pairing_confirmation_keeps_ui_responsive_and_saves_only_on_yes() {
        const TEST: &str =
            "gui::tests::pairing_confirmation_keeps_ui_responsive_and_saves_only_on_yes";
        if std::env::var_os("LIVEDROP_PRIVATE_PAIRING_TEST").is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", TEST, "--nocapture"])
                .env("LIVEDROP_PRIVATE_PAIRING_TEST", "1")
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success(), "private pairing GUI test failed");
                    return;
                }
                if Instant::now() >= deadline {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("pairing GUI hung for 15 seconds");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        unsafe {
            let station = CreateWindowStationW(
                wide(&format!("LiveDropPairingTest{}", std::process::id())).as_ptr(),
                0,
                0x037f,
                ptr::null(),
            );
            assert!(!station.is_null());
            assert_ne!(SetProcessWindowStation(station), 0);
            let desktop = CreateDesktopW(
                wide("Default").as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS,
                ptr::null(),
            );
            assert!(!desktop.is_null());
            assert_ne!(SetThreadDesktop(desktop), 0);
            let directory =
                std::env::temp_dir().join(format!("livedrop-pairing-gui-{}", std::process::id()));
            let mut profile = storage::load(&directory).unwrap();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            profile.settings.listen = listener.local_addr().unwrap();
            drop(listener);
            save_profile_for_test(&directory, &profile);
            let fixture = crate::link::Identity::generate().unwrap();
            let peer = Peer {
                name: "Synthetic GUI test peer".into(),
                address: "127.0.0.1:45872".parse().unwrap(),
                cert: STANDARD.encode(fixture.cert),
            };
            let code = peer.code().unwrap();
            let expected = peer.fingerprint().unwrap();
            let outcome = Arc::new(Mutex::new(None));
            let returned = outcome.clone();
            let test_dir = directory.clone();
            let desktop_handle = desktop as usize;
            let driver = std::thread::spawn(move || {
                assert_ne!(SetThreadDesktop(desktop_handle as _), 0);
                let owner = wait_window(
                    "LiveDropDesktopV1",
                    &format!("LiveDrop · Windows 双机协作 {}", env!("CARGO_PKG_VERSION")),
                );
                let result = std::panic::catch_unwind(|| {
                    let deadline = Instant::now() + Duration::from_secs(3);
                    let drag = loop {
                        let control = GetDlgItem(owner, DRAG_TOGGLE);
                        if !control.is_null() {
                            break control;
                        }
                        assert!(Instant::now() < deadline, "drag toggle was not created");
                        std::thread::sleep(Duration::from_millis(10));
                    };
                    for enabled in [true, false] {
                        SendMessageW(
                            drag,
                            BM_SETCHECK,
                            if enabled { BST_CHECKED } else { BST_UNCHECKED } as usize,
                            0,
                        );
                        PostMessageW(owner, WM_COMMAND, DRAG_TOGGLE as usize, 0);
                        let deadline = Instant::now() + Duration::from_secs(3);
                        while storage::load(&test_dir).unwrap().settings.allow_drag != enabled {
                            assert!(
                                Instant::now() < deadline,
                                "drag toggle not saved immediately"
                            );
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                    let files = GetDlgItem(owner, FILE_CLIPBOARD_TOGGLE);
                    assert!(!files.is_null());
                    for enabled in [true, false] {
                        SendMessageW(
                            files,
                            BM_SETCHECK,
                            if enabled { BST_CHECKED } else { BST_UNCHECKED } as usize,
                            0,
                        );
                        PostMessageW(owner, WM_COMMAND, FILE_CLIPBOARD_TOGGLE as usize, 0);
                        let deadline = Instant::now() + Duration::from_secs(3);
                        while storage::load(&test_dir).unwrap().settings.file_clipboard != enabled {
                            assert!(Instant::now() < deadline, "file clipboard toggle not saved");
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                    let first_edit =
                        FindWindowExW(owner, ptr::null_mut(), wide("EDIT").as_ptr(), ptr::null());
                    let peer_edit =
                        FindWindowExW(owner, first_edit, wide("EDIT").as_ptr(), ptr::null());
                    assert!(!peer_edit.is_null());
                    assert_ne!(SetWindowTextW(peer_edit, wide(&code).as_ptr()), 0);
                    for accept in [false, true] {
                        PostMessageW(owner, WM_COMMAND, TRUST as WPARAM, 0);
                        let dialog = wait_window("#32770", "确认设备身份");
                        let mut buffer = [0u16; 128];
                        let mut length = 0usize;
                        assert_ne!(
                            SendMessageTimeoutW(
                                owner,
                                WM_GETTEXT,
                                buffer.len(),
                                buffer.as_mut_ptr() as LPARAM,
                                SMTO_ABORTIFHUNG,
                                1000,
                                &mut length
                            ),
                            0,
                            "owner not responding while dialog open"
                        );
                        assert!(
                            length > 0,
                            "reentrant WM_GETTEXT was swallowed during modal confirmation"
                        );
                        let before = storage::load(&test_dir).unwrap();
                        assert!(
                            before.peer.is_none(),
                            "trust saved before affirmative confirmation"
                        );
                        PostMessageW(
                            dialog,
                            WM_COMMAND,
                            if accept { IDYES } else { IDNO } as WPARAM,
                            0,
                        );
                        let deadline = Instant::now() + Duration::from_secs(3);
                        while IsWindow(dialog) != 0 {
                            assert!(Instant::now() < deadline, "confirmation failed to close");
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        if accept {
                            loop {
                                let saved = storage::load(&test_dir).unwrap();
                                if let Some(saved_peer) = saved.peer {
                                    assert_eq!(saved_peer.fingerprint().unwrap(), expected);
                                    break;
                                }
                                assert!(Instant::now() < deadline, "trust not persisted after Yes");
                                std::thread::sleep(Duration::from_millis(10));
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(100));
                            assert!(storage::load(&test_dir).unwrap().peer.is_none());
                        }
                        assert_ne!(
                            IsWindowEnabled(owner),
                            0,
                            "owner remains disabled after confirmation"
                        );
                    }
                    PostMessageW(owner, WM_COMMAND, CONNECT as WPARAM, 0);
                    let deadline = Instant::now() + Duration::from_secs(6);
                    loop {
                        if text(GetDlgItem(owner, STATUS)).starts_with("连接失败")
                            && IsWindowEnabled(GetDlgItem(owner, CONNECT)) != 0
                        {
                            break;
                        }
                        assert!(
                            Instant::now() < deadline,
                            "failed connection left retry button disabled"
                        );
                        std::thread::sleep(Duration::from_millis(10));
                    }
                });
                *returned.lock().unwrap() = Some(result.is_ok());
                PostMessageW(owner, WM_CLOSE, 0, 0);
            });
            run(directory.clone(), false, None).unwrap();
            driver.join().unwrap();
            assert_eq!(*outcome.lock().unwrap(), Some(true));
            // This test creates only its own synthetic profile in this unique temporary directory.
            let _ = std::fs::remove_dir_all(directory);
        }
    }
    fn save_profile_for_test(directory: &std::path::Path, profile: &Profile) {
        storage::save(directory, profile).unwrap();
    }
}
