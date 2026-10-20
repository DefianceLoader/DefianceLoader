//! Helpers for the built-in plugins: everything in [`defiance_plugin`], the
//! public Rust plugin SDK, re-exported under this crate's name, plus their
//! patch units ([`units`]), which stay internal to this repository.
pub use defiance_plugin::*;
pub mod units;

#[cfg(test)]
mod tests {
    /// Without the handshake export the loader never binds a plugin's client,
    /// so each of its queries answers None.
    #[test]
    fn every_plugin_that_queries_services_exports_the_handshake() {
        let plugins = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let mut missing = Vec::new();
        for plugin in std::fs::read_dir(&plugins).unwrap() {
            let src = plugin.unwrap().path().join("src");
            let Ok(files) = std::fs::read_dir(&src) else {
                continue;
            };
            let source: String = files
                .filter_map(|file| std::fs::read_to_string(file.unwrap().path()).ok())
                .collect();
            let queries = [
                "defiance_feature_sdk::services::",
                "defiance_plugin::services::",
            ]
            .iter()
            .any(|path| source.contains(path));
            if queries && !source.contains("service_handshake!()") {
                missing.push(src.display().to_string());
            }
        }
        assert!(missing.is_empty(), "no service handshake: {missing:?}");
    }
}
