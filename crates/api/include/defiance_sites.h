/* Core service "sites" v1 to v4: find native sites in a loaded game module by
 * byte signature and MSVC RTTI, the same resolver Rust plugins get from the
 * defiance-sites crate, and (v4) check the class of a live object. This
 * mirrors SitesV1 to SitesV4 in crates/api/src/lib.rs.
 *
 * Provider defiance.core, name sites, service version 1 to 4. Thread-safe.
 * Query it during init with the service handshake (see docs/plugin-api.md).
 *
 * module names a loaded module, such as "game.dll" (case-insensitive). The
 * service reads the module's stock code: bytes other plugins or the loader
 * have patched read as the game shipped them. Every position in and out is an
 * rva; add api->module_base(module) for an address.
 *
 * Each function returns a DEFIANCE_SYMBOL_* status from defiance.h and fills
 * its outputs only on DEFIANCE_SYMBOL_OK:
 *   UNKNOWN_NAME  the module is not loaded
 *   UNAVAILABLE   nothing matches: no signature hit, other bytes than
 *                 expected, no such class or slot, not a call or branch
 *   AMBIGUOUS     more than one place matches
 *   INVALID       a null pointer, signature text that does not parse, or a
 *                 position outside the module
 *
 * Resolution only: patch through the loader and declare the writes. */
#ifndef DEFIANCE_SITES_H
#define DEFIANCE_SITES_H

#include "defiance.h"

/* One signature for a site: text as hex bytes with ?? wildcards (spaces are
 * ignored), and how far into a match the site lies. */
typedef struct DefianceSiteAlternativeV1 {
    const char *pattern;
    size_t offset;
} DefianceSiteAlternativeV1;

typedef struct DefianceSitesV1 {
    /* The one place the alternatives find together (hits of different
     * alternatives at the same rva count once), and the index of the first
     * alternative that finds it. out_index may be null. */
    uint32_t (*find)(const char *module, const DefianceSiteAlternativeV1 *alternatives,
                     size_t count, size_t *out_rva, size_t *out_index);
    /* The target of the direct call (e8 rel32) at rva. */
    uint32_t (*call_target)(const char *module, size_t rva, size_t *out_rva);
    /* The target of the call or jmp (e8 or e9 rel32) at rva. */
    uint32_t (*branch_target)(const char *module, size_t rva, size_t *out_rva);
    /* What a RIP-relative operand points at: field is the rva of its 4-byte
     * displacement, next the rva of the next instruction. */
    uint32_t (*rip_target)(const char *module, size_t field, size_t next, size_t *out_rva);
    /* OK when the code at rva starts with bytes[0..len], UNAVAILABLE when it
     * differs. Check a prologue before hooking it. */
    uint32_t (*expect)(const char *module, size_t rva, const uint8_t *bytes, size_t len);
    /* The primary vtable (complete object locator offset zero) of exactly
     * class_name, mangled as ".?AVWidget@@": the rva of its first method
     * pointer, and how many method pointers follow. out_count may be null. */
    uint32_t (*primary_vtable)(const char *module, const char *class_name, size_t *out_rva,
                               size_t *out_count);
    /* The method rva in slot of class_name's primary vtable. */
    uint32_t (*vtable_method)(const char *module, const char *class_name, size_t slot,
                              size_t *out_rva);
    /* Copy len stock bytes from rva into out; INVALID past the module's end.
     * Read a u32 or u64 field with len 4 or 8 (little-endian). */
    uint32_t (*read)(const char *module, size_t rva, uint8_t *out, size_t len);
} DefianceSitesV1;

/* Service version 2: v1's functions, in the same order with the same meaning,
 * then function and call lookups. This mirrors SitesV2. Core 0.9.0 dev builds
 * may serve only v1; query v2 and fall back or refuse when it is null.
 *
 * A range is [begin, end) in rvas; begin == end == 0 means every executable
 * section of the module. begin > end, or end past the module, is INVALID. */
typedef struct DefianceSitesV2 {
    uint32_t (*find)(const char *module, const DefianceSiteAlternativeV1 *alternatives,
                     size_t count, size_t *out_rva, size_t *out_index);
    uint32_t (*call_target)(const char *module, size_t rva, size_t *out_rva);
    uint32_t (*branch_target)(const char *module, size_t rva, size_t *out_rva);
    uint32_t (*rip_target)(const char *module, size_t field, size_t next, size_t *out_rva);
    uint32_t (*expect)(const char *module, size_t rva, const uint8_t *bytes, size_t len);
    uint32_t (*primary_vtable)(const char *module, const char *class_name, size_t *out_rva,
                               size_t *out_count);
    uint32_t (*vtable_method)(const char *module, const char *class_name, size_t slot,
                              size_t *out_rva);
    uint32_t (*read)(const char *module, size_t rva, uint8_t *out, size_t len);
    /* The function around rva, from the module's unwind table (.pdata):
     * [out_begin, out_end) is the entry covering rva, and out_entry the
     * function's entry point, which follows chained entries (a split-off cold
     * part) back to the part whose prologue runs first. Hook out_entry; walk
     * code within [out_begin, out_end). out_entry may be null. UNAVAILABLE
     * when no entry covers rva: a leaf function, or not code. */
    uint32_t (*function_of)(const char *module, size_t rva, size_t *out_begin, size_t *out_end,
                            size_t *out_entry);
    /* Every direct call (e8 rel32) to target starting in [begin, end),
     * ascending. Writes the first capacity call rvas to out_rvas (null when
     * capacity is 0) and the true count to *out_count, which may exceed
     * capacity: call again with a larger buffer. OK with a count of 0 when
     * there are none. A byte scan, not a disassembly: an e8 inside another
     * instruction can match, so check a hit before writing there. */
    uint32_t (*calls)(const char *module, size_t target, size_t begin, size_t end,
                      size_t *out_rvas, size_t capacity, size_t *out_count);
    /* The first direct call starting in [begin, end) whose target's code
     * starts with pattern (signature text, as in find): the call's rva and its
     * target's. UNAVAILABLE when none does. */
    uint32_t (*first_call)(const char *module, size_t begin, size_t end, const char *pattern,
                           size_t *out_call, size_t *out_target);
} DefianceSitesV2;

/* Service version 3: v2's functions, in the same order with the same meaning,
 * then export lookup. This mirrors SitesV3. Core 0.9.0 dev builds may serve
 * only v1 or v2; query v3 and fall back or refuse when it is null. */
typedef struct DefianceSitesV3 {
    uint32_t (*find)(const char *module, const DefianceSiteAlternativeV1 *alternatives,
                     size_t count, size_t *out_rva, size_t *out_index);
    uint32_t (*call_target)(const char *module, size_t rva, size_t *out_rva);
    uint32_t (*branch_target)(const char *module, size_t rva, size_t *out_rva);
    uint32_t (*rip_target)(const char *module, size_t field, size_t next, size_t *out_rva);
    uint32_t (*expect)(const char *module, size_t rva, const uint8_t *bytes, size_t len);
    uint32_t (*primary_vtable)(const char *module, const char *class_name, size_t *out_rva,
                               size_t *out_count);
    uint32_t (*vtable_method)(const char *module, const char *class_name, size_t slot,
                              size_t *out_rva);
    uint32_t (*read)(const char *module, size_t rva, uint8_t *out, size_t len);
    uint32_t (*function_of)(const char *module, size_t rva, size_t *out_begin, size_t *out_end,
                            size_t *out_entry);
    uint32_t (*calls)(const char *module, size_t target, size_t begin, size_t end,
                      size_t *out_rvas, size_t capacity, size_t *out_count);
    uint32_t (*first_call)(const char *module, size_t begin, size_t end, const char *pattern,
                           size_t *out_call, size_t *out_target);
    /* The rva name is exported as, from the module's export table (the one
     * GetProcAddress reads): the exact name, decorated for a C++ symbol
     * ("??0Class@@QEAA@XZ"). An export survives any build that keeps it, so it
     * needs no signature. UNAVAILABLE when the module does not export name or
     * forwards it to another module. */
    uint32_t (*find_export)(const char *module, const char *name, size_t *out_rva);
} DefianceSitesV3;

/* Service version 4: v3's functions, in the same order with the same meaning,
 * then type checks on live objects through MSVC RTTI. This mirrors SitesV4.
 * Core 0.9.0 dev builds may serve only v1 to v3; query v4 and fall back or
 * refuse when it is null. */
typedef struct DefianceSitesV4 {
    uint32_t (*find)(const char *module, const DefianceSiteAlternativeV1 *alternatives,
                     size_t count, size_t *out_rva, size_t *out_index);
    uint32_t (*call_target)(const char *module, size_t rva, size_t *out_rva);
    uint32_t (*branch_target)(const char *module, size_t rva, size_t *out_rva);
    uint32_t (*rip_target)(const char *module, size_t field, size_t next, size_t *out_rva);
    uint32_t (*expect)(const char *module, size_t rva, const uint8_t *bytes, size_t len);
    uint32_t (*primary_vtable)(const char *module, const char *class_name, size_t *out_rva,
                               size_t *out_count);
    uint32_t (*vtable_method)(const char *module, const char *class_name, size_t slot,
                              size_t *out_rva);
    uint32_t (*read)(const char *module, size_t rva, uint8_t *out, size_t len);
    uint32_t (*function_of)(const char *module, size_t rva, size_t *out_begin, size_t *out_end,
                            size_t *out_entry);
    uint32_t (*calls)(const char *module, size_t target, size_t begin, size_t end,
                      size_t *out_rvas, size_t capacity, size_t *out_count);
    uint32_t (*first_call)(const char *module, size_t begin, size_t end, const char *pattern,
                           size_t *out_call, size_t *out_target);
    uint32_t (*find_export)(const char *module, const char *name, size_t *out_rva);
    /* The rva of the type descriptor of exactly class_name (mangled,
     * ".?AVWidget@@") in the module: the type_info its RTTI names the class
     * by. UNAVAILABLE when the module holds none, AMBIGUOUS when more. */
    uint32_t (*type_descriptor)(const char *module, const char *class_name, size_t *out_rva);
    /* The address of the class_name subobject (mangled) of the live object
     * at object, found as dynamic_cast finds it: through the RTTI its vtable
     * points at, to the complete object and its base list, following
     * virtual bases. Classes compare by mangled name, so no module is named.
     * Every read is checked first: a dangling or non-polymorphic pointer
     * returns a status instead of faulting. Positions are addresses here.
     * UNAVAILABLE when the object is not a class_name or has no readable
     * RTTI, AMBIGUOUS when class_name is more than one of its bases, INVALID
     * for a null argument. No access check: a private base still matches. */
    uint32_t (*cast)(const void *object, const char *class_name, void **out_object);
} DefianceSitesV4;

#endif /* DEFIANCE_SITES_H */
