#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Err(err) = concord_netstack::fuzzing::segments(data) {
        panic!("the netstack_tcp harness did not start: {err}");
    }
});
