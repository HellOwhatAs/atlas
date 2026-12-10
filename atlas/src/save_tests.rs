//! Exercise the unload deadline and retry ordering with one clock tick per disk write.
use super::{State, Store};
use mod_api::{ClientHost, ConfigEntry, ConfigFileError, ConfigFiles, ConfigPath, ConfigStat};
use std::cell::Cell;

#[derive(Default)]
struct Files {
    writes: Cell<u64>,
    fail_first: Cell<bool>,
}

impl ConfigFiles for Files {
    fn write(&self, path: &ConfigPath, _: &[u8]) -> Result<(), ConfigFileError> {
        self.writes.set(self.writes.get() + 1);
        if self.fail_first.get() && path.as_str().starts_with("first/") {
            return Err(ConfigFileError::Io("unwritable".into()));
        }
        Ok(())
    }

    fn list(&self, _: &ConfigPath, _: Option<&str>, _: u32) -> Result<Vec<ConfigEntry>, ConfigFileError> { Ok(vec![]) }
    fn read(&self, _: &ConfigPath) -> Result<Vec<u8>, ConfigFileError> { Err(ConfigFileError::NotFound) }
    fn stat(&self, _: &ConfigPath) -> Result<Option<ConfigStat>, ConfigFileError> { Ok(None) }
    fn delete(&self, _: &ConfigPath) -> Result<(), ConfigFileError> { Err(ConfigFileError::NotFound) }
}

struct Client(&'static Files);
impl mod_api::Host for Client {}
mod_api::impl_host_areas!(Client);
impl ClientHost for Client {}
mod_api::impl_client_host_areas!(Client, except(client_input));
impl mod_api::prelude::ClientInputClientHost for Client {
    fn millis(&self) -> u64 { self.0.writes.get() }
}

fn dirty_store(files: &'static Files, dir: &str) -> Store {
    let mut store = Store::default();
    store.open(files, dir.into());
    store.put_chunk((0, 0), &[8; 256], &[64; 256], &[0; 256], None);
    store
}

#[test]
fn last_write_before_unload_goes_to_explored_terrain() {
    let client = Client(Box::leak(Box::default()));
    let mut state = State::default();
    state.surface = dirty_store(client.0, "surface");
    state.far.fine = dirty_store(client.0, "preview_fine");
    state.until = 1;
    state.save_before_unload(&client);
    assert!(!state.surface.dirty());
    assert!(state.far.fine.dirty());
}

#[test]
fn unwritable_retired_store_keeps_its_data_and_lets_the_next_store_save() {
    let client = Client(Box::leak(Box::default()));
    let mut state = State::default();
    state.retired = vec![dirty_store(client.0, "first"), dirty_store(client.0, "second")];
    state.until = 10;
    client.0.fail_first.set(true);
    state.flush_retired(&client);
    assert_eq!(state.retired.len(), 1);
    assert_eq!(state.retired[0].dir(), Some("first"));
    assert!(state.retired[0].dirty());
    client.0.fail_first.set(false);
    state.flush_retired(&client);
    assert!(state.retired.is_empty());
}

#[test]
fn global_lod_clear_drops_pending_previews_and_flushes_explored_maps_on_logout() {
    let client = Client(Box::leak(Box::default()));
    let mut state = State::default();
    state.surface = dirty_store(client.0, "sp/playing/dim");
    state.far.fine = dirty_store(client.0, "sp/playing/dim/preview_fine");
    state.retired = vec![
        dirty_store(client.0, "mp/previous/dim/preview_v2"),
        dirty_store(client.0, "sp/previous/dim/preview_fine"),
        dirty_store(client.0, "mp/previous/preview_fine"), // the dimension's explored map
    ];
    state.discard_previews(crate::preview_clear::is_preview_dir);
    assert!(!state.far.cache.is_open() && !state.far.fine.is_open());
    assert_eq!(state.retired.len(), 1);
    assert_eq!(state.retired[0].dir(), Some("mp/previous/preview_fine"));
    state.until = 10;
    state.save_before_unload(&client);
    assert_eq!(client.0.writes.get(), 2);
    assert!(!state.surface.dirty() && state.retired.is_empty());
}
