use super::*;
use super::material::LodColor;

impl Colors {
    /// 11cd443 returns heights and complete top block states in one client call.
    pub(super) fn resident(&mut self, host: &dyn ClientHost, dim: &str, positions: &[(i32, i32)]) -> Vec<Option<Sample>> {
        let mut samples = vec![None; positions.len()];
        let Ok(columns) = host.client_surface_columns(positions, Heightmap::WorldSurface) else { return samples };
        if columns.iter().all(Option::is_none) { return samples; }
        let level = host.level(dim);
        for ((sample, &(x, z)), column) in samples.iter_mut().zip(positions).zip(columns) {
            if let Some(c) = column {
                *sample = self.resident_sample(host, level, x, c.height, z, c.block);
            }
        }
        samples
    }
}

type TileKey = (i32, i32, u8);
#[derive(Clone, Copy)]
struct Top {
    state: u32,
    height: i16,
    estimate: u8,
    snow_expected: bool,
}

pub(super) struct Unresolved {
    pub base: bool,
    pub fine: bool,
    pub x: i32,
    pub z: i32,
    pub stride: usize,
    pub level: u8,
    pub height: i16,
    pub estimate: u8,
}

impl Unresolved {
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.stride as i32 / 2, self.z + self.stride as i32 / 2)
    }
}

struct TileCells {
    cells: Box<[Option<Top>]>,
    full: bool,
}

#[derive(Default)]
pub(super) struct TileReader {
    // Keep compact colours and heights instead of all 256 biome strings per tile.
    tiles: HashMap<TileKey, (u64, Option<TileCells>)>,
    fluids: Option<HashMap<u32,u8>>,
    materials: super::material::Materials,
    next_registry_step: u64,
    // Independent matching columns vote on the map colour of a session-local material ID.
    learned: HashMap<u32, (LodColor, u8)>,
}

const LAST_LEVEL: u8 = 22;
const READ_LIMIT: usize = 24;

fn key_at(x: i32, z: i32, level: u8) -> TileKey {
    let size = 16 << level;
    (x.div_euclid(size),z.div_euclid(size),level)
}

fn cell_at(x: i32, z: i32, level: u8) -> usize {
    (((z >> level) & 15) * 16 + ((x >> level) & 15)) as usize
}

fn biome_color(dim: &str, biome: &str) -> u8 {
    let name = biome.strip_prefix("minecraft:").unwrap_or(biome);
    if dim == crate::waypoints::NETHER {
        return match name { "warped_forest" => 55, "soul_sand_valley" => 26, "basalt_deltas" => 11, _ => 35 };
    }
    if dim == "minecraft:the_end" { return 2; }
    // A biome-only guess cannot locate individual ice floes. Keep even the frozen
    // waterways blue until the tile or named surface identifies the actual material.
    if dim == crate::waypoints::OVERWORLD && biome.starts_with("minecraft:")
        && (matches!(name, "river" | "frozen_river" | "ocean") || name.ends_with("_ocean")) {
        return WATER;
    }
    if name.contains("snow") || name.contains("frozen") || name.contains("ice_spikes") || name == "jagged_peaks" { return 8; }
    if name.contains("badlands") { return 15; }
    if name.contains("desert") || name.contains("beach") { return 2; }
    if name.contains("stony") || name.contains("dripstone") { return 11; }
    if name.contains("forest") || name.contains("jungle") || name.contains("taiga") { return 7; }
    1
}

fn fluid_colors(host: &dyn ClientHost) -> HashMap<u32,u8> {
    use mod_api::{HostFluidStates,FluidDefinition};
    let mut known = HashMap::new();
    for (name,color) in [("minecraft:water",WATER),("minecraft:lava",4)] {
        let Some(key) = host.fluid_key(name) else { continue };
        let Some(FluidDefinition::World{ default,.. }) = host.fluid_states().definition(key) else { continue };
        if let Some(id) = host.fluid_states().legacy_block(default) { known.insert(id.0,color); }
        let flowing = name.replace(":",":flowing_");
        let Some(key) = host.fluid_key(&flowing) else { continue };
        let Some(FluidDefinition::World{ mut default,.. }) = host.fluid_states().definition(key) else { continue };
        for falling in [false,true] {
            for amount in 1..=8 {
                default.amount = amount;
                default.falling = falling;
                default.source = false;
                if let Some(id) = host.fluid_states().legacy_block(default) { known.insert(id.0,color); }
            }
        }
    }
    known
}

impl TileReader {
    pub(super) fn advance_registry(&mut self, host: &dyn ClientHost, now: u64) -> bool {
        let Some(anchors) = self.fluids.as_ref() else { return false };
        if self.materials.complete() || now < self.next_registry_step { return false; }
        self.next_registry_step = now.saturating_add(15);
        self.materials.advance(host, anchors);
        self.materials.complete()
    }

    fn observe(&mut self, host:&dyn ClientHost, tiles:&[Option<mod_api::LodTileFootprint>], keys:&[TileKey]) {
        let mut refs=Vec::new();
        let mut coords=Vec::new();
        for (&(tx,tz,l),tile) in keys.iter().zip(tiles) {
            if l != 0 { continue; }
            let Some(t)=tile.as_ref().filter(|t| t.columns.len()==256 && t.cell_width==1<<l) else { continue };
            // The tile's centre and edges can overlap both the detailed survey and the missing band.
            for i in [0usize,51,87,136,187,204,238,255] {
                let Some(c)=t.columns[i].as_ref() else { continue };
                if self.learned.get(&c.state.0).is_some_and(|e|e.1>=4) {continue;}
                let width=t.cell_width;
                let x=i64::from(tx)*16*i64::from(width)+(i%16) as i64*i64::from(width)+i64::from(width/2);
                let z=i64::from(tz)*16*i64::from(width)+(i/16) as i64*i64::from(width)+i64::from(width/2);
                let (Ok(x),Ok(z))=(i32::try_from(x),i32::try_from(z)) else {continue};
                coords.push((x,z)); refs.push(c);
                if coords.len()>=24 {break;}
            }
            if coords.len()>=24 {break;}
        }
        if coords.is_empty() {return;}
        let Ok(live)=host.client_surface_columns(&coords,Heightmap::WorldSurface) else {return;};
        for (c,live) in refs.into_iter().zip(live) {
            let actual=live.filter(|r|r.height==i32::from(c.top_y) && r.biome==c.biome).map(|r|r.block);
            let Some(color) = actual.and_then(|state| LodColor::from_state(host, state)) else { continue };
            let vote=self.learned.entry(c.state.0).or_insert((color,0));
            if vote.0==color {vote.1=vote.1.saturating_add(1).min(4);}
            else if vote.1<=1 {*vote=(color,1);} else {vote.1-=1;}
        }
    }

    pub(super) fn probe(&self,host:&dyn ClientHost,x:i32,z:i32) -> String {
        let keys:Vec<_> = (0..=LAST_LEVEL).map(|l|key_at(x,z,l)).collect();
        match host.client_lod_columns(&keys) {
            Ok(tiles) => {
                let mut ready = 0;
                for ((_,_,l),tile) in keys.into_iter().zip(tiles) {
                    let Some(tile) = tile else { continue };
                    ready += 1;
                    if let Some(Some(c))=tile.columns.get(cell_at(x,z,l)) {
                        let material = self.materials.state(c.state.0).and_then(|s| host.block_state_string(s))
                            .unwrap_or_else(|| format!("state#{}", c.state.0));
                        return format!("L{l}/Y{}/{}/{material}",c.top_y.saturating_sub(1),c.biome);
                    }
                }
                if ready==0 { "none".into() } else { format!("{ready}-empty") }
            }
            Err(_) => "error".into(),
        }
    }

    pub(super) fn prefetch(&mut self, host:&dyn ClientHost, dim:&str, positions:&[(i32,i32)], result:&[Option<Sample>]) {
        let now=host.millis();
        let mut fetch=Vec::with_capacity(READ_LIMIT);
        let mut seen=std::collections::HashSet::new();
        let missing = positions.iter().zip(result).filter(|(_, s)| s.is_none());
        let ground = positions.iter().zip(result).filter(|(_, s)| s.is_some_and(|s| !s.resident));
        for (&(x,z), _) in missing.chain(ground) {
            // Adjacent positions share higher levels. Search through every retained level even
            // if Horizon released the exact near tile. A ready tile can contain an empty cell.
            for l in 0..=LAST_LEVEL {
                let k=key_at(x,z,l);
                if let Some((_,tile))=self.tiles.get(&k).filter(|(until,_)|*until>now) {
                    // A partly empty tile can still need a coarser parent for nearby cells.
                    if tile.as_ref().is_some_and(|tile| tile.full) { break; }
                } else if seen.insert(k) {
                    fetch.push(k);
                }
            }
        }
        // Finish the key list for every chunk in this small survey batch. A request cap
        // limits individual calls, not which chunks can ever see their fine children.
        for request in fetch.chunks(READ_LIMIT) {
            let Ok(tiles) = host.client_lod_columns(request) else { continue };
            if self.tiles.len()+request.len()>4096 {
                self.tiles.retain(|_,(until,_)| *until>now);
                if self.tiles.len()+request.len()>4096 {
                    let mut expiry:Vec<_>=self.tiles.iter().map(|(k,v)|(v.0,*k)).collect();
                    expiry.sort_unstable();
                    for (_,k) in expiry.into_iter().take(512) {self.tiles.remove(&k);}
                }
            }
            if self.fluids.is_none() && tiles.iter().any(Option::is_some) {
                self.fluids = Some(fluid_colors(host));
            }
            self.observe(host,&tiles,request);
            for (&key,tile) in request.iter().zip(tiles) {
                let cells=tile.filter(|t|t.cell_width==1<<key.2 && t.columns.len()==256).map(|t| {
                    let full = t.columns.iter().all(Option::is_some);
                    let cells = t.columns.into_iter().map(|column|column.map(|c|{
                        Top {
                            state: c.state.0,
                            height: c.top_y.saturating_sub(1),
                            estimate: biome_color(dim, &c.biome),
                            snow_expected: material::snow_expected(dim, &c.biome),
                        }
                    })).collect::<Vec<_>>().into_boxed_slice();
                    TileCells { cells, full }
                });
                let ttl=if cells.is_some() { REFRESH_MS } else { RETRY_MS };
                self.tiles.insert(key,(now+ttl,cells));
            }
        }
    }

    pub(super) fn pitch_at(&self, x: i32, z: i32, now: u64) -> Option<i32> {
        (0..=LAST_LEVEL).find(|&level| self.tiles.get(&key_at(x, z, level))
            .is_some_and(|(until, tile)| *until > now && tile.as_ref()
                .is_some_and(|t| t.cells[cell_at(x, z, level)].is_some())))
            .map(|level| 1 << level)
    }

    pub(super) fn paint(&mut self, host: &dyn ClientHost, cache: &mut Store, mut fine: Option<&mut Store>,
                        (x, z): (i32, i32), now: u64, ground: Option<Sample>, unresolved: &mut Vec<Unresolved>) {
        let mut levels = [None; LAST_LEVEL as usize + 1];
        let mut count = 0;
        for level in 0..=LAST_LEVEL {
            if let Some((until, Some(tile))) = self.tiles.get(&key_at(x, z, level)) && *until > now {
                levels[count] = Some((level, tile));
                count += 1;
                if tile.full { break; }
            }
        }
        let Some((first, _)) = levels[0] else { return };
        let stride = if fine.as_ref().is_some_and(|s| s.is_open()) { (1 << first).min(CELL) } else { CELL };
        let has_full_tile = levels[..count].iter().flatten().any(|(_, tile)| tile.full);
        let x0 = x.div_euclid(16) * 16;
        let z0 = z.div_euclid(16) * 16;
        for dz in (0..16).step_by(stride as usize) {
            for dx in (0..16).step_by(stride as usize) {
                let (cx, cz) = (x0 + dx + stride / 2, z0 + dz + stride / 2);
                let Some((level, top)) = levels[..count].iter().flatten().find_map(|&(l, tile)|
                    tile.cells[cell_at(cx, cz, l)].map(|top| (l, top))) else { continue };
                let native = 1 << level;
                // Write a representative into r4's grid. Only genuine sub-cell samples
                // go into the fine store. Missing children can still use a valid parent.
                let center = |a: i32| (a..a + stride).contains(&(a.div_euclid(CELL) * CELL + CELL / 2));
                let base = center(x0 + dx) && center(z0 + dz);
                let subcell = level < 2 && stride <= native;
                if !base && !subcell { continue; }
                let known = self.fluids.as_ref().and_then(|v| v.get(&top.state)).copied()
                    .or_else(|| self.materials.color(host, top.state)
                        .or_else(|| self.learned.get(&top.state).filter(|v| v.1 >= 2).map(|v| v.0))
                        .map(|material| material.resolve(top.snow_expected)));
                let color = known.unwrap_or(top.estimate);
                let depth = if color == WATER {
                    ground.filter(|s| s.color == WATER && s.height == top.height).map_or(6, |s| s.depth)
                } else { 0 };
                // A lone child must not colour the rest of an unobserved 4x4 square.
                let complete_base = || {
                    let bx = cx.div_euclid(CELL) * CELL;
                    let bz = cz.div_euclid(CELL) * CELL;
                    (bz..bz + CELL).all(|z| (bx..bx + CELL).all(|x|
                        levels[..count].iter().flatten().any(|&(l, tile)| tile.cells[cell_at(x, z, l)].is_some())))
                };
                let base = base && (native >= CELL || has_full_tile || complete_base());
                if known.is_none() && ground.is_some() {
                    if base || subcell {
                        unresolved.push(Unresolved { x: x0 + dx, z: z0 + dz, stride: stride as usize,
                            level, height: top.height, estimate: top.estimate, base, fine: subcell });
                    }
                    continue;
                }
                if base {
                    cache.put_preview(cx.div_euclid(CELL), cz.div_euclid(CELL), 1, color, top.height,
                        Info::tile(level.max(2), known.is_some(), depth));
                }
                if subcell && let Some(store) = fine.as_deref_mut() {
                    // A partial finer tile may cover just one block of a two-block parent.
                    // Fill only the sampled stride, so the parent cannot invent children.
                    store.put_preview(x0 + dx, z0 + dz, stride as usize, color, top.height,
                        Info::tile(level, known.is_some(), depth));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unresolved_waterways_do_not_turn_into_grass_or_snowfields() {
        let dim = crate::waypoints::OVERWORLD;
        for biome in ["river", "frozen_river", "ocean", "warm_ocean", "deep_frozen_ocean"] {
            assert_eq!(biome_color(dim, &format!("minecraft:{biome}")), WATER);
        }
        assert_eq!(biome_color(dim, "minecraft:snowy_plains"), 8);
        assert_eq!(biome_color(dim, "minecraft:plains"), 1);
    }
}
