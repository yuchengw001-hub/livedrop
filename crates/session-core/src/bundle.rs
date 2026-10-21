//! Bounded, copy-only directory transport. A bundle is never executed or exposed
//! as a successful drop: it must be fully verified and materialized first.
use crate::{files, protocol, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
const MAGIC: &[u8; 8] = b"LDBNDL01";
pub const MAX_ENTRIES: usize = 2048;
pub const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_HEADER: usize = 2 * 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Description {
    pub parts: Vec<String>,
    pub directory: bool,
    pub size: u64,
}
pub fn validate_description(entries: &[Description]) -> Result<()> {
    if entries.len() > MAX_ENTRIES || serde_json::to_vec(entries)?.len() > 240 * 1024 {
        return Err("folder metadata exceeds message limit".into());
    }
    let roots = entries
        .iter()
        .filter(|e| e.parts.len() == 1)
        .map(|e| e.parts[0].clone())
        .collect();
    let manifest = Manifest {
        roots,
        entries: entries
            .iter()
            .map(|e| Entry {
                parts: e.parts.clone(),
                directory: e.directory,
                size: e.size,
                hash: if e.directory {
                    String::new()
                } else {
                    "0".repeat(64)
                },
            })
            .collect(),
    };
    validate(&manifest)?;
    if entries
        .iter()
        .any(|e| e.parts.join("\\").encode_utf16().count() > 259)
    {
        return Err("virtual drag path exceeds 259 UTF-16 units".into());
    }
    Ok(())
}
pub fn describe(paths: &[PathBuf], cancel: &AtomicBool) -> Result<Vec<Description>> {
    fn visit(
        path: &Path,
        parts: Vec<String>,
        out: &mut Vec<Description>,
        cancel: &AtomicBool,
    ) -> Result<()> {
        cancelled(cancel)?;
        if out.len() >= MAX_ENTRIES || parts.len() > 32 {
            return Err("folder description exceeds limits".into());
        }
        let meta = plain(path)?;
        if !meta.is_dir() && !meta.is_file() {
            return Err("unsupported file type".into());
        }
        out.push(Description {
            parts: parts.clone(),
            directory: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
        });
        if meta.is_dir() {
            let mut children = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
            children.sort_by_key(|c| c.file_name());
            for child in children {
                let name = child
                    .file_name()
                    .into_string()
                    .map_err(|_| "unsupported filename")?;
                files::safe_name(&name)?;
                let mut next = parts.clone();
                next.push(name);
                visit(&child.path(), next, out, cancel)?;
            }
        }
        Ok(())
    }
    if paths.is_empty() || paths.len() > 100 {
        return Err("invalid root count".into());
    }
    let mut result = Vec::new();
    for path in paths {
        if !path.is_absolute() {
            return Err("source path must be absolute".into());
        }
        #[cfg(windows)]
        if !matches!(path.components().next(), Some(std::path::Component::Prefix(p))
            if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        {
            return Err("only local disk sources are supported".into());
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("invalid root name")?
            .to_owned();
        visit(path, vec![name], &mut result, cancel)?;
    }
    validate_description(&result)?;
    Ok(result)
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    parts: Vec<String>,
    directory: bool,
    size: u64,
    hash: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    roots: Vec<String>,
    entries: Vec<Entry>,
}
fn cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::SeqCst) {
        Err("drag cancelled".into())
    } else {
        Ok(())
    }
}
fn plain(path: &Path) -> Result<fs::Metadata> {
    let mut current = Some(path);
    while let Some(p) = current {
        let m = fs::symlink_metadata(p)?;
        if m.file_type().is_symlink() {
            return Err("links are not supported in folder transfers".into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x400 != 0 {
                return Err("reparse/cloud placeholder paths are not supported".into());
            }
        }
        current = p.parent().filter(|v| !v.as_os_str().is_empty());
    }
    Ok(fs::symlink_metadata(path)?)
}
fn scan(
    path: &Path,
    parts: Vec<String>,
    manifest: &mut Manifest,
    inputs: &mut Vec<File>,
    total: &mut u64,
    cancel: &AtomicBool,
) -> Result<()> {
    cancelled(cancel)?;
    if manifest.entries.len() >= MAX_ENTRIES || parts.len() > 32 {
        return Err("folder exceeds 2048 entries or 32 levels".into());
    }
    let m = plain(path)?;
    if m.is_dir() {
        manifest.entries.push(Entry {
            parts: parts.clone(),
            directory: true,
            size: 0,
            hash: String::new(),
        });
        let mut children = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let name = child
                .file_name()
                .into_string()
                .map_err(|_| "unsupported filename encoding")?;
            files::safe_name(&name)?;
            let mut next = parts.clone();
            next.push(name);
            scan(&child.path(), next, manifest, inputs, total, cancel)?;
        }
    } else {
        files::regular(path)?;
        let mut file = files::open_regular(path, false, false)?;
        let size = file.metadata()?.len();
        *total = total.checked_add(size).ok_or("folder size overflow")?;
        if *total > MAX_BYTES {
            return Err("folder transfer exceeds 8 GiB experimental limit".into());
        }
        cancelled(cancel)?;
        let hash = files::digest_cancellable(&mut file, size, Some(cancel))?;
        file.seek(SeekFrom::Start(0))?;
        manifest.entries.push(Entry {
            parts,
            directory: false,
            size,
            hash,
        });
        inputs.push(file);
    }
    Ok(())
}
fn validate(m: &Manifest) -> Result<u64> {
    if m.roots.is_empty()
        || m.roots.len() > 100
        || m.entries.is_empty()
        || m.entries.len() > MAX_ENTRIES
    {
        return Err("invalid bundle entry count".into());
    }
    let mut roots = BTreeSet::new();
    for root in &m.roots {
        files::safe_name(root)?;
        if !roots.insert(root.to_lowercase()) {
            return Err("duplicate root names".into());
        }
    }
    let mut paths = BTreeSet::new();
    let mut directories = BTreeSet::new();
    let mut total = 0u64;
    for e in &m.entries {
        if e.parts.is_empty() || e.parts.len() > 32 {
            return Err("invalid bundle path depth".into());
        }
        for p in &e.parts {
            files::safe_name(p)?;
        }
        if !roots.contains(&e.parts[0].to_lowercase()) {
            return Err("undeclared bundle root".into());
        }
        let key = e
            .parts
            .iter()
            .map(|p| p.to_lowercase())
            .collect::<Vec<_>>()
            .join("/");
        if !paths.insert(key.clone()) {
            return Err("duplicate/case-colliding bundle path".into());
        }
        if e.parts.len() > 1 {
            let parent = e.parts[..e.parts.len() - 1]
                .iter()
                .map(|p| p.to_lowercase())
                .collect::<Vec<_>>()
                .join("/");
            if !directories.contains(&parent) {
                return Err("missing or non-directory bundle parent".into());
            }
        }
        if e.directory {
            if e.size != 0 || !e.hash.is_empty() {
                return Err("invalid directory metadata".into());
            }
            directories.insert(key);
        } else {
            if !protocol::hex(&e.hash, 64) {
                return Err("invalid bundle hash".into());
            }
            total = total.checked_add(e.size).ok_or("bundle size overflow")?;
            if total > MAX_BYTES {
                return Err("bundle size exceeds limit".into());
            }
        }
    }
    for root in roots {
        if !paths.contains(&root) {
            return Err("bundle root missing".into());
        }
    }
    Ok(total)
}
pub fn pack(paths: &[PathBuf], staging: &Path, id: &str, cancel: &AtomicBool) -> Result<PathBuf> {
    if !protocol::hex(id, 32) || paths.is_empty() || paths.len() > 100 {
        return Err("invalid drag request".into());
    }
    let mut m = Manifest {
        roots: Vec::new(),
        entries: Vec::new(),
    };
    let mut inputs = Vec::new();
    let mut total = 0;
    for path in paths {
        if !path.is_absolute() {
            return Err("source path must be absolute".into());
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("missing source name")?
            .to_owned();
        files::safe_name(&name)?;
        m.roots.push(name.clone());
        scan(path, vec![name], &mut m, &mut inputs, &mut total, cancel)?;
    }
    validate(&m)?;
    let header = serde_json::to_vec(&m)?;
    if header.len() > MAX_HEADER {
        return Err("bundle header too large".into());
    }
    files::directory(staging)?;
    let path = staging.join(format!("{id}.ldbundle"));
    let mut out = files::open_regular(&path, true, true)?;
    let result = (|| -> Result<()> {
        out.write_all(MAGIC)?;
        out.write_all(&(header.len() as u32).to_le_bytes())?;
        out.write_all(&header)?;
        for file in &mut inputs {
            let size = file.metadata()?.len();
            let mut left = size;
            let mut buf = [0; protocol::CHUNK];
            while left != 0 {
                cancelled(cancel)?;
                let take = left.min(buf.len() as u64) as usize;
                file.read_exact(&mut buf[..take])?;
                out.write_all(&buf[..take])?;
                left -= take as u64;
            }
        }
        out.sync_all()?;
        cancelled(cancel)
    })();
    drop(out);
    if let Err(e) = result {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}
pub fn unpack(path: &Path, destination: &Path, cancel: &AtomicBool) -> Result<Vec<PathBuf>> {
    files::regular(path)?;
    let mut input = files::open_regular(path, false, false)?;
    let mut magic = [0; 8];
    input.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err("invalid bundle magic".into());
    }
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > MAX_HEADER {
        return Err("invalid bundle header length".into());
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    let m: Manifest = serde_json::from_slice(&bytes)?;
    let total = validate(&m)?;
    if input.metadata()?.len() != 12 + len as u64 + total {
        return Err("truncated or trailing bundle data".into());
    }
    if destination.exists() {
        return Err("bundle staging destination already exists".into());
    }
    let parent = destination.parent().ok_or("missing staging parent")?;
    files::directory(parent)?;
    fs::create_dir(destination)?;
    let result = (|| {
        for e in &m.entries {
            cancelled(cancel)?;
            let target = e
                .parts
                .iter()
                .fold(destination.to_path_buf(), |p, n| p.join(n));
            if target.as_os_str().to_string_lossy().encode_utf16().count() > 240 {
                return Err("experimental drag path exceeds 240 UTF-16 units".into());
            }
            files::directory(target.parent().ok_or("missing parent")?)?;
            if e.directory {
                fs::create_dir(&target)?;
            } else {
                let mut file = files::open_regular(&target, true, true)?;
                let mut left = e.size;
                let mut buf = [0; protocol::CHUNK];
                while left > 0 {
                    cancelled(cancel)?;
                    let take = left.min(buf.len() as u64) as usize;
                    input.read_exact(&mut buf[..take])?;
                    file.write_all(&buf[..take])?;
                    left -= take as u64;
                }
                file.sync_all()?;
                if files::digest(&mut file, e.size)? != e.hash {
                    return Err("bundle file hash mismatch".into());
                }
            }
        }
        Ok(m.roots.iter().map(|r| destination.join(r)).collect())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(destination);
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_roundtrip_keeps_empty_unicode_and_source_and_checks_hash() {
        let root =
            std::env::temp_dir().join(format!("ldbundle-{}", protocol::random_id().unwrap()));
        fs::create_dir_all(root.join("源文件夹/空目录")).unwrap();
        fs::write(root.join("源文件夹/你好.txt"), b"hello").unwrap();
        let flag = AtomicBool::new(false);
        let bundle = pack(
            &[root.join("源文件夹")],
            &root.join("out"),
            &"a".repeat(32),
            &flag,
        )
        .unwrap();
        let paths = unpack(&bundle, &root.join("received"), &flag).unwrap();
        assert_eq!(paths, vec![root.join("received/源文件夹")]);
        assert!(paths[0].join("空目录").is_dir());
        assert_eq!(fs::read(paths[0].join("你好.txt")).unwrap(), b"hello");
        assert!(root.join("源文件夹/你好.txt").exists());
        assert!(unpack(&bundle, &root.join("received"), &flag).is_err());
        let mut bytes = fs::read(&bundle).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&bundle, bytes).unwrap();
        assert!(unpack(&bundle, &root.join("corrupt"), &flag).is_err());
        assert!(!root.join("corrupt").exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn hostile_manifests_cancel_and_case_collisions_rejected() {
        let entry = |parts: Vec<&str>| Entry {
            parts: parts.into_iter().map(str::to_string).collect(),
            directory: true,
            size: 0,
            hash: String::new(),
        };
        for entries in [
            vec![entry(vec![".."])],
            vec![entry(vec!["x"]), entry(vec!["X"])],
            vec![entry(vec!["x", "y"])],
            vec![entry(vec!["x"]), entry(vec!["x", "C:escape"])],
        ] {
            assert!(validate(&Manifest {
                roots: vec!["x".into()],
                entries
            })
            .is_err());
        }
    }
}
