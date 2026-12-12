// API keys live in the Windows Credential Manager, never in a file next to the
// exe. A file can be read by anything that can read the folder; the vault is
// per-user and only this account can decrypt it.
//
// Target format: VoxHex/<provider-id>  (e.g. VoxHex/groq)
//
// Nothing in this module ever logs a key, and the only value it returns is the
// secret itself, for the HTTP client.

use crate::config::Config;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

const USER: &str = "VoxHex";

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn target(id: &str) -> String {
    format!("VoxHex/{id}")
}

/// Store (or replace) the key for a provider.
pub fn write(id: &str, secret: &str) -> Result<(), String> {
    let secret = secret.trim();
    if secret.is_empty() {
        return Err("empty key".into());
    }
    let mut target = wide(&target(id));
    let mut user = wide(USER);
    let mut blob = secret.as_bytes().to_vec();

    let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
    cred.Type = CRED_TYPE_GENERIC;
    cred.TargetName = target.as_mut_ptr();
    cred.UserName = user.as_mut_ptr();
    cred.CredentialBlobSize = blob.len() as u32;
    cred.CredentialBlob = blob.as_mut_ptr();
    cred.Persist = CRED_PERSIST_LOCAL_MACHINE;

    let ok = unsafe { CredWriteW(&cred, 0) };
    // Wipe our copy of the secret before the buffer is dropped.
    blob.iter_mut().for_each(|b| *b = 0);
    if ok == 0 {
        return Err(format!(
            "CredWriteW failed (win32 error {})",
            unsafe { windows_sys::Win32::Foundation::GetLastError() }
        ));
    }
    Ok(())
}

/// The key for a provider, or None when nothing is saved.
pub fn read(id: &str) -> Option<String> {
    let target = wide(&target(id));
    let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) };
    if ok == 0 || ptr.is_null() {
        return None;
    }
    let cred = unsafe { &*ptr };
    let out = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
        String::new()
    } else {
        let bytes = unsafe {
            std::slice::from_raw_parts(
                cred.CredentialBlob as *const u8,
                cred.CredentialBlobSize as usize,
            )
        };
        String::from_utf8_lossy(bytes).trim().to_string()
    };
    unsafe { CredFree(ptr as *const c_void) };
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn delete(id: &str) {
    let target = wide(&target(id));
    unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
}

pub fn has(id: &str) -> bool {
    read(id).is_some()
}

/// Move every plaintext key from earlier builds into the vault.
///
/// Order matters: write, read back, compare, and only then delete the file. If
/// the vault round-trip fails the file stays where it was, so a broken
/// Credential Manager can never lose the user's key.
pub fn migrate(dir: &Path, cfg: &mut Config) {
    let files: [(&str, &str); 2] = [("groq_key.txt", "groq"), ("api_key.txt", "gemini")];

    for (file, id) in files {
        let path = dir.join(file);
        if !path.exists() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let key = raw.trim().to_string();
        if key.is_empty() {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if let Err(e) = write(id, &key) {
            crate::log::line(&format!("cred: {id} write failed: {e} - file kept"));
            continue;
        }
        if read(id).as_deref() != Some(key.as_str()) {
            crate::log::line(&format!("cred: {id} verify failed - file kept"));
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => crate::log::line(&format!("cred: migrated {id}")),
            Err(e) => crate::log::line(&format!("cred: migrated {id}, file not removed: {e}")),
        }
    }

    // Keys that were typed straight into VoxHex.json: move them too, then make
    // sure the file cannot hold them again (the fields are skip_serializing).
    let inline: [(&str, String); 2] = [
        ("groq", cfg.groq_key.trim().to_string()),
        ("gemini", cfg.api_key.trim().to_string()),
    ];
    for (id, key) in inline {
        if key.is_empty() || read(id).is_some() {
            continue;
        }
        if write(id, &key).is_ok() && read(id).as_deref() == Some(key.as_str()) {
            crate::log::line(&format!("cred: migrated {id} from config"));
        }
    }

    // Environment variables were an older way to supply a key; move them into
    // the vault too so a start from a shell does not keep the key in plain view.
    for (var, id) in [("GROQ_API_KEY", "groq"), ("GEMINI_API_KEY", "gemini")] {
        if read(id).is_some() {
            continue;
        }
        if let Ok(k) = std::env::var(var) {
            let k = k.trim().to_string();
            if !k.is_empty() && write(id, &k).is_ok() && read(id).as_deref() == Some(k.as_str()) {
                crate::log::line(&format!("cred: migrated {id} from {var}"));
            }
        }
    }

    // Nothing above needs the copies in memory any more.
    cfg.api_key.clear();
    cfg.groq_key.clear();
}
