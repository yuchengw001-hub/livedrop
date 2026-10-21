use super::*;

pub(super) unsafe fn build(app: &mut App) {
    label(app, "LiveDrop", 0, 20, 200, 28);
    button(app, "首页", HOME, 386, 16, 90);
    button(app, "设备连接", PAIR_PAGE, 486, 16, 110);
    button(app, "设置", SETTINGS_PAGE, 606, 16, 100);
    app.status = label(app, "启动中…", 0, 62, 706, 44);
    SetWindowLongPtrW(app.status, GWLP_ID, STATUS as isize);
    app.error = label(app, "", 0, 610, 706, 54);
    button(app, "返回本机", RETURN, 0, 666, 120);
    label(app, "紧急返回  Ctrl + Alt + F10", 136, 671, 330, 24);
    button(app, "断开连接", DISCONNECT, 586, 666, 120);

    app.building_page.set(0);
    label(app, "让两台电脑共用鼠标键盘", 70, 164, 600, 40);
    label(
        app,
        "在另一台 Windows 也打开 LiveDrop，然后连接。",
        70,
        222,
        600,
        32,
    );
    label(
        app,
        "1 连接设备     →     2 排列屏幕     →     3 开始使用",
        70,
        294,
        600,
        32,
    );
    button(app, "连接另一台电脑", PAIR_PAGE, 70, 360, 260);
    label(
        app,
        "连接后可共享鼠标键盘、发送文字和文件。",
        70,
        432,
        600,
        28,
    );
    label(app, "首次连接需要双方核对设备身份。", 70, 470, 600, 28);

    app.building_page.set(1);
    label(app, "1 连接另一台电脑", 0, 118, 680, 32);
    label(
        app,
        "先互换配对码，双方核对指纹并信任，再任选一端连接。",
        0,
        158,
        706,
        40,
    );
    label(
        app,
        &format!("这台电脑 · {}", app.profile.settings.name),
        0,
        212,
        340,
        28,
    );
    label(app, "另一台电脑", 366, 212, 340, 28);
    app.code = edit(app, "", 0, 252, 340, 92, true);
    SendMessageW(app.code, EM_SETREADONLY, 1, 0);
    app.peer_code = edit(app, "", 366, 252, 340, 92, true);
    button(app, "复制我的配对码", COPY, 0, 360, 200);
    button(app, "核对并信任对方", TRUST, 366, 360, 200);
    let hash = app.profile.identity.fingerprint();
    label(
        app,
        &format!("本机指纹（供对方核对）\n{}\n{}", &hash[..32], &hash[32..]),
        0,
        410,
        348,
        90,
    );
    label(
        app,
        "将对方的完整配对码粘贴到上方。\n点击核对时，与对方屏幕的指纹比对。",
        366,
        410,
        340,
        90,
    );
    button(app, "双方已信任，连接", CONNECT, 0, 528, 250);
    button(app, "排列屏幕", DESKTOP_PAGE, 366, 528, 250);

    app.building_page.set(2);
    label(app, "2 排列屏幕", 0, 118, 340, 30);
    app.screens = child(
        app,
        "STATIC",
        "\n这台电脑",
        WS_BORDER | windows_sys::Win32::System::SystemServices::SS_CENTER,
        0,
        70,
        160,
        250,
        84,
    );
    label(app, "↔", 334, 190, 40, 30);
    app.screen_peer = child(
        app,
        "STATIC",
        "\n另一台电脑",
        WS_BORDER | windows_sys::Win32::System::SystemServices::SS_CENTER,
        0,
        390,
        160,
        250,
        84,
    );
    label(app, "另一台电脑在本机的", 0, 260, 230, 26);
    app.side = combo(
        app,
        &["左边", "右边"],
        240,
        255,
        150,
        app.profile.settings.peer_right as usize,
    );
    SetWindowLongPtrW(app.side, GWLP_ID, SIDE as isize);
    label(
        app,
        "选择后立即生效；另一端请选相反方向。",
        406,
        260,
        300,
        48,
    );
    label(app, "3 开始使用", 0, 320, 340, 28);
    app.control_status = label(app, "鼠标在这台电脑", 0, 360, 706, 28);
    app.start = button(app, "开始共享鼠标键盘", START, 0, 400, 240);
    app.pause = button(app, "暂停共享", LOCK, 258, 400, 160);
    button(app, "切到另一台", CONTROL, 436, 400, 170);
    label(app, "双方都需开启共享。默认移到相邻边缘立即申请切换。\n暂停共享不会锁屏；也可用 Ctrl + Alt + F9 切换。", 0, 444, 706, 48);
    button(app, "发送文件…", SEND, 0, 508, 180);
    button(app, "发送当前文字", CLIP, 196, 508, 180);
    button(app, "取消选中传输", CANCEL, 392, 508, 180);
    app.queue_empty = label(
        app,
        "文件越大/越多，耗时越长。跨屏目录出现不代表完成，请查看传输进度。",
        0,
        556,
        706,
        42,
    );
    app.queue = child(
        app,
        "LISTBOX",
        "",
        WS_TABSTOP | WS_BORDER | WS_VSCROLL | WS_HSCROLL | LBS_NOTIFY as u32,
        0,
        0,
        548,
        706,
        58,
    );
    SendMessageW(app.queue, LB_SETHORIZONTALEXTENT, 1600, 0);

    app.building_page.set(3);
    label(app, "设置", 0, 118, 680, 32);
    label(app, "边缘响应", 310, 118, 130, 28);
    app.delay = combo(
        app,
        &[
            "立即切换 · 无需停留",
            "快速 · 60 ms",
            "标准 · 150 ms",
            "防误触 · 250 ms",
        ],
        440,
        114,
        266,
        match app.profile.settings.edge_delay_ms {
            0 => 0,
            1..=99 => 1,
            100..=199 => 2,
            _ => 3,
        },
    );
    SetWindowLongPtrW(app.delay, GWLP_ID, DELAY as isize);
    label(app, "文字剪贴板", 0, 174, 200, 26);
    app.clipboard = combo(
        app,
        &["关闭", "仅发送", "仅接收", "双向同步", "手动发送（默认）"],
        230,
        170,
        300,
        app.profile.settings.clipboard as usize,
    );
    SetWindowLongPtrW(app.clipboard, GWLP_ID, CLIPBOARD as isize);
    label(
        app,
        "选择后生效。仅同步纯文本；双向同步可能传出敏感文字。",
        0,
        214,
        706,
        40,
    );
    label(app, "文件接收目录", 0, 270, 250, 26);
    app.receive = edit(
        app,
        &app.profile.settings.receive_dir.to_string_lossy(),
        0,
        306,
        706,
        30,
        false,
    );
    app.auto = child(
        app,
        "BUTTON",
        "自动接收已配对设备的文件",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        0,
        0,
        354,
        600,
        28,
    );
    if app.profile.settings.auto_accept {
        SendMessageW(app.auto, BM_SETCHECK, BST_CHECKED as usize, 0);
    }
    app.drag_allow = child(
        app,
        "BUTTON",
        "允许原生跨屏拖放（实验，选择后立即保存）",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        0,
        0,
        390,
        706,
        28,
    );
    if app.profile.settings.allow_drag {
        SendMessageW(app.drag_allow, BM_SETCHECK, BST_CHECKED as usize, 0);
    }
    SetWindowLongPtrW(app.drag_allow, GWLP_ID, DRAG_TOGGLE as isize);
    app.file_clipboard = child(
        app,
        "BUTTON",
        "文件复制粘贴：自动发送复制的文件/文件夹（双方开启，即时保存）",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        0,
        0,
        426,
        706,
        28,
    );
    SetWindowLongPtrW(app.file_clipboard, GWLP_ID, FILE_CLIPBOARD_TOGGLE as isize);
    if app.profile.settings.file_clipboard {
        SendMessageW(app.file_clipboard, BM_SETCHECK, BST_CHECKED as usize, 0);
    }
    label(app, "高级连接地址（网卡或 IP 变化时修改）", 0, 468, 680, 26);
    app.address = child(
        app,
        "COMBOBOX",
        "",
        WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWN as u32,
        0,
        0,
        502,
        400,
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
    app.listener_status = label(app, "正在检查本机监听端口…", 0, 540, 706, 40);
    button(app, "保存目录与连接设置", APPLY, 0, 598, 250);
    button(app, "移除已信任设备", FORGET, 420, 598, 250);
    // This internal check state is changed only by the user's explicit Start action.
    app.building_page.set(8);
    app.allow = child(app, "BUTTON", "", BS_AUTOCHECKBOX as u32, 0, 0, 0, 1, 1);
    layout(app);
}
