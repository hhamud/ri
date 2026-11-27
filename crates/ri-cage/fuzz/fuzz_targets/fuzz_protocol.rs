#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    ri_cage_fuzz::protocol::protocol(data);
});
