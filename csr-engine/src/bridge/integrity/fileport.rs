use std::fs::File;
use std::os::fd::AsRawFd;

// libSystem, <sys/fileport.h> and <mach/mach_port.h>.
unsafe extern "C" {
    fn fileport_makeport(fd: libc::c_int, port: *mut libc::mach_port_t) -> libc::c_int;
    fn mach_port_deallocate(task: libc::mach_port_t, port: libc::mach_port_t) -> libc::c_int;
}

pub(crate) struct FilePort(libc::mach_port_t);

impl FilePort {
    pub(super) fn new(file: &File) -> Option<Self> {
        let mut port = 0;
        // SAFETY: file is live and port is a valid output slot. Success gives
        // this task one owned send right referencing the same open file.
        let result = unsafe { fileport_makeport(file.as_raw_fd(), &mut port) };
        (result == 0).then_some(port).map(Self)
    }
}

impl Drop for FilePort {
    fn drop(&mut self) {
        // SAFETY: this non-Clone owner releases its single send right once.
        #[allow(deprecated)] // libc exposes the system's mach_task_self macro.
        unsafe {
            mach_port_deallocate(libc::mach_task_self(), self.0);
        }
    }
}
