//! Init-time discovery of provider-owned, versioned function tables.
//!
//! Plugins provide tables under their manifest IDs. The loader provides its own
//! under [`defiance_api::LOADER_PROVIDER`], which any plugin may query without
//! declaring a dependency and no plugin may register under.
use core::ffi::{c_char, c_void, CStr};
use defiance_api::ServiceApiV1;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

#[derive(Clone)]
struct Context {
    owner: usize,
    id: String,
    dependencies: Vec<String>,
}
struct Service {
    owner: usize,
    address: usize,
    size: usize,
    active: bool,
}
#[derive(Default)]
struct Registry {
    tables: BTreeMap<(String, String, u32), Service>,
    /// Who holds a table from whom: (consumer owner, provider ID), recorded on
    /// every successful query. A hot reload of a provider must take these
    /// consumers with it, since they cached the table.
    uses: std::collections::BTreeSet<(usize, String)>,
}

/// The loader's own provider ID, as the registry spells names.
fn loader_id() -> String {
    defiance_api::LOADER_PROVIDER
        .to_str()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// The loader's tables: name, version, address and size.
fn loader_table(name: &str, version: u32) -> Option<(usize, usize)> {
    match (name, version) {
        ("crash-ranges", 1) => Some((
            &crate::crash::RANGES_API as *const _ as usize,
            core::mem::size_of::<defiance_api::CrashRangesV1>(),
        )),
        ("near-memory", 1) => Some((
            &crate::near::API as *const _ as usize,
            core::mem::size_of::<defiance_api::NearMemoryV1>(),
        )),
        ("trace", 1) => Some((
            &crate::trace::API as *const _ as usize,
            core::mem::size_of::<defiance_api::TraceV1>(),
        )),
        ("trace-capture", 1) => Some((
            &crate::trace::capture::API as *const _ as usize,
            core::mem::size_of::<defiance_api::TraceCaptureV1>(),
        )),
        ("session", 1) => Some((
            &crate::session::API as *const _ as usize,
            core::mem::size_of::<defiance_api::SessionV1>(),
        )),
        ("mission-events", 1) => Some((
            &crate::mission_events::API as *const _ as usize,
            core::mem::size_of::<defiance_api::MissionEventsV1>(),
        )),
        ("mission-feed", 1) => Some((
            &crate::mission_events::FEED as *const _ as usize,
            core::mem::size_of::<defiance_api::MissionFeedV1>(),
        )),
        ("squad-panel-observers", 1) => Some((
            &crate::squad_panel::API as *const _ as usize,
            core::mem::size_of::<defiance_api::SquadPanelRefreshV1>(),
        )),
        ("squad-panel-feed", 1) => Some((
            &crate::squad_panel::FEED as *const _ as usize,
            core::mem::size_of::<defiance_api::SquadPanelFeedV1>(),
        )),
        ("multiplayer", 1) => Some((
            &crate::multiplayer::API as *const _ as usize,
            core::mem::size_of::<defiance_api::MultiplayerV1>(),
        )),
        ("original", 1) => Some((
            &crate::original::API as *const _ as usize,
            core::mem::size_of::<defiance_api::OriginalV1>(),
        )),
        ("patch-owners", 1) => Some((
            &crate::hooks::OWNERS_API as *const _ as usize,
            core::mem::size_of::<defiance_api::PatchOwnersV1>(),
        )),
        _ => None,
    }
}

impl Registry {
    fn register(
        &mut self,
        context: &Context,
        name: String,
        version: u32,
        address: usize,
        size: usize,
    ) -> i32 {
        if version == 0 || address == 0 || size == 0 || context.id == loader_id() {
            return 1;
        }
        let key = (context.id.clone(), name, version);
        if self.tables.contains_key(&key) {
            return 3;
        }
        self.tables.insert(
            key,
            Service {
                owner: context.owner,
                address,
                size,
                active: false,
            },
        );
        0
    }
    fn query(
        &mut self,
        context: &Context,
        provider: &str,
        name: &str,
        version: u32,
        size: usize,
    ) -> usize {
        if size == 0 {
            return 0;
        }
        if provider == loader_id() {
            if matches!(name, "squad-panel-observers" | "squad-panel-feed")
                && context.id != "defiance.core"
            {
                return 0;
            }
            return loader_table(name, version)
                .filter(|&(_, table_size)| table_size >= size)
                .map_or(0, |(address, _)| address);
        }
        if !context.dependencies.iter().any(|id| id == provider) {
            return 0;
        }
        let address = self
            .tables
            .get(&(provider.to_owned(), name.to_owned(), version))
            .filter(|s| s.active && s.size >= size)
            .map_or(0, |s| s.address);
        if address != 0 {
            self.uses.insert((context.owner, provider.to_owned()));
        }
        address
    }
    fn finish(&mut self, owner: usize, success: bool) {
        if success {
            for table in self.tables.values_mut().filter(|s| s.owner == owner) {
                table.active = true;
            }
        } else {
            self.tables.retain(|_, s| s.owner != owner);
            self.uses.retain(|(consumer, _)| *consumer != owner);
        }
    }
}

/// The owners of the plugins that hold a table from `provider`.
pub fn consumers(provider: &str) -> Vec<usize> {
    let provider = provider.to_ascii_lowercase();
    registry()
        .lock()
        .unwrap()
        .uses
        .iter()
        .filter(|(_, p)| *p == provider)
        .map(|(owner, _)| *owner)
        .collect()
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
thread_local! { static CURRENT: RefCell<Option<Context>> = const { RefCell::new(None) }; }
fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
}

pub fn begin(owner: usize, id: &str, dependencies: Vec<String>) {
    crate::squad_panel::begin(owner, id);
    CURRENT.with(|slot| {
        *slot.borrow_mut() = Some(Context {
            owner,
            id: id.to_ascii_lowercase(),
            dependencies: dependencies
                .into_iter()
                .map(|id| id.to_ascii_lowercase())
                .collect(),
        })
    });
}
/// The service owner for the current plugin initialization thread, if any.
/// Loader-owned capabilities use this to bind their lifetime to init.
pub fn current_owner() -> Option<usize> {
    CURRENT.with(|slot| slot.borrow().as_ref().map(|context| context.owner))
}
/// Whether the current init already acquired a table from `provider`.
pub(crate) fn current_has_use(provider: &str) -> bool {
    let provider = provider.to_ascii_lowercase();
    CURRENT.with(|slot| {
        let current = slot.borrow();
        let Some(context) = current.as_ref() else {
            return false;
        };
        registry()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .uses
            .contains(&(context.owner, provider))
    })
}
pub fn finish(owner: usize, success: bool) {
    CURRENT.with(|slot| *slot.borrow_mut() = None);
    registry().lock().unwrap().finish(owner, success);
    crate::squad_panel::finish(owner, success);
    if !success {
        crate::trace::capture::close_owner(owner);
        crate::mission_events::close_owner(owner);
    }
}
/// Drop every table a plugin registered, when it is unloaded
/// (`lifecycle::unload`). Consumers that cached a table are unloaded first.
pub fn remove(owner: usize) {
    registry().lock().unwrap().finish(owner, false);
    crate::squad_panel::retire_owner(owner);
    crate::trace::capture::close_owner(owner);
    crate::mission_events::close_owner(owner);
}

/// Drop a plugin's tables but keep its record of the tables it holds while an
/// old copy remains mapped after a retain request or a busy unload.
pub fn withdraw(owner: usize) {
    registry()
        .lock()
        .unwrap()
        .tables
        .retain(|_, s| s.owner != owner);
    crate::squad_panel::retire_owner(owner);
    crate::trace::capture::close_owner(owner);
    crate::mission_events::close_owner(owner);
}

unsafe fn name(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    if bytes.is_empty()
        || bytes.len() > 128
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
    {
        return None;
    }
    Some(unsafe { core::str::from_utf8_unchecked(bytes) }.to_ascii_lowercase())
}
unsafe extern "C" fn register(
    name_ptr: *const c_char,
    version: u32,
    table: *const c_void,
    size: usize,
) -> i32 {
    let Some(name) = (unsafe { name(name_ptr) }) else {
        return 1;
    };
    CURRENT.with(|slot| {
        let context = slot.borrow();
        let Some(context) = context.as_ref() else {
            return 2;
        };
        registry()
            .lock()
            .unwrap()
            .register(context, name, version, table as usize, size)
    })
}
unsafe extern "C" fn query(
    provider: *const c_char,
    service: *const c_char,
    version: u32,
    size: usize,
) -> *const c_void {
    let (Some(provider), Some(service)) = (unsafe { name(provider) }, unsafe { name(service) })
    else {
        return core::ptr::null();
    };
    CURRENT.with(|slot| {
        let context = slot.borrow();
        let Some(context) = context.as_ref() else {
            return core::ptr::null();
        };
        registry()
            .lock()
            .unwrap()
            .query(context, &provider, &service, version, size) as *const c_void
    })
}

pub static API: ServiceApiV1 = ServiceApiV1 {
    version: 1,
    size: core::mem::size_of::<ServiceApiV1>() as u32,
    register,
    query,
};

#[cfg(test)]
mod tests {
    use super::*;
    fn context(owner: usize, id: &str, dependencies: &[&str]) -> Context {
        Context {
            owner,
            id: id.into(),
            dependencies: dependencies.iter().map(|s| s.to_string()).collect(),
        }
    }
    #[test]
    fn publication_version_size_dependency_and_cleanup() {
        let mut r = Registry::default();
        let provider = context(1, "provider", &[]);
        let consumer = context(2, "consumer", &["provider"]);
        assert_eq!(r.register(&provider, "service".into(), 1, 123, 16), 0);
        assert_eq!(r.query(&consumer, "provider", "service", 1, 16), 0);
        r.finish(1, true);
        assert_eq!(r.query(&consumer, "provider", "service", 1, 16), 123);
        assert_eq!(r.query(&consumer, "provider", "service", 2, 16), 0);
        assert_eq!(r.query(&consumer, "provider", "service", 1, 17), 0);
        assert_eq!(r.query(&provider, "provider", "service", 1, 16), 0);
        assert_eq!(r.register(&provider, "service".into(), 1, 456, 16), 3);
        r.finish(1, false);
        assert_eq!(r.query(&consumer, "provider", "service", 1, 16), 0);
    }
    #[test]
    fn the_loader_provides_without_a_dependency_and_cannot_be_impersonated() {
        let mut r = Registry::default();
        let consumer = context(1, "consumer", &[]);
        let size = core::mem::size_of::<defiance_api::CrashRangesV1>();
        assert_eq!(
            r.query(&consumer, "defiance.loader", "crash-ranges", 1, size),
            &crate::crash::RANGES_API as *const _ as usize
        );
        assert_eq!(
            r.query(&consumer, "defiance.loader", "crash-ranges", 2, size),
            0
        );
        assert_eq!(
            r.query(&consumer, "defiance.loader", "crash-ranges", 1, size + 1),
            0
        );
        assert_eq!(r.query(&consumer, "defiance.loader", "missing", 1, 8), 0);
        assert_eq!(
            r.query(&consumer, "defiance.loader", "trace", 1, 16),
            &crate::trace::API as *const _ as usize
        );
        let impostor = context(2, "defiance.loader", &[]);
        assert_eq!(r.register(&impostor, "crash-ranges".into(), 2, 123, 16), 1);
    }

    #[test]
    fn a_query_records_who_holds_the_table() {
        let mut r = Registry::default();
        let provider = context(1, "provider", &[]);
        let consumer = context(2, "consumer", &["provider"]);
        assert_eq!(r.register(&provider, "service".into(), 1, 123, 16), 0);
        r.finish(1, true);
        assert_eq!(r.query(&consumer, "provider", "service", 2, 16), 0);
        assert!(r.uses.is_empty(), "a failed query holds nothing");
        assert_eq!(r.query(&consumer, "provider", "service", 1, 16), 123);
        assert!(r.uses.contains(&(2, "provider".into())));
        r.finish(2, false);
        assert!(
            r.uses.is_empty(),
            "removing the consumer drops what it held"
        );
    }

    #[test]
    fn failed_init_discards_all_versions_and_other_providers_survive() {
        let mut r = Registry::default();
        let a = context(1, "a", &[]);
        let b = context(2, "b", &["a"]);
        for version in [1, 2] {
            assert_eq!(r.register(&a, "x".into(), version, 123, 8), 0);
        }
        assert_eq!(r.register(&b, "x".into(), 1, 456, 8), 0);
        r.finish(2, true);
        r.finish(1, false);
        assert_eq!(r.tables.len(), 1);
        assert_eq!(r.query(&b, "a", "x", 1, 8), 0);
    }
    #[test]
    fn registration_requires_valid_table_and_init_thread() {
        let mut r = Registry::default();
        let context = context(1, "a", &[]);
        for (version, address, size) in [(0, 1, 8), (1, 0, 8), (1, 1, 0)] {
            assert_eq!(r.register(&context, "x".into(), version, address, size), 1);
        }
        begin(987, "test", vec![]);
        assert_eq!(
            std::thread::spawn(|| unsafe {
                register(c"x".as_ptr(), 1, std::ptr::dangling::<c_void>(), 8)
            })
            .join()
            .unwrap(),
            2
        );
        finish(987, false);
        assert_eq!(
            unsafe { register(c"x".as_ptr(), 1, std::ptr::dangling::<c_void>(), 8) },
            2
        );
    }
    #[test]
    fn names_are_canonical_and_invalid_inputs_are_refused() {
        assert_eq!(
            unsafe { name(c"Counter.V1".as_ptr()) }.as_deref(),
            Some("counter.v1")
        );
        assert!(unsafe { name(c"".as_ptr()) }.is_none());
        assert!(unsafe { name(c"bad/name".as_ptr()) }.is_none());
        assert!(unsafe { name(core::ptr::null()) }.is_none());
        let long = std::ffi::CString::new("x".repeat(129)).unwrap();
        assert!(unsafe { name(long.as_ptr()) }.is_none());
        assert!(unsafe { query(c"provider".as_ptr(), c"counter".as_ptr(), 1, 8) }.is_null());
    }
}
