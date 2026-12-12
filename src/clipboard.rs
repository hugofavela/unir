use std::ptr;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

const CF_UNICODETEXT: u32 = 13;

fn open_clipboard_with_retry() -> bool {
    for _ in 0..8 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

pub fn get_clipboard_text() -> Option<String> {
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err() {
        return None;
    }

    if !open_clipboard_with_retry() {
        return None;
    }

    let result = unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT).ok();
        let text = handle.and_then(|h| {
            let hglobal = HGLOBAL(h.0);
            let locked = GlobalLock(hglobal) as *const u16;
            if locked.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *locked.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(locked, len);
            let s = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hglobal);
            Some(s)
        });
        let _ = CloseClipboard();
        text
    };

    result
}

pub fn set_clipboard_text(text: &str) -> bool {
    if !open_clipboard_with_retry() {
        return false;
    }

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    let ok = unsafe {
        if EmptyClipboard().is_err() {
            let _ = CloseClipboard();
            return false;
        }

        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            let _ = CloseClipboard();
            return false;
        };

        let locked = GlobalLock(hmem) as *mut u16;
        if locked.is_null() {
            let _ = CloseClipboard();
            return false;
        }

        ptr::copy_nonoverlapping(wide.as_ptr(), locked, wide.len());
        let _ = GlobalUnlock(hmem);

        let set_res = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0)));
        let _ = CloseClipboard();
        set_res.is_ok()
    };

    ok
}
