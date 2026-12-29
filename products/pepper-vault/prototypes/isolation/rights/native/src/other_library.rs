//! A library with the entry of the genuine one and another mark. The stand puts it in the place
//! of the genuine library, or into the directory of the agent.

/// The mark of a library that nobody installed.
#[unsafe(no_mangle)]
pub extern "C" fn pv_rights_mark() -> u32 {
    0x6f74_6865
}
