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

//! Roster Econometric Regression, Exact 36-Outcome Combat Benchmark Efficiency,
//! Per-Class Pareto Frontier & Lineage/Continental Diversity Audit (`crates/wf_sim/src/roster_audit.rs`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use serde::{Deserialize, Serialize};
use wf_core::combat::{compute_exact_combat_distribution, CombatContext, CombatEvalParams};
use wf_core::schema::STAT_WEIGHTS_TENTHS;
use wf_core::{CombatClass, OrganismFaction, OriginAllegiance, RosterManifest, UnitCardDef};

#[inline]
fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Exact floating-point weighted stat utility (`sum_i stat_i * weight_tenths_i / 10.0`).
pub fn card_weighted_utility(card: &UnitCardDef) -> f64 {
    let vals = card.raw_stat_vector();
    let tenths: u32 = vals
        .iter()
        .zip(STAT_WEIGHTS_TENTHS.iter())
        .map(|(&v, &w)| u32::from(v) * u32::from(w))
        .sum();
    f64::from(tenths) / 10.0
}

/// Exact 36-outcome expected total damage dealt by `card` against a canonical benchmark defender
/// (`STR = 4`, `ARM = 1`, `EVD = 2`, open terrain), selecting the higher-EV engagement mode
/// among the card's legal melee (`d = 1`) and ranged (`d = min(2, ranged_distance)`) profiles.
pub fn card_benchmark_expected_damage(card: &UnitCardDef) -> f64 {
    if card.strength_hp == 0 || (card.melee_range == 0 && card.ranged_distance == 0) {
        return 0.0;
    }
    let mut best_ev = 0.0_f64;

    if card.melee_range > 0 {
        let params = CombatEvalParams {
            attacker_str_hp: card.strength_hp,
            defender_str_hp: 4,
            defender_armor: 1,
            defender_effective_evade: 2,
            defender_target_locked: false,
            defender_fortified_stacks: 0,
            defender_burrowed: false,
            ctx: CombatContext {
                hex_distance: 1,
                is_melee: true,
                attacker_can_fly: card.can_fly,
                attacker_stealth_ambush: false,
                attacker_adjacent_commander: false,
                attacker_pack_tactics_bonus: false,
                defender_in_rough_cover: false,
            },
        };
        let dist = compute_exact_combat_distribution(params);
        best_ev = best_ev.max(dist.expected_total_damage);
    }

    if card.ranged_distance > 0 {
        let d = card.ranged_distance.min(2).max(1);
        let params = CombatEvalParams {
            attacker_str_hp: card.strength_hp,
            defender_str_hp: 4,
            defender_armor: 1,
            defender_effective_evade: 2,
            defender_target_locked: false,
            defender_fortified_stacks: 0,
            defender_burrowed: false,
            ctx: CombatContext {
                hex_distance: d,
                is_melee: false,
                attacker_can_fly: card.can_fly,
                attacker_stealth_ambush: false,
                attacker_adjacent_commander: false,
                attacker_pack_tactics_bonus: false,
                defender_in_rough_cover: false,
            },
        };
        let dist = compute_exact_combat_distribution(params);
        best_ev = best_ev.max(dist.expected_total_damage);
    }

    finite_or(best_ev, 0.0)
}

/// Per-card econometric residual, benchmark combat efficiency & Pareto optimality record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardEconometricRow {
    pub card_key: String,
    pub unit_name: String,
    pub origin: String,
    pub faction: String,
    pub combat_class: String,
    pub deck_points: u16,
    pub weighted_utility: f64,
    pub predicted_points: f64,
    pub cost_residual: f64,
    pub residual_z_score: f64,
    pub valuation_tier: String,
    pub ehp_per_pt: f64,
    pub benchmark_ev_dmg: f64,
    pub offense_per_pt: f64,
    pub pareto_optimal_in_class: bool,
}

/// Per-lineage (`OrganismFaction`) cost curve, locomotion diversity & Shannon role entropy summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineageEconomyRow {
    pub faction: String,
    pub card_count: usize,
    pub mean_points: f64,
    pub median_points: f64,
    pub mean_ehp_per_pt: f64,
    pub mean_offense_per_pt: f64,
    pub mean_residual_z: f64,
    pub pareto_card_count: usize,
    pub aerial_count: usize,
    pub aquatic_capable_count: usize,
    pub logistics_support_count: usize,
    pub class_shannon_entropy_bits: f64,
}

/// Per-continent (`OriginAllegiance`) roster coverage summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContinentEconomyRow {
    pub origin: String,
    pub card_count: usize,
    pub mean_points: f64,
    pub mean_ehp_per_pt: f64,
    pub mean_residual_z: f64,
    pub pareto_card_count: usize,
}

/// Complete Roster Econometric Regression, Pareto Frontier & Diversity Audit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RosterEconometricAudit {
    pub engine_version: String,
    pub filter_origin: Option<String>,
    pub filter_lineage: Option<String>,
    pub card_count: usize,
    pub ols_intercept: f64,
    pub ols_slope: f64,
    pub pearson_r: f64,
    pub r_squared: f64,
    pub residual_rmse: f64,
    pub residual_mae: f64,
    pub underpriced_count: usize,
    pub fair_priced_count: usize,
    pub overpriced_count: usize,
    pub pareto_optimal_total: usize,
    pub mean_ehp_per_pt: f64,
    pub mean_offense_per_pt: f64,
    pub roster_class_entropy_bits: f64,
    pub most_underpriced_card: String,
    pub most_overpriced_card: String,
    pub lineages: Vec<LineageEconomyRow>,
    pub continents: Vec<ContinentEconomyRow>,
    pub cards: Vec<CardEconometricRow>,
}

fn shannon_entropy_bits(counts: &[usize]) -> f64 {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return 0.0;
    }
    let tf = total as f64;
    let mut h = 0.0_f64;
    for &c in counts {
        if c > 0 {
            let p = (c as f64) / tf;
            h -= p * p.log2();
        }
    }
    finite_or(h, 0.0)
}

fn median_f64(vals: &mut [f64]) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let mid = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        0.5 * (vals[mid - 1] + vals[mid])
    }
}

/// Runs a deterministic econometric regression, exact 36-outcome combat benchmark efficiency,
/// per-`CombatClass` Pareto frontier, and lineage/continental diversity audit over `roster`.
pub fn audit_roster_economy(
    roster: &RosterManifest,
    filter_origin: Option<OriginAllegiance>,
    filter_lineage: Option<OrganismFaction>,
) -> RosterEconometricAudit {
    let filtered: Vec<&UnitCardDef> = roster
        .units
        .iter()
        .filter(|u| filter_origin.map_or(true, |o| u.origin == o))
        .filter(|u| filter_lineage.map_or(true, |f| u.faction == f))
        .collect();

    let n = filtered.len();
    if n == 0 {
        return RosterEconometricAudit {
            engine_version: String::from(env!("CARGO_PKG_VERSION")),
            filter_origin: filter_origin.map(|o| format!("{o:?}")),
            filter_lineage: filter_lineage.map(|f| format!("{f:?}")),
            card_count: 0,
            ols_intercept: 0.0,
            ols_slope: 1.0,
            pearson_r: 0.0,
            r_squared: 0.0,
            residual_rmse: 0.0,
            residual_mae: 0.0,
            underpriced_count: 0,
            fair_priced_count: 0,
            overpriced_count: 0,
            pareto_optimal_total: 0,
            mean_ehp_per_pt: 0.0,
            mean_offense_per_pt: 0.0,
            roster_class_entropy_bits: 0.0,
            most_underpriced_card: String::from("N/A"),
            most_overpriced_card: String::from("N/A"),
            lineages: Vec::new(),
            continents: Vec::new(),
            cards: Vec::new(),
        };
    }

    let utils: Vec<f64> = filtered.iter().map(|c| card_weighted_utility(c)).collect();
    let pts: Vec<f64> = filtered.iter().map(|c| f64::from(c.deck_points)).collect();

    let nf = n as f64;
    let mean_x = utils.iter().sum::<f64>() / nf;
    let mean_y = pts.iter().sum::<f64>() / nf;

    let mut sxx = 0.0_f64;
    let mut syy = 0.0_f64;
    let mut sxy = 0.0_f64;
    for i in 0..n {
        let dx = utils[i] - mean_x;
        let dy = pts[i] - mean_y;
        sxx += dx * dx;
        syy += dy * dy;
        sxy += dx * dy;
    }

    let ols_slope = if sxx > 1.0e-12 { sxy / sxx } else { 1.0 };
    let ols_intercept = mean_y - ols_slope * mean_x;
    let pearson_r = if sxx > 1.0e-12 && syy > 1.0e-12 {
        (sxy / (sxx * syy).sqrt()).clamp(-1.0, 1.0)
    } else {
        1.0
    };
    let r_squared = pearson_r * pearson_r;

    let mut pred_pts = Vec::with_capacity(n);
    let mut residuals = Vec::with_capacity(n);
    let mut sq_err_sum = 0.0_f64;
    let mut abs_err_sum = 0.0_f64;
    for i in 0..n {
        let yhat = ols_intercept + ols_slope * utils[i];
        let res = pts[i] - yhat;
        pred_pts.push(yhat);
        residuals.push(res);
        sq_err_sum += res * res;
        abs_err_sum += res.abs();
    }
    let residual_rmse = (sq_err_sum / nf).sqrt();
    let residual_mae = abs_err_sum / nf;
    let z_denom = if residual_rmse > 1.0e-9 {
        residual_rmse
    } else {
        1.0
    };

    // Per-card EHP/pt & exact 36-outcome benchmark offense/pt
    let mut ehp_per_pts = Vec::with_capacity(n);
    let mut ev_dmgs = Vec::with_capacity(n);
    let mut off_per_pts = Vec::with_capacity(n);
    for c in &filtered {
        let denom = f64::from(c.deck_points.max(1));
        let ehp = f64::from(c.combat_ehp_tenths) / 10.0;
        let ev = card_benchmark_expected_damage(c);
        ehp_per_pts.push(ehp / denom);
        ev_dmgs.push(ev);
        off_per_pts.push(ev / denom);
    }

    // Per-CombatClass Pareto optimality on (ehp_per_pt, offense_per_pt)
    let mut class_indices: BTreeMap<CombatClass, Vec<usize>> = BTreeMap::new();
    for (idx, c) in filtered.iter().enumerate() {
        class_indices.entry(c.combat_class).or_default().push(idx);
    }
    let mut is_pareto = vec![false; n];
    for members in class_indices.values() {
        for &i in members {
            let ei = ehp_per_pts[i];
            let oi = off_per_pts[i];
            let dominated = members.iter().any(|&j| {
                j != i
                    && ehp_per_pts[j] >= ei - 1.0e-9
                    && off_per_pts[j] >= oi - 1.0e-9
                    && (ehp_per_pts[j] > ei + 1.0e-9 || off_per_pts[j] > oi + 1.0e-9)
            });
            is_pareto[i] = !dominated;
        }
    }

    let mut underpriced_count = 0usize;
    let mut fair_priced_count = 0usize;
    let mut overpriced_count = 0usize;
    let mut pareto_optimal_total = 0usize;
    let mut min_z = f64::INFINITY;
    let mut max_z = f64::NEG_INFINITY;
    let mut most_underpriced_card = String::from("N/A");
    let mut most_overpriced_card = String::from("N/A");

    let mut cards = Vec::with_capacity(n);
    for i in 0..n {
        let c = filtered[i];
        let z = if residual_rmse > 1.0e-9 {
            residuals[i] / z_denom
        } else {
            0.0
        };
        let tier = if z <= -1.5 {
            underpriced_count += 1;
            "Underpriced"
        } else if z >= 1.5 {
            overpriced_count += 1;
            "Overpriced"
        } else {
            fair_priced_count += 1;
            "Fair"
        };
        if is_pareto[i] {
            pareto_optimal_total += 1;
        }
        if z < min_z {
            min_z = z;
            most_underpriced_card = format!("{} (z={:+.2})", c.card_key, z);
        }
        if z > max_z {
            max_z = z;
            most_overpriced_card = format!("{} (z={:+.2})", c.card_key, z);
        }

        cards.push(CardEconometricRow {
            card_key: c.card_key.clone(),
            unit_name: c.unit_name.clone(),
            origin: format!("{:?}", c.origin),
            faction: format!("{:?}", c.faction),
            combat_class: format!("{:?}", c.combat_class),
            deck_points: c.deck_points,
            weighted_utility: finite_or(utils[i], 0.0),
            predicted_points: finite_or(pred_pts[i], 0.0),
            cost_residual: finite_or(residuals[i], 0.0),
            residual_z_score: finite_or(z, 0.0),
            valuation_tier: tier.to_string(),
            ehp_per_pt: finite_or(ehp_per_pts[i], 0.0),
            benchmark_ev_dmg: finite_or(ev_dmgs[i], 0.0),
            offense_per_pt: finite_or(off_per_pts[i], 0.0),
            pareto_optimal_in_class: is_pareto[i],
        });
    }

    // Sort cards by |residual_z_score| descending (ties by card_key) for immediate outlier inspection
    cards.sort_by(|a, b| {
        b.residual_z_score
            .abs()
            .total_cmp(&a.residual_z_score.abs())
            .then_with(|| a.card_key.cmp(&b.card_key))
    });

    // Aggregate per-lineage rows
    let mut lineage_groups: BTreeMap<OrganismFaction, Vec<usize>> = BTreeMap::new();
    let mut continent_groups: BTreeMap<OriginAllegiance, Vec<usize>> = BTreeMap::new();
    for (idx, c) in filtered.iter().enumerate() {
        lineage_groups.entry(c.faction).or_default().push(idx);
        continent_groups.entry(c.origin).or_default().push(idx);
    }

    let mut lineages = Vec::with_capacity(lineage_groups.len());
    for (fac, idxs) in &lineage_groups {
        let m = idxs.len() as f64;
        let mut pts_l: Vec<f64> = idxs.iter().map(|&i| pts[i]).collect();
        let mean_p = pts_l.iter().sum::<f64>() / m;
        let med_p = median_f64(&mut pts_l);
        let mean_ehp = idxs.iter().map(|&i| ehp_per_pts[i]).sum::<f64>() / m;
        let mean_off = idxs.iter().map(|&i| off_per_pts[i]).sum::<f64>() / m;
        let mean_z = idxs
            .iter()
            .map(|&i| {
                if residual_rmse > 1.0e-9 {
                    residuals[i] / z_denom
                } else {
                    0.0
                }
            })
            .sum::<f64>()
            / m;
        let pareto_cnt = idxs.iter().filter(|&&i| is_pareto[i]).count();
        let aerial_cnt = idxs.iter().filter(|&&i| filtered[i].can_fly).count();
        let aqua_cnt = idxs
            .iter()
            .filter(|&&i| filtered[i].amphibious_tier > 0)
            .count();
        let logi_cnt = idxs
            .iter()
            .filter(|&&i| {
                filtered[i].emits_node
                    || filtered[i].supply_range > 0
                    || filtered[i].heal_repair_range > 0
            })
            .count();

        let mut cls_map: BTreeMap<CombatClass, usize> = BTreeMap::new();
        for &i in idxs {
            *cls_map.entry(filtered[i].combat_class).or_insert(0) += 1;
        }
        let cls_counts: Vec<usize> = cls_map.values().copied().collect();

        lineages.push(LineageEconomyRow {
            faction: format!("{fac:?}"),
            card_count: idxs.len(),
            mean_points: finite_or(mean_p, 0.0),
            median_points: finite_or(med_p, 0.0),
            mean_ehp_per_pt: finite_or(mean_ehp, 0.0),
            mean_offense_per_pt: finite_or(mean_off, 0.0),
            mean_residual_z: finite_or(mean_z, 0.0),
            pareto_card_count: pareto_cnt,
            aerial_count: aerial_cnt,
            aquatic_capable_count: aqua_cnt,
            logistics_support_count: logi_cnt,
            class_shannon_entropy_bits: shannon_entropy_bits(&cls_counts),
        });
    }

    let mut continents = Vec::with_capacity(continent_groups.len());
    for (orig, idxs) in &continent_groups {
        let m = idxs.len() as f64;
        let mean_p = idxs.iter().map(|&i| pts[i]).sum::<f64>() / m;
        let mean_ehp = idxs.iter().map(|&i| ehp_per_pts[i]).sum::<f64>() / m;
        let mean_z = idxs
            .iter()
            .map(|&i| {
                if residual_rmse > 1.0e-9 {
                    residuals[i] / z_denom
                } else {
                    0.0
                }
            })
            .sum::<f64>()
            / m;
        let pareto_cnt = idxs.iter().filter(|&&i| is_pareto[i]).count();
        continents.push(ContinentEconomyRow {
            origin: format!("{orig:?}"),
            card_count: idxs.len(),
            mean_points: finite_or(mean_p, 0.0),
            mean_ehp_per_pt: finite_or(mean_ehp, 0.0),
            mean_residual_z: finite_or(mean_z, 0.0),
            pareto_card_count: pareto_cnt,
        });
    }

    let all_cls_counts: Vec<usize> = class_indices.values().map(Vec::len).collect();
    let roster_class_entropy_bits = shannon_entropy_bits(&all_cls_counts);
    let mean_ehp_per_pt = ehp_per_pts.iter().sum::<f64>() / nf;
    let mean_offense_per_pt = off_per_pts.iter().sum::<f64>() / nf;

    RosterEconometricAudit {
        engine_version: String::from(env!("CARGO_PKG_VERSION")),
        filter_origin: filter_origin.map(|o| format!("{o:?}")),
        filter_lineage: filter_lineage.map(|f| format!("{f:?}")),
        card_count: n,
        ols_intercept: finite_or(ols_intercept, 0.0),
        ols_slope: finite_or(ols_slope, 1.0),
        pearson_r: finite_or(pearson_r, 0.0),
        r_squared: finite_or(r_squared, 0.0),
        residual_rmse: finite_or(residual_rmse, 0.0),
        residual_mae: finite_or(residual_mae, 0.0),
        underpriced_count,
        fair_priced_count,
        overpriced_count,
        pareto_optimal_total,
        mean_ehp_per_pt: finite_or(mean_ehp_per_pt, 0.0),
        mean_offense_per_pt: finite_or(mean_offense_per_pt, 0.0),
        roster_class_entropy_bits,
        most_underpriced_card,
        most_overpriced_card,
        lineages,
        continents,
        cards,
    }
}

/// Formats a [`RosterEconometricAudit`] as deterministic RFC 8259 JSON.
pub fn roster_audit_to_json(audit: &RosterEconometricAudit) -> String {
    let opt_str = |o: &Option<String>| match o {
        Some(v) => format!("\"{}\"", json_escape(v)),
        None => String::from("null"),
    };
    let mut out = String::with_capacity(8192);
    out.push_str("{\n");
    let _ = writeln!(out, "  \"schema_version\": \"wildfront-roster-econometrics/v1\",");
    let _ = writeln!(
        out,
        "  \"engine_version\": \"{}\",",
        json_escape(&audit.engine_version)
    );
    let _ = writeln!(out, "  \"filter_origin\": {},", opt_str(&audit.filter_origin));
    let _ = writeln!(
        out,
        "  \"filter_lineage\": {},",
        opt_str(&audit.filter_lineage)
    );
    let _ = writeln!(out, "  \"card_count\": {},", audit.card_count);
    let _ = writeln!(out, "  \"ols_intercept\": {:.5},", audit.ols_intercept);
    let _ = writeln!(out, "  \"ols_slope\": {:.5},", audit.ols_slope);
    let _ = writeln!(out, "  \"pearson_r\": {:.6},", audit.pearson_r);
    let _ = writeln!(out, "  \"r_squared\": {:.6},", audit.r_squared);
    let _ = writeln!(out, "  \"residual_rmse\": {:.5},", audit.residual_rmse);
    let _ = writeln!(out, "  \"residual_mae\": {:.5},", audit.residual_mae);
    let _ = writeln!(
        out,
        "  \"underpriced_count\": {},",
        audit.underpriced_count
    );
    let _ = writeln!(out, "  \"fair_priced_count\": {},", audit.fair_priced_count);
    let _ = writeln!(out, "  \"overpriced_count\": {},", audit.overpriced_count);
    let _ = writeln!(
        out,
        "  \"pareto_optimal_total\": {},",
        audit.pareto_optimal_total
    );
    let _ = writeln!(out, "  \"mean_ehp_per_pt\": {:.4},", audit.mean_ehp_per_pt);
    let _ = writeln!(
        out,
        "  \"mean_offense_per_pt\": {:.4},",
        audit.mean_offense_per_pt
    );
    let _ = writeln!(
        out,
        "  \"roster_class_entropy_bits\": {:.4},",
        audit.roster_class_entropy_bits
    );
    let _ = writeln!(
        out,
        "  \"most_underpriced_card\": \"{}\",",
        json_escape(&audit.most_underpriced_card)
    );
    let _ = writeln!(
        out,
        "  \"most_overpriced_card\": \"{}\",",
        json_escape(&audit.most_overpriced_card)
    );

    out.push_str("  \"lineages\": [\n");
    for (idx, l) in audit.lineages.iter().enumerate() {
        let comma = if idx + 1 < audit.lineages.len() { "," } else { "" };
        let _ = writeln!(
            out,
            "    {{\"faction\": \"{}\", \"card_count\": {}, \"mean_points\": {:.2}, \"median_points\": {:.2}, \"mean_ehp_per_pt\": {:.4}, \"mean_offense_per_pt\": {:.4}, \"mean_residual_z\": {:.3}, \"pareto_card_count\": {}, \"aerial_count\": {}, \"aquatic_capable_count\": {}, \"logistics_support_count\": {}, \"class_shannon_entropy_bits\": {:.4}}}{}",
            json_escape(&l.faction),
            l.card_count,
            l.mean_points,
            l.median_points,
            l.mean_ehp_per_pt,
            l.mean_offense_per_pt,
            l.mean_residual_z,
            l.pareto_card_count,
            l.aerial_count,
            l.aquatic_capable_count,
            l.logistics_support_count,
            l.class_shannon_entropy_bits,
            comma
        );
    }
    out.push_str("  ],\n");

    out.push_str("  \"continents\": [\n");
    for (idx, c) in audit.continents.iter().enumerate() {
        let comma = if idx + 1 < audit.continents.len() { "," } else { "" };
        let _ = writeln!(
            out,
            "    {{\"origin\": \"{}\", \"card_count\": {}, \"mean_points\": {:.2}, \"mean_ehp_per_pt\": {:.4}, \"mean_residual_z\": {:.3}, \"pareto_card_count\": {}}}{}",
            json_escape(&c.origin),
            c.card_count,
            c.mean_points,
            c.mean_ehp_per_pt,
            c.mean_residual_z,
            c.pareto_card_count,
            comma
        );
    }
    out.push_str("  ],\n");

    out.push_str("  \"cards\": [\n");
    for (idx, r) in audit.cards.iter().enumerate() {
        let comma = if idx + 1 < audit.cards.len() { "," } else { "" };
        let _ = writeln!(
            out,
            "    {{\"card_key\": \"{}\", \"origin\": \"{}\", \"faction\": \"{}\", \"combat_class\": \"{}\", \"deck_points\": {}, \"weighted_utility\": {:.2}, \"predicted_points\": {:.2}, \"cost_residual\": {:.3}, \"residual_z_score\": {:.3}, \"valuation_tier\": \"{}\", \"ehp_per_pt\": {:.4}, \"benchmark_ev_dmg\": {:.4}, \"offense_per_pt\": {:.4}, \"pareto_optimal_in_class\": {}}}{}",
            json_escape(&r.card_key),
            json_escape(&r.origin),
            json_escape(&r.faction),
            json_escape(&r.combat_class),
            r.deck_points,
            r.weighted_utility,
            r.predicted_points,
            r.cost_residual,
            r.residual_z_score,
            json_escape(&r.valuation_tier),
            r.ehp_per_pt,
            r.benchmark_ev_dmg,
            r.offense_per_pt,
            r.pareto_optimal_in_class,
            comma
        );
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

/// Formats the per-card econometric & Pareto efficiency table as RFC 4180 CSV.
pub fn roster_audit_to_csv(audit: &RosterEconometricAudit) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("card_key,origin,faction,combat_class,deck_points,weighted_utility,predicted_points,cost_residual,residual_z_score,valuation_tier,ehp_per_pt,benchmark_ev_dmg,offense_per_pt,pareto_optimal_in_class\n");
    for r in &audit.cards {
        let _ = writeln!(
            out,
            "\"{}\",{},{},{},{},{:.2},{:.2},{:.3},{:.3},{},{:.4},{:.4},{:.4},{}",
            r.card_key.replace('"', "\"\""),
            r.origin,
            r.faction,
            r.combat_class,
            r.deck_points,
            r.weighted_utility,
            r.predicted_points,
            r.cost_residual,
            r.residual_z_score,
            r.valuation_tier,
            r.ehp_per_pt,
            r.benchmark_ev_dmg,
            r.offense_per_pt,
            r.pareto_optimal_in_class
        );
    }
    out
}

fn write_export_file(path: impl AsRef<Path>, content: String, label: &str) -> Result<(), String> {
    let p = path.as_ref();
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating parent directory for {label}: {e}"))?;
        }
    }
    fs::write(p, content).map_err(|e| format!("Failed writing {label} to {}: {e}", p.display()))
}

pub fn export_roster_audit_json(
    path: impl AsRef<Path>,
    audit: &RosterEconometricAudit,
) -> Result<(), String> {
    write_export_file(path, roster_audit_to_json(audit), "roster econometrics JSON")
}

pub fn export_roster_audit_csv(
    path: impl AsRef<Path>,
    audit: &RosterEconometricAudit,
) -> Result<(), String> {
    write_export_file(path, roster_audit_to_csv(audit), "roster econometrics CSV")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_econometric_audit_reproduces_high_correlation_and_pareto_frontier() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/compiled/master_roster.ron"),
        )
        .expect("read master_roster.ron");
        let roster: RosterManifest = ron::from_str(&raw).expect("parse master_roster.ron");

        let audit = audit_roster_economy(&roster, None, None);
        assert_eq!(audit.card_count, roster.units.len());
        assert!(
            audit.pearson_r > 0.99,
            "expected calibrated 152-card Pearson r > 0.99, got {}",
            audit.pearson_r
        );
        assert!(audit.r_squared > 0.98);
        assert_eq!(
            audit.underpriced_count + audit.fair_priced_count + audit.overpriced_count,
            audit.card_count
        );
        assert!(audit.pareto_optimal_total > 0 && audit.pareto_optimal_total <= audit.card_count);
        assert_eq!(audit.lineages.len(), 10);
        assert!(audit.roster_class_entropy_bits > 2.0);

        let json = roster_audit_to_json(&audit);
        assert!(json.contains("\"schema_version\": \"wildfront-roster-econometrics/v1\""));
        assert!(json.contains("\"pearson_r\":"));
        assert!(json.contains("\"pareto_optimal_total\":"));

        let csv = roster_audit_to_csv(&audit);
        assert_eq!(csv.lines().count(), 1 + audit.cards.len());
        assert!(csv.contains("pareto_optimal_in_class"));

        // Filtered lineage subset
        let mammal_audit = audit_roster_economy(&roster, None, Some(OrganismFaction::Mammal));
        assert!(mammal_audit.card_count > 0 && mammal_audit.card_count < audit.card_count);
        assert_eq!(mammal_audit.lineages.len(), 1);
    }

    #[test]
    fn roster_econometric_audit_handles_empty_manifest_safely() {
        let empty = RosterManifest {
            schema_version: 3,
            source_workbook: String::new(),
            standard_deck_budget: 250,
            opening_hand_size: 5,
            base_actions_per_turn: 2,
            base_munitions_per_turn: 5,
            units: Vec::new(),
        };
        let audit = audit_roster_economy(&empty, None, None);
        assert_eq!(audit.card_count, 0);
        assert_eq!(audit.pareto_optimal_total, 0);
        assert_eq!(roster_audit_to_csv(&audit).lines().count(), 1);
    }
}
