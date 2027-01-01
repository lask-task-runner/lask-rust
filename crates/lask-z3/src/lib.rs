//! The part of Z3 that Lask calls. Only its text interface is used: a
//! context evaluates commands of SMT-LIB 2 and answers in text. This is
//! the only crate with code of Z3 behind it.

use std::ffi::{CStr, CString, c_char, c_uint, c_void};
use std::ptr::NonNull;

// The signatures are those of z3_api.h. A context and a configuration
// are opaque here.
unsafe extern "C" {
    fn Z3_mk_config() -> *mut c_void;
    fn Z3_del_config(config: *mut c_void);
    fn Z3_set_param_value(config: *mut c_void, name: *const c_char, value: *const c_char);
    fn Z3_mk_context(config: *mut c_void) -> *mut c_void;
    fn Z3_del_context(context: *mut c_void);
    fn Z3_set_error_handler(
        context: *mut c_void,
        handler: Option<unsafe extern "C" fn(*mut c_void, c_uint)>,
    );
    fn Z3_get_error_code(context: *mut c_void) -> c_uint;
    fn Z3_eval_smtlib2_string(context: *mut c_void, script: *const c_char) -> *const c_char;
    fn Z3_get_version(
        major: *mut c_uint,
        minor: *mut c_uint,
        build: *mut c_uint,
        revision: *mut c_uint,
    );
}

/// The state of Z3 that commands are evaluated in. One context never
/// sees what another was told.
pub struct Context(NonNull<c_void>);

impl Context {
    /// A context that gives models.
    ///
    /// # Panics
    /// When Z3 cannot allocate one.
    pub fn new() -> Context {
        // SAFETY: the configuration is used only between its creation
        // and its deletion, and the strings are literals that end in
        // NUL. Without a handler, an error is recorded in the context
        // rather than ending the process.
        unsafe {
            let config = Z3_mk_config();
            Z3_set_param_value(config, c"model".as_ptr(), c"true".as_ptr());
            let context = Z3_mk_context(config);
            Z3_del_config(config);
            let context = NonNull::new(context).expect("a context of Z3");
            Z3_set_error_handler(context.as_ptr(), None);
            Context(context)
        }
    }

    /// Evaluate commands, and give what they print. A command that ends
    /// at a NUL character ends there.
    pub fn eval(&mut self, commands: &str) -> String {
        let commands = commands.split('\0').next().unwrap_or_default();
        let commands = CString::new(commands).expect("no NUL is left");
        // SAFETY: the context is live, as `self` owns it, and no other
        // call is using it, as `self` is borrowed mutably. The text Z3
        // gives belongs to the context and is copied before its next
        // call.
        unsafe {
            let out = Z3_eval_smtlib2_string(self.0.as_ptr(), commands.as_ptr());
            if out.is_null() {
                return String::new();
            }
            CStr::from_ptr(out).to_string_lossy().into_owned()
        }
    }

    /// Whether the last call failed.
    pub fn failed(&self) -> bool {
        // SAFETY: the context is live, as `self` owns it.
        unsafe { Z3_get_error_code(self.0.as_ptr()) != 0 }
    }
}

impl Default for Context {
    fn default() -> Context {
        Context::new()
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the context is live until here, and never used again.
        unsafe { Z3_del_context(self.0.as_ptr()) }
    }
}

/// The version of the Z3 linked in, as `5.3.3`.
///
/// ```
/// assert_eq!(lask_z3::version(), "5.3.3");
/// ```
pub fn version() -> String {
    let (mut major, mut minor, mut build) = (0, 0, 0);
    let mut revision = 0;
    // SAFETY: each pointer is to a local that outlives the call.
    unsafe { Z3_get_version(&mut major, &mut minor, &mut build, &mut revision) };
    format!("{major}.{minor}.{build}")
}
