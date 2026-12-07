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

    generate_abi_data_headers(&abi_include_dir);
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
        bindings.write_to_file(abi_include_dir.join(header));

        // Regenerate whenever the parsed module changes.
        println!("cargo:rerun-if-changed={src}");
    }
    println!("cargo:rerun-if-changed=build.rs");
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
