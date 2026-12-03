//! Load browser modules. Each view keeps the module that created it loaded.
use glib::{prelude::*, translate::*};
use std::{
    cell::RefCell,
    ffi::{c_void, CStr, CString},
    fs::{File, OpenOptions},
    io,
    os::fd::AsRawFd,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    panic::{catch_unwind, AssertUnwindSafe},
    path::PathBuf,
    rc::Rc,
};
use worminal_browser_api::*;

struct Module {
    api: &'static WorminalRustBrowser,
    identity: (u64, u64),
    _file: File,
    transfer: WorminalBrowserProfileTransfer,
}
struct UnpublishedLibrary(*mut c_void);
impl Drop for UnpublishedLibrary {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.0);
        }
    }
}
/// The owner keeps the profile lock for its lifetime, but holds the WebsiteDataManager only while it has browser
/// tabs: the manager's network process keeps its heap (over 100 MB after browsing) until the manager finalizes.
/// Views and in-flight downloads keep the manager alive through the module's context, so the weak reference
/// reuses it rather than opening a second manager on the same directories.
struct Profile {
    module: Rc<Module>,
    object: glib::WeakRef<glib::Object>,
    hold: Option<glib::Object>,
    _lock: File,
}
// Stable product data predates the Rust port. Candidate owners remain isolated until cutover.
const WORMINAL_BROWSER_PROFILE_STABLE: &str = "worminal-preview";
const WORMINAL_BROWSER_PROFILE_CANDIDATE: &str = "worminal-rust";
const WORMINAL_BROWSER_PROFILE_LOCK: &str = "owner.lock";
thread_local! {
    // Code remains resident for framework callbacks after the last view/context is released.
    static MODULES: RefCell<Vec<Rc<Module>>> = const { RefCell::new(Vec::new()) };
    static PINNED: RefCell<Option<Rc<Module>>> = const { RefCell::new(None) };
    static LEASE: RefCell<Option<File>> = const { RefCell::new(None) };
    static LIVE: RefCell<Vec<std::rc::Weak<Inner>>> = const { RefCell::new(Vec::new()) };
    static PROFILE: RefCell<Option<Profile>> = const { RefCell::new(None) };
    static PROFILE_NAME: RefCell<&'static str> = const { RefCell::new(WORMINAL_BROWSER_PROFILE_CANDIDATE) };
}
pub(crate) fn configure_profile(candidate: bool) -> io::Result<()> {
    let name = if candidate {
        WORMINAL_BROWSER_PROFILE_CANDIDATE
    } else {
        WORMINAL_BROWSER_PROFILE_STABLE
    };
    PROFILE_NAME.with(|slot| {
        if *slot.borrow() != name && PROFILE.with(|profile| profile.borrow().is_some()) {
            return Err(io::Error::other("cannot change a live browser profile"));
        }
        *slot.borrow_mut() = name;
        Ok(())
    })
}
type Callback = Rc<dyn Fn(u32, &str)>;
struct Inner {
    module: Rc<Module>,
    handle: *mut c_void,
    widget: gtk::Widget,
    _callback: Box<Callback>,
    proxy: RefCell<Option<crate::web_proxy::WebProxy>>,
}
impl Drop for Inner {
    fn drop(&mut self) {
        unsafe {
            (self.module.api.destroy.unwrap())(self.handle);
        }
    }
}
/// A browser tab's live view: a WebKit view from the browser module, or a native view of a local image.
#[derive(Clone)]
pub(crate) enum Browser {
    Web(Web),
    Image(crate::image_view::ImageView),
}
#[derive(Clone)]
pub(crate) struct Web(Rc<Inner>);

fn module_path() -> io::Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or_else(|| io::Error::other("missing executable directory"))?;
    let name = std::ffi::OsStr::from_bytes(
        CStr::from_bytes_with_nul(WORMINAL_RUST_BROWSER_FILE)
            .unwrap()
            .to_bytes(),
    );
    Ok(directory.join("../lib/worminal").join(name))
}
fn loader_error() -> io::Error {
    let pointer = unsafe { libc::dlerror() };
    io::Error::other(if pointer.is_null() {
        "invalid Rust browser module".into()
    } else {
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned()
    })
}
fn module() -> io::Result<Rc<Module>> {
    if let Some(module) = PINNED.with(|slot| slot.borrow().clone()) {
        return Ok(module);
    }
    let file = File::open(module_path()?)?;
    let info = file.metadata()?;
    let identity = (info.dev(), info.ino());
    MODULES.with(|modules| {
        if let Some(current) = modules
            .borrow()
            .last()
            .filter(|module| module.identity == identity)
        {
            return Ok(current.clone());
        }
        // A distinct still-open descriptor avoids dlopen's pathname cache after atomic installation.
        let path = CString::new(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
        let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            return Err(loader_error());
        }
        let library = UnpublishedLibrary(handle);
        let symbol = unsafe { libc::dlsym(handle, c"worminal_rust_browser_module".as_ptr()) };
        if symbol.is_null() {
            return Err(loader_error());
        }
        let entry: unsafe extern "C" fn(u32) -> *const WorminalRustBrowser =
            unsafe { std::mem::transmute(symbol) };
        let api = unsafe { entry(WORMINAL_RUST_BROWSER_ABI).as_ref() }
            .ok_or_else(|| io::Error::other("incompatible Rust browser module"))?;
        if api.profile.is_none()
            || api.create.is_none()
            || api.widget.is_none()
            || api.focus.is_none()
            || api.navigate.is_none()
            || api.shortcut.is_none()
            || api.zoom.is_none()
            || api.background.is_none()
            || api.destroy.is_none()
            || api.retire.is_none()
        {
            return Err(io::Error::other("incomplete Rust browser module"));
        }
        let pointer =
            unsafe { libc::dlsym(handle, c"worminal_browser_profile_transfer_v1".as_ptr()) };
        let transfer = if pointer.is_null() {
            None
        } else {
            unsafe { std::mem::transmute::<*mut c_void, WorminalBrowserProfileTransfer>(pointer) }
        };
        let module = Rc::new(Module {
            api,
            transfer,
            identity,
            _file: file,
        });
        // Only validated modules stay resident. Rejected modules must not poison a reused /proc/fd path.
        std::mem::forget(library);
        let old = modules.borrow().last().cloned();
        modules.borrow_mut().push(module.clone());
        unsafe {
            module.api.retire.unwrap()(0);
        }
        if let Some(old) = old {
            unsafe {
                old.api.retire.unwrap()(1);
            }
        }
        Ok(module)
    })
}
fn profile(module: &Rc<Module>) -> io::Result<glib::Object> {
    PROFILE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(profile) = slot.as_mut() {
            let object = match profile.object.upgrade() {
                Some(object) => object,
                None => {
                    let object = open_profile(module)?;
                    profile.module = module.clone();
                    profile.object = object.downgrade();
                    object
                }
            };
            profile.hold = Some(object.clone());
            return Ok(object);
        }
        // Launch policy fixes the profile once per owner; forwarded callers cannot change it.
        let data = profile_directories()?.0;
        let lock = if let Some(lock) = LEASE.with(|slot| slot.borrow_mut().take()) {
            let expected = std::fs::metadata(data.join(WORMINAL_BROWSER_PROFILE_LOCK))?;
            let actual = lock.metadata()?;
            if (expected.dev(), expected.ino()) != (actual.dev(), actual.ino()) {
                return Err(io::Error::other("Browser profile lease identity changed"));
            }
            lock
        } else {
            OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .mode(0o600)
                .open(data.join(WORMINAL_BROWSER_PROFILE_LOCK))?
        };
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::other(
                "Rust browser profile is already open in another owner",
            ));
        }
        let object = open_profile(module)?;
        *slot = Some(Profile {
            module: module.clone(),
            object: object.downgrade(),
            hold: Some(object.clone()),
            _lock: lock,
        });
        Ok(object)
    })
}
fn profile_directories() -> io::Result<(PathBuf, PathBuf)> {
    let name = PROFILE_NAME.with(|slot| *slot.borrow());
    let data = glib::user_data_dir().join(name);
    let cache = glib::user_cache_dir().join(name);
    for directory in [&data, &cache] {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
    }
    Ok((data, cache))
}
fn open_profile(module: &Rc<Module>) -> io::Result<glib::Object> {
    let (data, cache) = profile_directories()?;
    let data = CString::new(data.as_os_str().as_bytes())?;
    let cache = CString::new(cache.as_os_str().as_bytes())?;
    let pointer = unsafe { module.api.profile.unwrap()(data.as_ptr(), cache.as_ptr()) };
    if pointer.is_null() {
        return Err(io::Error::other(
            "could not initialize Rust browser profile",
        ));
    }
    Ok(unsafe { from_glib_full(pointer.cast()) })
}
/// The owner has no browser tab left: let the network process exit once views and downloads release it.
/// Session cookies end with it, as when a conventional browser quits.
pub(crate) fn release_profile() {
    PROFILE.with(|slot| {
        if let Some(profile) = slot.borrow_mut().as_mut() {
            profile.hold = None;
        }
    });
}
unsafe extern "C" fn event(context: *mut c_void, kind: u32, value: *const libc::c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let callback = unsafe { &*context.cast::<Callback>() }.clone();
        let value = unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned();
        // Leave the module before application operations can destroy/reparent this very view.
        glib::idle_add_local_once(move || callback(kind, &value));
    }));
}
impl Browser {
    /// A view for `url`, blank until navigated. Local images skip loading the browser module.
    pub fn new(url: &str, callback: impl Fn(u32, &str) + 'static) -> io::Result<Self> {
        if crate::image_view::local_image(url).is_some() {
            // Like the module, report the title after the caller's borrows end.
            let callback = Rc::new(callback);
            return Ok(Self::Image(crate::image_view::ImageView::new(
                move |title| {
                    let (callback, title) = (callback.clone(), title.to_string());
                    glib::idle_add_local_once(move || callback(WORMINAL_BROWSER_TITLE, &title));
                },
            )));
        }
        Web::new(url, callback).map(Self::Web)
    }
    /// Whether this view displays `url`; otherwise the tab needs a view of the other kind.
    pub fn shows(&self, url: &str) -> bool {
        matches!(self, Self::Image(_)) == crate::image_view::local_image(url).is_some()
    }
    pub fn widget(&self) -> gtk::Widget {
        match self {
            Self::Web(web) => web.0.widget.clone(),
            Self::Image(image) => image.widget(),
        }
    }
    pub fn focus(&self) {
        match self {
            Self::Web(web) => web.focus(),
            Self::Image(image) => image.focus(),
        }
    }
    pub fn navigate(&self, url: &str) {
        match self {
            Self::Web(web) => web.navigate(url),
            Self::Image(image) => image.navigate(url),
        }
    }
    pub fn shortcut(&self, event: &gtk::gdk::EventKey) -> bool {
        match self {
            Self::Web(web) => web.shortcut(event),
            Self::Image(image) => image.shortcut(event),
        }
    }
    pub fn zoom(&self, zoom: f64) {
        match self {
            Self::Web(web) => web.zoom(zoom),
            Self::Image(image) => image.zoom(zoom),
        }
    }
    pub fn background(&self, color: gtk::gdk::RGBA) {
        match self {
            Self::Web(web) => web.background(color),
            Self::Image(image) => image.background(color),
        }
    }
}
impl Web {
    fn new(url: &str, callback: impl Fn(u32, &str) + 'static) -> io::Result<Self> {
        use worminal_workspace::browser_target::{display_url, split_ssh_proxy};
        let module = module()?;
        let proxy = split_ssh_proxy(url)
            .map(|(endpoint, _)| crate::web_proxy::WebProxy::start(endpoint))
            .transpose()?;
        let profile = if proxy.is_none() {
            Some(profile(&module)?)
        } else {
            None
        };
        let url = display_url(url);
        let mut callback: Box<Callback> = Box::new(Rc::new(callback));
        let url = CString::new(url)?;
        let handle = unsafe {
            module.api.create.unwrap()(
                profile
                    .as_ref()
                    .map_or(std::ptr::null_mut(), |p| p.as_ptr().cast()),
                url.as_ptr(),
                proxy.as_ref().map_or(std::ptr::null(), |p| p.uri.as_ptr()),
                Some(event),
                (&mut *callback as *mut Callback).cast(),
            )
        };
        if handle.is_null() {
            return Err(io::Error::other("could not create browser view"));
        }
        let pointer = unsafe { module.api.widget.unwrap()(handle) };
        if pointer.is_null() {
            unsafe {
                module.api.destroy.unwrap()(handle);
            }
            return Err(io::Error::other("browser returned no widget"));
        }
        let widget = unsafe { from_glib_none(pointer.cast::<gtk::ffi::GtkWidget>()) };
        let inner = Rc::new(Inner {
            module,
            handle,
            widget,
            _callback: callback,
            proxy: RefCell::new(proxy),
        });
        LIVE.with(|live| live.borrow_mut().push(Rc::downgrade(&inner)));
        Ok(Self(inner))
    }
    fn focus(&self) {
        unsafe {
            self.0.module.api.focus.unwrap()(self.0.handle);
        }
    }
    fn navigate(&self, url: &str) {
        if let Ok(url) = CString::new(worminal_workspace::browser_target::display_url(url)) {
            unsafe {
                self.0.module.api.navigate.unwrap()(self.0.handle, url.as_ptr());
            }
        }
    }
    fn shortcut(&self, event: &gtk::gdk::EventKey) -> bool {
        if worminal_browser_api::is_hard_reload(*event.keyval().to_lower(), event.state().bits()) {
            // A hard refresh is the user's recovery gesture for a dead or stalled SSH connection: replace it
            // before the module reloads, so the page cannot be fetched through the old tunnel.
            if let Some(proxy) = self.0.proxy.borrow_mut().as_mut() {
                if let Err(error) = proxy.restart() {
                    eprintln!("worminal: SSH proxy not restarted: {error}");
                }
            }
        }
        unsafe {
            self.0.module.api.shortcut.unwrap()(
                self.0.handle,
                *event.keyval(),
                event.state().bits(),
            ) != 0
        }
    }
    fn zoom(&self, zoom: f64) {
        unsafe {
            self.0.module.api.zoom.unwrap()(self.0.handle, zoom);
        }
    }
    fn background(&self, color: gtk::gdk::RGBA) {
        unsafe {
            self.0.module.api.background.unwrap()(
                self.0.handle,
                color.red(),
                color.green(),
                color.blue(),
                color.alpha(),
            );
        }
    }
}

/// Retain the healthy generation for export and rollback even if the published module is broken.
pub(crate) fn pin_for_update() {
    let module = PROFILE.with(|slot| slot.borrow().as_ref().map(|profile| profile.module.clone()));
    if let Some(module) = module {
        PINNED.with(|slot| *slot.borrow_mut() = Some(module));
    }
}
pub(crate) fn preflight() -> io::Result<()> {
    module().map(|_| ())
}
/// The profile lock this owner holds: its open profile's, or an adopted lease no browser has used yet. An owner
/// replaced while showing no browser still holds the adopted lease; reporting none made its successor open the
/// profile against that held lock and fail with "already open in another owner".
pub(crate) fn lease() -> io::Result<Option<File>> {
    let held = PROFILE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|profile| profile._lock.try_clone())
            .transpose()
    })?;
    match held {
        Some(lock) => Ok(Some(lock)),
        None => LEASE.with(|slot| slot.borrow().as_ref().map(File::try_clone).transpose()),
    }
}
pub(crate) fn adopt(lock: File) -> io::Result<()> {
    if PROFILE.with(|slot| slot.borrow().is_some()) {
        return Err(io::Error::other("Browser profile already active"));
    }
    LEASE.with(|slot| *slot.borrow_mut() = Some(lock));
    Ok(())
}
pub(crate) fn quiesce() -> io::Result<()> {
    if LIVE.with(|live| live.borrow().iter().any(|view| view.strong_count() != 0)) {
        return Err(io::Error::other("Browser views are still active"));
    }
    MODULES.with(|modules| {
        for module in modules.borrow().iter() {
            unsafe {
                module.api.retire.unwrap()(1);
            }
        }
    });
    PROFILE.with(|slot| slot.borrow_mut().take());
    Ok(())
}

type ProfileResult = Box<dyn FnOnce(io::Result<Vec<u8>>)>;
unsafe extern "C" fn profile_reply(
    context: *mut c_void,
    status: i32,
    bytes: *const u8,
    length: u64,
) {
    let callback = unsafe { Box::from_raw(context.cast::<ProfileResult>()) };
    let result = if status == 0
        && length <= worminal_protocol::MAX_PAYLOAD as u64
        && (length == 0 || !bytes.is_null())
    {
        Ok(if length == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(bytes, length as usize) }.to_vec()
        })
    } else {
        Err(io::Error::other("Browser cookie transfer failed"))
    };
    // Drop the module's async profile references before a caller retires the profile.
    glib::idle_add_local_once(move || callback(result));
}
pub(crate) fn cookies(
    input: Option<&[u8]>,
    callback: impl FnOnce(io::Result<Vec<u8>>) + 'static,
) -> io::Result<()> {
    let module = module()?;
    let profile = if input.is_none() {
        let profile = PROFILE.with(|slot| {
            slot.borrow()
                .as_ref()
                .and_then(|profile| profile.object.upgrade())
        });
        let Some(profile) = profile else {
            callback(Ok(Vec::new()));
            return Ok(());
        };
        profile
    } else {
        profile(&module)?
    };
    let transfer = module
        .transfer
        .ok_or_else(|| io::Error::other("Browser module lacks cookie handoff support"))?;
    let callback: Box<ProfileResult> = Box::new(Box::new(callback));
    let pointer = Box::into_raw(callback);
    let (bytes, size) = input.map_or((std::ptr::null(), 0), |bytes| {
        (bytes.as_ptr(), bytes.len() as u64)
    });
    if unsafe {
        transfer(
            profile.as_ptr().cast(),
            bytes,
            size,
            Some(profile_reply),
            pointer.cast(),
        )
    } == 0
    {
        drop(unsafe { Box::from_raw(pointer) });
        return Err(io::Error::other("WebKit lacks safe cookie handoff APIs"));
    }
    Ok(())
}

pub(crate) fn update_artifact() -> io::Result<Option<(PathBuf, File)>> {
    let path = module_path()?;
    if let Some(file) = MODULES
        .with(|modules| {
            modules
                .borrow()
                .last()
                .map(|module| module._file.try_clone())
        })
        .transpose()?
    {
        return Ok(Some((path, file)));
    }
    match File::open(&path) {
        Ok(file) => Ok(Some((path, file))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
