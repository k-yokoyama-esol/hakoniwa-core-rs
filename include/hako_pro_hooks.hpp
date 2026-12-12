#ifndef _HAKO_PRO_HOOKS_HPP_
#define _HAKO_PRO_HOOKS_HPP_

/*
 * hako_pro_hooks.hpp — C++ extension-hook trampolines for the Rust core.
 *
 * **Provided by hakoniwa-core-rs** (copied by build.rs into the generated
 * ABI include root, target/hako-abi/include). In the cpp backend these
 * hooks fire *inside* the core (hakoniwa-core-cpp calls
 * IHakoMasterExtension::on_pdu_data_create / on_pdu_data_reset and
 * IHakoAssetExtension::on_pdu_data_before_write / on_pdu_data_write from
 * HakoPduData / HakoMasterData); in the rs backend the core owns those
 * paths and fires the same points through the flat C ABI
 * (hako_register_pdu_hooks / hako_register_pdu_write_hooks, hako_core.h).
 * The generated controller faces (hako_master_impl.hpp,
 * hako_asset_impl.hpp, hako_simevent_impl.hpp) register the trampolines
 * below, so main's pro layer needs no per-backend source.
 */
#include "hako_pro_data.hpp"
#include "data/hako_master_data.hpp"
#include "hako_core.h"

namespace hako::data::pro {

/*
 * Declared by hako_pro.hpp; repeated here so this face compiles when it is
 * reached through hako_pro.hpp's own impl-header includes (before the
 * declaration point). Identical declarations, so re-declaration is legal.
 */
std::shared_ptr<HakoProData> hako_pro_get_data();

inline void hako_pro_on_pdu_data_create_trampoline()
{
    auto pro_data = hako_pro_get_data();
    if (pro_data != nullptr) {
        pro_data->on_pdu_data_create();
    }
}

inline void hako_pro_on_pdu_data_reset_trampoline()
{
    auto pro_data = hako_pro_get_data();
    if (pro_data != nullptr) {
        pro_data->on_pdu_data_reset();
    }
}

inline bool hako_pro_on_pdu_data_before_write_trampoline(int real_channel_id)
{
    auto pro_data = hako_pro_get_data();
    if (pro_data == nullptr) {
        return true;
    }
    auto ext = pro_data->get_asset_extension();
    if (ext == nullptr) {
        return true;
    }
    return ext->on_pdu_data_before_write(real_channel_id);
}

inline void hako_pro_on_pdu_data_write_trampoline(int real_channel_id)
{
    auto pro_data = hako_pro_get_data();
    if (pro_data == nullptr) {
        return;
    }
    auto ext = pro_data->get_asset_extension();
    if (ext == nullptr) {
        return;
    }
    ext->on_pdu_data_write(real_channel_id);
}

/*
 * The master data handed to the generated controller faces at
 * construction. The pro layer keeps its controller singletons private to
 * hako_pro.cpp, so the faces remember the attach here; the PDU-load
 * trigger below resolves the PDU data through it.
 */
inline std::shared_ptr<hako::data::HakoMasterData>& face_master_data()
{
    static std::shared_ptr<hako::data::HakoMasterData> master_data;
    return master_data;
}

/*
 * The generated Rust asset controller's is_pdu_created() routes through
 * this hook so the C++ PDU load extension fires and populates
 * HakoProData::service_table_ (the Rust controller itself never consults
 * the C++ extension chain). Mirrors the C++ reference is_pdu_created()
 * contract: get_pdu_data()->is_pdu_created() triggers HakoPduData::load(),
 * which fires master_ext_->on_pdu_data_load().
 */
inline void trigger_pdu_data_load()
{
    auto master_data = face_master_data();
    if (master_data == nullptr) {
        return;
    }
    (void)master_data->get_pdu_data()->is_pdu_created();
}

}  // namespace hako::data::pro

#endif /* _HAKO_PRO_HOOKS_HPP_ */
