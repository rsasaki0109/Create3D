//! Create3D for web pages.
//!
//! Compiled for `wasm32-wasip1`, so that the page runs the same modeling, animation,
//! and rendering code as the command line. `site/worker.js` provides the few system
//! functions this needs, with files kept in memory.
//!
//! A page writes a JSON request and optional binary data, calls [`c3d_call`], and
//! reads back a JSON answer and binary data.

#![warn(missing_docs)]
// Exported names are what JavaScript calls; no other unsafe code is involved.
#![allow(unsafe_code)]

mod session;

use std::cell::RefCell;

pub use session::Session;

/// What goes in and out of [`c3d_call`].
#[derive(Default)]
struct Buffers {
    request: Vec<u8>,
    input: Vec<u8>,
    answer: Vec<u8>,
    output: Vec<u8>,
}

thread_local! {
    static BUFFERS: RefCell<Buffers> = RefCell::default();
    static SESSION: RefCell<Session> = RefCell::new(Session::new("/project"));
}

fn resized(buffer: &mut Vec<u8>, length: usize) -> *mut u8 {
    *buffer = vec![0; length];
    buffer.as_mut_ptr()
}

/// Make room for a request of `length` bytes and return where to write it.
#[no_mangle]
pub extern "C" fn c3d_request(length: usize) -> *mut u8 {
    BUFFERS.with_borrow_mut(|b| resized(&mut b.request, length))
}

/// Make room for `length` bytes of data that go with the request.
#[no_mangle]
pub extern "C" fn c3d_input(length: usize) -> *mut u8 {
    BUFFERS.with_borrow_mut(|b| resized(&mut b.input, length))
}

/// Handle the request. Returns 1 on success; on failure 0, and the answer says why.
#[no_mangle]
pub extern "C" fn c3d_call() -> u32 {
    BUFFERS.with_borrow_mut(|b| {
        let input = std::mem::take(&mut b.input);
        let result = SESSION.with_borrow_mut(|session| session.handle(&b.request, &input));
        let ok = result.is_ok();
        let (answer, output) = result.unwrap_or_else(|message| (message.into(), Vec::new()));
        (b.answer, b.output) = (answer.to_string().into_bytes(), output);
        u32::from(ok)
    })
}

/// Where the JSON answer starts.
#[no_mangle]
pub extern "C" fn c3d_answer() -> *const u8 {
    BUFFERS.with_borrow(|b| b.answer.as_ptr())
}

/// Length of the answer in bytes.
#[no_mangle]
pub extern "C" fn c3d_answer_length() -> usize {
    BUFFERS.with_borrow(|b| b.answer.len())
}

/// Where the binary data of the answer starts.
#[no_mangle]
pub extern "C" fn c3d_output() -> *const u8 {
    BUFFERS.with_borrow(|b| b.output.as_ptr())
}

/// Length of the binary data in bytes.
#[no_mangle]
pub extern "C" fn c3d_output_length() -> usize {
    BUFFERS.with_borrow(|b| b.output.len())
}
