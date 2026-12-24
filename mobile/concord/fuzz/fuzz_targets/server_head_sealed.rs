#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| concord_proxy::server::fuzzing::server_head_sealed(data));
