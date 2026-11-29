//! Thin FFI wrappers for BE burst / slot timing.
//!
//! Policy lives in `rakurai-scheduler`. Sims need `build_validator` / `local_build`.
use std::time::{Duration, Instant};

/// Per-window BCL timing snapshot filled from scheduler FFI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaderWindowTiming {
    pub start_delay: Duration,
    pub slot_extension: Duration,
}

impl LeaderWindowTiming {
    pub const ZERO: Self = Self {
        start_delay: Duration::ZERO,
        slot_extension: Duration::ZERO,
    };
}

/// Full window setup: timing, per-slot E array, and whether mid-window redecide is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaderWindowSetup {
    pub timing: LeaderWindowTiming,
    pub slot_extensions: [Duration; 4],
    pub dynamic: bool,
}

impl LeaderWindowSetup {
    pub const ZERO: Self = Self {
        timing: LeaderWindowTiming::ZERO,
        slot_extensions: [Duration::ZERO; 4],
        dynamic: false,
    };
}

#[cfg(feature = "build_validator")]
mod ffi {
    use std::time::{Duration, Instant};

    unsafe extern "C" {
        pub fn record_bundle_burst_arrival();
        /// `(start_delay, slot_extension, dynamic)` — dynamic when `rs_cfg_dd == 1`.
        #[allow(improper_ctypes)]
        pub fn init_leader_window_timing(
            window_start: Instant,
            slot_duration: Duration,
        ) -> (Duration, Duration, bool);
        #[allow(improper_ctypes)]
        pub fn decide_remaining_slot_extension(
            now: Instant,
            slot_duration: Duration,
            start_delay: Duration,
            spent_extension: Duration,
            slots_remaining: u32,
        ) -> Duration;
        #[allow(improper_ctypes)]
        pub fn current_burst_period() -> Duration;
    }
}

/// Record one primary bundle entering bundle-stage insert.
#[inline]
pub fn record_bundle_burst_arrival() {
    #[cfg(feature = "build_validator")]
    {
        // SAFETY: exported by rakurai_scheduler entrypoint from the same revision.
        unsafe { ffi::record_bundle_burst_arrival() };
    }
}

/// Init D/E for a leader window (`rs_cfg_dd` selects burst vs fixed sd/se).
///
/// `first_leader_slot_index` is `leader_slot_index(start_slot)` (0..4).
#[inline]
pub fn init_leader_window(
    window_start: Instant,
    slot_duration: Duration,
    first_leader_slot_index: usize,
) -> LeaderWindowSetup {
    #[cfg(feature = "build_validator")]
    {
        // SAFETY: exported by rakurai_scheduler entrypoint from the same revision.
        let (start_delay, slot_extension, dynamic) =
            unsafe { ffi::init_leader_window_timing(window_start, slot_duration) };
        let mut slot_extensions = if dynamic {
            [Duration::ZERO; 4]
        } else {
            [slot_extension; 4]
        };
        if let Some(slot_ext) = slot_extensions.get_mut(first_leader_slot_index) {
            *slot_ext = slot_extension;
        }
        return LeaderWindowSetup {
            timing: LeaderWindowTiming {
                start_delay,
                slot_extension,
            },
            slot_extensions,
            dynamic,
        };
    }
    #[cfg(not(feature = "build_validator"))]
    {
        let _ = (window_start, slot_duration, first_leader_slot_index);
        // Match non-validator fallback previously used for fixed sd/se defaults.
        let timing = LeaderWindowTiming {
            start_delay: Duration::from_millis(15),
            slot_extension: Duration::from_millis(5),
        };
        LeaderWindowSetup {
            timing,
            slot_extensions: [timing.slot_extension; 4],
            dynamic: false,
        }
    }
}

/// Recompute `E` for remaining slots after a slot boundary.
#[inline]
pub fn decide_remaining_slot_extension(
    now: Instant,
    slot_duration: Duration,
    start_delay: Duration,
    spent_extension: Duration,
    slots_remaining: u32,
) -> Duration {
    #[cfg(feature = "build_validator")]
    {
        // SAFETY: exported by rakurai_scheduler entrypoint from the same revision.
        return unsafe {
            ffi::decide_remaining_slot_extension(
                now,
                slot_duration,
                start_delay,
                spent_extension,
                slots_remaining,
            )
        };
    }
    #[cfg(not(feature = "build_validator"))]
    {
        let _ = (
            now,
            slot_duration,
            start_delay,
            spent_extension,
            slots_remaining,
        );
        Duration::ZERO
    }
}

/// Current measured burst period (for logging).
#[inline]
pub fn current_burst_period() -> Duration {
    #[cfg(feature = "build_validator")]
    {
        // SAFETY: exported by rakurai_scheduler entrypoint from the same revision.
        return unsafe { ffi::current_burst_period() };
    }
    #[cfg(not(feature = "build_validator"))]
    {
        Duration::from_millis(50)
    }
}
