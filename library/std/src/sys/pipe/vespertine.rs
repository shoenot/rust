use vespertine_abi::HandleID;
use vespertine_abi::packet::KIND_BYTES;
use vespertine_base::{Error, Socket};
use vpacket::io::Read;
use vpacket::packet::{MAX_PIPE_PACKET_CONTENT, PacketRef, PipelineReadError, PipelineReader};
use vsys::SysError;

use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::sync::Arc;
use crate::sync::nonpoison::Mutex;
use crate::sys::native_error;

pub(crate) struct Pipe {
    socket: Socket,
    reader: Option<Arc<Mutex<PipelineReader>>>,
}

pub(crate) fn pipe() -> io::Result<(Pipe, Pipe)> {
    let (source, sink) = Socket::new_packet_pipe().map_err(native_error)?;
    let reader = PipelineReader::new(MAX_PIPE_PACKET_CONTENT);
    Ok((
        Pipe {
            socket: source,
            reader: Some(Arc::new(Mutex::new(reader))),
        },
        Pipe {
            socket: sink,
            reader: None,
        },
    ))
}

struct Input<'a>(&'a Socket);

impl Read for Input<'_> {
    type Error = Error;

    fn read(&self, buf: &mut [u8]) -> Result<usize, Error> {
        loop {
            match self.0.read(buf) {
                Err(Error::Sys(SysError::Interrupted)) => continue,
                result => return result,
            }
        }
    }
}

impl Pipe {
    pub(crate) fn handle(&self) -> HandleID {
        self.socket.handle()
    }

    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        let handle = vsys::sys_duplicate_same(self.handle()).map_err(crate::sys::os_error)?;
        Ok(Self {
            socket: Socket::from_handle(handle),
            reader: self.reader.clone(),
        })
    }

    pub(crate) fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let reader = self.reader.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
        reader
            .lock()
            .read_bytes(&Input(&self.socket), buf)
            .map_err(|error| match error {
                PipelineReadError::Transport(error) => native_error(error),
                PipelineReadError::Projection(error) => {
                    io::Error::new(io::ErrorKind::InvalidData, error.message)
                }
                PipelineReadError::Upstream(message) => io::Error::other(message),
                PipelineReadError::MidItem => io::ErrorKind::InvalidData.into(),
            })
    }

    pub(crate) fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        io::default_read_buf(|buf| self.read(buf), cursor)
    }

    pub(crate) fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        io::default_read_vectored(|buf| self.read(buf), bufs)
    }

    pub(crate) fn is_read_vectored(&self) -> bool {
        false
    }

    pub(crate) fn read_to_end(&self, buf: &mut Vec<u8>) -> io::Result<usize> {
        io::Read::read_to_end(&mut &*self, buf)
    }

    pub(crate) fn write(&self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(32 * 1024);
        self.socket
            .publish_packet(PacketRef::new(KIND_BYTES, &buf[..n]), false)
            .map_err(native_error)?;
        Ok(n)
    }

    pub(crate) fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        io::default_write_vectored(|buf| self.write(buf), bufs)
    }

    pub(crate) fn is_write_vectored(&self) -> bool {
        false
    }
}

#[unstable(feature = "vespertine_ext", issue = "none")]
impl io::Read for &Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Pipe::read(self, buf)
    }
}

impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Pipe").field(&self.handle().0).finish()
    }
}
