//! The module, driven through the C ABI the Qt host drives.
//!
//! Not through the trait. The trait is what this crate wrote; the C ABI is what a
//! host actually calls -- `logos_module_dispatch(method, args_json)` returning a
//! JSON value as a C string -- and the path between the two is generated code
//! this crate neither writes nor reviews. A test of the trait would pass with the
//! install hook never registered, or with dispatch routing a method to the wrong
//! implementation. This one would not.

use std::ffi::{c_char, CString};

use kanon_relayer_module::logos_module_dispatch;

/// Calls `method` with `args` (a JSON array) and returns the parsed answer, or
/// `None` when dispatch answered with a null pointer.
fn call(method: &str, args: &str) -> Option<serde_json::Value> {
    let method = CString::new(method).expect("no interior NUL");
    let args = CString::new(args).expect("no interior NUL");
    let raw: *mut c_char = logos_module_dispatch(method.as_ptr(), args.as_ptr());
    if raw.is_null() {
        return None;
    }
    // Allocated by `CString::into_raw` inside this same crate, so this is the
    // matching free.
    let text = unsafe { CString::from_raw(raw) };
    let text = text.to_str().expect("dispatch answers UTF-8").to_owned();
    Some(serde_json::from_str(&text).expect("dispatch answers JSON"))
}

#[test]
fn version_reports_the_relayer_library_the_module_was_built_against() {
    // The relayer's version, not this crate's: they could coincide today, which
    // is why the assertion names the relayer's constant rather than a literal.
    assert_eq!(
        call("version", "[]"),
        Some(serde_json::Value::from(kanon_relayer::VERSION))
    );
}

#[test]
fn the_host_facing_methods_the_generator_adds_answer() {
    assert_eq!(
        call("name", "[]"),
        Some(serde_json::Value::from("kanon_relayer"))
    );
    let lidl = call("lidl", "[]").expect("the contract is served");
    assert!(
        lidl.as_str()
            .is_some_and(|text| text.contains("method version() -> tstr")),
        "the served contract is not this module's: {lidl}"
    );
}

#[test]
fn an_unknown_method_is_refused_rather_than_answered() {
    assert_eq!(call("no_such_method", "[]"), None);
}

#[test]
fn arguments_that_are_not_a_json_array_are_refused() {
    // The host's contract is an array of positional arguments. Anything else is
    // not a call this module can have been meant to receive.
    let method = CString::new("version").expect("no interior NUL");
    let args = CString::new("{}").expect("no interior NUL");
    assert!(logos_module_dispatch(method.as_ptr(), args.as_ptr()).is_null());

    // And the ABI tolerates a null method rather than dereferencing it.
    let args = CString::new("[]").expect("no interior NUL");
    assert!(logos_module_dispatch(std::ptr::null(), args.as_ptr()).is_null());
}
