//! Keep OpenSSH's SOCKS socket private and give WebKit a stable loopback port.
use glib::translate::ToGlibPtr;
use gtk::{gio, prelude::*};
use std::{cell::RefCell, ffi::CString, fs, io, path::PathBuf, rc::Rc, time::Duration};
use worminal_workspace::ssh;

struct SocketDirectory(PathBuf);
impl Drop for SocketDirectory {
    fn drop(&mut self) {
        // Each tunnel generation owns its own socket; ssh removes its own on exit, never a successor's.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// How long a connection waits for a starting (or restarting) tunnel to authenticate and bind its socket.
const DIAL_RETRY: Duration = Duration::from_millis(200);
const DIAL_ATTEMPTS: u32 = 100;

/// The tunnel the listener currently splices into; replaced wholesale when the connection restarts.
struct Tunnel {
    child: ssh::Child,
    socket: PathBuf,
}

pub(crate) struct WebProxy {
    pub uri: CString,
    listener: gio::SocketService,
    cancel: gio::Cancellable,
    endpoint: String,
    generation: u32,
    tunnel: Rc<RefCell<Tunnel>>,
    directory: SocketDirectory,
}

fn spawn(endpoint: &str, directory: &SocketDirectory, generation: u32) -> io::Result<Tunnel> {
    let socket = directory.0.join(format!("socks-{generation}"));
    let child = ssh::dynamic_proxy(endpoint, &socket, &std::env::current_exe()?)?;
    Ok(Tunnel { child, socket })
}

/// Connect to the current tunnel's socket, retrying while ssh is still authenticating. Gives up when the
/// ssh child has exited, so a failed login does not spin.
fn dial(
    tunnel: Rc<RefCell<Tunnel>>,
    cancel: gio::Cancellable,
    incoming: gio::SocketConnection,
    attempt: u32,
) {
    let remote = gio::UnixSocketAddress::new(&tunnel.borrow().socket);
    let client = gio::SocketClient::new();
    client.set_enable_proxy(false);
    let again = (tunnel.clone(), cancel.clone(), incoming.clone());
    client.connect_async(&remote, Some(&cancel.clone()), move |result| match result {
        Ok(outgoing) => {
            // GLib owns both streams until copying in either direction ends.
            let incoming = incoming.upcast::<gio::IOStream>();
            let outgoing = outgoing.upcast::<gio::IOStream>();
            unsafe {
                gio::ffi::g_io_stream_splice_async(
                    incoming.to_glib_none().0,
                    outgoing.to_glib_none().0,
                    gio::ffi::G_IO_STREAM_SPLICE_CLOSE_STREAM1
                        | gio::ffi::G_IO_STREAM_SPLICE_CLOSE_STREAM2,
                    0,
                    cancel.to_glib_none().0,
                    None,
                    std::ptr::null_mut(),
                );
            }
        }
        Err(_) => {
            let (tunnel, cancel, incoming) = again;
            if attempt < DIAL_ATTEMPTS && !cancel.is_cancelled() && !tunnel.borrow().child.exited()
            {
                glib::timeout_add_local_once(DIAL_RETRY, move || {
                    dial(tunnel, cancel, incoming, attempt + 1)
                });
            }
        }
    });
}

impl WebProxy {
    pub fn start(endpoint: &str) -> io::Result<Self> {
        let runtime = glib::user_runtime_dir();
        fs::create_dir_all(&runtime)?;
        let directory = SocketDirectory(
            glib::mkdtemp(runtime.join("worminal-web-XXXXXX"))
                .ok_or_else(io::Error::last_os_error)?,
        );
        let listener = gio::SocketService::new();
        let bind = gio::InetSocketAddress::new(
            &gio::InetAddress::new_loopback(gio::SocketFamily::Ipv4),
            0,
        );
        let address = listener
            .add_address(
                &bind,
                gio::SocketType::Stream,
                gio::SocketProtocol::Tcp,
                glib::Object::NONE,
            )
            .map_err(io::Error::other)?
            .downcast::<gio::InetSocketAddress>()
            .expect("IPv4 proxy listener");
        let cancel = gio::Cancellable::new();
        let tunnel = Rc::new(RefCell::new(spawn(endpoint, &directory, 0)?));
        listener.connect_incoming(
            glib::clone!(@strong cancel, @strong tunnel => move |_, incoming, _| {
                dial(tunnel.clone(), cancel.clone(), incoming.clone(), 0);
                true
            }),
        );
        Ok(Self {
            uri: CString::new(format!("socks5://127.0.0.1:{}", address.port()))?,
            listener,
            cancel,
            endpoint: endpoint.to_string(),
            generation: 0,
            tunnel,
            directory,
        })
    }

    /// Replace the ssh connection behind the unchanged loopback port, so WebKit's proxy setting stays valid.
    /// The old connection is stopped first: pages must not reuse a half-dead tunnel for their next request.
    pub fn restart(&mut self) -> io::Result<()> {
        let next = spawn(&self.endpoint, &self.directory, self.generation + 1)?;
        self.generation += 1;
        // Dropping the old child sends SIGTERM; its spliced connections close when it exits.
        *self.tunnel.borrow_mut() = next;
        Ok(())
    }
}

impl Drop for WebProxy {
    fn drop(&mut self) {
        self.listener.stop();
        self.listener.close();
        self.cancel.cancel();
    }
}
