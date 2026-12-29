#![no_main]
use libfuzzer_sys::{fuzz_mutator, fuzz_target, fuzzer_mutate};

fuzz_target!(|data: &[u8]| pepper_vault_storage_fuzz::inner(data));
fuzz_mutator!(|data: &mut [u8], size: usize, max_size: usize, seed: u32| {
    pepper_vault_storage_fuzz::mutate_inner(data, size, max_size, seed, fuzzer_mutate)
});
