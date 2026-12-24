## Tunables

| Item | Value | Basis | Citation or derivation |
|---|---|---|---|
| `rpc::session::MAX_INFLIGHT` | 200 | B | Nearest analogue: hyper 1.12.0 `src/proto/h2/server.rs:69,143-145` sets 200 concurrent peer-initiated streams per connection by default. One admitted Concord request occupies one slot through final reply admission or stream termination; the parameters admitted requests still hold share one message of bytes (`ServerConfig::max_message`), returned when the call has consumed them. |
