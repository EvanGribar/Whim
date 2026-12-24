//! The HTTP agent, with sockets that a cancelled request lets go of.
//!
//! A blocking socket read cannot be interrupted portably: shutting the socket
//! down from another thread does not wake it on Windows. So the socket is
//! non-blocking and the waiting happens here, in short slices, with the current
//! thread's cancel flag checked between them. A request made under
//! [`cancel_on`] fails within [`SLICE`] of the flag being set, and dropping its
//! connection closes the socket.
//!
//! The flag belongs to the thread, not the connection, so pooled connections
//! are reused as usual. Name resolution and the TCP connect itself still block
//! for up to the connect timeout.

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout,
    RustlsConnector, TcpConnector, Transport,
};

/// Longest wait on a socket between two looks at the cancel flag.
const SLICE: Duration = Duration::from_millis(25);

thread_local! {
    static CANCEL: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Ties this thread's HTTP I/O to `flag`. For a worker thread that makes one
/// request and ends.
pub(crate) fn cancel_on(flag: Arc<AtomicBool>) {
    CANCEL.with(|c| *c.borrow_mut() = Some(flag));
}

fn check_cancelled() -> Result<(), ureq::Error> {
    let cancelled = CANCEL.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst))
    });
    if cancelled {
        // Not `Interrupted`, which callers of `read` retry.
        return Err(ureq::Error::Io(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "request cancelled",
        )));
    }
    Ok(())
}

/// An agent like `ureq`'s default (CONNECT proxy, TCP, TLS) on these sockets.
pub(crate) fn agent(config: Config) -> ureq::Agent {
    let connector =
        ().chain(ConnectProxyConnector::default())
            .chain(CancellableConnector::default())
            .chain(RustlsConnector::default());
    ureq::Agent::with_parts(config, connector, DefaultResolver::default())
}

/// Lets `ureq` open the connection, then takes the socket over.
#[derive(Debug, Default)]
struct CancellableConnector(TcpConnector);

impl<In: Transport> Connector<In> for CancellableConnector {
    type Out = Either<In, CancellableTcp>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        if let Some(transport) = chained {
            return Ok(Some(Either::A(transport)));
        }
        check_cancelled()?;
        let mut last = None;
        for addr in &details.addrs {
            let connected = match details.timeout.not_zero() {
                Some(t) => TcpStream::connect_timeout(addr, *t),
                None => TcpStream::connect(addr),
            };
            match connected {
                Ok(stream) => {
                    check_cancelled()?;
                    if details.config.no_delay() {
                        stream.set_nodelay(true)?;
                    }
                    stream.set_nonblocking(true)?;
                    let buffers = LazyBuffers::new(
                        details.config.input_buffer_size(),
                        details.config.output_buffer_size(),
                    );
                    return Ok(Some(Either::B(CancellableTcp { stream, buffers })));
                }
                Err(e) => last = Some(e),
            }
        }
        Err(match last {
            Some(e) if e.kind() == io::ErrorKind::TimedOut => {
                ureq::Error::Timeout(ureq::Timeout::Connect)
            }
            Some(e) => e.into(),
            None => ureq::Error::ConnectionFailed,
        })
    }
}

struct CancellableTcp {
    stream: TcpStream,
    buffers: LazyBuffers,
}

impl std::fmt::Debug for CancellableTcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancellableTcp")
            .field("addr", &self.stream.peer_addr().ok())
            .finish()
    }
}

/// Runs one non-blocking socket operation, waiting until it can make progress,
/// `timeout` passes or the request is cancelled.
fn drive(
    stream: &TcpStream,
    timeout: NextTimeout,
    write: bool,
    mut op: impl FnMut(&TcpStream) -> io::Result<usize>,
) -> Result<usize, ureq::Error> {
    let started = Instant::now();
    let budget = timeout.not_zero().map(|t| *t);
    loop {
        check_cancelled()?;
        match op(stream) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        let left = budget.map_or(SLICE, |b| b.saturating_sub(started.elapsed()));
        if left.is_zero() {
            return Err(ureq::Error::Timeout(timeout.reason));
        }
        wait(stream, write, left.min(SLICE))?;
    }
}

/// Returns when the socket is ready, `limit` has passed, or a signal arrived.
#[cfg(unix)]
fn wait(stream: &TcpStream, write: bool, limit: Duration) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut fd = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: if write { libc::POLLOUT } else { libc::POLLIN },
        revents: 0,
    };
    let ms = limit.as_millis().max(1) as libc::c_int;
    // SAFETY: `fd` is one valid pollfd for a socket that `stream` keeps open.
    if unsafe { libc::poll(&mut fd, 1, ms) } < 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn wait(stream: &TcpStream, write: bool, limit: Duration) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        POLLRDNORM, POLLWRNORM, SOCKET, SOCKET_ERROR, WSAPOLLFD, WSAPoll,
    };
    let mut fd = WSAPOLLFD {
        fd: stream.as_raw_socket() as SOCKET,
        events: if write { POLLWRNORM } else { POLLRDNORM },
        revents: 0,
    };
    let ms = limit.as_millis().max(1) as i32;
    // SAFETY: `fd` is one valid WSAPOLLFD for a socket that `stream` keeps open.
    if unsafe { WSAPoll(&mut fd, 1, ms) } == SOCKET_ERROR {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Transport for CancellableTcp {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        let timeout = timeout.for_write();
        let mut output = &self.buffers.output()[..amount];
        while !output.is_empty() {
            // The timeout applies to each write, as with a blocking socket.
            let n = drive(&self.stream, timeout, true, |mut s| s.write(output))?;
            if n == 0 {
                return Err(io::Error::from(io::ErrorKind::WriteZero).into());
            }
            output = &output[n..];
        }
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let input = self.buffers.input_append_buf();
        let n = drive(&self.stream, timeout.for_read(), false, |mut s| {
            s.read(input)
        })?;
        self.buffers.input_appended(n);
        Ok(n > 0)
    }

    /// An idle pooled connection is usable while there is nothing to read.
    fn is_open(&mut self) -> bool {
        let mut byte = [0];
        matches!((&self.stream).read(&mut byte), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
    }
}
