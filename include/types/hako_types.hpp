#ifndef _HAKO_TYPES_HPP_
#define _HAKO_TYPES_HPP_

#include <cstdarg>
#include <cstdint>
#include <memory>
#include <vector>

/*
 * Global primitive types and simulation enums.
 *
 * These are GENERATED from the Rust core (`src/types/hako_types.rs`) during
 * `cargo build` — see hakoniwa-core-rs/build.rs and target/hako-abi/include/
 * hako_abi_types.hpp (reached through the hakoniwa_core_rs PUBLIC include
 * path). The Rust definitions own the shared-memory layout, so the C++ side
 * must not mirror them.
 *
 * Generated surface:
 *   HakoTimeType / HakoAssetIdType / HakoPduChannelIdType (int64_t / int32_t)
 *   HakoFixedStringType  { uint32_t len; char data[257]; }
 *   AssetCallbackType    { void (*start)(); (*stop)(); (*reset)(); }
 *   HakoSimulationStateType        (HakoSimulationStateType_Stopped .. _Count)
 *   HakoSimulationAssetEventType   (HakoSimulationAssetEventType_None .. _Count)
 *
 * `pid_type` (types/hako_osdeps.hpp) is hand-written: it is OS-defined and
 * has no Rust-side counterpart (the shared-memory pid fields are plain
 * uint32_t). Headers that need it include it directly.
 */
#include "hako_abi_types.hpp"
#include "types/hako_osdeps.hpp"

/*
 * Legacy enumerator spellings kept as preprocessor aliases.
 *
 * The C++ reference core spells the simulation enums `HakoSim_Running` /
 * `HakoSimAssetEvent_Start`; the Rust-owned ABI (single source of truth for
 * the shared-memory values) spells them `HakoSimulationStateType_Running` /
 * `HakoSimulationAssetEventType_Start` (cbindgen prefix_with_name). The
 * numeric values are identical (pinned by hakoniwa-core-rs
 * tests/abi_layout.rs), so the pro layer's historical spelling keeps
 * working as a pure alias — including inside switch-case labels and
 * `EnumType::Enumerator` scoped accesses, which constexpr aliases could
 * not provide.
 */
#define HakoSim_Stopped HakoSimulationStateType_Stopped
#define HakoSim_Runnable HakoSimulationStateType_Runnable
#define HakoSim_Running HakoSimulationStateType_Running
#define HakoSim_Stopping HakoSimulationStateType_Stopping
#define HakoSim_Resetting HakoSimulationStateType_Resetting
#define HakoSim_Error HakoSimulationStateType_Error
#define HakoSim_Terminated HakoSimulationStateType_Terminated
#define HakoSim_Any HakoSimulationStateType_Any
#define HakoSim_Count HakoSimulationStateType_Count

#define HakoSimAssetEvent_None HakoSimulationAssetEventType_None
#define HakoSimAssetEvent_Start HakoSimulationAssetEventType_Start
#define HakoSimAssetEvent_Stop HakoSimulationAssetEventType_Stop
#define HakoSimAssetEvent_Reset HakoSimulationAssetEventType_Reset
#define HakoSimAssetEvent_Error HakoSimulationAssetEventType_Error
#define HakoSimAssetEvent_Count HakoSimulationAssetEventType_Count

#endif /* _HAKO_TYPES_HPP_ */
