//! One startup line naming what a plugin with several features turned on.
//!
//! A plugin records each feature's outcome as its installer returns, then
//! logs [`Features::line`] once at the end of init, so a player reading the
//! log sees "performance: active: grass sort, view sort; off: mesh sort;
//! refused: shadow fit (...)" instead of piecing it together from one line
//! per feature. The installers keep their own detailed warnings; the line is
//! the summary.

use defiance_api::{Api, LOG_INFO};
use std::ffi::CString;

/// What became of one feature at startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Feature {
    /// Installed and working.
    Active,
    /// Left off by its setting.
    Off,
    /// Turned on but not installed, with the reason.
    Refused(String),
}

impl<E: core::fmt::Display> From<Result<(), E>> for Feature {
    fn from(result: Result<(), E>) -> Self {
        match result {
            Ok(()) => Feature::Active,
            Err(e) => Feature::Refused(e.to_string()),
        }
    }
}

/// A setting that is on is [`Feature::Active`], one that is off
/// [`Feature::Off`]: for features that install with the plugin as a whole.
impl From<bool> for Feature {
    fn from(on: bool) -> Self {
        if on {
            Feature::Active
        } else {
            Feature::Off
        }
    }
}

/// The outcomes of a plugin's features, in the order they were recorded.
#[derive(Debug)]
pub struct Features {
    label: &'static str,
    entries: Vec<(&'static str, Feature)>,
}

impl Features {
    /// An empty table whose line starts with `label`, such as "performance".
    pub fn new(label: &'static str) -> Self {
        Self {
            label,
            entries: Vec::new(),
        }
    }

    /// Records `name`'s outcome.
    pub fn record(&mut self, name: &'static str, feature: impl Into<Feature>) {
        self.entries.push((name, feature.into()));
    }

    /// The recorded outcomes.
    pub fn entries(&self) -> &[(&'static str, Feature)] {
        &self.entries
    }

    /// "label: active: a, b; off: c; refused: d (reason)", leaving out empty
    /// groups, or "label: no features" when nothing was recorded.
    pub fn line(&self) -> String {
        let names = |want: fn(&Feature) -> bool| -> Vec<String> {
            self.entries
                .iter()
                .filter(|(_, feature)| want(feature))
                .map(|(name, feature)| match feature {
                    Feature::Refused(reason) => format!("{name} ({reason})"),
                    _ => (*name).to_string(),
                })
                .collect()
        };
        let groups: Vec<String> = [
            ("active", names(|f| *f == Feature::Active)),
            ("off", names(|f| *f == Feature::Off)),
            ("refused", names(|f| matches!(f, Feature::Refused(_)))),
        ]
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(group, names)| format!("{group}: {}", names.join(", ")))
        .collect();
        if groups.is_empty() {
            format!("{}: no features", self.label)
        } else {
            format!("{}: {}", self.label, groups.join("; "))
        }
    }

    /// Logs [`Features::line`] at `LOG_INFO`.
    ///
    /// # Safety
    /// `api` must be the table the loader passed to init.
    pub unsafe fn log(&self, api: &Api) {
        let text = CString::new(self.line().replace('\0', "")).unwrap_or_default();
        (api.log)(LOG_INFO, text.as_ptr());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_keep_their_order_and_skip_empty_ones() {
        let mut features = Features::new("performance");
        features.record("grass sort", Feature::Active);
        features.record("mesh sort", Feature::Off);
        features.record("view sort", Ok::<(), String>(()));
        features.record("shadow fit", Err::<(), _>("its call was not found"));
        assert_eq!(
            features.line(),
            "performance: active: grass sort, view sort; off: mesh sort; \
             refused: shadow fit (its call was not found)"
        );
        let mut off = Features::new("x");
        off.record("a", Feature::Off);
        assert_eq!(off.line(), "x: off: a");
        assert_eq!(Features::new("x").line(), "x: no features");
    }
}
