# Vendored crates of the EasyTier library

## easytier-proto

`easytier-proto` from <https://github.com/EasyTier/EasyTier> at `2abb1676b475947e46c527b57acc5f296cb48482`, as
`cargo package` normalizes it, wired in through `[patch]` in `../Cargo.toml`. `LICENSE` is the repository's, which the
upstream manifest names as `../LICENSE`.

- `build/main.rs`: protoc comes from `PROTOC` or `PATH` on every platform, and a missing protoc fails the build.
  Upstream downloads a protoc release on Windows with `reqwest` and unpacks it with `zip`.
- `Cargo.toml`: without the `reqwest` and `zip` build dependencies that download needed.

To compare against upstream, with the revision checked out by cargo:

```sh
diff -r -x Cargo.toml -x Cargo.toml.orig -x LICENSE \
  ~/.cargo/git/checkouts/easytier-*/2abb167/easytier-proto plugins/easytier/vendor/easytier-proto
```
