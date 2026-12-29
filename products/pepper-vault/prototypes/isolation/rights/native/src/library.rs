//! The library of a synthetic executor. It only tells which library it is.

/// The mark of the library that the build installs.
#[unsafe(no_mangle)]
pub extern "C" fn pv_rights_mark() -> u32 {
    0x6765_6e75
}
