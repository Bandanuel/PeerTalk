#![cfg(target_os = "android")]
// JNI is the mobile entry point. Transport, authentication, contacts,
// conferences, file format and call state are shared with the desktop.
#![allow(dead_code)]
include!("core_modules.rs");
#[path = "platform/android.rs"]
mod android;
mod mobile;
