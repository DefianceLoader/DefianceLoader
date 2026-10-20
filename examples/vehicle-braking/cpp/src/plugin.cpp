// Vehicle braking: vehicles keep their speed until closer to their
// destination. The plugin hooks the game's vehicle arrival callback, lets it
// run, then scales the speed it asked for. ../README.md walks through it.
//
// Suggested reading order: init, then resolve (where the callback is), then
// vehicle_arrival_update (what the hook does), then defiance_patch_contract_v1
// (what the loader checks before writing).
#include <algorithm>
#include <array>
#include <charconv>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <intrin.h>
#include <system_error>

#include "defiance.hpp"

#if !defined(_WIN64) || !defined(_MSC_VER)
#error "Build this plugin with MSVC for x64."
#endif

namespace {

// The manifest's id; the loader checks the descriptor's name against it.
constexpr char PLUGIN_ID[] = "example.vehicle-braking.cpp";
// The manifest's version.
constexpr char PLUGIN_VERSION[] = "0.1.0";
constexpr char MODULE[] = "logic.dll";

// The callback is slot 48 of the BaseTechChassisFacet vtable, which
// CarChassisFacet and TankChassisFacet inherit unchanged; RTTI names the
// class, so the lookup survives the code moving.
constexpr char CHASSIS[] = ".?AVBaseTechChassisFacet@Leonardo@@";
constexpr const char *SHARING[] = {
    ".?AVCarChassisFacet@Leonardo@@",
    ".?AVTankChassisFacet@Leonardo@@",
};
constexpr size_t SLOT = 48;
// The whole callback. ?? bytes are relative call, branch and constant
// displacements, which change whenever the surrounding code moves. The fixed
// bytes include every instruction that reads or writes the fields below, so a
// build that changed the algorithm or the layout does not match, and the
// plugin refuses instead of hooking the wrong code.
constexpr char ARRIVAL_PATTERN[] =
    "48895c2410574883ec20488bf9488bda8b892003000083e901743d83f9020f85????????"
    "488b07488bcfff5058f30f1183d00100008b87540300008987640400008b875803000089"
    "8768040000488b5c24384883c4205fc3f6824402000001488bcb4889742430488db200"
    "020000488bd67407e8????????eb05e8????????488b07488bcfff505848638bc8020000"
    "f30f1183d001000085c975050f57d2eb45f68419a702000002744e8d04490f57d24863c8"
    "f30f108c8b54020000f30f5c8be8010000f30f10848b5c020000f30f5c83f0010000"
    "f30f59c9f30f59c0f30f58c8f30f51d1f30f1083340200000f2fd07706f30f5ed0eb08"
    "f30f1015????????f30f1193d4010000f30f5993d0010000f30f1193d00100000f28c2"
    "f30f59060f28caf30f1106f30f594e04f30f114e04f30f595608f30f115608488b742430"
    "488b5c24384883c4205fc3";
// The callback's first three instructions (5 + 1 + 4 bytes). The hook
// relocates them, and the patch contract declares them.
constexpr uint8_t ENTRY_BEFORE[] = {
    0x48, 0x89, 0x5c, 0x24, 0x10, 0x57, 0x48, 0x83, 0xec, 0x20,
};

// Field locations come from the native callback's reads and writes;
// ARRIVAL_PATTERN matches them byte for byte.
constexpr size_t MOVEMENT_MODE = 0x320; // Chassis uint32_t: 1 is ordinary path movement.
constexpr size_t SPEED = 0x1d0;         // Record float: desired speed after slowdown.
constexpr size_t SLOWDOWN = 0x1d4;      // Record float: destination slowdown ratio.
constexpr size_t VELOCITY_X = 0x200;    // Record float: desired velocity, x component.
constexpr size_t VELOCITY_Y = 0x204;    // Record float: desired velocity, y component.
constexpr size_t VELOCITY_Z = 0x208;    // Record float: desired velocity, z component.

using Update = void (*)(void *chassis, void *record);
// The trampoline to the native callback. The loader publishes it before the
// hook goes live, through void**: keep the slot alive for the DLL's lifetime
// and naturally aligned.
alignas(sizeof(void *)) void *original_update = nullptr;
float braking_multiplier = 1.0f;

// Why the plugin installs nothing. Unsupported is not an error: the plugin
// stays loaded, writes nothing and says so. Failed fails init.
enum class Outcome { Ok, Unsupported, Failed };
// Why the last check refused. Features borrows it until init logs.
char refusal[192] = "";

Outcome refuse(Outcome outcome, const char *text, defiance::Status status = defiance::Status::Ok) {
    if (status == defiance::Status::Ok) {
        std::snprintf(refusal, sizeof(refusal), "%s", text);
    } else {
        std::snprintf(refusal, sizeof(refusal), "%s: %s", text, defiance::describe(status));
    }
    return outcome;
}

// The braking_window_percent setting, 50 to 100. The loader supplies the
// manifest's default when the player has not changed it, as decimal text;
// the manifest's int type does not enforce this plugin's range.
Outcome read_percent(const DefianceApi *api, int &percent) {
    const char *value = api->config_get(PLUGIN_ID, "braking_window_percent");
    if (value == nullptr) {
        return refuse(Outcome::Failed, "missing braking_window_percent; install the matching manifest");
    }
    const char *end = value + std::strlen(value);
    const auto parsed = std::from_chars(value, end, percent);
    if (parsed.ec != std::errc{} || parsed.ptr != end || percent < 50 || percent > 100) {
        return refuse(Outcome::Failed, "braking_window_percent must be an integer from 50 to 100");
    }
    return Outcome::Ok;
}

// The callback's rva in the running logic.dll, through Core's sites service.
// init calls it once and records the result for the contract export. Each
// check refuses on its own: the vtable slot, the classes that share it, the
// body (exactly one match, at that slot), then the bytes the hook moves.
Outcome resolve(size_t &rva) {
    // Needs "defiance.core" in the manifest's depends and
    // DEFIANCE_SERVICE_HANDSHAKE() below.
    const auto sites = defiance::Sites::acquire(MODULE);
    if (!sites) {
        return refuse(Outcome::Failed, "Core's sites service is unavailable");
    }
    const auto method = sites.vtable_method(CHASSIS, SLOT);
    if (!method) {
        return refuse(Outcome::Unsupported, "BaseTechChassisFacet's vtable", method.status);
    }
    for (const char *name : SHARING) {
        const auto shared = sites.vtable_method(name, SLOT);
        if (!shared) {
            return refuse(Outcome::Unsupported, name, shared.status);
        }
        if (shared.value != method.value) {
            return refuse(Outcome::Unsupported, "a chassis does not share the vehicle arrival callback");
        }
    }
    const auto found = sites.find(ARRIVAL_PATTERN);
    if (!found) {
        return refuse(Outcome::Unsupported, "vehicle arrival callback", found.status);
    }
    if (found.value != method.value) {
        return refuse(Outcome::Unsupported, "the vehicle arrival callback differs");
    }
    const auto entry = sites.expect_bytes(method.value, ENTRY_BEFORE);
    if (entry != defiance::Status::Ok) {
        return refuse(Outcome::Unsupported, "the vehicle arrival callback's entry", entry);
    }
    rva = method.value;
    return Outcome::Ok;
}

// memcpy accesses verified fields without imposing a complete C++ struct layout,
// alignment, or aliasing assumptions on the game's objects.
template <typename T> T read_field(const void *object, size_t offset) {
    T value;
    std::memcpy(&value, static_cast<const uint8_t *>(object) + offset, sizeof(value));
    return value;
}

template <typename T> void write_field(void *object, size_t offset, T value) {
    std::memcpy(static_cast<uint8_t *>(object) + offset, &value, sizeof(value));
}

void tighten(void *chassis, void *record) {
    // Only mode 1 uses the final-arrival ramp. A multiplier of 1 means the user
    // selected stock behavior, so there is nothing to adjust.
    if (read_field<uint32_t>(chassis, MOVEMENT_MODE) != 1 || braking_multiplier == 1.0f) {
        return;
    }
    const float ratio = read_field<float>(record, SLOWDOWN);
    // Values strictly between zero and one are the destination ramp. Zero means
    // stopped, one means full speed, and NaN fails this check too; leave those
    // and any other unexpected native values alone.
    if (!(0.0f < ratio && ratio < 1.0f)) {
        return;
    }
    // Example: a 50% window makes the multiplier 100/50 = 2. With a stock ratio
    // of .25, the new ratio is .25*2 = .5; speed 5 becomes 10. The cap at 1
    // ensures this adjustment never asks for more than the unbraked full speed.
    const float next_ratio = std::min(ratio * braking_multiplier, 1.0f);
    const float scale = next_ratio / ratio;
    constexpr std::array<size_t, 4> offsets = {SPEED, VELOCITY_X, VELOCITY_Y, VELOCITY_Z};
    std::array<float, 4> next{};
    // Negative requested speed is not a valid arrival-ramp input.
    if (read_field<float>(record, SPEED) < 0.0f) {
        return;
    }
    for (size_t i = 0; i < offsets.size(); ++i) {
        next[i] = read_field<float>(record, offsets[i]) * scale;
        if (!std::isfinite(next[i])) {
            return; // Reject NaN or infinity before writing any field.
        }
    }
    write_field(record, SLOWDOWN, next_ratio);
    for (size_t i = 0; i < offsets.size(); ++i) {
        write_field(record, offsets[i], next[i]);
    }
}

// Replaces the callback's entry. Calls the original first to keep the native
// work, then adjusts its freshly computed outputs. The atomic read pairs with
// the loader's publication without assuming a std::atomic layout for its
// void** output.
void vehicle_arrival_update(void *chassis, void *record) {
    const auto original = reinterpret_cast<Update>(
        _InterlockedCompareExchangePointer(&original_update, nullptr, nullptr));
    original(chassis, record);
    tighten(chassis, record);
}

// The contract the export returns. The loader borrows it: keep it alive.
DefiancePatchContractEntryV1 patch = {
    MODULE, 0, DEFIANCE_PATCH_KIND_ENTRY, ENTRY_BEFORE, sizeof(ENTRY_BEFORE), nullptr, 0,
};
const DefiancePatchContractV1 PATCH_CONTRACT = {1, sizeof(DefiancePatchContractV1), &patch, 1};
const DefiancePatchContractV1 EMPTY_CONTRACT = {1, sizeof(DefiancePatchContractV1), nullptr, 0};
// The plan init recorded, which the export returns, or null when init has not
// decided one. The export does not search again: the bytes it would read may
// already have changed, and init has done that work.
const DefiancePatchContractV1 *contract = nullptr;

// Stages the hook, or says why it does not. percent 100 is the stock setting.
Outcome install(const DefianceApi *api, int &percent) {
    if (const auto outcome = read_percent(api, percent); outcome != Outcome::Ok) {
        return outcome;
    }
    if (percent == 100) {
        contract = &EMPTY_CONTRACT;
        return Outcome::Ok;
    }
    size_t rva = 0;
    if (const auto outcome = resolve(rva); outcome != Outcome::Ok) {
        if (outcome == Outcome::Unsupported) {
            contract = &EMPTY_CONTRACT;
        }
        return outcome;
    }
    braking_multiplier = 100.0f / static_cast<float>(percent);
    // The loader owns installation and rollback: it writes the hook only once
    // every plugin's init and contract agree, and publishes the trampoline
    // into original_update before the hook goes live.
    // Record the plan before staging it, so the contract describes the
    // request the loader is about to check.
    patch.rva = rva;
    contract = &PATCH_CONTRACT;
    auto *base = static_cast<uint8_t *>(api->module_base(MODULE));
    if (api->hook_exact(base + rva, reinterpret_cast<void *>(&vehicle_arrival_update), sizeof(ENTRY_BEFORE),
                        &original_update) != 0) {
        return refuse(Outcome::Failed, "hook refused; loader owns rollback");
    }
    return Outcome::Ok;
}

// Returns 0 to accept initialization; anything else fails the plugin and the
// loader rolls back what it asked for. The loader skips the plugin entirely
// when its enabled setting is false.
int32_t init(const DefianceApi *api) {
    // Each init decides afresh; until it does, the export reports no plan.
    contract = nullptr;
    if (!defiance::compatible(api)) {
        return 1;
    }
    defiance::Features<> features("vehicle braking");
    char message[256];
    int percent = 0;
    switch (install(api, percent)) {
    case Outcome::Ok:
        if (percent == 100) {
            defiance::log(api, DEFIANCE_LOG_INFO, "vehicle braking: stock braking; no hook installed");
            features.off("braking window");
        } else {
            std::snprintf(message, sizeof(message), "vehicle braking: installed (%d%% braking window)", percent);
            defiance::log(api, DEFIANCE_LOG_INFO, message);
            features.active("braking window");
        }
        break;
    case Outcome::Unsupported:
        std::snprintf(message, sizeof(message), "vehicle braking: not a supported build (%s); no writes made",
                      refusal);
        defiance::log(api, DEFIANCE_LOG_WARN, message);
        features.refused("braking window", refusal);
        break;
    case Outcome::Failed:
        std::snprintf(message, sizeof(message), "vehicle braking: %s", refusal);
        defiance::log(api, DEFIANCE_LOG_ERROR, message);
        return 1;
    }
    // One line naming what is active, for bug reports.
    features.log(api);
    return 0;
}

// The descriptor's name is the manifest id. No stop callback: the loader owns
// this plugin's only resource, its hook.
const DefiancePlugin PLUGIN = {DEFIANCE_ABI_VERSION, PLUGIN_ID, PLUGIN_VERSION, init, nullptr};

} // namespace

// Accepts the loader's service table, which defiance::Sites needs.
DEFIANCE_SERVICE_HANDSHAKE()

// The fixed C export the loader discovers.
extern "C" __declspec(dllexport) const DefiancePlugin *defiance_plugin() {
    return &PLUGIN;
}

// Declares the write init staged, so the loader can check the request against
// the bytes it expects before touching game memory: the entry hook's site and
// its original bytes. The loader builds the jump, so an entry hook names no
// new bytes. The stock setting and an unsupported build stage nothing, so they
// declare nothing; null, before init or after it failed, tells the loader the
// plugin cannot say.
extern "C" __declspec(dllexport) const DefiancePatchContractV1 *defiance_patch_contract_v1(const DefianceApi *) {
    return contract;
}
