//! The Atlas settings-page reset. The marker survives exit until the last file is gone.
use std::collections::VecDeque;
use mod_api::{ClientHost, ConfigEntry, ConfigEntryKind, ConfigFileError, ConfigFiles, ConfigPath, SettingSpec, SettingValue};
use crate::{ID, State};

pub(crate) const KEY: &str = "reset_all_data";
pub(crate) const LOD_KEY: &str = "clear_lod_cache";
const MARKER: &str = "atlas_reset_all.pending";
const REQUEST: &[u8] = b"World Atlas: confirmed full reset v1\n";
const LOD_REQUEST: &[u8] = b"World Atlas: confirmed LOD cache clear v1\n";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope { All, Lod }

impl Scope {
    fn includes(self, parent: &str, name: &str, kind: ConfigEntryKind) -> bool {
        if self == Self::All { return true; }
        if kind == ConfigEntryKind::Folder {
            if parent.is_empty() { return matches!(name, "sp" | "mp"); }
            return match parent.split('/').count() {
                1 | 2 => true, // World, then dimension.
                3 => crate::preview_clear::is_layer(name),
                _ => false,
            };
        }
        crate::preview_clear::is_preview_dir(parent) && crate::store::parse_name(name).is_some()
    }
}

struct Directory {
    path: ConfigPath,
    after: Option<String>,
    entries: VecDeque<ConfigEntry>,
}

impl Directory {
    fn new(path: ConfigPath) -> Self {
        Self { path, after: None, entries: VecDeque::new() }
    }
}

struct Job {
    scope: Scope,
    stack: Vec<Directory>,
    preferences: Vec<SettingSpec>,
}

impl Job {
    fn new(scope: Scope) -> Self {
        let preferences = if scope == Scope::All { crate::settings() } else { Vec::new() };
        Self { scope, stack: vec![Directory::new(ConfigPath::root())], preferences }
    }

    // Do one host operation at a time and keep the failed entry for a retry.
    fn walk(&mut self, files: &dyn ConfigFiles) -> Result<(), ConfigFileError> {
        let dir = self.stack.last_mut().expect("pending directory");
        let Some(entry) = dir.entries.front() else {
            let page = match files.list(&dir.path, dir.after.as_deref(), 128) {
                Ok(page) => page,
                Err(ConfigFileError::NotFound) => Vec::new(),
                Err(e) => return Err(e),
            };
            if let Some(last) = page.last() {
                dir.after = Some(last.name.clone());
                dir.entries = page.into_iter().filter(|e|
                    self.scope.includes(dir.path.as_str(), &e.name, e.stat.kind)).collect();
            } else {
                self.stack.pop();
            }
            return Ok(());
        };
        let root = dir.path.as_str();
        let name = if root.is_empty() { entry.name.clone() } else { format!("{root}/{}",entry.name) };
        let path = ConfigPath::new(&name)?;
        let folder = entry.stat.kind == ConfigEntryKind::Folder;
        if entry.stat.kind == ConfigEntryKind::File && name != MARKER {
            match files.delete(&path) {
                Ok(()) | Err(ConfigFileError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        dir.entries.pop_front();
        if folder { self.stack.push(Directory::new(path)); }
        Ok(())
    }

    fn restore(host: &dyn ClientHost, spec: &SettingSpec) -> Result<(), ConfigFileError> {
        let default = spec.default_value();
        let current = || match default {
            SettingValue::Toggle(_) => host.setting_bool(&spec.key).map(SettingValue::Toggle),
            SettingValue::Choice(_) => host.setting_choice(&spec.key).map(|v| SettingValue::Choice(v as usize)),
            SettingValue::Range(_) => host.setting_f64(&spec.key).map(SettingValue::Range),
            SettingValue::Color(_) => host.setting_color(&spec.key).map(SettingValue::Color),
            _ => None,
        };
        if current() == Some(default) { return Ok(()); }
        let raw = spec.store(default).ok_or(ConfigFileError::InvalidPath)?;
        host.set_setting(ID, &spec.key, &raw);
        if current() == Some(default) { Ok(()) }
        else { Err(ConfigFileError::Io(format!("could not restore {}", spec.key))) }
    }

    fn step(&mut self, host: &mut dyn ClientHost) -> Result<bool, ConfigFileError> {
        let files = host.data_files();
        let until = host.millis().saturating_add(3);
        for _ in 0..12 {
            if !self.stack.is_empty() {
                self.walk(files)?;
            } else if let Some(spec) = self.preferences.last() {
                Self::restore(host, spec)?;
                self.preferences.pop();
            } else {
                if self.scope == Scope::All && let Some(binding) = host.all_keybinds().into_iter().find(|b| b.owner == ID &&
                    (b.key != b.default_key || b.modifiers != b.default_modifiers)) {
                    if !host.set_keybind(ID, &binding.id, &binding.default_key, binding.default_modifiers) {
                        return Err(ConfigFileError::Io(format!("could not restore key {}", binding.id)));
                    }
                    // Recheck the live key table after Horizon applies the change.
                    return Ok(false);
                }
                match files.delete(&ConfigPath::new(MARKER)?) {
                    Ok(()) | Err(ConfigFileError::NotFound) => return Ok(true),
                    Err(e) => return Err(e),
                }
            }
            if host.millis() >= until { break; }
        }
        Ok(false)
    }
}

#[derive(Default)]
pub(crate) struct Reset {
    checked: bool,
    armed: Option<Scope>,
    work: Option<Job>,
    retry_at: u64,
}

impl Reset {
    pub(crate) fn clearing_lod(&self) -> bool {
        self.work.as_ref().is_some_and(|job| job.scope == Scope::Lod)
    }
}

impl State {
    fn begin_reset(&mut self, scope: Scope) {
        match scope {
            Scope::All => {
                // Do not run leave(): it flushes dirty maps and waypoints to disk.
                self.explore.leave();
                if let Ok(mut server) = crate::SERVER.try_lock() { *server = Default::default(); }
                *self = State::default();
            }
            Scope::Lod => {
                // A later eviction, dimension change or logout must not resurrect stale regions.
                self.preview_clear = None;
                self.discard_previews(crate::preview_clear::is_preview_dir);
            }
        }
        self.reset.checked = true;
        self.reset.armed = None;
        self.reset.work = Some(Job::new(scope));
    }

    pub(crate) fn reset_button(&mut self, host: &mut dyn ClientHost, key: &str) {
        let scope = match key { KEY => Scope::All, LOD_KEY => Scope::Lod, _ => return };
        // Honour any interrupted operation before accepting a new confirmation.
        if !self.reset.checked && self.resetting(host) { return; }
        if self.reset.work.is_some() {
            host.set_setting(ID, key, "0");
            return;
        }
        match host.setting_choice(key) {
            Some(1) => {
                self.reset.armed = Some(scope);
                // The native page keeps its displayed selection while open. A newly opened
                // page starts at Reset again. A raw preference write fires no change event.
                host.set_setting(ID, key, "0");
            }
            Some(0) if self.reset.armed.take() == Some(scope) => {
                let request = if scope == Scope::All { REQUEST } else { LOD_REQUEST };
                let result = ConfigPath::new(MARKER).and_then(|path| host.data_files().write(&path, request));
                match result {
                    Ok(()) => self.begin_reset(scope),
                    Err(e) => { let _ = host.chat_line(mod_api::Text::literal(format!("[Atlas] Cannot start reset ({e})"))); }
                }
            }
            _ => self.reset.armed = None,
        }
    }

    /// Run before any regular map reads or writes, also from frames outside a world.
    pub(crate) fn resetting(&mut self, host: &mut dyn ClientHost) -> bool {
        if self.reset.checked && self.reset.work.is_none() { return false; }
        let now = host.millis();
        if now < self.reset.retry_at { return !self.reset.clearing_lod(); }
        let outcome = (|| {
            if !self.reset.checked {
                match host.data_files().read(&ConfigPath::new(MARKER)?) {
                    Ok(bytes) if bytes == REQUEST => self.begin_reset(Scope::All),
                    Ok(bytes) if bytes == LOD_REQUEST => self.begin_reset(Scope::Lod),
                    Ok(_) | Err(ConfigFileError::NotFound) => {
                        self.reset.checked = true;
                        return Ok(false);
                    }
                    Err(e) => return Err(e),
                }
            }
            let lod = self.reset.clearing_lod();
            if let Some(job) = self.reset.work.as_mut() && job.step(host)? {
                self.reset.work = None;
                let message = if lod {
                    if let Some(dir) = self.dim_dir() { self.open_preview(host, &dir); }
                    "[Atlas] LOD previews cleared for all worlds"
                } else { "[Atlas] All World Atlas data cleared" };
                let _ = host.chat_line(mod_api::Text::literal(message));
            }
            Ok(!lod)
        })();
        match outcome {
            Ok(busy) => { self.reset.retry_at = 0; busy }
            Err(e) => {
                if self.reset.retry_at == 0 {
                    let _ = host.chat_line(mod_api::Text::literal(format!("[Atlas] Data unavailable ({e}). Retrying...")));
                }
                self.reset.retry_at = now.saturating_add(3000);
                !self.reset.clearing_lod()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lod_clear_only_selects_atlas_preview_regions() {
        use ConfigEntryKind::{File, Folder};
        let scope = Scope::Lod;
        assert!(scope.includes("", "sp", Folder) && scope.includes("", "mp", Folder));
        assert!(!scope.includes("", "export", Folder));
        assert!(scope.includes("sp/home/preview_fine", "preview_v2", Folder));
        assert!(!scope.includes("mp/world/dim", "cave.3", Folder));
        for layer in ["preview_v2", "preview_fine"] {
            assert!(scope.includes(&format!("mp/world/dim/{layer}"), "r.-7.2.bin", File));
        }
        for parent in ["sp/home", "sp/home/preview_fine", "mp/world/dim/cave.3",
                       "mp/world/dim/x/preview_fine", "export/home/dim/preview_v2"] {
            assert!(!scope.includes(parent, "r.-7.2.bin", File));
        }
        assert!(!scope.includes("sp/home/dim/preview_v2", "waypoints.txt", File));
    }
}
