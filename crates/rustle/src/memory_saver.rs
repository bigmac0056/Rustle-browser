//! Background renderer budget per macOS window. Native and document vetoes
//! remain mandatory even when the machine is under critical pressure.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Budget {
    pressure: u32,
    sampled: Option<Instant>,
    background: usize,
}

impl Budget {
    pub fn update(&mut self, background: usize) {
        self.background = background;
        if self
            .sampled
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            self.pressure = pressure_level();
            self.sampled = Some(Instant::now());
        }
    }

    pub fn delay(&self, configured: u64, other_space: bool) -> u64 {
        // 300 was also serialized automatically for existing installations.
        let normal = if configured == 300 { 60 } else { configured };
        let limit = match self.pressure {
            4 => 2,
            2 => 5,
            _ if self.background > 4 => 10,
            _ if other_space => 15,
            _ => normal,
        };
        normal.min(limit)
    }
}

#[allow(unsafe_code)]
fn pressure_level() -> u32 {
    use std::ffi::{c_char, c_int, c_void};
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            old: *mut c_void,
            size: *mut usize,
            new: *mut c_void,
            len: usize,
        ) -> c_int;
    }
    let mut value = 0u32;
    let mut size = size_of::<u32>();
    // SAFETY: read-only Darwin sysctl into a sized local integer. No writes
    // to system settings. Unknown levels and unavailable keys use normal policy.
    let result = unsafe {
        sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result == 0 && size == size_of::<u32>() {
        value
    } else {
        0
    }
}

#[test]
fn budget_respects_disabled_and_shorter_timers() {
    let mut b = Budget::default();
    assert_eq!(b.delay(300, false), 60);
    assert_eq!(b.delay(300, true), 15);
    b.background = 4;
    assert_eq!(b.delay(60, false), 60);
    b.background = 5;
    assert_eq!(b.delay(60, false), 10);
    b.pressure = 2;
    assert_eq!(b.delay(60, false), 5);
    b.pressure = 4;
    assert_eq!(b.delay(300, true), 2);
    assert_eq!(b.delay(0, false), 0);
    assert_eq!(b.delay(1, false), 1);
}
