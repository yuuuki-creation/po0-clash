## Tunables

| Item | Value | Basis | Citation or derivation |
|---|---|---|---|
| `proto::MAX_BATCH_BYTES` | 51200 | O | FlClash decodes every event frame on its UI isolate and moves only a response of coreOffloadBytes = 51200 bytes or more off it (FlClash `rs` `lib/core/api/core_client.dart:13-14`, `:296-322`); a batch cut at that size keeps event frames at the host bound for inline decoding. |
| `proto::MAX_REPLY` | 1 GiB | O | A reply lists what the configuration holds (`proxy.groups`, `rule.list`, `profile.preview` with `document: true`; `crates/proto/src/types/proxy.rs:36-39`, `crates/proto/src/types/config.rs:200-201`, `crates/proto/src/types/config.rs:243`), and a profile has no size limit ("Profile size" in `.agents/reference-choices/deliberate/runtime.md`), as mihomo bounds neither. At 200,000 nodes and 1,000,000 rules the largest reply measured is 76.5 MiB (the whole profile as text, measured when `profile.build` returned it), past the 64 MiB a request may be (`proto::MAX_MESSAGE`); 1 GiB is thirteen times that and fits a frame's `u32` length. A host reads frames up to this (FlClash `rs` `plugins/rust_api/rust/src/ipc/frame.rs`). |
