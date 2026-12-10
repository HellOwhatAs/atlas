//! Translate retained tile state numbers using the tables of the current client session.
use super::*;
use mod_api::{BlockKey, BlockStateRange, BlockStateRecord};

const SNOW: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LodColor {
    Fixed(u8),
    Grass(u8),
}

impl LodColor {
    pub(super) fn from_state(host: &dyn ClientHost, state: BlockState) -> Option<Self> {
        let color = host.block_states().map_color(state).filter(|c| (1..=61).contains(c))?;
        Some(Self::from_name(color, host.block_state_string(state).as_deref().unwrap_or("")))
    }

    // Horizon's retained runs can omit thin snow. A snowy support state survives
    // that reduction, while generator-only samples may precede snow placement.
    pub(super) fn from_name(color: u8, state: &str) -> Self {
        let (block, props) = state.split_once('[').unwrap_or((state, ""));
        match block {
            "minecraft:grass_block" | "minecraft:podzol" | "minecraft:mycelium"
                if props.trim_end_matches(']').split(',').any(|p| p == "snowy=true") => Self::Fixed(SNOW),
            "minecraft:grass_block" => Self::Grass(color),
            _ => Self::Fixed(color),
        }
    }

    pub(super) fn resolve(self, snow_expected: bool) -> u8 {
        match self {
            Self::Grass(_) if snow_expected => SNOW,
            Self::Grass(color) | Self::Fixed(color) => color,
        }
    }
}

// Limit a guessed cover to exposed grass in naturally snowy Overworld land biomes.
pub(super) fn snow_expected(dimension: &str, biome: &str) -> bool {
    dimension == crate::waypoints::OVERWORLD && matches!(biome,
        "minecraft:snowy_plains" | "minecraft:ice_spikes" | "minecraft:snowy_taiga" |
        "minecraft:snowy_slopes" | "minecraft:grove" | "minecraft:frozen_peaks" |
        "minecraft:jagged_peaks" | "minecraft:snowy_beach")
}

#[derive(Default)]
pub(super) struct Materials {
    keys: Vec<BlockKey>,
    next: usize,
    ranges: Vec<(u32, BlockStateRange)>,
    started: bool,
    disabled: bool,
    anchored: bool,
    end: u32,
    colors: HashMap<u32, Option<LodColor>>,
}

impl Materials {
    // 11cd443 imports vanilla states in registry order and assigns local ordinals within
    // each block in that same import order. The numeric offset is session-specific.
    // Enumerate lazily, and check independent numeric fluid IDs before using this layout.
    pub(super) fn complete(&self) -> bool {
        self.disabled || (self.started && self.next == self.keys.len())
    }

    pub(super) fn advance(&mut self, host: &dyn ClientHost, anchors: &HashMap<u32, u8>) {
        if self.complete() { return; }
        if !self.started {
            self.keys = host.block_keys();
            if self.keys.is_empty() { return; }
            self.started = true;
        }
        let states = host.block_states();
        let stop = (self.next + 32).min(self.keys.len());
        while self.next < stop {
            let key = self.keys[self.next];
            let Some(range) = states.states_of(key) else {
                self.disabled = true;
                return;
            };
            if range.is_empty() || range.first().ordinal() != 0 {
                self.disabled = true;
                return;
            }
            self.ranges.push((self.end, range));
            let Some(end) = self.end.checked_add(range.len()) else {
                self.disabled = true;
                return;
            };
            self.end = end;
            self.next += 1;
        }
        if self.anchored || anchors.is_empty() || anchors.keys().any(|id| *id >= self.end) { return; }

        // Compare block identity, not map colour. Air, water and lava are from independent
        // host calls and all fluid levels must land in their corresponding block's range.
        let air = host.block_state_id("minecraft:air");
        let water = host.block_state_id("minecraft:water").map(|s| s.block());
        let lava = host.block_state_id("minecraft:lava").map(|s| s.block());
        let fluids_match = anchors.values().any(|c| *c == WATER)
            && anchors.values().any(|c| *c == 4)
            && anchors.iter().all(|(&id, &color)| {
                let expected = if color == WATER { water } else { lava };
                expected.is_some() && self.lookup(id).map(|s| s.block()) == expected
            });
        self.anchored = air.is_some() && self.lookup(0) == air && fluids_match;
        self.disabled = !self.anchored;
    }

    fn lookup(&self, id: u32) -> Option<BlockState> {
        if id >= self.end { return None; }
        let after = self.ranges.partition_point(|(start, _)| *start <= id);
        let (base, range) = self.ranges.get(after.checked_sub(1)?)?;
        Some(BlockStateRecord::new(range.first().block(), u16::try_from(id - base).ok()?).into())
    }

    pub(super) fn state(&self, id: u32) -> Option<BlockState> {
        if !self.anchored || self.disabled { return None; }
        self.lookup(id)
    }

    pub(super) fn color(&mut self, host: &dyn ClientHost, id: u32) -> Option<LodColor> {
        if let Some(color) = self.colors.get(&id) { return *color; }
        let state = self.state(id)?;
        let color = LodColor::from_state(host, state);
        self.colors.insert(id, color);
        color
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snowy_support_states_survive_an_omitted_top_layer() {
        for (block, base) in [("grass_block", 1), ("podzol", 34), ("mycelium", 24)] {
            let name = format!("minecraft:{block}[snowy=true]");
            assert_eq!(LodColor::from_name(base, &name).resolve(false), SNOW);
        }
    }

    #[test]
    fn only_grass_uses_the_snowy_biome_at_the_current_sample() {
        let dim = crate::waypoints::OVERWORLD;
        for name in ["minecraft:grass_block", "minecraft:grass_block[snowy=false]"] {
            let grass = LodColor::from_name(1, name);
            for (biome, expected) in [("minecraft:plains", 1), ("minecraft:snowy_plains", SNOW),
                                      ("minecraft:forest", 1), ("custom:snowy_plains", 1)] {
                assert_eq!(grass.resolve(snow_expected(dim, biome)), expected);
            }
            assert_eq!(grass.resolve(snow_expected(crate::waypoints::NETHER, "minecraft:snowy_plains")), 1);
        }
        for (block, base) in [("spruce_leaves", 7), ("water", WATER), ("packed_ice", 5),
                              ("stone", 11), ("grass_block_imitation", 1), ("dirt_path", 13)] {
            let material = LodColor::from_name(base, &format!("minecraft:{block}"));
            assert_eq!(material.resolve(true), base);
        }
    }
}
