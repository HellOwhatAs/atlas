//! Forget Atlas's two preview layers for one dimension, then let the survey repopulate them.
use std::collections::VecDeque;
use mod_api::{ClientHost, ConfigEntryKind, ConfigFileError, ConfigFiles, ConfigPath};
use crate::State;

const REQUEST: &[u8] = b"World Atlas LOD preview reset v1\n";

pub(crate) struct ClearPreview {
    layers: [String; 2],
    marker: ConfigPath,
    clearing: bool,
    layer: usize,
    after: Option<String>,
    pending: VecDeque<ConfigPath>,
    retry_at: u64,
}

impl ClearPreview {
    pub(crate) fn new(dir: &str) -> Result<Self, ConfigFileError> {
        Ok(Self {
            layers: [format!("{dir}/preview_v2"), format!("{dir}/preview_fine")],
            marker: ConfigPath::new(&format!("{dir}/clear_lod.pending"))?,
            clearing: false, layer: 0, after: None, pending: VecDeque::new(), retry_at: 0,
        })
    }

    // A missing file also counts as cleared when resuming a partly completed request.
    fn delete(files: &dyn ConfigFiles, path: &ConfigPath) -> Result<(), ConfigFileError> {
        match files.delete(path) {
            Ok(()) | Err(ConfigFileError::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn read_page(&mut self, files: &dyn ConfigFiles) -> Result<(), ConfigFileError> {
        let dir = &self.layers[self.layer];
        let page = match files.list(&ConfigPath::new(dir)?, self.after.as_deref(), 128) {
            Ok(page) => page,
            Err(ConfigFileError::NotFound) => Vec::new(),
            Err(e) => return Err(e),
        };
        let Some(last) = page.last() else {
            self.layer += 1;
            self.after = None;
            return Ok(());
        };
        self.after = Some(last.name.clone());
        for entry in page {
            if entry.stat.kind == ConfigEntryKind::File && crate::store::parse_name(&entry.name).is_some() {
                self.pending.push_back(ConfigPath::new(&format!("{dir}/{}", entry.name))?);
            }
        }
        Ok(())
    }

    fn step(&mut self, host: &dyn ClientHost, until: u64) -> Result<bool, ConfigFileError> {
        let files = host.data_files();
        if self.layer == self.layers.len() {
            Self::delete(files, &self.marker)?;
            return Ok(true);
        }
        if self.pending.is_empty() {
            self.read_page(files)?;
        }
        for _ in 0..8 {
            if host.millis() >= until { break; }
            let Some(path) = self.pending.front() else { break };
            Self::delete(files, path)?;
            self.pending.pop_front();
        }
        Ok(false)
    }
}

impl State {
    fn discard_preview(&mut self, job: &ClearPreview) {
        // An unsaved eviction must not write deleted data back into either layer.
        self.retired.retain(|s| !job.layers.iter().any(|dir| s.dir() == Some(dir.as_str())));
        self.far = Default::default();
        self.image = None;
        self.soft = Default::default();
    }

    // On dimension entry, check for an interrupted reset before reopening either store.
    pub(crate) fn advance_preview_clear(&mut self, host: &dyn ClientHost) {
        let Some(mut job) = self.preview_clear.take() else { return };
        if self.now < job.retry_at {
            self.preview_clear = Some(job);
            return;
        }
        let done = (|| {
            if !job.clearing {
                match host.data_files().read(&job.marker) {
                    Err(ConfigFileError::NotFound) => return Ok(true),
                    Ok(bytes) if bytes == REQUEST => {
                        self.discard_preview(&job);
                        job.clearing = true;
                    }
                    Ok(_) => return Ok(true),
                    Err(e) => return Err(e),
                }
            }
            job.step(host, self.until)
        })();
        match done {
            Ok(true) => {
                let [base, fine] = job.layers;
                self.far.cache = self.reopen(host, base, 32);
                self.far.fine = self.reopen(host, fine, 40);
                if job.clearing { self.note("LOD cache cleared".into()); }
            }
            Ok(false) => self.preview_clear = Some(job),
            Err(e) => {
                if job.retry_at == 0 { self.note(format!("LOD cache unavailable ({e}). Retrying...")); }
                job.retry_at = self.now.saturating_add(3000);
                self.preview_clear = Some(job);
            }
        }
    }
}
