//! Build script for the cxx FFI bridge.
//!
//! cxx is a macro-only crate: the `#[cxx::bridge]` module generates a C++
//! header (`bridge.h`) and a C++ translation unit (`bridge.cc`) plus a small
//! shim that forwards Rust `extern "C"` symbols. That generated C++ must be
//! compiled into the shared library `libhakoniwa_core.so`, and the header must
//! be reachable from the C++ shakoc/conductor sources that `#include` it.
//!
//! `cxx_build::bridge()` returns a [`cxx_build::Builder`] whose output
//! directories are:
//!
//! * header:   `target/<profile>/build/<crate>/*/out/cxxbridge/include/...`
//! * sources:  `target/<profile>/build/<crate>/*/src/...`
//!
//! We compile the bridge directly into this crate's cdylib (the C++ glue only
//! needs to live alongside the Rust symbols), and re-export the generated
//! header path via the `HAKO_CXXBRIDGE_INCLUDE_DIR` env var so the host CMake
//! project can point `target_include_directories` at it.

fn main() {
    // Emit the `extern "C"` shim functions from the bridge module. This
    // registers the bridge's `#[cxx::bridge]` module and compiles the
    // supporting C++ into the crate. The header path is exported through the
    // CARGO_MANIFEST_DIR build script output env var.
    cxx_build::bridge("src/api/hako_bridge.rs")
        .file("bridge.cc")
        .flag_if_supported("-std=c++17")
        .compile("cxxbridge");

    // Re-run only when the bridge module or its header changes.
    println!("cargo:rerun-if-changed=src/api/hako_bridge.rs");
    println!("cargo:rerun-if-changed=build.rs");

    // The build limits are read via `option_env!` in src/config.rs; without
    // these directives cargo does not track them, so changing
    // HAKO_DATA_MAX_ASSET_NUM / HAKO_PDU_CHANNEL_MAX in the environment would
    // silently keep the stale layout (ABI mismatch with the C++ side).
    println!("cargo:rerun-if-env-changed=HAKO_DATA_MAX_ASSET_NUM");
    println!("cargo:rerun-if-env-changed=HAKO_PDU_CHANNEL_MAX");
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

    // Expose the generated C++ header include path to the host build system.
    let out_dir = std::env::var("OUT_DIR").unwrap();
    let include_dir = std::path::Path::new(&out_dir)
        .join("cxxbridge")
        .join("include")
        .to_string_lossy()
        .into_owned();
    println!("cargo:rustc-env=HAKO_CXXBRIDGE_INCLUDE_DIR={include_dir}");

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
/// include path of every C++ consumer, mirroring the stable
/// `target/cxxbridge` path used for the cxx headers.
fn generate_c_abi_header() {
    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    // OUT_DIR = <target>/<profile>/build/<pkg>/<hash>/out -> <target>.
    let target_dir = std::path::Path::new(&std::env::var("OUT_DIR").unwrap())
        .ancestors()
        .nth(5)
        .expect("OUT_DIR is not under the cargo target directory")
        .to_path_buf();
    let abi_include_dir = target_dir.join("hako-abi").join("include");
    std::fs::create_dir_all(&abi_include_dir).expect("cannot create hako-abi include dir");

    let lib = cbindgen::Builder::new()
        .with_crate(&manifest_dir)
        .with_config(
            cbindgen::Config::from_file(manifest_dir.join("cbindgen.toml")).expect(
                "cbindgen.toml must exist next to Cargo.toml (it defines the pro-layer ABI header)",
            ),
        )
        .generate()
        .expect("unable to generate the C ABI header from the Rust sources");
    lib.write_to_file(abi_include_dir.join("hako_core.h"));

    // Regenerate whenever the FFI surface or the generator config changes.
    println!("cargo:rerun-if-changed=src/api/hako_core_ffi.rs");
    println!("cargo:rerun-if-changed=src/data/hako_pdu_hooks.rs");
    println!("cargo:rerun-if-changed=cbindgen.toml");

    // Mirror the cxx include-dir export so the host build system (and any
    // `cargo`-only consumer) can locate the generated header.
    let abi_include = abi_include_dir.to_string_lossy().into_owned();
    println!("cargo:rustc-env=HAKO_ABI_INCLUDE_DIR={abi_include}");
}
