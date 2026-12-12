// Minimal WinHTTP client. Using the Windows stack means no OpenSSL/rustls in
// the dependency tree: faster builds and a smaller exe.

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::*;

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

struct Url {
    host: String,
    path: String,
    port: u16,
    secure: bool,
}

fn parse_url(raw: &str) -> Result<Url, String> {
    let (secure, rest) = if let Some(r) = raw.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = raw.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("url must start with http:// or https://".into());
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| "bad port")?),
        None => (authority.to_string(), if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err("url has no host".into());
    }
    Ok(Url { host, path: path.to_string(), port, secure })
}

fn last_error(what: &str) -> String {
    format!("{what} failed (win32 error {})", unsafe { GetLastError() })
}

/// POST a body and return (status_code, response_body).
pub fn post(url: &str, body: &[u8], timeout_ms: u32) -> Result<(u32, String), String> {
    post_with(url, "", body, timeout_ms)
}

/// One session handle for the whole process.
///
/// Opening a fresh session per request forces a new DNS lookup, TCP handshake
/// and TLS negotiation every time. On this network that alone cost 5-10 s per
/// call, which is far more than the transcription itself. WinHTTP pools
/// connections per session, so reusing it makes later requests cheap.
fn session(timeout_ms: u32) -> Option<*mut c_void> {
    use std::sync::OnceLock;
    static SESSION: OnceLock<usize> = OnceLock::new();

    let handle = *SESSION.get_or_init(|| {
        let agent = wide("dictate/0.1");
        unsafe {
            let s = WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            );
            if s.is_null() {
                return 0;
            }
            // Milliseconds: resolve, connect, send, receive.
            WinHttpSetTimeouts(s, 5000, 5000, timeout_ms as i32, timeout_ms as i32);
            s as usize
        }
    });

    if handle == 0 {
        None
    } else {
        Some(handle as *mut c_void)
    }
}

/// Same, with extra request headers. Each line must end with CRLF, e.g.
/// `"Authorization: Bearer abc\r\nContent-Type: application/json\r\n"`.
pub fn post_with(
    url: &str,
    headers: &str,
    body: &[u8],
    timeout_ms: u32,
) -> Result<(u32, String), String> {
    request_with("POST", url, headers, body, timeout_ms)
}

/// GET with headers and no body.
pub fn get_with(
    url: &str,
    headers: &str,
    timeout_ms: u32,
) -> Result<(u32, String), String> {
    request_with("GET", url, headers, &[], timeout_ms)
}

fn request_with(
    method: &str,
    url: &str,
    headers: &str,
    body: &[u8],
    timeout_ms: u32,
) -> Result<(u32, String), String> {
    let u = parse_url(url)?;
    let host = wide(&u.host);
    let path = wide(&u.path);
    let verb = wide(method);
    let extra = if headers.trim().is_empty() {
        None
    } else {
        Some(wide(headers))
    };

    unsafe {
        let session = match session(timeout_ms) {
            Some(s) => s,
            None => return Err(last_error("WinHttpOpen")),
        };
        // Per request, not just per session: a connection test must give up
        // after 8 s even when a dictation already opened the session with 15.
        WinHttpSetTimeouts(session, 5000, 5000, timeout_ms as i32, timeout_ms as i32);

        let connection = WinHttpConnect(session, host.as_ptr(), u.port, 0);
        if connection.is_null() {
            return Err(last_error("WinHttpConnect"));
        }
        let guard_conn = Handle(connection);

        let flags = if u.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = WinHttpOpenRequest(
            connection,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        );
        if request.is_null() {
            return Err(last_error("WinHttpOpenRequest"));
        }
        let guard_req = Handle(request);

        if let Some(h) = &extra {
            // REPLACE|ADD: overwrite a default header if one exists, else append.
            WinHttpAddRequestHeaders(
                request,
                h.as_ptr(),
                (h.len() - 1) as u32,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }

        let ok = WinHttpSendRequest(
            request,
            std::ptr::null(),
            0,
            body.as_ptr() as *const c_void,
            body.len() as u32,
            body.len() as u32,
            0,
        );
        if ok == 0 {
            return Err(last_error("WinHttpSendRequest"));
        }

        if WinHttpReceiveResponse(request, std::ptr::null_mut()) == 0 {
            return Err(last_error("WinHttpReceiveResponse"));
        }

        let mut status: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        let got = WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        );
        if got == 0 {
            return Err(last_error("WinHttpQueryHeaders"));
        }

        let mut out: Vec<u8> = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut read: u32 = 0;
            let ok = WinHttpReadData(
                request,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            );
            if ok == 0 {
                return Err(last_error("WinHttpReadData"));
            }
            if read == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..read as usize]);
            if out.len() > 8 * 1024 * 1024 {
                return Err("response too large".into());
            }
        }

        let text = String::from_utf8_lossy(&out).to_string();
        drop(guard_req);
        drop(guard_conn);
        Ok((status, text))
    }
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}
