//! Nobody has confirmed the boundary around an agent on this system, and no
//! program is started here. The page says so.
use super::Setup;
use crate::desk::{Desk, Host};
use crate::engine::Engine;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub struct Agents;

impl Agents {
    pub fn new<E, H>(_desk: Arc<Desk<E, H>>, _directory: &Path, _setup: Setup) -> Self
    where
        E: Engine + Sync,
        H: Host + Send + Sync + 'static,
    {
        Self
    }

    pub fn call(&self, _request: Value) -> Value {
        json!({ "ok": { "here": false } })
    }

    pub fn notice(&self) {}

    pub fn tick(&self) -> bool {
        false
    }

    pub fn busy(&self) -> bool {
        false
    }

    pub fn close(&self) {}
}
