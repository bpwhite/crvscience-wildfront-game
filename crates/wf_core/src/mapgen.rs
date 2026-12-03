// Copyright (C) 2026 CRV Science Network (https://crvscience.com)
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://gnu.org>.

//! Deterministic seeded procedural hexagonal map generator for *Wildfront Battlegrounds*.
//!
//! Pipeline stages:
//!   1. `SplitMix64` PRNG + 2D Axial Hex Multi-Octave Value Noise
//!   2. Symmetry transforms (`Rotational180`, `AxialMirror`, `AsymmetricSiege`)
//!   3. Stepped elevation quantization (`0..=3`) + automatic ramp carving
//!   4. Meandering DeepRiver / RavineChasm routing + ShallowFord crossings
//!   5. 2072 RadiationFallout, RoughCover, and BunkerRuins placement
//!   6. Breadth-First connectivity guarantee between base anchors

use std::collections::{HashMap, HashSet, VecDeque};
use hexx::Hex;
use serde::{Deserialize, Serialize};
use crate::hex_map::{BattleHexMap, Biome, BiomeSnapshot, HexTile, Morphology};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SymmetryMode {
    Rotational180,
    AxialMirror,
    AsymmetricSiege,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapGenConfig {
    pub seed: u64,
    pub radius: u8,
    pub biome: Biome,
    pub symmetry: SymmetryMode,
    pub water_ratio: f32,
    pub highland_ratio: f32,
    pub mountain_ratio: f32,
    pub hazard_ratio: f32,
}

impl MapGenConfig {
    pub fn for_biome(seed: u64, biome: Biome) -> Self {
        match biome {
            Biome::IrradiatedBadlands => Self {
                seed,
                radius: 6,
                biome,
                symmetry: SymmetryMode::Rotational180,
                water_ratio: 0.08,
                highland_ratio: 0.28,
                mountain_ratio: 0.14,
                hazard_ratio: 0.18,
            },
            Biome::SavannahDustbowl => Self {
                seed,
                radius: 6,
                biome,
                symmetry: SymmetryMode::Rotational180,
                water_ratio: 0.14,
                highland_ratio: 0.22,
                mountain_ratio: 0.10,
                hazard_ratio: 0.10,
            },
            Biome::AshwoodBasin => Self {
                seed,
                radius: 7,
                biome,
                symmetry: SymmetryMode::Rotational180,
                water_ratio: 0.18,
                highland_ratio: 0.24,
                mountain_ratio: 0.12,
                hazard_ratio: 0.12,
            },
            Biome::OvergrownBioJungle => Self {
                seed,
                radius: 7,
                biome,
                symmetry: SymmetryMode::AxialMirror,
                water_ratio: 0.26,
                highland_ratio: 0.20,
                mountain_ratio: 0.10,
                hazard_ratio: 0.14,
            },
            Biome::SunkenAtoll => Self {
                seed,
                radius: 8,
                biome,
                symmetry: SymmetryMode::Rotational180,
                water_ratio: 0.50,
                highland_ratio: 0.18,
                mountain_ratio: 0.06,
                hazard_ratio: 0.08,
            },
            Biome::RuinedBunkerCaldera => Self {
                seed,
                radius: 7,
                biome,
                symmetry: SymmetryMode::AsymmetricSiege,
                water_ratio: 0.10,
                highland_ratio: 0.32,
                mountain_ratio: 0.16,
                hazard_ratio: 0.20,
            },
        }
    }
}

/// Fast, deterministic `SplitMix64` mixer (zero external RNG crate discrepancy across platforms).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self { state: seed ^ 0x9E37_79B9_7F4A_7C15 }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as u32) as f32 / ((1u32 << 24) as f32)
    }
}

fn hash_2d(ix: i32, iy: i32, salt: u64) -> f32 {
    let ux = (ix as i64 as u64).wrapping_mul(0x517C_C1B7_2722_0A95);
    let uy = (iy as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut rng = SplitMix64::new(ux ^ uy.rotate_left(29) ^ salt);
    rng.next_f32()
}

fn smooth_value_noise(x: f32, y: f32, salt: u64) -> f32 {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x.floor();
    let fy = y - y.floor();
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);

    let v00 = hash_2d(x0, y0, salt);
    let v10 = hash_2d(x0 + 1, y0, salt);
    let v01 = hash_2d(x0, y0 + 1, salt);
    let v11 = hash_2d(x0 + 1, y0 + 1, salt);

    let a = v00 + (v10 - v00) * ux;
    let b = v01 + (v11 - v01) * ux;
    a + (b - a) * uy
}

fn fbm_hex(h: Hex, seed: u64, scale: f32) -> f32 {
    let wx = (h.x as f32 + h.y as f32 * 0.5) * 1.732_050_8 * scale;
    let wz = (h.y as f32) * 1.5 * scale;
    let o1 = smooth_value_noise(wx, wz, seed);
    let o2 = smooth_value_noise(wx * 2.07 + 13.1, wz * 2.07 - 7.4, seed.wrapping_add(101));
    let o3 = smooth_value_noise(wx * 4.13 - 5.2, wz * 4.13 + 19.8, seed.wrapping_add(202));
    o1 * 0.58 + o2 * 0.29 + o3 * 0.13
}

pub fn symmetric_partner(h: Hex, mode: SymmetryMode) -> Hex {
    match mode {
        SymmetryMode::Rotational180 => Hex::new(-h.x, -h.y),
        SymmetryMode::AxialMirror => Hex::new(-h.x - h.y, h.y),
        SymmetryMode::AsymmetricSiege => h,
    }
}

pub fn default_base_anchors(radius: u8, mode: SymmetryMode) -> (Hex, Hex) {
    let r = i32::from(radius.saturating_sub(2).max(2));
    match mode {
        SymmetryMode::Rotational180 => (Hex::new(-r, r / 2), Hex::new(r, -(r / 2))),
        SymmetryMode::AxialMirror => (Hex::new(-r, 0), Hex::new(r, 0)),
        SymmetryMode::AsymmetricSiege => (Hex::ZERO, Hex::new(r, -(r / 2))),
    }
}

/// Generates a complete deterministic `BattleHexMap` with guaranteed base-to-base playability.
pub fn generate_procedural_map(cfg: &MapGenConfig) -> BattleHexMap {
    let clamped_radius = cfg.radius.clamp(4, 9);
    let r_i32 = i32::from(clamped_radius);
    let (p1_base, p2_base) = default_base_anchors(clamped_radius, cfg.symmetry);
    let mut tiles: HashMap<Hex, HexTile> = HashMap::new();

    // Stage 1 & 2: Sample symmetrized multi-octave elevation & hazard noise
    for r in -r_i32..=r_i32 {
        for q in -r_i32..=r_i32 {
            let h = Hex::new(q, r);
            if h.unsigned_distance_to(Hex::ZERO) > (r_i32 as u32) {
                continue;
            }
            let sym_h = symmetric_partner(h, cfg.symmetry);
            let canonical = if (h.x, h.y) <= (sym_h.x, sym_h.y) { h } else { sym_h };

            let elev_n = fbm_hex(canonical, cfg.seed, 0.28);
            let haz_n = fbm_hex(canonical, cfg.seed.wrapping_add(0xA5A5_5A5A), 0.42);
            let cover_n = fbm_hex(canonical, cfg.seed.wrapping_add(0x33CC_CC33), 0.55);

            let dist_center = h.unsigned_distance_to(Hex::ZERO) as f32 / (r_i32 as f32);

            let (mut morph, mut elev) = if cfg.biome == Biome::SunkenAtoll {
                // Archipelago ring around lagoon + outer ocean
                let ring_band = (dist_center - 0.56).abs();
                if ring_band > 0.28 && elev_n < 0.62 {
                    (Morphology::OpenOcean, 0)
                } else if elev_n < cfg.water_ratio * 0.72 {
                    (Morphology::DeepRiver, 0)
                } else if elev_n > 1.0 - cfg.mountain_ratio {
                    (Morphology::MountainPeak, 3)
                } else if elev_n > 1.0 - cfg.highland_ratio {
                    (Morphology::Flat, 1)
                } else {
                    (Morphology::Flat, 0)
                }
            } else if elev_n > 1.0 - cfg.mountain_ratio * 0.75 {
                if haz_n > 0.62 && cfg.biome == Biome::RuinedBunkerCaldera {
                    (Morphology::RavineChasm, 0)
                } else {
                    (Morphology::MountainPeak, 3)
                }
            } else if elev_n > 1.0 - (cfg.mountain_ratio + cfg.highland_ratio * 0.75) {
                (Morphology::Flat, 1)
            } else {
                (Morphology::Flat, 0)
            };

            // Scatter RadiationFallout, BunkerRuins & RoughCover on passable flat/highland tiles
            if morph == Morphology::Flat {
                if haz_n > 1.0 - cfg.hazard_ratio * 0.55 {
                    morph = Morphology::RadiationFallout;
                } else if haz_n < cfg.hazard_ratio * 0.28 {
                    morph = Morphology::BunkerRuins;
                } else if cover_n > 0.64 {
                    morph = Morphology::RoughCover;
                }
            }

            if cfg.symmetry == SymmetryMode::AsymmetricSiege && h.unsigned_distance_to(Hex::ZERO) <= 2 {
                elev = 1;
                if morph == Morphology::MountainPeak || morph == Morphology::RavineChasm {
                    morph = Morphology::Flat;
                }
            }

            tiles.insert(
                h,
                HexTile {
                    biome: cfg.biome,
                    morphology: morph,
                    elevation: elev,
                    cliff_edges: 0,
                    objective_tag: 0,
                },
            );
        }
    }

    // Stage 3: Carve meandering hydrological river channel across mid-board (with ShallowFords)
    if cfg.biome != Biome::SunkenAtoll && cfg.water_ratio >= 0.08 {
        for r in -r_i32..=r_i32 {
            let wobble_f = (smooth_value_noise(r as f32 * 0.45, 3.7, cfg.seed.wrapping_add(777)) - 0.5) * 2.4;
            let river_q = (wobble_f.round() as i32) - (r / 2);
            let h = Hex::new(river_q, r);
            let sym_h = symmetric_partner(h, cfg.symmetry);
            for target in [h, sym_h] {
                if let Some(t) = tiles.get_mut(&target) {
                    if target.unsigned_distance_to(p1_base) > 1
                        && target.unsigned_distance_to(p2_base) > 1
                    {
                        let is_ford = r == 0 || r.abs() == (r_i32 - 2).max(2);
                        t.elevation = 0;
                        t.morphology = if is_ford {
                            Morphology::ShallowFord
                        } else {
                            Morphology::DeepRiver
                        };
                    }
                }
            }
        }
    }

    // Stage 3b: Carve connected Base Estuary Tributaries to `dist == 2` from each HQ on ALL biomes
    // (including SunkenAtoll!) so Pure Aquatic (`tier == 2`) fleets always have navigable water in Supply!
    {
        for base in [p1_base, p2_base] {
            let mut cur = Hex::ZERO;
            let mut guard = 0;
            while cur.unsigned_distance_to(base) > 2 && guard < 16 {
                guard += 1;
                if let Some(next_h) = cur.all_neighbors().into_iter().min_by_key(|h| h.unsigned_distance_to(base)) {
                    cur = next_h;
                    if cur.unsigned_distance_to(base) >= 2 {
                        if let Some(t) = tiles.get_mut(&cur) {
                            t.elevation = 0;
                            t.morphology = if cur.unsigned_distance_to(base) == 2 {
                                Morphology::ShallowFord
                            } else {
                                Morphology::DeepRiver
                            };
                        }
                    }
                } else {
                    break;
                }
            }
        }
    }

    // Stage 4: Flatten & clear 1-hex starter base rings around P1 & P2 anchors
    for anchor in [p1_base, p2_base] {
        let base_elev = tiles.get(&anchor).map(|t| t.elevation.min(1)).unwrap_or(0);
        for h in anchor.range(1) {
            if let Some(t) = tiles.get_mut(&h) {
                t.elevation = base_elev;
                if !matches!(t.morphology, Morphology::Flat | Morphology::RoughCover) {
                    t.morphology = Morphology::Flat;
                }
            }
        }
    }

    // Stage 5: Compute directional cliff masks & guarantee terrestrial/shallow path connectivity
    let mut map = BattleHexMap {
        radius: clamped_radius,
        primary_biome: match cfg.biome {
            Biome::IrradiatedBadlands => BiomeSnapshot::Badlands,
            Biome::SavannahDustbowl => BiomeSnapshot::Savannah,
            Biome::AshwoodBasin => BiomeSnapshot::Ashwood,
            Biome::OvergrownBioJungle => BiomeSnapshot::BioJungle,
            Biome::SunkenAtoll => BiomeSnapshot::Atoll,
            Biome::RuinedBunkerCaldera => BiomeSnapshot::Caldera,
        },
        tiles,
    };
    map.recompute_cliff_masks();

    if cfg.biome == Biome::SunkenAtoll {
        for (&h, t) in map.tiles.iter_mut() {
            let d0 = h.unsigned_distance_to(Hex::ZERO);
            if (1..=3).contains(&d0) && matches!(t.morphology, Morphology::OpenOcean) {
                t.morphology = Morphology::ShallowFord;
            }
        }
    }
    ensure_base_connectivity(&mut map, p1_base, p2_base, false);
    map
}

pub fn has_traversal_path(map: &BattleHexMap, start: Hex, goal: Hex, amphibious_tier: u8) -> bool {
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(start);
    queue.push_back(start);

    while let Some(curr) = queue.pop_front() {
        if curr == goal {
            return true;
        }
        for nb in curr.all_neighbors() {
            if !visited.contains(&nb) && map.can_traverse(curr, nb, false, false, amphibious_tier) {
                visited.insert(nb);
                queue.push_back(nb);
            }
        }
    }
    false
}

/// Carves a direct ShallowFord / stepped-ramp corridor if random noise ever blocks ground access.
pub fn ensure_base_connectivity(map: &mut BattleHexMap, p1: Hex, p2: Hex, allow_semi_aquatic: bool) {
    let tier = if allow_semi_aquatic { 1 } else { 0 };
    if has_traversal_path(map, p1, p2, tier) {
        return;
    }
    let line: Vec<Hex> = p1.line_to(p2).collect();
    let goal_elev = map.tiles.get(&p2).map(|t| t.elevation).unwrap_or(0);
    let mut prev_elev = map.tiles.get(&p1).map(|t| t.elevation).unwrap_or(0);
    let last_idx = line.len().saturating_sub(1);

    for (idx, h) in line.into_iter().enumerate() {
        let remaining = last_idx.saturating_sub(idx) as u8;
        if let Some(t) = map.tiles.get_mut(&h) {
            if idx > 0 && idx < last_idx {
                if t.elevation.abs_diff(prev_elev) >= 2 {
                    t.elevation = prev_elev;
                }
                let max_reachable = goal_elev.saturating_add(remaining);
                let min_reachable = goal_elev.saturating_sub(remaining);
                if t.elevation > max_reachable {
                    t.elevation = max_reachable.min(prev_elev.saturating_add(1));
                } else if t.elevation < min_reachable {
                    t.elevation = min_reachable.max(prev_elev.saturating_sub(1));
                }
            } else if t.elevation.abs_diff(prev_elev) >= 2 {
                t.elevation = prev_elev;
            }
            prev_elev = t.elevation;
            match t.morphology {
                Morphology::MountainPeak | Morphology::RavineChasm => {
                    t.morphology = Morphology::Flat;
                }
                Morphology::DeepRiver | Morphology::OpenOcean if !allow_semi_aquatic => {
                    t.morphology = Morphology::ShallowFord;
                }
                _ => {}
            }
        }
    }
    map.recompute_cliff_masks();
}

/// Deterministic graph-theoretic & terrain-fairness audit of a hexagonal battlefield.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BattlefieldTopologyAudit {
    pub total_tiles: usize,
    pub radius: u8,
    pub p1_anchor: (i32, i32),
    pub p2_anchor: (i32, i32),
    pub axial_hq_distance: u32,
    pub terrestrial_shortest_path: Option<u32>,
    pub semi_aquatic_shortest_path: Option<u32>,
    pub aerial_shortest_path: Option<u32>,
    pub terrestrial_reachable_tiles: usize,
    pub terrestrial_corridor_chokepoints: usize,
    pub rotational_180_symmetry_pct: f64,
    pub axial_mirror_symmetry_pct: f64,
    pub cover_tile_pct: f64,
    pub water_tile_pct: f64,
    pub hazard_tile_pct: f64,
    pub impassable_ground_pct: f64,
    pub cliff_edge_count: usize,
    pub objective_tile_count: usize,
    pub tournament_ready: bool,
}

/// Computes the shortest BFS step distance between `start` and `goal` for a unit with
/// given locomotion traits (`can_fly`, `amphibious_tier`: `0`=Terrestrial, `1`=Semi-Aquatic, `2`=Pure Aquatic).
pub fn shortest_traversal_distance(
    map: &BattleHexMap,
    start: Hex,
    goal: Hex,
    can_fly: bool,
    amphibious_tier: u8,
) -> Option<u32> {
    if !map.tiles.contains_key(&start) || !map.tiles.contains_key(&goal) {
        return None;
    }
    if start == goal {
        return Some(0);
    }
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(start);
    queue.push_back((start, 0u32));

    while let Some((curr, dist)) = queue.pop_front() {
        for nb in curr.all_neighbors() {
            if !visited.contains(&nb)
                && map.can_traverse(curr, nb, can_fly, false, amphibious_tier)
            {
                if nb == goal {
                    return Some(dist + 1);
                }
                visited.insert(nb);
                queue.push_back((nb, dist + 1));
            }
        }
    }
    None
}

/// Runs a complete deterministic topology, locomotion-mobility, chokepoint, and symmetry-fairness
/// audit on `map` between base anchors `p1_anchor` and `p2_anchor`.
pub fn audit_battlefield_topology(
    map: &BattleHexMap,
    p1_anchor: Hex,
    p2_anchor: Hex,
) -> BattlefieldTopologyAudit {
    let total_tiles = map.tiles.len();
    let denom = total_tiles.max(1) as f64;

    // BFS from p1_anchor for terrestrial units to compute shortest path, parent pointers, and reachability.
    let mut visited = HashSet::new();
    let mut parent: HashMap<Hex, Hex> = HashMap::new();
    let mut queue = VecDeque::new();
    let mut terrestrial_shortest_path: Option<u32> = None;

    if map.tiles.contains_key(&p1_anchor) {
        visited.insert(p1_anchor);
        queue.push_back((p1_anchor, 0u32));
        if p1_anchor == p2_anchor {
            terrestrial_shortest_path = Some(0);
        }
        while let Some((curr, dist)) = queue.pop_front() {
            for nb in curr.all_neighbors() {
                if !visited.contains(&nb) && map.can_traverse(curr, nb, false, false, 0) {
                    visited.insert(nb);
                    parent.insert(nb, curr);
                    if nb == p2_anchor && terrestrial_shortest_path.is_none() {
                        terrestrial_shortest_path = Some(dist + 1);
                    }
                    queue.push_back((nb, dist + 1));
                }
            }
        }
    }

    let terrestrial_reachable_tiles = visited.len();

    // Count narrow corridor chokepoints (interior path tiles with <= 2 terrestrial passable neighbors).
    let mut terrestrial_corridor_chokepoints = 0usize;
    if terrestrial_shortest_path.is_some() {
        let mut cursor = p2_anchor;
        while let Some(&prev) = parent.get(&cursor) {
            if prev == p1_anchor {
                break;
            }
            let passable_deg = prev
                .all_neighbors()
                .into_iter()
                .filter(|&nb| map.can_traverse(prev, nb, false, false, 0))
                .count();
            if passable_deg <= 2 {
                terrestrial_corridor_chokepoints += 1;
            }
            cursor = prev;
        }
    }

    let semi_aquatic_shortest_path =
        shortest_traversal_distance(map, p1_anchor, p2_anchor, false, 1);
    let aerial_shortest_path = shortest_traversal_distance(map, p1_anchor, p2_anchor, true, 0);

    let mut rot180_matches = 0usize;
    let mut axial_matches = 0usize;
    let mut cover_count = 0usize;
    let mut water_count = 0usize;
    let mut hazard_count = 0usize;
    let mut impassable_count = 0usize;
    let mut cliff_half_edges = 0usize;
    let mut objective_tile_count = 0usize;

    for (&h, tile) in &map.tiles {
        let r180 = symmetric_partner(h, SymmetryMode::Rotational180);
        if let Some(other) = map.tiles.get(&r180) {
            if other.morphology == tile.morphology && other.elevation == tile.elevation {
                rot180_matches += 1;
            }
        }
        let amir = symmetric_partner(h, SymmetryMode::AxialMirror);
        if let Some(other) = map.tiles.get(&amir) {
            if other.morphology == tile.morphology && other.elevation == tile.elevation {
                axial_matches += 1;
            }
        }
        if tile.morphology.grants_ranged_cover() {
            cover_count += 1;
        }
        if tile.morphology.is_water() {
            water_count += 1;
        }
        if tile.morphology == Morphology::RadiationFallout {
            hazard_count += 1;
        }
        if matches!(
            tile.morphology,
            Morphology::MountainPeak | Morphology::RavineChasm
        ) {
            impassable_count += 1;
        }
        cliff_half_edges += tile.cliff_edges.count_ones() as usize;
        if tile.objective_tag > 0 {
            objective_tile_count += 1;
        }
    }

    let tournament_ready = total_tiles > 0 && terrestrial_shortest_path.is_some();

    BattlefieldTopologyAudit {
        total_tiles,
        radius: map.radius,
        p1_anchor: (p1_anchor.x, p1_anchor.y),
        p2_anchor: (p2_anchor.x, p2_anchor.y),
        axial_hq_distance: p1_anchor.unsigned_distance_to(p2_anchor),
        terrestrial_shortest_path,
        semi_aquatic_shortest_path,
        aerial_shortest_path,
        terrestrial_reachable_tiles,
        terrestrial_corridor_chokepoints,
        rotational_180_symmetry_pct: (rot180_matches as f64 / denom) * 100.0,
        axial_mirror_symmetry_pct: (axial_matches as f64 / denom) * 100.0,
        cover_tile_pct: (cover_count as f64 / denom) * 100.0,
        water_tile_pct: (water_count as f64 / denom) * 100.0,
        hazard_tile_pct: (hazard_count as f64 / denom) * 100.0,
        impassable_ground_pct: (impassable_count as f64 / denom) * 100.0,
        cliff_edge_count: cliff_half_edges / 2,
        objective_tile_count,
        tournament_ready,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::{generate_scenario, ScenarioId};

    #[test]
    fn topology_audit_verifies_all_five_scenarios_and_symmetry() {
        for sid in ScenarioId::ALL {
            let sc = generate_scenario(sid, 0x2072_0814);
            let p1 = sc
                .placements
                .iter()
                .find(|p| p.team_id == 1 && p.card_key.contains("Command Center"))
                .map(|p| Hex::new(p.q, p.r))
                .unwrap_or_else(|| default_base_anchors(sc.map.radius, sc.symmetry).0);
            let p2 = sc
                .placements
                .iter()
                .find(|p| p.team_id == 2 && p.card_key.contains("Command Center"))
                .map(|p| Hex::new(p.q, p.r))
                .unwrap_or_else(|| default_base_anchors(sc.map.radius, sc.symmetry).1);
            let audit = audit_battlefield_topology(&sc.map, p1, p2);
            assert!(audit.tournament_ready, "Scenario {sid:?} should be tournament_ready");
            assert!(audit.total_tiles >= 61);
            let t_dist = audit.terrestrial_shortest_path.expect("terrestrial path");
            let sa_dist = audit.semi_aquatic_shortest_path.expect("semi-aquatic path");
            let air_dist = audit.aerial_shortest_path.expect("aerial path");
            assert!(t_dist >= audit.axial_hq_distance);
            assert!(sa_dist <= t_dist, "Semi-aquatic path must be <= terrestrial path");
            assert!(air_dist <= t_dist, "Aerial path must be <= terrestrial path");
            assert!((0.0..=100.0).contains(&audit.rotational_180_symmetry_pct));
            assert!((0.0..=100.0).contains(&audit.axial_mirror_symmetry_pct));
        }
    }

    #[test]
    fn topology_audit_detects_blocked_terrestrial_corridor() {
        let mut sc = generate_scenario(ScenarioId::EmergenceSkirmish, 0x2072_0814);
        let p1 = Hex::new(sc.placements[0].q, sc.placements[0].r);
        let p2 = Hex::new(sc.placements[1].q, sc.placements[1].r);
        for (&h, tile) in sc.map.tiles.iter_mut() {
            if h.x == 0 && h != p1 && h != p2 {
                tile.morphology = Morphology::MountainPeak;
                tile.elevation = 3;
            }
        }
        sc.map.recompute_cliff_masks();
        let audit = audit_battlefield_topology(&sc.map, p1, p2);
        assert!(!audit.tournament_ready);
        assert!(audit.terrestrial_shortest_path.is_none());
        assert!(audit.aerial_shortest_path.is_none());
        assert!(audit.impassable_ground_pct > 0.0);
    }
}
