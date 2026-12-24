## Tunables

| Item | Value | Basis | Citation or derivation |
|---|---|---|---|
| `desktop::TOKEN_LINE_LIMIT` | `concord_ipc::TOKEN_LEN as u64 + 2` | O | The session token (`crates/ipc/src/auth.rs:14`) plus its line end, CR LF at most: the host writes it with `stdin.writeln` and closes stdin (FlClash `rs` `lib/core/desktop/launcher.dart:56-57`), and `read_token` trims both (`bins/desktop/src/main.rs:141`). |
