#ifndef _HAKO_MASTER_IMPL_HPP_
#define _HAKO_MASTER_IMPL_HPP_

/*
 * hako_master_impl.hpp — core-cpp-compatible C++ face over the Rust core.
 *
 * **Provided by hakoniwa-core-rs** (copied by build.rs into the generated
 * ABI include root, target/hako-abi/include). In the cpp backend this name
 * resolves inside hakoniwa-core-cpp; in the rs backend it resolves here, so
 * the pro layer compiles the same source against either core.
 *
 * HakoMasterControllerImpl keeps the C++ constructor contract
 * (std::shared_ptr<data::HakoMasterData>) and forwards the
 * IHakoMasterController surface to the Rust-owned controller singleton
 * through the generated flat-C-ABI adapter (hako_abi_controllers.hpp).
 */
#include "hako.hpp"
#include "hako_master.hpp"
#include "data/hako_master_data.hpp"
#include "hako_simevent_impl.hpp"
#include "hako_pro_hooks.hpp"
#include "hako_abi_controllers.hpp"
#include "hako_core.h"

namespace hako {
    class HakoMasterControllerImpl : public IHakoMasterController {
    public:
        HakoMasterControllerImpl(std::shared_ptr<data::HakoMasterData> ptr)
            : controller_()
        {
            this->master_data_ = ptr;
            hako::data::pro::face_master_data() = ptr;
            this->sim_event_ = std::make_shared<hako::HakoSimulationEventController>(ptr);
            /* The conductor drives PDU create/reset through the Rust core,
             * so register the C++ master-extension trampolines here (#109:
             * run_generation bump + run-flag clear, see hako_pro_hooks.hpp). */
            hako_register_pdu_hooks(
                hako::data::pro::hako_pro_on_pdu_data_create_trampoline,
                hako::data::pro::hako_pro_on_pdu_data_reset_trampoline);
        }
        virtual ~HakoMasterControllerImpl() override = default;
        virtual bool execute() override { return controller_.execute(); }
        virtual void set_config_simtime(HakoTimeType max_delay_time_usec, HakoTimeType delta_time_usec) override
        {
            controller_.set_config_simtime(max_delay_time_usec, delta_time_usec);
        }
        virtual HakoTimeType get_max_deltay_time_usec() override
        {
            return controller_.get_max_deltay_time_usec();
        }
        virtual HakoTimeType get_delta_time_usec() override
        {
            return controller_.get_delta_time_usec();
        }

    private:
        HakoMasterControllerImpl() : controller_() {}
        hako::HakoMasterController controller_;
        std::shared_ptr<data::HakoMasterData> master_data_;
        std::shared_ptr<hako::HakoSimulationEventController> sim_event_;
    };
}

#endif /* _HAKO_MASTER_IMPL_HPP_ */
