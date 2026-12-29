use crate::{handoff_io, inotify::Inotify};
use std::{
    ffi::{c_void, CStr, CString},
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    os::fd::{AsRawFd, RawFd},
    path::Path,
    ptr,
    sync::{Mutex, OnceLock},
};

#[link(name = "libjemalloc.so.2", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn mallctl(
        name: *const libc::c_char,
        old: *mut c_void,
        len: *mut usize,
        value: *mut c_void,
        size: usize,
    ) -> i32;
}

// https://jemalloc.net/jemalloc.3.html#opt.prof
#[no_mangle]
pub static mut malloc_conf: *const libc::c_char =
    c"narenas:1,prof:true,prof_active:false,prof_unbias:false,lg_prof_sample:11".as_ptr();

fn set<T>(key: &CStr, mut value: T) -> io::Result<()> {
    let result = unsafe {
        mallctl(
            key.as_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::from_mut(&mut value).cast(),
            size_of::<T>(),
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(())
}

fn stat(key: &CStr) -> io::Result<usize> {
    let mut value = 0usize;
    let mut len = size_of::<usize>();
    let result = unsafe {
        mallctl(
            key.as_ptr(),
            ptr::from_mut(&mut value).cast(),
            &mut len,
            ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(value)
}

pub(crate) static ACTIVE: OnceLock<Profiler> = OnceLock::new();

pub(crate) struct Profiler {
    _request: File,
    watch: Inotify,
    latest: Mutex<Option<File>>,
}

fn path(file: &File) -> String {
    format!("/proc/self/fd/{}", file.as_raw_fd())
}

pub(crate) fn enable_for(
    command: Option<worminal_workspace::cli_schema::Daemon>,
) -> io::Result<()> {
    use worminal_workspace::cli_schema::Daemon::*;
    if !matches!(
        command,
        Some(Serve | UpgradeReceiver | HandoffReceiver | ConnectMaster)
    ) {
        return Ok(());
    }
    let mut request = handoff_io::memory_file(c"worminal-heap-request")?;
    handoff_io::seal(&mut request)?;
    let watch = Inotify::new()?;
    watch.add(Path::new(&path(&request)), libc::IN_OPEN)?;
    set(c"prof.active", true)?;
    ACTIVE
        .set(Profiler {
            _request: request,
            watch,
            latest: Mutex::default(),
        })
        .map_err(|_| io::Error::other("Heap profiler already active"))
}

impl Profiler {
    pub fn fd(&self) -> RawFd {
        self.watch.as_raw_fd()
    }

    pub fn capture(&self) -> io::Result<()> {
        self.watch.drain(|_| {})?;
        let mut output = handoff_io::memory_file(c"worminal-heap-profile")?;
        let destination = CString::new(path(&output))?;
        let stats = counters()?;
        set(c"prof.dump", destination.as_ptr())?;
        output.seek(SeekFrom::End(0))?;
        writeln!(output, "{stats}")?;
        handoff_io::seal(&mut output)?;
        *self.latest.lock().unwrap() = Some(output);
        Ok(())
    }
}

fn counters() -> io::Result<serde_json::Value> {
    set(c"epoch", 1u64)?;
    Ok(serde_json::json!({
        "allocated": stat(c"stats.allocated")?,
        "active": stat(c"stats.active")?,
        "metadata": stat(c"stats.metadata")?,
        "resident": stat(c"stats.resident")?,
    }))
}

#[cfg(test)]
pub(crate) fn benchmark_counters() -> io::Result<serde_json::Value> {
    let mut stats = counters()?;
    for (label, key) in [
        ("cached", c"stats.arenas.0.tcache_bytes"),
        ("large_min", c"arenas.lextent.0.size"),
        ("large_count", c"stats.arenas.0.lextents.0.curlextents"),
    ] {
        stats[label] = serde_json::json!(stat(key)?);
    }
    Ok(stats)
}
