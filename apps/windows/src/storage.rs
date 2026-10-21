use crate::{
    engine::Settings,
    link::{Identity, Peer},
    Result,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
#[derive(Serialize, Deserialize)]
pub struct Profile {
    pub identity: Identity,
    pub settings: Settings,
    pub peer: Option<Peer>,
}
fn protect(data: &[u8], decrypt: bool) -> Result<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len().try_into()?,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        let result = if decrypt {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if result == 0 {
            return Err("Windows DPAPI protection failed for this user".into());
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as _);
        Ok(bytes)
    }
}
pub fn load(directory: &Path) -> Result<Profile> {
    let path = directory.join("profile.dpapi");
    if path.exists() {
        let data = fs::read(path)?;
        if data.len() > 65536 {
            return Err("profile size invalid".into());
        }
        let mut profile: Profile = serde_json::from_slice(&protect(&data, true)?)?;
        if profile.settings.edge_response_version == 0 {
            profile.settings.edge_delay_ms = 0;
            profile.settings.edge_response_version = 1;
            save(directory, &profile)?;
        }
        return Ok(profile);
    }
    let mut settings = Settings::default();
    if let Some(ip) = addresses().first() {
        settings.listen.set_ip((*ip).into());
    }
    let profile = Profile {
        identity: Identity::generate()?,
        settings,
        peer: None,
    };
    save(directory, &profile)?;
    Ok(profile)
}
pub fn save(directory: &Path, profile: &Profile) -> Result<()> {
    fs::create_dir_all(directory)?;
    let protected = protect(&serde_json::to_vec(profile)?, false)?;
    let tmp = directory.join("profile.tmp");
    fs::write(&tmp, protected)?;
    use std::os::windows::ffi::OsStrExt;
    let src: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst: Vec<u16> = directory
        .join("profile.dpapi")
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    if unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileExW(
            src.as_ptr(),
            dst.as_ptr(),
            windows_sys::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING
                | windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err("cannot save protected profile".into());
    }
    Ok(())
}
pub fn default_directory() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LiveDrop")
}
pub fn addresses() -> Vec<std::net::Ipv4Addr> {
    unsafe {
        use windows_sys::Win32::{NetworkManagement::IpHelper::*, Networking::WinSock::*};
        let mut length = 16384u32;
        let mut buffer = vec![0u64; length as usize / 8];
        let mut result = GetAdaptersAddresses(
            AF_INET as u32,
            GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
            std::ptr::null(),
            buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut length,
        );
        if result == 111 {
            buffer.resize((length as usize).div_ceil(8), 0);
            result = GetAdaptersAddresses(
                AF_INET as u32,
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                std::ptr::null(),
                buffer.as_mut_ptr() as _,
                &mut length,
            );
        }
        let mut ips = Vec::new();
        if result == 0 {
            let mut adapter = buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
            while !adapter.is_null() {
                let mut uni = (*adapter).FirstUnicastAddress;
                while !uni.is_null() {
                    let addr = (*uni).Address.lpSockaddr;
                    if !addr.is_null() && (*addr).sa_family == AF_INET {
                        let value = (*(addr as *const SOCKADDR_IN)).sin_addr.S_un.S_addr;
                        let ip = std::net::Ipv4Addr::from(value.to_ne_bytes());
                        if crate::link::lan(ip.into()) && !ip.is_loopback() && !ips.contains(&ip) {
                            ips.push(ip);
                        }
                    }
                    uni = (*uni).Next;
                }
                adapter = (*adapter).Next;
            }
        }
        ips.sort_by_key(|ip| ip.is_link_local());
        ips.push(std::net::Ipv4Addr::LOCALHOST);
        ips
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_edge_preference_is_distinguished_from_current_setting() {
        let old: Settings = serde_json::from_str(r#"{"edge_delay_ms":250}"#).unwrap();
        assert_eq!(old.edge_response_version, 0);
        let new = Settings::default();
        assert_eq!(new.edge_delay_ms, 0);
        assert_eq!(new.edge_response_version, 1);
        let mut deliberate = new;
        deliberate.edge_delay_ms = 150;
        let restored: Settings =
            serde_json::from_slice(&serde_json::to_vec(&deliberate).unwrap()).unwrap();
        assert_eq!(restored.edge_response_version, 1);
        assert_eq!(restored.edge_delay_ms, 150);
    }
    #[test]
    fn dpapi_roundtrip_and_tamper_rejection() {
        let secret = b"livedrop synthetic identity secret";
        let encrypted = protect(secret, false).unwrap();
        assert!(!encrypted.windows(secret.len()).any(|w| w == secret));
        assert_eq!(protect(&encrypted, true).unwrap(), secret);
        let mut corrupt = encrypted;
        let n = corrupt.len() / 2;
        corrupt[n] ^= 1;
        assert!(protect(&corrupt, true).is_err());
    }
}
