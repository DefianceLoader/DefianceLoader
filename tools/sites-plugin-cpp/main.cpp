// A test plugin for defiance-plugin-host: the C++ twin of tools/sites-plugin.
// It resolves logic.dll sites through Core's sites v1 to v4 services
// with the defiance.hpp wrappers, so tools/test_plugin_host_cli.py can check
// that the header drives each, then redirects one logic.dll vtable slot with
// defiance::resolve_slot so the host records the write, and checks the
// defiance::msvc helpers against a control block of its own. Its "optional"
// setting adds an optional lookup that is refused, to check the host's verdict
// on a refused part (see Optional). It is never shipped or run in game.
#include "defiance.hpp"

#include <cstring>

#if !defined(_M_X64)
#error Build this test plugin for Windows x64, matching the game.
#endif

namespace {

constexpr char PLUGIN_ID[] = "test.plugin-host.sites-cpp";
constexpr char MODULE[] = "logic.dll";
// The one name every logic.dll in bin/ exports.
constexpr char EXPORT[] = "CreateComponent";
// A class whose primary vtable has a slot 12 in every logic.dll in bin/.
constexpr char CLASS[] = ".?AVAiFacet@Leonardo@@";
constexpr size_t SLOT = 12;

// The vehicle-braking arrival callback, as examples/vehicle-braking/cpp finds
// it: one match in every logic.dll in bin/.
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
// The entry's first instructions, which expect_bytes checks.
constexpr uint8_t ENTRY_BEFORE[] = {
    0x48, 0x89, 0x5c, 0x24, 0x10, 0x57, 0x48, 0x83, 0xec, 0x20,
};

// An export no logic.dll has: the optional part's lookup, always refused.
constexpr char MISSING_EXPORT[] = "NoSuchExport";

// How the "optional" setting has the plugin refuse its optional part. The host
// passes a clean refusal and fails the others.
enum class Optional {
    // No optional part: the setting is unset.
    None,
    // Looks up MISSING_EXPORT after the slot redirect, warns at once and
    // reports the part refused.
    Clean,
    // Looks it up before the slot redirect and warns only after it, so the
    // redirect is a write inside the refused part.
    Late,
    // Looks it up and warns, but the feature line names no refused part.
    Unreported,
};

Optional optional_mode(const DefianceApi *api) {
    const char *value = api->config_get(PLUGIN_ID, "optional");
    if (value == nullptr) {
        return Optional::None;
    }
    if (std::strcmp(value, "clean") == 0) {
        return Optional::Clean;
    }
    if (std::strcmp(value, "late") == 0) {
        return Optional::Late;
    }
    if (std::strcmp(value, "unreported") == 0) {
        return Optional::Unreported;
    }
    return Optional::None;
}

// Looks up the optional part's export and, when the lookup is refused as it
// always is, warns. Returns whether the part is available.
bool optional_part(const DefianceApi *api, const defiance::SitesV3 &v3) {
    if (v3.find_export(MISSING_EXPORT).ok()) {
        return true;
    }
    defiance::log(api, DEFIANCE_LOG_WARN, "sites test: NoSuchExport is not exported; optional part off");
    return false;
}

// Stands in for the redirected method; the host never calls it.
void detour() {}

// Checks v4 against an object whose vtable is CLASS's, built from the resolved
// slot before it is redirected: CLASS has a type descriptor, the object casts
// to itself, and an unknown class, a pointer that is not an object and a null
// pointer are each refused without faulting. Returns null, or why it failed.
const char *check_class(const defiance::SitesV4 &v4, const defiance::SlotRedirect &slot) {
    if (!v4.type_descriptor(CLASS).ok()) {
        return "sites test: AiFacet has no type descriptor";
    }
    const uintptr_t object[1] = {slot.address() - SLOT * sizeof(uintptr_t)};
    const auto self = v4.cast(object, CLASS);
    if (!self.ok() || self.value != static_cast<const void *>(object)) {
        return "sites test: an AiFacet is not an AiFacet";
    }
    if (v4.cast(object, ".?AVNoSuchClass@@").status != defiance::Status::Unavailable) {
        return "sites test: an AiFacet casts to an unknown class";
    }
    const uintptr_t not_an_object[1] = {1};
    if (v4.is_a(not_an_object, CLASS)) {
        return "sites test: a non-object casts to AiFacet";
    }
    return nullptr;
}

// A control block that counts its two virtual calls, laid out as the game's.
struct Block {
    defiance::msvc::RefCount rep;
    int destroyed;
    int freed;
};
void block_destroy(defiance::msvc::RefCount *rep) { ++reinterpret_cast<Block *>(rep)->destroyed; }
void block_free(defiance::msvc::RefCount *rep) { ++reinterpret_cast<Block *>(rep)->freed; }
void (*const BLOCK_VTABLE[])(defiance::msvc::RefCount *) = {block_destroy, block_free};

// Checks defiance::msvc: an inline string reads back, and retain, release,
// lock and release_weak count as shared_ptr and weak_ptr do, destroying the
// object with the last strong reference and freeing the block with the last
// reference. Returns null, or why it failed.
const char *check_msvc() {
    defiance::msvc::String text;
    if (!text.assign_inline("turret", 6) || text.size != 6 || text.data()[5] != 't' || text.data()[6] != 0 ||
        text.assign_inline("a sysname over 15", 17)) {
        return "sites test: msvc::String inline storage is wrong";
    }
    Block block = {{BLOCK_VTABLE, 1, 1}, 0, 0};
    defiance::msvc::SharedPtr<Block> strong = {&block, &block.rep};
    defiance::msvc::retain(strong);
    defiance::msvc::SharedPtr<Block> copy = strong;
    defiance::msvc::SharedPtr<Block> weak = strong;
    ++block.rep.weaks;
    defiance::msvc::release(copy);
    auto locked = defiance::msvc::lock(weak);
    if (!copy.empty() || locked.empty() || block.rep.uses != 2) {
        return "sites test: msvc::lock does not take a strong reference";
    }
    defiance::msvc::release(locked);
    defiance::msvc::release(strong);
    if (block.destroyed != 1 || block.freed != 0 || defiance::msvc::is_alive(weak) ||
        !defiance::msvc::lock(weak).empty()) {
        return "sites test: msvc::release does not destroy with the last strong reference";
    }
    defiance::msvc::release_weak(weak);
    if (block.freed != 1 || block.rep.weaks != 0) {
        return "sites test: msvc::release_weak does not free the block";
    }
    return nullptr;
}

// Resolves the arrival entry with v1, checks its bytes, and finds its
// function bounds with v2, finds an export with v3, checks class casts with v4
// (check_class), then redirects CLASS's slot SLOT, with the optional part
// `mode` names. Records the optional part in `features` unless the mode is
// Unreported. Returns null, or why it failed.
const char *resolve(const DefianceApi *api, Optional mode, defiance::Features<2> &features) {
    const auto v1 = defiance::Sites::acquire(MODULE);
    if (!v1) {
        return "sites test: no sites v1 service";
    }
    const auto v2 = defiance::SitesV2::acquire(MODULE);
    if (!v2) {
        return "sites test: no sites v2 service";
    }
    const auto v3 = defiance::SitesV3::acquire(MODULE);
    if (!v3) {
        return "sites test: no sites v3 service";
    }
    const auto v4 = defiance::SitesV4::acquire(MODULE);
    if (!v4) {
        return "sites test: no sites v4 service";
    }
    const auto entry = v1.find(ARRIVAL_PATTERN);
    if (!entry.ok()) {
        return "sites test: arrival signature not found";
    }
    if (v1.expect_bytes(entry.value, ENTRY_BEFORE) != defiance::Status::Ok) {
        return "sites test: arrival entry bytes differ";
    }
    const auto function = v2.function_of(entry.value);
    if (!function.ok() || function.value.begin != entry.value) {
        return "sites test: arrival entry is not a function start";
    }
    const auto exported = v3.find_export(EXPORT);
    if (!exported.ok() || exported.value == 0) {
        return "sites test: CreateComponent is not exported";
    }
    const auto slot = defiance::resolve_slot(v1, api, CLASS, SLOT);
    if (!slot.ok()) {
        return "sites test: AiFacet slot does not resolve";
    }
    if (const char *error = check_class(v4, slot.value)) {
        return error;
    }
    // Late refuses the optional part before the redirect but warns after it.
    const bool late_refused = mode == Optional::Late && !v3.find_export(MISSING_EXPORT).ok();
    if (defiance::first_modified(&slot.value, 1) != 1 ||
        slot.value.redirect(api, reinterpret_cast<const void *>(&detour)) != 0) {
        return "sites test: AiFacet slot redirect refused";
    }
    if (late_refused) {
        defiance::log(api, DEFIANCE_LOG_WARN, "sites test: NoSuchExport is not exported; optional part off");
    }
    const bool refused = late_refused || ((mode == Optional::Clean || mode == Optional::Unreported) &&
                                          !optional_part(api, v3));
    if (refused && mode != Optional::Unreported) {
        features.refused("optional", "NoSuchExport is not exported");
    }
    return nullptr;
}

int32_t init(const DefianceApi *api) {
    if (!defiance::compatible(api)) {
        return 1;
    }
    if (const char *error = check_msvc()) {
        defiance::log(api, DEFIANCE_LOG_ERROR, error);
        return 1;
    }
    defiance::Features<2> features("sites test");
    features.active("sites");
    if (const char *error = resolve(api, optional_mode(api), features)) {
        defiance::log(api, DEFIANCE_LOG_ERROR, error);
        return 1;
    }
    features.log(api);
    return 0;
}

const DefiancePlugin PLUGIN = {DEFIANCE_ABI_VERSION, PLUGIN_ID, "0.1.0", init, nullptr};

} // namespace

DEFIANCE_SERVICE_HANDSHAKE()

extern "C" __declspec(dllexport) const DefiancePlugin *defiance_plugin() {
    return &PLUGIN;
}
