use vespertine_base::Error as NativeError;
use vespertine_base::net::protocol::region;
use vespertine_base::net::{Access, Session, TcpStream as Stream};
use vsys::{NO_DEADLINE, SysError};

#[path = "unsupported.rs"]
mod unsupported_net;
pub use unsupported_net::UdpSocket;

use super::each_addr;
use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::net::{IpAddr, Shutdown, SocketAddr, ToSocketAddrs};
use crate::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use crate::sync::nonpoison::Mutex;
use crate::sync::{Arc, Weak};
use crate::sys::{base, deadline_after, native_error, unsupported};
use crate::time::Duration;
use crate::vec;

const MAX_CONNECTIONS: usize = 64;

/// shared by every stream in the process, and closed with the last of them
static SESSION: Mutex<Weak<Session>> = Mutex::new(Weak::new());

pub struct TcpStream {
    stream: Stream,
    settings: Arc<Settings>,
}

/// what duplicates of a stream share, besides the connection
#[derive(Default)]
struct Settings {
    read_timeout: Timeout,
    write_timeout: Timeout,
    nonblocking: AtomicBool,
}

/// in nanoseconds, 0 for none
#[derive(Default)]
struct Timeout(AtomicU64);

pub struct LookupHost {
    addresses: vec::IntoIter<IpAddr>,
    port: u16,
}

impl Timeout {
    fn set(&self, timeout: Option<Duration>) -> io::Result<()> {
        let ns = match timeout {
            Some(Duration::ZERO) => return Err(io::Error::ZERO_TIMEOUT),
            Some(timeout) => u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX),
            None => 0,
        };
        self.0.store(ns, Ordering::Relaxed);
        Ok(())
    }

    fn get(&self) -> Option<Duration> {
        match self.0.load(Ordering::Relaxed) {
            0 => None,
            ns => Some(Duration::from_nanos(ns)),
        }
    }

    fn deadline(&self) -> u64 {
        self.get().map_or(NO_DEADLINE as u64, deadline_after)
    }
}

/// for errors from reaching the service. it's missing from the view of a process without network access
fn service_error(error: NativeError) -> io::Error {
    match error {
        NativeError::Sys(SysError::NotFound | SysError::BrokenPipe) => {
            io::const_error!(io::ErrorKind::NetworkDown, "the network service is not available")
        }
        error => native_error(error),
    }
}

fn session() -> io::Result<Arc<Session>> {
    let mut shared = SESSION.lock();
    if let Some(session) = shared.upgrade().filter(|session| session.is_alive()) {
        return Ok(session);
    }

    // SAFETY: vrt sets the package before main, and it lives as long as the process
    let Some(pkg) = (unsafe { vrt::get_init_pkg().as_ref() }) else { return unsupported() };
    let access =
        Access { base: base(), memory_pool: pkg.memory_pool_handle, process: pkg.self_handle };
    let session = Session::connect(access, MAX_CONNECTIONS * region::LEN).map_err(service_error)?;
    *shared = Arc::downgrade(&session);
    Ok(session)
}

fn open(addr: &SocketAddr, deadline: u64) -> io::Result<TcpStream> {
    let IpAddr::V4(ip) = addr.ip().to_canonical() else {
        return Err(io::const_error!(
            io::ErrorKind::NetworkUnreachable,
            "IPv6 connections are not supported yet",
        ));
    };
    let stream = Stream::open(&session()?, &ip.to_string(), addr.port(), deadline)
        .map_err(native_error)?;
    Ok(TcpStream { stream, settings: Arc::default() })
}

impl TcpStream {
    pub fn connect<A: ToSocketAddrs>(addr: A) -> io::Result<TcpStream> {
        each_addr(addr, |addr| open(addr, NO_DEADLINE as u64))
    }

    pub fn connect_timeout(addr: &SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        if timeout.is_zero() {
            return Err(io::Error::ZERO_TIMEOUT);
        }
        open(addr, deadline_after(timeout))
    }

    fn nonblocking(&self) -> bool {
        self.settings.nonblocking.load(Ordering::Relaxed)
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.settings.read_timeout.set(timeout)
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.settings.write_timeout.set(timeout)
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(self.settings.read_timeout.get())
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(self.settings.write_timeout.get())
    }

    pub fn peek(&self, buf: &mut [u8]) -> io::Result<usize> {
        if self.nonblocking() {
            self.stream.try_peek(buf)
        } else {
            self.stream.peek_until(buf, self.settings.read_timeout.deadline())
        }
        .map_err(native_error)
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        if self.nonblocking() {
            self.stream.try_read(buf)
        } else {
            self.stream.read_until(buf, self.settings.read_timeout.deadline())
        }
        .map_err(native_error)
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        io::default_read_buf(|buf| self.read(buf), cursor)
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        io::default_read_vectored(|buf| self.read(buf), bufs)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        if self.nonblocking() {
            self.stream.try_write(buf)
        } else {
            self.stream.write_until(buf, self.settings.write_timeout.deadline())
        }
        .map_err(native_error)
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        io::default_write_vectored(|buf| self.write(buf), bufs)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.stream.peer_addr())
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.stream.local_addr())
    }

    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        if matches!(how, Shutdown::Read | Shutdown::Both) {
            self.stream.close_read().map_err(native_error)?;
        }
        if matches!(how, Shutdown::Write | Shutdown::Both) {
            self.stream.finish().map_err(native_error)?;
        }
        Ok(())
    }

    pub fn duplicate(&self) -> io::Result<TcpStream> {
        Ok(TcpStream { stream: self.stream.clone(), settings: Arc::clone(&self.settings) })
    }

    /// vnet always keeps sending in the background after a close
    pub fn set_linger(&self, linger: Option<Duration>) -> io::Result<()> {
        if linger.is_some() { unsupported() } else { Ok(()) }
    }

    pub fn linger(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn set_keepalive(&self, keepalive: bool) -> io::Result<()> {
        self.stream.set_keep_alive(keepalive).map_err(native_error)
    }

    pub fn keepalive(&self) -> io::Result<bool> {
        Ok(self.stream.keep_alive())
    }

    pub fn set_nodelay(&self, nodelay: bool) -> io::Result<()> {
        self.stream.set_no_delay(nodelay).map_err(native_error)
    }

    pub fn nodelay(&self) -> io::Result<bool> {
        Ok(self.stream.no_delay())
    }

    pub fn set_ttl(&self, ttl: u32) -> io::Result<()> {
        match u8::try_from(ttl) {
            Ok(ttl @ 1..) => self.stream.set_ttl(ttl).map_err(native_error),
            _ => Err(io::const_error!(io::ErrorKind::InvalidInput, "a TTL is between 1 and 255")),
        }
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(self.stream.ttl().into())
    }

    pub fn set_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        unsupported()
    }

    pub fn hop_limit_v6(&self) -> io::Result<u8> {
        unsupported()
    }

    /// a broken connection stays broken, so unlike on Unix this doesn't clear the error
    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(self.stream.failure().map(native_error))
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.settings.nonblocking.store(nonblocking, Ordering::Relaxed);
        Ok(())
    }
}

impl fmt::Debug for TcpStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpStream")
            .field("addr", &self.stream.local_addr())
            .field("peer", &self.stream.peer_addr())
            .finish()
    }
}

impl Iterator for LookupHost {
    type Item = SocketAddr;

    fn next(&mut self) -> Option<SocketAddr> {
        self.addresses.next().map(|address| SocketAddr::new(address, self.port))
    }
}

pub fn lookup_host(host: &str, port: u16) -> io::Result<LookupHost> {
    let addresses = vespertine_base::net::lookup(base(), host).map_err(service_error)?;
    Ok(LookupHost { addresses: addresses.into_iter(), port })
}

pub struct TcpListener(!);

impl TcpListener {
    pub fn bind<A: ToSocketAddrs>(_: A) -> io::Result<TcpListener> {
        unsupported()
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        self.0
    }

    pub fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        self.0
    }

    pub fn duplicate(&self) -> io::Result<TcpListener> {
        self.0
    }

    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        self.0
    }

    pub fn ttl(&self) -> io::Result<u32> {
        self.0
    }

    pub fn set_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        self.0
    }

    pub fn hop_limit_v6(&self) -> io::Result<u8> {
        self.0
    }

    pub fn set_only_v6(&self, _: bool) -> io::Result<()> {
        self.0
    }

    pub fn only_v6(&self) -> io::Result<bool> {
        self.0
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        self.0
    }

    pub fn set_nonblocking(&self, _: bool) -> io::Result<()> {
        self.0
    }
}

impl fmt::Debug for TcpListener {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
    }
}
