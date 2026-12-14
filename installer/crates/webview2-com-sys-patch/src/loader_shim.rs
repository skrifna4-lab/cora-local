use std::ffi::c_void;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;
use windows_core::{HRESULT, PCWSTR, PWSTR};

const LOADER_DLL_BYTES: &[u8] = include_bytes!("../x64/WebView2Loader.dll");
static HMOD: OnceLock<usize> = OnceLock::new();

extern "system" {
    fn LoadLibraryW(lpLibFileName: *const u16) -> usize;
    fn GetProcAddress(hModule: usize, lpProcName: *const u8) -> *const c_void;
}

fn ensure_loader() -> usize {
    *HMOD.get_or_init(|| {
        let dir = std::env::temp_dir().join("cora-wv2-loader-v1");
        let _ = fs::create_dir_all(&dir);
        let dll_path = dir.join("WebView2Loader.dll");
        let needs_write = fs::metadata(&dll_path)
            .map(|m| m.len() != LOADER_DLL_BYTES.len() as u64)
            .unwrap_or(true);
        if needs_write {
            let _ = fs::write(&dll_path, LOADER_DLL_BYTES);
        }
        let mut wide: Vec<u16> = dll_path.as_os_str().encode_wide().collect();
        wide.push(0);
        unsafe { LoadLibraryW(wide.as_ptr()) }
    })
}

fn proc_addr(name: &[u8]) -> Option<*const c_void> {
    let hmod = ensure_loader();
    if hmod == 0 {
        return None;
    }
    let ptr = unsafe { GetProcAddress(hmod, name.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(ptr)
    }
}

pub unsafe fn CompareBrowserVersions(v1: PCWSTR, v2: PCWSTR, result: *mut i32) -> HRESULT {
    let Some(p) = proc_addr(b"CompareBrowserVersions\0") else {
        return HRESULT(-2147467259);
    };
    let f: unsafe extern "system" fn(PCWSTR, PCWSTR, *mut i32) -> HRESULT = core::mem::transmute(p);
    f(v1, v2, result)
}

pub unsafe fn CreateCoreWebView2Environment(handler: *mut c_void) -> HRESULT {
    let Some(p) = proc_addr(b"CreateCoreWebView2Environment\0") else {
        return HRESULT(-2147467259);
    };
    let f: unsafe extern "system" fn(*mut c_void) -> HRESULT = core::mem::transmute(p);
    f(handler)
}

pub unsafe fn CreateCoreWebView2EnvironmentWithOptions(
    browser: PCWSTR,
    userdata: PCWSTR,
    options: *mut c_void,
    handler: *mut c_void,
) -> HRESULT {
    let Some(p) = proc_addr(b"CreateCoreWebView2EnvironmentWithOptions\0") else {
        return HRESULT(-2147467259);
    };
    let f: unsafe extern "system" fn(PCWSTR, PCWSTR, *mut c_void, *mut c_void) -> HRESULT =
        core::mem::transmute(p);
    f(browser, userdata, options, handler)
}

pub unsafe fn GetAvailableCoreWebView2BrowserVersionString(
    browser: PCWSTR,
    versioninfo: *mut PWSTR,
) -> HRESULT {
    let Some(p) = proc_addr(b"GetAvailableCoreWebView2BrowserVersionString\0") else {
        return HRESULT(-2147467259);
    };
    let f: unsafe extern "system" fn(PCWSTR, *mut PWSTR) -> HRESULT = core::mem::transmute(p);
    f(browser, versioninfo)
}

pub unsafe fn GetAvailableCoreWebView2BrowserVersionStringWithOptions(
    browser: PCWSTR,
    options: *mut c_void,
    versioninfo: *mut PWSTR,
) -> HRESULT {
    let Some(p) = proc_addr(b"GetAvailableCoreWebView2BrowserVersionStringWithOptions\0") else {
        return HRESULT(-2147467259);
    };
    let f: unsafe extern "system" fn(PCWSTR, *mut c_void, *mut PWSTR) -> HRESULT =
        core::mem::transmute(p);
    f(browser, options, versioninfo)
}
