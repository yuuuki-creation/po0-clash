#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| concord_transport::fuzzing::xhttp_server_parse(data));
