//! GLib helpers and frontend module loading.
use std::{
    ffi::{CStr, CString, OsString},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, IntoRawFd},
        unix::{ffi::OsStrExt, net::UnixListener},
    },
    path::Path,
};

#[allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]
mod bindings {
    include!(concat!(env!("OUT_DIR"), "/rust_frontend.rs"));
}

// The three GLib calls the launcher needs, declared directly so it avoids glib-sys and its system-deps build tree.
#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_free(pointer: *mut libc::c_void);
    fn g_compute_checksum_for_data(
        kind: libc::c_int,
        data: *const u8,
        length: usize,
    ) -> *mut libc::c_char;
    fn g_get_monotonic_time() -> i64;
}
/// `GChecksumType` value of `G_CHECKSUM_SHA256` in glib/gchecksum.h (a stable ABI enum).
const G_CHECKSUM_SHA256: libc::c_int = 2;

unsafe fn glib_bytes(pointer: *mut libc::c_char) -> io::Result<Vec<u8>> {
    if pointer.is_null() {
        return Err(io::Error::other("GLib did not return a value"));
    }
    // Only call with newly allocated GLib strings; copy before releasing their GLib allocation.
    let result = unsafe { CStr::from_ptr(pointer).to_bytes().to_vec() };
    unsafe { g_free(pointer.cast()) };
    Ok(result)
}

pub fn hash(key: &[u8]) -> io::Result<Vec<u8>> {
    unsafe {
        glib_bytes(g_compute_checksum_for_data(
            G_CHECKSUM_SHA256,
            key.as_ptr(),
            key.len(),
        ))
    }
}

pub fn timing(phase: &str) {
    if std::env::var_os("WORMINAL_TRACE_TIMING").is_some() {
        let now = unsafe { g_get_monotonic_time() } * 1000;
        eprintln!("worminal-timing {phase} {now}");
    }
}

pub fn uid() -> u32 {
    unsafe { libc::getuid() }
}

fn loader_error() -> io::Error {
    let message = unsafe { libc::dlerror() };
    let text = if message.is_null() {
        "module symbol unavailable".into()
    } else {
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned()
    };
    io::Error::other(format!("Cannot load terminal frontend: {text}"))
}

pub fn enter(
    args: Vec<OsString>,
    listener: Option<UnixListener>,
    candidate: bool,
) -> io::Result<()> {
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or_else(|| io::Error::other("executable has no directory"))?;
    let filename = bindings::WORMINAL_RUST_FRONTEND_FILE.as_slice();
    let symbol = bindings::WORMINAL_RUST_FRONTEND_SYMBOL.as_slice();
    let filename = CStr::from_bytes_with_nul(filename).unwrap();
    let filename = std::ffi::OsStr::from_bytes(filename.to_bytes());
    let path = directory.join("../lib/worminal").join(filename);
    let frontend = File::open(&path)?;
    let executable_file = File::open("/proc/self/exe")?;
    let source_path =
        CString::new(Path::new(&path).as_os_str().as_bytes()).map_err(io::Error::other)?;
    // Pin the same inode we load, avoiding dlopen's pathname cache and install-time replacement races.
    let path = CString::new(format!("/proc/self/fd/{}", frontend.as_raw_fd())).unwrap();
    let entry = unsafe {
        let handle = libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
        if handle.is_null() {
            return Err(loader_error());
        }
        let symbol = libc::dlsym(handle, symbol.as_ptr().cast());
        if symbol.is_null() {
            let error = loader_error();
            libc::dlclose(handle);
            return Err(error);
        }
        let runtime = libc::dlsym(
            handle,
            bindings::WORMINAL_RUST_FRONTEND_RUNTIME_SYMBOL
                .as_ptr()
                .cast(),
        );
        if !runtime.is_null() {
            let runtime: bindings::WorminalRustFrontendRuntimeEntry = std::mem::transmute(runtime);
            let executable_path =
                CString::new(executable.as_os_str().as_bytes()).map_err(io::Error::other)?;
            if runtime.unwrap()(
                executable_file.as_raw_fd(),
                frontend.as_raw_fd(),
                executable_path.as_ptr(),
                source_path.as_ptr(),
            ) != 0
            {
                return Err(io::Error::other(
                    "Cannot initialize frontend update identity",
                ));
            }
        }
        // Use the function type generated from the C header. Keep the library loaded for callbacks
        // until the process exits.
        symbol
    };
    let storage: Vec<CString> = args
        .iter()
        .map(|arg| CString::new(arg.as_bytes()).map_err(io::Error::other))
        .collect::<io::Result<_>>()?;
    let mut pointers: Vec<_> = storage.iter().map(|arg| arg.as_ptr()).collect();
    pointers.push(std::ptr::null());
    let fd = listener.map(IntoRawFd::into_raw_fd).unwrap_or(-1);
    let result = unsafe {
        std::mem::transmute::<*mut libc::c_void, bindings::WorminalRustFrontendEntry>(entry)
            .unwrap()(
            args.len() as i32,
            pointers.as_ptr(),
            fd,
            if candidate {
                bindings::WORMINAL_RUST_FRONTEND_CANDIDATE
            } else {
                0
            },
        )
    };
    // Keep argv storage alive through any native exit callbacks. The frontend now owns its listener.
    std::process::exit(result)
}

#[cfg(test)]
mod tests {
    // The hash names the broker socket the GUI owner listens on; a wrong GChecksumType value would
    // silently stop forwarding, so pin the SHA-256 known answer.
    #[test]
    fn hash_is_sha256_hex() {
        assert_eq!(
            super::hash(b"abc").unwrap(),
            b"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
