/* Header-only C++17 helpers over defiance.h and defiance_sites.h: the ABI
 * check, a null-safe log, the optional service handshake, typed wrappers
 * over Core's sites services (v1 to v4), vtable slot redirects over them,
 * and the game's std::string and std::shared_ptr layouts (defiance::msvc).
 * Everything here calls the C tables; nothing adds to the ABI, and a plugin
 * can mix these helpers with direct calls.
 *
 * Needs no exceptions, RTTI or C++ library beyond <cstddef>, <cstdint> and
 * the compiler's <intrin.h>.
 * The handshake state is one inline variable per DLL. See docs/plugin-api.md,
 * "C++ helpers". */
#ifndef DEFIANCE_HPP
#define DEFIANCE_HPP

#include <cstddef>
#include <cstdint>
#include <type_traits>
#include <intrin.h>

#include "defiance.h"
#include "defiance_sites.h"

namespace defiance {

/* Whether api is a table this header's ABI can call through: ABI 5 with its
 * reserved field zero. Check it before any other call. */
inline bool compatible(const DefianceApi *api) {
    return api != nullptr && api->abi_version == DEFIANCE_ABI_VERSION && api->reserved == 0;
}

/* Writes message at a DEFIANCE_LOG_* level to the loader log; does nothing
 * when api or its log is null. */
inline void log(const DefianceApi *api, uint32_t level, const char *message) {
    if (api != nullptr && api->log != nullptr) {
        api->log(level, message);
    }
}

/* The DEFIANCE_SYMBOL_* statuses Core's services return. */
enum class Status : uint32_t {
    Ok = DEFIANCE_SYMBOL_OK,
    UnknownName = DEFIANCE_SYMBOL_UNKNOWN_NAME,
    Unavailable = DEFIANCE_SYMBOL_UNAVAILABLE,
    Ambiguous = DEFIANCE_SYMBOL_AMBIGUOUS,
    AbiMismatch = DEFIANCE_SYMBOL_ABI_MISMATCH,
    Misuse = DEFIANCE_SYMBOL_MISUSE,
    Invalid = DEFIANCE_SYMBOL_INVALID,
};

/* A short name for status, for log lines; "unknown status" for a value this
 * header does not know. */
inline const char *describe(Status status) {
    switch (status) {
    case Status::Ok:
        return "ok";
    case Status::UnknownName:
        return "module not loaded";
    case Status::Unavailable:
        return "not found";
    case Status::Ambiguous:
        return "ambiguous";
    case Status::AbiMismatch:
        return "ABI mismatch";
    case Status::Misuse:
        return "misuse";
    case Status::Invalid:
        return "invalid argument";
    }
    return "unknown status";
}

/* A status and, when it is Status::Ok, a value. value is value-initialized
 * otherwise; do not use it. */
template <typename T> struct Result {
    Status status;
    T value;

    bool ok() const { return status == Status::Ok; }
    explicit operator bool() const { return ok(); }
};

/* What became of one feature at startup. */
enum class Feature : uint32_t { Active, Off, Refused };

/* One startup line naming what a plugin with several features turned on:
 * "label: active: a, b; off: c; refused: d (reason)", leaving out empty
 * groups, or "label: no features". Record each installer's outcome, then log
 * once at the end of init. The label, names and reasons are borrowed, not
 * copied: keep them alive until log or line. Records past Capacity are
 * dropped, and a line longer than the buffer is cut short. */
template <size_t Capacity = 16> class Features {
  public:
    explicit Features(const char *label) : label_(label), count_(0), entries_{} {}

    void record(const char *name, Feature state, const char *reason = nullptr) {
        if (count_ < Capacity) {
            entries_[count_++] = {name, state, reason};
        }
    }
    void active(const char *name) { record(name, Feature::Active); }
    void off(const char *name) { record(name, Feature::Off); }
    void refused(const char *name, const char *reason) { record(name, Feature::Refused, reason); }

    size_t count() const { return count_; }

    /* Writes the line into out, always null-terminated when size is nonzero;
     * returns its length. */
    size_t line(char *out, size_t size) const {
        if (out == nullptr || size == 0) {
            return 0;
        }
        Writer w{out, size, 0};
        w.text(label_);
        w.text(": ");
        static const char *const groups[] = {"active", "off", "refused"};
        bool any_group = false;
        for (uint32_t group = 0; group < 3; ++group) {
            bool first = true;
            for (size_t i = 0; i < count_; ++i) {
                const Entry &entry = entries_[i];
                if (static_cast<uint32_t>(entry.state) != group) {
                    continue;
                }
                if (first) {
                    w.text(any_group ? "; " : "");
                    w.text(groups[group]);
                    w.text(": ");
                    first = false;
                    any_group = true;
                } else {
                    w.text(", ");
                }
                w.text(entry.name);
                if (entry.state == Feature::Refused && entry.reason != nullptr) {
                    w.text(" (");
                    w.text(entry.reason);
                    w.text(")");
                }
            }
        }
        if (!any_group) {
            w.text("no features");
        }
        out[w.length] = '\0';
        return w.length;
    }

    /* Logs the line at DEFIANCE_LOG_INFO. */
    void log(const DefianceApi *api) const {
        char buffer[512];
        line(buffer, sizeof buffer);
        defiance::log(api, DEFIANCE_LOG_INFO, buffer);
    }

  private:
    struct Entry {
        const char *name;
        Feature state;
        const char *reason;
    };
    struct Writer {
        char *out;
        size_t size;
        size_t length;

        void text(const char *s) {
            for (; s != nullptr && *s != '\0' && length + 1 < size; ++s) {
                out[length++] = *s;
            }
        }
    };

    const char *label_;
    size_t count_;
    Entry entries_[Capacity];
};

namespace services {

namespace detail {
/* The handshake's table: the loader's, valid for the process once accepted. */
inline const DefianceServiceApiV1 *table = nullptr;
} // namespace detail

/* Validates and caches the loader's service table; the handshake export
 * (DEFIANCE_SERVICE_HANDSHAKE) calls it. Returns whether it was accepted. */
inline bool accept(const DefianceServiceApiV1 *services) {
    if (services == nullptr || services->version != 1 || services->size < sizeof(DefianceServiceApiV1) ||
        services->query_service == nullptr) {
        return false;
    }
    detail::table = services;
    return true;
}

/* Whether the handshake ran and was accepted; says nothing about providers. */
inline bool available() {
    return detail::table != nullptr;
}

/* The table provider registered under name at exactly version, at least
 * sizeof(T) bytes, or null. Call it during init only, and declare provider
 * in the manifest's depends unless it is DEFIANCE_LOADER_PROVIDER. T must be
 * the table's C type. */
template <typename T> const T *query(const char *provider, const char *name, uint32_t version) {
    if (detail::table == nullptr) {
        return nullptr;
    }
    return static_cast<const T *>(detail::table->query_service(provider, name, version, sizeof(T)));
}

/* Registers table under this plugin's ID; returns register_service's code,
 * or 1 (invalid argument) before the handshake. table must live for the
 * process and stay unchanged. */
template <typename T> int32_t publish(const char *name, uint32_t version, const T *table) {
    if (detail::table == nullptr || detail::table->register_service == nullptr) {
        return 1;
    }
    return detail::table->register_service(name, version, table, sizeof(T));
}

} // namespace services

/* A scoped handle to one service table, acquired by provider, name and exact
 * version when constructed. The loader never frees a table, so releasing is
 * the handle's alone: it drops the pointer when it leaves scope, and a pointer
 * copied out of it stays valid for the process. Move-only, so one handle names
 * one acquisition. */
template <typename T> class Service {
  public:
    Service(const char *provider, const char *name, uint32_t version)
        : table_(services::query<T>(provider, name, version)) {}
    Service(Service &&other) noexcept : table_(other.table_) { other.table_ = nullptr; }
    Service &operator=(Service &&other) noexcept {
        table_ = other.table_;
        other.table_ = nullptr;
        return *this;
    }
    Service(const Service &) = delete;
    Service &operator=(const Service &) = delete;
    ~Service() { table_ = nullptr; }

    const T *get() const { return table_; }
    const T *operator->() const { return table_; }
    explicit operator bool() const { return table_ != nullptr; }

  private:
    const T *table_;
};

/* Where find_any found a site: its rva and which alternative matched. */
struct Found {
    size_t rva;
    size_t index;
};

/* A primary vtable: its first method pointer's rva and its method count. */
struct Vtable {
    size_t rva;
    size_t count;
};

/* A function from the unwind table: [begin, end) is the entry covering the
 * queried rva, entry the function's entry point (the root of a chained,
 * split-off part). Hook entry; walk code within [begin, end). */
struct Function {
    size_t begin;
    size_t end;
    size_t entry;
};

/* A direct call: the call instruction's rva and its target's. */
struct Call {
    size_t rva;
    size_t target;
};

/* Core's sites service bound to one module, such as "logic.dll", over the C
 * table Table at service version Version. Every call returns the service's
 * status, and Status::Misuse when the table is null; values are rvas.
 * Copyable: it holds the table pointer and the module name, which must
 * outlive it (a string literal does). Use the Sites (v1), SitesV2, SitesV3 and
 * SitesV4 names. */
template <typename Table, uint32_t Version> class BasicSites {
  public:
    static constexpr const char *PROVIDER = "defiance.core";
    static constexpr const char *NAME = "sites";
    static constexpr uint32_t VERSION = Version;

    BasicSites(const Table *table, const char *module) : table_(table), module_(module) {}

    /* Queries the service through the handshake; check the result with
     * operator bool. Needs "defiance.core" in the manifest's depends. */
    static BasicSites acquire(const char *module) {
        return BasicSites(services::query<Table>(PROVIDER, NAME, VERSION), module);
    }

    explicit operator bool() const { return table_ != nullptr; }
    const Table *table() const { return table_; }
    const char *module() const { return module_; }

    /* The one rva any of count alternatives finds, and which one found it. */
    Result<Found> find_any(const DefianceSiteAlternativeV1 *alternatives, size_t count) const {
        Found found{};
        if (table_ == nullptr) {
            return {Status::Misuse, found};
        }
        const auto status =
            static_cast<Status>(table_->find(module_, alternatives, count, &found.rva, &found.index));
        return {status, found};
    }

    template <size_t N> Result<Found> find_any(const DefianceSiteAlternativeV1 (&alternatives)[N]) const {
        return find_any(alternatives, N);
    }

    /* One signature: pattern, then the site's offset into a match. */
    Result<size_t> find(const char *pattern, size_t offset = 0) const {
        const DefianceSiteAlternativeV1 alternative = {pattern, offset};
        const auto found = find_any(&alternative, 1);
        return {found.status, found.value.rva};
    }

    /* The target of the e8 rel32 call at rva. */
    Result<size_t> call_target(size_t rva) const { return resolve(table_ ? table_->call_target : nullptr, rva); }

    /* The target of the e8 or e9 rel32 at rva. */
    Result<size_t> branch_target(size_t rva) const {
        return resolve(table_ ? table_->branch_target : nullptr, rva);
    }

    /* What a RIP-relative operand points at: field is its displacement's rva,
     * next the following instruction's. */
    Result<size_t> rip_target(size_t field, size_t next) const {
        size_t out = 0;
        if (table_ == nullptr) {
            return {Status::Misuse, out};
        }
        return {static_cast<Status>(table_->rip_target(module_, field, next, &out)), out};
    }

    /* Status::Ok when the code at rva starts with len bytes. */
    Status expect_bytes(size_t rva, const uint8_t *bytes, size_t len) const {
        if (table_ == nullptr) {
            return Status::Misuse;
        }
        return static_cast<Status>(table_->expect(module_, rva, bytes, len));
    }

    template <size_t N> Status expect_bytes(size_t rva, const uint8_t (&bytes)[N]) const {
        return expect_bytes(rva, bytes, N);
    }

    /* The primary vtable of class_name, mangled as ".?AVWidget@@". */
    Result<Vtable> primary_vtable(const char *class_name) const {
        Vtable vtable{};
        if (table_ == nullptr) {
            return {Status::Misuse, vtable};
        }
        const auto status =
            static_cast<Status>(table_->primary_vtable(module_, class_name, &vtable.rva, &vtable.count));
        return {status, vtable};
    }

    /* The method rva in slot of class_name's primary vtable. */
    Result<size_t> vtable_method(const char *class_name, size_t slot) const {
        size_t out = 0;
        if (table_ == nullptr) {
            return {Status::Misuse, out};
        }
        return {static_cast<Status>(table_->vtable_method(module_, class_name, slot, &out)), out};
    }

    /* Stock little-endian values at rva. */
    Result<uint32_t> read_u32(size_t rva) const { return read_le<uint32_t>(rva); }
    Result<uint64_t> read_u64(size_t rva) const { return read_le<uint64_t>(rva); }

    /* len stock bytes at rva into out. */
    Status read(size_t rva, uint8_t *out, size_t len) const {
        if (table_ == nullptr) {
            return Status::Misuse;
        }
        return static_cast<Status>(table_->read(module_, rva, out, len));
    }

    /* The live address of rva in this module, or null when it is not loaded. */
    void *address(const DefianceApi *api, size_t rva) const {
        if (api == nullptr || api->module_base == nullptr) {
            return nullptr;
        }
        void *base = api->module_base(module_);
        return base == nullptr ? nullptr : static_cast<uint8_t *>(base) + rva;
    }

  protected:
    const Table *table_;
    const char *module_;

  private:
    using Resolve = uint32_t (*)(const char *, size_t, size_t *);

    Result<size_t> resolve(Resolve function, size_t rva) const {
        size_t out = 0;
        if (function == nullptr) {
            return {Status::Misuse, out};
        }
        return {static_cast<Status>(function(module_, rva, &out)), out};
    }

    template <typename T> Result<T> read_le(size_t rva) const {
        uint8_t bytes[sizeof(T)] = {};
        const Status status = read(rva, bytes, sizeof(T));
        T value = 0;
        if (status == Status::Ok) {
            for (size_t i = sizeof(T); i-- > 0;) {
                value = static_cast<T>((value << 8) | bytes[i]);
            }
        }
        return {status, value};
    }
};

/* Core's sites v1 service: signatures, targets, expected bytes, vtables and
 * stock reads. */
using Sites = BasicSites<DefianceSitesV1, 1>;

namespace detail {
/* Whether Out, as calls deduces it, is a pointer calls may write through: a
 * size_t pointer or nullptr, never an array. */
template <typename Out>
inline constexpr bool is_call_pointer =
    !std::is_array_v<std::remove_reference_t<Out>> && std::is_convertible_v<Out, size_t *>;
} // namespace detail

/* Function and call lookups over a table that has v2's functions: the body of
 * SitesV2 to SitesV4. A range is [begin, end) in rvas; begin == end == 0, the
 * default, means every executable section of the module. */
template <typename Table, uint32_t Version> class BasicSitesV2 : public BasicSites<Table, Version> {
  public:
    using BasicSites<Table, Version>::BasicSites;

    /* The function around rva; Status::Unavailable when no unwind entry
     * covers it (a leaf function, or not code). */
    Result<Function> function_of(size_t rva) const {
        Function function{};
        if (table_ == nullptr) {
            return {Status::Misuse, function};
        }
        const auto status = static_cast<Status>(
            table_->function_of(module_, rva, &function.begin, &function.end, &function.entry));
        return {status, function};
    }

    /* Every direct call to target starting in [begin, end), ascending: the
     * first capacity call rvas go to out (which may be null when capacity is
     * 0), and the value is the true count, which may exceed capacity. A byte
     * scan, not a disassembly: check a hit before writing there.
     *
     * out is a pointer (or nullptr); an array goes to the overloads below.
     * Accepting one here would read calls(target, array, begin, end) as
     * capacity begin and range [end, 0): it would compile and search the
     * wrong range. */
    template <typename Out, typename = std::enable_if_t<detail::is_call_pointer<Out>>>
    Result<size_t> calls(size_t target, Out &&out, size_t capacity, size_t begin = 0, size_t end = 0) const {
        return scan_calls(target, out, capacity, begin, end);
    }

    /* Calls to target in every executable section, into an array. */
    template <size_t N> Result<size_t> calls(size_t target, size_t (&out)[N]) const {
        return scan_calls(target, out, N, 0, 0);
    }

    /* Calls to target inside function's [begin, end). */
    template <size_t N> Result<size_t> calls(size_t target, size_t (&out)[N], const Function &function) const {
        return scan_calls(target, out, N, function.begin, function.end);
    }

    /* Calls to target in [begin, end), into an array. */
    template <size_t N> Result<size_t> calls_in(size_t target, size_t (&out)[N], size_t begin, size_t end) const {
        return scan_calls(target, out, N, begin, end);
    }

    /* An array with an explicit capacity, which must not exceed N
     * (Status::Misuse otherwise). */
    template <size_t N>
    Result<size_t> calls(size_t target, size_t (&out)[N], size_t capacity, size_t begin, size_t end) const {
        if (capacity > N) {
            return {Status::Misuse, 0};
        }
        return scan_calls(target, out, capacity, begin, end);
    }

    /* An array followed by one or two bare numbers is ambiguous: a capacity
     * and begin, or begin and end. Neither compiles; name the range with
     * calls_in, or pass the capacity and both bounds. */
    template <size_t N, typename A, typename = std::enable_if_t<std::is_integral_v<A>>>
    Result<size_t> calls(size_t, size_t (&)[N], A) const {
        static_assert(sizeof(A) == 0, "calls(target, array, n) is ambiguous: use calls_in(target, array, "
                                      "begin, end), or calls(target, array, capacity, begin, end)");
        return {Status::Misuse, 0};
    }

    template <size_t N, typename A, typename B,
              typename = std::enable_if_t<std::is_integral_v<A> && std::is_integral_v<B>>>
    Result<size_t> calls(size_t, size_t (&)[N], A, B) const {
        static_assert(sizeof(A) == 0, "calls(target, array, a, b) is ambiguous: use calls_in(target, array, "
                                      "begin, end), or calls(target, array, capacity, begin, end)");
        return {Status::Misuse, 0};
    }

    /* The first direct call starting in [begin, end) whose target's code
     * starts with pattern (signature text, as in find). */
    Result<Call> first_call(const char *pattern, size_t begin = 0, size_t end = 0) const {
        Call call{};
        if (table_ == nullptr) {
            return {Status::Misuse, call};
        }
        const auto status =
            static_cast<Status>(table_->first_call(module_, begin, end, pattern, &call.rva, &call.target));
        return {status, call};
    }

    /* The first such call inside function's [begin, end). */
    Result<Call> first_call(const Function &function, const char *pattern) const {
        return first_call(pattern, function.begin, function.end);
    }

  protected:
    using BasicSites<Table, Version>::table_;
    using BasicSites<Table, Version>::module_;

  private:
    Result<size_t> scan_calls(size_t target, size_t *out, size_t capacity, size_t begin, size_t end) const {
        size_t count = 0;
        if (table_ == nullptr) {
            return {Status::Misuse, count};
        }
        return {static_cast<Status>(table_->calls(module_, target, begin, end, out, capacity, &count)), count};
    }
};

/* Core's sites v2 service: everything Sites does, plus function and call
 * lookups. Core builds that serve only v1 leave it null; fall back to Sites
 * or refuse. */
class SitesV2 : public BasicSitesV2<DefianceSitesV2, 2> {
  public:
    using BasicSitesV2::BasicSitesV2;

    static SitesV2 acquire(const char *module) {
        return SitesV2(services::query<DefianceSitesV2>(PROVIDER, NAME, VERSION), module);
    }
};

/* Export lookup over a table that has v3's functions: the body of SitesV3 and
 * SitesV4. */
template <typename Table, uint32_t Version> class BasicSitesV3 : public BasicSitesV2<Table, Version> {
  public:
    using BasicSitesV2<Table, Version>::BasicSitesV2;

    /* The rva the module exports name as: the exact, decorated name
     * GetProcAddress takes. Status::Unavailable when the module does not
     * export name or forwards it. */
    Result<size_t> find_export(const char *name) const {
        size_t out = 0;
        if (table_ == nullptr) {
            return {Status::Misuse, out};
        }
        return {static_cast<Status>(table_->find_export(module_, name, &out)), out};
    }

  protected:
    using BasicSites<Table, Version>::table_;
    using BasicSites<Table, Version>::module_;
};

/* Core's sites v3 service: everything SitesV2 does, plus export lookup. Core
 * builds that serve only v1 or v2 leave it null; fall back or refuse. */
class SitesV3 : public BasicSitesV3<DefianceSitesV3, 3> {
  public:
    using BasicSitesV3::BasicSitesV3;

    static SitesV3 acquire(const char *module) {
        return SitesV3(services::query<DefianceSitesV3>(PROVIDER, NAME, VERSION), module);
    }
};

/* Core's sites v4 service: everything SitesV3 does, plus type checks on live
 * objects through MSVC RTTI. Core builds that serve only v1 to v3 leave it
 * null; fall back or refuse. The Rust twin is defiance_plugin::class. */
class SitesV4 : public BasicSitesV3<DefianceSitesV4, 4> {
  public:
    using BasicSitesV3::BasicSitesV3;

    static SitesV4 acquire(const char *module) {
        return SitesV4(services::query<DefianceSitesV4>(PROVIDER, NAME, VERSION), module);
    }

    /* The rva of class_name's type descriptor (mangled, ".?AVWidget@@") in
     * the module: the type_info its RTTI names the class by. */
    Result<size_t> type_descriptor(const char *class_name) const {
        size_t out = 0;
        if (table_ == nullptr) {
            return {Status::Misuse, out};
        }
        return {static_cast<Status>(table_->type_descriptor(module_, class_name, &out)), out};
    }

    /* The class_name subobject (mangled) of the live object at object: the
     * pointer dynamic_cast gives, found through the RTTI its vtable points
     * at. Status::Unavailable when object is not a class_name or has no
     * readable RTTI (freed, or not polymorphic), Status::Ambiguous when
     * class_name is more than one of its bases. Every read is checked, so a
     * bad pointer returns a status instead of faulting; a check is not a
     * lock, and an object freed afterwards still faults. Classes compare by
     * name, so the object may come from any module, not only this one; no
     * access check is made. */
    template <typename T = void> Result<T *> cast(const void *object, const char *class_name) const {
        void *out = nullptr;
        if (table_ == nullptr) {
            return {Status::Misuse, nullptr};
        }
        const auto status = static_cast<Status>(table_->cast(object, class_name, &out));
        return {status, static_cast<T *>(out)};
    }

    /* Whether the live object at object is a class_name exactly once. */
    bool is_a(const void *object, const char *class_name) const { return cast(object, class_name).ok(); }
};

/* One vtable slot of a loaded module, resolved by resolve_slot: the slot's
 * rva, the stock method's rva, and the module's load address. A redirect
 * claims the slot's eight bytes, so two plugins redirecting one slot conflict
 * while an entry hook on the stock method coexists with it. The Rust twin is
 * defiance_plugin::vtable::Slot. */
struct SlotRedirect {
    const char *module;
    const char *class_name;
    size_t index;
    size_t rva;
    size_t stock;
    uintptr_t base;
    /* The stock pointer, little-endian: the bytes the slot holds unpatched. */
    uint8_t stock_bytes[8];

    uintptr_t address() const { return base + rva; }
    uintptr_t stock_address() const { return base + stock; }

    /* The pointer the slot holds now. */
    uintptr_t current() const { return *reinterpret_cast<const volatile uintptr_t *>(address()); }

    /* Whether the slot still holds the stock pointer. */
    bool is_stock() const { return current() == stock_address(); }

    /* The patch contract entry for this slot's write. It points into this
     * object, which must outlive the contract. */
    DefiancePatchContractEntryV1 entry() const {
        DefiancePatchContractEntryV1 entry{};
        entry.module = module;
        entry.rva = rva;
        entry.kind = DEFIANCE_PATCH_KIND_BYTES;
        entry.before = stock_bytes;
        entry.before_len = sizeof(stock_bytes);
        return entry;
    }

    /* Requests the write of detour over the stock pointer through
     * patch_bytes, which compares the slot again and refuses a mismatch or an
     * overlapping claim; 0 on success. detour must have the stock method's
     * signature. */
    int32_t redirect(const DefianceApi *api, const void *detour) const {
        if (api == nullptr || api->patch_bytes == nullptr) {
            return -1;
        }
        uint8_t after[8];
        auto value = reinterpret_cast<uintptr_t>(detour);
        for (size_t i = 0; i < sizeof(after); ++i, value >>= 8) {
            after[i] = static_cast<uint8_t>(value);
        }
        return api->patch_bytes(reinterpret_cast<void *>(address()), stock_bytes, after, sizeof(after));
    }
};

/* Resolves slot index of class_name's primary vtable in sites' module.
 * Status::UnknownName when the module is not loaded, Status::Invalid when
 * index is past the vtable's end, and the service's status when the class or
 * method is not found. */
template <typename Table, uint32_t Version>
Result<SlotRedirect> resolve_slot(const BasicSites<Table, Version> &sites, const DefianceApi *api,
                                  const char *class_name, size_t index) {
    SlotRedirect slot{};
    slot.module = sites.module();
    slot.class_name = class_name;
    slot.index = index;
    slot.base = reinterpret_cast<uintptr_t>(sites.address(api, 0));
    if (slot.base == 0) {
        return {Status::UnknownName, slot};
    }
    const auto vtable = sites.primary_vtable(class_name);
    if (!vtable.ok()) {
        return {vtable.status, slot};
    }
    if (index >= vtable.value.count) {
        return {Status::Invalid, slot};
    }
    const auto method = sites.vtable_method(class_name, index);
    if (!method.ok()) {
        return {method.status, slot};
    }
    slot.rva = vtable.value.rva + 8 * index;
    slot.stock = method.value;
    auto value = slot.stock_address();
    for (size_t i = 0; i < sizeof(slot.stock_bytes); ++i, value >>= 8) {
        slot.stock_bytes[i] = static_cast<uint8_t>(value);
    }
    return {Status::Ok, slot};
}

/* The position of the first of count slots that no longer holds its stock
 * pointer, or count when all do. Check every slot before redirecting any, so
 * a slot another patch changed leaves the rest unwritten; a refusal part way
 * through fails init, which discards what it staged. */
inline size_t first_modified(const SlotRedirect *slots, size_t count) {
    for (size_t i = 0; i < count; ++i) {
        if (!slots[i].is_stock()) {
            return i;
        }
    }
    return count;
}

/* The game's standard library objects as its DLLs lay them out. The game
 * builds with MSVC against the dynamic CRT, so these are the MSVC STL's x64
 * release layouts, unchanged since Visual Studio 2015. They describe the
 * game's objects whatever library the plugin builds with. The game's own
 * intrusive count (the "strong reference copy" and "strong reference release"
 * game symbols) is a different scheme. The Rust twin is
 * defiance_plugin::msvc. */
namespace msvc {

/* std::string: a 16-byte inline buffer or a heap pointer, the length, the
 * capacity. The bytes live inline while the capacity is under 16. To give the
 * game a string it keeps, fill one of its strings through the "string assign"
 * game symbol so the game's allocator owns the buffer; an inline string owns
 * no memory and is always safe to hand over. */
struct String {
    static constexpr size_t inline_capacity = 15;

    union {
        char buf[16];
        const char *ptr;
    };
    size_t size;
    size_t capacity;

    /* An empty string, as the game's constructor leaves one. */
    String() : buf{}, size(0), capacity(inline_capacity) {}

    bool is_inline() const { return capacity <= inline_capacity; }

    /* The bytes, zero-terminated: inside the object or the heap buffer. */
    const char *data() const { return is_inline() ? buf : ptr; }

    /* Fills this string with text inline; false, leaving it unchanged, when
     * length is over inline_capacity. */
    bool assign_inline(const char *text, size_t length) {
        if (length > inline_capacity) {
            return false;
        }
        for (size_t i = 0; i < length; ++i) {
            buf[i] = text[i];
        }
        buf[length] = 0;
        size = length;
        capacity = inline_capacity;
        return true;
    }
};
static_assert(sizeof(String) == 32, "MSVC std::string is 32 bytes");

/* std::_Ref_count_base, the control block every shared_ptr and weak_ptr to
 * one object shares. Vtable slot 0 destroys the object, slot 1 frees the
 * block. Each strong reference holds one use; together they hold one weak. */
struct RefCount {
    void (*const *vtable)(RefCount *);
    volatile long uses;
    volatile long weaks;
};

/* std::shared_ptr<T> and std::weak_ptr<T>: the object and its control block.
 * The layout is the same for both; how the game holds it says which. */
template <typename T = void> struct SharedPtr {
    T *ptr = nullptr;
    RefCount *rep = nullptr;

    bool empty() const { return rep == nullptr; }
};
static_assert(sizeof(SharedPtr<>) == 16, "MSVC std::shared_ptr is 16 bytes");

/* Takes one more strong reference, as copying a shared_ptr does. Do this
 * before passing a pointer the plugin keeps to a game function that takes a
 * shared_ptr by value, since the callee releases its argument. */
template <typename T> void retain(const SharedPtr<T> &pointer) {
    if (pointer.rep != nullptr) {
        _InterlockedIncrement(&pointer.rep->uses);
    }
}

namespace detail {
inline void drop_weak(RefCount *rep) {
    if (_InterlockedDecrement(&rep->weaks) == 0) {
        rep->vtable[1](rep);
    }
}
} // namespace detail

/* Drops a strong reference the plugin owns and empties pointer, as a
 * shared_ptr's destructor does: the last strong reference destroys the
 * object, and the last reference of either kind frees the block. */
template <typename T> void release(SharedPtr<T> &pointer) {
    RefCount *rep = pointer.rep;
    pointer = SharedPtr<T>{};
    if (rep != nullptr && _InterlockedDecrement(&rep->uses) == 0) {
        rep->vtable[0](rep);
        detail::drop_weak(rep);
    }
}

/* Drops a weak reference the plugin owns and empties pointer, as a
 * weak_ptr's destructor does. */
template <typename T> void release_weak(SharedPtr<T> &pointer) {
    RefCount *rep = pointer.rep;
    pointer = SharedPtr<T>{};
    if (rep != nullptr) {
        detail::drop_weak(rep);
    }
}

/* A new strong reference from a weak one, or an empty pointer once the object
 * is gone, as weak_ptr::lock does. Drop the result with release. */
template <typename T> SharedPtr<T> lock(const SharedPtr<T> &weak) {
    if (weak.rep == nullptr) {
        return {};
    }
    long uses = weak.rep->uses;
    while (uses != 0) {
        const long seen = _InterlockedCompareExchange(&weak.rep->uses, uses + 1, uses);
        if (seen == uses) {
            return weak;
        }
        uses = seen;
    }
    return {};
}

/* Whether the object behind pointer still lives. */
template <typename T> bool is_alive(const SharedPtr<T> &pointer) {
    return pointer.rep != nullptr && pointer.rep->uses > 0;
}

} // namespace msvc

} // namespace defiance

/* Defines the optional defiance_plugin_services export, once per DLL, at
 * namespace scope. It caches the loader's table for defiance::services. */
#define DEFIANCE_SERVICE_HANDSHAKE()                                                                    \
    extern "C" __declspec(dllexport) int32_t defiance_plugin_services(const DefianceServiceApiV1 *services) { \
        return defiance::services::accept(services) ? 0 : 1;                                            \
    }

#endif /* DEFIANCE_HPP */
