// {{name}}: a DefianceLoader plugin. init runs once the game's modules are
// loaded; replace its body with your plugin. The README says how to build,
// install and test it.
#include <cstring>

#include "defiance.hpp"

#if !defined(_WIN64) || !defined(_MSC_VER)
#error "Build this plugin with MSVC for x64."
#endif

namespace {

// The manifest's id; the loader checks the descriptor's name against it.
constexpr char PLUGIN_ID[] = "{{id}}";
// The manifest's version.
constexpr char PLUGIN_VERSION[] = "0.1.0";
// An RTTI class whose vtable this template resolves, to show a lookup that
// holds across game updates. Replace it with the sites your plugin patches.
constexpr char EXAMPLE_CLASS[] = ".?AVSquadAiFacet@Leonardo@@";

// Installs the example feature, or returns why this game build cannot have
// it.
const char *example_feature() {
    // Core's sites service finds native code by signature (find, find_any) and
    // by RTTI (primary_vtable, vtable_method) in the running game, and refuses
    // a site that no longer matches. It needs "defiance.core" in the manifest's
    // depends and DEFIANCE_SERVICE_HANDSHAKE() below. The SDK's
    // examples/vehicle-braking has a complete hook.
    const auto sites = defiance::Sites::acquire("logic.dll");
    if (!sites) {
        return "Core's sites service is unavailable";
    }
    if (!sites.primary_vtable(EXAMPLE_CLASS)) {
        return "SquadAiFacet's vtable is not in this game build";
    }
    return nullptr;
}

// Returns 0 to accept initialization; anything else fails the plugin and the
// loader rolls back what it asked for. The loader skips the plugin entirely
// when its enabled setting is false.
int32_t init(const DefianceApi *api) {
    if (!defiance::compatible(api)) {
        return 1;
    }
    // One setting per feature: a player turns off the one that misbehaves.
    // config_get returns the manifest setting's canonical text.
    const char *wanted = api->config_get(PLUGIN_ID, "example_feature");
    if (!wanted) {
        defiance::log(api, DEFIANCE_LOG_ERROR, "{{name}}: missing setting example_feature");
        return 1;
    }
    defiance::Features<> features("{{name}}");
    if (std::strcmp(wanted, "true") == 0) {
        // A feature whose site does not resolve refuses alone; the rest of the
        // plugin still runs.
        if (const char *reason = example_feature()) {
            defiance::log(api, DEFIANCE_LOG_WARN, "{{name}}: example feature refused");
            features.refused("example feature", reason);
        } else {
            features.active("example feature");
        }
    } else {
        features.off("example feature");
    }
    // One line naming what is active, for bug reports.
    features.log(api);
    return 0;
}

// The descriptor's name is the manifest id. It lives as long as the DLL.
const DefiancePlugin PLUGIN = {DEFIANCE_ABI_VERSION, PLUGIN_ID, PLUGIN_VERSION, init, nullptr};

} // namespace

// Accepts the loader's service table, which defiance::Sites needs.
DEFIANCE_SERVICE_HANDSHAKE()

// The fixed C export the loader discovers.
extern "C" __declspec(dllexport) const DefiancePlugin *defiance_plugin() {
    return &PLUGIN;
}
