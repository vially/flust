use crate::FlutterEngine;
use flust_engine_sys::{FlutterPlatformMessage, FlutterPlatformMessageResponseHandle};
use std::borrow::Cow;
use std::ffi::{c_void, CStr, CString};
use std::{mem, ptr};
use tracing::{error, trace};

#[derive(Debug)]
pub struct PlatformMessageResponseHandle {
    handle: *const FlutterPlatformMessageResponseHandle,
}

unsafe impl Send for PlatformMessageResponseHandle {}

unsafe impl Sync for PlatformMessageResponseHandle {}

impl PlatformMessageResponseHandle {
    pub fn new<F>(engine: FlutterEngine, callback: F) -> Self
    where
        F: FnOnce(&[u8]) + 'static + Send,
    {
        unsafe {
            // Boxed as the trait object that `response_handle_callback`
            // takes it back as.
            let callback: ResponseType = Box::new(callback);
            let mut handle: *mut FlutterPlatformMessageResponseHandle = ptr::null_mut();
            flust_engine_sys::FlutterPlatformMessageCreateResponseHandle(
                engine.engine_ptr(),
                Some(response_handle_callback),
                Box::into_raw(Box::new(callback)) as _,
                &mut handle,
            );

            Self { handle }
        }
    }
}

type ResponseType = Box<dyn FnOnce(&[u8]) + Send>;

unsafe extern "C" fn response_handle_callback(
    data: *const u8,
    size: usize,
    user_data: *mut c_void,
) {
    trace!("response_handle_callback");
    // An empty response has no data at all.
    let message = match data.is_null() {
        true => &[],
        false => std::slice::from_raw_parts(data, size),
    };

    let user_data = user_data as *mut ResponseType;
    let user_data = Box::from_raw(user_data);
    user_data(message);
}

impl From<*const FlutterPlatformMessageResponseHandle> for PlatformMessageResponseHandle {
    fn from(val: *const FlutterPlatformMessageResponseHandle) -> Self {
        PlatformMessageResponseHandle { handle: val }
    }
}

impl From<PlatformMessageResponseHandle> for *const FlutterPlatformMessageResponseHandle {
    fn from(mut handle: PlatformMessageResponseHandle) -> Self {
        let ptr = handle.handle;
        handle.handle = ptr::null();
        ptr
    }
}

impl Drop for PlatformMessageResponseHandle {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            error!("A message response handle has been dropped without sending a response! This WILL lead to leaking memory.");
        }
    }
}

#[derive(Debug)]
pub struct PlatformMessage<'a, 'b> {
    pub channel: Cow<'a, str>,
    pub message: &'b [u8],
    pub response_handle: Option<PlatformMessageResponseHandle>,
}

impl PlatformMessage<'_, '_> {
    /// Passes the message to `send` in the form that the engine takes.
    ///
    /// The engine copies the name of the channel and the data, so both only
    /// have to live as long as `send` runs.
    pub(crate) fn with_raw<R>(self, send: impl FnOnce(&FlutterPlatformMessage) -> R) -> R {
        let channel = CString::new(&*self.channel).unwrap();
        send(&FlutterPlatformMessage {
            struct_size: mem::size_of::<FlutterPlatformMessage>(),
            channel: channel.as_ptr(),
            message: self.message.as_ptr(),
            message_size: self.message.len(),
            response_handle: self.response_handle.map_or(ptr::null(), Into::into),
        })
    }
}

impl From<FlutterPlatformMessage> for PlatformMessage<'_, '_> {
    fn from(platform_message: FlutterPlatformMessage) -> Self {
        debug_assert_eq!(
            platform_message.struct_size,
            mem::size_of::<FlutterPlatformMessage>()
        );
        unsafe {
            let channel = CStr::from_ptr(platform_message.channel).to_string_lossy();
            let message =
                std::slice::from_raw_parts(platform_message.message, platform_message.message_size);
            let response_handle = if platform_message.response_handle.is_null() {
                None
            } else {
                Some(platform_message.response_handle.into())
            };
            Self {
                channel,
                message,
                response_handle,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_raw() {
        let message = PlatformMessage {
            channel: "flutter/keyevent".into(),
            message: b"{}",
            response_handle: None,
        };

        message.with_raw(|raw| {
            let channel = unsafe { CStr::from_ptr(raw.channel) };
            assert_eq!(channel.to_str(), Ok("flutter/keyevent"));
            let data = unsafe { std::slice::from_raw_parts(raw.message, raw.message_size) };
            assert_eq!(data, b"{}");
            assert!(raw.response_handle.is_null());
        });
    }
}
