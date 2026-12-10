//! Windows hardware anchor protection (TPM 2.0 NCrypt -> DPAPI + Entropy) and OS hardening.
//!
//! Hierarchy for `protect_desktop_anchor` (Stage 2.1):
//! 1. **Hardware TPM 2.0** (`MS_PLATFORM_CRYPTO_PROVIDER` via `ncrypt.dll`): persists an
//!    RSA-2048/OAEP key (`ADA_Protocol_Anchor_TPM_v1`) in the platform TPM so the 32-byte
//!    device anchor cannot be decrypted off-machine or from an offline disk dump.
//! 2. **DPAPI v2 + `pOptionalEntropy`**: `CryptProtectData` bound to Windows `MachineGuid`
//!    + per-profile salt + domain label (`ada/desktop-anchor/v2`).
//! 3. **NO plaintext fallback**: if both TPM and DPAPI fail, returns `Err` (fail-closed).
//!
//! Windows OS hardening (Stage 2.3):
//! - `windows_harden_process()`: enables `HeapEnableTerminationOnCorruption`.
//! - `windows_set_capture_protection(enabled)`: applies `SetWindowDisplayAffinity`
//!   (`WDA_EXCLUDEFROMCAPTURE = 0x11`) to all top-level windows of the current process.
//! - `LockedSecretBuf`: `VirtualLock`/`VirtualUnlock` + `ZeroizeOnDrop` for sensitive key bytes.

use crate::error::{ADAError, Result};
use zeroize::{Zeroize, Zeroizing};

/// Tagged envelope prefixes for desktop protocol anchors.
pub const ANCHOR_MAGIC_TPM: &[u8; 4] = b"ADTM";
pub const ANCHOR_MAGIC_DPAPI_V2: &[u8; 4] = b"ADDP";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopAnchorBackend {
    Tpm2,
    DpapiEntropy,
}

impl DesktopAnchorBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tpm2 => "tpm2",
            Self::DpapiEntropy => "dpapi_entropy",
        }
    }
}

/// Sensitive byte buffer locked in RAM (`VirtualLock` on Windows) and zeroized on drop.
pub struct LockedSecretBuf {
    data: Vec<u8>,
    #[cfg(target_os = "windows")]
    locked: bool,
}

impl LockedSecretBuf {
    pub fn new(bytes: &[u8]) -> Self {
        let data = bytes.to_vec();
        #[cfg(target_os = "windows")]
        let locked = if !data.is_empty() {
            win32::virtual_lock(data.as_ptr(), data.len())
        } else {
            false
        };
        Self {
            data,
            #[cfg(target_os = "windows")]
            locked,
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }
}

impl Drop for LockedSecretBuf {
    fn drop(&mut self) {
        self.data.zeroize();
        #[cfg(target_os = "windows")]
        if self.locked && !self.data.is_empty() {
            win32::virtual_unlock(self.data.as_ptr(), self.data.len());
        }
    }
}

#[cfg(target_os = "windows")]
mod win32 {
    use super::*;
    use sha2::{Digest, Sha256};

    #[repr(C)]
    #[allow(non_snake_case)]
    struct DATA_BLOB {
        cbData: u32,
        pbData: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    const HEAP_ENABLE_TERMINATION_ON_CORRUPTION: u32 = 1;
    const WDA_NONE: u32 = 0x0000_0000;
    const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
    const HKEY_LOCAL_MACHINE: isize = -2147483646; // 0x80000002
    const KEY_READ: u32 = 0x20019;
    const KEY_WOW64_64KEY: u32 = 0x0100;
    const REG_SZ: u32 = 1;

    // NCrypt / TPM 2.0 constants
    const NCRYPT_PAD_OAEP_FLAG: u32 = 0x0000_0004;
    const NCRYPT_OVERWRITE_KEY_FLAG: u32 = 0x0000_0080;
    const NCRYPT_ALLOW_DECRYPT_FLAG: u32 = 0x0000_0001;
    const BCRYPT_SHA256_ALG_WIDE: &[u16] = &[
        b'S' as u16, b'H' as u16, b'A' as u16, b'2' as u16, b'5' as u16, b'6' as u16, 0,
    ];

    #[repr(C)]
    #[allow(non_snake_case)]
    struct BCRYPT_OAEP_PADDING_INFO {
        pszAlgId: *const u16,
        pbLabel: *const u8,
        cbLabel: u32,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            pDataIn: *const DATA_BLOB,
            szDataDescr: *const u16,
            pOptionalEntropy: *const DATA_BLOB,
            pvReserved: *mut std::ffi::c_void,
            pPromptStruct: *mut std::ffi::c_void,
            dwFlags: u32,
            pDataOut: *mut DATA_BLOB,
        ) -> i32;

        fn CryptUnprotectData(
            pDataIn: *const DATA_BLOB,
            ppszDataDescr: *mut *mut u16,
            pOptionalEntropy: *const DATA_BLOB,
            pvReserved: *mut std::ffi::c_void,
            pPromptStruct: *mut std::ffi::c_void,
            dwFlags: u32,
            pDataOut: *mut DATA_BLOB,
        ) -> i32;
    }

    #[link(name = "ncrypt")]
    extern "system" {
        fn NCryptOpenStorageProvider(
            phProvider: *mut usize,
            pszProviderName: *const u16,
            dwFlags: u32,
        ) -> i32;

        fn NCryptOpenKey(
            hProvider: usize,
            phKey: *mut usize,
            pszKeyName: *const u16,
            dwLegacyKeySpec: u32,
            dwFlags: u32,
        ) -> i32;

        fn NCryptCreatePersistedKey(
            hProvider: usize,
            phKey: *mut usize,
            pszAlgId: *const u16,
            pszKeyName: *const u16,
            dwLegacyKeySpec: u32,
            dwFlags: u32,
        ) -> i32;

        fn NCryptSetProperty(
            hObject: usize,
            pszProperty: *const u16,
            pbInput: *const u8,
            cbInput: u32,
            dwFlags: u32,
        ) -> i32;

        fn NCryptFinalizeKey(hKey: usize, dwFlags: u32) -> i32;

        fn NCryptEncrypt(
            hKey: usize,
            pbInput: *const u8,
            cbInput: u32,
            pPaddingInfo: *const std::ffi::c_void,
            pbOutput: *mut u8,
            cbOutput: u32,
            pcbResult: *mut u32,
            dwFlags: u32,
        ) -> i32;

        fn NCryptDecrypt(
            hKey: usize,
            pbInput: *const u8,
            cbInput: u32,
            pPaddingInfo: *const std::ffi::c_void,
            pbOutput: *mut u8,
            cbOutput: u32,
            pcbResult: *mut u32,
            dwFlags: u32,
        ) -> i32;

        fn NCryptDeleteKey(hKey: usize, dwFlags: u32) -> i32;
        fn NCryptFreeObject(hObject: usize) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hKey: isize,
            lpSubKey: *const u16,
            ulOptions: u32,
            samDesired: u32,
            phkResult: *mut isize,
        ) -> i32;
        fn RegQueryValueExW(
            hKey: isize,
            lpValueName: *const u16,
            lpReserved: *mut u32,
            lpType: *mut u32,
            lpData: *mut u8,
            lpcbData: *mut u32,
        ) -> i32;
        fn RegCloseKey(hKey: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(hMem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn HeapSetInformation(
            HeapHandle: *mut std::ffi::c_void,
            HeapInformationClass: u32,
            HeapInformation: *const std::ffi::c_void,
            HeapInformationLength: usize,
        ) -> i32;
        fn VirtualLock(lpAddress: *const std::ffi::c_void, dwSize: usize) -> i32;
        fn VirtualUnlock(lpAddress: *const std::ffi::c_void, dwSize: usize) -> i32;
        fn GetCurrentProcessId() -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(
            lpEnumFunc: extern "system" fn(isize, isize) -> i32,
            lParam: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hWnd: isize, lpdwProcessId: *mut u32) -> u32;
        fn SetWindowDisplayAffinity(hWnd: isize, dwAffinity: u32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn virtual_lock(ptr: *const u8, len: usize) -> bool {
        unsafe { VirtualLock(ptr as *const std::ffi::c_void, len) != 0 }
    }

    pub fn virtual_unlock(ptr: *const u8, len: usize) {
        unsafe {
            let _ = VirtualUnlock(ptr as *const std::ffi::c_void, len);
        }
    }

    pub fn harden_process() -> bool {
        unsafe {
            HeapSetInformation(
                std::ptr::null_mut(),
                HEAP_ENABLE_TERMINATION_ON_CORRUPTION,
                std::ptr::null(),
                0,
            ) != 0
        }
    }

    #[repr(C)]
    struct EnumCtx {
        pid: u32,
        affinity: u32,
        updated: u32,
    }

    extern "system" fn enum_windows_cb(hwnd: isize, lparam: isize) -> i32 {
        unsafe {
            let ctx = &mut *(lparam as *mut EnumCtx);
            let mut win_pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut win_pid);
            if win_pid == ctx.pid {
                if SetWindowDisplayAffinity(hwnd, ctx.affinity) != 0 {
                    ctx.updated += 1;
                }
            }
        }
        1 // continue enumeration
    }

    pub fn set_capture_protection(enabled: bool) -> u32 {
        let mut ctx = EnumCtx {
            pid: unsafe { GetCurrentProcessId() },
            affinity: if enabled { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE },
            updated: 0,
        };
        unsafe {
            EnumWindows(enum_windows_cb, (&mut ctx as *mut EnumCtx) as isize);
        }
        ctx.updated
    }

    /// Read Windows `MachineGuid` from `HKLM\SOFTWARE\Microsoft\Cryptography`.
    fn read_machine_guid() -> String {
        let subkey = wide("SOFTWARE\\Microsoft\\Cryptography");
        let value_name = wide("MachineGuid");
        let mut hkey: isize = 0;
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                subkey.as_ptr(),
                0,
                KEY_READ | KEY_WOW64_64KEY,
                &mut hkey,
            )
        };
        if rc != 0 || hkey == 0 {
            return String::new();
        }
        let mut buf = vec![0u8; 256];
        let mut buf_len = buf.len() as u32;
        let mut reg_type = 0u32;
        let qrc = unsafe {
            RegQueryValueExW(
                hkey,
                value_name.as_ptr(),
                std::ptr::null_mut(),
                &mut reg_type,
                buf.as_mut_ptr(),
                &mut buf_len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if qrc != 0 || reg_type != REG_SZ || buf_len < 2 {
            return String::new();
        }
        let u16_slice = unsafe {
            std::slice::from_raw_parts(buf.as_ptr() as *const u16, (buf_len as usize) / 2)
        };
        let end = u16_slice.iter().position(|&c| c == 0).unwrap_or(u16_slice.len());
        String::from_utf16_lossy(&u16_slice[..end])
    }

    pub fn derive_dpapi_entropy(profile_salt: &[u8]) -> Zeroizing<[u8; 32]> {
        let mut hasher = Sha256::new();
        hasher.update(b"ada/desktop-anchor/dpapi-entropy/v2:");
        hasher.update(read_machine_guid().as_bytes());
        hasher.update(b":");
        hasher.update(profile_salt);
        Zeroizing::new(hasher.finalize().into())
    }

    pub fn protect(plaintext: &[u8], optional_entropy: Option<&[u8]>) -> Result<Vec<u8>> {
        if plaintext.is_empty() {
            return Ok(Vec::new());
        }

        let in_blob = DATA_BLOB {
            cbData: plaintext.len() as u32,
            pbData: plaintext.as_ptr() as *mut u8,
        };
        let entropy_blob = optional_entropy.map(|e| DATA_BLOB {
            cbData: e.len() as u32,
            pbData: e.as_ptr() as *mut u8,
        });
        let entropy_ptr = entropy_blob
            .as_ref()
            .map(|b| b as *const DATA_BLOB)
            .unwrap_or(std::ptr::null());
        let mut out_blob = DATA_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };

        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                std::ptr::null(),
                entropy_ptr,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };

        if ok == 0 {
            let err = std::io::Error::last_os_error();
            return Err(ADAError::Crypto(format!("CryptProtectData failed: {err}")));
        }

        let result = if !out_blob.pbData.is_null() && out_blob.cbData > 0 {
            let slice = unsafe {
                std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize)
            };
            let copied = slice.to_vec();
            slice.zeroize();
            copied
        } else {
            Vec::new()
        };

        if !out_blob.pbData.is_null() {
            unsafe {
                LocalFree(out_blob.pbData as *mut std::ffi::c_void);
            }
        }

        Ok(result)
    }

    pub fn unprotect(ciphertext: &[u8], optional_entropy: Option<&[u8]>) -> Result<Vec<u8>> {
        if ciphertext.is_empty() {
            return Ok(Vec::new());
        }

        let in_blob = DATA_BLOB {
            cbData: ciphertext.len() as u32,
            pbData: ciphertext.as_ptr() as *mut u8,
        };
        let entropy_blob = optional_entropy.map(|e| DATA_BLOB {
            cbData: e.len() as u32,
            pbData: e.as_ptr() as *mut u8,
        });
        let entropy_ptr = entropy_blob
            .as_ref()
            .map(|b| b as *const DATA_BLOB)
            .unwrap_or(std::ptr::null());
        let mut out_blob = DATA_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };

        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                entropy_ptr,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };

        if ok == 0 {
            let err = std::io::Error::last_os_error();
            return Err(ADAError::Crypto(format!("CryptUnprotectData failed: {err}")));
        }

        let result = if !out_blob.pbData.is_null() && out_blob.cbData > 0 {
            let slice = unsafe {
                std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize)
            };
            let copied = slice.to_vec();
            slice.zeroize();
            copied
        } else {
            Vec::new()
        };

        if !out_blob.pbData.is_null() {
            unsafe {
                LocalFree(out_blob.pbData as *mut std::ffi::c_void);
            }
        }

        Ok(result)
    }

    const TPM_PROVIDER: &str = "Microsoft Platform Crypto Provider";
    const TPM_KEY_NAME: &str = "ADA_Protocol_Anchor_TPM_v1";

    fn open_or_create_tpm_key(create_if_missing: bool) -> Result<(usize, usize)> {
        let provider_w = wide(TPM_PROVIDER);
        let key_name_w = wide(TPM_KEY_NAME);
        let mut prov: usize = 0;
        let st = unsafe { NCryptOpenStorageProvider(&mut prov, provider_w.as_ptr(), 0) };
        if st != 0 || prov == 0 {
            return Err(ADAError::Crypto(format!("TPM NCrypt provider unavailable: 0x{:08x}", st as u32)));
        }

        let mut key: usize = 0;
        let open_st = unsafe { NCryptOpenKey(prov, &mut key, key_name_w.as_ptr(), 0, 0) };
        if open_st == 0 && key != 0 {
            return Ok((prov, key));
        }

        if !create_if_missing {
            unsafe { NCryptFreeObject(prov) };
            return Err(ADAError::Crypto("TPM anchor key not found".into()));
        }

        let alg_w = wide("RSA");
        let create_st = unsafe {
            NCryptCreatePersistedKey(
                prov,
                &mut key,
                alg_w.as_ptr(),
                key_name_w.as_ptr(),
                0,
                NCRYPT_OVERWRITE_KEY_FLAG,
            )
        };
        if create_st != 0 || key == 0 {
            unsafe { NCryptFreeObject(prov) };
            return Err(ADAError::Crypto(format!(
                "TPM NCryptCreatePersistedKey failed: 0x{:08x}",
                create_st as u32
            )));
        }

        let prop_len_w = wide("Length");
        let bits: u32 = 2048;
        let _ = unsafe {
            NCryptSetProperty(
                key,
                prop_len_w.as_ptr(),
                (&bits as *const u32) as *const u8,
                4,
                0,
            )
        };
        let prop_usage_w = wide("Key Usage");
        let usage: u32 = NCRYPT_ALLOW_DECRYPT_FLAG;
        let _ = unsafe {
            NCryptSetProperty(
                key,
                prop_usage_w.as_ptr(),
                (&usage as *const u32) as *const u8,
                4,
                0,
            )
        };

        let fin_st = unsafe { NCryptFinalizeKey(key, 0) };
        if fin_st != 0 {
            unsafe {
                NCryptFreeObject(key);
                NCryptFreeObject(prov);
            }
            return Err(ADAError::Crypto(format!(
                "TPM NCryptFinalizeKey failed: 0x{:08x}",
                fin_st as u32
            )));
        }

        Ok((prov, key))
    }

    pub fn tpm_protect(plaintext: &[u8]) -> Result<Vec<u8>> {
        let (prov, key) = open_or_create_tpm_key(true)?;
        let oaep = BCRYPT_OAEP_PADDING_INFO {
            pszAlgId: BCRYPT_SHA256_ALG_WIDE.as_ptr(),
            pbLabel: std::ptr::null(),
            cbLabel: 0,
        };
        let mut needed: u32 = 0;
        let st1 = unsafe {
            NCryptEncrypt(
                key,
                plaintext.as_ptr(),
                plaintext.len() as u32,
                (&oaep as *const BCRYPT_OAEP_PADDING_INFO) as *const std::ffi::c_void,
                std::ptr::null_mut(),
                0,
                &mut needed,
                NCRYPT_PAD_OAEP_FLAG,
            )
        };
        if st1 != 0 || needed == 0 {
            unsafe {
                NCryptFreeObject(key);
                NCryptFreeObject(prov);
            }
            return Err(ADAError::Crypto(format!(
                "TPM NCryptEncrypt size query failed: 0x{:08x}",
                st1 as u32
            )));
        }

        let mut out = vec![0u8; needed as usize];
        let mut written: u32 = 0;
        let st2 = unsafe {
            NCryptEncrypt(
                key,
                plaintext.as_ptr(),
                plaintext.len() as u32,
                (&oaep as *const BCRYPT_OAEP_PADDING_INFO) as *const std::ffi::c_void,
                out.as_mut_ptr(),
                needed,
                &mut written,
                NCRYPT_PAD_OAEP_FLAG,
            )
        };
        unsafe {
            NCryptFreeObject(key);
            NCryptFreeObject(prov);
        }
        if st2 != 0 {
            return Err(ADAError::Crypto(format!(
                "TPM NCryptEncrypt failed: 0x{:08x}",
                st2 as u32
            )));
        }
        out.truncate(written as usize);
        Ok(out)
    }

    pub fn tpm_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>> {
        let (prov, key) = open_or_create_tpm_key(false)?;
        let oaep = BCRYPT_OAEP_PADDING_INFO {
            pszAlgId: BCRYPT_SHA256_ALG_WIDE.as_ptr(),
            pbLabel: std::ptr::null(),
            cbLabel: 0,
        };
        let mut needed: u32 = 0;
        let st1 = unsafe {
            NCryptDecrypt(
                key,
                ciphertext.as_ptr(),
                ciphertext.len() as u32,
                (&oaep as *const BCRYPT_OAEP_PADDING_INFO) as *const std::ffi::c_void,
                std::ptr::null_mut(),
                0,
                &mut needed,
                NCRYPT_PAD_OAEP_FLAG,
            )
        };
        if st1 != 0 || needed == 0 {
            unsafe {
                NCryptFreeObject(key);
                NCryptFreeObject(prov);
            }
            return Err(ADAError::Crypto(format!(
                "TPM NCryptDecrypt size query failed: 0x{:08x}",
                st1 as u32
            )));
        }
        let mut out = vec![0u8; needed as usize];
        let mut written: u32 = 0;
        let st2 = unsafe {
            NCryptDecrypt(
                key,
                ciphertext.as_ptr(),
                ciphertext.len() as u32,
                (&oaep as *const BCRYPT_OAEP_PADDING_INFO) as *const std::ffi::c_void,
                out.as_mut_ptr(),
                needed,
                &mut written,
                NCRYPT_PAD_OAEP_FLAG,
            )
        };
        unsafe {
            NCryptFreeObject(key);
            NCryptFreeObject(prov);
        }
        if st2 != 0 {
            out.zeroize();
            return Err(ADAError::Crypto(format!(
                "TPM NCryptDecrypt failed: 0x{:08x}",
                st2 as u32
            )));
        }
        out.truncate(written as usize);
        Ok(out)
    }

    pub fn tpm_delete_key() -> bool {
        if let Ok((prov, key)) = open_or_create_tpm_key(false) {
            let st = unsafe { NCryptDeleteKey(key, 0) };
            unsafe { NCryptFreeObject(prov) };
            return st == 0;
        }
        false
    }
}

/// Protect data using Windows DPAPI (legacy compatibility).
pub fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>> {
    #[cfg(target_os = "windows")]
    {
        win32::protect(plaintext, None)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = plaintext;
        Err(ADAError::Crypto("DPAPI is only supported on Windows".into()))
    }
}

/// Unprotect legacy DPAPI blob.
pub fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>> {
    #[cfg(target_os = "windows")]
    {
        win32::unprotect(ciphertext, None)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = ciphertext;
        Err(ADAError::Crypto("DPAPI is only supported on Windows".into()))
    }
}

/// Protect desktop `protocol_anchor` using TPM 2.0 (`ADTM`), falling back to
/// DPAPI + `pOptionalEntropy(MachineGuid || profile_salt)` (`ADDP`).
/// NEVER falls back to plaintext.
pub fn protect_desktop_anchor(
    plaintext: &[u8],
    profile_salt: &[u8],
) -> Result<(Vec<u8>, DesktopAnchorBackend)> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(tpm_ct) = win32::tpm_protect(plaintext) {
            let mut out = Vec::with_capacity(4 + tpm_ct.len());
            out.extend_from_slice(ANCHOR_MAGIC_TPM);
            out.extend_from_slice(&tpm_ct);
            return Ok((out, DesktopAnchorBackend::Tpm2));
        }
        let entropy = win32::derive_dpapi_entropy(profile_salt);
        let dpapi_ct = win32::protect(plaintext, Some(&*entropy))?;
        let mut out = Vec::with_capacity(4 + dpapi_ct.len());
        out.extend_from_slice(ANCHOR_MAGIC_DPAPI_V2);
        out.extend_from_slice(&dpapi_ct);
        Ok((out, DesktopAnchorBackend::DpapiEntropy))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (plaintext, profile_salt);
        Err(ADAError::Crypto(
            "Windows hardware anchor protection is only supported on Windows".into(),
        ))
    }
}

/// Unprotect a tagged desktop `protocol_anchor` (`ADTM` TPM 2.0, `ADDP` DPAPI+entropy,
/// or legacy untagged DPAPI blob for seamless migration).
pub fn unprotect_desktop_anchor(
    blob: &[u8],
    profile_salt: &[u8],
) -> Result<(Vec<u8>, DesktopAnchorBackend)> {
    #[cfg(target_os = "windows")]
    {
        if blob.len() > 4 && &blob[..4] == ANCHOR_MAGIC_TPM {
            let pt = win32::tpm_unprotect(&blob[4..])?;
            return Ok((pt, DesktopAnchorBackend::Tpm2));
        }
        if blob.len() > 4 && &blob[..4] == ANCHOR_MAGIC_DPAPI_V2 {
            let entropy = win32::derive_dpapi_entropy(profile_salt);
            let pt = win32::unprotect(&blob[4..], Some(&*entropy))?;
            return Ok((pt, DesktopAnchorBackend::DpapiEntropy));
        }
        // Legacy untagged DPAPI blob (migration path — caller re-seals with protect_desktop_anchor)
        let pt = win32::unprotect(blob, None)?;
        Ok((pt, DesktopAnchorBackend::DpapiEntropy))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (blob, profile_salt);
        Err(ADAError::Crypto(
            "Windows hardware anchor unprotection is only supported on Windows".into(),
        ))
    }
}

/// Delete the persisted TPM 2.0 protocol anchor key (for Crypto-Shredding / Kill PIN).
pub fn delete_desktop_tpm_anchor_key() -> bool {
    #[cfg(target_os = "windows")]
    {
        win32::tpm_delete_key()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Enable Windows process-level heap corruption termination (`HeapEnableTerminationOnCorruption`).
pub fn windows_harden_process() -> bool {
    #[cfg(target_os = "windows")]
    {
        win32::harden_process()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Enable or disable `WDA_EXCLUDEFROMCAPTURE` on all top-level windows owned by this process.
pub fn windows_set_capture_protection(enabled: bool) -> u32 {
    #[cfg(target_os = "windows")]
    {
        win32::set_capture_protection(enabled)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "windows")]
    fn test_dpapi_and_desktop_anchor_roundtrip_and_os_hardening() {
        assert!(windows_harden_process());
        let secret = [0x5Au8; 32];
        let locked = LockedSecretBuf::new(&secret);
        assert_eq!(locked.as_slice(), &secret);

        let encrypted = dpapi_protect(&secret).expect("dpapi protect should succeed");
        assert_ne!(&encrypted[..], &secret[..]);
        let decrypted = dpapi_unprotect(&encrypted).expect("dpapi unprotect should succeed");
        assert_eq!(&decrypted[..], &secret[..]);

        let salt = [0x11u8; 16];
        let (anchor_blob, backend) =
            protect_desktop_anchor(&secret, &salt).expect("desktop anchor protect should succeed");
        assert!(
            anchor_blob.starts_with(ANCHOR_MAGIC_TPM)
                || anchor_blob.starts_with(ANCHOR_MAGIC_DPAPI_V2)
        );
        let (unprotected, unp_backend) =
            unprotect_desktop_anchor(&anchor_blob, &salt).expect("desktop anchor unprotect ok");
        assert_eq!(&unprotected[..], &secret[..]);
        assert_eq!(backend, unp_backend);
    }
}
