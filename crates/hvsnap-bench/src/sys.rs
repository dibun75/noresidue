//! The few libSystem calls the benchmarks need. Layouts follow the SDK headers
//! `mach/task_info.h`, `mach/time_value.h` and `pthread/qos.h`.

const MACH_TASK_BASIC_INFO: u32 = 20;
const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;

/// `task_info.h` declares this under `#pragma pack(4)`.
#[repr(C, packed(4))]
#[derive(Default)]
struct MachTaskBasicInfo {
    virtual_size: u64,
    resident_size: u64,
    resident_size_max: u64,
    user_time: [i32; 2],
    system_time: [i32; 2],
    policy: i32,
    suspend_count: i32,
}

extern "C" {
    static mach_task_self_: u32;
    fn task_info(task: u32, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
    fn getloadavg(loads: *mut f64, n: i32) -> i32;
}

#[derive(Debug, Clone, Copy)]
pub struct Rss {
    pub current: u64,
    /// High-water mark of the whole process so far.
    pub peak: u64,
}

pub fn rss() -> crate::Result<Rss> {
    let mut info = MachTaskBasicInfo::default();
    let mut count = (size_of::<MachTaskBasicInfo>() / size_of::<i32>()) as u32;
    // SAFETY: `info` has room for `count` integers.
    let ret = unsafe {
        task_info(mach_task_self_, MACH_TASK_BASIC_INFO, (&raw mut info).cast(), &mut count)
    };
    if ret != 0 {
        return Err(format!("task_info failed: {ret}").into());
    }
    Ok(Rss { current: info.resident_size, peak: info.resident_size_max })
}

/// Asks the scheduler to prefer performance cores for the measuring thread, so
/// that a migration to an efficiency core is less likely to split a distribution.
pub fn raise_qos() -> bool {
    // SAFETY: only changes the calling thread's scheduling class.
    unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) == 0 }
}

pub fn load_average() -> Option<f64> {
    let mut loads = [0.0];
    // SAFETY: room for the one value requested.
    (unsafe { getloadavg(loads.as_mut_ptr(), 1) } == 1).then(|| loads[0])
}
