//! The system clock in the device's own time zone, on Apple systems: a
//! connection's day ([`crate::connections::usage`]) is the device's local
//! day. The iPhone, the iPad and the Mac hosts all use it.

use crate::connections::LocalClock;
use crate::{Clock, SystemClock};

/// The system clock, in the device's time zone.
#[derive(Debug, Clone, Copy, Default)]
pub struct DeviceClock;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    // CFTimeZone.h.
    fn CFTimeZoneResetSystem();
    fn CFTimeZoneCopySystem() -> *const std::ffi::c_void;
    fn CFTimeZoneGetSecondsFromGMT(zone: *const std::ffi::c_void, at: f64) -> f64;
    // CFBase.h.
    fn CFRelease(object: *const std::ffi::c_void);
}

/// Seconds from the Unix epoch to the Core Foundation one (2001-01-01).
const CF_EPOCH_S: f64 = 978_307_200.0;

impl Clock for DeviceClock {
    fn now_ms(&self) -> u64 {
        SystemClock.now_ms()
    }
}

impl LocalClock for DeviceClock {
    fn utc_offset_s(&self, at_ms: u64) -> i32 {
        // Each time from the system, so a zone the person changed, or one
        // the device moved into, counts at once.
        // SAFETY: plain Core Foundation calls; the zone copied is released
        // once, and a null one is never used.
        unsafe {
            CFTimeZoneResetSystem();
            let zone = CFTimeZoneCopySystem();
            if zone.is_null() {
                return 0;
            }
            let at = at_ms as f64 / 1000.0 - CF_EPOCH_S;
            let offset = CFTimeZoneGetSecondsFromGMT(zone, at);
            CFRelease(zone);
            offset as i32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_clock_reads_the_system_time_and_a_real_zone() {
        let before = SystemClock.now_ms();
        let now = DeviceClock.now_ms();
        assert!(now >= before && now - before < 60_000);
        // Every zone on Earth is within 14 hours of UTC, in whole minutes.
        let offset = DeviceClock.utc_offset_s(now);
        assert!(offset.abs() <= 14 * 3600, "{offset}");
        assert_eq!(offset % 60, 0, "{offset}");
    }
}
