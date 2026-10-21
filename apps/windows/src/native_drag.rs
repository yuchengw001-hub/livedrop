//! OLE adapters. Source paths come only from CF_HDROP, and the destination is
//! chosen by the registered native drop target, never inferred from coordinates.
use crate::{
    engine::{Command, Desktop, Shared},
    native,
    protocol::{self, *},
    Result,
};
use std::{
    cell::RefCell,
    path::PathBuf,
    ptr,
    sync::{atomic::Ordering::*, mpsc::SyncSender, Arc, Mutex},
    time::{Duration, Instant},
};
struct ActiveLoop {
    files: Option<Arc<crate::virtual_files::VirtualFiles>>,
    shared: Arc<Shared>,
    local_pointer: bool,
    preview: isize,
    owner: isize,
    last_trace: std::cell::Cell<u64>,
}
thread_local! { static ACTIVE_LOOP: RefCell<Option<ActiveLoop>> = const { RefCell::new(None) }; }
struct LoopGuard(Arc<Shared>);
impl LoopGuard {
    fn enter(
        shared: Arc<Shared>,
        local_pointer: bool,
        preview: HWND,
        owner: HWND,
        files: Option<Arc<crate::virtual_files::VirtualFiles>>,
    ) -> Option<Self> {
        if shared.native_drag_running.swap(true, SeqCst) {
            return None;
        }
        ACTIVE_LOOP.with(|slot| {
            *slot.borrow_mut() = Some(ActiveLoop {
                files,
                shared: shared.clone(),
                local_pointer,
                preview: preview as isize,
                owner: owner as isize,
                last_trace: std::cell::Cell::new(0),
            })
        });
        Some(Self(shared))
    }
}
impl Drop for LoopGuard {
    fn drop(&mut self) {
        ACTIVE_LOOP.with(|slot| *slot.borrow_mut() = None);
        self.0.native_drag_running.store(false, SeqCst);
    }
}
/// # Safety
/// Call on the GUI STA during its existing timer/message pump. Post only to
/// this thread's own OLE capture window; never synthesize input into other apps.
pub unsafe fn pulse() {
    ACTIVE_LOOP.with(|slot| {
        let active = slot.borrow();
        let Some(active) = active.as_ref() else {
            return;
        };
        let s = &active.shared;
        let now = crate::engine::ticks();
        if now.saturating_sub(active.last_trace.get()) >= 1000 {
            active.last_trace.set(now);
            crate::diagnostics::trace(
                "ole-pump",
                [
                    s.mode.load(SeqCst) as u64,
                    (s.physical_buttons.load(SeqCst) & 1) as u64,
                    s.remote_drag_down.load(SeqCst) as u64,
                ],
            );
        }
        let cancel = !s.connected.load(SeqCst)
            || active.files.as_ref().is_some_and(|f| f.is_cancelled())
            || !s.allow_drag.load(SeqCst)
            || !s.allow_input.load(SeqCst)
            || s.locked.load(SeqCst)
            || s.drag_cancel.load(SeqCst)
            || s.mode.load(SeqCst)
                != if active.local_pointer {
                    LOCAL
                } else {
                    RECEIVING
                };
        let down = if active.local_pointer {
            s.physical_buttons.load(SeqCst) & 1 != 0
        } else {
            s.remote_drag_down.load(SeqCst)
        };
        if !cancel && down {
            return;
        }
        ShowWindow(active.preview as HWND, SW_HIDE);
        let captured = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetCapture();
        let capture = if captured.is_null() {
            active.owner as HWND
        } else {
            captured
        };
        if capture.is_null() {
            return;
        }
        if cancel {
            PostMessageW(
                capture,
                WM_KEYDOWN,
                windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE as usize,
                0,
            );
        } else {
            let mut point = windows_sys::Win32::Foundation::POINT::default();
            GetCursorPos(&mut point);
            windows_sys::Win32::Graphics::Gdi::ScreenToClient(capture, &mut point);
            let position = ((point.y as u32 & 0xffff) << 16) | (point.x as u32 & 0xffff);
            PostMessageW(capture, WM_LBUTTONUP, 0, position as isize);
        }
    });
}
use windows::{
    core::{implement, Ref, BOOL, HRESULT, PCWSTR},
    Win32::{
        Foundation::{
            DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HWND as OleWindow,
            POINTL,
        },
        System::{
            Com::{CoTaskMemFree, IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
            Ole::{
                DoDragDrop, IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl,
                OleInitialize, OleUninitialize, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
                DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::Shell::{Common::ITEMIDLIST, ILFindLastID, SHCreateDataObject, SHParseDisplayName},
    },
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    },
    UI::WindowsAndMessaging::*,
};

unsafe extern "system" fn edge_proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_NCHITTEST => HTCLIENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => DefWindowProcW(window, message, w, l),
    }
}

unsafe fn source_paths(data: &IDataObject) -> Result<Vec<PathBuf>> {
    let format = FORMATETC {
        cfFormat: 15,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut medium = data.GetData(&format)?;
    let result = (|| {
        if medium.tymed != TYMED_HGLOBAL.0 as u32 {
            return Err("source is not a local file list".into());
        }
        let handle = medium.u.hGlobal.0;
        let size = GlobalSize(handle);
        if !(24..=1024 * 1024).contains(&size) {
            return Err("invalid file list size".into());
        }
        let mem = GlobalLock(handle);
        if mem.is_null() {
            return Err("cannot access file list".into());
        }
        let parsed = (|| {
            let bytes = std::slice::from_raw_parts(mem as *const u8, size);
            let offset = u32::from_le_bytes(bytes[0..4].try_into()?) as usize;
            let wide = u32::from_le_bytes(bytes[16..20].try_into()?);
            if offset < 20 || !offset.is_multiple_of(2) || offset > size - 4 || wide == 0 {
                return Err("unsupported file list encoding".into());
            }
            let values = std::slice::from_raw_parts(
                (mem as *const u8).add(offset) as *const u16,
                (size - offset) / 2,
            );
            let mut paths = Vec::new();
            let mut start = 0;
            for (i, value) in values.iter().enumerate() {
                if *value == 0 {
                    if i == start {
                        return if paths.is_empty() {
                            Err("empty file drag".into())
                        } else {
                            Ok(paths)
                        };
                    }
                    if i - start > 32767 || paths.len() >= 100 {
                        return Err("file list exceeds limit".into());
                    }
                    let path = PathBuf::from(String::from_utf16(&values[start..i])?);
                    if !path.is_absolute() {
                        return Err("source file path is not absolute".into());
                    }
                    paths.push(path);
                    start = i + 1;
                }
            }
            Err("unterminated file list".into())
        })();
        GlobalUnlock(handle);
        parsed
    })();
    ReleaseStgMedium(&mut medium);
    result
}

#[implement(IDropTarget)]
struct EdgeTarget {
    shared: Arc<Shared>,
    commands: SyncSender<Command>,
}
impl IDropTarget_Impl for EdgeTarget_Impl {
    fn DragEnter(
        &self,
        data: Ref<'_, IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            *effect = DROPEFFECT_NONE;
        }
        let s = &self.shared;
        crate::diagnostics::trace(
            "edge-enter",
            [
                s.mode.load(SeqCst) as u64,
                s.drag_phase.load(SeqCst) as u64,
                (keys.0 & 1) as u64,
            ],
        );
        if !s.connected.load(SeqCst)
            || !s.allow_input.load(SeqCst)
            || !s.allow_drag.load(SeqCst)
            || !s.peer_drag.load(SeqCst)
            || s.locked.load(SeqCst)
            || !matches!(s.mode.load(SeqCst), LOCAL | RECEIVING)
            || (s.mode.load(SeqCst) == RECEIVING && !s.remote_drag_down.load(SeqCst))
            || keys.0 & 1 == 0
        {
            return Ok(());
        }
        if s.drag_phase
            .compare_exchange(DRAG_IDLE, DRAG_PREPARING, SeqCst, SeqCst)
            .is_err()
        {
            return Ok(());
        }
        s.drag_phase_started
            .store(crate::engine::ticks().max(1), SeqCst);
        s.drag_cancel_reason.store(0, SeqCst);
        let result = (|| -> Result<()> {
            let paths = unsafe { source_paths(data.as_ref().ok_or("missing source object")?)? };
            let id = protocol::random_id()?;
            let screen = native::screen();
            let fraction = ((point.y - screen.y).clamp(0, screen.height - 1) as i64 * 65535
                / (screen.height - 1) as i64) as u16;
            self.commands.try_send(Command::DragFiles {
                id,
                paths,
                right: s.peer_right.load(SeqCst),
                fraction,
            })?;
            Ok(())
        })();
        if result.is_err() {
            s.set_drag_phase(DRAG_IDLE);
            s.view.lock().unwrap().drag_status =
                "只接受普通本地文件/文件夹；无法读取拖动载荷".into();
        }
        Ok(())
    }
    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            *effect = DROPEFFECT_NONE;
        }
        Ok(())
    }
    fn DragLeave(&self) -> windows::core::Result<()> {
        crate::diagnostics::trace(
            "edge-leave",
            [self.shared.drag_phase.load(SeqCst) as u64, 0, 0],
        );
        if self.shared.drag_phase.load(SeqCst) == DRAG_PREPARING {
            self.shared.drag_cancel.store(true, SeqCst);
        }
        Ok(())
    }
    fn Drop(
        &self,
        _: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            *effect = DROPEFFECT_NONE;
        }
        self.shared.drag_cancel.store(true, SeqCst);
        crate::diagnostics::trace("edge-drop-cancel", [0; 3]);
        Ok(())
    }
}
pub struct Edge {
    window: HWND,
    shared: Arc<Shared>,
    _target: IDropTarget,
}
impl Edge {
    /// # Safety
    /// Install and drop on the GUI STA thread, which must keep pumping messages.
    pub unsafe fn install(shared: Arc<Shared>, commands: SyncSender<Command>) -> Result<Self> {
        OleInitialize(None)?;
        // STATIC text windows are skipped by WindowFromPoint. OLE needs a real
        // hit-testable top-level window to discover the registered DropTarget.
        let name = native::wide("LiveDropDragEdgeV1");
        let instance = GetModuleHandleW(ptr::null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(edge_proc),
            hInstance: instance,
            lpszClassName: name.as_ptr(),
            hbrBackground: (windows_sys::Win32::Graphics::Gdi::COLOR_HIGHLIGHT + 1) as _,
            ..std::mem::zeroed()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            OleUninitialize();
            return Err("cannot register native edge window class".into());
        }
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            name.as_ptr(),
            native::wide("").as_ptr(),
            WS_POPUP | WS_BORDER,
            0,
            0,
            8,
            8,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if window.is_null() {
            OleUninitialize();
            return Err("cannot create native edge target".into());
        }
        let target: IDropTarget = EdgeTarget {
            shared: shared.clone(),
            commands,
        }
        .into();
        if let Err(e) = RegisterDragDrop(OleWindow(window), &target) {
            DestroyWindow(window);
            OleUninitialize();
            return Err(e.into());
        }
        Ok(Self {
            window,
            shared,
            _target: target,
        })
    }
    /// # Safety
    /// Call only on the thread which installed this edge window.
    pub unsafe fn update(&self) {
        let s = &self.shared;
        if s.connected.load(SeqCst)
            && s.allow_input.load(SeqCst)
            && s.allow_drag.load(SeqCst)
            && s.peer_drag.load(SeqCst)
            && !s.locked.load(SeqCst)
            && matches!(s.mode.load(SeqCst), LOCAL | RECEIVING)
            && s.drag_phase.load(SeqCst) != DRAG_ACTIVE
        {
            let bounds = native::screen();
            SetWindowPos(
                self.window,
                HWND_TOPMOST,
                if s.peer_right.load(SeqCst) {
                    bounds.x + bounds.width - 8
                } else {
                    bounds.x
                },
                bounds.y,
                8,
                bounds.height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        } else {
            ShowWindow(self.window, SW_HIDE);
        }
    }
}
impl Drop for Edge {
    fn drop(&mut self) {
        unsafe {
            let _ = RevokeDragDrop(OleWindow(self.window));
            DestroyWindow(self.window);
            OleUninitialize();
        }
    }
}

struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe {
            CoTaskMemFree(Some(self.0 as _));
        }
    }
}
unsafe fn parse(path: &std::path::Path) -> Result<Pidl> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut result = ptr::null_mut();
    SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut result, 0, None)?;
    Ok(Pidl(result))
}
unsafe fn data_for_paths(paths: &[PathBuf]) -> Result<IDataObject> {
    if paths.is_empty() || paths.len() > 100 {
        return Err("invalid native drag roots".into());
    }
    let parent = paths[0].parent().ok_or("missing drag parent")?;
    if paths.iter().any(|p| p.parent() != Some(parent)) {
        return Err("native drag roots must share staging directory".into());
    }
    let folder = parse(parent)?;
    let items = paths.iter().map(|p| parse(p)).collect::<Result<Vec<_>>>()?;
    let children: Vec<*const ITEMIDLIST> = items.iter().map(|p| ILFindLastID(p.0) as _).collect();
    Ok(SHCreateDataObject(
        Some(folder.0),
        Some(&children),
        None::<&IDataObject>,
    )?)
}
#[implement(IDropSource)]
struct Source {
    files: Option<Arc<crate::virtual_files::VirtualFiles>>,
    shared: Arc<Shared>,
    commands: SyncSender<Command>,
    id: String,
    presented: std::sync::atomic::AtomicBool,
    query_seen: std::sync::atomic::AtomicBool,
    feedback_seen: std::sync::atomic::AtomicBool,
    target_accepts_copy: std::sync::atomic::AtomicBool,
    released_at: Mutex<Option<Instant>>,
    local_pointer: bool,
    preview: isize,
    cancel_reason: Arc<std::sync::atomic::AtomicU8>,
}
impl Source_Impl {
    fn down(&self) -> bool {
        if self.local_pointer {
            self.shared.physical_buttons.load(SeqCst) & 1 != 0
        } else {
            self.shared.remote_drag_down.load(SeqCst)
        }
    }
    fn present(&self) -> bool {
        if self.presented.load(SeqCst) {
            return true;
        }
        if self
            .presented
            .compare_exchange(false, true, SeqCst, SeqCst)
            .is_ok()
            && self
                .commands
                .try_send(Command::DragPresented(self.id.clone()))
                .is_err()
        {
            self.presented.store(false, SeqCst);
            self.shared.drag_cancel_reason.store(9, SeqCst);
            if let Some(files) = &self.files {
                files.cancel();
            }
            self.shared.drag_cancel.store(true, SeqCst);
            self.shared
                .error("原生拖放就绪通知排队失败；本次拖放已取消，连接保留");
            return false;
        }
        true
    }
}
impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, _: MODIFIERKEYS_FLAGS) -> HRESULT {
        if !self.query_seen.swap(true, SeqCst) {
            crate::diagnostics::trace(
                "ole-first-query",
                [
                    escape.as_bool() as u64,
                    self.local_pointer as u64,
                    self.down() as u64,
                ],
            );
        }
        let reason = if self.files.as_ref().is_some_and(|f| f.is_cancelled()) {
            match self.shared.drag_cancel_reason.load(SeqCst) {
                0 => 15,
                reason => reason,
            }
        } else if escape.as_bool() {
            1
        } else if !self.shared.connected.load(SeqCst) {
            2
        } else if !self.shared.allow_drag.load(SeqCst) {
            3
        } else if self.shared.locked.load(SeqCst) {
            4
        } else if !self.shared.allow_input.load(SeqCst) {
            5
        } else if self.shared.drag_cancel.load(SeqCst) {
            6
        } else if self.shared.mode.load(SeqCst)
            != if self.local_pointer { LOCAL } else { RECEIVING }
        {
            7
        } else {
            0
        };
        if reason != 0 {
            crate::diagnostics::trace("ole-cancel", [reason as u64, self.local_pointer as u64, 0]);
            let _ = self
                .cancel_reason
                .compare_exchange(0, reason, SeqCst, SeqCst);
            return DRAGDROP_S_CANCEL;
        }
        // Feedback with DROPEFFECT_NONE is not an accepting target. Do not
        // turn a physical release into a successful OLE drop until the real
        // Shell target has accepted COPY. Bound the wait so no ghost drag loop
        // can survive an unsupported desktop/window target.
        if !self.down() {
            let mut released = self.released_at.lock().unwrap();
            if released.is_none() {
                crate::diagnostics::trace(
                    "ole-release-seen",
                    [
                        self.local_pointer as u64,
                        self.feedback_seen.load(SeqCst) as u64,
                        self.target_accepts_copy.load(SeqCst) as u64,
                    ],
                );
            }
            let start = released.get_or_insert_with(Instant::now);
            if start.elapsed() > Duration::from_millis(700) {
                let _ = self.cancel_reason.compare_exchange(0, 14, SeqCst, SeqCst);
                return DRAGDROP_S_CANCEL;
            }
        } else {
            *self.released_at.lock().unwrap() = None;
        }
        if !self.feedback_seen.load(SeqCst) {
            return HRESULT(0);
        }
        if !self.present() {
            let _ = self.cancel_reason.compare_exchange(0, 9, SeqCst, SeqCst);
            return DRAGDROP_S_CANCEL;
        }
        if !self.down() && self.target_accepts_copy.load(SeqCst) {
            crate::diagnostics::trace("ole-drop-request", [self.local_pointer as u64, 0, 0]);
            DRAGDROP_S_DROP
        } else {
            HRESULT(0)
        }
    }
    fn GiveFeedback(&self, effect: DROPEFFECT) -> HRESULT {
        self.target_accepts_copy
            .store(effect.0 & DROPEFFECT_COPY.0 != 0, SeqCst);
        unsafe {
            if self.down() && !self.shared.drag_cancel.load(SeqCst) {
                Preview::follow(self.preview as HWND);
            } else {
                ShowWindow(self.preview as HWND, SW_HIDE);
            }
        }
        if !self.feedback_seen.swap(true, SeqCst) {
            crate::diagnostics::trace(
                "ole-first-feedback",
                [
                    effect.0 as u64,
                    self.local_pointer as u64,
                    self.down() as u64,
                ],
            );
        }
        if self.shared.mode.load(SeqCst) == if self.local_pointer { LOCAL } else { RECEIVING }
            && !self.present()
        {
            let _ = self.cancel_reason.compare_exchange(0, 9, SeqCst, SeqCst);
            self.shared.drag_cancel.store(true, SeqCst);
        }
        // The GUI timer wakes the OLE loop after release/cancellation. Posting
        // another button-up from GiveFeedback creates a feedback -> button-up
        // -> feedback loop, starving the timer and Shell's copy messages.
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}
// A transparent, non-activating badge also works with virtual files whose
// contents are not ready. It never becomes the OLE drop target or captures input.
struct Preview {
    window: HWND,
}
impl Preview {
    unsafe fn create(job: &crate::engine::NativeDrag) -> Self {
        crate::diagnostics::trace("preview-create", [0; 3]);
        let roots: Vec<_> = job
            .virtual_files
            .as_ref()
            .map(|f| f.entries.iter().filter(|e| e.parts.len() == 1).collect())
            .unwrap_or_default();
        let label = if roots.len() == 1 {
            format!("{}  ·  复制", roots[0].parts[0])
        } else {
            format!("{} 项  ·  复制", roots.len().max(job.paths.len()))
        };
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            native::wide("STATIC").as_ptr(),
            native::wide("").as_ptr(),
            WS_POPUP | WS_BORDER,
            0,
            0,
            240,
            44,
            ptr::null_mut(),
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        );
        if !window.is_null() {
            SetLayeredWindowAttributes(window, 0, 230, LWA_ALPHA);
            crate::diagnostics::trace("preview-icon-begin", [0; 3]);
            // A cosmetic badge must not wait on Shell/icon-service COM work
            // on the handoff's UI thread. This system icon is shared; do not
            // destroy it. File names and the COPY label remain unchanged.
            let icon = LoadIconW(ptr::null_mut(), IDI_APPLICATION);
            if !icon.is_null() {
                let child = CreateWindowExW(
                    0,
                    native::wide("STATIC").as_ptr(),
                    ptr::null(),
                    WS_CHILD | WS_VISIBLE | 3,
                    8,
                    13,
                    20,
                    20,
                    window,
                    ptr::null_mut(),
                    GetModuleHandleW(ptr::null()),
                    ptr::null(),
                );
                SendMessageW(child, 0x170, icon as usize, 0); // STM_SETICON
            }
            crate::diagnostics::trace("preview-icon-end", [0; 3]);
            CreateWindowExW(
                0,
                native::wide("STATIC").as_ptr(),
                native::wide(&label).as_ptr(),
                WS_CHILD | WS_VISIBLE | 0x4000 | 0x80,
                34,
                12,
                198,
                24,
                window,
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            );
            Self::follow(window);
        }
        crate::diagnostics::trace("preview-ready", [0; 3]);
        Self { window }
    }
    unsafe fn follow(window: HWND) {
        if window.is_null() {
            return;
        }
        let mut point = windows_sys::Win32::Foundation::POINT::default();
        if GetCursorPos(&mut point) != 0 {
            let bounds = native::screen();
            let x = if point.x + 258 < bounds.x + bounds.width {
                point.x + 18
            } else {
                point.x - 258
            };
            let y = if point.y + 62 < bounds.y + bounds.height {
                point.y + 18
            } else {
                point.y - 62
            };
            SetWindowPos(
                window,
                HWND_TOPMOST,
                x,
                y,
                240,
                44,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}
impl Drop for Preview {
    fn drop(&mut self) {
        unsafe {
            if !self.window.is_null() {
                DestroyWindow(self.window);
            }
        }
    }
}
fn task_active(job: &crate::engine::NativeDrag, shared: &Shared) -> bool {
    shared.connected.load(SeqCst)
        && shared.allow_drag.load(SeqCst)
        && shared.allow_input.load(SeqCst)
        && !shared.locked.load(SeqCst)
        && !shared.drag_cancel.load(SeqCst)
        && shared.mode.load(SeqCst) == if job.local_pointer { LOCAL } else { RECEIVING }
        && job
            .virtual_files
            .as_ref()
            .is_none_or(|files| !files.is_cancelled())
}
/// # Safety
/// Must run on the GUI STA with OleInitialize active and without a UI state lock.
/// All paths must be verified staging files retained beyond the native drag loop.
pub unsafe fn perform(
    owner: HWND,
    job: &crate::engine::NativeDrag,
    shared: Arc<Shared>,
    commands: SyncSender<Command>,
    _desktop: Arc<dyn Desktop>,
) -> Result<bool> {
    crate::diagnostics::trace(
        "ole-enter",
        [
            job.local_pointer as u64,
            shared.physical_buttons.load(SeqCst) as u64 & 1,
            shared.remote_drag_down.load(SeqCst) as u64,
        ],
    );
    if !task_active(job, &shared)
        || !(if job.local_pointer {
            shared.physical_buttons.load(SeqCst) & 1 != 0
        } else {
            shared.remote_drag_down.load(SeqCst)
        })
    {
        return Ok(false);
    }
    shared.error("");
    crate::diagnostics::trace("data-create", [0; 3]);
    let data = if let Some(files) = &job.virtual_files {
        crate::native_virtual::create(
            files.clone(),
            shared.clone(),
            commands.clone(),
            job.id.clone(),
        )?
    } else {
        data_for_paths(&job.paths)?
    };
    crate::diagnostics::trace("data-ready", [0; 3]);
    let preview = Preview::create(job);
    #[cfg(test)]
    tests::LAST_PREVIEW.with(|window| window.set(preview.window));
    // Shell initialization can outlive the handoff. Never start a fresh modal
    // drag loop for a task cancelled while the data object/preview was built.
    if !task_active(job, &shared) {
        crate::diagnostics::trace("ole-abort-before-loop", [0; 3]);
        return Ok(false);
    }
    let Some(_loop_guard) = LoopGuard::enter(
        shared.clone(),
        job.local_pointer,
        preview.window,
        owner,
        job.virtual_files.clone(),
    ) else {
        return Ok(false);
    };
    let cancel_reason = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let source: IDropSource = Source {
        files: job.virtual_files.clone(),
        query_seen: std::sync::atomic::AtomicBool::new(false),
        feedback_seen: std::sync::atomic::AtomicBool::new(false),
        target_accepts_copy: std::sync::atomic::AtomicBool::new(false),
        released_at: Mutex::new(None),
        cancel_reason: cancel_reason.clone(),
        shared: shared.clone(),
        commands,
        id: job.id.clone(),
        presented: std::sync::atomic::AtomicBool::new(false),
        local_pointer: job.local_pointer,
        preview: preview.window as isize,
    }
    .into();
    let mut effect = DROPEFFECT_NONE;
    let _ = owner;
    #[cfg(test)]
    if tests::RELEASE_BEFORE_OLE.with(|flag| flag.get()) {
        shared.physical_buttons.store(0, SeqCst);
    }
    #[cfg(test)]
    if tests::DRAIN_MOUSE_BEFORE_OLE.with(|flag| flag.get()) {
        // A remote receiver may have no queued mouse input until it grants
        // control. Exclude mouse messages created by the test's own windows.
        let mut message: MSG = std::mem::zeroed();
        while PeekMessageW(
            &mut message,
            ptr::null_mut(),
            WM_MOUSEFIRST,
            WM_MOUSELAST,
            PM_REMOVE,
        ) != 0
        {}
    }
    crate::diagnostics::trace("ole-loop-start", [0; 3]);
    // A handoff is started by a network command, not a WM_MOUSEMOVE handler.
    // When the real target belongs to another process, OLE's startup loop can
    // wait for mouse input on this STA before its first source callback. The
    // sender cannot forward that input until DragPresented grants control.
    // Seed exactly one message to OUR window. This does not inject a button
    // press into Explorer and does not move the system cursor.
    #[cfg(test)]
    let wake = std::env::var_os("LIVEDROP_TEST_SKIP_OLE_WAKE").is_none();
    #[cfg(not(test))]
    let wake = true;
    if wake {
        let mut point = windows_sys::Win32::Foundation::POINT::default();
        if GetCursorPos(&mut point) == 0 {
            return Err("cannot obtain native drag position".into());
        }
        windows_sys::Win32::Graphics::Gdi::ScreenToClient(owner, &mut point);
        let position = ((point.y as u32 & 0xffff) << 16) | (point.x as u32 & 0xffff);
        let down = if job.local_pointer {
            shared.physical_buttons.load(SeqCst) & 1 != 0
        } else {
            shared.remote_drag_down.load(SeqCst)
        };
        if owner.is_null()
            || PostMessageW(owner, WM_MOUSEMOVE, down as usize, position as isize) == 0
        {
            return Err("cannot wake native drag input queue".into());
        }
        crate::diagnostics::trace("ole-start-wake", [job.local_pointer as u64, down as u64, 0]);
    }
    let result = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
    crate::diagnostics::trace(
        "ole-exit",
        [
            result.0 as u32 as u64,
            effect.0 as u64,
            cancel_reason.load(SeqCst) as u64,
        ],
    );
    if result.is_err() {
        return Err(windows::core::Error::from_hresult(result).into());
    }
    if result != DRAGDROP_S_DROP || effect != DROPEFFECT_COPY {
        let ready = job.virtual_files.as_ref().is_none_or(|f| f.is_ready());
        let asynchronous = job
            .virtual_files
            .as_ref()
            .is_some_and(|f| f.in_operation.load(SeqCst) || f.finished.load(SeqCst));
        shared.error(&format!(
            "此次{}未落盘：{}；内容{}，Windows{}异步接收（结果 {:#x}，效果 {}，原因 {}）",
            if job.local_pointer {
                "回拖"
            } else {
                "拖放"
            },
            if result == DRAGDROP_S_CANCEL {
                "拖放会话取消"
            } else {
                "Windows未完成交接"
            },
            if ready { "已就绪" } else { "尚未就绪" },
            if asynchronous {
                "已进入"
            } else {
                "未进入"
            },
            result.0,
            effect.0,
            cancel_reason_text(cancel_reason.load(SeqCst))
        ));
    }
    Ok(result == DRAGDROP_S_DROP && effect == DROPEFFECT_COPY)
}

fn cancel_reason_text(reason: u8) -> &'static str {
    match reason {
        1 => "Esc/原生取消消息",
        2 => "连接断开",
        3 => "拖放授权关闭",
        4 => "本机已锁定",
        5 => "输入共享关闭",
        6 => "共享会话取消",
        7 => "控制状态变化",
        9 => "拖放命令队列不可用",
        14 => "目标窗口未接受复制，已安全取消",
        15 => "文件任务已取消",
        16 => "拖放准备超时",
        17 => "拖放交接超时",
        18 => "拖放落点等待超时",
        19 => "拖放返回等待超时",
        20 => "目标复制完成回执超时",
        10 => "按键交接已结束",
        11 => "OLE捕获未就绪",
        12 => "按下交接前已松手",
        13 => "系统拒绝按下交接",
        _ => "Windows返回，未触发本程序取消分支",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cancelled_during_setup_cannot_start_a_late_modal_loop() {
        for local_pointer in [false, true] {
            let shared = Shared::new(&crate::engine::Settings::default());
            shared.connected.store(true, SeqCst);
            shared.allow_input.store(true, SeqCst);
            shared.allow_drag.store(true, SeqCst);
            shared
                .mode
                .store(if local_pointer { LOCAL } else { RECEIVING }, SeqCst);
            let files = crate::virtual_files::VirtualFiles::new(vec![crate::bundle::Description {
                parts: vec!["fixture.txt".into()],
                directory: false,
                size: 1,
            }])
            .unwrap();
            let job = crate::engine::NativeDrag {
                id: "e".repeat(32),
                paths: vec![],
                local_pointer,
                virtual_files: Some(files.clone()),
            };
            assert!(task_active(&job, &shared));
            shared.locked.store(true, SeqCst);
            assert!(!task_active(&job, &shared));
            shared.locked.store(false, SeqCst);
            files.cancel();
            shared.drag_cancel.store(false, SeqCst);
            assert!(
                !task_active(&job, &shared),
                "task cancellation must survive the session resetting its global flag"
            );
        }
    }
    #[test]
    fn cancelled_payload_exits_local_drag_even_after_global_flag_is_cleared() {
        let shared = Arc::new(Shared::new(&crate::engine::Settings::default()));
        shared.connected.store(true, SeqCst);
        shared.allow_input.store(true, SeqCst);
        shared.allow_drag.store(true, SeqCst);
        shared.mode.store(LOCAL, SeqCst);
        shared.physical_buttons.store(1, SeqCst);
        let files = crate::virtual_files::VirtualFiles::new(vec![crate::bundle::Description {
            parts: vec!["fixture.txt".into()],
            directory: false,
            size: 1,
        }])
        .unwrap();
        let (tx, _rx) = std::sync::mpsc::sync_channel(8);
        let source: IDropSource = Source {
            files: Some(files.clone()),
            shared: shared.clone(),
            commands: tx,
            id: "a".repeat(32),
            presented: std::sync::atomic::AtomicBool::new(false),
            query_seen: std::sync::atomic::AtomicBool::new(false),
            feedback_seen: std::sync::atomic::AtomicBool::new(false),
            target_accepts_copy: std::sync::atomic::AtomicBool::new(false),
            released_at: Mutex::new(None),
            local_pointer: true,
            preview: 0,
            cancel_reason: Arc::new(std::sync::atomic::AtomicU8::new(0)),
        }
        .into();
        files.cancel();
        // Session cleanup consumes the global cancellation pulse, while a
        // local return remains LOCAL. The old OLE loop must still terminate.
        shared.drag_cancel.store(false, SeqCst);
        unsafe {
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(1)),
                DRAGDROP_S_CANCEL
            );
        }
    }
    use super::*;
    thread_local! { pub(super) static RELEASE_BEFORE_OLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    #[test]
    fn release_before_feedback_resolves_target_before_dropping_without_new_press() {
        for local_pointer in [false, true] {
            let shared = Arc::new(Shared::new(&crate::engine::Settings::default()));
            shared.connected.store(true, SeqCst);
            shared.allow_input.store(true, SeqCst);
            shared.allow_drag.store(true, SeqCst);
            shared
                .mode
                .store(if local_pointer { LOCAL } else { RECEIVING }, SeqCst);
            let desktop = Arc::new(CaptureDesktop::default());
            let (tx, rx) = std::sync::mpsc::sync_channel(8);
            let source: IDropSource = Source {
                files: None,
                shared,
                commands: tx,
                id: "e".repeat(32),
                local_pointer,
                preview: 0,
                presented: std::sync::atomic::AtomicBool::new(false),
                query_seen: std::sync::atomic::AtomicBool::new(false),
                feedback_seen: std::sync::atomic::AtomicBool::new(false),
                target_accepts_copy: std::sync::atomic::AtomicBool::new(false),
                released_at: Mutex::new(None),
                cancel_reason: Arc::new(std::sync::atomic::AtomicU8::new(0)),
            }
            .into();
            unsafe {
                assert_eq!(
                    source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                    HRESULT(0)
                );
                assert!(rx.try_recv().is_err(), "target has not been resolved yet");
                source.GiveFeedback(DROPEFFECT_NONE).ok().unwrap();
                assert!(matches!(rx.try_recv().unwrap(), Command::DragPresented(_)));
                assert_eq!(
                    source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                    HRESULT(0),
                    "DROPEFFECT_NONE is not an accepting target"
                );
                source.GiveFeedback(DROPEFFECT_COPY).ok().unwrap();
                assert_eq!(
                    source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                    DRAGDROP_S_DROP
                );
                assert_eq!(
                    source.QueryContinueDrag(true, MODIFIERKEYS_FLAGS(0)),
                    DRAGDROP_S_CANCEL
                );
            }
            assert_eq!(
                desktop.downs.load(SeqCst),
                0,
                "release must never create a fresh press"
            );
            assert_eq!(desktop.ups.load(SeqCst), 0);
        }
    }
    #[derive(Default)]
    struct CaptureDesktop {
        downs: std::sync::atomic::AtomicUsize,
        ups: std::sync::atomic::AtomicUsize,
        inject_native: bool,
    }
    impl Desktop for CaptureDesktop {
        fn screen(&self) -> crate::protocol::Screen {
            native::screen()
        }
        fn cursor(&self) -> (i32, i32) {
            (0, 0)
        }
        fn warp(&self, _: i32, _: i32) -> Result<()> {
            Ok(())
        }
        fn inject(&self, e: &crate::protocol::Input) -> Result<()> {
            if let crate::protocol::Input::Button { button: 1, down } = e {
                if *down {
                    assert!(
                        !unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetCapture() }
                            .is_null(),
                        "button primed before native capture"
                    );
                    self.downs.fetch_add(1, SeqCst);
                    if self.inject_native {
                        native::WinDesktop::default().begin_local_drag()?;
                    }
                } else {
                    self.ups.fetch_add(1, SeqCst);
                    if self.inject_native {
                        native::WinDesktop::default().end_local_drag()?;
                    }
                }
            }
            Ok(())
        }
        fn release_all(&self) {}
        fn clipboard_sequence(&self) -> u64 {
            0
        }
        fn clipboard_get(&self) -> Result<Option<String>> {
            Ok(None)
        }
        fn clipboard_set(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }
    #[implement(IDropTarget)]
    struct NoDrop;
    static TEST_DRAG_OVERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    impl IDropTarget_Impl for NoDrop_Impl {
        fn DragEnter(
            &self,
            _: Ref<'_, IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            e: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            unsafe {
                *e = DROPEFFECT_NONE;
            }
            Ok(())
        }
        fn DragOver(
            &self,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            e: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            TEST_DRAG_OVERS.fetch_add(1, SeqCst);
            unsafe {
                *e = DROPEFFECT_NONE;
            }
            Ok(())
        }
        fn DragLeave(&self) -> windows::core::Result<()> {
            Ok(())
        }
        fn Drop(
            &self,
            _: Ref<'_, IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            e: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            unsafe {
                *e = DROPEFFECT_NONE;
            }
            Ok(())
        }
    }
    thread_local! {
        pub(super) static DRAIN_MOUSE_BEFORE_OLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static TEST_TICKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        static TEST_CANCEL: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
        pub(super) static LAST_PREVIEW: std::cell::Cell<HWND> = const { std::cell::Cell::new(ptr::null_mut()) };
    }
    unsafe extern "system" fn loop_timer(_: HWND, _: u32, _: usize, _: u32) {
        let step = TEST_TICKS.with(|v| {
            v.set(v.get() + 1);
            v.get()
        });
        if step >= 4 {
            ACTIVE_LOOP.with(|slot| {
                if let Some(active) = slot.borrow().as_ref() {
                    if TEST_CANCEL.with(|v| v.get()) == 2 {
                        active.files.as_ref().unwrap().cancel();
                        active.shared.drag_cancel.store(false, SeqCst);
                    } else if TEST_CANCEL.with(|v| v.get()) == 1 {
                        active.shared.drag_cancel.store(true, SeqCst);
                    } else {
                        active.shared.physical_buttons.store(0, SeqCst);
                        active.shared.remote_drag_down.store(false, SeqCst);
                    }
                }
            });
            pulse();
        }
    }
    #[test]
    #[ignore = "Real OLE loop on a short-lived owned target window; no system input injected"]
    fn local_return_ole_loop_exits_on_release_and_cancel() {
        run_owned_loop(false, false, false);
    }
    #[test]
    #[ignore = "Real OLE Shell folder copy without a second injected desktop mouse press"]
    fn local_return_real_input_copies_through_shell() {
        run_owned_loop(true, false, false);
    }
    #[test]
    #[ignore = "Release before first OLE callback; actual Shell copy, no synthetic press after release"]
    fn local_return_released_before_ole_still_copies_through_shell() {
        run_owned_loop(true, true, false);
    }
    #[test]
    #[ignore = "Remote pointer OLE drop with content arriving after release; real Shell copy"]
    fn remote_pointer_drop_copies_delayed_folder_through_shell() {
        run_owned_loop(true, false, true);
    }
    #[test]
    #[ignore = "Actual DoDragDrop to a registered Shell target in another process"]
    fn cross_process_ole_handoff() {
        if let Some(root) = std::env::var_os("LIVEDROP_SHELL_TARGET_ROOT") {
            unsafe { external_shell_target(std::path::Path::new(&root)) };
            return;
        }
        run_owned_loop(true, false, true);
    }
    unsafe fn external_shell_target(root: &std::path::Path) {
        use windows::Win32::{
            System::Com::IBindCtx,
            UI::Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName},
        };
        native::dpi();
        OleInitialize(None).unwrap();
        let name = native::wide("LiveDropExternalShellTest");
        let class = WNDCLASSW {
            lpfnWndProc: Some(edge_proc),
            hInstance: GetModuleHandleW(ptr::null()),
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        assert_ne!(RegisterClassW(&class), 0);
        let coordinates: Vec<i32> = std::fs::read_to_string(root.join("target-position"))
            .unwrap()
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let point = windows_sys::Win32::Foundation::POINT {
            x: coordinates[0],
            y: coordinates[1],
        };
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            name.as_ptr(),
            name.as_ptr(),
            WS_POPUP,
            point.x - 80,
            point.y - 40,
            200,
            100,
            ptr::null_mut(),
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        );
        assert!(!window.is_null());
        let path = native::wide(&root.join("destination").to_string_lossy());
        let item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None::<&IBindCtx>).unwrap();
        let target: IDropTarget = item
            .BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject)
            .unwrap();
        RegisterDragDrop(OleWindow(window), &target).unwrap();
        SetWindowPos(
            window,
            HWND_TOPMOST,
            point.x - 80,
            point.y - 40,
            200,
            100,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        std::fs::write(root.join("target-ready"), (window as usize).to_string()).unwrap();
        let end = Instant::now() + Duration::from_secs(15);
        while !root.join("target-stop").exists() && Instant::now() < end {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        RevokeDragDrop(OleWindow(window)).unwrap();
        DestroyWindow(window);
        drop(target);
        OleUninitialize();
    }
    #[cfg(target_arch = "x86_64")]
    unsafe fn sample_test_thread(tid: u32) {
        use windows_sys::Win32::System::{Diagnostics::Debug::*, Threading::*};
        let process = GetCurrentProcess();
        SymSetOptions(SYMOPT_DEFERRED_LOADS | SYMOPT_UNDNAME | SYMOPT_FAIL_CRITICAL_ERRORS);
        if SymInitialize(process, ptr::null(), 1) == 0 {
            return;
        }
        let thread = OpenThread(
            THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
            0,
            tid,
        );
        if thread.is_null() {
            SymCleanup(process);
            return;
        }
        let mut addresses = [0u64; 24];
        let mut count = 0;
        let mut context = CONTEXT {
            ContextFlags: CONTEXT_ALL_AMD64,
            ..std::mem::zeroed()
        };
        if SuspendThread(thread) != u32::MAX {
            if GetThreadContext(thread, &mut context) != 0 {
                let mut frame: STACKFRAME64 = std::mem::zeroed();
                frame.AddrPC.Offset = context.Rip;
                frame.AddrStack.Offset = context.Rsp;
                frame.AddrFrame.Offset = context.Rbp;
                frame.AddrPC.Mode = AddrModeFlat;
                frame.AddrStack.Mode = AddrModeFlat;
                frame.AddrFrame.Mode = AddrModeFlat;
                while count < addresses.len()
                    && StackWalk64(
                        0x8664,
                        process,
                        thread,
                        &mut frame,
                        &mut context as *mut _ as _,
                        None,
                        Some(SymFunctionTableAccess64),
                        Some(SymGetModuleBase64),
                        None,
                    ) != 0
                {
                    addresses[count] = frame.AddrPC.Offset;
                    count += 1;
                }
            }
            ResumeThread(thread);
        }
        windows_sys::Win32::Foundation::CloseHandle(thread);
        for address in addresses.iter().take(count) {
            let mut storage = [0u64; 128];
            let symbol = storage.as_mut_ptr() as *mut SYMBOL_INFO;
            (*symbol).SizeOfStruct = std::mem::size_of::<SYMBOL_INFO>() as u32;
            (*symbol).MaxNameLen = 700;
            let mut offset = 0;
            if SymFromAddr(process, *address, &mut offset, symbol) != 0 {
                let name = std::slice::from_raw_parts(
                    (*symbol).Name.as_ptr() as *const u8,
                    (*symbol).NameLen as usize,
                );
                eprintln!("stack {} + {offset:x}", String::from_utf8_lossy(name));
            } else {
                eprintln!("stack {address:x}");
            }
        }
        SymCleanup(process);
    }
    fn run_owned_loop(shell: bool, early_release: bool, remote: bool) {
        native::dpi();
        let cross_process = std::thread::current()
            .name()
            .is_some_and(|n| n.ends_with("cross_process_ole_handoff"));
        if std::env::var_os("LIVEDROP_OWNED_OLE_LOOP").is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    if cross_process {
                        "native_drag::tests::cross_process_ole_handoff"
                    } else if remote {
                        "native_drag::tests::remote_pointer_drop_copies_delayed_folder_through_shell"
                    } else if early_release {
                        "native_drag::tests::local_return_released_before_ole_still_copies_through_shell"
                    } else if shell {
                        "native_drag::tests::local_return_real_input_copies_through_shell"
                    } else {
                        "native_drag::tests::local_return_ole_loop_exits_on_release_and_cancel"
                    },
                    "--nocapture",
                ])
                .env("LIVEDROP_OWNED_OLE_LOOP", "1")
                .spawn()
                .unwrap();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success());
                    return;
                }
                if std::time::Instant::now() >= end {
                    child.kill().unwrap();
                    let _ = child.wait();
                    panic!("owned native OLE loop did not terminate");
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        unsafe {
            OleInitialize(None).unwrap();
            let trace =
                std::env::temp_dir().join(format!("ld-ole-loop-{}.log", std::process::id()));
            crate::diagnostics::start_trace(&trace).unwrap();
            eprintln!("OLE trace: {}", trace.display());
            let mut point = windows_sys::Win32::Foundation::POINT::default();
            GetCursorPos(&mut point);
            assert!(
                (1..=6).all(
                    |k| windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(k) >= 0
                ),
                "release physical mouse buttons before native fixture test"
            );
            let name = native::wide("LiveDropOwnedOleLoopTest");
            let class = WNDCLASSW {
                lpfnWndProc: Some(edge_proc),
                hInstance: GetModuleHandleW(ptr::null()),
                lpszClassName: name.as_ptr(),
                ..std::mem::zeroed()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let owner = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                name.as_ptr(),
                native::wide("Return-drag test").as_ptr(),
                WS_POPUP,
                point.x - 80,
                point.y - 40,
                200,
                100,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            );
            assert!(!owner.is_null());
            let root = std::env::temp_dir()
                .join(format!("ldreturn-shell-{}", protocol::random_id().unwrap()));
            let target: IDropTarget = if shell {
                use windows::Win32::{
                    System::Com::IBindCtx,
                    UI::Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName},
                };
                std::fs::create_dir_all(root.join("source/folder/empty")).unwrap();
                std::fs::create_dir_all(root.join("destination")).unwrap();
                std::fs::write(
                    root.join("source/folder/fixture.txt"),
                    b"real captured input",
                )
                .unwrap();
                let path = native::wide(&root.join("destination").to_string_lossy());
                let item: IShellItem =
                    SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None::<&IBindCtx>).unwrap();
                item.BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject)
                    .unwrap()
            } else {
                NoDrop.into()
            };
            RegisterDragDrop(OleWindow(owner), &target).unwrap();
            SetWindowPos(
                owner,
                HWND_TOPMOST,
                point.x - 80,
                point.y - 40,
                200,
                100,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let settings = crate::engine::Settings::default();
            let shared = Arc::new(Shared::new(&settings));
            shared.connected.store(true, SeqCst);
            shared.allow_input.store(true, SeqCst);
            shared.allow_drag.store(true, SeqCst);
            let (tx, rx) = std::sync::mpsc::sync_channel(16);
            if cross_process {
                std::fs::write(
                    root.join("target-position"),
                    format!("{} {}", point.x, point.y),
                )
                .unwrap();
                ShowWindow(owner, SW_HIDE);
            }
            let mut external = cross_process.then(|| {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--ignored",
                        "--exact",
                        "native_drag::tests::cross_process_ole_handoff",
                        "--nocapture",
                    ])
                    .env("LIVEDROP_SHELL_TARGET_ROOT", &root)
                    .spawn()
                    .unwrap()
            });
            if cross_process {
                let end = Instant::now() + Duration::from_secs(3);
                while !root.join("target-ready").exists() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(root.join("target-ready").exists());
            }
            for cancel in if shell { &[0][..] } else { &[0, 1, 2][..] } {
                let desktop = Arc::new(CaptureDesktop {
                    inject_native: shell
                        || std::env::var_os("LIVEDROP_TEST_NATIVE_BUTTON").is_some(),
                    ..Default::default()
                });
                TEST_TICKS.with(|v| v.set(0));
                TEST_DRAG_OVERS.store(0, SeqCst);
                TEST_CANCEL.with(|v| v.set(*cancel));
                shared.physical_buttons.store(1, SeqCst);
                shared.remote_drag_down.store(true, SeqCst);
                shared
                    .mode
                    .store(if remote { RECEIVING } else { LOCAL }, SeqCst);
                RELEASE_BEFORE_OLE.with(|flag| flag.set(early_release));
                DRAIN_MOUSE_BEFORE_OLE.with(|flag| flag.set(remote));
                shared.drag_cancel.store(false, SeqCst);
                let entries = if shell {
                    crate::bundle::describe(
                        &[root.join("source/folder")],
                        &std::sync::atomic::AtomicBool::new(false),
                    )
                    .unwrap()
                } else {
                    vec![crate::bundle::Description {
                        parts: vec!["fixture.txt".into()],
                        directory: false,
                        size: 1,
                    }]
                };
                let files = crate::virtual_files::VirtualFiles::new(entries).unwrap();
                let ready = shell.then(|| {
                    let files = files.clone();
                    let source = root.join("source");
                    std::thread::spawn(move || {
                        // Shell must accept the drop before verified bytes arrive.
                        std::thread::sleep(Duration::from_millis(1000));
                        files.ready(source).unwrap();
                    })
                });
                let job = crate::engine::NativeDrag {
                    id: "d".repeat(32),
                    local_pointer: !remote,
                    paths: Vec::new(),
                    virtual_files: Some(files),
                };
                let timer = SetTimer(owner, 911, 20, Some(loop_timer));
                assert_ne!(timer, 0);
                // Keep the private test target under the pointer. A desktop
                // movement between iterations can otherwise drag the synthetic
                // payload into an unrelated real Shell window.
                assert_ne!(SetCursorPos(point.x, point.y), 0);
                if cross_process {
                    let target: usize = std::fs::read_to_string(root.join("target-ready"))
                        .unwrap()
                        .parse()
                        .unwrap();
                    assert_eq!(WindowFromPoint(point) as usize, target);
                } else {
                    assert_eq!(WindowFromPoint(point), owner);
                }
                let started = std::time::Instant::now();
                if cross_process {
                    let tid = windows_sys::Win32::System::Threading::GetCurrentThreadId();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(1));
                        use windows_sys::Win32::System::Diagnostics::Debug::*;
                        let session = OpenThreadWaitChainSession(0, None);
                        let mut nodes = [WAITCHAIN_NODE_INFO::default(); 16];
                        let mut count = 16;
                        let mut cycle = 0;
                        let ok = GetThreadWaitChain(
                            session,
                            0,
                            WCT_OUT_OF_PROC_FLAG,
                            tid,
                            &mut count,
                            nodes.as_mut_ptr(),
                            &mut cycle,
                        );
                        eprintln!("wait-chain tid={tid} ok={ok} cycle={cycle} count={count}");
                        for node in nodes.iter().take(count as usize) {
                            if node.ObjectType == WctThreadType {
                                let t = node.Anonymous.ThreadObject;
                                eprintln!(
                                    "thread pid={} tid={} status={}",
                                    t.ProcessId, t.ThreadId, node.ObjectStatus
                                );
                            } else {
                                eprintln!(
                                    "wait type={} status={}",
                                    node.ObjectType, node.ObjectStatus
                                );
                            }
                        }
                        CloseThreadWaitChainSession(session);
                        #[cfg(target_arch = "x86_64")]
                        sample_test_thread(tid);
                    });
                }
                assert_eq!(
                    perform(owner, &job, shared.clone(), tx.clone(), desktop.clone()).unwrap(),
                    shell,
                    "{}",
                    shared.view.lock().unwrap().error
                );
                assert_eq!(desktop.downs.load(SeqCst), 0);
                assert!(
                    TEST_DRAG_OVERS.load(SeqCst) < 200,
                    "release must not flood the OLE queue with feedback/button-up messages: {}",
                    TEST_DRAG_OVERS.load(SeqCst)
                );
                assert_eq!(
                    desktop.ups.load(SeqCst),
                    0,
                    "OLE must not leave a synthetic mouse button held"
                );
                KillTimer(owner, timer);
                assert!(
                    early_release || TEST_TICKS.with(|v| v.get()) >= 4,
                    "OLE loop must process the test's release/cancel timer"
                );
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(2),
                    "OLE loop stalled"
                );
                assert!(!shared.native_drag_running.load(SeqCst));
                assert!(ACTIVE_LOOP.with(|slot| slot.borrow().is_none()));
                assert_eq!(
                    IsWindow(LAST_PREVIEW.with(|v| v.get())),
                    0,
                    "the preview window must be destroyed after drop or cancellation"
                );
                if let Some(ready) = ready {
                    ready.join().unwrap();
                }
            }
            if shell {
                let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let mut completed = false;
                while std::time::Instant::now() < end {
                    while let Ok(command) = rx.try_recv() {
                        if let Command::DragFinished(_, accepted) = command {
                            assert!(accepted, "Shell rejected the actual copy");
                            completed = true;
                        }
                    }
                    if completed
                        && std::fs::read(root.join("destination/folder/fixture.txt"))
                            .is_ok_and(|bytes| bytes == b"real captured input")
                    {
                        break;
                    }
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                assert_eq!(
                    std::fs::read(root.join("destination/folder/fixture.txt")).unwrap(),
                    b"real captured input"
                );
                assert!(root.join("destination/folder/empty").is_dir());
                assert!(root.join("source/folder/fixture.txt").is_file());
                assert!(completed, "Shell EndOperation must acknowledge completion");
            }
            RevokeDragDrop(OleWindow(owner)).unwrap();
            if let Some(child) = external.as_mut() {
                std::fs::write(root.join("target-stop"), []).unwrap();
                assert!(child.wait().unwrap().success());
            }
            DestroyWindow(owner);
            drop(target);
            if shell {
                std::fs::remove_dir_all(root).unwrap();
            }
            OleUninitialize();
        }
    }
    #[test]
    #[ignore = "Real edge hit-test and OLE payload using a short-lived fixture window; no input injected"]
    fn edge_hit_test_and_file_payload() {
        if std::env::var_os("LIVEDROP_EDGE_TEST").is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "native_drag::tests::edge_hit_test_and_file_payload",
                    "--nocapture",
                ])
                .env("LIVEDROP_EDGE_TEST", "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        unsafe {
            let shared = Arc::new(Shared::new(&crate::engine::Settings::default()));
            shared.connected.store(true, SeqCst);
            shared.allow_input.store(true, SeqCst);
            shared.allow_drag.store(true, SeqCst);
            shared.peer_drag.store(true, SeqCst);
            let (tx, rx) = std::sync::mpsc::sync_channel(16);
            let edge = Edge::install(shared.clone(), tx).unwrap();
            let bounds = native::screen();
            assert!(bounds.width > 8 && bounds.height > 8);
            // Reproduce the old STATIC-text edge: Windows skips it even when
            // visible and topmost. A registered IDropTarget alone was not enough.
            let legacy = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                native::wide("STATIC").as_ptr(),
                native::wide("").as_ptr(),
                WS_POPUP | WS_BORDER,
                bounds.x,
                bounds.y,
                8,
                bounds.height,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            );
            assert!(!legacy.is_null());
            SetWindowPos(
                legacy,
                HWND_TOPMOST,
                bounds.x,
                bounds.y,
                8,
                bounds.height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            assert_ne!(
                WindowFromPoint(windows_sys::Win32::Foundation::POINT {
                    x: bounds.x + 3,
                    y: bounds.y + bounds.height / 2
                }),
                legacy,
                "legacy static edge must reproduce Windows skipping the target"
            );
            DestroyWindow(legacy);
            for right in [false, true] {
                shared.peer_right.store(right, SeqCst);
                edge.update();
                let point = windows_sys::Win32::Foundation::POINT {
                    x: if right {
                        bounds.x + bounds.width - 4
                    } else {
                        bounds.x + 3
                    },
                    y: bounds.y + bounds.height / 2,
                };
                assert_eq!(
                    WindowFromPoint(point),
                    edge.window,
                    "edge window must be discoverable by Windows hit testing on both sides"
                );
            }
            let root =
                std::env::temp_dir().join(format!("ldedge-{}", protocol::random_id().unwrap()));
            std::fs::create_dir_all(root.join("folder")).unwrap();
            let data = data_for_paths(&[root.join("folder")]).unwrap();
            let point = POINTL {
                x: bounds.x + bounds.width - 1,
                y: bounds.y + bounds.height / 2,
            };
            let mut effect = DROPEFFECT_COPY;
            edge._target
                .DragEnter(&data, MODIFIERKEYS_FLAGS(1), point, &mut effect)
                .unwrap();
            assert!(
                matches!(rx.try_recv().unwrap(), Command::DragFiles { paths, .. } if paths == vec![root.join("folder")])
            );
            assert_eq!(shared.drag_phase.load(SeqCst), DRAG_PREPARING);
            edge._target.DragLeave().unwrap();
            assert!(shared.drag_cancel.load(SeqCst));
            shared.drag_cancel.store(false, SeqCst);
            shared.drag_phase.store(DRAG_IDLE, SeqCst);
            shared.mode.store(RECEIVING, SeqCst);
            shared.remote_drag_down.store(true, SeqCst);
            edge.update();
            assert!(IsWindowVisible(edge.window) != 0);
            edge._target
                .DragEnter(&data, MODIFIERKEYS_FLAGS(1), point, &mut effect)
                .unwrap();
            assert!(
                matches!(rx.try_recv().unwrap(), Command::DragFiles { paths, .. } if paths == vec![root.join("folder")])
            );
            edge._target.DragLeave().unwrap();
            drop(data);
            drop(edge);
            std::fs::remove_dir_all(root).unwrap();
        }
    }
    #[test]
    #[ignore = "Creates native Shell IDataObject on a real Windows user desktop"]
    fn shell_data_object_roundtrips_local_folder_payload() {
        unsafe {
            OleInitialize(None).unwrap();
            let root =
                std::env::temp_dir().join(format!("ldole-{}", protocol::random_id().unwrap()));
            std::fs::create_dir_all(root.join("文件夹/空目录")).unwrap();
            let paths = vec![root.join("文件夹")];
            let data = data_for_paths(&paths).unwrap();
            assert_eq!(source_paths(&data).unwrap(), paths);
            let settings = crate::engine::Settings::default();
            let shared = Arc::new(Shared::new(&settings));
            shared.connected.store(true, SeqCst);
            shared.allow_drag.store(true, SeqCst);
            shared.allow_input.store(true, SeqCst);
            shared.peer_drag.store(true, SeqCst);
            let (tx, rx) = std::sync::mpsc::sync_channel(16);
            let source = Source {
                files: None,
                query_seen: std::sync::atomic::AtomicBool::new(false),
                feedback_seen: std::sync::atomic::AtomicBool::new(false),
                target_accepts_copy: std::sync::atomic::AtomicBool::new(false),
                released_at: Mutex::new(None),
                cancel_reason: Arc::new(std::sync::atomic::AtomicU8::new(0)),
                shared: shared.clone(),
                commands: tx.clone(),
                id: "a".repeat(32),
                presented: std::sync::atomic::AtomicBool::new(false),
                local_pointer: false,
                preview: 0,
            };
            let source: IDropSource = source.into();
            shared.mode.store(RECEIVING, SeqCst);
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                HRESULT(0)
            );
            shared.remote_drag_down.store(true, SeqCst);
            // No key change is needed to grant: initial OLE feedback is enough.
            source.GiveFeedback(DROPEFFECT_NONE).ok().unwrap();
            assert!(matches!(rx.try_recv().unwrap(), Command::DragPresented(_)));
            // Stale STA button state must neither cancel nor drop the payload.
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                HRESULT(0)
            );
            assert!(rx.try_recv().is_err());
            shared.remote_drag_down.store(false, SeqCst);
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(1)),
                HRESULT(0)
            );
            source.GiveFeedback(DROPEFFECT_COPY).ok().unwrap();
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(1)),
                DRAGDROP_S_DROP
            );
            shared.local();
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                DRAGDROP_S_CANCEL
            );
            let local: IDropSource = Source {
                files: None,
                query_seen: std::sync::atomic::AtomicBool::new(false),
                feedback_seen: std::sync::atomic::AtomicBool::new(false),
                target_accepts_copy: std::sync::atomic::AtomicBool::new(false),
                released_at: Mutex::new(None),
                cancel_reason: Arc::new(std::sync::atomic::AtomicU8::new(0)),
                shared: shared.clone(),
                commands: tx,
                id: "b".repeat(32),
                presented: std::sync::atomic::AtomicBool::new(false),
                local_pointer: true,
                preview: 0,
            }
            .into();
            shared.drag_cancel.store(false, SeqCst);
            shared.physical_buttons.store(1, SeqCst);
            assert_eq!(
                local.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                HRESULT(0)
            );
            shared.physical_buttons.store(0, SeqCst);
            local.GiveFeedback(DROPEFFECT_COPY).ok().unwrap();
            assert_eq!(
                local.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(1)),
                DRAGDROP_S_DROP
            );
            let preview = Preview::create(&crate::engine::NativeDrag {
                id: "c".repeat(32),
                local_pointer: true,
                paths: vec![root.clone()],
                virtual_files: None,
            });
            assert!(!preview.window.is_null());
            assert!(IsWindowVisible(preview.window) != 0);
            assert_eq!(
                GetWindowLongW(preview.window, GWL_EXSTYLE) as u32
                    & (WS_EX_TRANSPARENT | WS_EX_NOACTIVATE),
                WS_EX_TRANSPARENT | WS_EX_NOACTIVATE
            );
            let preview_window = preview.window;
            drop(preview);
            assert_eq!(IsWindow(preview_window), 0);
            drop(data);
            std::fs::remove_dir_all(root).unwrap();
            OleUninitialize();
        }
    }
}
