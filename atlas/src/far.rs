//! A separate, persistent preview for unsurveyed surface pixels.
use std::collections::HashMap;

use mod_api::{BlockState, ClientHost, Heightmap, HostBlockStates, LevelRef};

use crate::render::{Frame, Palette};
use crate::preview_sample::{Info, Source};
use crate::store::{REGION, Store, WATER};

const CELL: i32 = 4;
const REGION_BLOCKS: i32 = REGION * CELL;
const BATCH: usize = 128;
const RETRY_MS: u64 = 2500;
const REFRESH_MS: u64 = 5_000;

#[derive(Clone, Copy, Default)]
struct Sample {
    color: u8,
    height: i16,
    depth: u8,
    resident: bool,
}

impl Sample {
    fn new(color: u8, height: i32, depth: u8, resident: bool) -> Self {
        Self { color, height: height.clamp(i16::MIN.into(), i16::MAX.into()) as i16, depth, resident }
    }
}

#[derive(Default)]
struct Colors {
    tiles: resident::TileReader,
    blocks: HashMap<BlockState, u8>,
    names: HashMap<String, material::LodColor>,
}

impl Colors {
    fn state(&mut self, host: &dyn ClientHost, block: BlockState) -> u8 {
        if let Some(&color) = self.blocks.get(&block) {
            return color;
        }
        let Some(color) = host.block_states().map_color(block) else { return 0 };
        let color = color.min(61);
        self.blocks.insert(block, color);
        color
    }

    fn named(&mut self, host: &dyn ClientHost, name: String, snow_expected: bool) -> u8 {
        if let Some(&color) = self.names.get(&name) {
            return color.resolve(snow_expected);
        }
        let Some(block) = host.block_state_id(&name) else { return 0 };
        let color = self.state(host, block);
        if color == 0 { return 0; }
        let material = material::LodColor::from_name(color, &name);
        self.names.insert(name, material);
        material.resolve(snow_expected)
    }

    fn resident_sample(&mut self, host: &dyn ClientHost, level: Option<LevelRef>, x: i32, top: i32, z: i32,
                       first: BlockState) -> Option<Sample> {
        let mut block = first;
        for offset in 1..=8 {
            let y = top - offset;
            let color = self.state(host, block);
            if color != 0 {
                // Preview water gets a medium depth until the survey measures it.
                return Some(Sample::new(color, y, if color == WATER { 6 } else { 0 }, true));
            }
            block = level?.block_state(host, [x, y - 1, z])?;
        }
        None
    }

    fn read(&mut self, host: &dyn ClientHost, dim: &str, positions: &[(i32, i32)]) -> Vec<Option<Sample>> {
        let mut result = self.resident(host, dim, positions);
        let mut indices = Vec::new();
        let mut missing = Vec::new();
        for (i, &pos) in positions.iter().enumerate() {
            if result[i].is_none() {
                indices.push(i);
                missing.push(pos);
            }
        }
        for (i, sample) in indices.into_iter().zip(self.ground(host, dim, &missing)) {
            result[i] = sample;
        }
        result
    }

    fn survey_chunks(&mut self, host: &dyn ClientHost, dim: &str, now: u64, chunks: &[Point],
                     coarse_grid: i32, resident_grid: i32, cache: &mut Store, fine: &mut Store) {
        let centers = self.read(host, dim, chunks);
        self.tiles.prefetch(host, dim, chunks, &centers);
        let mut ground_points = Vec::new();
        let mut live_points = Vec::new();
        for (&(x, z), sample) in chunks.iter().zip(&centers) {
            let live = sample.is_some_and(|s| s.resident);
            let grid = if live { resident_grid } else { coarse_grid };
            if let Some(s) = sample {
                let level = if live { 4 } else { self.tiles.pitch_at(x, z, now).unwrap_or(16).max(16).ilog2() as u8 };
                let packed = if live { Info::resident(4, s.depth) } else { Info::surface(level, s.depth) };
                cache.put_preview((x - 8) / CELL, (z - 8) / CELL, 4, s.color, s.height, packed);
            }
            if grid == 16 { continue; }
            let points = if live { &mut live_points } else { &mut ground_points };
            for dz in (0..16).step_by(grid as usize) {
                for dx in (0..16).step_by(grid as usize) {
                    points.push((x - 8 + dx + grid / 2, z - 8 + dz + grid / 2));
                }
            }
        }

        for batch in ground_points.chunks(BATCH) {
            for (&(x,z), s) in batch.iter().zip(self.ground(host, dim, batch)) {
                let Some(s) = s else { continue };
                let width = self.tiles.pitch_at(x, z, now).unwrap_or(coarse_grid).max(coarse_grid);
                let packed = Info::surface(width.ilog2() as u8, s.depth);
                let w = coarse_grid / CELL;
                cache.put_preview(x.div_euclid(coarse_grid) * w, z.div_euclid(coarse_grid) * w,
                    w as usize, s.color, s.height, packed);
            }
        }
        // A resident column outside the ordinary survey radius still offers real blocks.
        // Sample each visible subcell before moving on to farther chunks.
        for batch in live_points.chunks(BATCH) {
            for (&(x,z), s) in batch.iter().zip(self.resident(host, dim, batch)) {
                let Some(s) = s else { continue };
                let grid = resident_grid;
                let (bx,bz) = (x.div_euclid(grid)*grid, z.div_euclid(grid)*grid);
                if grid < CELL {
                    fine.put_preview(bx,bz,grid as usize,s.color,s.height,Info::resident(grid.ilog2() as u8,s.depth));
                }
                if grid >= CELL || (bx.rem_euclid(CELL) == (CELL/2)/grid*grid && bz.rem_euclid(CELL) == (CELL/2)/grid*grid) {
                    cache.put_preview(x.div_euclid(CELL),z.div_euclid(CELL),(grid/CELL).max(1) as usize,
                        s.color,s.height,Info::resident(grid.max(CELL).ilog2() as u8,s.depth));
                }
            }
        }

        let mut unresolved = Vec::new();
        for (&pos, sample) in chunks.iter().zip(centers) {
            if !sample.is_some_and(|s| s.resident) {
                let fine_layer = (resident_grid < CELL).then_some(&mut *fine);
                self.tiles.paint(host, cache, fine_layer, pos, now, sample, &mut unresolved);
            }
        }
        for batch in unresolved.chunks(BATCH) {
            let coords: Vec<_> = batch.iter().map(|p| p.center()).collect();
            for (p, sample) in batch.iter().zip(self.ground(host, dim, &coords)) {
                let color = sample.map_or(p.estimate, |s| s.color);
                let tag = |level| match sample {
                    Some(s) => Info::surface(level, s.depth),
                    None => Info::tile(level, false, 0),
                };
                if p.base {
                    cache.put_preview(p.x.div_euclid(CELL),p.z.div_euclid(CELL),1,color,p.height,tag(p.level.max(2)));
                }
                if p.fine {
                    fine.put_preview(p.x,p.z,p.stride,color,p.height,tag(p.level));
                }
            }
        }
    }

    fn ground(&mut self, host: &dyn ClientHost, dim: &str, positions: &[(i32, i32)]) -> Vec<Option<Sample>> {
        if positions.is_empty() { return Vec::new(); }
        let Ok(columns) = host.client_far_surface(positions) else { return vec![None; positions.len()] };
        columns.into_iter().map(|c| {
            let c = c?;
            let sample = if let Some(top) = c.water.filter(|y| *y > c.height) {
                let color = if dim == crate::waypoints::NETHER { 4 } else { WATER };
                Sample::new(color, top.saturating_sub(1), top.saturating_sub(c.height).clamp(1, 10) as u8, false)
            } else {
                let snowy = material::snow_expected(dim, &c.biome);
                Sample::new(self.named(host, c.block, snowy), c.height.saturating_sub(1), 0, false)
            };
            (sample.color != 0).then_some(sample)
        }).collect()
    }

}

// Uses the resident-column interface available in this Horizon build.
#[path = "far_resident.rs"]
mod resident;
#[path = "far_material.rs"]
mod material;

#[derive(Clone, Copy, Default, PartialEq)]
struct Area {
    x0: i32,
    z0: i32,
    x1: i32,
    z1: i32,
    finest: i32,
}

impl Area {
    fn around(frame: Frame) -> Self {
        let finest = (frame.step.clamp(4, 16) as u32).next_power_of_two() as i32;
        let align = 8 * finest;
        let extent = |origin: i32, count: usize| {
            let last = origin + (count as i32 - 1) * frame.step;
            (origin.div_euclid(align) * align, (last.div_euclid(align) + 1) * align)
        };
        let (x0, x1) = extent(frame.x0, frame.w);
        let (z0, z1) = extent(frame.z0, frame.h);
        Self { x0, z0, x1, z1, finest }
    }
}

type Point = (i32, i32);

/// Follow the regular chunk survey's square rings, clipped to the current view.
#[derive(Default)]
struct Walk {
    origin: Point,
    min: Point,
    max: Point,
    rings: std::ops::Range<i32>,
    offsets: std::vec::IntoIter<Point>,
}

impl Walk {
    fn reset(&mut self, area: Area, focus: Point) {
        let x0 = area.x0.div_euclid(16);
        let x1 = (area.x1 - 1).div_euclid(16);
        let z0 = area.z0.div_euclid(16);
        let z1 = (area.z1 - 1).div_euclid(16);
        let x = focus.0.div_euclid(16).clamp(x0, x1);
        let z = focus.1.div_euclid(16).clamp(z0, z1);
        self.origin = (x, z);
        self.min = (x0 - x, z0 - z);
        self.max = (x1 - x, z1 - z);
        let last = (x - x0).max(x1 - x).max(z - z0).max(z1 - z);
        self.rings = 0..last + 1;
        self.offsets = Default::default();
    }

    fn next(&mut self) -> Option<Point> {
        loop {
            if let Some((dx, dz)) = self.offsets.next() {
                return Some(((self.origin.0 + dx) * 16 + 8, (self.origin.1 + dz) * 16 + 8));
            }
            let ring = self.rings.next()?;
            self.offsets = crate::scan::ring_in(ring, self.min, self.max).into_iter();
        }
    }
}

#[derive(Default)]
struct SurveyPass {
    area: Area,
    walk: Walk,
    resume_at: u64,
    next_refresh: u64,
    refresh: bool,
    delayed: std::collections::VecDeque<(u64, Point)>,
    queued: std::collections::HashSet<Point>,
    next_retry: u64,
    // Already painted neighbours for which a finer, usable tile was just observed.
    ready: std::collections::VecDeque<Point>,
}

impl SurveyPass {
    fn begin(&mut self, area: Area, focus: Point, now: u64) {
        if self.area != area {
            self.area = area;
            self.walk.reset(area, focus);
            self.resume_at = 0;
            self.next_refresh = now + RETRY_MS / 2;
            self.refresh = false;
            self.delayed.clear();
            self.queued.clear();
            self.ready.clear();
        } else if self.resume_at != 0 && now >= self.resume_at {
            self.resume_at = 0;
            self.walk.reset(area, focus);
            self.refresh = now >= self.next_refresh;
            if self.refresh { self.next_refresh = now + REFRESH_MS; }
        }
    }

    fn schedule(&mut self, pos: Point, now: u64) {
        if self.delayed.len() < 256 && self.queued.insert(pos) {
            self.delayed.push_back((now + RETRY_MS, pos));
        }
    }

    fn due(&mut self, now: u64) -> Option<Point> {
        if self.delayed.front()?.0 > now { return None; }
        let (_, pos) = self.delayed.pop_front()?;
        self.queued.remove(&pos);
        Some(pos)
    }
}

pub struct FarMap {
    pub cache: Store,
    pub fine: Store,
    pub gap: Option<(i32,i32)>,
    foreground: SurveyPass,
    background: SurveyPass,
    colors: Colors,
}

impl Default for FarMap {
    fn default() -> Self {
        Self { cache: Store::keeping(32), fine: Store::keeping(40), gap: None, foreground: SurveyPass::default(), background: SurveyPass::default(), colors: Colors::default() }
    }
}

impl FarMap {
    /// Queue only the region files covering this view. A warm region paints all of its cells at once.
    pub fn prepare(&mut self, frame: Frame) {
        let a = Area::around(frame);
        for rz in a.z0.div_euclid(REGION_BLOCKS)..=(a.z1 - 1).div_euclid(REGION_BLOCKS) {
            for rx in a.x0.div_euclid(REGION_BLOCKS)..=(a.x1 - 1).div_euclid(REGION_BLOCKS) {
                self.cache.want((rx, rz));
                self.cache.touch((rx, rz));
            }
        }
        self.cache.pump(1);
        if frame.step < CELL {
            for rz in a.z0.div_euclid(REGION)..=(a.z1 - 1).div_euclid(REGION) {
                for rx in a.x0.div_euclid(REGION)..=(a.x1 - 1).div_euclid(REGION) {
                    self.fine.want((rx, rz));
                    self.fine.touch((rx, rz));
                }
            }
            self.fine.pump(1);
        }
    }

    pub fn update(&mut self, host: &dyn ClientHost, real: &Store, frame: Frame, focus: Point, now: u64, dim: &str, background: bool) {
        if !self.cache.is_open() { return; }
        if self.colors.tiles.advance_registry(host, now) {
            self.foreground.next_refresh = now;
            self.background.next_refresh = now;
        }
        self.prepare(frame);
        if self.cache.waiting() > 0 { return; }

        let area = Area::around(frame);
        let pass = if background { &mut self.background } else { &mut self.foreground };
        pass.begin(area, focus, now);
        let mut retry = None;
        if !background && now >= pass.next_retry {
            for _ in 0..12 {
                let Some(pos) = pass.due(now) else { break };
                if needs_retry(area, &self.cache, &self.fine, real, pos, frame.step) {
                    retry = Some(pos);
                    pass.next_retry = now + 100;
                    break;
                }
            }
        }
        if now < pass.resume_at && retry.is_none() && pass.ready.is_empty() { return; }
        let start = host.millis();
        let coarse_grid = area.finest;
        let fine = frame.step < CELL && self.fine.is_open();
        let resident_grid = if background { 16 } else if fine { if frame.step == 1 { 1 } else { 2 } } else { 4 };
        let budget = if background { 1 } else { 3 };
        let mut chunks = Vec::with_capacity(8);
        for _ in 0..if background { 2 } else { 12 } {
            chunks.clear();
            if let Some(pos) = retry.take() {
                if !surveyed(real, pos) { chunks.push(pos); }
            }
            // Use part of this batch for adjoining chunks in the same ready tile.
            // Leave space for the initial distance-ordered sweep on every update.
            while chunks.len() < 2 {
                let Some(pos) = pass.ready.pop_front() else { break };
                if !chunks.contains(&pos) && !surveyed(real, pos) { chunks.push(pos); }
            }
            // Advance a bounded number even when a warm cache supplies the entire area.
            if pass.resume_at == 0 {
                let limit = if fine && frame.step == 1 { 3 } else { 8 };
                for _ in 0..32 {
                    if chunks.len() >= limit { break; }
                    let Some(pos) = pass.walk.next() else { pass.resume_at = now + RETRY_MS; break };
                    if surveyed(real, pos) || chunks.contains(&pos) { continue; }
                    let (layer, cell, goal) = if fine { (&self.fine, 1, resident_grid) }
                                              else { (&self.cache, CELL, coarse_grid) };
                    if pass.refresh || chunk_levels(layer, cell, pos, goal).1 > goal.ilog2() as u8 {
                        chunks.push(pos);
                    }
                }
            }
            if !chunks.is_empty() {
                let previous: Vec<_> = if background { Vec::new() } else {
                    chunks.iter().map(|&p| levels_at(&self.cache, &self.fine, real, p, frame.step)).collect()
                };
                self.colors.survey_chunks(host, dim, now, &chunks, coarse_grid, resident_grid, &mut self.cache, &mut self.fine);
                if !background {
                    for (&pos, before) in chunks.iter().zip(previous) {
                        schedule_gaps(pass, &self.cache, &self.fine, real, pos, frame.step, now);
                        let after = levels_at(&self.cache, &self.fine, real, pos, frame.step);
                        if before.0 != 255 && (after.0 < before.0 || after.1 < before.1) {
                            for p in adjacent(area, pos) {
                                if pass.ready.len() >= 128 { break; }
                                let Some(pitch) = self.colors.tiles.pitch_at(p.0, p.1, now) else { continue };
                                let (best, worst) = levels_at(&self.cache, &self.fine, real, p, frame.step);
                                if best != 255 && worst > pitch.max(frame.step).ilog2() as u8 && !pass.ready.contains(&p) {
                                    pass.ready.push_back(p);
                                }
                            }
                        }
                    }
                }
            }
            if pass.resume_at != 0 || host.millis().saturating_sub(start) >= budget { break; }
        }
    }

    // Find a gap bracketed by mapped terrain along a cardinal line through the player.
    // Keep this coordinate when the user closes the map to open chat.
    pub fn remember_gap(&mut self, frame:Frame, pixels:&[u8], x:i32, z:i32) {
        self.gap=None;
        let (ox,oz)=((x-frame.x0).div_euclid(frame.step),(z-frame.z0).div_euclid(frame.step));
        let inside=|i:i32,j:i32| (0..frame.w as i32).contains(&i) && (0..frame.h as i32).contains(&j);
        if !inside(ox,oz) {return;}
        let mut longest=0;
        for (dx,dz) in [(1,0),(-1,0),(0,1),(0,-1)] {
            let mut start=None;
            let mut before=false;
            for n in 0..frame.w.max(frame.h) as i32 {
                let (i,j)=(ox+dx*n,oz+dz*n);
                if !inside(i,j) {break;}
                if pixels[4*(j as usize*frame.w+i as usize)+3]==0 {
                    if before {start.get_or_insert(n);}
                } else {
                    if let Some(first)=start.take() && n-first>longest {
                        longest=n-first;
                        let mid=(first+n-1)/2;
                        self.gap=Some((frame.x0+(ox+dx*mid)*frame.step,frame.z0+(oz+dz*mid)*frame.step));
                    }
                    before=true;
                }
            }
        }
    }

    pub fn probe(&mut self, host: &dyn ClientHost, real: &Store, dim: &str, x: i32, z: i32) -> String {
        let coord = [(x,z)];
        let resident = self.colors.resident(host,dim,&coord)[0].is_some();
        let surface = match host.client_far_surface(&coord) {
            Ok(v) => v.into_iter().next().flatten().map_or_else(|| "none".to_string(), |c| format!("{}@{}/{}", c.block, c.height.saturating_sub(1), c.biome)),
            Err(_) => "error".to_string(),
        };
        let geometry = self.colors.tiles.probe(host,x,z);
        let surveyed = real.column(x,z).is_some_and(|(c,_,_)| c != 0);
        let preview = self.best(x, z).map_or_else(|| "none".to_owned(), |(_, _, p)| {
            let info = Info::unpack(p);
            let source = match info.source {
                Source::Biome => "geometry", Source::Surface => "LOD",
                Source::Material => "top-material", Source::Resident => "chunk",
            };
            let width = 1 << info.level;
            format!("{source}@{width}x{width}")
        });
        format!("[Atlas] X {x} Z {z} | survey={surveyed} chunk={resident} LOD={surface} tiles={geometry} cache={preview}")
    }

    fn best(&self, x: i32, z: i32) -> Option<(u8, i16, u8)> {
        let coarse = self.cache.column(x.div_euclid(CELL), z.div_euclid(CELL));
        [coarse, self.fine.column(x, z)].into_iter().flatten()
            .filter(|s| (1..=63).contains(&s.0)).max_by_key(|s| Info::unpack(s.2).priority())
    }

    pub fn flat(&self, palette: &Palette, x: i32, z: i32) -> Option<u32> {
        let (color, height, p) = self.best(x, z)?;
        let info = Info::unpack(p);
        let width = 1 << info.level;
        let north = self.best(x, z - width).map_or(height, |s| s.1);
        let parity = (x.div_euclid(width) ^ z.div_euclid(width)) & 1;
        let rgba = palette.shaded(color, height, north, info.depth, parity, width);
        Some(u32::from_be_bytes([rgba[3], rgba[0], rgba[1], rgba[2]]))
    }

    pub fn fill_unknown(&self, palette: &Palette, frame: Frame, pixels: &mut [u8]) {
        // The incoming opaque pixels are the real survey, including mapped void.
        if frame.step < CELL && self.fine.loaded() != 0 {
            paint_layer(&self.fine, 1, palette, frame, pixels);
        }
        if self.cache.loaded() != 0 {
            paint_layer(&self.cache, CELL, palette, frame, pixels);
        }
    }
}

fn paint_layer(store: &Store, cell: i32, palette: &Palette, frame: Frame, pixels: &mut [u8]) {
    let span = REGION * cell;
    for (j, row) in pixels.chunks_exact_mut(frame.w * 4).enumerate() {
        let z = frame.z0 + j as i32 * frame.step;
        let rz = z.div_euclid(span);
        let iz = z.rem_euclid(span) / cell;
        let mut i = 0;
        while i < frame.w {
            let x = frame.x0 + i as i32 * frame.step;
            let rx = x.div_euclid(span);
            let count = (span - x.rem_euclid(span) + frame.step - 1) / frame.step;
            let end = (i + count as usize).min(frame.w);
            let Some(r) = store.region((rx, rz)) else { i = end; continue };
            while i < end {
                let x = frame.x0 + i as i32 * frame.step;
                let ix = x.rem_euclid(span) / cell;
                let at = (iz * REGION + ix) as usize;
                let count = (cell - x.rem_euclid(cell) + frame.step - 1) / frame.step;
                let next = (i + count as usize).min(end);
                let slice = &mut row[4*i..4*next];
                i = next;
                let color = r.color[at];
                if color == 0 || !slice.chunks_exact(4).any(|p| p[3] == 0) { continue; }
                let info = Info::unpack(r.depth[at]);
                let pitch = 1 << info.level;
                let height = r.height[at];
                let nz = (z - pitch).div_euclid(cell);
                let north = if nz.div_euclid(REGION) == rz {
                    let n = (nz.rem_euclid(REGION)*REGION + ix) as usize;
                    (r.color[n] != 0).then_some(r.height[n])
                } else {
                    store.column(x.div_euclid(cell), nz).filter(|s| s.0 != 0).map(|s| s.1)
                }.unwrap_or(height);
                let shade = palette.shaded(color, height, north, info.depth,
                    (x.div_euclid(pitch) ^ z.div_euclid(pitch)) & 1, pitch);
                for p in slice.chunks_exact_mut(4) {
                    if p[3] == 0 { p.copy_from_slice(&shade); }
                }
            }
        }
    }
}

fn surveyed(real: &Store, (x, z): Point) -> bool {
    real.column(x, z).is_some_and(|(color, _, _)| color != 0)
}

// The finest and coarsest stored levels on the displayed lattice in one aligned chunk.
// 255 means no observation. Capture holes as well as partly refined chunks.
fn chunk_levels(store: &Store, cell: i32, (x, z): Point, pitch: i32) -> (u8,u8) {
    let (key, base) = crate::store::split((x-8).div_euclid(cell), (z-8).div_euclid(cell));
    let Some(region) = store.region(key) else { return (255,255) };
    let mut best = 255;
    let mut worst = 0;
    for dz in (0..16).step_by(pitch as usize) {
        for dx in (0..16).step_by(pitch as usize) {
            let i = base + ((dz / cell) * REGION + dx / cell) as usize;
            let level = if region.color[i] == 0 { 255 } else { Info::unpack(region.depth[i]).level };
            best = best.min(level);
            worst = worst.max(level);
        }
    }
    (best,worst)
}

fn levels_at(cache: &Store, fine: &Store, real: &Store, pos: Point, step: i32) -> (u8,u8) {
    if surveyed(real, pos) { return (0,0); }
    let (x, z) = (pos.0 - 8, pos.1 - 8);
    let (fine_key, fine_start) = crate::store::split(x, z);
    let fine_region = (step < CELL).then(|| fine.region(fine_key)).flatten();
    let Some(detail) = fine_region else { return chunk_levels(cache, CELL, pos, CELL) };
    let (key, start) = crate::store::split(x.div_euclid(CELL), z.div_euclid(CELL));
    let base = cache.region(key);
    let (mut best, mut worst) = (255, 0);
    for dz in (0..16).step_by(step as usize) {
        for dx in (0..16).step_by(step as usize) {
            let i = fine_start + (dz * REGION + dx) as usize;
            let level = if detail.color[i] != 0 {
                Info::unpack(detail.depth[i]).level
            } else {
                let j = start + ((dz / CELL) * REGION + dx / CELL) as usize;
                base.filter(|r| r.color[j] != 0).map_or(255, |r| Info::unpack(r.depth[j]).level)
            };
            best = best.min(level);
            worst = worst.max(level);
        }
    }
    (best, worst)
}

fn adjacent(area: Area, pos: Point) -> impl Iterator<Item=Point> {
    [(-16,0),(16,0),(0,-16),(0,16)].into_iter().map(move |(dx,dz)| (pos.0+dx,pos.1+dz))
        .filter(move |&(x,z)| x >= area.x0 && x < area.x1 && z >= area.z0 && z < area.z1)
}

fn needs_retry(area: Area, cache: &Store, fine: &Store, real: &Store, pos: Point, step: i32) -> bool {
    let goal = (step as u32).next_power_of_two().trailing_zeros() as u8;
    let (best,worst) = levels_at(cache, fine, real, pos, step);
    worst > goal && (worst > best || adjacent(area, pos).any(|p| levels_at(cache,fine,real,p,step).0 < worst))
}

fn schedule_gaps(pass: &mut SurveyPass, cache: &Store, fine: &Store, real: &Store, pos: Point, step: i32, now: u64) {
    // Don't fill the retry queue with the unvisited frontier. A missing chunk can
    // queue itself once examined; already painted coarse neighbours can queue either way.
    let goal = (step as u32).next_power_of_two().trailing_zeros() as u8;
    let (best,worst) = levels_at(cache, fine, real, pos, step);
    if worst > best.max(goal) { pass.schedule(pos, now); }
    for p in adjacent(pass.area, pos) {
        let (other_best,other_worst) = levels_at(cache,fine,real,p,step);
        if other_best != 255 && other_worst > best.max(goal) { pass.schedule(p, now); }
        if worst > other_best.max(goal) { pass.schedule(pos, now); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{render, store::VOID};

    #[test]
    fn preview_finishes_each_square_ring_in_a_clipped_view() {
        let mut walk = Walk::default();
        // An off-centre focus with negative world coordinates, plus narrow detached views.
        for (x0, z0, x1, z1, fx, fz) in [
            (-11, -13, 14, 7, -4, -2), (5, -2, 5, 32, -8, 3), (-40, -5, 8, -5, 0, 7),
        ] {
            let area = Area { x0: x0 * 16, z0: z0 * 16, x1: (x1 + 1) * 16, z1: (z1 + 1) * 16, finest: 4 };
            walk.reset(area, (fx * 16 + 1, fz * 16 + 1));
            let focus = (fx.clamp(x0,x1), fz.clamp(z0,z1));
            let mut seen = std::collections::HashSet::new();
            let mut last_ring = 0;
            while let Some((x,z)) = walk.next() {
                assert_eq!((x.rem_euclid(16),z.rem_euclid(16)), (8,8));
                let chunk = (x.div_euclid(16), z.div_euclid(16));
                assert!((x0..=x1).contains(&chunk.0) && (z0..=z1).contains(&chunk.1));
                let ring = (chunk.0 - focus.0).abs().max((chunk.1 - focus.1).abs());
                if seen.is_empty() { assert_eq!(chunk, focus); }
                assert!(ring >= last_ring);
                assert!(seen.insert(chunk));
                last_ring = ring;
            }
            assert_eq!(seen.len(), ((x1 - x0 + 1) * (z1 - z0 + 1)) as usize);
        }
    }

    #[test]
    fn real_survey_and_void_cover_the_preview_without_entering_exploration() {
        let mut far = FarMap::default();
        far.cache.open_memory();
        for x in -1..=0 {
            for z in -1..=0 {
                far.cache.put_preview(x*4, z*4, 4, 1, 64, 1 << 4);
            }
        }
        let mut real = Store::default();
        real.open_memory();
        let frame = Frame { x0:-3, z0:-1, step:1, w:8, h:4 };
        let p = Palette::default();
        let mut rgba = Vec::new();
        render::compose(&mut real,&p,&[],frame,&mut rgba);
        assert!(rgba.iter().all(|&v|v==0));
        far.fill_unknown(&p,frame,&mut rgba);
        assert!(rgba.chunks_exact(4).all(|pixel| pixel == [109,153,48,255]));
        let mut colors = [8;256];
        colors[1] = VOID;
        real.put_chunk((0,0), &colors, &[64;256], &[0;256], None);
        render::compose(&mut real,&p,&[],frame,&mut rgba);
        far.fill_unknown(&p,frame,&mut rgba);
        assert_eq!(&rgba[44..48], &[220,220,220,255]);
        assert_eq!(&rgba[48..52], &[8,8,12,255]);
        assert_eq!(&rgba[40..44], &[109,153,48,255]);
    }

    #[test]
    fn coarse_fill_preserves_fine_pixels_and_resident_observations() {
        let mut far = FarMap::default();
        far.cache.open_memory();
        far.cache.put_preview(-2,-2,1,8,65,3<<4);
        assert_eq!(chunk_levels(&far.cache,4,(-8,-8),4).1,255);
        far.cache.put_preview(-4,-4,4,1,60,1<<4);
        assert_eq!(chunk_levels(&far.cache,4,(-8,-8),4),(2,4));
        assert_eq!(far.cache.column(-2,-2),Some((8,65,48)));
        assert_eq!(far.cache.column(-1,-1),Some((1,60,16)));
        far.cache.put_preview(-4,-4,4,10,70,5<<4);
        far.cache.put_preview(-2,-2,1,8,80,3<<4);
        assert_eq!(far.cache.column(-2,-2),Some((8,80,48)));
        far.cache.put_preview(-2,-2,1,8,81,7<<4);
        assert_eq!(far.cache.column(-2,-2),Some((8,81,112)));
    }

    #[test]
    fn a_view_change_reuses_cached_samples_and_still_revisits_old_data() {
        let mut cache = Store::default();
        cache.open_memory();
        let real = Store::default();
        let frame = Frame { x0:-32, z0:-32, step:1, w:32, h:32 };
        for z in -8..0 {
            for x in -8..0 { cache.put_preview(x,z,1,1,64,3<<4); }
        }
        let area = Area::around(frame);
        let mut pass = SurveyPass::default();
        pass.begin(area, (-16,-16), 0);
        while let Some(pos) = pass.walk.next() {
            assert!(!surveyed(&real,pos) && chunk_levels(&cache,CELL,pos,4).1 <= 2);
        }
        assert!(!pass.refresh);
        pass.resume_at = RETRY_MS;
        pass.begin(area, (-16,-16), REFRESH_MS+1);
        assert!(pass.refresh && pass.walk.next().is_some());
    }
}
