#include "hako_master_impl.hpp"
#include "data/hako_master_data.hpp"
#include "hako_simevent_impl.hpp"

bool hako::HakoMasterControllerImpl::execute()
{
    if (this->theWorld_ == nullptr) {
        return false;
    }
    HakoSimulationStateType prev;
    HakoSimulationStateType next;
    bool is_changed = this->sim_event_->do_event_handling(prev, next);
    if (is_changed) {
        if ((prev == HakoSim_Runnable) && (next == HakoSim_Running)) {
#ifdef FIX_PDU_CREATE_TIMING
            this->master_data_->get_pdu_data()->load(false);
#else
            this->master_data_->create_pdu_data();
#endif
        }
        else if ((prev == HakoSim_Resetting) && (next == HakoSim_Stopped)) {
            this->master_data_->lock();
            auto& timeset = this->master_data_->ref_time_nolock();
            timeset.current = 0;
            this->master_data_->reset_asset_ctime_nolock();
            this->theWorld_->reset_world_time();
            this->master_data_->unlock();
            this->master_data_->destroy_pdu_data();
        }
    }

    if (next != HakoSim_Running) {
        return false;
    }
    else if (this->master_data_->get_pdu_data()->is_simulation_mode() == false) {
        return false;
    }
    auto prev_world_time = this->theWorld_->get_world_time_usec();

    this->asset_times_.clear();  // keeps its capacity
    this->master_data_->get_asset_times(this->asset_times_);
    auto world_time = this->theWorld_->time_begins_to_move(this->asset_times_);
    if (world_time > prev_world_time) {
        auto& timeset = this->master_data_->ref_time_nolock();
        timeset.current = world_time;
        return true;
    }
    else {
        //hako::utils::logger::get("core")->info("skip: world_time={0}", world_time);
        return false;
    }
}

void hako::HakoMasterControllerImpl::set_config_simtime(HakoTimeType max_delay_time_usec, HakoTimeType delta_time_usec)
{
    this->theWorld_ = std::make_shared<hako::core::simulation::time::TheWorld>(max_delay_time_usec, delta_time_usec);
    this->master_data_->lock();
    {
        auto & timeset = this->master_data_->ref_time_nolock();
        timeset.max_delay = max_delay_time_usec;
        timeset.delta = delta_time_usec;
    }
    this->master_data_->unlock();
    return;
}

HakoTimeType hako::HakoMasterControllerImpl::get_max_deltay_time_usec()
{
    return this->theWorld_->get_max_delay_time_usec();
}
HakoTimeType hako::HakoMasterControllerImpl::get_delta_time_usec()
{
    return this->theWorld_->get_delta_time_usec();
}


// ===== MERGED HEADER FROM src/hako/hako_master_impl.hpp =====
#ifndef _HAKO_MASTER_IMPL_HPP_
#define _HAKO_MASTER_IMPL_HPP_

#include "hako.hpp"
#include "hako_master.hpp"
#include "data/hako_master_data.hpp"
#include "core/simulation/time/hako_time.hpp"
#include "hako_simevent_impl.hpp"

namespace hako {
    class HakoMasterControllerImpl : public IHakoMasterController {
    public:
        HakoMasterControllerImpl(std::shared_ptr<data::HakoMasterData> ptr)
        {
            this->master_data_ = ptr;
            this->sim_event_ = std::make_shared<hako::HakoSimulationEventController>(ptr);
        }
        virtual bool execute() override;
        virtual void set_config_simtime(HakoTimeType max_delay_time_usec, HakoTimeType delta_time_usec) override;
        virtual HakoTimeType get_max_deltay_time_usec() override;
        virtual HakoTimeType get_delta_time_usec() override;

    private:
        HakoMasterControllerImpl() {}
        std::shared_ptr<hako::core::simulation::time::TheWorld> theWorld_;
        std::shared_ptr<data::HakoMasterData> master_data_;
        std::shared_ptr<hako::HakoSimulationEventController> sim_event_;
        // The conductor calls execute() in a tight loop: one buffer for the assets' times,
        // so a call allocates nothing (it allocated and freed a vector on every call).
        std::vector<HakoTimeType> asset_times_;
    };
}

#endif /* _HAKO_MASTER_IMPL_HPP_ */