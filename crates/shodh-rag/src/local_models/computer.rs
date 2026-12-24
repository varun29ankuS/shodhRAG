//! This computer's memory, graphics card and free disk space.

use std::path::Path;

use super::catalog::Computer;

/// What this computer has. `None` when its memory cannot be read.
pub fn detect() -> Option<Computer> {
    Some(Computer {
        memory_bytes: memory_bytes()?,
        graphics_memory_bytes: crate::compute::provider::largest_card_memory(),
        unified_memory: cfg!(all(target_os = "macos", target_arch = "aarch64")),
    })
}

/// Bytes this user can still write on the disk that holds `path` (its nearest
/// existing parent, when `path` itself does not exist yet).
pub fn free_space(path: &Path) -> std::io::Result<u64> {
    let mut existing = path;
    while !existing.exists() {
        existing = existing.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "no folder of the path exists")
        })?;
    }
    platform::free_space(existing)
}

/// Whether the computer slows itself down to spare its battery: nothing measured now
/// holds later.
pub fn saves_battery() -> bool {
    platform::saves_battery()
}

fn memory_bytes() -> Option<u64> {
    platform::memory_bytes().filter(|bytes| *bytes > 0)
}

#[cfg(windows)]
mod platform {
    use std::path::Path;

    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    pub fn saves_battery() -> bool {
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: `status` is writable.
        let read = unsafe { GetSystemPowerStatus(&mut status) };
        // Battery saver: 1 while it is on.
        read.is_ok() && status.SystemStatusFlag == 1
    }

    pub fn memory_bytes() -> Option<u64> {
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `status` is writable and says its own length, as the call asks.
        unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
        Some(status.ullTotalPhys)
    }

    pub fn free_space(path: &Path) -> std::io::Result<u64> {
        let mut free = 0u64;
        // SAFETY: a NUL-terminated path and one writable number; the other two
        // results are optional.
        unsafe {
            GetDiskFreeSpaceExW(
                &HSTRING::from(path.as_os_str()),
                Some(&mut free),
                None,
                None,
            )
        }
        .map_err(std::io::Error::other)?;
        Ok(free)
    }
}

#[cfg(unix)]
mod platform {
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    /// The power mode of Linux desktops; a Mac's models always run on its graphics.
    pub fn saves_battery() -> bool {
        std::fs::read_to_string("/sys/firmware/acpi/platform_profile")
            .is_ok_and(|profile| profile.trim() == "low-power")
    }

    pub fn memory_bytes() -> Option<u64> {
        // SAFETY: reads two constants of the running system.
        let (pages, page) = unsafe {
            (
                libc::sysconf(libc::_SC_PHYS_PAGES),
                libc::sysconf(libc::_SC_PAGESIZE),
            )
        };
        u64::try_from(pages)
            .ok()?
            .checked_mul(u64::try_from(page).ok()?)
    }

    #[allow(clippy::unnecessary_cast)] // the fields' types differ between systems
    pub fn free_space(path: &Path) -> std::io::Result<u64> {
        let path = std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
        // SAFETY: a NUL-terminated path and a writable `statvfs`.
        if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: filled by the successful call above.
        let stats = unsafe { stats.assume_init() };
        Ok((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computers_memory_and_disk_are_read() {
        let computer = detect().expect("memory");
        assert!(computer.memory_bytes > 1024 * 1024 * 1024, "{computer:?}");
        let dir = tempfile::tempdir().unwrap();
        let free = free_space(dir.path()).unwrap();
        assert!(free > 0);
        // A folder that will only be made by the download.
        assert!(free_space(&dir.path().join("not/yet/there")).unwrap() > 0);
    }
}
