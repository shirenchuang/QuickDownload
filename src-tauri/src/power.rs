use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RequestStatus {
    Active,
    Unavailable,
}

#[derive(Default)]
pub(crate) struct SleepRequest {
    assertion: Option<platform::Assertion>,
    refused: bool,
}

impl SleepRequest {
    pub fn status(&self) -> Option<RequestStatus> {
        if self.assertion.is_some() {
            Some(RequestStatus::Active)
        } else if self.refused {
            Some(RequestStatus::Unavailable)
        } else {
            None
        }
    }

    pub fn update(&mut self, needed: bool) -> bool {
        let previous = self.status();
        if !needed {
            self.assertion = None;
            self.refused = false;
        } else if previous.is_none() {
            match platform::Assertion::acquire() {
                Ok(assertion) => self.assertion = Some(assertion),
                Err(error) => {
                    self.refused = true;
                    eprintln!("无法请求暂缓自动休眠。{error}");
                }
            }
        }
        self.status() != previous
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::{
        ffi::{c_char, c_void, CStr},
        io, ptr,
    };

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            allocator: *const c_void,
            value: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFRelease(value: *const c_void);
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: *const c_void,
            level: u32,
            name: *const c_void,
            id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }

    struct SystemString(*const c_void);

    impl SystemString {
        fn new(value: &CStr) -> io::Result<Self> {
            const UTF8: u32 = 0x0800_0100;
            // The default allocator takes a copy of the NUL-terminated UTF-8 text.
            let value = unsafe { CFStringCreateWithCString(ptr::null(), value.as_ptr(), UTF8) };
            if value.is_null() {
                return Err(io::Error::other("无法创建电源请求名称"));
            }
            Ok(Self(value))
        }
    }

    impl Drop for SystemString {
        fn drop(&mut self) {
            // This wrapper holds one non-null reference created by CoreFoundation.
            unsafe { CFRelease(self.0) };
        }
    }

    pub(super) struct Assertion(u32);

    impl Assertion {
        pub fn acquire() -> io::Result<Self> {
            const LEVEL_ON: u32 = 255;
            let kind = SystemString::new(c"PreventUserIdleSystemSleep")?;
            let name = SystemString::new(c"QuickDownload 正在处理下载任务")?;
            let mut id = 0;
            // Both strings and the output slot outlive the synchronous API call.
            let status = unsafe { IOPMAssertionCreateWithName(kind.0, LEVEL_ON, name.0, &mut id) };
            if status != 0 {
                return Err(io::Error::other(format!("IOKit 0x{:08x}", status as u32)));
            }
            Ok(Self(id))
        }
    }

    impl Drop for Assertion {
        fn drop(&mut self) {
            // A successful creation returns an assertion owned by this process.
            unsafe { IOPMAssertionRelease(self.0) };
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::{
        io,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{
            Power::{
                PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
            },
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
    };

    pub(super) struct Assertion(OwnedHandle);

    impl Assertion {
        pub fn acquire() -> io::Result<Self> {
            const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;
            let mut reason: Vec<_> = "QuickDownload 正在处理下载任务\0".encode_utf16().collect();
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: reason.as_mut_ptr(),
                },
            };
            // The context and its NUL-terminated string are valid for this call.
            let handle = unsafe { PowerCreateRequest(&context) };
            if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            // Creation transfers ownership of a valid, closeable handle to the caller.
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            if unsafe { PowerSetRequest(handle.as_raw_handle(), PowerRequestSystemRequired) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(handle))
        }
    }

    impl Drop for Assertion {
        fn drop(&mut self) {
            // There is one request for this handle, which closes after clearing it.
            unsafe { PowerClearRequest(self.0.as_raw_handle(), PowerRequestSystemRequired) };
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    pub(super) struct Assertion;

    impl Assertion {
        pub fn acquire() -> std::io::Result<Self> {
            Err(std::io::ErrorKind::Unsupported.into())
        }
    }
}
