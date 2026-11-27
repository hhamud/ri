#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    ri_server_fuzz::workspace_parsers::workspace_parsers(data);
});
