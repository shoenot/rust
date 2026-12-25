use core::num::niche_types::Nanoseconds;

use crate::time::{Duration, Instant};

const NANOS_PER_SEC: u64 = 1_000_000_000;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct SystemTime(Duration);

pub const UNIX_EPOCH: SystemTime = SystemTime(Duration::ZERO);

pub fn now() -> Instant {
    let ns = crate::sys::monotonic_ns();
    let secs = (ns / NANOS_PER_SEC).cast_signed();
    let nanos = Nanoseconds::new((ns % NANOS_PER_SEC) as u32).unwrap();
    Instant { secs, nanos }
}

impl SystemTime {
    pub const MAX: SystemTime = SystemTime(Duration::MAX);

    pub const MIN: SystemTime = SystemTime(Duration::ZERO);

    pub fn now() -> SystemTime {
        let (secs, nanos) = vsys::sys_get_time().unwrap_or_else(|_| vrt::abort());
        SystemTime(Duration::new(secs as u64, nanos as u32))
    }

    pub fn sub_time(&self, other: &SystemTime) -> Result<Duration, Duration> {
        self.0.checked_sub(other.0).ok_or_else(|| other.0 - self.0)
    }

    pub fn checked_add_duration(&self, other: &Duration) -> Option<SystemTime> {
        Some(SystemTime(self.0.checked_add(*other)?))
    }

    pub fn checked_sub_duration(&self, other: &Duration) -> Option<SystemTime> {
        Some(SystemTime(self.0.checked_sub(*other)?))
    }
}
