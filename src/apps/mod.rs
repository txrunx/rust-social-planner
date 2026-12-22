//! Every app lives in its own folder here and is switched on in `client.toml`.
//! This file is the only place that connects them to the rest of the program.

pub mod posts;

use crate::auth::Role;
use crate::config::Config;
use crate::db::Writer;
use crate::error::Result;
use crate::{alerts, App};
use axum::Router;

/// What the apps keep in memory while the program runs.
pub struct Running {
    pub posts: posts::Engine,
}

impl Running {
    pub fn new(_: &Config) -> std::result::Result<Self, String> {
        Ok(Self {
            posts: posts::Engine::new()?,
        })
    }
}

pub fn create_tables(w: &Writer) -> Result<()> {
    posts::create_tables(w)?;
    Ok(())
}

pub fn routes(config: &Config) -> Router<App> {
    let mut router = Router::new();
    if config.apps.posts {
        router = router.merge(posts::routes());
    }
    if config.apps.use_alerts() {
        router = router.merge(alerts::routes());
    }
    router
}

/// Menu entries of the enabled apps: address, label and the role that sees it.
/// The first one a person may see is their start page.
pub fn menu(config: &Config) -> Vec<(&'static str, &'static str, Role)> {
    let mut menu = Vec::new();
    if config.apps.posts {
        menu.push(posts::MENU);
    }
    if config.apps.use_alerts() {
        menu.push(alerts::MENU);
    }
    menu
}

pub fn start_jobs(app: &App) {
    if app.config.apps.posts {
        tokio::spawn(posts::publish_posts(app.clone()));
    }
}

