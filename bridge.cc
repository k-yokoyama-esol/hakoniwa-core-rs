// Placeholder translation unit for the cxx FFI bridge.
//
// cxx_build::bridge() (see build.rs) compiles the C++ header and the generated
// cxx C++ sources into this crate's shared library. An extra translation unit
// named "bridge.cc" is requested via Builder::file(), so a placeholder lives
// here. Any hand-written C++ glue for the cxx bridge (e.g. C++ types that must
// be instantiated from Rust, or additional C++ helpers) goes in this file.
