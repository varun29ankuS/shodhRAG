//! A job object that kills its processes when its handle is closed: when
//! the app exits, crashes or is killed, its children (the OCR process, the
//! built-in model's server) go with it.

use anyhow::{bail, Result};
use std::os::windows::io::AsRawHandle;

type Handle = isize;

const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;

#[repr(C)]
#[derive(Default)]
struct BasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default)]
struct ExtendedLimitInformation {
    basic: BasicLimitInformation,
    io: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(attributes: *const core::ffi::c_void, name: *const u16) -> Handle;
    fn SetInformationJobObject(
        job: Handle,
        class: i32,
        info: *const core::ffi::c_void,
        length: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
}

pub struct KillOnClose(Handle);

// SAFETY: a job handle may be used and closed from any thread.
unsafe impl Send for KillOnClose {}

impl KillOnClose {
    /// A job that kills its processes when closed and, with `memory_limit`,
    /// ends a process that commits more memory than that.
    pub fn with_memory_limit(memory_limit: Option<usize>) -> Result<Self> {
        const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0100;
        // SAFETY: no security attributes and no name: an anonymous job.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle == 0 {
            bail!(
                "CreateJobObject failed: {}",
                std::io::Error::last_os_error()
            );
        }
        let job = Self(handle);
        let info = ExtendedLimitInformation {
            basic: BasicLimitInformation {
                limit_flags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | if memory_limit.is_some() {
                        JOB_OBJECT_LIMIT_PROCESS_MEMORY
                    } else {
                        0
                    },
                ..Default::default()
            },
            process_memory_limit: memory_limit.unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `info` is a JOBOBJECT_EXTENDED_LIMIT_INFORMATION of the
        // length passed, alive for the call.
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                (&info as *const ExtendedLimitInformation).cast(),
                std::mem::size_of::<ExtendedLimitInformation>() as u32,
            )
        };
        if ok == 0 {
            bail!(
                "SetInformationJobObject failed: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(job)
    }

    pub fn assign(&self, child: &std::process::Child) -> Result<()> {
        // SAFETY: both handles are valid for the call.
        let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as Handle) };
        if ok == 0 {
            bail!(
                "AssignProcessToJobObject failed: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(())
    }
}

impl Drop for KillOnClose {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed once; closing it kills
        // the processes still in the job.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_job_limit_structure_has_the_windows_layout() {
        // JOBOBJECT_EXTENDED_LIMIT_INFORMATION is 144 bytes on 64-bit Windows.
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<super::ExtendedLimitInformation>(), 144);
    }
}
