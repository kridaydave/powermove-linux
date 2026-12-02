# Powermove native engine

Rust workspace for the native engine. The design and plan are in
[`docs/rust-engine.md`](../docs/rust-engine.md).

```sh
source engine/env.sh        # pinned toolchain (rustup, see rust-toolchain.toml)
cd engine && cargo build
```

Crates map to the plan's crate table (section 4). Contracts live in `pm-protocol`
with RFCs in `docs/engine/rfcs/`.

On Linux, native offscreen rendering uses Vulkan. Set `PM_GPU_ADAPTER=nvidia`
or `PM_GPU_ADAPTER=amd` to select by vendor, or set it to a case-insensitive
substring of the device name, such as `radeon 860m`. An unmatched value reports
the available Vulkan devices. With the variable unset, wgpu selects a
high-performance adapter.
