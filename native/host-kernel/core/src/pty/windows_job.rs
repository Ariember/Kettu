// Adapted from Pinara (https://github.com/Ariember/Pinara)
// Original file: crates/pinara-engine/src/platform/windows/mod.rs
// Copyright (c) Ariember <zzzfraternity@gmail.com>
// SPDX-License-Identifier: GPL-3.0-only
//
// Modified for Kettu: extracted WindowsJobGroup for ConPTY and managed child process cleanup.

use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr::null;

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};

/// RAII wrapper around a Windows Job Object configured with `KILL_ON_JOB_CLOSE`.
///
/// Any child process assigned while suspended will place all of its own children
/// into the same Job Object, preventing grandchild escape on terminate or host exit.
pub struct WindowsJobGroup {
    handle: OwnedHandle,
}

impl WindowsJobGroup {
    #[cfg(feature = "tokio-process")]
    pub fn for_child(child: &mut tokio::process::Child) -> io::Result<Option<Self>> {
        let job = Self::create()?;
        let handle = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("Missing child process handle"))?;
        match job.assign_process(handle) {
            Ok(()) => Ok(Some(job)),
            // Short commands can exit before the host has assigned them.
            Err(_) if child.try_wait()?.is_some() => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub(crate) fn create() -> io::Result<Self> {
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }

        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        let ok = unsafe {
            SetInformationJobObject(
                handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }

        Ok(Self { handle })
    }

    pub(crate) fn assign_process(&self, process_handle: RawHandle) -> io::Result<()> {
        let ok = unsafe { AssignProcessToJobObject(self.handle.as_raw_handle(), process_handle) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn has_children(&self) -> bool {
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject,
        };
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { zeroed() };
        let ok = unsafe {
            QueryInformationJobObject(
                self.handle.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        ok != 0 && info.ActiveProcesses > 1
    }

    pub fn terminate(&self) -> io::Result<()> {
        let ok = unsafe { TerminateJobObject(self.handle.as_raw_handle(), 1) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
