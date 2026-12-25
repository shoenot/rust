use vrt::sink::Target;
use vsys::SysError;

use crate::io;

pub const STDIN_BUF_SIZE: usize = 0;

pub struct Stdin;
pub struct Stdout;
pub struct Stderr;

impl Stdin {
    pub const fn new() -> Self {
        Self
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
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Ok(0)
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
