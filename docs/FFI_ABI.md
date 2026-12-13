# Hakoniwa core FFI / ABI contract

`libhakoniwa_core.so` (built from this crate by cargo — standalone, or through
Corrosion as part of the hakoniwa-core-pro CMake build) exposes a **flat C
ABI** as its only public interface. Every consumer language binds to that
single surface; nothing else in the crate is stable.

## Generated artifacts

`build.rs` runs cbindgen 0.29 (`cbindgen.toml`) plus small hand-written
templates and emits everything into a profile-independent directory:
`$HAKO_ABI_INCLUDE_DIR` when the host build system sets it (hakoniwa-core-pro
points it inside the CMake build tree), otherwise `<cargo target
dir>/hako-abi/include`:

```
hako-abi/include/
  hako_abi.h                  pure C — multi-language source of truth
  hako_core.h                 C++ twin (extern "C" wrapper, using aliases)
  hako_abi_types.hpp          HakoTimeType / HakoFixedStringType / enums
  hako_abi_base_data.hpp      HakoAssetEntryType / HakoPduChannelType / ...
  hako_abi_master_data.hpp    HakoMasterDataType / HakoLogDataType / ...
  hako_abi_config.hpp         numeric limits (HAKO_FIXED_STRLEN_MAX, ...)
  hako_abi_limits.h           HAKO_DATA_MAX_ASSET_NUM / HAKO_PDU_CHANNEL_MAX
  hako_abi_shared_memory.hpp  SharedMemoryMetaDataType / HAKO_SHM_MAGIC
  hako_abi_flock.hpp          C++ RAII HakoFlock over the flock FFI
  hako_abi_clock.hpp          hako_get_clock / hako_clock_is_timeout
  hako_abi_string.hpp         hako_fixed2string / hako_string2fixed
  hako_abi_runtime_config.hpp runtime-config accessors (shm_type, paths, ...)
  hako_abi_controllers.hpp    header-only IHako*Controller adapters
                              (hako::HakoMasterController / HakoSimeventController
                               / HakoAssetController over the hako_ctl_* FFI)
```

CMake exports the directory as `HAKO_ABI_INCLUDE_DIR` and propagates it to
every C++ consumer through the `hakoniwa_core_rs` INTERFACE target
(`cmake/hakoniwa_core_rs.cmake`). C++ code must `#include` the generated
headers — hand-written mirrors of Rust-owned types or utilities are
forbidden (see the parent repo `AGENTS.md` §5/§7).

`build.rs` skips re-emitting unchanged files, so editing unrelated Rust
code never dirties dependent C++ objects.

## ABI conventions (binding authors must honor)

- **Opaque handles.** `typedef void hako_shm_handle;` etc. Only the matching
  `*_open`/`*_create` + `*_close`/`*_destroy` pair may create/destroy them.
  Handles are process-lifetime; never free a handle another owner holds.
- **Outcome codes.** `0` / `true` means success. Failure details never
  travel in return values: read `hako_last_error_code()` (thread-local,
  `int`) and `hako_last_error_message(buf, len)` (UTF-8, NUL-terminated;
  call with `buf = NULL` to query the length). Each language maps the
  outcome onto its own exception type — the C++ generated wrappers throw,
  Python should raise, Node should reject/throw.
- **Strings.** UTF-8 `char *`. Output strings use a caller-owned buffer plus
  its length; functions return whether the buffer fitted. Fixed shared-memory
  strings (`HakoFixedStringType`) cross the FFI as opaque `void *` to avoid
  duplicate struct definitions; use `hako_fixed_to_utf8` / `hako_utf8_to_fixed`.
- **No panics.** Every `extern "C"` entry point wraps its body in
  `catch_unwind` (`ffi_catch`); a panic is logged
  (`ERROR: <name> caught Rust panic: ...`) and the function returns its
  own failure value (`false` / `NULL` / `-1` / error outcome) — unwinding
  never crosses into the caller.
- **Bounded waits.** Long lock waits are only possible inside a
  `hako_flock_wait_scope_push(timeout_ms)` / `pop` pair (C++:
  `HakoFlockWaitScope`). Outside a scope, acquisition fails immediately —
  the fail-stop contract of `docs/runtime-error-contract.md` in the parent
  repo. Interrupted waits return `HAKO_FLOCK_WAIT_INTERRUPTED`.

## flock FFI surface

```
hako_flock_create(path, create_size) -> hako_flock_handle*   (NULL on error)
hako_flock_open(path)                -> hako_flock_handle*
hako_flock_acquire(handle)           -> outcome (0 acquired, 1 timeout,
                                             2 interrupted, 3 system error)
hako_flock_release(handle)           -> bool
hako_flock_destroy(handle)           -> void   (NULL tolerated)
```

`create_size == 0` allocates the default semaphore array
(`sizeof(i32) * HAKO_CONFIG_MAX_SEM`). Nesting is reference-counted inside
one handle, mirroring the master-lock protocol in
`docs/master-lock-fail-stop.md`.

## Clock / config / string accessors

| Function | Purpose |
| --- | --- |
| `hako_clock_now_usec()` | microseconds since epoch (same clock as simevent) |
| `hako_clock_is_timeout_usec(now, deadline)` | wrap-safe deadline test |
| `hako_config_is_loaded()` | runtime config found & parsed (`HAKO_CONFIG_PATH` → `~/.hakoniwa/cpp_core_config.json` → system default) |
| `hako_config_get_shm_type(buf, len)` | configured `shm_type`, default `"mmap"` |
| `hako_config_get_asset_timeout_usec(out)` | optional override, `false` when absent |
| `hako_config_get_core_mmap_path(buf, len)` | resolved mmap dir (expanded, created); diagnostic via last-error |
| `hako_config_get_raw_mmap_path(buf, len)` | expanded value only — no directory creation (hako-cmd diagnostics) |
| `hako_config_get_default_path(buf, len)` | default config path (diagnostics) |
| `hako_fixed_to_utf8(src, dst, len)` / `hako_utf8_to_fixed(src, dst)` | `HakoFixedStringType` conversion |

## Adding a new language binding

The recipe is identical to the generated C++ wrappers (`build.rs`,
`generate_cpp_wrappers`):

1. Parse `hako_abi.h` (cbindgen output, stable naming: `hako_*` snake_case,
   `HAKO_*` constants, `hako_*_handle` opaques).
2. Link/`dlopen` `libhakoniwa_core.so` (installed to `${CMAKE_INSTALL_LIBDIR}`;
   no SONAME yet — resolve by basename).
3. Map outcome codes + `hako_last_error_*` onto idiomatic errors.
4. Wrap opaque handles in the language's RAII/GC construct
   (`__del__`/`FinalizationRegistry` calling the matching `*_destroy`).

Candidate toolchains (surveyed, not adopted): Python — `ctypes`/`cffi`
against `hako_abi.h` (pybind11 is *not* usable: it needs the C++ headers,
which are C++-only); Node — `napi-rs` build on top of the same C ABI, or
`node-ffi`/`koffi` for zero-build loading. Because the boundary is pure C,
either works without touching Rust.

## Compatibility rules

- New symbols are additive; never change an existing signature, struct
  layout, or outcome code without bumping `HAKO_SHM_LAYOUT_VERSION` (shared
  memory layout) or the flock metadata format version (on-disk state).
- `tests/abi_layout.rs` pins the shared-memory sizes/offsets; run it with
  `cargo test --workspace` after any `#[repr(C)]` change (parent repo rule:
  never run bare `cargo build --release` — CMake supplies the limit env vars).
- cbindgen quirks to remember when touching the FFI sources: no tuple
  `thread_local!` statics (use a named struct), no `//!` inner-docs after
  items, `#[repr(C)]` structs referenced from the FFI get re-emitted into
  every header — reference them as opaque `void *` if another ABI header
  already defines them, and add C-name aliases via `rename` in
  `cbindgen.toml`.
