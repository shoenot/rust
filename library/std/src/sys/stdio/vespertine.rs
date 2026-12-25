use vpacket::io::{IoError, Read as PacketRead};
use vpacket::packet::{MAX_PIPE_PACKET_CONTENT, PipelineReadError, PipelineReader};
use vrt::sink::Target;
use vrt::source::Source;
use vsys::SysError;

use crate::io;

pub const STDIN_BUF_SIZE: usize = crate::sys::io::DEFAULT_BUF_SIZE;

pub struct Stdin(Input);

enum Input {
    Unopened,
    Closed,
    Raw(Source),
    Packets(PacketSource, PipelineReader),
}

struct PacketSource(Source);

impl PacketRead for PacketSource {
    type Error = SourceError;

    fn read(&self, buf: &mut [u8]) -> Result<usize, SourceError> {
        loop {
            match self.0.read(buf) {
                // PipelineReader cannot continue after a transport error
                Err(SysError::Interrupted) => {}
                result => return result.map_err(SourceError::Os),
            }
        }
    }
}

impl From<IoError> for SourceError {
    fn from(error: IoError) -> Self {
        Self::Io(error)
    }
}

impl From<vpacket::Error> for SourceError {
    fn from(error: vpacket::Error) -> Self {
        Self::Packet(error)
    }
}

enum SourceError {
    Os(SysError),
    Io(IoError),
    Packet(vpacket::Error),
}

pub struct Stdout;
pub struct Stderr;

impl Stdin {
    pub const fn new() -> Self {
        Self(Input::Unopened)
    }
}

impl Input {
    fn open() -> Self {
        match Source::get() {
            None => Self::Closed,
            Some(source) if source.is_raw() => Self::Raw(source),
            Some(source) => {
                Self::Packets(PacketSource(source), PipelineReader::new(MAX_PIPE_PACKET_CONTENT))
            }
        }
    }
}

impl Stdout {
    pub const fn new() -> Self {
        Self
    }
}

impl Stderr {
    pub const fn new() -> Self {
        Self
    }
}

fn write(target: Target, buf: &[u8]) -> io::Result<usize> {
    target.write(buf).map_err(|e| io::Error::from_raw_os_error(e as i32))
}

impl io::Read for Stdin {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Input::Unopened = self.0 {
            self.0 = Input::open();
        }
        match &mut self.0 {
            Input::Unopened | Input::Closed => Ok(0),
            Input::Raw(source) => source.read(buf).map_err(os_error),
            Input::Packets(source, reader) => reader.read_bytes(source, buf).map_err(packet_error),
        }
    }
}

impl io::Write for Stdout {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write(Target::Sink, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl io::Write for Stderr {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        write(Target::Report, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn is_ebadf(err: &io::Error) -> bool {
    err.raw_os_error() == Some(SysError::InvalidHandle as i32)
}

pub fn panic_output() -> Option<impl io::Write> {
    Some(Stderr::new())
}

fn os_error(error: SysError) -> io::Error {
    io::Error::from_raw_os_error(error as i32)
}

fn packet_error(error: PipelineReadError<SourceError>) -> io::Error {
    match error {
        PipelineReadError::Transport(SourceError::Os(error)) => os_error(error),
        PipelineReadError::Transport(SourceError::Io(IoError::UnexpectedEof { .. })) => {
            io::ErrorKind::UnexpectedEof.into()
        }
        PipelineReadError::Transport(SourceError::Io(_)) => io::ErrorKind::InvalidData.into(),
        PipelineReadError::Transport(SourceError::Packet(error))
        | PipelineReadError::Projection(error) => {
            io::Error::new(io::ErrorKind::InvalidData, error.message)
        }
        PipelineReadError::Upstream(message) => io::Error::other(message),
        PipelineReadError::MidItem => unreachable!("byte reads can resume inside a packet"),
    }
}
