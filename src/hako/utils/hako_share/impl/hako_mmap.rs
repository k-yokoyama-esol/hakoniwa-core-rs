//! mmap abstraction for the shared-memory backend.
//!
//! Ported from the C++ `hako_mmap.{hpp,cpp}` header. The C++ layer hides the
//! platform differences between POSIX `mmap`/`munmap` and the Windows file
//! mapping helpers behind a single [`HakoMmapObjectType`] handle. The handle is
//! a fat pointer: `mmap_addr` points at the mapped bytes while `obj` points at a
//! platform private struct that owns the backing file descriptor and size.
//!
//! This is the POSIX implementation (`O_CREAT`/`O_RDWR` + `mmap`). On non-POSIX
//! hosts the module still compiles but each entry point returns `null_mut()`
//! with a diagnostic, so callers can detect the unsupported path.

use std::os::raw::c_void;
use std::path::Path;

/// Opaque mmap handle. Mirrors the C++ `HakoMmapObjectType`.
///
/// Layout is part of the FFI contract: `mmap_addr` is the mapped pointer and
/// `obj` is a private pointer owned by this module. Never dereference `obj`
/// directly.
#[repr(C)]
pub struct HakoMmapObjectType {
    /// Pointer to the mapped bytes.
    pub mmap_addr: *mut c_void,
    /// Private pointer (file handle + size). Owned by this module.
    pub obj: *mut c_void,
}

impl HakoMmapObjectType {
    /// Mapped-bytes pointer of a live handle, or null when `handle` is null.
    ///
    /// Safe funnel for the raw-handle read: the only unsafety is turning a
    /// non-null handle into a reference, valid for handles returned by
    /// [`hako_mmap_create`]/[`hako_mmap_open`] that are not yet destroyed.
    // The deref sits inside a guarded `unsafe` block after the null check, so
    // the signature stays a safe `fn` (mirrors the C++ accessor style).
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    #[inline]
    pub fn addr(handle: *mut HakoMmapObjectType) -> *mut c_void {
        if handle.is_null() {
            std::ptr::null_mut()
        } else {
            // SAFETY: non-null `handle` is a live handle from hako_mmap_create /
            // hako_mmap_open and not yet destroyed (module FFI contract).
            unsafe { (*handle).mmap_addr }
        }
    }
}

// The C++ `HakoMmapFileHandleObjectType` owns the fd and size and is pointed to
// by `HakoMmapObjectType::obj`. Rust owns the whole handle for its lifetime.
// Only the POSIX backend has a live file-descriptor handle to own.
#[cfg(unix)]
#[repr(C)]
struct HakoMmapFileHandleObject {
    fd: i32,
    size: usize,
    /// Mapped pointer, stored so `close`/`destroy` don't trust a caller ptr.
    mmap_addr: *mut c_void,
}

/// Create (or grow) the file-backed mmap at `filepath`.
///
/// Mirrors the C++ `hako_mmap_create`. Creates the file if it does not exist
/// (or is too small) and truncates it to `size`. Returns a handle on success
/// or `null_mut()` on failure.
///
/// # Safety
/// The returned handle points at unmanaged OS resources. The caller must
/// release it with [`hako_mmap_destroy`].
#[cfg(unix)]
pub unsafe fn hako_mmap_create(filepath: &Path, size: usize) -> *mut HakoMmapObjectType {
    let c_path = std::ffi::CString::new(filepath.to_str().unwrap_or_default())
        .expect("file path contains a NUL byte");

    // If the file exists but is too small, behave like a fresh create.
    let need_create = match std::fs::metadata(filepath) {
        Ok(st) => (st.len() as usize) < size,
        Err(_) => true,
    };

    if need_create {
        let fd = libc::open(
            c_path.as_ptr(),
            libc::O_CREAT | libc::O_TRUNC | libc::O_RDWR,
            0o644,
        );
        if fd < 0 {
            eprintln!("ERROR: can not create mmap file: {}", filepath.display());
            return std::ptr::null_mut();
        }
        let ret = libc::ftruncate(fd, size as libc::off64_t);
        if ret != 0 {
            eprintln!(
                "ERROR: can not set size of mmap file: {}",
                filepath.display()
            );
            libc::close(fd);
            return std::ptr::null_mut();
        }
        libc::close(fd);
    }

    let fd = libc::open(c_path.as_ptr(), libc::O_RDWR);
    if fd < 0 {
        eprintln!("ERROR: can not open mmap file: {}", filepath.display());
        return std::ptr::null_mut();
    }

    let mmap_addr = libc::mmap(
        std::ptr::null_mut(),
        size,
        libc::PROT_READ | libc::PROT_WRITE,
        libc::MAP_SHARED,
        fd,
        0,
    );
    if std::ptr::eq(mmap_addr, libc::MAP_FAILED) {
        eprintln!("ERROR: mmap() failed for {}", filepath.display());
        libc::close(fd);
        return std::ptr::null_mut();
    }

    // Own a real `HakoMmapObjectType` (correct C++ layout: `mmap_addr`@0,
    // private `obj` pointer@8) and stash a leaked file-handle object in `obj`.
    let obj = Box::into_raw(Box::new(HakoMmapFileHandleObject {
        fd,
        size,
        mmap_addr,
    })) as *mut c_void;
    Box::into_raw(Box::new(HakoMmapObjectType { mmap_addr, obj }))
}

/// Open an existing file-backed mmap.
///
/// Mirrors the C++ `hako_mmap_open`. The file must already exist; returns
/// `null_mut()` if it cannot be opened. Returns a handle on success.
///
/// # Safety
/// The returned handle points at unmanaged OS resources. The caller must
/// release it with [`hako_mmap_destroy`].
#[cfg(unix)]
pub unsafe fn hako_mmap_open(filepath: &Path) -> *mut HakoMmapObjectType {
    let c_path = std::ffi::CString::new(filepath.to_str().unwrap_or_default())
        .expect("file path contains a NUL byte");

    let size = std::fs::metadata(filepath)
        .map(|m| m.len() as usize)
        .unwrap_or(0);
    if size == 0 {
        eprintln!("ERROR: mmap file is empty: {}", filepath.display());
        return std::ptr::null_mut();
    }

    let fd = libc::open(c_path.as_ptr(), libc::O_RDWR);
    if fd < 0 {
        eprintln!("ERROR: can not open mmap file: {}", filepath.display());
        return std::ptr::null_mut();
    }

    let mmap_addr = libc::mmap(
        std::ptr::null_mut(),
        size,
        libc::PROT_READ | libc::PROT_WRITE,
        libc::MAP_SHARED,
        fd,
        0,
    );
    if std::ptr::eq(mmap_addr, libc::MAP_FAILED) {
        eprintln!("ERROR: mmap() failed for {}", filepath.display());
        libc::close(fd);
        return std::ptr::null_mut();
    }

    // Own a real `HakoMmapObjectType` (correct C++ layout: `mmap_addr`@0,
    // private `obj` pointer@8) and stash a leaked file-handle object in `obj`.
    let obj = Box::into_raw(Box::new(HakoMmapFileHandleObject {
        fd,
        size,
        mmap_addr,
    })) as *mut c_void;
    Box::into_raw(Box::new(HakoMmapObjectType { mmap_addr, obj }))
}

/// Close (unmap) a handle.
///
/// Mirrors the C++ `hako_mmap_close`. Unmaps the region and closes the backing
/// file descriptor, then frees the private handle object.
///
/// # Safety
/// `handle` must be a valid pointer returned by [`hako_mmap_create`] or
/// [`hako_mmap_open`], and must not have been destroyed already.
#[cfg(unix)]
pub unsafe fn hako_mmap_close(handle: *mut HakoMmapObjectType) {
    if handle.is_null() {
        return;
    }
    let addr = (*handle).mmap_addr;
    let obj = (*handle).obj;
    if !addr.is_null() && !std::ptr::eq(addr, libc::MAP_FAILED) {
        libc::munmap(addr, size_of_handle(obj));
    }
    if let Some(fd) = handle_fd(obj) {
        libc::close(fd);
    }
    // Free the leaked file-handle object, then the outer handle box.
    free_file_handle(obj);
    let _ = Box::from_raw(handle);
}

/// Destroy (close + free) a handle.
///
/// Mirrors the C++ `hako_mmap_destroy`.
///
/// # Safety
/// `handle` must be a valid pointer returned by [`hako_mmap_create`] or
/// [`hako_mmap_open`], and must not be null.
#[cfg(unix)]
pub unsafe fn hako_mmap_destroy(handle: *mut HakoMmapObjectType) {
    if handle.is_null() {
        return;
    }
    hako_mmap_close(handle);
}

/// Size of a leaked file-handle object, inferred via the live handle.
#[cfg(unix)]
fn size_of_handle(obj: *mut c_void) -> usize {
    if obj.is_null() {
        0
    } else {
        // SAFETY: `obj` points at a live leaked `HakoMmapFileHandleObject`.
        let handle = unsafe { &*(obj as *const HakoMmapFileHandleObject) };
        handle.size
    }
}

/// Read the live file descriptor from a leaked handle object's `fd` slot.
#[cfg(unix)]
fn handle_fd(obj: *mut c_void) -> Option<i32> {
    if obj.is_null() {
        return None;
    }
    // SAFETY: `obj` points at a live leaked `HakoMmapFileHandleObject`.
    let handle = unsafe { &*(obj as *const HakoMmapFileHandleObject) };
    Some(handle.fd)
}

/// Free a leaked file handle object previously boxed into a raw pointer.
///
/// # Safety
/// `ptr` must be a raw pointer produced by [`Box::into_raw`] on a
/// `HakoMmapFileHandleObject` and not yet freed.
#[cfg(unix)]
unsafe fn free_file_handle(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let _ = Box::from_raw(ptr as *mut HakoMmapFileHandleObject);
}

/// Non-POSIX stubs so the module compiles everywhere.
///
/// The live shared-memory path uses `memmap2` (`src/share/hako_shared_memory.rs`);
/// this C++-parity `mmap(2)` shim only has a POSIX implementation. On other
/// hosts each entry point reports the unsupported path and returns
/// `null_mut()`, exactly as the module documentation promises, so callers can
/// detect the failure.
#[cfg(not(unix))]
pub unsafe fn hako_mmap_create(filepath: &Path, _size: usize) -> *mut HakoMmapObjectType {
    eprintln!(
        "ERROR: mmap backend is not supported on this platform: {}",
        filepath.display()
    );
    std::ptr::null_mut()
}

#[cfg(not(unix))]
pub unsafe fn hako_mmap_open(filepath: &Path) -> *mut HakoMmapObjectType {
    eprintln!(
        "ERROR: mmap backend is not supported on this platform: {}",
        filepath.display()
    );
    std::ptr::null_mut()
}

#[cfg(not(unix))]
pub unsafe fn hako_mmap_close(_handle: *mut HakoMmapObjectType) {}

#[cfg(not(unix))]
pub unsafe fn hako_mmap_destroy(_handle: *mut HakoMmapObjectType) {}
