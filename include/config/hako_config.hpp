#ifndef _HAKO_CONFIG_HPP_
#define _HAKO_CONFIG_HPP_

/*
 * Build-time configuration constants for the pro layer.
 *
 * The numeric constants are GENERATED from the Rust core (the owner of the
 * shared-memory layout) during `cargo build` and reach this header through
 * the `hakoniwa_core_rs` PUBLIC include path (hakoniwa-core-rs/build.rs ->
 * the generated ABI include root):
 *
 *   hako_abi_limits.h   HAKO_DATA_MAX_ASSET_NUM / HAKO_PDU_CHANNEL_MAX
 *                       (#ifndef-guarded, so the CMake -D definitions win)
 *   hako_abi_config.hpp HAKO_FIXED_STRLEN_MAX, HAKO_ASSET_TIMEOUT_USEC,
 *                       HAKO_SHARED_MEMORY_BASE_ID / _ID_0..2,
 *                       HAKO_LOGGER_ENTRYSIZE / _MAXSIZE / _LOGNUM / _ROTNUM,
 *                       HAKO_CONFIG_MAX_SEM
 *
 * Only the string constants stay hand-written: cbindgen cannot emit a Rust
 * `&str` constant, and these paths are pro-layer runtime configuration, not
 * part of the shared-memory ABI.
 */
#include "hako_abi_limits.h"
#include "hako_abi_config.hpp"

#define HAKO_LOGGER_DIRPATH         "./log/"
#define HAKO_LOGGER_FILE_PREFIX     "hako-"
#define HAKO_LOGGER_FILE_EXTENSION  ".log"

#define HAKO_CONFIG_DEFAULT_PATH "/etc/hakoniwa/cpp_core_config.json"

#endif /* _HAKO_CONFIG_HPP_ */
