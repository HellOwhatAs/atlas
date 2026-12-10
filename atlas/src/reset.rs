//! The Atlas settings-page reset. The marker survives exit until the last file is gone.
use std::collections::VecDeque;
use mod_api::{ClientHost, ConfigEntry, ConfigEntryKind, ConfigFileError, ConfigFiles, ConfigPath, SettingSpec, SettingValue};
use crate::{ID, State};

pub(crate) const KEY: &str = "reset_all_data";
const MARKER: &str = "atlas_reset_all.pending";
const REQUEST: &[u8] = b"World Atlas: confirmed full reset v1\n";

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
    stack: Vec<Directory>,
    preferences: Vec<SettingSpec>,
}

impl Job {
    fn new() -> Self {
        Self { stack: vec![Directory::new(ConfigPath::root())], preferences: crate::settings() }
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
                dir.entries = page.into();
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
                if let Some(binding) = host.all_keybinds().into_iter().find(|b| b.owner == ID &&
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
    armed: bool,
    work: Option<Job>,
    retry_at: u64,
}

impl State {
    fn begin_full_reset(&mut self) {
        // Do not run leave(): it flushes dirty maps and waypoints to disk.
        self.explore.leave();
        if let Ok(mut server) = crate::SERVER.try_lock() { *server = Default::default(); }
        *self = State::default();
        self.reset.checked = true;
        self.reset.work = Some(Job::new());
    }

    pub(crate) fn reset_button(&mut self, host: &mut dyn ClientHost) {
        if self.reset.work.is_some() { return; }
        match host.setting_choice(KEY) {
            Some(1) => {
                self.reset.armed = true;
                // The native page keeps its displayed selection while open. A newly opened
                // page starts at Reset again. A raw preference write fires no change event.
                host.set_setting(ID, KEY, "0");
            }
            Some(0) if std::mem::take(&mut self.reset.armed) => {
                let result = ConfigPath::new(MARKER).and_then(|path| host.data_files().write(&path, REQUEST));
                match result {
                    Ok(()) => self.begin_full_reset(),
                    Err(e) => { let _ = host.chat_line(mod_api::Text::literal(format!("[Atlas] Cannot start reset ({e})"))); }
                }
            }
            _ => self.reset.armed = false,
        }
    }

    /// Run before any regular map reads or writes, also from frames outside a world.
    pub(crate) fn resetting(&mut self, host: &mut dyn ClientHost) -> bool {
        if self.reset.checked && self.reset.work.is_none() { return false; }
        let now = host.millis();
        if now < self.reset.retry_at { return true; }
        let outcome = (|| {
            if !self.reset.checked {
                match host.data_files().read(&ConfigPath::new(MARKER)?) {
                    Ok(bytes) if bytes == REQUEST => self.begin_full_reset(),
                    Ok(_) | Err(ConfigFileError::NotFound) => {
                        self.reset.checked = true;
                        return Ok(false);
                    }
                    Err(e) => return Err(e),
                }
            }
            if let Some(job) = self.reset.work.as_mut() && job.step(host)? {
                self.reset.work = None;
                let _ = host.chat_line(mod_api::Text::literal("[Atlas] All World Atlas data cleared"));
            }
            Ok(true)
        })();
        match outcome {
            Ok(busy) => { self.reset.retry_at = 0; busy }
            Err(e) => {
                if self.reset.retry_at == 0 {
                    let _ = host.chat_line(mod_api::Text::literal(format!("[Atlas] Data unavailable ({e}). Retrying...")));
                }
                self.reset.retry_at = now.saturating_add(3000);
                true
            }
        }
    }
}
