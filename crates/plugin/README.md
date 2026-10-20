# defiance-plugin

The Rust SDK for [DefianceLoader](https://github.com/DefianceLoader/DefianceLoader)
plugins, over the `defiance-api` ABI crate and the `defiance-sites` scanner,
both re-exported. Its version is the plugin SDK's, always the same as
`defiance-api`'s.

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
defiance-plugin = "0.2"
```

- Typed configuration: `string`, `boolean`, `integer`.
- `contract::build` for the expected-write contract export.
- `crash_handshake!()` reports panics through the loader's crash capture.
- `vtable::resolve` and `vtable::redirect_all` redirect a vtable slot found by
  RTTI class and index, and describe the write for the contract.
- `class::cast` and `class::is_a` check the class of a live object through
  its RTTI without faulting on a bad pointer; `class::type_descriptor` finds
  a class's `type_info`.
- `msvc::MsvcString` reads the game's `std::string` in place, and
  `msvc::retain`, `msvc::release`, `msvc::release_weak` and `msvc::lock` hold
  and drop its `std::shared_ptr` and `std::weak_ptr`; these call nothing in
  the host.
- `service_handshake!()` and typed lookups of the loader's and Core's
  services, such as `services::sites()`, `services::sites_v2()`,
  `services::sites_v3()`, `services::sites_v4()` and `services::game_symbol`.

Every function is a convenience over a call a C or C++ plugin makes through
`defiance.h`; the API reference lists each one beside its C equivalent. A
plugin that uses only `defiance-api` reaches the same host.

- [Writing a plugin](https://github.com/DefianceLoader/DefianceLoader/blob/main/docs/plugin-authoring.md)
- [Rust SDK functions and their C equivalents](https://github.com/DefianceLoader/DefianceLoader/blob/main/docs/plugin-api.md#rust-sdk-functions)
- [Changelog](https://github.com/DefianceLoader/DefianceLoader/blob/main/crates/api/CHANGELOG.md)

Licensed under either of MIT or Apache-2.0, at your option.
