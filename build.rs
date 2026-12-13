//! Build script for the Hakoniwa core crate.
//!
//! The public FFI surface is a flat C ABI (`#[no_mangle] extern "C"` +
//! `#[repr(C)]` + opaque handles). cbindgen renders that surface into
//! declaration headers (`hako_core.h` for C++, `hako_abi.h` for every other
//! language) plus header-only C++ adapter wrappers, all emitted under
//! `target/hako-abi/include` and exported via `HAKO_ABI_INCLUDE_DIR`.
//! There is no C++-ABI bridge (the former `cxx` integration was removed):
//! foreign languages bind to the C headers and the `cdylib` only.

fn main() {
    // Re-run whenever the build script itself changes.
    println!("cargo:rerun-if-changed=build.rs");

    // The build limits are read via `option_env!` in src/config.rs; without
    // these directives cargo does not track them, so changing
    // HAKO_DATA_MAX_ASSET_NUM / HAKO_PDU_CHANNEL_MAX in the environment would
    // silently keep the stale layout (ABI mismatch with the C++ side).
    println!("cargo:rerun-if-env-changed=HAKO_DATA_MAX_ASSET_NUM");
    println!("cargo:rerun-if-env-changed=HAKO_PDU_CHANNEL_MAX");
    // The ABI include root is an environment override (see
    // generate_c_abi_header); moving it (e.g. a relocated CMake build tree)
    // must re-publish the generated headers at the new location.
    println!("cargo:rerun-if-env-changed=HAKO_ABI_INCLUDE_DIR");
    // A re-run alone does not dirty the crate when the script output is
    // identical, and `option_env!` is evaluated by rustc. Feed the current
    // values through a changing `rustc-env` fingerprint so any limit change
    // forces the library (and the .so) to be recompiled.
    let limits_fp = format!(
        "{}-{}",
        std::env::var("HAKO_DATA_MAX_ASSET_NUM").unwrap_or_default(),
        std::env::var("HAKO_PDU_CHANNEL_MAX").unwrap_or_default()
    );
    println!("cargo:rustc-env=HAKO_LIMITS_FINGERPRINT={limits_fp}");

    generate_c_abi_header();
}

/// Emit the flat C ABI header (`hako_core.h`) for the C++ pro layer.
///
/// The pro layer (`hako` / `shakoc` / `conductor` / `hako-cmd`) used to keep a
/// hand-written mirror of every `#[no_mangle] extern "C"` entry point. That
/// mirror could (and did) drift from the Rust definitions, so the declaration
/// header is now *generated from the crate itself* by cbindgen: the C++ side
/// sees exactly the symbols the `.so` exports, with the same signatures.
///
/// The header lands in a profile-independent location
/// (`<target>/hako-abi/include`) so the host CMake project can add it to the
/// include path of every C++ consumer.
fn generate_c_abi_header() {
    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    // Preferred: an explicit HAKO_ABI_INCLUDE_DIR override. Host build
    // systems pass it through the build-script environment (hakoniwa-core-pro
    // builds this crate through Corrosion and points it at a directory inside
    // the CMake build tree), so the generated headers live with the rest of
    // the build artifacts instead of the crate's own target/.
    // Fallback: the effective CARGO_TARGET_DIR as exported by cargo. The
    // OUT_DIR walk cannot be used for that: with `cargo build --target ...`
    // the layout gains a triple level (<target>/<triple>/<profile>/build/),
    // so the ancestor count differs from a plain build.
    let abi_include_dir = std::env::var("HAKO_ABI_INCLUDE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let target_dir = std::env::var("CARGO_TARGET_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| {
                    // OUT_DIR = <target>/<profile>/build/<pkg>/<hash>/out
                    // -> <target> (plain host build; the historical layout).
                    std::path::Path::new(&std::env::var("OUT_DIR").unwrap())
                        .ancestors()
                        .nth(5)
                        .expect("OUT_DIR is not under the cargo target directory")
                        .to_path_buf()
                });
            target_dir.join("hako-abi").join("include")
        });
    std::fs::create_dir_all(&abi_include_dir).expect("cannot create hako-abi include dir");

    let config_path = manifest_dir.join("cbindgen.toml");
    let lib = cbindgen::Builder::new()
        .with_crate(&manifest_dir)
        .with_config(
            cbindgen::Config::from_file(&config_path).expect(
                "cbindgen.toml must exist next to Cargo.toml (it defines the pro-layer ABI header)",
            ),
        )
        .generate()
        .expect("unable to generate the C ABI header from the Rust sources");
    lib.write_to_file(abi_include_dir.join("hako_core.h"));

    // Emit the language-neutral pure-C header (`hako_abi.h`): the single
    // source-of-truth for *every* foreign-language binding generator
    // (C++ via `hako_core.h`, Python via ctypes/cffi, Node.js via napi-rs /
    // node-ffi, C# P/Invoke, Java JNA, ...). It is the same `extern "C"`
    // surface rendered as plain C with `#ifdef __cplusplus` guards, so a
    // generator only ever needs `libhakoniwa_core.so` + this one file.
    generate_multi_language_c_header(&manifest_dir, &config_path, &abi_include_dir);

    // Regenerate whenever the FFI surface or the generator config changes.
    println!("cargo:rerun-if-changed=src/api/hako_core_ffi.rs");
    println!("cargo:rerun-if-changed=src/api/hako_controller_ffi.rs");
    println!("cargo:rerun-if-changed=src/api/hako_error_ffi.rs");
    println!("cargo:rerun-if-changed=src/data/hako_pdu_hooks.rs");
    println!("cargo:rerun-if-changed=cbindgen.toml");

    // Export the generated include dir so the host build system (and any
    // `cargo`-only consumer) can locate the generated headers.
    let abi_include = abi_include_dir.to_string_lossy().into_owned();
    println!("cargo:rustc-env=HAKO_ABI_INCLUDE_DIR={abi_include}");

    // Export the pure-C header path explicitly: future Python/Node binding
    // builds read this to locate the ABI source-of-truth without hard-coding
    // the `target/hako-abi/include` layout.
    let abi_header_c = abi_include_dir.join("hako_abi.h");
    println!(
        "cargo:rustc-env=HAKO_ABI_HEADER_C={}",
        abi_header_c.to_string_lossy()
    );

    generate_abi_data_headers(&abi_include_dir);
    generate_cpp_wrappers(&abi_include_dir);
    publish_compatibility_faces(&manifest_dir, &abi_include_dir);
}

/// Copy the crate's C++ compatibility faces into the generated ABI include root.
///
/// The `include/` tree holds the *core-cpp-compatible* C++ headers
/// (`hako.hpp`, `hako_master.hpp`, `hako_master_impl.hpp`,
/// `data/hako_master_data.hpp`, `utils/hako_share/*`, ...): the stable names
/// the hakoniwa-core-pro layer has always included. They are thin wrappers
/// over the generated `hako_abi_*.hpp` adapters + the flat C ABI, so the pro
/// layer compiles the *same* source against either the C++ reference core or
/// this Rust core — the backend switch is an include-path + link-line change
/// (see hakoniwa-core-pro `HAKO_CORE_IMPL`), not a source rewrite.
///
/// Copying (instead of generating from Rust sources) keeps the faces
/// reviewable as normal C++ headers; they are still *published by the crate*,
/// so consumers only ever need `target/hako-abi/include`.
fn publish_compatibility_faces(manifest_dir: &std::path::Path, abi_include_dir: &std::path::Path) {
    let faces_dir = manifest_dir.join("include");
    if !faces_dir.is_dir() {
        return;
    }
    let mut published = Vec::new();
    copy_faces_recursive(&faces_dir, &faces_dir, abi_include_dir, &mut published);
    // Remove faces published by a previous build that no longer exist in
    // include/: a stale copy in target/hako-abi/include would otherwise keep
    // satisfying old #includes after a face is renamed or deleted.
    let manifest_path = abi_include_dir.join(".faces-manifest");
    if let Ok(previous) = std::fs::read_to_string(&manifest_path) {
        for rel in previous.lines() {
            if !rel.is_empty() && !published.iter().any(|p| p == rel) {
                let stale = abi_include_dir.join(rel);
                if stale.is_file() {
                    std::fs::remove_file(&stale).unwrap_or_else(|e| {
                        panic!("cannot remove stale face {}: {e}", stale.display())
                    });
                }
            }
        }
    }
    published.sort();
    std::fs::write(&manifest_path, format!("{}\n", published.join("\n")))
        .expect("cannot write the faces manifest");
    // Re-publish whenever any face changes.
    println!("cargo:rerun-if-changed=include");
}

fn copy_faces_recursive(
    root: &std::path::Path,
    dir: &std::path::Path,
    out_root: &std::path::Path,
    published: &mut Vec<String>,
) {
    for entry in std::fs::read_dir(dir).expect("cannot read the faces directory") {
        let entry = entry.expect("cannot read a faces entry");
        let path = entry.path();
        if path.is_dir() {
            copy_faces_recursive(root, &path, out_root, published);
            continue;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        if !name.ends_with(".hpp") && !name.ends_with(".h") {
            continue;
        }
        let rel = path.strip_prefix(root).expect("face path outside the faces root");
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        published.push(rel_str.clone());
        let dest = out_root.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).expect("cannot create the face output directory");
        }
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read face {}: {e}", path.display()));
        write_if_changed(&dest, &content);
    }
}

/// Emit the generated C++ convenience headers (RAII / exception adapters)
/// over the flat C ABI.
///
/// These are the *C++ face* of the core services that the Rust crate owns
/// (file lock, bounded-wait scope, master lock, shared-memory regions,
/// clock, fixed-string, runtime-config paths, controllers). Each header is
/// header-only (inline / templates-free), maps outcome codes onto the pro
/// layer's exception contract, and includes only the other generated ABI
/// headers. Keeping them *generated* means the C++ API can never drift from
/// the FFI signatures: change the Rust surface, rebuild, and the wrapper
/// regenerates (or fails to compile the mismatch loudly).
///
/// Future languages follow the same recipe: a generator reads `hako_abi.h`
/// plus `libhakoniwa_core.so` and emits its own idiomatic wrapper (Python
/// class, Node module) — the Rust side stays the single definition.
fn generate_cpp_wrappers(abi_include_dir: &std::path::Path) {
    // The bounded-wait exception contract + scope. The wait state (timeout,
    // interrupt flag, nesting) lives in the Rust core; this header only owns
    // the C++ exception types and the RAII scope that mirrors construction
    // into the FFI scope push/pop stack (C++ exceptions cannot cross the
    // FFI, so the mapping helpers live on this side). Replaces the
    // hand-written utils/hako_share/impl/hako_flock_wait.hpp +
    // src/hako_flock_wait.cpp.
    let flock_wait = r#"/*
 * hako_abi_flock_wait.hpp — bounded file-lock wait contract over the Rust core.
 *
 * **GENERATED — do not edit.** Emitted by hakoniwa-core-rs `build.rs`.
 * The bounded-wait state (timeout, interrupt flag, nesting) lives in the
 * Rust core: push/pop drive a thread-local stack there, and every FFI-backed
 * lock acquisition consults it. The C++ scope only mirrors construction
 * into that stack — there is no second copy of the wait state or loop here.
 * Existing callers which do not create this scope retain the historical
 * blocking behavior.
 */
#ifndef _HAKO_ABI_FLOCK_WAIT_HPP_
#define _HAKO_ABI_FLOCK_WAIT_HPP_

/* Generated by cbindgen from the Rust core (hakoniwa-core-rs/build.rs). */
#include "hako_core.h"

#include <csignal>
#include <cstdint>
#include <stdexcept>

enum class HakoFlockWaitErrorType {
    Timeout,
    Interrupted,
    SystemError,
};

class HakoFlockWaitError : public std::runtime_error {
public:
    HakoFlockWaitError(HakoFlockWaitErrorType type, const char* message)
        : std::runtime_error(message), type_(type)
    {
    }

    HakoFlockWaitErrorType type() const noexcept
    {
        return type_;
    }

private:
    HakoFlockWaitErrorType type_;
};

struct HakoFlockWaitOptions {
    uint32_t timeout_ms;
    const volatile sig_atomic_t* interrupted;
};

namespace hako::utils::flock_wait_detail {

/* sig_atomic_t is a 32-bit int on all supported platforms. */
inline int32_t *to_ffi_interrupted(const volatile sig_atomic_t *interrupted)
{
    return const_cast<int32_t *>(
        const_cast<int *>(reinterpret_cast<const volatile int *>(interrupted)));
}

} // namespace hako::utils::flock_wait_detail

/*
 * Enables bounded file-lock waits for the current thread only.
 */
class HakoFlockWaitScope {
public:
    explicit HakoFlockWaitScope(const HakoFlockWaitOptions& options)
    {
        hako_flock_wait_scope_push(
            options.timeout_ms,
            hako::utils::flock_wait_detail::to_ffi_interrupted(options.interrupted));
    }
    ~HakoFlockWaitScope()
    {
        hako_flock_wait_scope_pop();
    }

    HakoFlockWaitScope(const HakoFlockWaitScope&) = delete;
    HakoFlockWaitScope& operator=(const HakoFlockWaitScope&) = delete;
};

#endif /* _HAKO_ABI_FLOCK_WAIT_HPP_ */
"#;
    write_if_changed(&abi_include_dir.join("hako_abi_flock_wait.hpp"), flock_wait);

    let flock = "/*
 * hako_abi_flock.hpp — RAII file-lock wrapper over the Rust core.
 *
 * **GENERATED — do not edit.** Emitted by hakoniwa-core-rs `build.rs`; the
 * lock implementation lives in the Rust core (`hako::utils::hako_share::
 * impl::hako_flock`, std File locking = flock(2)/LockFileEx). The old
 * hand-written C++ posix/win implementations are deleted — there is exactly
 * one implementation of the advisory-lock semantics now.
 *
 * A live `HakoFlockWaitScope` on the calling thread bounds `acquire()`
 * exactly as before: the FFI scope push/pop drives the Rust wait state, and
 * `acquire` returns an outcome code which `check_flock_outcome` turns into
 * the project's exception contract (docs/runtime-error-contract.md).
 */
#ifndef _HAKO_ABI_FLOCK_HPP_
#define _HAKO_ABI_FLOCK_HPP_

/* Generated by cbindgen from the Rust core (hakoniwa-core-rs/build.rs). */
#include \"hako_core.h\"
/* The wait-scope exception types live in the generated flock_wait header
 * (C++ exceptions cannot cross the FFI, so the mapping helper lives here). */
#include \"hako_abi_flock_wait.hpp\"

#include <stdexcept>
#include <string>

namespace hako::utils {

/* Throw on a non-acquired flock outcome (bounded-wait / system errors). */
inline void check_flock_outcome(int32_t outcome)
{
    switch (outcome) {
    case HAKO_FLOCK_ACQUIRED:
        return;
    case HAKO_FLOCK_WAIT_TIMEOUT:
        throw HakoFlockWaitError(HakoFlockWaitErrorType::Timeout,
            \"file-lock wait timed out\");
    case HAKO_FLOCK_WAIT_INTERRUPTED:
        throw HakoFlockWaitError(HakoFlockWaitErrorType::Interrupted,
            \"file-lock wait interrupted\");
    default: {
        char reason[256];
        hako_last_error_message(reason, sizeof(reason));
        throw std::runtime_error(
            std::string(\"file-lock error: \") + reason);
    }
    }
}

/*
 * Move-only advisory file lock. Construction creates (or opens) the backing
 * file, destruction releases and frees it — the RAII analogue of the old
 * create/acquire/release/destroy free-function dance.
 */
class HakoFlock {
public:
    explicit HakoFlock(const std::string& filepath)
        : handle_(hako_flock_create(filepath.c_str(), 0))
    {
    }

    /* Open an existing lock file without creating it (valid()==false when absent). */
    static HakoFlock open_existing(const std::string& filepath)
    {
        HakoFlock lock(nullptr);
        lock.handle_ = hako_flock_open(filepath.c_str());
        return lock;
    }

    /* A not-held lock (failure placeholder for acquire helpers). */
    static HakoFlock invalid()
    {
        return HakoFlock(nullptr);
    }

    bool valid() const { return handle_ != nullptr; }

    /* Blocking acquire unless a HakoFlockWaitScope bounds the wait. Throws
     * HakoFlockWaitError on timeout/interrupt, std::runtime_error on a
     * system-level lock failure. */
    void acquire()
    {
        check_flock_outcome(hako_flock_acquire(handle_));
    }

    void release()
    {
        if (handle_ != nullptr) {
            hako_flock_release(handle_);
        }
    }

    HakoFlock(const HakoFlock&) = delete;
    HakoFlock& operator=(const HakoFlock&) = delete;
    HakoFlock(HakoFlock&& other) noexcept : handle_(other.handle_)
    {
        other.handle_ = nullptr;
    }
    HakoFlock& operator=(HakoFlock&& other) noexcept
    {
        if (this != &other) {
            if (handle_ != nullptr) {
                hako_flock_destroy(handle_);
            }
            handle_ = other.handle_;
            other.handle_ = nullptr;
        }
        return *this;
    }
    ~HakoFlock()
    {
        if (handle_ != nullptr) {
            hako_flock_destroy(handle_);
        }
    }

private:
    explicit HakoFlock(std::nullptr_t) : handle_(nullptr) {}
    hako_flock_handle* handle_;
};

} // namespace hako::utils

#endif /* _HAKO_ABI_FLOCK_HPP_ */
";
    write_if_changed(&abi_include_dir.join("hako_abi_flock.hpp"), flock);

    // The master-lock / sem-flock C++ face. The lock logic itself lives in
    // the Rust core (flock.bin metadata, owner identity, bounded wait); this
    // header is the thin C++ adapter the pro layer and hako-cmd compile:
    // typed enums/inspection over the generated flat struct, the exception
    // contract (MasterLockStateError / HakoFlockWaitError), and the
    // create/destroy/master_lock/master_unlock/inspect free functions that
    // used to be hako_sem_flock.cpp + hako_master_lock*.hpp. Header-only so
    // no consumer compiles a shim translation unit anymore.
    let master_lock = r#"/*
 * hako_abi_master_lock.hpp — master-lock (flock.bin) C++ face over the Rust core.
 *
 * **GENERATED — do not edit.** Emitted by hakoniwa-core-rs `build.rs`. The
 * lock implementation (metadata layout, owner identity checks, bounded
 * wait) lives in the Rust core; this header only adapts the flat C ABI
 * (hako_core.h HAKO_MASTER_LOCK_* outcomes + hako_master_lock_inspection)
 * to the pro layer's C++ exception contract:
 *  - health failures   -> MasterLockStateError  (HAKONIWA_FAIL_STOP report)
 *  - bounded-wait ends -> HakoFlockWaitError    (hako-cmd --lock-timeout-ms)
 * See docs/runtime-error-contract.md. Replaces the hand-written
 * utils/hako_share/hako_master_lock.hpp + hako_sem_flock.hpp +
 * impl/hako_master_lock_impl.hpp + src/hako_sem_flock.cpp.
 */
#ifndef _HAKO_ABI_MASTER_LOCK_HPP_
#define _HAKO_ABI_MASTER_LOCK_HPP_

/* Generated by cbindgen from the Rust core (hakoniwa-core-rs/build.rs). */
#include "hako_core.h"
/* The wait-scope exception types (C++ exceptions cannot cross the FFI). */
#include "hako_abi_flock_wait.hpp"

#include <cstdint>
#include <cstdio>
#include <stdexcept>
#include <string>

namespace hako::utils::sem::flock {

enum class MasterLockHealth {
    Ok,
    Abort,
    Unknown,
};

enum class MasterLockUnknownCause {
    None,
    Identity,
    Format,
    Corrupt,
    Unsupported,
    Contention,
    System,
};

enum class MasterLockState : uint32_t {
    Unlocked = 0,
    Acquiring = 1,
    Locked = 2,
    Releasing = 3,
};

struct MasterLockInspection {
    MasterLockHealth health = MasterLockHealth::Unknown;
    MasterLockState state = MasterLockState::Unlocked;
    int32_t counter = -1;
    int64_t owner_pid = 0;
    uint64_t owner_start_token = 0;
    uint64_t generation = 0;
    MasterLockUnknownCause unknown_cause = MasterLockUnknownCause::None;
    std::string reason;
};

class MasterLockStateError : public std::runtime_error {
public:
    MasterLockStateError(
        MasterLockHealth health,
        const std::string& message,
        MasterLockUnknownCause unknown_cause = MasterLockUnknownCause::None)
        : std::runtime_error(message), health_(health),
          unknown_cause_(unknown_cause)
    {
    }

    MasterLockHealth health() const noexcept { return health_; }
    MasterLockUnknownCause unknown_cause() const noexcept
    {
        return unknown_cause_;
    }

private:
    MasterLockHealth health_;
    MasterLockUnknownCause unknown_cause_;
};

/*
 * Inspect the mmap master lock without taking the logical master lock.
 * By default the OS file lock is attempted once. force_wait=true allows a
 * bounded wait controlled by timeout_ms.
 */
inline MasterLockInspection inspect_master_lock(uint32_t timeout_ms, bool force_wait)
{
    hako_master_lock_inspection raw{};
    hako_sem_flock_inspect(timeout_ms, force_wait, &raw);
    MasterLockInspection result{};
    switch (raw.health) {
    case 0: result.health = MasterLockHealth::Ok; break;
    case 1: result.health = MasterLockHealth::Abort; break;
    default: result.health = MasterLockHealth::Unknown; break;
    }
    switch (raw.state) {
    case 1: result.state = MasterLockState::Acquiring; break;
    case 2: result.state = MasterLockState::Locked; break;
    case 3: result.state = MasterLockState::Releasing; break;
    default: result.state = MasterLockState::Unlocked; break;
    }
    result.counter = raw.counter;
    result.owner_pid = raw.owner_pid;
    result.owner_start_token = raw.owner_start_token;
    result.generation = raw.generation;
    switch (raw.unknown_cause) {
    case 1: result.unknown_cause = MasterLockUnknownCause::Identity; break;
    case 2: result.unknown_cause = MasterLockUnknownCause::Format; break;
    case 3: result.unknown_cause = MasterLockUnknownCause::Corrupt; break;
    case 4: result.unknown_cause = MasterLockUnknownCause::Unsupported; break;
    case 5: result.unknown_cause = MasterLockUnknownCause::Contention; break;
    case 6: result.unknown_cause = MasterLockUnknownCause::System; break;
    default: result.unknown_cause = MasterLockUnknownCause::None; break;
    }
    result.reason.assign(raw.reason);
    return result;
}

inline const char* master_lock_health_name(MasterLockHealth health)
{
    return hako_sem_flock_health_name(static_cast<int32_t>(health));
}

inline const char* master_lock_state_name(MasterLockState state)
{
    return hako_sem_flock_state_name(static_cast<int32_t>(state));
}

inline const char* master_lock_unknown_cause_name(MasterLockUnknownCause cause)
{
    return hako_sem_flock_unknown_cause_name(static_cast<int32_t>(cause));
}

namespace detail {

namespace {

inline std::string actionable_reason(const MasterLockInspection& inspection)
{
    std::string message = inspection.reason;
    if (inspection.health == MasterLockHealth::Abort ||
        inspection.unknown_cause == MasterLockUnknownCause::Format ||
        inspection.unknown_cause == MasterLockUnknownCause::Corrupt ||
        inspection.unknown_cause == MasterLockUnknownCause::Unsupported) {
        message += "; stop every Hakoniwa process, install one Core version, "
                   "then run 'hako-cmd recover' before restarting";
    }
    else if (inspection.unknown_cause == MasterLockUnknownCause::Identity) {
        message += "; fix process-inspection permissions or retry with a bounded "
                   "wait; do not recover while owner liveness is unknown";
    }
    return message;
}

[[noreturn]] inline void throw_lock_health(const MasterLockInspection& inspection)
{
    const std::string message = actionable_reason(inspection);
    std::fprintf(stderr,
        "HAKONIWA_FAIL_STOP health=%s unknown_cause=%s owner_pid=%lld "
        "generation=%llu reason=%s\n",
        master_lock_health_name(inspection.health),
        master_lock_unknown_cause_name(inspection.unknown_cause),
        static_cast<long long>(inspection.owner_pid),
        static_cast<unsigned long long>(inspection.generation),
        message.c_str());
    throw MasterLockStateError(
        inspection.health, message, inspection.unknown_cause);
}

} // namespace

/*
 * Translate the flat inspection the FFI recorded at the moment of the failed
 * acquisition (the `raw` out-parameter) into the typed C++ shape. Using the
 * recorded snapshot (instead of re-inspecting) keeps the reported health /
 * owner identity exactly the state the lock operation itself observed.
 */
inline MasterLockInspection to_inspection(const hako_master_lock_inspection& raw)
{
    MasterLockInspection result{};
    switch (raw.health) {
    case 0: result.health = MasterLockHealth::Ok; break;
    case 1: result.health = MasterLockHealth::Abort; break;
    default: result.health = MasterLockHealth::Unknown; break;
    }
    switch (raw.state) {
    case 1: result.state = MasterLockState::Acquiring; break;
    case 2: result.state = MasterLockState::Locked; break;
    case 3: result.state = MasterLockState::Releasing; break;
    default: result.state = MasterLockState::Unlocked; break;
    }
    result.counter = raw.counter;
    result.owner_pid = raw.owner_pid;
    result.owner_start_token = raw.owner_start_token;
    result.generation = raw.generation;
    switch (raw.unknown_cause) {
    case 1: result.unknown_cause = MasterLockUnknownCause::Identity; break;
    case 2: result.unknown_cause = MasterLockUnknownCause::Format; break;
    case 3: result.unknown_cause = MasterLockUnknownCause::Corrupt; break;
    case 4: result.unknown_cause = MasterLockUnknownCause::Unsupported; break;
    case 5: result.unknown_cause = MasterLockUnknownCause::Contention; break;
    case 6: result.unknown_cause = MasterLockUnknownCause::System; break;
    default: result.unknown_cause = MasterLockUnknownCause::None; break;
    }
    result.reason.assign(raw.reason);
    return result;
}

/* Throw on a non-acquired outcome; return on HAKO_MASTER_LOCK_ACQUIRED. */
inline void check_master_lock_outcome(
    int32_t outcome, const hako_master_lock_inspection& raw)
{
    switch (outcome) {
    case HAKO_MASTER_LOCK_ACQUIRED:
        return;
    case HAKO_MASTER_LOCK_WAIT_TIMEOUT:
        throw HakoFlockWaitError(
            HakoFlockWaitErrorType::Timeout, "file-lock wait timed out");
    case HAKO_MASTER_LOCK_WAIT_INTERRUPTED:
        throw HakoFlockWaitError(
            HakoFlockWaitErrorType::Interrupted, "file-lock wait interrupted");
    default: {
        MasterLockInspection inspection = to_inspection(raw);
        if (inspection.health == MasterLockHealth::Ok) {
            /* Defensive: a health failure without a usable inspection. */
            inspection.health = MasterLockHealth::Unknown;
            inspection.unknown_cause = MasterLockUnknownCause::System;
            if (inspection.reason.empty()) {
                inspection.reason = "master lock operation failed";
            }
        }
        throw_lock_health(inspection);
    }
    }
}

} // namespace detail

/*
 * Logical master semaphore (keyed by shared-memory id). create/destroy
 * manage the flock.bin side; master_lock/master_unlock take/release the
 * lock and surface failures through the exception contract above.
 */
inline int32_t create(int32_t key)
{
    return hako_sem_flock_create(key);
}

inline void destroy(int32_t sem_id)
{
    hako_sem_flock_destroy(sem_id);
}

inline void master_lock(int32_t sem_id)
{
    hako_master_lock_inspection raw{};
    const int32_t outcome = hako_sem_flock_master_lock(sem_id, &raw);
    detail::check_master_lock_outcome(outcome, raw);
}

inline void master_unlock(int32_t sem_id)
{
    hako_master_lock_inspection raw{};
    const int32_t outcome = hako_sem_flock_master_unlock(sem_id, &raw);
    detail::check_master_lock_outcome(outcome, raw);
}

} // namespace hako::utils::sem::flock

#endif /* _HAKO_ABI_MASTER_LOCK_HPP_ */
"#;
    write_if_changed(&abi_include_dir.join("hako_abi_master_lock.hpp"), master_lock);

    // The shared-memory region C++ face. The mapping bookkeeping (per-key
    // region map, meta header validation, flock master lock) lives behind
    // the opaque `hako_shm_handle` in the Rust core; this header is the
    // historical HakoSharedMemory interface + the mmap backend + the
    // factory (used to be hako_shared_memory.hpp class +
    // hako_shared_memory_mmap.hpp + hako_shared_memory_factory.hpp +
    // src/hako_shared_memory.cpp). Header-only: no consumer compiles a
    // shim translation unit anymore.
    let shared_memory = r#"/*
 * hako_abi_shared_memory_cpp.hpp — shared-memory region C++ face over the Rust core.
 *
 * **GENERATED — do not edit.** Emitted by hakoniwa-core-rs `build.rs`. The
 * segment bookkeeping (mmap, meta header magic/version/data_size
 * validation, per-key region map, flock master lock) lives in
 * libhakoniwa_core.so behind the opaque `hako_shm_handle`
 * (hako_core.h hako_shm_*). This header keeps the historical
 * HakoSharedMemory interface (and its exception contract) for the pro
 * layer: one instance == one handle == one region map, matching the old
 * per-object `shared_memory_map_` layout.
 */
#ifndef _HAKO_ABI_SHARED_MEMORY_CPP_HPP_
#define _HAKO_ABI_SHARED_MEMORY_CPP_HPP_

/* Generated by cbindgen from the Rust core (hakoniwa-core-rs/build.rs). */
#include "hako_core.h"
/* On-disk meta header (SharedMemoryMetaDataType) + HAKO_SHM_MAGIC /
 * HAKO_SHM_LAYOUT_VERSION constants (Rust-owned layout). */
#include "hako_abi_shared_memory.hpp"
/* Master-lock outcome -> exception mapping (MasterLockStateError /
 * HakoFlockWaitError) used by lock_memory/unlock_memory. */
#include "hako_abi_master_lock.hpp"

#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <iostream>
#include <memory>
#include <string>

/*
 * The generated constants live in `hako::utils` (the meta struct's own
 * namespace). The old header exposed them as global macros, and the pro
 * command layer (hako-cmd / runtime_recovery / probe tests) references them
 * unqualified, so keep them reachable at global scope.
 */
using hako::utils::HAKO_SHM_LAYOUT_VERSION;
using hako::utils::HAKO_SHM_MAGIC;

namespace hako::utils {

    /*
     * Backend interface used by the pro layer. Hand-written contract: a C++
     * abstract class (no Rust counterpart) — the concrete mmap backend
     * below forwards to the Rust region API through the flat C ABI.
     */
    class HakoSharedMemory {
    public:
        virtual ~HakoSharedMemory() {}

        virtual int32_t create_memory(int32_t key, size_t size) = 0;
        virtual void* load_memory(int32_t key, size_t size) = 0;

        virtual void* lock_memory(int32_t key) = 0;
        virtual void unlock_memory(int32_t key) = 0;
        virtual void destroy_memory(int32_t key) = 0;

        virtual int32_t get_semid(int32_t key) = 0;

    };

    /*
     * File-backed shared-memory segment served by the Rust core.
     */
    class HakoSharedMemoryMmap : public HakoSharedMemory {
    public:
        HakoSharedMemoryMmap()
            : handle_(hako_shm_open())
        {
            if (handle_ == nullptr) {
                std::cerr << "ERROR: hako_shm_open() returned null" << std::endl;
            }
        }
        virtual ~HakoSharedMemoryMmap() override
        {
            if (handle_ != nullptr) {
                hako_shm_close(handle_);
                handle_ = nullptr;
            }
        }

        HakoSharedMemoryMmap(const HakoSharedMemoryMmap&) = delete;
        HakoSharedMemoryMmap& operator=(const HakoSharedMemoryMmap&) = delete;

        virtual int32_t create_memory(int32_t key, size_t size) override
        {
            if (!hako_shm_create_memory(handle_, "mmap", key, size)) {
                std::printf("ERROR: create_memory() failed key=%d size=%zu\n", key, size);
                return -1;
            }
            return 0;
        }
        virtual void* load_memory(int32_t key, size_t size) override
        {
            if (size == 0) {
                return nullptr;
            }
            return hako_shm_load_memory(handle_, "mmap", key, size);
        }

        virtual void* lock_memory(int32_t key) override
        {
            uint8_t *payload = hako_shm_payload_ptr(handle_, key);
            if (payload == nullptr) {
                std::printf("ERROR: shared memory key not found: key=%d\n", key);
                return nullptr;
            }
            /* Outcome-returning lock so health failures / bounded-wait ends
             * become the C++ exceptions instead of aborting inside the Rust
             * core. */
            hako_master_lock_inspection raw{};
            const int32_t outcome =
                hako_sem_flock_master_lock(get_semid(key), &raw);
            sem::flock::detail::check_master_lock_outcome(outcome, raw);
            return payload;
        }
        virtual void unlock_memory(int32_t key) override
        {
            if (hako_shm_payload_ptr(handle_, key) == nullptr) {
                std::printf("ERROR: shared memory key not found: key=%d\n", key);
                return;
            }
            hako_master_lock_inspection raw{};
            const int32_t outcome =
                hako_sem_flock_master_unlock(get_semid(key), &raw);
            sem::flock::detail::check_master_lock_outcome(outcome, raw);
        }
        virtual void destroy_memory(int32_t key) override
        {
            if (!hako_shm_destroy_memory(handle_, key)) {
                std::printf("ERROR: shared memory key not found: key=%d\n", key);
            }
        }

        virtual int32_t get_semid(int32_t key) override
        {
            return hako_shm_get_semid(handle_, key);
        }

    private:
        hako_shm_handle *handle_;
    };

    /*
     * Factory. The Rust core serves the file-backed mmap backend only; the
     * historical "shm" (System V) default of the C++ core config maps onto
     * it, matching the Rust core's shm_type handling (AGENTS.md §1).
     */
    inline std::shared_ptr<HakoSharedMemory> hako_shared_memory_create(
        const std::string& type)
    {
        if ((type == "mmap") || (type == "shm")) {
            return std::make_shared<HakoSharedMemoryMmap>();
        }
        std::cout << "Error: Invalid shared memory type: " << type << std::endl;
        return nullptr;
    }

} // namespace hako::utils

#endif /* _HAKO_ABI_SHARED_MEMORY_CPP_HPP_ */
"#;
    write_if_changed(&abi_include_dir.join("hako_abi_shared_memory_cpp.hpp"), shared_memory);

    let clock = "/*
 * hako_abi_clock.hpp — wall-clock microsecond helpers over the Rust core.
 *
 * **GENERATED — do not edit.** Same names as the deleted hand-written
 * `utils/hako_clock.hpp`; the implementation (CLOCK_REALTIME / performance
 * counter parity) lives in `hako::utils::hako_clock` inside the core.
 */
#ifndef _HAKO_ABI_CLOCK_HPP_
#define _HAKO_ABI_CLOCK_HPP_

/* Generated by cbindgen from the Rust core (hakoniwa-core-rs/build.rs). */
#include \"hako_core.h\"
#include \"types/hako_types.hpp\"

static inline HakoTimeType hako_get_clock()
{
    return (HakoTimeType)hako_clock_now_usec();
}

static inline bool hako_clock_is_timeout(HakoTimeType check_time, HakoTimeType timeout)
{
    return hako_clock_is_timeout_usec((int64_t)check_time, (int64_t)timeout);
}

#endif /* _HAKO_ABI_CLOCK_HPP_ */
";
    write_if_changed(&abi_include_dir.join("hako_abi_clock.hpp"), clock);

    let string = "/*
 * hako_abi_string.hpp — fixed-string converters over the Rust core.
 *
 * **GENERATED — do not edit.** Same signatures as the deleted hand-written
 * `utils/hako_string.{hpp,cpp}`; the byte-level `HakoFixedStringType`
 * handling lives in `hako::utils::hako_string` inside the core (over the
 * generated `hako_abi_types.hpp` layout).
 */
#ifndef _HAKO_ABI_STRING_HPP_
#define _HAKO_ABI_STRING_HPP_

/* Generated by cbindgen from the Rust core (hakoniwa-core-rs/build.rs). */
#include \"hako_core.h\"
#include \"hako_abi_config.hpp\"
#include \"hako_abi_types.hpp\"
#include \"data/hako_base_data.hpp\"

#include <memory>
#include <string>

namespace hako::utils {

inline std::shared_ptr<std::string> hako_fixed2string(const HakoFixedStringType &str)
{
    char buffer[HAKO_FIXED_STRLEN_MAX + 1];
    const int32_t written = hako_fixed_to_utf8(
        static_cast<const void*>(&str), buffer, sizeof(buffer));
    HAKO_ASSERT(written >= 0);
    (void)written;
    return std::make_shared<std::string>(buffer);
}

inline void hako_string2fixed(const std::string &src, HakoFixedStringType &dst)
{
    HakoFixedStringType tmp;
    const bool ok = hako_utf8_to_fixed(src.c_str(), static_cast<void*>(&tmp));
    /* The hand-written version asserted on overflow; the FFI records the
     * reason in hako_last_error_message — keep the same fail-stop shape. */
    HAKO_ASSERT(ok);
    (void)ok;
    dst = tmp;
}

} // namespace hako::utils

#endif /* _HAKO_ABI_STRING_HPP_ */
";
    write_if_changed(&abi_include_dir.join("hako_abi_string.hpp"), string);

    let runtime_config = "/*
 * hako_abi_runtime_config.hpp — runtime-config accessors over the Rust core.
 *
 * **GENERATED — do not edit.** Replaces the hand-written
 * `utils/hako_config_loader.hpp`: the lookup order (HAKO_CONFIG_PATH,
 * ~/.hakoniwa/cpp_core_config.json, system default), `~` expansion and the
 * mmap-directory creation are owned by `hako::utils::hako_config_loader` in
 * the core, so C++/Python/Node all resolve the same values the same way.
 */
#ifndef _HAKO_ABI_RUNTIME_CONFIG_HPP_
#define _HAKO_ABI_RUNTIME_CONFIG_HPP_

/* Generated by cbindgen from the Rust core (hakoniwa-core-rs/build.rs). */
#include \"hako_core.h\"

#include <string>

namespace hako::utils {

/* true when the runtime config file was found and parsed. */
inline bool hako_config_is_loaded()
{
    return ::hako_config_is_loaded();
}

/* Resolved default config path (diagnostics). */
inline std::string hako_config_default_path()
{
    char buffer[4096];
    if (hako_config_get_default_path(buffer, sizeof(buffer)) < 0) {
        return std::string();
    }
    return std::string(buffer);
}

/* Resolved core_mmap_path (expanded, trimmed, directory created). On
 * failure returns false with the diagnostic in `reason` — the same
 * fail-stop contract as the deleted hako_core_mmap_path(path, reason). */
inline bool hako_core_mmap_path(std::string &mmap_path, std::string &reason)
{
    char buffer[4096];
    if (!hako_config_get_core_mmap_path(buffer, sizeof(buffer))) {
        char msg[512];
        hako_last_error_message(msg, sizeof(msg));
        reason = msg;
        return false;
    }
    mmap_path = buffer;
    return true;
}

/* Raw core_mmap_path value (expanded, no directory creation) for the
 * hako-cmd diagnostics that read the config without initialising. */
inline bool hako_config_raw_mmap_path(std::string &mmap_path)
{
    char buffer[4096];
    if (!hako_config_get_raw_mmap_path(buffer, sizeof(buffer))) {
        return false;
    }
    mmap_path = buffer;
    return true;
}

/* Configured shm_type; empty when the key is absent (caller applies the
 * documented default). */
inline std::string hako_config_shm_type()
{
    char buffer[256];
    if (!hako_config_get_shm_type(buffer, sizeof(buffer))) {
        return std::string();
    }
    return std::string(buffer);
}

/* Configured asset_timeout_usec; false when missing / not a number. */
inline bool hako_config_asset_timeout_usec(int64_t &timeout_usec)
{
    return hako_config_get_asset_timeout_usec(&timeout_usec);
}

} // namespace hako::utils

#endif /* _HAKO_ABI_RUNTIME_CONFIG_HPP_ */
";
    write_if_changed(&abi_include_dir.join("hako_abi_runtime_config.hpp"), runtime_config);

    let controllers = r#"/*
 * hako_abi_controllers.hpp — header-only C++ adapters implementing the
 * hako::IHako*Controller interfaces over the flat C ABI.
 *
 * **GENERATED — do not edit.** Emitted by hakoniwa-core-rs `build.rs` from
 * the controller FFI surface (`src/api/hako_controller_ffi.rs`, declarations
 * in `hako_core.h`). These replace the hand-written cxx-backed shims: every
 * method forwards to `libhakoniwa_core.so` through plain `extern "C"` calls,
 * so *no* extra .cpp file is compiled into any consumer (`hako`, `shakoc`,
 * `conductor`, ...) and no `rust::` runtime types cross the boundary.
 *
 * The Rust controllers are process-lifetime singletons behind opaque
 * handles; the handles are never freed here. A null handle (master segment
 * unavailable) degrades to the documented failure values, mirroring the
 * previous shim exactly.
 */
#ifndef _HAKO_ABI_CONTROLLERS_HPP_
#define _HAKO_ABI_CONTROLLERS_HPP_

/* Generated by cbindgen from the Rust core (hakoniwa-core-rs/build.rs). */
#include "hako_abi_config.hpp"
#include "hako_asset.hpp"
#include "hako_core.h"
#include "hako_log.hpp"
#include "hako_master.hpp"
#include "hako_simevent.hpp"

#include <cstdint>
#include <iostream>
#include <memory>
#include <string>
#include <vector>

/* The pro layer owns the PDU load trigger (fires the C++ extension hook);
 * forward-declared to avoid pulling the whole pro header into the adapter. */
namespace hako::data::pro {
void trigger_pdu_data_load();
}

namespace hako {

/*
 * IHakoMasterController over the flat C ABI.
 */
class HakoMasterController : public IHakoMasterController {
public:
    HakoMasterController() : master_(hako_master_controller())
    {
        if (master_ == nullptr) {
            std::cerr << "ERROR: Rust hako_master_controller() returned null"
                      << std::endl;
        }
    }
    ~HakoMasterController() override = default;

    bool execute() override
    {
        if (master_ == nullptr) return false;
        return hako_ctl_master_execute(master_);
    }
    void set_config_simtime(HakoTimeType max_delay_time_usec,
                            HakoTimeType delta_time_usec) override
    {
        if (master_ == nullptr) return;
        hako_ctl_master_set_config_simtime(master_,
            static_cast<int64_t>(max_delay_time_usec),
            static_cast<int64_t>(delta_time_usec));
    }
    HakoTimeType get_max_deltay_time_usec() override
    {
        if (master_ == nullptr) return 0;
        return static_cast<HakoTimeType>(hako_ctl_master_get_max_deltay_time_usec(master_));
    }
    HakoTimeType get_delta_time_usec() override
    {
        if (master_ == nullptr) return 0;
        return static_cast<HakoTimeType>(hako_ctl_master_get_delta_time_usec(master_));
    }

private:
    /* Opaque handle to the Rust process-lifetime singleton. Never freed. */
    hako_master_handle *master_;
};

/*
 * IHakoSimulationEventController over the flat C ABI.
 */
class HakoSimeventController : public IHakoSimulationEventController {
public:
    HakoSimeventController() : simevent_(hako_simevent_controller())
    {
        if (simevent_ == nullptr) {
            std::cerr << "ERROR: Rust hako_simevent_controller() returned null"
                      << std::endl;
        }
    }
    ~HakoSimeventController() override = default;

    HakoSimulationStateType state() override
    {
        if (simevent_ == nullptr) {
            return HakoSimulationStateType_Stopped;
        }
        return static_cast<HakoSimulationStateType>(hako_ctl_simevent_state(simevent_));
    }
    bool start() override
    {
        if (simevent_ == nullptr) return false;
        return hako_ctl_simevent_start(simevent_);
    }
    bool stop() override
    {
        if (simevent_ == nullptr) return false;
        return hako_ctl_simevent_stop(simevent_);
    }
    bool reset() override
    {
        if (simevent_ == nullptr) return false;
        return hako_ctl_simevent_reset(simevent_);
    }
    bool assets(std::vector<std::shared_ptr<std::string>> & asset_list) override
    {
        if (simevent_ == nullptr) return false;
        /* The flat ABI crosses no Vec: count + per-index copy instead. */
        const int32_t count = hako_ctl_simevent_asset_count(simevent_);
        char name[HAKO_FIXED_STRLEN_MAX + 1];
        for (int32_t i = 0; i < count; i++) {
            if (!hako_ctl_simevent_asset_name_at(simevent_, i, name, sizeof(name))) {
                continue;
            }
            asset_list.push_back(std::make_shared<std::string>(name));
        }
        return true;
    }
    HakoPduChannelIdType get_pdu_channel(
        const std::string& asset_name, HakoPduChannelIdType channel_id) override
    {
        if (simevent_ == nullptr) return -1;
        return hako_ctl_simevent_get_pdu_channel(
            simevent_, asset_name.c_str(), channel_id);
    }
    bool write_pdu(
        HakoPduChannelIdType channel_id, const char *pdu_data, size_t len) override
    {
        if (simevent_ == nullptr) return false;
        return hako_ctl_simevent_write_pdu(simevent_, channel_id,
            reinterpret_cast<const uint8_t*>(pdu_data), len);
    }
    bool read_pdu(
        HakoPduChannelIdType channel_id, char *pdu_data, size_t len) override
    {
        if (simevent_ == nullptr) return false;
        return hako_ctl_simevent_read_pdu(simevent_, channel_id,
            reinterpret_cast<uint8_t*>(pdu_data), len);
    }
    size_t pdu_size(HakoPduChannelIdType channel_id) override
    {
        if (simevent_ == nullptr) return 0;
        return hako_ctl_simevent_pdu_size(simevent_, channel_id);
    }
    void print_master_data() override
    {
        if (simevent_ == nullptr) return;
        hako_ctl_simevent_print_master_data(simevent_);
    }
    void print_memory_log() override
    {
        if (simevent_ == nullptr) return;
        hako_ctl_simevent_print_memory_log(simevent_);
    }

private:
    /* Opaque handle to the Rust process-lifetime singleton. Never freed. */
    hako_simevent_handle *simevent_;
};

/*
 * IHakoAssetController over the flat C ABI.
 */
class HakoAssetController : public IHakoAssetController {
public:
    HakoAssetController() : asset_(hako_asset_controller())
    {
        if (asset_ == nullptr) {
            std::cerr << "ERROR: Rust hako_asset_controller() returned null"
                      << std::endl;
        }
    }
    ~HakoAssetController() override = default;

    bool asset_register(const std::string & name, AssetCallbackType &callbacks) override
    {
        if (asset_ == nullptr) return false;
        /* The three `void (*)()` slots cross as uintptr_t; 0 means "none". */
        return hako_ctl_asset_register(asset_, name.c_str(),
            reinterpret_cast<std::uintptr_t>(callbacks.start),
            reinterpret_cast<std::uintptr_t>(callbacks.stop),
            reinterpret_cast<std::uintptr_t>(callbacks.reset));
    }
    bool asset_register_polling(const std::string & name) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_register_polling(asset_, name.c_str());
    }
    HakoSimulationAssetEventType asset_get_event(const std::string & name) override
    {
        if (asset_ == nullptr) return HakoSimulationAssetEventType_None;
        return static_cast<HakoSimulationAssetEventType>(
            hako_ctl_asset_get_event(asset_, name.c_str()));
    }
    bool asset_unregister(const std::string & name) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_unregister(asset_, name.c_str());
    }
    void notify_simtime(const std::string & name, HakoTimeType simtime) override
    {
        if (asset_ == nullptr) return;
        hako_ctl_asset_notify_simtime(asset_, name.c_str(),
            static_cast<int64_t>(simtime));
    }
    HakoTimeType get_worldtime() override
    {
        if (asset_ == nullptr) return 0;
        return static_cast<HakoTimeType>(hako_ctl_asset_get_worldtime(asset_));
    }
    HakoTimeType get_min_asset_time() override
    {
        if (asset_ == nullptr) return 0;
        return static_cast<HakoTimeType>(hako_ctl_asset_get_min_asset_time(asset_));
    }
    bool start_feedback(const std::string& asset_name, bool isOk) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_start_feedback(asset_, asset_name.c_str(), isOk);
    }
    bool stop_feedback(const std::string& asset_name, bool isOk) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_stop_feedback(asset_, asset_name.c_str(), isOk);
    }
    bool reset_feedback(const std::string& asset_name, bool isOk) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_reset_feedback(asset_, asset_name.c_str(), isOk);
    }
    bool create_pdu_channel(HakoPduChannelIdType channel_id, size_t pdu_size) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_create_pdu_channel(asset_, channel_id, pdu_size);
    }
    bool create_pdu_lchannel(const std::string& robo_name,
        HakoPduChannelIdType channel_id, size_t pdu_size) override
    {
        if (asset_ == nullptr) return false;
        /* Mirror HakoAssetControllerImpl::create_pdu_lchannel: the
         * HAKO_LOG_INFO goes through the C++ hako::log::add -> master lock,
         * so a dead master surfaces as the catchable MasterLockStateError
         * the runtime-error contract promises (the Rust-side log write does
         * not take the master lock). Keep the log *before* the FFI call. */
        HAKO_LOG_INFO("create pdu lchannel: robo_name=%s channel_id= %d pdu_size=%ld",
            robo_name.c_str(), channel_id, pdu_size);
        return hako_ctl_asset_create_pdu_lchannel(asset_, robo_name.c_str(), channel_id, pdu_size);
    }
    HakoPduChannelIdType get_pdu_channel(
        const std::string& robo_name, HakoPduChannelIdType channel_id) override
    {
        if (asset_ == nullptr) return -1;
        return static_cast<HakoPduChannelIdType>(
            hako_ctl_asset_get_pdu_channel(asset_, robo_name.c_str(), channel_id));
    }
    bool is_pdu_dirty(const std::string& asset_name, const std::string& robo_name,
        HakoPduChannelIdType channel_id) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_is_pdu_dirty(asset_, asset_name.c_str(),
            robo_name.c_str(), channel_id);
    }
    bool write_pdu(const std::string& asset_name, const std::string& robo_name,
        HakoPduChannelIdType channel_id, const char *pdu_data, size_t len) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_write_pdu(asset_, asset_name.c_str(), robo_name.c_str(),
            channel_id, reinterpret_cast<const uint8_t*>(pdu_data), len);
    }
    bool write_pdu_for_external(const std::string& robo_name,
        HakoPduChannelIdType channel_id, const char *pdu_data, size_t len) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_write_pdu_for_external(asset_, robo_name.c_str(),
            channel_id, reinterpret_cast<const uint8_t*>(pdu_data), len);
    }
    bool read_pdu(const std::string& asset_name, const std::string& robo_name,
        HakoPduChannelIdType channel_id, char *pdu_data, size_t len) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_read_pdu(asset_, asset_name.c_str(), robo_name.c_str(),
            channel_id, reinterpret_cast<uint8_t*>(pdu_data), len);
    }
    bool read_pdu_for_external(const std::string& robo_name,
        HakoPduChannelIdType channel_id, char *pdu_data, size_t len) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_read_pdu_for_external(asset_, robo_name.c_str(),
            channel_id, reinterpret_cast<uint8_t*>(pdu_data), len);
    }
    void notify_read_pdu_done(const std::string& asset_name) override
    {
        if (asset_ == nullptr) return;
        hako_ctl_asset_notify_read_pdu_done(asset_, asset_name.c_str());
    }
    void notify_write_pdu_done(const std::string& asset_name) override
    {
        if (asset_ == nullptr) return;
        hako_ctl_asset_notify_write_pdu_done(asset_, asset_name.c_str());
    }
    bool is_pdu_sync_mode(const std::string& asset_name) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_is_pdu_sync_mode(asset_, asset_name.c_str());
    }
    bool is_simulation_mode() override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_is_simulation_mode(asset_);
    }
    bool is_pdu_created() override
    {
        if (asset_ == nullptr) return false;
        /* The Rust controller only inspects the shared-memory asset_num and
         * never fires the C++ HakoPduData::load() extension hook that
         * populates HakoProData::service_table_ / recv_event_table_. Route
         * through the C++ trigger first (same answer, plus the load). */
        hako::data::pro::trigger_pdu_data_load();
        return hako_ctl_asset_is_pdu_created(asset_);
    }
    bool write_pdu_nolock(const std::string& robo_name,
        HakoPduChannelIdType channel_id, const char *pdu_data, size_t len) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_write_pdu_nolock(asset_, robo_name.c_str(),
            channel_id, reinterpret_cast<const uint8_t*>(pdu_data), len);
    }
    bool read_pdu_nolock(const std::string& robo_name,
        HakoPduChannelIdType channel_id, char *pdu_data, size_t len) override
    {
        if (asset_ == nullptr) return false;
        return hako_ctl_asset_read_pdu_nolock(asset_, robo_name.c_str(),
            channel_id, reinterpret_cast<uint8_t*>(pdu_data), len);
    }

#ifdef HAKO_CORE_EXTENSION
    bool register_asset_extension(
        std::shared_ptr<extension::IHakoAssetExtension> /*extension*/) override
    {
        /* The Rust-backed asset controller owns its pdu_data segment and
         * does not consult the C++ extension chain; kept for ABI parity. */
        return true;
    }
    std::shared_ptr<extension::IHakoAssetExtension> get_asset_extension() override
    {
        return nullptr;
    }
#endif

private:
    /* Opaque handle to the Rust process-lifetime singleton. Never freed. */
    hako_asset_handle *asset_;
};

} // namespace hako

#endif /* _HAKO_ABI_CONTROLLERS_HPP_ */
"#;
    write_if_changed(&abi_include_dir.join("hako_abi_controllers.hpp"), controllers);
}

/// Emit the pure-C ABI header (`hako_abi.h`), the multi-language source of truth.
///
/// Unlike `hako_core.h` (`language = "C++"`, aimed at the pro layer), this file
/// is plain C: cbindgen renders the `extern "C"` block behind
/// `#if defined(__cplusplus)` guards, and only C types cross the boundary. Any
/// future binding generator (Python `ctypes`/`cffi`, Node `napi-rs`/node-ffi,
/// C# P/Invoke, Java JNA, ...) consumes *this* header plus
/// `libhakoniwa_core.so`, so the public interface is defined once in Rust and
/// never hand-mirrored per language.
fn generate_multi_language_c_header(
    manifest_dir: &std::path::Path,
    config_path: &std::path::Path,
    abi_include_dir: &std::path::Path,
) {
    let mut config = cbindgen::Config::from_file(config_path)
        .expect("cbindgen.toml must exist next to Cargo.toml");
    config.language = cbindgen::Language::C;
    config.include_guard = Some("_HAKO_ABI_H_".to_string());
    config.header = Some(
        "/*\n * Hakoniwa core — language-neutral flat C ABI (source of truth).\n *\n\
         \x20* **GENERATED — do not edit.** cbindgen renders this from the Rust\n\
         \x20* `#[no_mangle] extern \"C\"` surface (hakoniwa-core-rs) during `cargo build`\n\
         \x20* (see `build.rs`). It is the *only* interface foreign languages bind to:\n\
         \x20* a generator needs just this header plus `libhakoniwa_core.so`.\n *\n\
         \x20* Conventions every binding must honor:\n\
         \x20*  - Opaque handles (`hako_*_handle`) are `void*`; only the matching\n\
         \x20*    `*_open`/`*_close` pair may create/destroy them.\n\
         \x20*  - Errors cross as outcome codes (0 / success); details via\n\
         \x20*    `hako_last_error_code` / `hako_last_error_message` so each language\n\
         \x20*    can raise its own exception type.\n\
         \x20*  - Strings are UTF-8 `char*`; output strings use a caller-owned buffer\n\
         \x20*    plus length. No panic ever crosses this boundary.\n */".to_string(),
    );
    // The C++ static_assert trailer is meaningless (and invalid) in pure C.
    config.trailer = None;
    let bindings = cbindgen::Builder::new()
        .with_crate(manifest_dir)
        .with_config(config)
        .generate()
        .expect("unable to generate the pure-C ABI header (hako_abi.h)");
    // `write_to_file` skips the rewrite when the content is unchanged, so a
    // no-op cargo build does not dirty the header mtime.
    bindings.write_to_file(abi_include_dir.join("hako_abi.h"));
}

/// Emit a `#define` for a build limit with an `#ifndef` guard.
///
/// The CMake project passes the same limits as `-D` compile definitions to
/// every C++ target, so a bare `#define` would clash with them; the guard
/// lets the command-line value win, matching the previous hand-written
/// `config/hako_config.hpp` behaviour.
fn emit_limit_define(out: &mut String, name: &str, default: usize) {
    let value = std::env::var(name).unwrap_or_else(|_| default.to_string());
    out.push_str(&format!(
        "#ifndef {name}\n#define {name} {value}\n#endif /* {name} */\n\n"
    ));
}

/// Generate the shared-memory ABI data headers from the Rust `repr(C)`
/// definitions.
///
/// The C++ pro layer used to hand-mirror every shared-memory struct
/// (`HakoMasterDataType`, `HakoAssetEntryType`, the shm meta header, the
/// global typedefs/enums, and the numeric config constants). Those mirrors
/// could (and did) drift from the Rust definitions that actually own the
/// layout. These headers are the data-type counterpart of `hako_core.h`:
/// cbindgen parses the individual Rust modules and the C++ side
/// (`sources/core/include/**` wrappers) `#include`s the result, so the C++
/// structs *are* the Rust structs.
///
/// Per-module generation uses `Builder::with_src` (single-file parse): types
/// defined in another module are emitted as bare names, which is exactly
/// what we want because each header lists its companion headers in the
/// `includes` config (include-guarded, so the order is safe).
#[allow(clippy::field_reassign_with_default)]
fn generate_abi_data_headers(abi_include_dir: &std::path::Path) {
    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());

    // ---- hako_abi_limits.h: build limits the C++ headers expand ----------
    //
    // cbindgen cannot evaluate `option_env!`, so the two overridable limits
    // are emitted here (guarded, env-aware) rather than as C++ constants.
    let mut limits = String::from(
        "/*\n * Build limits shared by the C++ pro layer and the Rust core.\n *\n\
         \x20* **GENERATED — do not edit.** Emitted by hakoniwa-core-rs `build.rs` from\n\
         \x20* the same env vars (`HAKO_DATA_MAX_ASSET_NUM` / `HAKO_PDU_CHANNEL_MAX`)\n\
         \x20* that CMake hands to cargo, so the C++ array dimensions always match the\n\
         \x20* layout compiled into libhakoniwa_core.so. The `#ifndef` guards let the\n\
         \x20* CMake `-D` compile definitions take precedence.\n */\n\n",
    );
    emit_limit_define(&mut limits, "HAKO_DATA_MAX_ASSET_NUM", 16);
    emit_limit_define(&mut limits, "HAKO_PDU_CHANNEL_MAX", 8192);
    write_if_changed(&abi_include_dir.join("hako_abi_limits.h"), &limits);

    // Header emitted per module: (src file, header name, include guard,
    // namespaces, exported items, companion includes).
    #[allow(clippy::type_complexity)]
    let modules: &[(&str, &str, &str, &[&str], &[&str], &[&str])] = &[
        // Global primitive types + the two simulation enums (no namespace,
        // mirrors the old C++ `types/hako_types.hpp`).
        (
            "src/types/hako_types.rs",
            "hako_abi_types.hpp",
            "_HAKO_ABI_TYPES_HPP_",
            &[],
            &[
                "HakoTimeType",
                "HakoAssetIdType",
                "HakoPduChannelIdType",
                "HakoFixedStringType",
                "AssetCallbackType",
                "HakoSimulationStateType",
                "HakoSimulationAssetEventType",
            ],
            &[],
        ),
        // Base shared-memory records in `hako::data` (old `data/hako_base_data.hpp`).
        (
            "src/data/hako_base_data.rs",
            "hako_abi_base_data.hpp",
            "_HAKO_ABI_BASE_DATA_HPP_",
            &["hako", "data"],
            &[
                "HakoTimeSetType",
                "HakoAssetType",
                "HakoAssetEntryType",
                "HakoAssetEventType",
                "HakoAssetEntryEventType",
                "HakoPduChannelType",
                "HakoPduChannelMapType",
                "HakoTimeModeType",
            ],
            &["hako_abi_types.hpp"],
        ),
        // Master-data structs in `hako::data` (old `data/hako_master_data.hpp`
        // typedefs). Needs the limit macros + the logger constants.
        (
            "src/data/hako_master_data.rs",
            "hako_abi_master_data.hpp",
            "_HAKO_ABI_MASTER_DATA_HPP_",
            &["hako", "data"],
            &[
                "HakoPduMetaDataType",
                "HakoLogDataType",
                "HakoMasterDataType",
            ],
            &[
                "hako_abi_limits.h",
                "hako_abi_config.hpp",
                "hako_abi_types.hpp",
                "hako_abi_base_data.hpp",
            ],
        ),
        // Numeric config constants (old `config/hako_config.hpp`, except the
        // `#ifndef`-guarded limits above and the string paths, which
        // cbindgen cannot emit and the C++ wrapper keeps by hand).
        (
            "src/config.rs",
            "hako_abi_config.hpp",
            "_HAKO_ABI_CONFIG_HPP_",
            &[],
            &[
                "HAKO_FIXED_STRLEN_MAX",
                "HAKO_ASSET_TIMEOUT_USEC",
                "HAKO_SHARED_MEMORY_BASE_ID",
                "HAKO_SHARED_MEMORY_ID_0",
                "HAKO_SHARED_MEMORY_ID_1",
                "HAKO_SHARED_MEMORY_ID_2",
                "HAKO_LOGGER_ENTRYSIZE",
                "HAKO_LOGGER_MAXSIZE",
                "HAKO_LOGGER_LOGNUM",
                "HAKO_LOGGER_ROTNUM",
                "HAKO_CONFIG_MAX_SEM",
            ],
            &["hako_abi_limits.h"],
        ),
        // On-disk mmap meta header + magic/version in `hako::utils`
        // (old `utils/hako_share/hako_shared_memory.hpp` typedef).
        (
            "src/hako/utils/hako_share/impl/hako_shared_memory_mmap.rs",
            "hako_abi_shared_memory.hpp",
            "_HAKO_ABI_SHARED_MEMORY_HPP_",
            &["hako", "utils"],
            &[
                "SharedMemoryMetaDataType",
                "HAKO_SHM_MAGIC",
                "HAKO_SHM_LAYOUT_VERSION",
            ],
            &[],
        ),
    ];

    for (src, header, guard, namespaces, items, includes) in modules {
        let mut cfg = cbindgen::Config::default();
        cfg.language = cbindgen::Language::Cxx;
        cfg.include_guard = Some((*guard).to_string());
        cfg.documentation = true;
        cfg.documentation_style = cbindgen::DocumentationStyle::C99;
        // Plain C enums with `EnumType_`-prefixed constants: the pro layer
        // consumes them unqualified (`HakoAssetType_Unknown`), matching the
        // old hand-written headers' naming scheme.
        cfg.enumeration.prefix_with_name = true;
        cfg.enumeration.enum_class = false;
        if !namespaces.is_empty() {
            cfg.namespaces = Some(namespaces.iter().map(|s| (*s).to_string()).collect());
        }
        cfg.export.include = items.iter().map(|s| (*s).to_string()).collect();
        cfg.includes = includes.iter().map(|s| (*s).to_string()).collect();
        cfg.header = Some(format!(
            "/*\n * {header} — Hakoniwa shared-memory ABI data types.\n *\n\
             \x20* **GENERATED — do not edit.** Produced by cbindgen from hakoniwa-core-rs\n\
             \x20* (`{src}`) during `cargo build` (see `build.rs`). The Rust `repr(C)`\n\
             \x20* definitions are the single source of truth for the shared-memory\n\
             \x20* layout; the C++ pro layer includes this header instead of mirroring\n\
             \x20* the structs by hand. Layout is pinned by tests/abi_layout.rs.\n */"
        ));
        let bindings = cbindgen::Builder::new()
            .with_src(manifest_dir.join(src))
            .with_config(cfg)
            .generate()
            .unwrap_or_else(|e| panic!("unable to generate {header} from {src}: {e:?}"));
        let mut text = Vec::new();
        bindings.write(&mut text);
        let text = apply_abi_field_renames(header, &String::from_utf8(text).unwrap());
        write_if_changed(&abi_include_dir.join(header), &text);

        // Regenerate whenever the parsed module changes.
        println!("cargo:rerun-if-changed={src}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}

/// Rename generated C++ struct fields to the names the core-cpp public
/// headers expose, so the pro layer keeps byte-identical source across both
/// backends.
///
/// The Rust field `HakoAssetEntryType::asset_type` is spelled `asset_type`
/// only because `type` is a reserved Rust keyword; core-cpp (and therefore
/// hakoniwa-core-pro's `dump_meta.cpp`, which prints `asset.type`) uses the
/// public name `type`. The byte offset and width are identical, so renaming
/// the *generated C++ declaration* is a pure spelling change — the layout is
/// still pinned by tests/abi_layout.rs on the Rust side (`asset_type`).
fn apply_abi_field_renames(header: &str, text: &str) -> String {
    if header != "hako_abi_base_data.hpp" {
        return text.to_string();
    }
    // The field appears exactly once, in HakoAssetEntryType.
    let renamed = text.replace("HakoAssetType asset_type;", "HakoAssetType type;");
    assert!(
        renamed != text,
        "hako_abi_base_data.hpp no longer contains `HakoAssetType asset_type;` — \
         the cbindgen output changed and the core-cpp field-name compat rename \
         (apply_abi_field_renames) must be updated, otherwise hakoniwa-core-pro's \
         dump_meta.cpp (asset.type) silently stops compiling."
    );
    renamed
}

/// Write `content` to `path` only when it differs, so a no-op cargo build
/// does not dirty the header mtimes (and trigger a full C++ rebuild).
fn write_if_changed(path: &std::path::Path, content: &str) {
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == content {
            return;
        }
    }
    std::fs::write(path, content).expect("cannot write generated header");
}
