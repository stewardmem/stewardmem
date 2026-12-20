use std::ffi::{CStr, c_char, c_int};
use std::ptr::{self, NonNull};

const MAX_ANSWER_BYTES: usize = 1024 * 1024;

pub(crate) type Call =
    unsafe extern "C" fn(*const c_char, *const c_char, &mut *mut c_char) -> c_int;
pub(crate) type Free = unsafe extern "C" fn(*mut c_char);

#[derive(Clone, Copy)]
pub(crate) struct Kit {
    pub(crate) call: Call,
    pub(crate) free: Free,
}

pub(crate) const KIT: Kit = Kit {
    call: smn_call,
    free: smn_free,
};

unsafe extern "C" {
    fn smn_call(op: *const c_char, args: *const c_char, out: &mut *mut c_char) -> c_int;
    fn smn_free(answer: *mut c_char);
    pub(crate) safe fn smn_anchor();
}

struct Answer {
    text: NonNull<c_char>,
    free: Free,
}

impl Drop for Answer {
    fn drop(&mut self) {
        // SAFETY: the kit handed this pointer out in `ask` and it is given back only here.
        unsafe { (self.free)(self.text.as_ptr()) }
    }
}

pub(crate) fn ask(kit: Kit, op: &CStr, args: &CStr) -> Result<String, &'static str> {
    let mut out = ptr::null_mut();
    // SAFETY: both strings outlive the call and end in a nul, and `out` is a live pointer slot.
    unsafe { (kit.call)(op.as_ptr(), args.as_ptr(), &mut out) };
    let answer = Answer {
        text: NonNull::new(out).ok_or("native_null_out_pointer")?,
        free: kit.free,
    };
    // SAFETY: a non-null answer is one nul-terminated string, alive until `answer` drops.
    let text = unsafe { CStr::from_ptr(answer.text.as_ptr()) };
    if text.count_bytes() > MAX_ANSWER_BYTES {
        return Err("native_out_too_large");
    }
    text.to_str()
        .map(str::to_owned)
        .map_err(|_| "native_out_invalid_utf8")
}
