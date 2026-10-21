use crate::{
    protocol::{self, Offer, CHUNK},
    Result,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub fn safe_name(name: &str) -> Result<()> {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    if name.is_empty()
        || name.encode_utf16().count() > 180
        || name == "."
        || name == ".."
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
        || ["CON", "PRN", "AUX", "NUL", "CLOCK$", "CONIN$", "CONOUT$"].contains(&stem.as_str())
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
    {
        return Err("unsafe or unsupported Windows filename".into());
    }
    Ok(())
}
pub fn regular(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err("only regular files are supported".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("reparse-point files are not accepted".into());
        }
    }
    Ok(())
}
pub(crate) fn directory(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    // Reject reparse components, including a malicious staging directory.
    let canonical = std::path::absolute(path)?;
    let mut ancestor = Some(canonical.as_path());
    while let Some(p) = ancestor {
        let meta = fs::symlink_metadata(p)?;
        if meta.file_type().is_symlink() {
            return Err("symbolic-link receive directories are not accepted".into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("reparse-point receive directories are not accepted".into());
            }
        }
        ancestor = p.parent();
    }
    Ok(())
}
pub(crate) fn open_regular(path: &Path, create: bool, write: bool) -> Result<File> {
    if path.exists() {
        regular(path)?;
    }
    let mut options = OpenOptions::new();
    options.read(true).write(write);
    if create {
        options.create_new(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1).custom_flags(0x00200000);
    }
    let f = options.open(path)?;
    if !f.metadata()?.is_file() {
        return Err("not a regular file".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if f.metadata()?.file_attributes() & 0x400 != 0 {
            return Err("reparse point rejected".into());
        }
    }
    Ok(f)
}
pub fn digest(file: &mut File, limit: u64) -> Result<String> {
    digest_cancellable(file, limit, None)
}
pub(crate) fn digest_cancellable(
    file: &mut File,
    limit: u64,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut left = limit;
    let mut bytes = [0; CHUNK];
    while left > 0 {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
            return Err("file operation cancelled".into());
        }
        let count = bytes.len().min(left as usize);
        let n = file.read(&mut bytes[..count])?;
        if n == 0 {
            return Err("file shortened during hashing".into());
        }
        hasher.update(&bytes[..n]);
        left -= n as u64;
    }
    Ok(format!("{:x}", hasher.finalize()))
}
pub struct Outgoing {
    pub offer: Offer,
    pub file: File,
    pub offset: u64,
    pub waiting: bool,
    pub retries: u8,
    pub finishing: bool,
}
pub fn prepare_send(path: &Path) -> Result<Outgoing> {
    prepare_send_cancellable(path, protocol::random_id()?, None)
}
pub fn prepare_send_cancellable(
    path: &Path,
    id: String,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Outgoing> {
    regular(path)?;
    let mut file = open_regular(path, false, false)?;
    let size = file.metadata()?.len();
    if size > (1u64 << 40) {
        return Err("file exceeds 1 TiB limit".into());
    }
    let name = path
        .file_name()
        .ok_or("file has no name")?
        .to_str()
        .ok_or("invalid filename encoding")?
        .to_string();
    safe_name(&name)?;
    let hash = digest_cancellable(&mut file, size, cancel)?;
    file.seek(SeekFrom::Start(0))?;
    let offer = Offer {
        id,
        name,
        size,
        hash,
    };
    offer.validate()?;
    Ok(Outgoing {
        offer,
        file,
        offset: 0,
        waiting: true,
        retries: 0,
        finishing: false,
    })
}
pub struct Incoming {
    pub offer: Offer,
    pub file: File,
    pub offset: u64,
    pub part: PathBuf,
    pub destination: PathBuf,
    pub retries: u8,
}
pub fn prepare_receive(destination: &Path, offer: Offer) -> Result<(Incoming, String)> {
    offer.validate()?;
    directory(destination)?;
    let staging = destination.join(".livedrop-partials");
    directory(&staging)?;
    let key = protocol::hash(format!("{}:{}:{}", offer.name, offer.size, offer.hash).as_bytes());
    let part = staging.join(format!("{key}.part"));
    let exists = part.try_exists()?;
    let mut file = open_regular(&part, !exists, true)?;
    let offset = file.metadata()?.len();
    if offset > offer.size {
        file.set_len(0)?;
    }
    let offset = offset.min(offer.size); // oversize reset must actually resume at zero
    let offset = if file.metadata()?.len() == 0 {
        0
    } else {
        offset
    };
    let prefix = digest(&mut file, offset)?;
    file.seek(SeekFrom::Start(offset))?;
    Ok((
        Incoming {
            offer,
            file,
            offset,
            part,
            destination: destination.to_path_buf(),
            retries: 0,
        },
        prefix,
    ))
}
impl Incoming {
    pub fn append(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        if offset != self.offset
            || bytes.is_empty()
            || bytes.len() > CHUNK
            || bytes.len() as u64 > self.offer.size - self.offset
        {
            return Err("invalid file chunk offset/length".into());
        }
        self.file.write_all(bytes)?;
        self.offset += bytes.len() as u64;
        Ok(())
    }
    pub fn restart(&mut self) -> Result<()> {
        if self.retries > 0 {
            return Err("repeated file restart refused".into());
        }
        self.retries += 1;
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.offset = 0;
        Ok(())
    }
    pub fn commit(self) -> Result<PathBuf> {
        self.commit_inner(None)
    }
    pub fn commit_cancellable(self, cancel: &std::sync::atomic::AtomicBool) -> Result<PathBuf> {
        self.commit_inner(Some(cancel))
    }
    fn commit_inner(mut self, cancel: Option<&std::sync::atomic::AtomicBool>) -> Result<PathBuf> {
        if self.offset != self.offer.size {
            return Err("incomplete transfer".into());
        }
        self.file.sync_all()?;
        if digest_cancellable(&mut self.file, self.offer.size, cancel)? != self.offer.hash {
            return Err(
                "SHA-256 integrity check failed; incomplete file retained for retry".into(),
            );
        }
        drop(self.file);
        directory(&self.destination)?;
        regular(&self.part)?;
        for i in 0..10000 {
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
                return Err("file commit cancelled".into());
            }
            let name = if i == 0 {
                self.offer.name.clone()
            } else {
                let original = Path::new(&self.offer.name);
                let stem = original.file_stem().unwrap_or_default().to_string_lossy();
                match original.extension() {
                    Some(ext) => format!("{stem} ({i}).{}", ext.to_string_lossy()),
                    None => format!("{stem} ({i})"),
                }
            };
            let target = self.destination.join(name);
            #[cfg(windows)]
            {
                use std::os::windows::ffi::OsStrExt;
                let src: Vec<u16> = self.part.as_os_str().encode_wide().chain(Some(0)).collect();
                let dst: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
                if unsafe {
                    windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                        src.as_ptr(),
                        dst.as_ptr(),
                        windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
                    )
                } != 0
                {
                    return Ok(target);
                }
                let error = std::io::Error::last_os_error();
                if matches!(error.raw_os_error(), Some(80 | 183)) {
                    continue;
                }
                return Err(error.into());
            }
            #[cfg(not(windows))]
            {
                match fs::hard_link(&self.part, &target) {
                    Ok(()) => {
                        fs::remove_file(&self.part)?;
                        return Ok(target);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Err("too many filename conflicts".into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn dir() -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("livedrop-files-{}", protocol::random_id().unwrap()));
        fs::create_dir(&p).unwrap();
        p
    }
    fn offer(bytes: &[u8]) -> Offer {
        Offer {
            id: "a".repeat(32),
            name: "hello.txt".into(),
            size: bytes.len() as u64,
            hash: protocol::hash(bytes),
        }
    }
    #[test]
    fn traversal_and_windows_devices_rejected() {
        for name in [
            "../x",
            "..\\x",
            "C:x",
            "a:b",
            "CON",
            "con.txt",
            "LPT1.log",
            "a.",
            "a ",
            "x\0y",
            "\\\\server\\x",
        ] {
            assert!(safe_name(name).is_err(), "{name}");
        }
        safe_name("中文 文件.txt").unwrap();
    }
    #[test]
    fn resume_integrity_and_collision() {
        let p = dir();
        let data = b"resume-me";
        let (mut first, _) = prepare_receive(&p, offer(data)).unwrap();
        first.append(0, &data[..4]).unwrap();
        drop(first);
        let (mut resumed, prefix) = prepare_receive(&p, offer(data)).unwrap();
        assert_eq!(resumed.offset, 4);
        assert_eq!(prefix, protocol::hash(&data[..4]));
        resumed.append(4, &data[4..]).unwrap();
        fs::write(p.join("hello.txt"), b"keep").unwrap();
        let final_path = resumed.commit().unwrap();
        assert_eq!(fs::read(final_path).unwrap(), data);
        assert_eq!(fs::read(p.join("hello.txt")).unwrap(), b"keep");
        fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn corrupt_or_out_of_order_files_never_publish() {
        let p = dir();
        let (mut incoming, _) = prepare_receive(&p, offer(b"abcd")).unwrap();
        assert!(incoming.append(1, b"a").is_err());
        incoming.append(0, b"bad!").unwrap();
        assert!(incoming.commit().is_err());
        assert!(!p.join("hello.txt").exists());
        fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn empty_file_is_verified_and_published() {
        let p = dir();
        let (incoming, _) = prepare_receive(&p, offer(b"")).unwrap();
        assert_eq!(fs::metadata(incoming.commit().unwrap()).unwrap().len(), 0);
        fs::remove_dir_all(p).unwrap();
    }
}
