#ifndef _HAKO_CONFIG_LOADER_HPP_
#define _HAKO_CONFIG_LOADER_HPP_

/*
 * Runtime-config loader face, byte-compatible with the core-cpp header of
 * the same name (HakoConfigType / hako_config_load). The loader is pure
 * C++ (nlohmann::json over the cpp_core_config.json file); the shared
 * memory paths it yields feed the Rust core through the generated faces,
 * so the pro layer keeps the exact same initialization code in both
 * backends.
 */
#include "nlohmann/json.hpp"
#include "types/hako_types.hpp"
#include "config/hako_config.hpp"
#include <cstdlib> // for std::getenv
#include <fstream>
#include <iostream>

typedef struct {
    nlohmann::json param;
} HakoConfigType;

static inline void hako_config_load(HakoConfigType &config)
{
    const char* env_path = std::getenv("HAKO_CONFIG_PATH");
    std::string config_path = (env_path != nullptr) ? env_path : HAKO_CONFIG_DEFAULT_PATH;

    std::ifstream ifs(config_path);
    if (!ifs) {
        config.param = nullptr;
    }
    else {
        config.param = nlohmann::json::parse(ifs);
    }
}

#endif /* _HAKO_CONFIG_LOADER_HPP_ */
