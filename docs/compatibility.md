# Compatibility

What a plugin author can rely on across loader releases and game updates, and
what each version number promises.

## Versions

| Version | Where | Changes when |
|---|---|---|
| Plugin ABI | `DEFIANCE_ABI_VERSION` in `defiance.h`, `ABI_VERSION` in `defiance-api` | The `Api` or `Plugin` struct layout, or a function's meaning, changes. |
| SDK | `defiance-api`'s version; the SDK zip is named after it | Major: a new ABI. Minor: a new optional API, service table or manifest field. Patch: docs, examples, fixes. |
| Service | the `version` passed to `register_service`/`query_service` | A service table's shape or meaning changes. |
| Loader | the release tag | Every release; the release notes name the ABI and SDK it ships. |

The [changelog](../crates/api/CHANGELOG.md) lists each SDK version and the ABI
it targets.

## ABI

The loader loads only plugins built for its own ABI. A plugin built for
another ABI is refused at startup with "wants ABI *n* but this loader is *m*"
in the log, and nothing of it runs. A new ABI is rare: new capabilities arrive
as services (below), which need no ABI change. When one does change, the SDK
major version changes with it, and the changelog says what to rebuild.

Inside one ABI, a newer loader runs a plugin built against an older SDK
unchanged. Check `Api.abi_version` and `reserved == 0` in `init` before using
the table; the examples do.

## Services

A service is named by its provider, name and version, and a consumer asks for
an exact version. A published version never changes shape or meaning: a new
shape is a new version, registered beside the old one. A provider keeps an old
version for at least one loader minor release after its replacement ships,
and the changelog announces a removal one release before it happens.

A consumer that needs a service declares the provider as a dependency in its
manifest (with a minimum provider version where it needs one) and refuses
`init` cleanly when the query returns null. That covers an older loader, a
missing or disabled provider, and a version the provider no longer serves.

## Manifests

The loader ignores manifest keys it does not know, so a manifest written for a
newer loader still loads on an older one; the newer feature does nothing
there. The [JSON Schema](../schema/plugin.schema.json) is stricter and flags
unknown keys, which catches typos. New fields only ever arrive as optional.

## Game updates

A game update moves code. Plugins survive it by finding what they patch at
runtime rather than by fixed addresses:

- Signatures found with `find_pattern` keep working while the bytes they match
  are unchanged. When they change, the search finds nothing (or more than one
  match) and the plugin should refuse that site, log which one, and keep the
  rest working.
- Names served by Core's `game-symbols` service are re-resolved by Core on
  every build. When the loader's maintainers fix a signature there, every
  plugin using the name recovers without a rebuild. A name Core cannot resolve
  on a build reports `SYMBOL_UNAVAILABLE`; handle it like a missing signature.
  [Game symbols](game-symbols.md) lists the names and which are stable.
- A plugin's [expected-write contract](plugin-api.md#optional-expected-write-contract-v1)
  makes the loader refuse the whole plugin, rather than run it half-installed,
  when the writes `init` requests differ from the ones it declared.

On a game build Core does not recognize, `[loader] allow_unknown_build`
(on by default) lets plugins run and refuse, each for itself, what they cannot
find. Online play is not guarded there, so plugins that are not
`multiplayer_safe` stay off. Set it to false to load no gameplay changes on an
unrecognized build. State a plugin's tested game builds in its release notes.
