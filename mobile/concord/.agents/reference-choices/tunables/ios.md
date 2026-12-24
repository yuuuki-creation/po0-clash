## Tunables

| Item | Value | Basis | Citation or derivation |
|---|---|---|---|
| `ios::core::DEFAULT_WORKERS` | 2 | O | The extension runs under a memory limit (`crates/engine/src/host.rs:65`) that every worker's stack and allocator arena is charged to, so the default is the fewest workers that keep one blocked worker from stopping the runtime. A host sets another with `worker_threads`. Not yet measured on a device. |
