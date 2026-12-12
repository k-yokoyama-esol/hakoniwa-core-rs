#ifndef _HAKO_SIMEVENT_IMPL_HPP_
#define _HAKO_SIMEVENT_IMPL_HPP_

/*
 * hako_simevent_impl.hpp — core-cpp-compatible C++ face over the Rust core.
 *
 * **Provided by hakoniwa-core-rs** (copied by build.rs into the generated
 * ABI include root). HakoSimulationEventController keeps the C++
 * constructor contract and extends the generated flat-C-ABI adapter
 * (hako::HakoSimeventController, hako_abi_controllers.hpp).
 *
 * The Rust-backed simevent controller's publish_event_nolock() fires
 * create_pdu_data() in THIS process (hako-cmd), so the C++
 * on_pdu_data_create hook (run_generation bump + run-flag clear, #109)
 * must be registered here too, not only in the conductor's master
 * controller.
 */
#include "hako.hpp"
#include "hako_simevent.hpp"
#include "data/hako_master_data.hpp"
#include "hako_pro_hooks.hpp"
#include "hako_abi_controllers.hpp"
#include "hako_core.h"

namespace hako {
    class HakoSimulationEventController : public hako::HakoSimeventController {
    public:
        HakoSimulationEventController(std::shared_ptr<data::HakoMasterData> ptr)
            : HakoSimeventController()
        {
            this->master_data_ = ptr;
            hako::data::pro::face_master_data() = ptr;
            hako_register_pdu_hooks(
                hako::data::pro::hako_pro_on_pdu_data_create_trampoline,
                hako::data::pro::hako_pro_on_pdu_data_reset_trampoline);
        }
        virtual ~HakoSimulationEventController() override = default;
    private:
        HakoSimulationEventController() : HakoSimeventController() {}
        std::shared_ptr<data::HakoMasterData> master_data_;
    };
}

#endif /* _HAKO_SIMEVENT_IMPL_HPP_ */
