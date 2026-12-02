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

//! Combat resolution (Distance + Evade + Terrain Cover Hit Roll, Strength-Invariant Damage & Armor,
//! `Strength == Health`, Faction Pack Tactics, and `Hospital` / `Factory` Graveyard recovery).

use serde::{Deserialize, Serialize};
use crate::logistics::BoardUnit;
use crate::schema::GraveyardFacility;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatContext {
    pub hex_distance: u8,
    pub is_melee: bool,
    pub attacker_can_fly: bool,
    pub attacker_stealth_ambush: bool,
    pub attacker_adjacent_commander: bool,
    pub attacker_pack_tactics_bonus: bool,
    pub defender_in_rough_cover: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatOutcome {
    pub hit_threshold: u8,
    pub hit_succeeded: bool,
    pub armor_absorbed: u8,
    pub strength_damage_dealt: u8,
    pub defender_destroyed: bool,
    pub triggers_melee_retaliation: bool,
}

pub fn required_ranged_hit_roll(defender: &BoardUnit, ctx: CombatContext) -> u8 {
    let mut effective_evade = i16::from(defender.evade);
    if defender.rooted_turns > 0 {
        effective_evade = (effective_evade - 1).max(0);
    }
    if defender.blinded_this_turn {
        effective_evade = (effective_evade - 1).max(0);
    }
    if ctx.defender_in_rough_cover {
        effective_evade += 1;
    }

    let mut target: i16 = 1 + i16::from(ctx.hex_distance.max(1)) + effective_evade;
    if defender.target_locked {
        target -= 1;
    }
    if ctx.attacker_adjacent_commander {
        target -= 1;
    }
    if ctx.attacker_pack_tactics_bonus {
        target -= 1;
    }
    target.clamp(2, 6) as u8
}

pub fn resolve_attack(
    attacker: &mut BoardUnit,
    defender: &mut BoardUnit,
    ctx: CombatContext,
    hit_d6: u8,
    dmg_d6: u8,
) -> CombatOutcome {
    // Burrowed targets are immune to ranged fire from distance >= 2
    if defender.burrowed && !ctx.is_melee && ctx.hex_distance >= 2 {
        return CombatOutcome {
            hit_threshold: 7,
            hit_succeeded: false,
            armor_absorbed: 0,
            strength_damage_dealt: 0,
            defender_destroyed: false,
            triggers_melee_retaliation: false,
        };
    }

    if defender.fortified_stacks > 0 {
        defender.fortified_stacks -= 1;
        return CombatOutcome {
            hit_threshold: 0,
            hit_succeeded: false,
            armor_absorbed: 0,
            strength_damage_dealt: 0,
            defender_destroyed: false,
            triggers_melee_retaliation: false,
        };
    }

    let hit_d6 = hit_d6.clamp(1, 6);
    let hit_threshold = if ctx.is_melee {
        1
    } else {
        required_ranged_hit_roll(defender, ctx)
    };
    let hit_succeeded = if ctx.is_melee {
        true
    } else {
        hit_d6 == 6 || (hit_d6 > 1 && hit_d6 >= hit_threshold)
    };

    let triggers_retaliation = ctx.is_melee
        && !ctx.attacker_can_fly
        && !ctx.attacker_stealth_ambush
        && !defender.stunned_this_turn;

    if !hit_succeeded {
        return CombatOutcome {
            hit_threshold,
            hit_succeeded: false,
            armor_absorbed: 0,
            strength_damage_dealt: 0,
            defender_destroyed: false,
            triggers_melee_retaliation: triggers_retaliation,
        };
    }

    let capped_roll = i16::from(dmg_d6.min(attacker.current_str_hp));
    let mut delta_str = (i16::from(attacker.current_str_hp) - i16::from(defender.current_str_hp))
        .clamp(-2, 3);
    // Aerial Dive-Strike: Airborne flyers striking from altitude ignore negative ΔSTR frame penalties!
    if ctx.attacker_can_fly && delta_str < 0 {
        delta_str = 0;
    }
    let raw_strike = (capped_roll + delta_str).max(1) as u8;

    let armor_absorbed = raw_strike.min(defender.current_armor);
    defender.current_armor -= armor_absorbed;
    let net_damage = raw_strike - armor_absorbed;
    let actual_str_loss = net_damage.min(defender.current_str_hp);
    defender.current_str_hp -= actual_str_loss;

    CombatOutcome {
        hit_threshold,
        hit_succeeded: true,
        armor_absorbed,
        strength_damage_dealt: actual_str_loss,
        defender_destroyed: defender.current_str_hp == 0,
        triggers_melee_retaliation: triggers_retaliation && defender.current_str_hp > 0,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraveyardTicket {
    pub card_key: String,
    pub facility: GraveyardFacility,
    pub recovered_str: u8,
    pub target_str: u8,
}

impl GraveyardTicket {
    pub fn tick_recovery(&mut self, active_hospital: bool, active_factory: bool) -> bool {
        let can_progress = match self.facility {
            GraveyardFacility::HospitalBio => active_hospital,
            GraveyardFacility::FactoryMech => active_factory,
            _ => false,
        };
        if can_progress {
            self.recovered_str = (self.recovered_str + 2).min(self.target_str);
        }
        self.recovered_str >= self.target_str
    }
}

/// Pure parameter snapshot for exact 36-outcome `(hit_d6, dmg_d6)` combat probability analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatEvalParams {
    pub attacker_str_hp: u8,
    pub defender_str_hp: u8,
    pub defender_armor: u8,
    pub defender_effective_evade: u8,
    pub defender_target_locked: bool,
    pub defender_fortified_stacks: u8,
    pub defender_burrowed: bool,
    pub ctx: CombatContext,
}

/// Exact analytical probability distribution over all 36 `(hit_d6, dmg_d6)` dice outcomes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatDistributionSummary {
    pub hit_threshold: u8,
    pub hit_probability: f64,
    pub expected_armor_absorbed: f64,
    pub expected_str_damage: f64,
    pub expected_total_damage: f64,
    pub std_dev_str_damage: f64,
    pub kill_probability: f64,
    pub min_str_damage_on_hit: u8,
    pub max_str_damage_on_hit: u8,
    /// Exact probability mass function `(str_damage_dealt, probability)` sorted by damage ascending.
    pub str_damage_pmf: Vec<(u8, f64)>,
}

/// Computes the exact 36-outcome `(hit_d6, dmg_d6)` analytical combat distribution
/// matching [`resolve_attack`] rules without Monte Carlo sampling noise.
pub fn compute_exact_combat_distribution(params: CombatEvalParams) -> CombatDistributionSummary {
    let ctx = params.ctx;
    if params.defender_burrowed && !ctx.is_melee && ctx.hex_distance >= 2 {
        return CombatDistributionSummary {
            hit_threshold: 7,
            hit_probability: 0.0,
            expected_armor_absorbed: 0.0,
            expected_str_damage: 0.0,
            expected_total_damage: 0.0,
            std_dev_str_damage: 0.0,
            kill_probability: 0.0,
            min_str_damage_on_hit: 0,
            max_str_damage_on_hit: 0,
            str_damage_pmf: vec![(0, 1.0)],
        };
    }
    if params.defender_fortified_stacks > 0 {
        return CombatDistributionSummary {
            hit_threshold: 0,
            hit_probability: 0.0,
            expected_armor_absorbed: 0.0,
            expected_str_damage: 0.0,
            expected_total_damage: 0.0,
            std_dev_str_damage: 0.0,
            kill_probability: 0.0,
            min_str_damage_on_hit: 0,
            max_str_damage_on_hit: 0,
            str_damage_pmf: vec![(0, 1.0)],
        };
    }

    let hit_threshold = if ctx.is_melee {
        1
    } else {
        let mut eff_ev = i16::from(params.defender_effective_evade);
        if ctx.defender_in_rough_cover {
            eff_ev += 1;
        }
        let mut target: i16 = 1 + i16::from(ctx.hex_distance.max(1)) + eff_ev;
        if params.defender_target_locked {
            target -= 1;
        }
        if ctx.attacker_adjacent_commander {
            target -= 1;
        }
        if ctx.attacker_pack_tactics_bonus {
            target -= 1;
        }
        target.clamp(2, 6) as u8
    };

    let mut hits = 0u32;
    let mut kills = 0u32;
    let mut sum_arm = 0.0_f64;
    let mut sum_str = 0.0_f64;
    let mut sum_str_sq = 0.0_f64;
    let mut min_hit_str = u8::MAX;
    let mut max_hit_str = 0u8;
    let mut pmf_counts: std::collections::BTreeMap<u8, u32> = std::collections::BTreeMap::new();

    for hit_d6 in 1..=6u8 {
        let hit_succeeded =
            ctx.is_melee || hit_d6 == 6 || (hit_d6 > 1 && hit_d6 >= hit_threshold);
        for dmg_d6 in 1..=6u8 {
            let (arm_abs, str_loss, killed) = if hit_succeeded {
                let capped = i16::from(dmg_d6.min(params.attacker_str_hp));
                let mut delta =
                    (i16::from(params.attacker_str_hp) - i16::from(params.defender_str_hp))
                        .clamp(-2, 3);
                if ctx.attacker_can_fly && delta < 0 {
                    delta = 0;
                }
                let raw_strike = (capped + delta).max(1) as u8;
                let arm_abs = raw_strike.min(params.defender_armor);
                let net_dmg = raw_strike - arm_abs;
                let str_loss = net_dmg.min(params.defender_str_hp);
                let killed = params.defender_str_hp > 0 && str_loss >= params.defender_str_hp;
                min_hit_str = min_hit_str.min(str_loss);
                max_hit_str = max_hit_str.max(str_loss);
                (arm_abs, str_loss, killed)
            } else {
                (0, 0, false)
            };

            if hit_succeeded {
                hits += 1;
            }
            if killed {
                kills += 1;
            }
            sum_arm += f64::from(arm_abs);
            let s = f64::from(str_loss);
            sum_str += s;
            sum_str_sq += s * s;
            *pmf_counts.entry(str_loss).or_insert(0) += 1;
        }
    }

    let n = 36.0_f64;
    let exp_arm = sum_arm / n;
    let exp_str = sum_str / n;
    let variance = (sum_str_sq / n - exp_str * exp_str).max(0.0);
    let str_damage_pmf = pmf_counts
        .into_iter()
        .map(|(dmg, cnt)| (dmg, f64::from(cnt) / n))
        .collect();

    CombatDistributionSummary {
        hit_threshold,
        hit_probability: f64::from(hits) / n,
        expected_armor_absorbed: exp_arm,
        expected_str_damage: exp_str,
        expected_total_damage: exp_arm + exp_str,
        std_dev_str_damage: variance.sqrt(),
        kill_probability: f64::from(kills) / n,
        min_str_damage_on_hit: if hits > 0 { min_hit_str } else { 0 },
        max_str_damage_on_hit: if hits > 0 { max_hit_str } else { 0 },
        str_damage_pmf,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ctx(dist: u8, is_melee: bool) -> CombatContext {
        CombatContext {
            hex_distance: dist,
            is_melee,
            attacker_can_fly: false,
            attacker_stealth_ambush: false,
            attacker_adjacent_commander: false,
            attacker_pack_tactics_bonus: false,
            defender_in_rough_cover: false,
        }
    }

    #[test]
    fn exact_combat_distribution_pmf_sums_to_one_and_tracks_melee_vs_ranged() {
        let melee = compute_exact_combat_distribution(CombatEvalParams {
            attacker_str_hp: 6,
            defender_str_hp: 4,
            defender_armor: 1,
            defender_effective_evade: 1,
            defender_target_locked: false,
            defender_fortified_stacks: 0,
            defender_burrowed: false,
            ctx: sample_ctx(1, true),
        });
        assert_eq!(melee.hit_threshold, 1);
        assert!((melee.hit_probability - 1.0).abs() < 1e-12);
        let pmf_sum: f64 = melee.str_damage_pmf.iter().map(|(_, p)| *p).sum();
        assert!((pmf_sum - 1.0).abs() < 1e-12);
        assert!(melee.kill_probability > 0.0 && melee.kill_probability <= 1.0);

        let ranged = compute_exact_combat_distribution(CombatEvalParams {
            attacker_str_hp: 6,
            defender_str_hp: 4,
            defender_armor: 1,
            defender_effective_evade: 1,
            defender_target_locked: false,
            defender_fortified_stacks: 0,
            defender_burrowed: false,
            ctx: sample_ctx(2, false),
        });
        // target = 1 + 2 + 1 = 4 -> faces {4,5,6} hit => 3/6 = 0.5
        assert_eq!(ranged.hit_threshold, 4);
        assert!((ranged.hit_probability - 0.5).abs() < 1e-12);
        assert!(ranged.expected_str_damage < melee.expected_str_damage);
    }

    #[test]
    fn exact_combat_distribution_handles_fortified_and_burrowed_guards() {
        let fort = compute_exact_combat_distribution(CombatEvalParams {
            attacker_str_hp: 6,
            defender_str_hp: 5,
            defender_armor: 0,
            defender_effective_evade: 0,
            defender_target_locked: false,
            defender_fortified_stacks: 1,
            defender_burrowed: false,
            ctx: sample_ctx(1, true),
        });
        assert_eq!(fort.hit_threshold, 0);
        assert_eq!(fort.hit_probability, 0.0);
        assert_eq!(fort.str_damage_pmf, vec![(0, 1.0)]);

        let burr = compute_exact_combat_distribution(CombatEvalParams {
            attacker_str_hp: 6,
            defender_str_hp: 5,
            defender_armor: 0,
            defender_effective_evade: 0,
            defender_target_locked: false,
            defender_fortified_stacks: 0,
            defender_burrowed: true,
            ctx: sample_ctx(2, false),
        });
        assert_eq!(burr.hit_threshold, 7);
        assert_eq!(burr.hit_probability, 0.0);
    }
}
