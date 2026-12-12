#ifndef _HAKO_ASSET_IMPL_HPP_
#define _HAKO_ASSET_IMPL_HPP_

/*
 * hako_asset_impl.hpp — core-cpp-compatible C++ face over the Rust core.
 *
 * **Provided by hakoniwa-core-rs** (copied by build.rs into the generated
 * ABI include root). HakoAssetControllerImpl keeps the C++ constructor
 * contract (std::shared_ptr<data::HakoMasterData>) and extends the
 * generated flat-C-ABI adapter (hako::HakoAssetController,
 * hako_abi_controllers.hpp), so every IHakoAssetController method forwards
 * to libhakoniwa_core.so with no extra translation unit.
 *
 * The Rust core owns the locking PDU write path: the C++ reference core
 * fires IHakoAssetExtension::on_pdu_data_before_write / on_pdu_data_write
 * from HakoPduData::write_pdu; the constructor below registers the
 * trampolines into the Rust core (hako_register_pdu_write_hooks) so the
 * recv-event feature fires at the same points. register_asset_extension
 * keeps the C++ reference behaviour (route through HakoMasterData) so the
 * C++ extension chain stays wired for the load trigger.
 */
#include "hako_asset.hpp"
#include "data/hako_master_data.hpp"
#include "core/context/hako_context.hpp"
#include "hako_pro_hooks.hpp"
#include "hako_abi_controllers.hpp"
#include "hako_core.h"

namespace hako {
    class HakoAssetControllerImpl : public hako::HakoAssetController {
    public:
        HakoAssetControllerImpl(std::shared_ptr<data::HakoMasterData> master_data)
            : HakoAssetController()
        {
            this->master_data_ = master_data;
            hako::data::pro::face_master_data() = master_data;
            hako_register_pdu_write_hooks(
                hako::data::pro::hako_pro_on_pdu_data_before_write_trampoline,
                hako::data::pro::hako_pro_on_pdu_data_write_trampoline);
        }
        virtual ~HakoAssetControllerImpl() override = default;
#ifdef HAKO_CORE_EXTENSION
        bool register_asset_extension(std::shared_ptr<hako::extension::IHakoAssetExtension> asset_extension) override
        {
            this->master_data_->register_asset_extension(asset_extension);
            return true;
        }
        std::shared_ptr<hako::extension::IHakoAssetExtension> get_asset_extension() override
        {
            return this->master_data_->get_asset_extension();
        }
#endif
    private:
        HakoAssetControllerImpl() : HakoAssetController() {}
        std::shared_ptr<data::HakoMasterData> master_data_;
    };
}

#endif /* _HAKO_ASSET_IMPL_HPP_ */
