//! AppSource "weft-macos" : les apps macOS installées par Weft, exposées
//! comme n'importe quelle autre.

use crate::macos::store::AppStore;
use crate::macos::MacosRoot;
use crate::model::{AppEntry, Icon, LaunchSpec, Source};
use crate::sources::AppSource;

pub struct MacosAppsScanner {
    store: AppStore,
}

impl MacosAppsScanner {
    pub fn new() -> Option<Self> {
        MacosRoot::open_default().map(Self::with_root)
    }

    /// Racine explicite (tests).
    pub fn with_root(root: MacosRoot) -> Self {
        Self { store: AppStore::new(root) }
    }
}

impl AppSource for MacosAppsScanner {
    fn name(&self) -> &'static str {
        "weft-macos"
    }

    fn scan(&self) -> Vec<AppEntry> {
        self.store
            .list()
            .into_iter()
            .map(|app| AppEntry {
                id: format!("weft-macos:{}", app.slug),
                name: app.manifest.name.clone(),
                description: None,
                icon: app.icon_path().map(Icon::Path),
                launch: LaunchSpec::MacosApp(app.slug),
                source: Source::Darling,
                keywords: Vec::new(),
            })
            .collect()
    }
}
