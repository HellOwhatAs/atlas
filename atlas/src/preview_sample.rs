//! Decode r4's on-disk preview tags. The native levels use previously unassigned values.
//! Smaller levels cover fewer blocks. Source confidence breaks ties between equal footprints.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Source {
    Biome,
    Surface,
    Material,
    Resident,
}
use Source::*;

pub(crate) struct Info {
    pub source: Source,
    pub level: u8,
    pub depth: u8,
}

impl Info {
    pub fn unpack(p: u8) -> Self {
        let tag = p >> 4;
        let (source, level) = match p {
            0x5f => (Resident, 0),
            0x6f => (Resident, 1),
            0x40..=0x4f => (Surface, 5 + p - 0x40),
            0xe4..=0xe5 => (Surface, 21 + (p - 0xe4)),
            0x06..=0x0f => (Surface, 1),
            0xe6..=0xef => (Surface, 0),
            4 => (Biome, 1),
            5 => (Biome, 0),
            0xc0..=0xe3 => (if p & 1 != 0 { Material } else { Biome }, 5 + (p - 0xc0) / 2),
            _ => match tag {
                1..=3 => (Surface, 5 - tag),
                5..=7 => (Resident, 9 - tag),
                8 => (Material, 1),
                9..=11 => (Material, 13 - tag),
                15 => (Material, 0),
                _ => (Biome, 5 - (p & 3).max(1)),
            },
        };
        let depth = match p {
            0x5f | 0x6f => 6,
            0x06..=0x0f => p - 0x05,
            0xe6..=0xef => p - 0xe5,
            _ if source == Biome || level > 4 => 6,
            _ => p & 15,
        };
        Self { source, level, depth }
    }

    pub fn resident(level: u8, depth: u8) -> u8 {
        // Resident previews use a nominal water depth of six. Depth 15 was never
        // emitted by r4 or r4.1 in the resident tags, leaving these codes free.
        match level {
            0 => 0x5f,
            1 => 0x6f,
            2..=4 => ((9 - level) << 4) | depth,
            _ => unreachable!("resident preview grid"),
        }
    }

    pub fn surface(level: u8, depth: u8) -> u8 {
        match level {
            0 => 0xe5 + depth.clamp(1, 10),
            1 => 0x05 + depth.clamp(1, 10),
            2..=4 => ((5 - level) << 4) | depth,
            5..=20 => 0x40 + (level - 5),
            21..=22 => 0xe4 + (level - 21),
            _ => unreachable!("surface survey pitch"),
        }
    }

    pub fn tile(level: u8, known: bool, depth: u8) -> u8 {
        match (level, known) {
            (0, true) => 0xf0 | depth,
            (1, true) => 0x80 | depth,
            (0..=4, false) => 5 - level,
            (2..=4, true) => ((13 - level) << 4) | depth,
            _ => 0xc0 + (level - 5) * 2 + u8::from(known),
        }
    }

    pub fn priority(&self) -> (std::cmp::Reverse<u8>, Source) {
        (std::cmp::Reverse(self.level), self.source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_sample_levels_survive_the_region_codec() {
        for level in 0..=4 {
            for depth in [0, 6] {
                let info = Info::unpack(Info::resident(level, depth));
                assert!(info.source == Resident && info.level == level);
                if level >= 2 || depth == 6 { assert_eq!(info.depth, depth); }
            }
        }
        for level in 0..=22 {
            for depth in 1..=10 {
                for (source, packed) in [
                    (Biome, Info::tile(level, false, 0)),
                    (Material, Info::tile(level, true, depth)),
                    (Surface, Info::surface(level, depth)),
                ] {
                    let decoded = Info::unpack(packed);
                    assert!(decoded.source == source && decoded.level == level);
                    if source != Biome && level <= 4 { assert_eq!(decoded.depth, depth); }
                }
            }
        }
    }
}
