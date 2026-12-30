pub mod config;
pub mod index;
pub mod launch;
pub mod macos;
pub mod model;
pub mod provider;
pub mod providers;
pub mod search;
pub mod sources;
pub mod windows;

pub use config::Config;
pub use index::Index;
pub use model::{AppEntry, Icon, LaunchSpec, Source};
pub use provider::{
    Action, Activation, Hit, Provider, Registry, ResultItem, Tier, UninstallSpec, WatchSpec,
};
