use crate::sync::atomic::Atomic;
use crate::time::Duration;

use vsys::{NO_DEADLINE, SysError};

pub type Primitive = u32;
pub type Futex = Atomic<Primitive>;

pub type SmallPrimitive = Primitive;
pub type SmallFutex = Futex;

pub fn futex_wait(futex: &Futex, expected: u32, timeout: Option<Duration>) -> bool {
    let deadline = match timeout {
        None => NO_DEADLINE,
        Some(d) if d.is_zero() => 0,
        Some(d) => {
            let now = vsys::sys_get_monotonic_time().unwrap_or_else(|_| crate::process::abort());
            (now as u128 + d.as_nanos()).min((NO_DEADLINE - 1) as u128) as u64
        },
    };

    match vsys::sys_futex_wait(futex.as_ptr() as usize, expected, deadline) {
        Ok(()) => true,
        Err(SysError::TimedOut) => false,
        Err(SysError::Interrupted) => true,
        Err(_) => crate::process::abort(),
    }
}

fn wake(futex: &Futex, count: usize) -> usize {
    vsys::sys_futex_wake(futex.as_ptr() as usize, count).unwrap_or_else(|_| crate::process::abort())
}

#[inline]
pub fn futex_wake(futex: &Futex) -> bool {
    wake(futex, 1) != 0
}

#[inline]
pub fn futex_wake_all(futex: &Futex) {
    wake(futex, usize::MAX);
}
