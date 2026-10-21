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
    cell::RefCell,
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
struct App {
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
    side: HWND,
    clipboard: HWND,
    allow: HWND,
    auto: HWND,
    status: HWND,
    control_status: HWND,
    error: HWND,
    queue: HWND,
    overlay: HWND,
    scale: i32,
    font: HFONT,
    shown_offer: Option<String>,
    smoke: bool,
    switch_requested: bool,
    snapshot: Option<PathBuf>,
}
thread_local! {static APP:RefCell<Option<App>>=const{RefCell::new(None)};}
unsafe fn text(window: HWND) -> String {
    let len = GetWindowTextLengthW(window).clamp(0, 8192);
    let mut data = vec![0; len as usize + 1];
    GetWindowTextW(window, data.as_mut_ptr(), data.len() as i32);
    String::from_utf16_lossy(&data[..len as usize])
}
unsafe fn set(window: HWND, value: &str) {
    SetWindowTextW(window, wide(value).as_ptr());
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
        x * app.scale,
        y * app.scale,
        w * app.scale,
        h * app.scale,
        app.window,
        id as HMENU,
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    );
    SendMessageW(handle, WM_SETFONT, app.font as WPARAM, 1);
    handle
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
unsafe fn apply(app: &mut App) -> Result<()> {
    let mut settings = app.profile.settings.clone();
    settings.listen = text(app.address).trim().parse()?;
    if !crate::link::lan(settings.listen.ip()) || settings.listen.port() == 0 {
        return Err("本机地址必须是有效局域网 IPv4:端口".into());
    }
    settings.receive_dir = PathBuf::from(text(app.receive).trim());
    if !settings.receive_dir.is_absolute() {
        return Err("接收目录必须是绝对路径".into());
    }
    settings.peer_right = SendMessageW(app.side, CB_GETCURSEL, 0, 0) == 1;
    settings.clipboard = SendMessageW(app.clipboard, CB_GETCURSEL, 0, 0) as u8;
    settings.allow_input = checked(app.allow);
    settings.auto_accept = checked(app.auto);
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
    match id {
        APPLY => apply(app)?,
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
            if MessageBoxW(
                app.window,
                wide(&prompt).as_ptr(),
                wide("确认设备身份").as_ptr(),
                MB_YESNO | MB_ICONQUESTION,
            ) == IDYES
            {
                app.profile.peer = Some(peer.clone());
                save(app)?;
                command(app, Command::Pair(peer));
            }
        }
        CONNECT => {
            apply(app)?;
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
        SEND => {
            let files = pick_files(app.window);
            if !files.is_empty() {
                command(app, Command::Files(files));
            }
        }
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
unsafe fn refresh(app: &mut App) {
    app.engine
        .shared
        .ui_pulse
        .store(crate::engine::ticks(), SeqCst);
    if app.smoke {
        set(app.status, &app.engine.shared.view.lock().unwrap().status);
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
    let mode = s.mode.load(Relaxed);
    let state = match mode {
        SENDING => "正在控制对端 · Ctrl+Alt+F10 返回",
        RECEIVING => "正在被对端控制 · 动本机键鼠可夺回",
        PENDING => "等待控制确认…",
        _ => "当前控制本机",
    };
    let (status, error, rows, offer, peer) = {
        let v = s.view.lock().unwrap();
        (
            v.status.clone(),
            v.error.clone(),
            v.transfers.clone(),
            v.offers.first().cloned(),
            v.peer.clone(),
        )
    };
    set(
        app.status,
        &format!(
            "{}{}",
            status,
            if s.locked.load(Relaxed) {
                " · 已锁定本机"
            } else {
                ""
            }
        ),
    );
    set(app.control_status, state);
    set(app.error, &error);
    let selection = SendMessageW(app.queue, LB_GETCURSEL, 0, 0);
    SendMessageW(app.queue, WM_SETREDRAW, 0, 0);
    SendMessageW(app.queue, LB_RESETCONTENT, 0, 0);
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
            "{} {} | {}% | {:.1} MiB/s | {}",
            if row.receiving { "↓" } else { "↑" },
            row.name,
            percent,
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
    if matches!(mode, SENDING | RECEIVING) {
        set(app.overlay, &format!("LiveDrop · {} · {}", peer, state));
        ShowWindow(app.overlay, SW_SHOWNOACTIVATE);
    } else {
        ShowWindow(app.overlay, SW_HIDE);
    }
    if let Some(offer) = offer {
        if app.shown_offer.as_deref() != Some(&offer.id) {
            app.shown_offer = Some(offer.id.clone());
            let prompt=format!("来自已配对设备：{}\n文件：{}\n大小：{} 字节\n保存到：{}\n\n接收后校验 SHA-256，不自动打开。是否接收？",peer,offer.name,offer.size,app.profile.settings.receive_dir.display());
            let accepted = MessageBoxW(
                app.window,
                wide(&prompt).as_ptr(),
                wide("接收文件").as_ptr(),
                MB_YESNO | MB_ICONQUESTION,
            ) == IDYES;
            command(app, Command::Accept(offer.id, accepted));
        }
    }
}
unsafe extern "system" fn wndproc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_CTLCOLORSTATIC {
        SetBkMode(w as HDC, TRANSPARENT as i32);
        SetTextColor(w as HDC, 0x00202020);
        return GetStockObject(WHITE_BRUSH) as LRESULT;
    }
    if message == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    let handled = APP.with(|cell| {
        let Ok(mut value) = cell.try_borrow_mut() else {
            return true;
        };
        let Some(app) = value.as_mut() else {
            return false;
        };
        match message {
            WM_COMMAND => {
                if let Err(error) = action(app, (w & 0xffff) as i32) {
                    app.engine.shared.error(&format!("操作失败：{error}"));
                }
                true
            }
            WM_TIMER => {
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
        let scale = (GetDpiForSystem() / 96).max(1) as i32;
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
            wide("LiveDrop · Windows 双机协作 0.1.0").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1060 * scale,
            750 * scale,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if window.is_null() {
            return Err("cannot create LiveDrop window".into());
        }
        desktop.window.store(window as isize, Relaxed);
        let font = CreateFontW(
            -16 * scale,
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
        );
        let mut app = App {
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
            side: ptr::null_mut(),
            clipboard: ptr::null_mut(),
            allow: ptr::null_mut(),
            auto: ptr::null_mut(),
            status: ptr::null_mut(),
            control_status: ptr::null_mut(),
            error: ptr::null_mut(),
            queue: ptr::null_mut(),
            overlay: ptr::null_mut(),
            scale,
            font,
            shown_offer: None,
            smoke,
            switch_requested: false,
            snapshot: snapshot_path,
        };
        label(&app, "LiveDrop", 20, 15, 220, 32);
        app.status = label(&app, "启动中…", 350, 17, 670, 28);
        label(&app, "连接与配对", 20, 60, 300, 28);
        label(&app, "本机局域网 IPv4:端口（可下拉选择）", 20, 95, 310, 24);
        app.address = child(
            &app,
            "COMBOBOX",
            "",
            WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWN as u32,
            0,
            20,
            122,
            300,
            200,
        );
        for ip in storage::addresses() {
            let value = format!("{}:{}", ip, app.profile.settings.listen.port());
            SendMessageW(
                app.address,
                CB_ADDSTRING,
                0,
                wide(&value).as_ptr() as LPARAM,
            );
        }
        set(app.address, &app.profile.settings.listen.to_string());
        label(&app, "我的配对码（仅含公钥）", 20, 158, 300, 24);
        app.code = edit(&app, "", 20, 185, 300, 84, true);
        SendMessageW(app.code, EM_SETREADONLY, 1, 0);
        button(&app, "复制我的配对码", COPY, 20, 278, 170);
        label(
            &app,
            &{
                let hash = app.profile.identity.fingerprint();
                format!("本机 SHA-256 指纹\n{}\n{}", &hash[..32], &hash[32..])
            },
            20,
            318,
            300,
            76,
        );
        label(&app, "粘贴对方配对码，再核对并确认信任", 20, 398, 310, 24);
        app.peer_code = edit(&app, "", 20, 425, 300, 84, true);
        button(&app, "核对并信任", TRUST, 20, 520, 145);
        button(&app, "撤销设备信任", FORGET, 175, 520, 145);
        button(&app, "连接 / 重连", CONNECT, 20, 563, 145);
        button(&app, "立即断开", DISCONNECT, 175, 563, 145);
        label(&app,"局域网优先 · TLS 1.3 双向认证\n每次启动需重新勾选允许输入。\n不绕过 UAC / 登录屏幕安全限制。",20,614,310,76);
        app.control_status = label(&app, "当前控制本机", 350, 60, 670, 28);
        app.allow = child(
            &app,
            "BUTTON",
            "允许跨屏 / 对方控制本机",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
            0,
            350,
            100,
            330,
            28,
        );
        label(&app, "对方位于", 350, 143, 110, 24);
        app.side = combo(
            &app,
            &["本机左侧", "本机右侧"],
            460,
            138,
            180,
            app.profile.settings.peer_right as usize,
        );
        button(&app, "开始控制对方", CONTROL, 660, 138, 170);
        button(&app, "锁定 / 解锁本机", LOCK, 840, 138, 170);
        label(&app,"鼠标到外侧边缘停留 250ms 后继续推动即可切换。\nCtrl+Alt+F9 切换；F10 返回（均加 Ctrl+Alt）。",350,180,670,54);
        label(&app, "文字剪贴板", 350, 246, 140, 24);
        app.clipboard = combo(
            &app,
            &["关闭", "仅发送", "仅接收", "双向同步", "手动发送（默认）"],
            490,
            240,
            230,
            app.profile.settings.clipboard as usize,
        );
        button(&app, "发送当前文字", CLIP, 740, 240, 200);
        label(
            &app,
            "仅纯文本，最大 64 KiB。双向同步可能包含敏感内容。",
            350,
            280,
            670,
            24,
        );
        label(&app, "文件接收目录", 350, 319, 150, 24);
        app.receive = edit(
            &app,
            &app.profile.settings.receive_dir.to_string_lossy(),
            350,
            347,
            660,
            28,
            false,
        );
        app.auto = child(
            &app,
            "BUTTON",
            "自动接收已配对设备的文件（默认关闭）",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
            0,
            350,
            384,
            580,
            28,
        );
        if app.profile.settings.auto_accept {
            SendMessageW(app.auto, BM_SETCHECK, BST_CHECKED as usize, 0);
        }
        button(&app, "应用设置", APPLY, 350, 426, 150);
        button(&app, "选择文件发送…", SEND, 515, 426, 200);
        button(&app, "取消选中传输", CANCEL, 730, 426, 190);
        label(
            &app,
            "也可将文件拖入本窗口；不支持拖入文件夹。",
            350,
            466,
            660,
            24,
        );
        app.queue = child(
            &app,
            "LISTBOX",
            "",
            WS_BORDER | WS_VSCROLL | WS_HSCROLL | LBS_NOTIFY as u32,
            0,
            350,
            497,
            660,
            124,
        );
        SendMessageW(app.queue, LB_SETHORIZONTALEXTENT, 1600, 0);
        app.error = label(&app, "", 350, 630, 660, 58);
        app.overlay = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            wide("STATIC").as_ptr(),
            wide("").as_ptr(),
            WS_POPUP | WS_BORDER | windows_sys::Win32::System::SystemServices::SS_CENTER,
            30 * scale,
            15 * scale,
            850 * scale,
            34 * scale,
            window,
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        SendMessageW(app.overlay, WM_SETFONT, font as WPARAM, 1);
        refresh_code(&app)?;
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
            TranslateMessage(&message);
            DispatchMessageW(&message);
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
