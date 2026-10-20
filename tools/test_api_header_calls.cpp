// Overload checks for defiance.hpp's SitesV2::calls, compiled (not run) by
// tools/test_api_header.py. Each MISBIND_n case must fail to compile: an array
// followed by bare numbers could mean a capacity or a range, so the header
// refuses it rather than pick one.
#include "../crates/api/include/defiance.hpp"

#include <type_traits>

using defiance::Function;
using defiance::Result;
using defiance::SitesV2;

static_assert(defiance::detail::is_call_pointer<size_t *&>, "an lvalue pointer is a pointer");
static_assert(defiance::detail::is_call_pointer<size_t *>, "an rvalue pointer is a pointer");
static_assert(defiance::detail::is_call_pointer<std::nullptr_t>, "nullptr counts calls");
static_assert(!defiance::detail::is_call_pointer<size_t (&)[2]>, "an array is not a pointer");
static_assert(!defiance::detail::is_call_pointer<const size_t *&>, "calls writes through out");

// Every accepted form: a pointer with capacity and an optional range, nullptr
// for a count, and an array for the whole module, a function, a range
// (calls_in) or an explicit capacity and range.
size_t accepted(const SitesV2 &sites, size_t target, const Function &function, size_t begin, size_t size) {
    size_t site[2] = {};
    size_t *pointer = site;
    size_t total = 0;
    total += sites.calls(target, pointer, 2).value;
    total += sites.calls(target, pointer, 2, begin).value;
    total += sites.calls(target, pointer, 2, begin, begin + size).value;
    total += sites.calls(target, nullptr, 0).value;
    total += sites.calls(target, nullptr, 0, begin, begin + size).value;
    total += sites.calls(target, site).value;
    total += sites.calls(target, site, function).value;
    total += sites.calls_in(target, site, begin, begin + size).value;
    total += sites.calls(target, site, 2, begin, begin + size).value;
    static_assert(std::is_same_v<decltype(sites.calls(target, site)), Result<size_t>>, "result type");
    return total;
}

#if defined(MISBIND_1)
// The MultiSlotTurrets mistake: meant [begin, begin + size), was capacity
// begin and range [begin + size, 0).
size_t misbind(const SitesV2 &sites, size_t target, size_t begin, size_t size) {
    size_t site[2] = {};
    return sites.calls(target, site, begin, begin + size).value;
}
#elif defined(MISBIND_2)
// One bare number: a capacity or a begin.
size_t misbind(const SitesV2 &sites, size_t target) {
    size_t site[2] = {};
    return sites.calls(target, site, 2).value;
}
#elif defined(MISBIND_3)
// An int literal capacity and begin, as an author might type them.
size_t misbind(const SitesV2 &sites, size_t target) {
    size_t site[2] = {};
    return sites.calls(target, site, 2, 0x1000).value;
}
#elif defined(MISBIND_4)
// A read-only buffer: calls writes the rvas.
size_t misbind(const SitesV2 &sites, size_t target) {
    const size_t *site = nullptr;
    return sites.calls(target, site, 0).value;
}
#endif
