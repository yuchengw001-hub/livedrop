//! Shell virtual files: metadata now, verified streams later. Pending streams
//! never wait on the UI STA; unsupported synchronous targets receive E_PENDING.
use crate::{
    engine::{Command, Shared},
    native::wide,
    virtual_files::VirtualFiles,
    Result,
};
use std::{
    mem::ManuallyDrop,
    ptr,
    sync::{atomic::Ordering::*, mpsc::SyncSender, Arc},
    thread::ThreadId,
};
use windows::{
    core::{implement, Ref, BOOL, HRESULT, PCWSTR},
    Win32::{
        Foundation::*,
        System::{Com::*, Ole::ReleaseStgMedium},
        UI::Shell::*,
    },
};
use windows_sys::Win32::System::{
    DataExchange::RegisterClipboardFormatW,
    Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
};
#[implement(IDataObject, IDataObjectAsyncCapability)]
struct Data {
    files: Arc<VirtualFiles>,
    shared: Arc<Shared>,
    commands: SyncSender<Command>,
    id: String,
    descriptor: u16,
    contents: u16,
    preferred: u16,
    ui_thread: ThreadId,
}
fn format(cf: u16, tymed: u32, index: i32) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: index,
        tymed,
    }
}
fn error(code: HRESULT) -> windows::core::Error {
    windows::core::Error::from_hresult(code)
}
unsafe fn global(bytes: &[u8]) -> windows::core::Result<STGMEDIUM> {
    let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
    if handle.is_null() {
        return Err(error(E_OUTOFMEMORY));
    }
    let data = GlobalLock(handle);
    if data.is_null() {
        windows_sys::Win32::Foundation::GlobalFree(handle);
        return Err(error(E_OUTOFMEMORY));
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), data as *mut u8, bytes.len());
    GlobalUnlock(handle);
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 {
            hGlobal: HGLOBAL(handle),
        },
        pUnkForRelease: ManuallyDrop::new(None),
    })
}
impl IDataObject_Impl for Data_Impl {
    fn GetData(&self, request: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        unsafe {
            if request.is_null() {
                return Err(error(E_POINTER));
            }
            let f = &*request;
            self.QueryGetData(request).ok()?;
            if f.cfFormat == self.descriptor {
                let n = self.files.entries.len();
                let mut bytes = vec![0u8; 4 + n * std::mem::size_of::<FILEDESCRIPTORW>()];
                bytes[..4].copy_from_slice(&(n as u32).to_le_bytes());
                for (i, e) in self.files.entries.iter().enumerate() {
                    let mut d = FILEDESCRIPTORW {
                        dwFlags: (FD_ATTRIBUTES.0 | FD_FILESIZE.0 | FD_PROGRESSUI.0) as u32,
                        dwFileAttributes: if e.directory { 0x10 } else { 0x80 },
                        nFileSizeHigh: (e.size >> 32) as u32,
                        nFileSizeLow: e.size as u32,
                        ..Default::default()
                    };
                    let name: Vec<u16> = e.parts.join("\\").encode_utf16().collect();
                    if name.len() >= 260 {
                        return Err(error(DV_E_FORMATETC));
                    }
                    let mut filename = [0u16; 260];
                    filename[..name.len()].copy_from_slice(&name);
                    d.cFileName = filename;
                    ptr::write_unaligned(
                        bytes
                            .as_mut_ptr()
                            .add(4 + i * std::mem::size_of::<FILEDESCRIPTORW>())
                            as *mut FILEDESCRIPTORW,
                        d,
                    );
                }
                return global(&bytes);
            }
            if f.cfFormat == self.preferred {
                return global(&1u32.to_le_bytes());
            }
            if f.lindex < 0 {
                return Err(error(DV_E_LINDEX));
            }
            let can_wait = self.files.in_operation.load(SeqCst)
                && std::thread::current().id() != self.ui_thread;
            crate::diagnostics::trace(
                "stream-request",
                [
                    f.lindex as u64,
                    self.files.is_ready() as u64,
                    can_wait as u64,
                ],
            );
            if !self.files.is_ready() && !can_wait {
                return Err(error(HRESULT(0x8000000Au32 as i32)));
            }
            let path = self
                .files
                .file(f.lindex as usize, can_wait, || {
                    self.shared.connected.load(SeqCst)
                        && self.shared.allow_drag.load(SeqCst)
                        && self.shared.allow_input.load(SeqCst)
                        && !self.shared.locked.load(SeqCst)
                        && self.shared.drag_transaction_alive(&self.id)
                })
                .map_err(|_| {
                    crate::diagnostics::trace("stream-failed", [f.lindex as u64, 0, 0]);
                    error(STG_E_READFAULT)
                })?;
            crate::diagnostics::trace("stream-ready", [f.lindex as u64, 0, 0]);
            let path = wide(&path.to_string_lossy());
            let stream = SHCreateStreamOnFileEx(
                PCWSTR(path.as_ptr()),
                STGM_READ.0 | STGM_SHARE_DENY_WRITE.0,
                0,
                false,
                None::<&IStream>,
            )?;
            Ok(STGMEDIUM {
                tymed: TYMED_ISTREAM.0 as u32,
                u: STGMEDIUM_0 {
                    pstm: ManuallyDrop::new(Some(stream)),
                },
                pUnkForRelease: ManuallyDrop::new(None),
            })
        }
    }
    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows::core::Result<()> {
        Err(error(E_NOTIMPL))
    }
    fn QueryGetData(&self, request: *const FORMATETC) -> HRESULT {
        unsafe {
            if request.is_null() {
                return E_POINTER;
            }
            let f = &*request;
            if f.dwAspect != DVASPECT_CONTENT.0 {
                return DV_E_DVASPECT;
            }
            if (f.cfFormat == self.descriptor || f.cfFormat == self.preferred)
                && f.tymed & TYMED_HGLOBAL.0 as u32 != 0
            {
                return HRESULT(0);
            }
            if f.cfFormat == self.contents && f.tymed & TYMED_ISTREAM.0 as u32 != 0 {
                if f.lindex >= 0
                    && (f.lindex as usize >= self.files.entries.len()
                        || self.files.entries[f.lindex as usize].directory)
                {
                    return DV_E_LINDEX;
                }
                return HRESULT(0);
            }
            DV_E_FORMATETC
        }
    }
    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        unsafe {
            if !out.is_null() {
                (*out).ptd = ptr::null_mut();
            }
        }
        DATA_S_SAMEFORMATETC
    }
    fn SetData(
        &self,
        _: *const FORMATETC,
        medium: *const STGMEDIUM,
        release: BOOL,
    ) -> windows::core::Result<()> {
        if release.as_bool() && !medium.is_null() {
            unsafe {
                let mut owned = ptr::read(medium);
                ReleaseStgMedium(&mut owned);
            }
        }
        Ok(())
    }
    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(error(E_NOTIMPL));
        }
        unsafe {
            SHCreateStdEnumFmtEtc(&[
                format(self.descriptor, TYMED_HGLOBAL.0 as u32, -1),
                format(self.contents, TYMED_ISTREAM.0 as u32, -1),
                format(self.preferred, TYMED_HGLOBAL.0 as u32, -1),
            ])
        }
    }
    fn DAdvise(
        &self,
        _: *const FORMATETC,
        _: u32,
        _: Ref<'_, IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(error(OLE_E_ADVISENOTSUPPORTED))
    }
    fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
        Err(error(OLE_E_ADVISENOTSUPPORTED))
    }
    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(error(OLE_E_ADVISENOTSUPPORTED))
    }
}
impl IDataObjectAsyncCapability_Impl for Data_Impl {
    fn SetAsyncMode(&self, enabled: BOOL) -> windows::core::Result<()> {
        self.files.async_mode.store(enabled.as_bool(), SeqCst);
        Ok(())
    }
    fn GetAsyncMode(&self) -> windows::core::Result<BOOL> {
        Ok(self.files.async_mode.load(SeqCst).into())
    }
    fn StartOperation(&self, _: Ref<'_, IBindCtx>) -> windows::core::Result<()> {
        crate::diagnostics::trace(
            "shell-start",
            [
                self.files.async_mode.load(SeqCst) as u64,
                self.files.is_ready() as u64,
                0,
            ],
        );
        if !self.files.async_mode.load(SeqCst) || self.files.finished.load(SeqCst) {
            return Err(error(E_UNEXPECTED));
        }
        self.files.in_operation.store(true, SeqCst);
        Ok(())
    }
    fn InOperation(&self) -> windows::core::Result<BOOL> {
        Ok(self.files.in_operation.load(SeqCst).into())
    }
    fn EndOperation(
        &self,
        result: HRESULT,
        _: Ref<'_, IBindCtx>,
        effects: u32,
    ) -> windows::core::Result<()> {
        self.files.in_operation.store(false, SeqCst);
        crate::diagnostics::trace(
            "shell-end",
            [
                result.0 as u32 as u64,
                effects as u64,
                self.files.is_ready() as u64,
            ],
        );
        if !self.files.finished.swap(true, SeqCst) {
            let complete = self.files.is_ready() || self.files.entries.iter().all(|e| e.directory);
            if self
                .commands
                .try_send(Command::DragFinished(
                    self.id.clone(),
                    result.is_ok() && effects & 1 != 0 && complete,
                ))
                .is_err()
            {
                self.files.cancel();
                self.shared.drag_cancel_reason.store(9, SeqCst);
                self.shared.drag_cancel.store(true, SeqCst);
                self.shared
                    .error("拖放完成回执排队失败；本次拖放已取消，连接保留");
            }
        }
        Ok(())
    }
}
pub fn create(
    files: Arc<VirtualFiles>,
    shared: Arc<Shared>,
    commands: SyncSender<Command>,
    id: String,
) -> Result<IDataObject> {
    unsafe {
        let register = |name: &str| -> Result<u16> {
            let id = RegisterClipboardFormatW(wide(name).as_ptr());
            if id == 0 {
                return Err("clipboard format registration failed".into());
            }
            Ok(id.try_into()?)
        };
        Ok(Data {
            files,
            shared,
            commands,
            id,
            descriptor: register("FileGroupDescriptorW")?,
            contents: register("FileContents")?,
            preferred: register("Preferred DropEffect")?,
            ui_thread: std::thread::current().id(),
        }
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::{AgileReference, Interface};
    #[test]
    #[ignore = "Separate-process Shell receiver, delayed verified content; no system input or user files"]
    fn separate_process_shell_drop_waits_for_content_and_completes() {
        unsafe {
            use windows::Win32::System::Com::{
                Marshal::*, StructuredStorage::CreateStreamOnHGlobal,
            };
            windows::Win32::System::Ole::OleInitialize(None).unwrap();
            if let Some(root) = std::env::var_os("LIVEDROP_COM_RECEIVER") {
                let root = std::path::PathBuf::from(root);
                let packet = std::fs::read(root.join("object.bin")).unwrap();
                let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).unwrap();
                stream
                    .Write(packet.as_ptr() as _, packet.len() as u32, None)
                    .ok()
                    .unwrap();
                stream.Seek(0, STREAM_SEEK_SET, None).unwrap();
                let data: IDataObject = CoUnmarshalInterface(&stream).unwrap();
                let path = wide(&root.join("destination").to_string_lossy());
                let item: IShellItem =
                    SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None::<&IBindCtx>).unwrap();
                let target: windows::Win32::System::Ole::IDropTarget = item
                    .BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject)
                    .unwrap();
                let mut effect = windows::Win32::System::Ole::DROPEFFECT_COPY;
                target
                    .DragEnter(
                        &data,
                        windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS(1),
                        POINTL::default(),
                        &mut effect,
                    )
                    .unwrap();
                target
                    .Drop(
                        &data,
                        windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS(0),
                        POINTL::default(),
                        &mut effect,
                    )
                    .unwrap();
                let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while std::fs::read(root.join("destination/folder/file.txt"))
                    .ok()
                    .as_deref()
                    != Some(b"cross process".as_slice())
                    && std::time::Instant::now() < end
                {
                    pump_com_messages();
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                assert_eq!(
                    std::fs::read(root.join("destination/folder/file.txt")).unwrap(),
                    b"cross process"
                );
                assert!(root.join("destination/folder/empty").is_dir());
                return;
            }
            let root = std::env::temp_dir()
                .join(format!("ldcom-{}", crate::protocol::random_id().unwrap()));
            std::fs::create_dir_all(root.join("source/folder/empty")).unwrap();
            std::fs::create_dir_all(root.join("destination")).unwrap();
            std::fs::write(root.join("source/folder/file.txt"), b"cross process").unwrap();
            let files = VirtualFiles::new(
                crate::bundle::describe(
                    &[root.join("source/folder")],
                    &std::sync::atomic::AtomicBool::new(false),
                )
                .unwrap(),
            )
            .unwrap();
            let shared = Arc::new(Shared::new(&crate::engine::Settings::default()));
            shared.connected.store(true, SeqCst);
            shared.allow_input.store(true, SeqCst);
            shared.allow_drag.store(true, SeqCst);
            let (tx, rx) = std::sync::mpsc::sync_channel(16);
            let data = create(files.clone(), shared, tx, "f".repeat(32)).unwrap();
            let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).unwrap();
            CoMarshalInterface(
                &stream,
                &IDataObject::IID,
                &data,
                MSHCTX_LOCAL.0 as u32,
                None,
                MSHLFLAGS_NORMAL.0 as u32,
            )
            .unwrap();
            let mut size = 0;
            stream.Seek(0, STREAM_SEEK_END, Some(&mut size)).unwrap();
            stream.Seek(0, STREAM_SEEK_SET, None).unwrap();
            let mut packet = vec![0; size as usize];
            stream
                .Read(packet.as_mut_ptr() as _, size as u32, None)
                .ok()
                .unwrap();
            std::fs::write(root.join("object.bin"), packet).unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "native_virtual::tests::separate_process_shell_drop_waits_for_content_and_completes", "--nocapture"]).env("LIVEDROP_COM_RECEIVER", &root).spawn().unwrap();
            let source = root.join("source");
            let ready = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                files.ready(source).unwrap();
            });
            let end = std::time::Instant::now() + std::time::Duration::from_secs(9);
            let status = loop {
                pump_com_messages();
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if std::time::Instant::now() >= end {
                    child.kill().unwrap();
                    let _ = child.wait();
                    panic!("cross-process Shell receiver timed out");
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            ready.join().unwrap();
            assert!(
                status.success(),
                "real separate-process Shell copy did not finish"
            );
            assert!(matches!(
                rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap(),
                Command::DragFinished(_, true)
            ));
            drop(data);
            drop(stream);
            std::fs::remove_dir_all(root).unwrap();
            windows::Win32::System::Ole::OleUninitialize();
        }
    }
    unsafe fn pump_com_messages() {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    #[test]
    #[ignore = "Copies synthetic virtual folder through the real Windows Shell DropTarget"]
    fn shell_folder_drop_creates_directory_and_content() {
        unsafe {
            windows::Win32::System::Ole::OleInitialize(None).unwrap();
            let root = std::env::temp_dir().join(format!(
                "ldshell-drop-{}",
                crate::protocol::random_id().unwrap()
            ));
            std::fs::create_dir_all(root.join("source/目录/空目录")).unwrap();
            std::fs::create_dir_all(root.join("destination")).unwrap();
            std::fs::write(root.join("source/目录/file.txt"), b"hello").unwrap();
            let entries = crate::bundle::describe(
                &[root.join("source/目录")],
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
            let files = VirtualFiles::new(entries).unwrap();
            let shared = Arc::new(Shared::new(&crate::engine::Settings::default()));
            shared.connected.store(true, SeqCst);
            shared.allow_input.store(true, SeqCst);
            shared.allow_drag.store(true, SeqCst);
            let (tx, rx) = std::sync::mpsc::sync_channel(16);
            let data = create(files.clone(), shared, tx, "c".repeat(32)).unwrap();
            let target_path = wide(&root.join("destination").to_string_lossy());
            let item: IShellItem =
                SHCreateItemFromParsingName(PCWSTR(target_path.as_ptr()), None::<&IBindCtx>)
                    .unwrap();
            let target: windows::Win32::System::Ole::IDropTarget = item
                .BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject)
                .unwrap();
            let mut effect = windows::Win32::System::Ole::DROPEFFECT_COPY;
            target
                .DragEnter(
                    &data,
                    windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS(1),
                    POINTL { x: 0, y: 0 },
                    &mut effect,
                )
                .unwrap();
            assert_eq!(
                effect,
                windows::Win32::System::Ole::DROPEFFECT_COPY,
                "Shell must advertise copy support"
            );
            target
                .Drop(
                    &data,
                    windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS(0),
                    POINTL { x: 0, y: 0 },
                    &mut effect,
                )
                .unwrap();
            assert!(
                !files.is_ready(),
                "drop must accept metadata before content arrives"
            );
            files.ready(root.join("source")).unwrap();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut success = false;
            while std::time::Instant::now() < end {
                if let Ok(Command::DragFinished(_, yes)) = rx.try_recv() {
                    success = yes;
                    break;
                }
                let mut msg = windows_sys::Win32::UI::WindowsAndMessaging::MSG::default();
                while windows_sys::Win32::UI::WindowsAndMessaging::PeekMessageW(
                    &mut msg,
                    ptr::null_mut(),
                    0,
                    0,
                    windows_sys::Win32::UI::WindowsAndMessaging::PM_REMOVE,
                ) != 0
                {
                    windows_sys::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
                    windows_sys::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(
                std::fs::read(root.join("destination/目录/file.txt")).unwrap(),
                b"hello"
            );
            assert!(root.join("destination/目录/空目录").is_dir());
            assert!(success, "Shell async completion must confirm actual copy");
            drop(target);
            drop(item);
            drop(data);
            std::fs::remove_dir_all(root).unwrap();
            windows::Win32::System::Ole::OleUninitialize();
        }
    }
    #[test]
    #[ignore = "Native COM async Shell data object; run explicitly on Windows"]
    fn metadata_precedes_content_and_async_streams_finish_or_cancel() {
        unsafe {
            windows::Win32::System::Ole::OleInitialize(None).unwrap();
            let root = std::env::temp_dir()
                .join(format!("ldasync-{}", crate::protocol::random_id().unwrap()));
            std::fs::create_dir_all(root.join("目录")).unwrap();
            std::fs::write(root.join("目录/file.txt"), b"hello").unwrap();
            let descriptions = crate::bundle::describe(
                &[root.join("目录")],
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
            let files = VirtualFiles::new(descriptions.clone()).unwrap();
            let shared = Arc::new(Shared::new(&crate::engine::Settings::default()));
            shared.connected.store(true, SeqCst);
            shared.allow_input.store(true, SeqCst);
            shared.allow_drag.store(true, SeqCst);
            let (tx, rx) = std::sync::mpsc::sync_channel(16);
            let data = create(files.clone(), shared.clone(), tx.clone(), "a".repeat(32)).unwrap();
            let descriptor = RegisterClipboardFormatW(wide("FileGroupDescriptorW").as_ptr()) as u16;
            let contents = RegisterClipboardFormatW(wide("FileContents").as_ptr()) as u16;
            let mut medium = data
                .GetData(&format(descriptor, TYMED_HGLOBAL.0 as u32, -1))
                .unwrap();
            let bytes = GlobalLock(medium.u.hGlobal.0) as *const u8;
            assert_eq!(ptr::read_unaligned(bytes as *const u32), 2);
            let d = ptr::read_unaligned(
                bytes.add(4 + std::mem::size_of::<FILEDESCRIPTORW>()) as *const FILEDESCRIPTORW
            );
            let size = d.nFileSizeLow;
            assert_eq!(size, 5);
            GlobalUnlock(medium.u.hGlobal.0);
            ReleaseStgMedium(&mut medium);
            let before = std::time::Instant::now();
            let result = data.GetData(&format(contents, TYMED_ISTREAM.0 as u32, 1));
            assert_eq!(result.err().unwrap().code(), HRESULT(0x8000000Au32 as i32));
            assert!(before.elapsed() < std::time::Duration::from_millis(100));
            let asynchronous: IDataObjectAsyncCapability = data.cast().unwrap();
            asynchronous.SetAsyncMode(true).unwrap();
            assert!(asynchronous.GetAsyncMode().unwrap().as_bool());
            asynchronous.StartOperation(None).unwrap();
            let reference = AgileReference::new(&data).unwrap();
            let thread = std::thread::spawn(move || {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                let data = reference.resolve().unwrap();
                let mut medium = data
                    .GetData(&format(contents, TYMED_ISTREAM.0 as u32, 1))
                    .unwrap();
                let stream = medium.u.pstm.as_ref().unwrap();
                let mut bytes = [0u8; 5];
                let mut read = 0;
                stream
                    .Read(bytes.as_mut_ptr() as *mut _, 5, Some(&mut read))
                    .ok()
                    .unwrap();
                assert_eq!(bytes, *b"hello");
                assert_eq!(read, 5);
                ReleaseStgMedium(&mut medium);
                let asynchronous: IDataObjectAsyncCapability = data.cast().unwrap();
                asynchronous.EndOperation(HRESULT(0), None, 1).unwrap();
                drop(asynchronous);
                drop(data);
                CoUninitialize();
            });
            files.ready(root.clone()).unwrap();
            thread.join().unwrap();
            assert!(matches!(
                rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap(),
                Command::DragFinished(_, true)
            ));
            let cancelled = VirtualFiles::new(descriptions).unwrap();
            let data2 = create(cancelled.clone(), shared, tx, "b".repeat(32)).unwrap();
            let asynchronous2: IDataObjectAsyncCapability = data2.cast().unwrap();
            asynchronous2.StartOperation(None).unwrap();
            let reference = AgileReference::new(&data2).unwrap();
            let thread = std::thread::spawn(move || {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                let data = reference.resolve().unwrap();
                assert!(data
                    .GetData(&format(contents, TYMED_ISTREAM.0 as u32, 1))
                    .is_err());
                let asynchronous: IDataObjectAsyncCapability = data.cast().unwrap();
                asynchronous.EndOperation(E_ABORT, None, 0).unwrap();
                drop(asynchronous);
                drop(data);
                CoUninitialize();
            });
            cancelled.cancel();
            thread.join().unwrap();
            assert!(matches!(
                rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap(),
                Command::DragFinished(_, false)
            ));
            drop(asynchronous2);
            drop(data2);
            drop(asynchronous);
            drop(data);
            std::fs::remove_dir_all(root).unwrap();
            windows::Win32::System::Ole::OleUninitialize();
        }
    }
}
