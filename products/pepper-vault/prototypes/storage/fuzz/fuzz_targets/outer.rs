#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| pepper_vault_storage_fuzz::outer(data));
