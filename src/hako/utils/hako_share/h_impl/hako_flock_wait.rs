#include "utils/hako_share/impl/hako_flock_wait.hpp"

#include <chrono>

namespace {
thread_local bool wait_enabled = false;
thread_local HakoFlockWaitOptions wait_options = {0, nullptr};
}

HakoFlockWaitScope::HakoFlockWaitScope(const HakoFlockWaitOptions& options)
    : had_previous_(wait_enabled), previous_(wait_options)
{
    wait_options = options;
    wait_enabled = true;
}

HakoFlockWaitScope::~HakoFlockWaitScope()
{
    wait_options = previous_;
    wait_enabled = had_previous_;
}

bool hako_flock_wait_is_enabled()
{
    return wait_enabled;
}

uint64_t hako_flock_wait_now_ms()
{
    using namespace std::chrono;
    return static_cast<uint64_t>(
        duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count());
}

void hako_flock_wait_checkpoint(uint64_t started_at_ms)
{
    if (!wait_enabled) {
        return;
    }
    if ((wait_options.interrupted != nullptr) && (*wait_options.interrupted != 0)) {
        throw HakoFlockWaitError(
            HakoFlockWaitErrorType::Interrupted,
            "file-lock wait interrupted");
    }
    const uint64_t now_ms = hako_flock_wait_now_ms();
    if ((now_ms - started_at_ms) >= wait_options.timeout_ms) {
        throw HakoFlockWaitError(
            HakoFlockWaitErrorType::Timeout,
            "file-lock wait timed out");
    }
}


// ===== MERGED HEADER FROM src/hako/utils/hako_share/impl/hako_flock_wait.hpp =====
#ifndef _HAKO_FLOCK_WAIT_HPP_
#define _HAKO_FLOCK_WAIT_HPP_

#include <cstdint>
#include <csignal>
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

/*
 * Enables bounded file-lock waits for the current thread only. Existing
 * callers which do not create this scope retain the historical blocking
 * behavior.
 */
class HakoFlockWaitScope {
public:
    explicit HakoFlockWaitScope(const HakoFlockWaitOptions& options);
    ~HakoFlockWaitScope();

    HakoFlockWaitScope(const HakoFlockWaitScope&) = delete;
    HakoFlockWaitScope& operator=(const HakoFlockWaitScope&) = delete;

private:
    bool had_previous_;
    HakoFlockWaitOptions previous_;
};

bool hako_flock_wait_is_enabled();
uint64_t hako_flock_wait_now_ms();
void hako_flock_wait_checkpoint(uint64_t started_at_ms);

#endif /* _HAKO_FLOCK_WAIT_HPP_ */
