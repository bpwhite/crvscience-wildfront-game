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

//! Automated 250-Pt Tournament Deck Builder & Symmetric 102-Match Round-Robin Benchmark (`v3.4.1`).

use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};
use wf_core::combat::{compute_exact_combat_distribution, CombatContext, CombatDistributionSummary, CombatEvalParams};
use wf_core::logistics::{
    compute_home_supply_coverage, is_within_control_node, BoardUnit, HexPos, PlayerOwner,
};
use wf_core::mapgen::SplitMix64;
use wf_core::{
    BioTypeCardDef, CombatClass, DeckEntry, DeckList, OrganismFaction, OriginAllegiance,
    RosterManifest, ScenarioId, UnitCardDef,
};
use crate::ai_planner::{select_best_action, AiDifficulty};
use crate::sim_engine::{HeadlessMatch, MatchReplayFile, SimAction};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchSummaryRow {
    pub match_index: usize,
    pub category: String,
    pub scenario: ScenarioId,
    pub seed: u64,
    pub p1_label: String,
    pub p2_label: String,
    pub winner_team: u8,
    pub turns_played: u32,
    pub win_reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchetypeStanding {
    pub name: String,
    pub category: String,
    pub games: u32,
    pub wins: u32,
    pub win_rate_pct: f32,
    pub avg_turns: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TournamentReport {
    pub engine_version: String,
    pub ai_difficulty: String,
    pub total_matches: usize,
    pub decisive_matches: usize,
    pub p1_wins: usize,
    pub p2_wins: usize,
    pub median_turns: f32,
    pub standings: Vec<ArchetypeStanding>,
    pub matches: Vec<MatchSummaryRow>,
}

fn origin_hq_and_commander(origin: OriginAllegiance) -> (&'static str, &'static str) {
    match origin {
        OriginAllegiance::Australia | OriginAllegiance::Neutral => {
            ("Command Center (Australia)", "Commander (Australia)")
        }
        OriginAllegiance::Africa => ("Command Center (Africa)", "Commander (Africa)"),
        OriginAllegiance::Asia => ("Command Center (Asia)", "Commander (Asia)"),
        OriginAllegiance::Europe => ("Command Center (Europe)", "Commander (Europe)"),
        OriginAllegiance::NorthAmerica => {
            ("Command Center (North America)", "Commander (North America)")
        }
        OriginAllegiance::SouthAmerica => {
            ("Command Center (South America)", "Commander (South America)")
        }
    }
}

/// Builds a tournament-legal `<= 250`-point deck for any Continental + Pure/Hybrid Bio-Type pairing.
pub fn build_tournament_deck(
    roster: &RosterManifest,
    origin: OriginAllegiance,
    primary: OrganismFaction,
    secondary: OrganismFaction,
) -> DeckList {
    let lookup = roster.index_by_key();
    let is_pure = primary == secondary;
    let (hq_key, cmd_key) = origin_hq_and_commander(origin);

    let mut counts: BTreeMap<String, u8> = BTreeMap::new();
    let mut points_used: u16 = 0;

    let mut try_add = |key: &str, qty: u8, max_cap: u8| {
        if let Some(&card) = lookup.get(key) {
            for _ in 0..qty {
                let cur = counts.get(key).copied().unwrap_or(0);
                if cur >= max_cap || points_used + card.deck_points > 250 {
                    break;
                }
                counts.insert(key.to_string(), cur + 1);
                points_used += card.deck_points;
            }
        }
    };

    // Mandatory Core Infrastructure
    try_add(hq_key, 1, 1);
    try_add("Supply Depot", 1, 1);
    try_add(cmd_key, 1, 1);
    try_add("Control Node", 1, 2);
    try_add("Hospital", 1, 1);
    try_add("Cargo Drop", 1, 2);

    // Pure / Hybrid Fish decks always carry 2x Hydro-Breach Canal for guaranteed inland HQ reach
    if primary == OrganismFaction::Fish || secondary == OrganismFaction::Fish {
        try_add("Hydro-Breach Canal", 2, 2);
    }

    // Gather allowed Organism Bio-Type combat & Tactical Deployment cards sorted by efficiency
    let mut clade_cards: Vec<_> = roster
        .units
        .iter()
        .filter(|u| {
            if is_pure {
                u.faction == primary
            } else {
                u.faction == primary || u.faction == secondary
            }
        })
        .collect();
    clade_cards.sort_by_key(|u| {
        let role_rank = match u.combat_class {
            CombatClass::Heavy => 0,
            CombatClass::Medium => 1,
            CombatClass::Light => 2,
            CombatClass::Medic | CombatClass::Support => 3,
            CombatClass::TacticalDeployment => 4,
            _ => 5,
        };
        (role_rank, std::cmp::Reverse(u.combat_ehp_tenths), u.deck_points)
    });

    for pass_cap in [1u8, 2u8] {
        for card in &clade_cards {
            let cap = if card.combat_class == CombatClass::TacticalDeployment {
                1
            } else {
                pass_cap
            };
            try_add(&card.card_key, 1, cap);
        }
    }
    try_add("Combat Medic", 1, 2);
    try_add("Control Node", 1, 2);

    let entries = counts
        .into_iter()
        .map(|(card_key, quantity)| DeckEntry { card_key, quantity })
        .collect();

    let deck_name = if is_pure {
        format!("{:?} Pure {:?} (250pt)", origin, primary)
    } else {
        format!("{:?} {:?}+{:?} (250pt)", origin, primary, secondary)
    };

    DeckList {
        deck_name,
        faction: origin,
        primary_faction: primary,
        secondary_faction: secondary,
        is_pure_biotype: is_pure,
        point_budget: 250,
        entries,
    }
}

pub fn play_headless_match_to_end(
    roster: &RosterManifest,
    p1_deck: DeckList,
    p2_deck: DeckList,
    scenario: ScenarioId,
    seed: u64,
    difficulty: AiDifficulty,
    max_rounds: u32,
    record_replay: bool,
) -> HeadlessMatch {
    let mut m = HeadlessMatch::new(
        roster.clone(),
        [p1_deck, p2_deck],
        scenario,
        seed,
        record_replay,
    );
    let mut ai_rng = SplitMix64::new(seed ^ 0x9988_7766);
    let mut safety_steps = 0u32;

    while m.winner_team.is_none() && m.turn_number <= max_rounds && safety_steps < 4_000 {
        safety_steps += 1;
        let act = select_best_action(&m, difficulty, &mut ai_rng);
        if !m.apply_action(act) {
            let _ = m.apply_action( crate::sim_engine::SimAction::EndTurn );
        }
    }
    m
}

/// Runs the symmetric 102-match tournament (`72` Pure Bio-Type home-and-away + `30` Continental mirrors).
pub fn run_102_round_robin(
    roster: &RosterManifest,
    difficulty: AiDifficulty,
    max_rounds: u32,
) -> TournamentReport {
    let mut matches = Vec::with_capacity(102);
    let mut stats: BTreeMap<(String, String), (u32, u32, u32)> = BTreeMap::new();
    let scenarios = ScenarioId::ALL;
    let mut match_idx = 0usize;

    // 1. 9x8 = 72 Symmetric Pure Bio-Type Matches
    for (i, &b1) in BioTypeCardDef::ALL.iter().enumerate() {
        for (j, &b2) in BioTypeCardDef::ALL.iter().enumerate() {
            if i == j {
                continue;
            }
            match_idx += 1;
            let scen = scenarios[(match_idx - 1) % scenarios.len()];
            let seed = 0x2072_0000u64 + (match_idx as u64) * 0x9E37;
            let d1 = build_tournament_deck(roster, OriginAllegiance::Australia, b1, b1);
            let d2 = build_tournament_deck(roster, OriginAllegiance::Australia, b2, b2);
            let res = play_headless_match_to_end(roster, d1, d2, scen, seed, difficulty, max_rounds, false);
            let w = res.winner_team.unwrap_or(0);
            let n1 = format!("Pure {:?}", b1);
            let n2 = format!("Pure {:?}", b2);

            let e1 = stats.entry((n1.clone(), "Pure Bio-Type".into())).or_insert((0, 0, 0));
            e1.0 += 1;
            if w == 1 { e1.1 += 1; }
            e1.2 += res.turn_number;

            let e2 = stats.entry((n2.clone(), "Pure Bio-Type".into())).or_insert((0, 0, 0));
            e2.0 += 1;
            if w == 2 { e2.1 += 1; }
            e2.2 += res.turn_number;

            matches.push(MatchSummaryRow {
                match_index: match_idx,
                category: "Pure Bio-Type".into(),
                scenario: scen,
                seed,
                p1_label: n1,
                p2_label: n2,
                winner_team: w,
                turns_played: res.turn_number,
                win_reason: res.win_reason,
            });
        }
    }

    // 2. 6x5 = 30 Symmetric Continental Command Matches
    let continents = [
        OriginAllegiance::Australia,
        OriginAllegiance::Africa,
        OriginAllegiance::Asia,
        OriginAllegiance::Europe,
        OriginAllegiance::NorthAmerica,
        OriginAllegiance::SouthAmerica,
    ];
    for (i, &c1) in continents.iter().enumerate() {
        for (j, &c2) in continents.iter().enumerate() {
            if i == j {
                continue;
            }
            match_idx += 1;
            let scen = scenarios[(match_idx - 1) % scenarios.len()];
            let seed = 0x3072_0000u64 + (match_idx as u64) * 0x7F4A;
            let d1 = build_tournament_deck(roster, c1, OrganismFaction::Mammal, OrganismFaction::Reptile);
            let d2 = build_tournament_deck(roster, c2, OrganismFaction::Mammal, OrganismFaction::Reptile);
            let res = play_headless_match_to_end(roster, d1, d2, scen, seed, difficulty, max_rounds, false);
            let w = res.winner_team.unwrap_or(0);
            let n1 = format!("{:?}", c1);
            let n2 = format!("{:?}", c2);

            let e1 = stats.entry((n1.clone(), "Continent".into())).or_insert((0, 0, 0));
            e1.0 += 1;
            if w == 1 { e1.1 += 1; }
            e1.2 += res.turn_number;

            let e2 = stats.entry((n2.clone(), "Continent".into())).or_insert((0, 0, 0));
            e2.0 += 1;
            if w == 2 { e2.1 += 1; }
            e2.2 += res.turn_number;

            matches.push(MatchSummaryRow {
                match_index: match_idx,
                category: "Continent".into(),
                scenario: scen,
                seed,
                p1_label: n1,
                p2_label: n2,
                winner_team: w,
                turns_played: res.turn_number,
                win_reason: res.win_reason,
            });
        }
    }

    let p1_wins = matches.iter().filter(|m| m.winner_team == 1).count();
    let p2_wins = matches.iter().filter(|m| m.winner_team == 2).count();
    let decisive = p1_wins + p2_wins;

    let mut turn_list: Vec<u32> = matches.iter().map(|m| m.turns_played).collect();
    turn_list.sort_unstable();
    let median_turns = if turn_list.is_empty() {
        0.0
    } else {
        turn_list[turn_list.len() / 2] as f32
    };

    let mut standings: Vec<ArchetypeStanding> = stats
        .into_iter()
        .map(|((name, category), (games, wins, sum_t))| ArchetypeStanding {
            name,
            category,
            games,
            wins,
            win_rate_pct: if games > 0 { (wins as f32 * 100.0) / (games as f32) } else { 0.0 },
            avg_turns: if games > 0 { (sum_t as f32) / (games as f32) } else { 0.0 },
        })
        .collect();
    standings.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| b.win_rate_pct.partial_cmp(&a.win_rate_pct).unwrap_or(std::cmp::Ordering::Equal))
    });

    TournamentReport {
        engine_version: "3.4.1".into(),
        ai_difficulty: difficulty.label().into(),
        total_matches: matches.len(),
        decisive_matches: decisive,
        p1_wins,
        p2_wins,
        median_turns,
        standings,
        matches,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineageBalanceRow {
    pub lineage: String,
    pub card_count: usize,
    pub avg_deck_points: f32,
    pub avg_ehp: f32,
    pub avg_ehp_per_point: f32,
    pub max_ehp: f32,
    pub matches_played: u32,
    pub wins: u32,
    pub win_rate_pct: f32,
    pub avg_turns: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContinentBalanceRow {
    pub continent: String,
    pub card_count: usize,
    pub avg_deck_points: f32,
    pub avg_ehp: f32,
    pub matches_played: u32,
    pub wins: u32,
    pub win_rate_pct: f32,
    pub avg_turns: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalanceScorecard {
    pub schema_version: String,
    pub engine_version: String,
    pub ai_difficulty: String,
    pub total_cards: usize,
    pub total_matches: usize,
    pub decisive_matches: usize,
    pub p1_win_rate_pct: f32,
    pub p2_win_rate_pct: f32,
    pub median_turns: f32,
    pub lineages: Vec<LineageBalanceRow>,
    pub continents: Vec<ContinentBalanceRow>,
}

fn json_escape_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c.is_control() => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn csv_escape_cell(raw: &str) -> String {
    if raw.contains(',') || raw.contains('"') || raw.contains('\n') || raw.contains('\r') {
        format!("\"{}\"", raw.replace('"', "\"\""))
    } else {
        raw.to_string()
    }
}

pub fn build_balance_scorecard(
    roster: &RosterManifest,
    report: Option<&TournamentReport>,
) -> BalanceScorecard {
    let mut lineage_standings: BTreeMap<String, &ArchetypeStanding> = BTreeMap::new();
    let mut continent_standings: BTreeMap<String, &ArchetypeStanding> = BTreeMap::new();
    if let Some(rep) = report {
        for st in &rep.standings {
            if st.category == "Pure Bio-Type" {
                lineage_standings.insert(st.name.clone(), st);
            } else if st.category == "Continent" {
                continent_standings.insert(st.name.clone(), st);
            }
        }
    }

    let mut lineages = Vec::with_capacity(OrganismFaction::ALL.len());
    for &fac in &OrganismFaction::ALL {
        let units: Vec<_> = roster.units.iter().filter(|u| u.faction == fac).collect();
        let n = units.len();
        let avg_pts = if n == 0 {
            0.0
        } else {
            units.iter().map(|u| f32::from(u.deck_points)).sum::<f32>() / (n as f32)
        };
        let avg_ehp = if n == 0 {
            0.0
        } else {
            units
                .iter()
                .map(|u| f32::from(u.combat_ehp_tenths) * 0.1)
                .sum::<f32>()
                / (n as f32)
        };
        let avg_ehp_per_point = if n == 0 {
            0.0
        } else {
            let valid: Vec<f32> = units
                .iter()
                .filter(|u| u.deck_points > 0)
                .map(|u| (f32::from(u.combat_ehp_tenths) * 0.1) / f32::from(u.deck_points))
                .collect();
            if valid.is_empty() {
                0.0
            } else {
                valid.iter().sum::<f32>() / (valid.len() as f32)
            }
        };
        let max_ehp = units
            .iter()
            .map(|u| f32::from(u.combat_ehp_tenths) * 0.1)
            .fold(0.0_f32, f32::max);

        let key = format!("Pure {:?}", fac);
        let st = lineage_standings.get(&key).copied();
        lineages.push(LineageBalanceRow {
            lineage: format!("{:?}", fac),
            card_count: n,
            avg_deck_points: avg_pts,
            avg_ehp,
            avg_ehp_per_point,
            max_ehp,
            matches_played: st.map(|s| s.games).unwrap_or(0),
            wins: st.map(|s| s.wins).unwrap_or(0),
            win_rate_pct: st.map(|s| s.win_rate_pct).unwrap_or(0.0),
            avg_turns: st.map(|s| s.avg_turns).unwrap_or(0.0),
        });
    }

    let orig_list = [
        OriginAllegiance::Australia,
        OriginAllegiance::Africa,
        OriginAllegiance::Asia,
        OriginAllegiance::Europe,
        OriginAllegiance::NorthAmerica,
        OriginAllegiance::SouthAmerica,
        OriginAllegiance::Neutral,
    ];
    let mut continents = Vec::with_capacity(orig_list.len());
    for &orig in &orig_list {
        let units: Vec<_> = roster.units.iter().filter(|u| u.origin == orig).collect();
        let n = units.len();
        let avg_pts = if n == 0 {
            0.0
        } else {
            units.iter().map(|u| f32::from(u.deck_points)).sum::<f32>() / (n as f32)
        };
        let avg_ehp = if n == 0 {
            0.0
        } else {
            units
                .iter()
                .map(|u| f32::from(u.combat_ehp_tenths) * 0.1)
                .sum::<f32>()
                / (n as f32)
        };
        let key = format!("{:?}", orig);
        let st = continent_standings.get(&key).copied();
        continents.push(ContinentBalanceRow {
            continent: key,
            card_count: n,
            avg_deck_points: avg_pts,
            avg_ehp,
            matches_played: st.map(|s| s.games).unwrap_or(0),
            wins: st.map(|s| s.wins).unwrap_or(0),
            win_rate_pct: st.map(|s| s.win_rate_pct).unwrap_or(0.0),
            avg_turns: st.map(|s| s.avg_turns).unwrap_or(0.0),
        });
    }

    let (ai_difficulty, total_matches, decisive_matches, p1_win_rate_pct, p2_win_rate_pct, median_turns) =
        if let Some(rep) = report {
            let denom = rep.decisive_matches.max(1) as f32;
            (
                rep.ai_difficulty.clone(),
                rep.total_matches,
                rep.decisive_matches,
                (rep.p1_wins as f32 * 100.0) / denom,
                (rep.p2_wins as f32 * 100.0) / denom,
                rep.median_turns,
            )
        } else {
            ("Roster-Only".to_string(), 0, 0, 0.0, 0.0, 0.0)
        };

    BalanceScorecard {
        schema_version: "1.0".to_string(),
        engine_version: "3.4.1".to_string(),
        ai_difficulty,
        total_cards: roster.units.len(),
        total_matches,
        decisive_matches,
        p1_win_rate_pct,
        p2_win_rate_pct,
        median_turns,
        lineages,
        continents,
    }
}

pub fn scorecard_to_json(sc: &BalanceScorecard) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!(
        "  \"schema_version\": \"{}\",\n  \"engine_version\": \"{}\",\n  \"ai_difficulty\": \"{}\",\n",
        json_escape_str(&sc.schema_version),
        json_escape_str(&sc.engine_version),
        json_escape_str(&sc.ai_difficulty)
    ));
    out.push_str(&format!(
        "  \"total_cards\": {},\n  \"total_matches\": {},\n  \"decisive_matches\": {},\n  \"p1_win_rate_pct\": {:.2},\n  \"p2_win_rate_pct\": {:.2},\n  \"median_turns\": {:.2},\n",
        sc.total_cards, sc.total_matches, sc.decisive_matches, sc.p1_win_rate_pct, sc.p2_win_rate_pct, sc.median_turns
    ));
    out.push_str("  \"lineages\": [\n");
    for (i, r) in sc.lineages.iter().enumerate() {
        let comma = if i + 1 < sc.lineages.len() { "," } else { "" };
        out.push_str(&format!(
            "    {{\"lineage\": \"{}\", \"card_count\": {}, \"avg_deck_points\": {:.2}, \"avg_ehp\": {:.2}, \"avg_ehp_per_point\": {:.4}, \"max_ehp\": {:.2}, \"matches_played\": {}, \"wins\": {}, \"win_rate_pct\": {:.2}, \"avg_turns\": {:.2}}}{}\n",
            json_escape_str(&r.lineage),
            r.card_count,
            r.avg_deck_points,
            r.avg_ehp,
            r.avg_ehp_per_point,
            r.max_ehp,
            r.matches_played,
            r.wins,
            r.win_rate_pct,
            r.avg_turns,
            comma
        ));
    }
    out.push_str("  ],\n  \"continents\": [\n");
    for (i, r) in sc.continents.iter().enumerate() {
        let comma = if i + 1 < sc.continents.len() { "," } else { "" };
        out.push_str(&format!(
            "    {{\"continent\": \"{}\", \"card_count\": {}, \"avg_deck_points\": {:.2}, \"avg_ehp\": {:.2}, \"matches_played\": {}, \"wins\": {}, \"win_rate_pct\": {:.2}, \"avg_turns\": {:.2}}}{}\n",
            json_escape_str(&r.continent),
            r.card_count,
            r.avg_deck_points,
            r.avg_ehp,
            r.matches_played,
            r.wins,
            r.win_rate_pct,
            r.avg_turns,
            comma
        ));
    }
    out.push_str("  ]\n}\n");
    out
}

pub fn scorecard_to_csv(sc: &BalanceScorecard) -> String {
    let mut lines = Vec::with_capacity(1 + sc.lineages.len() + sc.continents.len());
    lines.push(
        "category,name,card_count,avg_deck_points,avg_ehp,avg_ehp_per_point,max_ehp,matches_played,wins,win_rate_pct,avg_turns"
            .to_string(),
    );
    for r in &sc.lineages {
        lines.push(format!(
            "lineage,{},{},{:.2},{:.2},{:.4},{:.2},{},{},{:.2},{:.2}",
            csv_escape_cell(&r.lineage),
            r.card_count,
            r.avg_deck_points,
            r.avg_ehp,
            r.avg_ehp_per_point,
            r.max_ehp,
            r.matches_played,
            r.wins,
            r.win_rate_pct,
            r.avg_turns,
        ));
    }
    for r in &sc.continents {
        let ehp_pt = if r.avg_deck_points > 0.0 {
            r.avg_ehp / r.avg_deck_points
        } else {
            0.0
        };
        lines.push(format!(
            "continent,{},{},{:.2},{:.2},{:.4},{:.2},{},{},{:.2},{:.2}",
            csv_escape_cell(&r.continent),
            r.card_count,
            r.avg_deck_points,
            r.avg_ehp,
            ehp_pt,
            r.avg_ehp,
            r.matches_played,
            r.wins,
            r.win_rate_pct,
            r.avg_turns,
        ));
    }
    lines.join("\n") + "\n"
}

fn write_export_file(
    path: impl AsRef<std::path::Path>,
    contents: String,
    kind_label: &str,
) -> Result<(), String> {
    if let Some(parent) = path.as_ref().parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating {kind_label} directory: {e}"))?;
        }
    }
    std::fs::write(path, contents).map_err(|e| format!("Failed writing {kind_label}: {e}"))
}

pub fn export_balance_scorecard_json(
    path: impl AsRef<std::path::Path>,
    sc: &BalanceScorecard,
) -> Result<(), String> {
    write_export_file(path, scorecard_to_json(sc), "scorecard JSON")
}

pub fn export_balance_scorecard_csv(
    path: impl AsRef<std::path::Path>,
    sc: &BalanceScorecard,
) -> Result<(), String> {
    write_export_file(path, scorecard_to_csv(sc), "scorecard CSV")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CombatClassMixRow {
    pub combat_class: String,
    pub total_copies: u32,
    pub total_points: u32,
    pub avg_ehp: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckAuditSummary {
    pub schema_version: String,
    pub engine_version: String,
    pub deck_name: String,
    pub origin: String,
    pub primary_biotype: String,
    pub secondary_biotype: String,
    pub is_pure_biotype: bool,
    pub is_legal: bool,
    pub total_cards: u16,
    pub points_used: u16,
    pub point_budget: u16,
    pub points_remaining: i32,
    pub max_actions_per_turn: u8,
    pub total_ehp: f32,
    pub mean_ehp_per_point: f32,
    pub bio_unit_ratio_pct: f32,
    pub violations: Vec<String>,
    pub combat_class_mix: Vec<CombatClassMixRow>,
}

/// Audits a `DeckList` against a compiled `RosterManifest`, computing legality,
/// logistics caps, total/efficiency EHP, and per-class composition mix.
pub fn audit_deck_list(roster: &RosterManifest, deck: &DeckList) -> DeckAuditSummary {
    let validation = deck.validate_against(roster);
    let lookup = roster.index_by_key();

    let mut class_acc: BTreeMap<String, (u32, u32, f32)> = BTreeMap::new();
    let mut total_ehp = 0.0_f32;
    let mut bio_unit_copies = 0_u32;
    let mut total_copies = 0_u32;

    for entry in &deck.entries {
        if entry.quantity == 0 {
            continue;
        }
        let qty = u32::from(entry.quantity);
        total_copies += qty;
        if let Some(&card) = lookup.get(entry.card_key.as_str()) {
            let ehp = f32::from(card.combat_ehp_tenths) * 0.1 * (qty as f32);
            let pts = u32::from(card.deck_points) * qty;
            total_ehp += ehp;
            if matches!(
                card.combat_class,
                CombatClass::Light | CombatClass::Medium | CombatClass::Heavy | CombatClass::Support | CombatClass::Medic
            ) {
                bio_unit_copies += qty;
            }
            let label = format!("{:?}", card.combat_class);
            let row = class_acc.entry(label).or_insert((0, 0, 0.0));
            row.0 += qty;
            row.1 += pts;
            row.2 += ehp;
        }
    }

    let combat_class_mix = class_acc
        .into_iter()
        .map(|(combat_class, (copies, pts, ehp_sum))| CombatClassMixRow {
            combat_class,
            total_copies: copies,
            total_points: pts,
            avg_ehp: if copies > 0 { ehp_sum / (copies as f32) } else { 0.0 },
        })
        .collect();

    let mean_ehp_per_point = if validation.points_used > 0 {
        total_ehp / f32::from(validation.points_used)
    } else {
        0.0
    };
    let bio_unit_ratio_pct = if total_copies > 0 {
        (bio_unit_copies as f32 * 100.0) / (total_copies as f32)
    } else {
        0.0
    };

    DeckAuditSummary {
        schema_version: "1.0".to_string(),
        engine_version: "3.4.1".to_string(),
        deck_name: deck.deck_name.clone(),
        origin: format!("{:?}", deck.faction),
        primary_biotype: format!("{:?}", deck.primary_faction),
        secondary_biotype: format!("{:?}", deck.secondary_faction),
        is_pure_biotype: deck.is_pure_biotype(),
        is_legal: validation.is_legal,
        total_cards: validation.total_cards,
        points_used: validation.points_used,
        point_budget: deck.point_budget,
        points_remaining: validation.points_remaining,
        max_actions_per_turn: validation.max_actions_per_turn,
        total_ehp,
        mean_ehp_per_point,
        bio_unit_ratio_pct,
        violations: validation.violations,
        combat_class_mix,
    }
}

pub fn deck_audit_to_json(audit: &DeckAuditSummary) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str("{\n");
    out.push_str(&format!(
        "  \"schema_version\": \"{}\",\n  \"engine_version\": \"{}\",\n  \"deck_name\": \"{}\",\n",
        json_escape_str(&audit.schema_version),
        json_escape_str(&audit.engine_version),
        json_escape_str(&audit.deck_name)
    ));
    out.push_str(&format!(
        "  \"origin\": \"{}\",\n  \"primary_biotype\": \"{}\",\n  \"secondary_biotype\": \"{}\",\n  \"is_pure_biotype\": {},\n  \"is_legal\": {},\n",
        json_escape_str(&audit.origin),
        json_escape_str(&audit.primary_biotype),
        json_escape_str(&audit.secondary_biotype),
        audit.is_pure_biotype,
        audit.is_legal
    ));
    out.push_str(&format!(
        "  \"total_cards\": {},\n  \"points_used\": {},\n  \"point_budget\": {},\n  \"points_remaining\": {},\n  \"max_actions_per_turn\": {},\n  \"total_ehp\": {:.2},\n  \"mean_ehp_per_point\": {:.4},\n  \"bio_unit_ratio_pct\": {:.2},\n",
        audit.total_cards,
        audit.points_used,
        audit.point_budget,
        audit.points_remaining,
        audit.max_actions_per_turn,
        audit.total_ehp,
        audit.mean_ehp_per_point,
        audit.bio_unit_ratio_pct
    ));
    out.push_str("  \"violations\": [");
    for (i, v) in audit.violations.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!("\"{}\"", json_escape_str(v)));
    }
    out.push_str("],\n  \"combat_class_mix\": [\n");
    for (i, r) in audit.combat_class_mix.iter().enumerate() {
        let comma = if i + 1 < audit.combat_class_mix.len() { "," } else { "" };
        out.push_str(&format!(
            "    {{\"combat_class\": \"{}\", \"total_copies\": {}, \"total_points\": {}, \"avg_ehp\": {:.2}}}{}\n",
            json_escape_str(&r.combat_class),
            r.total_copies,
            r.total_points,
            r.avg_ehp,
            comma
        ));
    }
    out.push_str("  ]\n}\n");
    out
}

pub fn deck_audit_to_csv(audit: &DeckAuditSummary) -> String {
    let mut lines = Vec::with_capacity(1 + audit.combat_class_mix.len());
    lines.push("deck_name,origin,primary_biotype,secondary_biotype,is_legal,points_used,max_actions_per_turn,combat_class,total_copies,total_points,avg_ehp".to_string());
    for r in &audit.combat_class_mix {
        lines.push(format!(
            "{},{},{},{},{},{},{},{},{},{},{:.2}",
            csv_escape_cell(&audit.deck_name),
            csv_escape_cell(&audit.origin),
            csv_escape_cell(&audit.primary_biotype),
            csv_escape_cell(&audit.secondary_biotype),
            audit.is_legal,
            audit.points_used,
            audit.max_actions_per_turn,
            csv_escape_cell(&r.combat_class),
            r.total_copies,
            r.total_points,
            r.avg_ehp
        ));
    }
    lines.join("\n") + "\n"
}

pub fn export_deck_audit_json(
    path: impl AsRef<std::path::Path>,
    audit: &DeckAuditSummary,
) -> Result<(), String> {
    write_export_file(path, deck_audit_to_json(audit), "deck audit JSON")
}

pub fn export_deck_audit_csv(
    path: impl AsRef<std::path::Path>,
    audit: &DeckAuditSummary,
) -> Result<(), String> {
    write_export_file(path, deck_audit_to_csv(audit), "deck audit CSV")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaArchetypeRow {
    pub rank: usize,
    pub origin: String,
    pub primary_biotype: String,
    pub secondary_biotype: String,
    pub is_pure_biotype: bool,
    pub is_legal: bool,
    pub total_cards: u16,
    pub points_used: u16,
    pub max_actions_per_turn: u8,
    pub total_ehp: f32,
    pub mean_ehp_per_point: f32,
    pub bio_unit_ratio_pct: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaArchetypeAudit {
    pub schema_version: String,
    pub engine_version: String,
    pub total_pairings: usize,
    pub legal_pairings: usize,
    pub pure_pairings: usize,
    pub hybrid_pairings: usize,
    pub mean_ehp_per_point_overall: f32,
    pub top_efficiency_label: String,
    pub top_total_ehp_label: String,
    pub archetypes: Vec<MetaArchetypeRow>,
}

/// Evaluates all `6` Continental × `45` Pure/Hybrid Bio-Type tournament pairings (`270` rosters)
/// for legality, 250-point utilization, action-cap logistics, and EHP-per-point efficiency.
pub fn audit_all_archetype_pairings(roster: &RosterManifest) -> MetaArchetypeAudit {
    let continents = [
        OriginAllegiance::Australia,
        OriginAllegiance::Africa,
        OriginAllegiance::Asia,
        OriginAllegiance::Europe,
        OriginAllegiance::NorthAmerica,
        OriginAllegiance::SouthAmerica,
    ];
    let biotypes = BioTypeCardDef::ALL;
    let mut rows: Vec<MetaArchetypeRow> = Vec::with_capacity(continents.len() * 45);
    let mut pure_count = 0usize;
    let mut hybrid_count = 0usize;

    for &orig in &continents {
        for (i, &prim) in biotypes.iter().enumerate() {
            for &sec in &biotypes[i..] {
                let deck = build_tournament_deck(roster, orig, prim, sec);
                let audit = audit_deck_list(roster, &deck);
                if audit.is_pure_biotype {
                    pure_count += 1;
                } else {
                    hybrid_count += 1;
                }
                rows.push(MetaArchetypeRow {
                    rank: 0,
                    origin: audit.origin,
                    primary_biotype: audit.primary_biotype,
                    secondary_biotype: audit.secondary_biotype,
                    is_pure_biotype: audit.is_pure_biotype,
                    is_legal: audit.is_legal,
                    total_cards: audit.total_cards,
                    points_used: audit.points_used,
                    max_actions_per_turn: audit.max_actions_per_turn,
                    total_ehp: audit.total_ehp,
                    mean_ehp_per_point: audit.mean_ehp_per_point,
                    bio_unit_ratio_pct: audit.bio_unit_ratio_pct,
                });
            }
        }
    }

    rows.sort_by(|a, b| {
        b.mean_ehp_per_point
            .total_cmp(&a.mean_ehp_per_point)
            .then_with(|| b.total_ehp.total_cmp(&a.total_ehp))
            .then_with(|| a.origin.cmp(&b.origin))
            .then_with(|| a.primary_biotype.cmp(&b.primary_biotype))
            .then_with(|| a.secondary_biotype.cmp(&b.secondary_biotype))
    });
    for (idx, row) in rows.iter_mut().enumerate() {
        row.rank = idx + 1;
    }

    let legal_pairings = rows.iter().filter(|r| r.is_legal).count();
    let mean_ehp_per_point_overall = if rows.is_empty() {
        0.0
    } else {
        rows.iter().map(|r| r.mean_ehp_per_point).sum::<f32>() / (rows.len() as f32)
    };
    let top_efficiency_label = rows
        .first()
        .map(|r| format!("{} / {}+{}", r.origin, r.primary_biotype, r.secondary_biotype))
        .unwrap_or_default();
    let top_total_ehp_label = rows
        .iter()
        .max_by(|a, b| a.total_ehp.total_cmp(&b.total_ehp))
        .map(|r| format!("{} / {}+{}", r.origin, r.primary_biotype, r.secondary_biotype))
        .unwrap_or_default();

    MetaArchetypeAudit {
        schema_version: "1.0".to_string(),
        engine_version: "3.4.1".to_string(),
        total_pairings: rows.len(),
        legal_pairings,
        pure_pairings: pure_count,
        hybrid_pairings: hybrid_count,
        mean_ehp_per_point_overall,
        top_efficiency_label,
        top_total_ehp_label,
        archetypes: rows,
    }
}

pub fn meta_audit_to_json(meta: &MetaArchetypeAudit) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("{\n");
    out.push_str(&format!(
        "  \"schema_version\": \"{}\",\n  \"engine_version\": \"{}\",\n",
        json_escape_str(&meta.schema_version),
        json_escape_str(&meta.engine_version)
    ));
    out.push_str(&format!(
        "  \"total_pairings\": {},\n  \"legal_pairings\": {},\n  \"pure_pairings\": {},\n  \"hybrid_pairings\": {},\n  \"mean_ehp_per_point_overall\": {:.4},\n",
        meta.total_pairings,
        meta.legal_pairings,
        meta.pure_pairings,
        meta.hybrid_pairings,
        meta.mean_ehp_per_point_overall
    ));
    out.push_str(&format!(
        "  \"top_efficiency_label\": \"{}\",\n  \"top_total_ehp_label\": \"{}\",\n",
        json_escape_str(&meta.top_efficiency_label),
        json_escape_str(&meta.top_total_ehp_label)
    ));
    out.push_str("  \"archetypes\": [\n");
    for (i, r) in meta.archetypes.iter().enumerate() {
        let comma = if i + 1 < meta.archetypes.len() { "," } else { "" };
        out.push_str(&format!(
            "    {{\"rank\": {}, \"origin\": \"{}\", \"primary_biotype\": \"{}\", \"secondary_biotype\": \"{}\", \"is_pure_biotype\": {}, \"is_legal\": {}, \"total_cards\": {}, \"points_used\": {}, \"max_actions_per_turn\": {}, \"total_ehp\": {:.2}, \"mean_ehp_per_point\": {:.4}, \"bio_unit_ratio_pct\": {:.2}}}{}\n",
            r.rank,
            json_escape_str(&r.origin),
            json_escape_str(&r.primary_biotype),
            json_escape_str(&r.secondary_biotype),
            r.is_pure_biotype,
            r.is_legal,
            r.total_cards,
            r.points_used,
            r.max_actions_per_turn,
            r.total_ehp,
            r.mean_ehp_per_point,
            r.bio_unit_ratio_pct,
            comma
        ));
    }
    out.push_str("  ]\n}\n");
    out
}

pub fn meta_audit_to_csv(meta: &MetaArchetypeAudit) -> String {
    let mut lines = Vec::with_capacity(1 + meta.archetypes.len());
    lines.push("rank,origin,primary_biotype,secondary_biotype,is_pure_biotype,is_legal,total_cards,points_used,max_actions_per_turn,total_ehp,mean_ehp_per_point,bio_unit_ratio_pct".to_string());
    for r in &meta.archetypes {
        lines.push(format!(
            "{},{},{},{},{},{},{},{},{},{:.2},{:.4},{:.2}",
            r.rank,
            csv_escape_cell(&r.origin),
            csv_escape_cell(&r.primary_biotype),
            csv_escape_cell(&r.secondary_biotype),
            r.is_pure_biotype,
            r.is_legal,
            r.total_cards,
            r.points_used,
            r.max_actions_per_turn,
            r.total_ehp,
            r.mean_ehp_per_point,
            r.bio_unit_ratio_pct
        ));
    }
    lines.join("\n") + "\n"
}

pub fn export_meta_audit_json(
    path: impl AsRef<std::path::Path>,
    meta: &MetaArchetypeAudit,
) -> Result<(), String> {
    write_export_file(path, meta_audit_to_json(meta), "meta audit JSON")
}

pub fn export_meta_audit_csv(
    path: impl AsRef<std::path::Path>,
    meta: &MetaArchetypeAudit,
) -> Result<(), String> {
    write_export_file(path, meta_audit_to_csv(meta), "meta audit CSV")
}

/// Per-game telemetry row for a deterministic multi-seed head-to-head series.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeadToHeadGameRow {
    pub game_index: usize,
    pub seed: u64,
    pub seats_swapped: bool,
    pub deck_a_team: u8,
    pub deck_b_team: u8,
    pub winner_label: String,
    pub turns_played: u32,
    pub win_reason: String,
    pub final_state_hash: String,
}

/// Statistical summary of a deterministic multi-seed head-to-head matchup series
/// with optional P1/P2 seat swapping and Wilson 95% confidence interval for Deck A win rate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeadToHeadSeriesReport {
    pub engine_version: String,
    pub ai_difficulty: String,
    pub scenario_title: String,
    pub deck_a_label: String,
    pub deck_b_label: String,
    pub swap_seats: bool,
    pub total_games: usize,
    pub deck_a_wins: usize,
    pub deck_b_wins: usize,
    pub draws: usize,
    pub deck_a_win_rate_pct: f64,
    pub deck_a_wilson_ci95_lo_pct: f64,
    pub deck_a_wilson_ci95_hi_pct: f64,
    pub mean_turns: f64,
    pub median_turns: f64,
    pub games: Vec<HeadToHeadGameRow>,
}

fn wilson_ci95_pct(successes: usize, trials: usize) -> (f64, f64) {
    if trials == 0 {
        return (0.0, 0.0);
    }
    let z = 1.959_963_984_540_054_f64;
    let z2 = z * z;
    let n = trials as f64;
    let p = (successes as f64) / n;
    let denom = 1.0 + z2 / n;
    let center = (p + z2 / (2.0 * n)) / denom;
    let half = (z / denom) * ((p * (1.0 - p) + z2 / (4.0 * n)) / n).sqrt();
    (
        ((center - half).clamp(0.0, 1.0)) * 100.0,
        ((center + half).clamp(0.0, 1.0)) * 100.0,
    )
}

/// Runs `num_games` deterministic matches between `deck_a` and `deck_b` (alternating P1/P2 seats
/// when `swap_seats` is true so first-player advantage cancels out).
#[allow(clippy::too_many_arguments)]
pub fn run_head_to_head_series(
    roster: &RosterManifest,
    deck_a: &DeckList,
    deck_b: &DeckList,
    scenario: ScenarioId,
    base_seed: u64,
    num_games: usize,
    swap_seats: bool,
    difficulty: AiDifficulty,
    max_rounds: u32,
) -> HeadToHeadSeriesReport {
    let total_games = num_games.max(1);
    let mut rng = SplitMix64::new(base_seed);
    let mut games = Vec::with_capacity(total_games);
    let mut deck_a_wins = 0usize;
    let mut deck_b_wins = 0usize;
    let mut draws = 0usize;
    let mut turns_vec: Vec<u32> = Vec::with_capacity(total_games);

    for idx in 0..total_games {
        let seed = rng.next_u64();
        let swapped = swap_seats && (idx % 2 == 1);
        let (p1_deck, p2_deck, a_team, b_team) = if swapped {
            (deck_b.clone(), deck_a.clone(), 2u8, 1u8)
        } else {
            (deck_a.clone(), deck_b.clone(), 1u8, 2u8)
        };

        let m = play_headless_match_to_end(
            roster,
            p1_deck,
            p2_deck,
            scenario,
            seed,
            difficulty,
            max_rounds,
            false,
        );
        let winner_label = match m.winner_team {
            Some(t) if t == a_team => {
                deck_a_wins += 1;
                String::from("DeckA")
            }
            Some(t) if t == b_team => {
                deck_b_wins += 1;
                String::from("DeckB")
            }
            _ => {
                draws += 1;
                String::from("Draw")
            }
        };
        turns_vec.push(m.turn_number);
        games.push(HeadToHeadGameRow {
            game_index: idx + 1,
            seed,
            seats_swapped: swapped,
            deck_a_team: a_team,
            deck_b_team: b_team,
            winner_label,
            turns_played: m.turn_number,
            win_reason: m.win_reason.clone(),
            final_state_hash: format!("0x{:016X}", m.compute_state_hash()),
        });
    }

    let mean_turns = if turns_vec.is_empty() {
        0.0
    } else {
        turns_vec.iter().map(|&t| f64::from(t)).sum::<f64>() / (turns_vec.len() as f64)
    };
    turns_vec.sort_unstable();
    let median_turns = if turns_vec.is_empty() {
        0.0
    } else if turns_vec.len() % 2 == 1 {
        f64::from(turns_vec[turns_vec.len() / 2])
    } else {
        let mid = turns_vec.len() / 2;
        0.5 * (f64::from(turns_vec[mid - 1]) + f64::from(turns_vec[mid]))
    };

    let decisive = deck_a_wins + deck_b_wins;
    let deck_a_win_rate_pct = if decisive > 0 {
        (deck_a_wins as f64) * 100.0 / (decisive as f64)
    } else {
        0.0
    };
    let (ci_lo, ci_hi) = wilson_ci95_pct(deck_a_wins, decisive);

    HeadToHeadSeriesReport {
        engine_version: String::from(env!("CARGO_PKG_VERSION")),
        ai_difficulty: String::from(difficulty.label()),
        scenario_title: String::from(scenario.title()),
        deck_a_label: deck_a.deck_name.clone(),
        deck_b_label: deck_b.deck_name.clone(),
        swap_seats,
        total_games,
        deck_a_wins,
        deck_b_wins,
        draws,
        deck_a_win_rate_pct,
        deck_a_wilson_ci95_lo_pct: ci_lo,
        deck_a_wilson_ci95_hi_pct: ci_hi,
        mean_turns,
        median_turns,
        games,
    }
}

pub fn head_to_head_to_json(report: &HeadToHeadSeriesReport) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("{\n");
    out.push_str(&format!(
        "  \"engine_version\": \"{}\",\n",
        json_escape_str(&report.engine_version)
    ));
    out.push_str(&format!(
        "  \"ai_difficulty\": \"{}\",\n",
        json_escape_str(&report.ai_difficulty)
    ));
    out.push_str(&format!(
        "  \"scenario_title\": \"{}\",\n",
        json_escape_str(&report.scenario_title)
    ));
    out.push_str(&format!(
        "  \"deck_a_label\": \"{}\",\n",
        json_escape_str(&report.deck_a_label)
    ));
    out.push_str(&format!(
        "  \"deck_b_label\": \"{}\",\n",
        json_escape_str(&report.deck_b_label)
    ));
    out.push_str(&format!("  \"swap_seats\": {},\n", report.swap_seats));
    out.push_str(&format!("  \"total_games\": {},\n", report.total_games));
    out.push_str(&format!("  \"deck_a_wins\": {},\n", report.deck_a_wins));
    out.push_str(&format!("  \"deck_b_wins\": {},\n", report.deck_b_wins));
    out.push_str(&format!("  \"draws\": {},\n", report.draws));
    out.push_str(&format!(
        "  \"deck_a_win_rate_pct\": {:.2},\n",
        report.deck_a_win_rate_pct
    ));
    out.push_str(&format!(
        "  \"deck_a_wilson_ci95_lo_pct\": {:.2},\n",
        report.deck_a_wilson_ci95_lo_pct
    ));
    out.push_str(&format!(
        "  \"deck_a_wilson_ci95_hi_pct\": {:.2},\n",
        report.deck_a_wilson_ci95_hi_pct
    ));
    out.push_str(&format!("  \"mean_turns\": {:.2},\n", report.mean_turns));
    out.push_str(&format!(
        "  \"median_turns\": {:.2},\n",
        report.median_turns
    ));
    out.push_str("  \"games\": [\n");
    for (idx, g) in report.games.iter().enumerate() {
        let comma = if idx + 1 < report.games.len() { "," } else { "" };
        out.push_str(&format!(
            "    {{\"game_index\": {}, \"seed\": {}, \"seats_swapped\": {}, \"deck_a_team\": {}, \"deck_b_team\": {}, \"winner\": \"{}\", \"turns_played\": {}, \"win_reason\": \"{}\", \"final_state_hash\": \"{}\"}}{}\n",
            g.game_index,
            g.seed,
            g.seats_swapped,
            g.deck_a_team,
            g.deck_b_team,
            json_escape_str(&g.winner_label),
            g.turns_played,
            json_escape_str(&g.win_reason),
            json_escape_str(&g.final_state_hash),
            comma
        ));
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

pub fn head_to_head_to_csv(report: &HeadToHeadSeriesReport) -> String {
    let mut lines = Vec::with_capacity(report.games.len() + 1);
    lines.push(String::from(
        "game_index,seed,seats_swapped,deck_a_team,deck_b_team,winner,turns_played,final_state_hash",
    ));
    for g in &report.games {
        lines.push(format!(
            "{},{},{},{},{},{},{},{}",
            g.game_index,
            g.seed,
            g.seats_swapped,
            g.deck_a_team,
            g.deck_b_team,
            g.winner_label,
            g.turns_played,
            g.final_state_hash
        ));
    }
    lines.join("\n") + "\n"
}

pub fn export_head_to_head_json(
    path: impl AsRef<std::path::Path>,
    report: &HeadToHeadSeriesReport,
) -> Result<(), String> {
    write_export_file(path, head_to_head_to_json(report), "head-to-head JSON")
}

pub fn export_head_to_head_csv(
    path: impl AsRef<std::path::Path>,
    report: &HeadToHeadSeriesReport,
) -> Result<(), String> {
    write_export_file(path, head_to_head_to_csv(report), "head-to-head CSV")
}

/// Scenario-scoped wrapper around `wf_core::BattlefieldTopologyAudit` for CLI/GUI reporting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioTopologyReport {
    pub engine_version: String,
    pub scenario_id: u8,
    pub title: String,
    pub seed: u64,
    pub symmetry_mode: String,
    pub audit: wf_core::BattlefieldTopologyAudit,
}

/// Runs a deterministic battlefield topology & fairness audit on a `GeneratedScenario`.
pub fn audit_scenario_topology(sc: &wf_core::GeneratedScenario) -> ScenarioTopologyReport {
    let (def_p1, def_p2) = wf_core::mapgen::default_base_anchors(sc.map.radius, sc.symmetry);
    let p1 = sc
        .placements
        .iter()
        .find(|p| p.team_id == 1 && p.card_key.contains("Command Center"))
        .map(|p| hexx::Hex::new(p.q, p.r))
        .unwrap_or(def_p1);
    let p2 = sc
        .placements
        .iter()
        .find(|p| p.team_id == 2 && p.card_key.contains("Command Center"))
        .map(|p| hexx::Hex::new(p.q, p.r))
        .unwrap_or(def_p2);

    let audit = wf_core::audit_battlefield_topology(&sc.map, p1, p2);
    ScenarioTopologyReport {
        engine_version: String::from(env!("CARGO_PKG_VERSION")),
        scenario_id: sc.scenario_id as u8,
        title: sc.title.clone(),
        seed: sc.seed,
        symmetry_mode: format!("{:?}", sc.symmetry),
        audit,
    }
}

pub fn topology_audit_to_json(reports: &[ScenarioTopologyReport]) -> String {
    let opt_u32 = |v: Option<u32>| match v {
        Some(n) => n.to_string(),
        None => String::from("null"),
    };
    let mut out = String::with_capacity(2048);
    out.push_str("{\n");
    out.push_str(&format!(
        "  \"engine_version\": \"{}\",\n",
        json_escape_str(env!("CARGO_PKG_VERSION"))
    ));
    out.push_str(&format!("  \"scenario_count\": {},\n", reports.len()));
    out.push_str("  \"scenarios\": [\n");
    for (idx, r) in reports.iter().enumerate() {
        let a = &r.audit;
        let comma = if idx + 1 < reports.len() { "," } else { "" };
        out.push_str(&format!(
            "    {{\"scenario_id\": {}, \"title\": \"{}\", \"seed\": \"0x{:08X}\", \"symmetry_mode\": \"{}\", \"total_tiles\": {}, \"radius\": {}, \"axial_hq_distance\": {}, \"terrestrial_shortest_path\": {}, \"semi_aquatic_shortest_path\": {}, \"aerial_shortest_path\": {}, \"terrestrial_reachable_tiles\": {}, \"terrestrial_corridor_chokepoints\": {}, \"rotational_180_symmetry_pct\": {:.2}, \"axial_mirror_symmetry_pct\": {:.2}, \"cover_tile_pct\": {:.2}, \"water_tile_pct\": {:.2}, \"hazard_tile_pct\": {:.2}, \"impassable_ground_pct\": {:.2}, \"cliff_edge_count\": {}, \"objective_tile_count\": {}, \"tournament_ready\": {}}}{}\n",
            r.scenario_id,
            json_escape_str(&r.title),
            r.seed,
            json_escape_str(&r.symmetry_mode),
            a.total_tiles,
            a.radius,
            a.axial_hq_distance,
            opt_u32(a.terrestrial_shortest_path),
            opt_u32(a.semi_aquatic_shortest_path),
            opt_u32(a.aerial_shortest_path),
            a.terrestrial_reachable_tiles,
            a.terrestrial_corridor_chokepoints,
            a.rotational_180_symmetry_pct,
            a.axial_mirror_symmetry_pct,
            a.cover_tile_pct,
            a.water_tile_pct,
            a.hazard_tile_pct,
            a.impassable_ground_pct,
            a.cliff_edge_count,
            a.objective_tile_count,
            a.tournament_ready,
            comma
        ));
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

pub fn topology_audit_to_csv(reports: &[ScenarioTopologyReport]) -> String {
    let opt_u32 = |v: Option<u32>| match v {
        Some(n) => n.to_string(),
        None => String::from("NA"),
    };
    let mut lines = vec![String::from(
        "scenario_id,title,seed,symmetry_mode,total_tiles,radius,axial_hq_distance,terrestrial_shortest_path,semi_aquatic_shortest_path,aerial_shortest_path,terrestrial_reachable_tiles,terrestrial_corridor_chokepoints,rotational_180_symmetry_pct,axial_mirror_symmetry_pct,cover_tile_pct,water_tile_pct,hazard_tile_pct,impassable_ground_pct,cliff_edge_count,objective_tile_count,tournament_ready",
    )];
    for r in reports {
        let a = &r.audit;
        let clean_title = r.title.replace(',', ";");
        lines.push(format!(
            "{},{},0x{:08X},{},{},{},{},{},{},{},{},{},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{},{},{}",
            r.scenario_id,
            clean_title,
            r.seed,
            r.symmetry_mode,
            a.total_tiles,
            a.radius,
            a.axial_hq_distance,
            opt_u32(a.terrestrial_shortest_path),
            opt_u32(a.semi_aquatic_shortest_path),
            opt_u32(a.aerial_shortest_path),
            a.terrestrial_reachable_tiles,
            a.terrestrial_corridor_chokepoints,
            a.rotational_180_symmetry_pct,
            a.axial_mirror_symmetry_pct,
            a.cover_tile_pct,
            a.water_tile_pct,
            a.hazard_tile_pct,
            a.impassable_ground_pct,
            a.cliff_edge_count,
            a.objective_tile_count,
            a.tournament_ready
        ));
    }
    lines.join("\n") + "\n"
}

pub fn export_topology_audit_json(
    path: impl AsRef<std::path::Path>,
    reports: &[ScenarioTopologyReport],
) -> Result<(), String> {
    write_export_file(path, topology_audit_to_json(reports), "topology audit JSON")
}

pub fn export_topology_audit_csv(
    path: impl AsRef<std::path::Path>,
    reports: &[ScenarioTopologyReport],
) -> Result<(), String> {
    write_export_file(path, topology_audit_to_csv(reports), "topology audit CSV")
}

/// Exact analytical 36-outcome pairwise combat comparison between one P1 unit and one P2 unit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitMatchupRow {
    pub p1_card_key: String,
    pub p1_unit_name: String,
    pub p1_cost: u16,
    pub p2_card_key: String,
    pub p2_unit_name: String,
    pub p2_cost: u16,
    pub p1_attack_mode: String,
    pub p1_hit_prob: f64,
    pub p1_expected_total_dmg: f64,
    pub p1_kill_prob: f64,
    pub p1_expected_ttk: f64,
    pub p2_attack_mode: String,
    pub p2_hit_prob: f64,
    pub p2_expected_total_dmg: f64,
    pub p2_kill_prob: f64,
    pub p2_expected_ttk: f64,
    pub p1_exchange_ratio: f64,
    pub p1_favorable: bool,
}

/// Complete pairwise analytical matchup & counter-efficiency matrix between two decks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckMatchupAudit {
    pub schema_version: String,
    pub engine_version: String,
    pub p1_deck_name: String,
    pub p2_deck_name: String,
    pub p1_combat_units: usize,
    pub p2_combat_units: usize,
    pub total_pairings: usize,
    pub p1_favorable_pairs: usize,
    pub p2_favorable_pairs: usize,
    pub even_pairs: usize,
    pub p1_favorable_pct: f64,
    pub mean_p1_expected_dmg: f64,
    pub mean_p2_expected_dmg: f64,
    pub mean_p1_exchange_ratio: f64,
    pub top_p1_counter: String,
    pub top_p2_threat: String,
    pub pairs: Vec<UnitMatchupRow>,
}

fn evaluate_card_attack(
    attacker: &UnitCardDef,
    defender: &UnitCardDef,
) -> (&'static str, CombatDistributionSummary) {
    let base_eval = |is_melee: bool, hex_distance: u8| {
        compute_exact_combat_distribution(CombatEvalParams {
            attacker_str_hp: attacker.strength_hp,
            defender_str_hp: defender.strength_hp,
            defender_armor: defender.armor.saturating_add(defender.shield),
            defender_effective_evade: defender.evade,
            defender_target_locked: false,
            defender_fortified_stacks: 0,
            defender_burrowed: false,
            ctx: CombatContext {
                hex_distance,
                is_melee,
                attacker_can_fly: attacker.can_fly,
                attacker_stealth_ambush: false,
                attacker_adjacent_commander: false,
                attacker_pack_tactics_bonus: false,
                defender_in_rough_cover: false,
            },
        })
    };

    let ranged_opt = if attacker.ranged_distance > 0 {
        let dist = attacker.ranged_distance.min(2).max(1);
        Some(base_eval(false, dist))
    } else {
        None
    };
    let melee_opt = if attacker.melee_range > 0 {
        Some(base_eval(true, 1))
    } else {
        None
    };

    match (ranged_opt, melee_opt) {
        (Some(r), Some(m)) => {
            if r.expected_total_damage + 1e-9 >= m.expected_total_damage {
                ("Ranged", r)
            } else {
                ("Melee", m)
            }
        }
        (Some(r), None) => ("Ranged", r),
        (None, Some(m)) => ("Melee", m),
        (None, None) => (
            "None",
            CombatDistributionSummary {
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
            },
        ),
    }
}

fn collect_unique_combat_cards<'a>(
    roster: &'a RosterManifest,
    deck: &DeckList,
) -> Vec<&'a UnitCardDef> {
    let lookup: BTreeMap<&str, &UnitCardDef> = roster
        .units
        .iter()
        .map(|u| (u.card_key.as_str(), u))
        .collect();
    let mut by_key: BTreeMap<&str, &UnitCardDef> = BTreeMap::new();
    for entry in &deck.entries {
        if entry.quantity == 0 {
            continue;
        }
        if let Some(&card) = lookup.get(entry.card_key.as_str()) {
            if !card.combat_class.is_building()
                && (card.ranged_distance > 0 || card.melee_range > 0)
                && card.strength_hp > 0
            {
                by_key.insert(card.card_key.as_str(), card);
            }
        }
    }
    by_key.into_values().collect()
}

/// Computes the exact 36-outcome analytical pairwise combat matchup & cost-adjusted exchange
/// efficiency matrix between all unique combat units in `p1_deck` and `p2_deck`.
pub fn audit_deck_matchup(
    roster: &RosterManifest,
    p1_deck: &DeckList,
    p2_deck: &DeckList,
) -> DeckMatchupAudit {
    let p1_units = collect_unique_combat_cards(roster, p1_deck);
    let p2_units = collect_unique_combat_cards(roster, p2_deck);
    let mut pairs: Vec<UnitMatchupRow> = Vec::with_capacity(p1_units.len() * p2_units.len());

    let mut p1_unit_ratio_sums: BTreeMap<String, (f64, usize)> = BTreeMap::new();
    let mut p2_unit_ratio_sums: BTreeMap<String, (f64, usize)> = BTreeMap::new();

    for &u1 in &p1_units {
        for &u2 in &p2_units {
            let (m1, d1) = evaluate_card_attack(u1, u2);
            let (m2, d2) = evaluate_card_attack(u2, u1);

            let u1_ehp = f64::from(u1.strength_hp) + f64::from(u1.armor) + f64::from(u1.shield);
            let u2_ehp = f64::from(u2.strength_hp) + f64::from(u2.armor) + f64::from(u2.shield);
            let p1_ttk = if d1.expected_total_damage > 1e-6 {
                u2_ehp / d1.expected_total_damage
            } else {
                99.0
            };
            let p2_ttk = if d2.expected_total_damage > 1e-6 {
                u1_ehp / d2.expected_total_damage
            } else {
                99.0
            };

            let p1_dpp = d1.expected_total_damage / f64::from(u1.deck_points.max(1));
            let p2_dpp = d2.expected_total_damage / f64::from(u2.deck_points.max(1));
            let ratio = if p2_dpp > 1e-9 {
                (p1_dpp / p2_dpp).clamp(0.05, 20.0)
            } else if p1_dpp > 1e-9 {
                20.0
            } else {
                1.0
            };

            let e1 = p1_unit_ratio_sums
                .entry(u1.unit_name.clone())
                .or_insert((0.0, 0));
            e1.0 += ratio;
            e1.1 += 1;

            let e2 = p2_unit_ratio_sums
                .entry(u2.unit_name.clone())
                .or_insert((0.0, 0));
            e2.0 += ratio;
            e2.1 += 1;

            pairs.push(UnitMatchupRow {
                p1_card_key: u1.card_key.clone(),
                p1_unit_name: u1.unit_name.clone(),
                p1_cost: u1.deck_points,
                p2_card_key: u2.card_key.clone(),
                p2_unit_name: u2.unit_name.clone(),
                p2_cost: u2.deck_points,
                p1_attack_mode: m1.to_string(),
                p1_hit_prob: d1.hit_probability,
                p1_expected_total_dmg: d1.expected_total_damage,
                p1_kill_prob: d1.kill_probability,
                p1_expected_ttk: p1_ttk,
                p2_attack_mode: m2.to_string(),
                p2_hit_prob: d2.hit_probability,
                p2_expected_total_dmg: d2.expected_total_damage,
                p2_kill_prob: d2.kill_probability,
                p2_expected_ttk: p2_ttk,
                p1_exchange_ratio: ratio,
                p1_favorable: ratio > 1.0001,
            });
        }
    }

    pairs.sort_by(|a, b| {
        b.p1_exchange_ratio
            .total_cmp(&a.p1_exchange_ratio)
            .then_with(|| a.p1_card_key.cmp(&b.p1_card_key))
            .then_with(|| a.p2_card_key.cmp(&b.p2_card_key))
    });

    let total_pairings = pairs.len();
    let mut p1_favorable_pairs = 0usize;
    let mut p2_favorable_pairs = 0usize;
    let mut even_pairs = 0usize;
    let mut sum_p1_dmg = 0.0_f64;
    let mut sum_p2_dmg = 0.0_f64;
    let mut sum_ratio = 0.0_f64;

    for row in &pairs {
        if row.p1_exchange_ratio > 1.0001 {
            p1_favorable_pairs += 1;
        } else if row.p1_exchange_ratio < 0.9999 {
            p2_favorable_pairs += 1;
        } else {
            even_pairs += 1;
        }
        sum_p1_dmg += row.p1_expected_total_dmg;
        sum_p2_dmg += row.p2_expected_total_dmg;
        sum_ratio += row.p1_exchange_ratio;
    }

    let denom = total_pairings.max(1) as f64;
    let p1_favorable_pct = if total_pairings == 0 {
        0.0
    } else {
        (p1_favorable_pairs as f64) * 100.0 / denom
    };
    let mean_p1_expected_dmg = sum_p1_dmg / denom;
    let mean_p2_expected_dmg = sum_p2_dmg / denom;
    let mean_p1_exchange_ratio = if total_pairings == 0 {
        1.0
    } else {
        sum_ratio / denom
    };

    let top_p1_counter = p1_unit_ratio_sums
        .into_iter()
        .max_by(|(_, (s1, c1)), (_, (s2, c2))| {
            let m1 = s1 / (*c1).max(1) as f64;
            let m2 = s2 / (*c2).max(1) as f64;
            m1.total_cmp(&m2)
        })
        .map(|(name, (s, c))| format!("{name} ({:.2}x)", s / c.max(1) as f64))
        .unwrap_or_default();

    let top_p2_threat = p2_unit_ratio_sums
        .into_iter()
        .min_by(|(_, (s1, c1)), (_, (s2, c2))| {
            let m1 = s1 / (*c1).max(1) as f64;
            let m2 = s2 / (*c2).max(1) as f64;
            m1.total_cmp(&m2)
        })
        .map(|(name, (s, c))| format!("{name} ({:.2}x P1)", s / c.max(1) as f64))
        .unwrap_or_default();

    DeckMatchupAudit {
        schema_version: "1.0".to_string(),
        engine_version: "3.4.1".to_string(),
        p1_deck_name: p1_deck.deck_name.clone(),
        p2_deck_name: p2_deck.deck_name.clone(),
        p1_combat_units: p1_units.len(),
        p2_combat_units: p2_units.len(),
        total_pairings,
        p1_favorable_pairs,
        p2_favorable_pairs,
        even_pairs,
        p1_favorable_pct,
        mean_p1_expected_dmg,
        mean_p2_expected_dmg,
        mean_p1_exchange_ratio,
        top_p1_counter,
        top_p2_threat,
        pairs,
    }
}

pub fn matchup_audit_to_json(audit: &DeckMatchupAudit) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("{\n");
    out.push_str(&format!(
        "  \"schema_version\": \"{}\",\n  \"engine_version\": \"{}\",\n  \"p1_deck_name\": \"{}\",\n  \"p2_deck_name\": \"{}\",\n",
        json_escape_str(&audit.schema_version),
        json_escape_str(&audit.engine_version),
        json_escape_str(&audit.p1_deck_name),
        json_escape_str(&audit.p2_deck_name)
    ));
    out.push_str(&format!(
        "  \"p1_combat_units\": {},\n  \"p2_combat_units\": {},\n  \"total_pairings\": {},\n  \"p1_favorable_pairs\": {},\n  \"p2_favorable_pairs\": {},\n  \"even_pairs\": {},\n  \"p1_favorable_pct\": {:.2},\n",
        audit.p1_combat_units,
        audit.p2_combat_units,
        audit.total_pairings,
        audit.p1_favorable_pairs,
        audit.p2_favorable_pairs,
        audit.even_pairs,
        audit.p1_favorable_pct
    ));
    out.push_str(&format!(
        "  \"mean_p1_expected_dmg\": {:.4},\n  \"mean_p2_expected_dmg\": {:.4},\n  \"mean_p1_exchange_ratio\": {:.4},\n  \"top_p1_counter\": \"{}\",\n  \"top_p2_threat\": \"{}\",\n",
        audit.mean_p1_expected_dmg,
        audit.mean_p2_expected_dmg,
        audit.mean_p1_exchange_ratio,
        json_escape_str(&audit.top_p1_counter),
        json_escape_str(&audit.top_p2_threat)
    ));
    out.push_str("  \"pairs\": [\n");
    for (i, r) in audit.pairs.iter().enumerate() {
        let comma = if i + 1 < audit.pairs.len() { "," } else { "" };
        out.push_str(&format!(
            "    {{\"p1_card_key\": \"{}\", \"p1_unit_name\": \"{}\", \"p1_cost\": {}, \"p2_card_key\": \"{}\", \"p2_unit_name\": \"{}\", \"p2_cost\": {}, \"p1_attack_mode\": \"{}\", \"p1_hit_prob\": {:.4}, \"p1_expected_total_dmg\": {:.4}, \"p1_kill_prob\": {:.4}, \"p1_expected_ttk\": {:.3}, \"p2_attack_mode\": \"{}\", \"p2_hit_prob\": {:.4}, \"p2_expected_total_dmg\": {:.4}, \"p2_kill_prob\": {:.4}, \"p2_expected_ttk\": {:.3}, \"p1_exchange_ratio\": {:.4}, \"p1_favorable\": {}}}{}\n",
            json_escape_str(&r.p1_card_key),
            json_escape_str(&r.p1_unit_name),
            r.p1_cost,
            json_escape_str(&r.p2_card_key),
            json_escape_str(&r.p2_unit_name),
            r.p2_cost,
            json_escape_str(&r.p1_attack_mode),
            r.p1_hit_prob,
            r.p1_expected_total_dmg,
            r.p1_kill_prob,
            r.p1_expected_ttk,
            json_escape_str(&r.p2_attack_mode),
            r.p2_hit_prob,
            r.p2_expected_total_dmg,
            r.p2_kill_prob,
            r.p2_expected_ttk,
            r.p1_exchange_ratio,
            r.p1_favorable,
            comma
        ));
    }
    out.push_str("  ]\n}\n");
    out
}

pub fn matchup_audit_to_csv(audit: &DeckMatchupAudit) -> String {
    let mut lines = Vec::with_capacity(1 + audit.pairs.len());
    lines.push("p1_card_key,p1_unit_name,p1_cost,p2_card_key,p2_unit_name,p2_cost,p1_attack_mode,p1_hit_prob,p1_expected_total_dmg,p1_kill_prob,p1_expected_ttk,p2_attack_mode,p2_hit_prob,p2_expected_total_dmg,p2_kill_prob,p2_expected_ttk,p1_exchange_ratio,p1_favorable".to_string());
    for r in &audit.pairs {
        lines.push(format!(
            "{},{},{},{},{},{},{},{:.4},{:.4},{:.4},{:.3},{},{:.4},{:.4},{:.4},{:.3},{:.4},{}",
            csv_escape_cell(&r.p1_card_key),
            csv_escape_cell(&r.p1_unit_name),
            r.p1_cost,
            csv_escape_cell(&r.p2_card_key),
            csv_escape_cell(&r.p2_unit_name),
            r.p2_cost,
            csv_escape_cell(&r.p1_attack_mode),
            r.p1_hit_prob,
            r.p1_expected_total_dmg,
            r.p1_kill_prob,
            r.p1_expected_ttk,
            csv_escape_cell(&r.p2_attack_mode),
            r.p2_hit_prob,
            r.p2_expected_total_dmg,
            r.p2_kill_prob,
            r.p2_expected_ttk,
            r.p1_exchange_ratio,
            r.p1_favorable
        ));
    }
    lines.join("\n") + "\n"
}

pub fn export_matchup_audit_json(
    path: impl AsRef<std::path::Path>,
    audit: &DeckMatchupAudit,
) -> Result<(), String> {
    write_export_file(path, matchup_audit_to_json(audit), "matchup audit JSON")
}

pub fn export_matchup_audit_csv(
    path: impl AsRef<std::path::Path>,
    audit: &DeckMatchupAudit,
) -> Result<(), String> {
    write_export_file(path, matchup_audit_to_csv(audit), "matchup audit CSV")
}

/// Per-team action-economy and combat-tempo breakdown across a replayed match.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TeamActionEconomy {
    pub team_id: u8,
    pub deck_name: String,
    pub deploys: usize,
    pub moves: usize,
    pub attacks: usize,
    pub heals: usize,
    pub command_abilities: usize,
    pub primal_surges: usize,
    pub rests: usize,
    pub end_turns: usize,
    pub total_non_end_actions: usize,
    pub actions_per_turn: f64,
    pub combat_tempo_attacks_per_turn: f64,
}

/// Turn-level board strength, logistics coverage, and control-node readiness row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnLogisticsRow {
    pub turn_number: u32,
    pub active_team: u8,
    pub p1_total_str: u16,
    pub p2_total_str: u16,
    pub str_advantage_p1: i32,
    pub p1_units: usize,
    pub p2_units: usize,
    pub p1_munitions: u16,
    pub p2_munitions: u16,
    pub p1_supply_coverage_pct: f64,
    pub p2_supply_coverage_pct: f64,
    pub p1_node_coverage_pct: f64,
    pub p2_node_coverage_pct: f64,
    pub p1_control_nodes: usize,
    pub p2_control_nodes: usize,
    pub p1_obj: u16,
    pub p2_obj: u16,
    pub state_hash: u64,
}

/// Complete deterministic Replay Telemetry, Action-Economy & Logistics Tempo Audit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayTempoLogisticsAudit {
    pub schema_version: String,
    pub engine_version: String,
    pub scenario_id: u8,
    pub scenario_title: String,
    pub seed: u64,
    pub total_steps: usize,
    pub total_turns: u32,
    pub winner_team: Option<u8>,
    pub win_reason: String,
    pub initial_state_hash: u64,
    pub final_state_hash: u64,
    pub hash_chain_verified: bool,
    pub p1_economy: TeamActionEconomy,
    pub p2_economy: TeamActionEconomy,
    pub p1_mean_supply_pct: f64,
    pub p2_mean_supply_pct: f64,
    pub p1_mean_node_pct: f64,
    pub p2_mean_node_pct: f64,
    pub p1_supply_cutout_turns: usize,
    pub p2_supply_cutout_turns: usize,
    pub p1_peak_munitions: u16,
    pub p2_peak_munitions: u16,
    pub p1_mean_str_advantage: f64,
    pub p1_max_str_lead: i32,
    pub p2_max_str_lead: i32,
    pub lead_changes: usize,
    pub peak_swing_turn: u32,
    pub peak_swing_delta_str: i32,
    pub turn_rows: Vec<TurnLogisticsRow>,
}

fn sample_match_logistics_row(sim: &HeadlessMatch) -> TurnLogisticsRow {
    let board_refs: Vec<(PlayerOwner, HexPos, &BoardUnit)> = sim
        .entities
        .iter()
        .filter(|e| e.unit.current_str_hp > 0)
        .map(|e| (PlayerOwner(e.team_id), HexPos(e.hex), &e.unit))
        .collect();

    let p1_sup_hexes = compute_home_supply_coverage(1, &board_refs);
    let p2_sup_hexes = compute_home_supply_coverage(2, &board_refs);

    let mut p1_str: u16 = 0;
    let mut p2_str: u16 = 0;
    let mut p1_units: usize = 0;
    let mut p2_units: usize = 0;
    let mut p1_mobile: usize = 0;
    let mut p2_mobile: usize = 0;
    let mut p1_in_sup: usize = 0;
    let mut p2_in_sup: usize = 0;
    let mut p1_in_node: usize = 0;
    let mut p2_in_node: usize = 0;
    let mut p1_nodes: usize = 0;
    let mut p2_nodes: usize = 0;

    for e in sim.entities.iter().filter(|e| e.unit.current_str_hp > 0) {
        let is_bldg = e.card.combat_class.is_building();
        let is_ctrl = e.unit.combat_class == CombatClass::ControlNode;
        if e.team_id == 1 {
            p1_str = p1_str.saturating_add(u16::from(e.unit.current_str_hp));
            p1_units += 1;
            if is_ctrl {
                p1_nodes += 1;
            }
            if !is_bldg {
                p1_mobile += 1;
                if p1_sup_hexes.contains(&e.hex) {
                    p1_in_sup += 1;
                }
                if is_within_control_node(1, e.unit.node_leash_range, e.hex, &board_refs) {
                    p1_in_node += 1;
                }
            }
        } else if e.team_id == 2 {
            p2_str = p2_str.saturating_add(u16::from(e.unit.current_str_hp));
            p2_units += 1;
            if is_ctrl {
                p2_nodes += 1;
            }
            if !is_bldg {
                p2_mobile += 1;
                if p2_sup_hexes.contains(&e.hex) {
                    p2_in_sup += 1;
                }
                if is_within_control_node(2, e.unit.node_leash_range, e.hex, &board_refs) {
                    p2_in_node += 1;
                }
            }
        }
    }

    let pct = |num: usize, den: usize| -> f64 {
        if den == 0 {
            100.0
        } else {
            (num as f64) * 100.0 / (den as f64)
        }
    };

    TurnLogisticsRow {
        turn_number: sim.turn_number,
        active_team: sim.active_team,
        p1_total_str: p1_str,
        p2_total_str: p2_str,
        str_advantage_p1: i32::from(p1_str) - i32::from(p2_str),
        p1_units,
        p2_units,
        p1_munitions: sim.economy.home_base_munitions.get(&1).copied().unwrap_or(0),
        p2_munitions: sim.economy.home_base_munitions.get(&2).copied().unwrap_or(0),
        p1_supply_coverage_pct: pct(p1_in_sup, p1_mobile),
        p2_supply_coverage_pct: pct(p2_in_sup, p2_mobile),
        p1_node_coverage_pct: pct(p1_in_node, p1_mobile),
        p2_node_coverage_pct: pct(p2_in_node, p2_mobile),
        p1_control_nodes: p1_nodes,
        p2_control_nodes: p2_nodes,
        p1_obj: sim.obj_progress[0],
        p2_obj: sim.obj_progress[1],
        state_hash: sim.compute_state_hash(),
    }
}

/// Replays a [`MatchReplayFile`] bit-for-bit, verifies its 64-bit FNV-1a state-hash chain,
/// and audits per-team action economy, combat tempo, Home-Supply & Control-Node readiness,
/// lead-change dynamics, and peak single-turn momentum swings.
pub fn audit_match_replay(
    roster: &RosterManifest,
    replay: &MatchReplayFile,
) -> Result<ReplayTempoLogisticsAudit, String> {
    let mut sim = HeadlessMatch::new(
        roster.clone(),
        replay.decks.clone(),
        replay.scenario_id,
        replay.seed,
        false,
    );
    let mut hash_chain_verified = sim.initial_state_hash == replay.initial_state_hash;

    let mut p1_econ = TeamActionEconomy {
        team_id: 1,
        deck_name: replay.decks[0].deck_name.clone(),
        ..Default::default()
    };
    let mut p2_econ = TeamActionEconomy {
        team_id: 2,
        deck_name: replay.decks[1].deck_name.clone(),
        ..Default::default()
    };

    let mut turn_rows: Vec<TurnLogisticsRow> = Vec::with_capacity(replay.total_turns as usize + 2);
    turn_rows.push(sample_match_logistics_row(&sim));

    for (idx, step) in replay.steps.iter().enumerate() {
        let econ = if step.actor_team == 1 {
            &mut p1_econ
        } else {
            &mut p2_econ
        };
        match step.action {
            SimAction::DeployCard { .. } => {
                econ.deploys += 1;
                econ.total_non_end_actions += 1;
            }
            SimAction::MoveUnit { .. } => {
                econ.moves += 1;
                econ.total_non_end_actions += 1;
            }
            SimAction::AttackUnit { .. } => {
                econ.attacks += 1;
                econ.total_non_end_actions += 1;
            }
            SimAction::FieldHeal { .. } => {
                econ.heals += 1;
                econ.total_non_end_actions += 1;
            }
            SimAction::CommandAbility { .. } => {
                econ.command_abilities += 1;
                econ.total_non_end_actions += 1;
            }
            SimAction::PrimalSurge { .. } => {
                econ.primal_surges += 1;
                econ.total_non_end_actions += 1;
            }
            SimAction::RestUnit { .. } => {
                econ.rests += 1;
                econ.total_non_end_actions += 1;
            }
            SimAction::EndTurn => {
                econ.end_turns += 1;
            }
        }

        if !sim.apply_action(step.action.clone()) {
            return Err(format!(
                "Step {} ({:?}) rejected while auditing replay",
                idx, step.action
            ));
        }
        let post_hash = sim.compute_state_hash();
        if post_hash != step.post_state_hash {
            hash_chain_verified = false;
        }
        if matches!(step.action, SimAction::EndTurn) {
            turn_rows.push(sample_match_logistics_row(&sim));
        }
    }

    // Ensure final state is captured even if match terminated mid-turn without a trailing EndTurn
    let final_hash = sim.compute_state_hash();
    if turn_rows
        .last()
        .map(|r| r.state_hash != final_hash)
        .unwrap_or(true)
    {
        turn_rows.push(sample_match_logistics_row(&sim));
    }

    let finalize_econ = |e: &mut TeamActionEconomy, fallback_turns: u32| {
        let turns = (e.end_turns as f64).max(f64::from(fallback_turns.max(1)) * 0.5).max(1.0);
        e.actions_per_turn = e.total_non_end_actions as f64 / turns;
        e.combat_tempo_attacks_per_turn = e.attacks as f64 / turns;
    };
    finalize_econ(&mut p1_econ, sim.turn_number);
    finalize_econ(&mut p2_econ, sim.turn_number);

    let n = turn_rows.len().max(1) as f64;
    let p1_mean_supply_pct =
        turn_rows.iter().map(|r| r.p1_supply_coverage_pct).sum::<f64>() / n;
    let p2_mean_supply_pct =
        turn_rows.iter().map(|r| r.p2_supply_coverage_pct).sum::<f64>() / n;
    let p1_mean_node_pct =
        turn_rows.iter().map(|r| r.p1_node_coverage_pct).sum::<f64>() / n;
    let p2_mean_node_pct =
        turn_rows.iter().map(|r| r.p2_node_coverage_pct).sum::<f64>() / n;
    let p1_supply_cutout_turns = turn_rows
        .iter()
        .filter(|r| r.p1_supply_coverage_pct < 99.9 || r.p1_node_coverage_pct < 99.9)
        .count();
    let p2_supply_cutout_turns = turn_rows
        .iter()
        .filter(|r| r.p2_supply_coverage_pct < 99.9 || r.p2_node_coverage_pct < 99.9)
        .count();
    let p1_peak_munitions = turn_rows.iter().map(|r| r.p1_munitions).max().unwrap_or(0);
    let p2_peak_munitions = turn_rows.iter().map(|r| r.p2_munitions).max().unwrap_or(0);

    let p1_mean_str_advantage =
        turn_rows.iter().map(|r| f64::from(r.str_advantage_p1)).sum::<f64>() / n;
    let p1_max_str_lead = turn_rows
        .iter()
        .map(|r| r.str_advantage_p1.max(0))
        .max()
        .unwrap_or(0);
    let p2_max_str_lead = turn_rows
        .iter()
        .map(|r| (-r.str_advantage_p1).max(0))
        .max()
        .unwrap_or(0);

    let mut lead_changes = 0usize;
    let mut prev_sign: i8 = 0;
    let mut peak_swing_turn = 1u32;
    let mut peak_swing_delta_str = 0i32;
    for (idx, row) in turn_rows.iter().enumerate() {
        let sign: i8 = if row.str_advantage_p1 > 0 {
            1
        } else if row.str_advantage_p1 < 0 {
            -1
        } else {
            0
        };
        if sign != 0 {
            if prev_sign != 0 && sign != prev_sign {
                lead_changes += 1;
            }
            prev_sign = sign;
        }
        if idx > 0 {
            let delta = row.str_advantage_p1 - turn_rows[idx - 1].str_advantage_p1;
            if delta.abs() > peak_swing_delta_str.abs() {
                peak_swing_delta_str = delta;
                peak_swing_turn = row.turn_number;
            }
        }
    }

    Ok(ReplayTempoLogisticsAudit {
        schema_version: "1.0".to_string(),
        engine_version: "3.4.1".to_string(),
        scenario_id: match replay.scenario_id {
            ScenarioId::EmergenceSkirmish => 1,
            ScenarioId::BunkerBreakout => 2,
            ScenarioId::BioRiverConvoy => 3,
            ScenarioId::PelagicAtollAssault => 4,
            ScenarioId::KingOfTheControlSpire => 5,
        },
        scenario_title: sim.scenario.title.clone(),
        seed: replay.seed,
        total_steps: replay.steps.len(),
        total_turns: sim.turn_number,
        winner_team: sim.winner_team.or(replay.winner_team),
        win_reason: if !sim.win_reason.is_empty() {
            sim.win_reason.clone()
        } else {
            replay.win_reason.clone()
        },
        initial_state_hash: replay.initial_state_hash,
        final_state_hash: final_hash,
        hash_chain_verified,
        p1_economy: p1_econ,
        p2_economy: p2_econ,
        p1_mean_supply_pct,
        p2_mean_supply_pct,
        p1_mean_node_pct,
        p2_mean_node_pct,
        p1_supply_cutout_turns,
        p2_supply_cutout_turns,
        p1_peak_munitions,
        p2_peak_munitions,
        p1_mean_str_advantage,
        p1_max_str_lead,
        p2_max_str_lead,
        lead_changes,
        peak_swing_turn,
        peak_swing_delta_str,
        turn_rows,
    })
}

pub fn replay_audit_to_json(audit: &ReplayTempoLogisticsAudit) -> String {
    let mut out = String::with_capacity(4096);
    let winner_json = audit
        .winner_team
        .map(|w| w.to_string())
        .unwrap_or_else(|| "null".to_string());
    let fmt_econ = |e: &TeamActionEconomy| -> String {
        format!(
            "{{\"team_id\": {}, \"deck_name\": \"{}\", \"deploys\": {}, \"moves\": {}, \"attacks\": {}, \"heals\": {}, \"command_abilities\": {}, \"primal_surges\": {}, \"rests\": {}, \"end_turns\": {}, \"total_non_end_actions\": {}, \"actions_per_turn\": {:.3}, \"combat_tempo_attacks_per_turn\": {:.3}}}",
            e.team_id,
            json_escape_str(&e.deck_name),
            e.deploys,
            e.moves,
            e.attacks,
            e.heals,
            e.command_abilities,
            e.primal_surges,
            e.rests,
            e.end_turns,
            e.total_non_end_actions,
            e.actions_per_turn,
            e.combat_tempo_attacks_per_turn
        )
    };
    out.push_str("{\n");
    out.push_str(&format!(
        "  \"schema_version\": \"{}\",\n  \"engine_version\": \"{}\",\n  \"scenario_id\": {},\n  \"scenario_title\": \"{}\",\n  \"seed\": {},\n  \"total_steps\": {},\n  \"total_turns\": {},\n  \"winner_team\": {},\n  \"win_reason\": \"{}\",\n",
        json_escape_str(&audit.schema_version),
        json_escape_str(&audit.engine_version),
        audit.scenario_id,
        json_escape_str(&audit.scenario_title),
        audit.seed,
        audit.total_steps,
        audit.total_turns,
        winner_json,
        json_escape_str(&audit.win_reason)
    ));
    out.push_str(&format!(
        "  \"initial_state_hash\": \"0x{:016X}\",\n  \"final_state_hash\": \"0x{:016X}\",\n  \"hash_chain_verified\": {},\n",
        audit.initial_state_hash, audit.final_state_hash, audit.hash_chain_verified
    ));
    out.push_str(&format!(
        "  \"p1_economy\": {},\n  \"p2_economy\": {},\n",
        fmt_econ(&audit.p1_economy),
        fmt_econ(&audit.p2_economy)
    ));
    out.push_str(&format!(
        "  \"p1_mean_supply_pct\": {:.2},\n  \"p2_mean_supply_pct\": {:.2},\n  \"p1_mean_node_pct\": {:.2},\n  \"p2_mean_node_pct\": {:.2},\n  \"p1_supply_cutout_turns\": {},\n  \"p2_supply_cutout_turns\": {},\n  \"p1_peak_munitions\": {},\n  \"p2_peak_munitions\": {},\n",
        audit.p1_mean_supply_pct,
        audit.p2_mean_supply_pct,
        audit.p1_mean_node_pct,
        audit.p2_mean_node_pct,
        audit.p1_supply_cutout_turns,
        audit.p2_supply_cutout_turns,
        audit.p1_peak_munitions,
        audit.p2_peak_munitions
    ));
    out.push_str(&format!(
        "  \"p1_mean_str_advantage\": {:.3},\n  \"p1_max_str_lead\": {},\n  \"p2_max_str_lead\": {},\n  \"lead_changes\": {},\n  \"peak_swing_turn\": {},\n  \"peak_swing_delta_str\": {},\n",
        audit.p1_mean_str_advantage,
        audit.p1_max_str_lead,
        audit.p2_max_str_lead,
        audit.lead_changes,
        audit.peak_swing_turn,
        audit.peak_swing_delta_str
    ));
    out.push_str("  \"turn_rows\": [\n");
    for (i, r) in audit.turn_rows.iter().enumerate() {
        let comma = if i + 1 < audit.turn_rows.len() { "," } else { "" };
        out.push_str(&format!(
            "    {{\"turn_number\": {}, \"active_team\": {}, \"p1_total_str\": {}, \"p2_total_str\": {}, \"str_advantage_p1\": {}, \"p1_units\": {}, \"p2_units\": {}, \"p1_munitions\": {}, \"p2_munitions\": {}, \"p1_supply_coverage_pct\": {:.2}, \"p2_supply_coverage_pct\": {:.2}, \"p1_node_coverage_pct\": {:.2}, \"p2_node_coverage_pct\": {:.2}, \"p1_control_nodes\": {}, \"p2_control_nodes\": {}, \"p1_obj\": {}, \"p2_obj\": {}, \"state_hash\": \"0x{:016X}\"}}{}\n",
            r.turn_number,
            r.active_team,
            r.p1_total_str,
            r.p2_total_str,
            r.str_advantage_p1,
            r.p1_units,
            r.p2_units,
            r.p1_munitions,
            r.p2_munitions,
            r.p1_supply_coverage_pct,
            r.p2_supply_coverage_pct,
            r.p1_node_coverage_pct,
            r.p2_node_coverage_pct,
            r.p1_control_nodes,
            r.p2_control_nodes,
            r.p1_obj,
            r.p2_obj,
            r.state_hash,
            comma
        ));
    }
    out.push_str("  ]\n}\n");
    out
}

pub fn replay_audit_to_csv(audit: &ReplayTempoLogisticsAudit) -> String {
    let mut lines = Vec::with_capacity(1 + audit.turn_rows.len());
    lines.push("turn_number,active_team,p1_total_str,p2_total_str,str_advantage_p1,p1_units,p2_units,p1_munitions,p2_munitions,p1_supply_coverage_pct,p2_supply_coverage_pct,p1_node_coverage_pct,p2_node_coverage_pct,p1_control_nodes,p2_control_nodes,p1_obj,p2_obj,state_hash".to_string());
    for r in &audit.turn_rows {
        lines.push(format!(
            "{},{},{},{},{},{},{},{},{},{:.2},{:.2},{:.2},{:.2},{},{},{},{},0x{:016X}",
            r.turn_number,
            r.active_team,
            r.p1_total_str,
            r.p2_total_str,
            r.str_advantage_p1,
            r.p1_units,
            r.p2_units,
            r.p1_munitions,
            r.p2_munitions,
            r.p1_supply_coverage_pct,
            r.p2_supply_coverage_pct,
            r.p1_node_coverage_pct,
            r.p2_node_coverage_pct,
            r.p1_control_nodes,
            r.p2_control_nodes,
            r.p1_obj,
            r.p2_obj,
            r.state_hash
        ));
    }
    lines.join("\n") + "\n"
}

pub fn export_replay_audit_json(
    path: impl AsRef<std::path::Path>,
    audit: &ReplayTempoLogisticsAudit,
) -> Result<(), String> {
    write_export_file(path, replay_audit_to_json(audit), "replay audit JSON")
}

pub fn export_replay_audit_csv(
    path: impl AsRef<std::path::Path>,
    audit: &ReplayTempoLogisticsAudit,
) -> Result<(), String> {
    write_export_file(path, replay_audit_to_csv(audit), "replay audit CSV")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balance_scorecard_json_and_csv_cover_all_lineages_and_continents() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/compiled/master_roster.ron"),
        )
        .expect("read master_roster.ron");
        let roster: RosterManifest = ron::from_str(&raw).expect("parse master_roster.ron");

        let mock_report = TournamentReport {
            engine_version: "3.4.1".into(),
            ai_difficulty: "Veteran (1-Ply EV Focus)".into(),
            total_matches: 102,
            decisive_matches: 83,
            p1_wins: 55,
            p2_wins: 28,
            median_turns: 14.0,
            standings: vec![
                ArchetypeStanding {
                    name: "Pure Mammal".into(),
                    category: "Pure Bio-Type".into(),
                    games: 16,
                    wins: 11,
                    win_rate_pct: 68.75,
                    avg_turns: 13.5,
                },
                ArchetypeStanding {
                    name: "Australia".into(),
                    category: "Continent".into(),
                    games: 10,
                    wins: 6,
                    win_rate_pct: 60.0,
                    avg_turns: 15.0,
                },
            ],
            matches: Vec::new(),
        };

        let sc = build_balance_scorecard(&roster, Some(&mock_report));
        assert_eq!(sc.lineages.len(), 10);
        assert_eq!(sc.continents.len(), 7);
        assert!(sc.total_cards >= 150);

        let mammal = sc
            .lineages
            .iter()
            .find(|l| l.lineage == "Mammal")
            .expect("Mammal row");
        assert!(mammal.avg_ehp > 0.0);
        assert_eq!(mammal.wins, 11);
        assert!((mammal.win_rate_pct - 68.75).abs() < 0.01);

        let json = scorecard_to_json(&sc);
        assert!(json.contains("\"lineages\":"));
        assert!(json.contains("\"continents\":"));
        assert!(json.contains("\"avg_ehp_per_point\""));

        let csv = scorecard_to_csv(&sc);
        // 1 header + 10 lineages + 7 continents = 18 lines
        assert_eq!(csv.lines().count(), 18);
        assert!(csv.contains("lineage,Mammal,"));
        assert!(csv.contains("continent,Australia,"));
    }

    #[test]
    fn audit_deck_list_computes_legality_ehp_and_class_mix() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/compiled/master_roster.ron"),
        )
        .expect("read master_roster.ron");
        let roster: RosterManifest = ron::from_str(&raw).expect("parse master_roster.ron");

        let deck = build_tournament_deck(
            &roster,
            OriginAllegiance::Australia,
            OrganismFaction::Mammal,
            OrganismFaction::Bird,
        );
        let audit = audit_deck_list(&roster, &deck);
        assert!(audit.is_legal);
        assert!(audit.points_used <= 250);
        assert!(audit.total_ehp > 0.0);
        assert!(audit.bio_unit_ratio_pct > 0.0);
        assert!(!audit.combat_class_mix.is_empty());

        let json = deck_audit_to_json(&audit);
        assert!(json.contains("\"is_legal\": true"));
        assert!(json.contains("\"combat_class_mix\": ["));

        let csv = deck_audit_to_csv(&audit);
        assert!(csv.lines().count() >= 3);
        assert!(csv.contains("Australia,Mammal,Bird,true"));
    }

    #[test]
    fn audit_all_archetype_pairings_sweeps_270_legal_rosters() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/compiled/master_roster.ron"),
        )
        .expect("read master_roster.ron");
        let roster: RosterManifest = ron::from_str(&raw).expect("parse master_roster.ron");

        let meta = audit_all_archetype_pairings(&roster);
        assert_eq!(meta.total_pairings, 270);
        assert_eq!(meta.pure_pairings, 54);
        assert_eq!(meta.hybrid_pairings, 216);
        assert_eq!(meta.legal_pairings, 270);
        assert!(meta.mean_ehp_per_point_overall > 0.0 && meta.mean_ehp_per_point_overall.is_finite());
        assert_eq!(meta.archetypes[0].rank, 1);
        assert!(meta.archetypes[0].mean_ehp_per_point >= meta.archetypes[269].mean_ehp_per_point);

        let json = meta_audit_to_json(&meta);
        assert!(json.contains("\"total_pairings\": 270"));
        assert!(json.contains("\"archetypes\": ["));

        let csv = meta_audit_to_csv(&meta);
        assert_eq!(csv.lines().count(), 271);
    }

    #[test]
    fn head_to_head_series_is_deterministic_with_seat_swaps_and_wilson_ci() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/compiled/master_roster.ron"),
        )
        .expect("read master_roster.ron");
        let roster: RosterManifest = ron::from_str(&raw).expect("parse master_roster.ron");

        let d1 = build_tournament_deck(
            &roster,
            OriginAllegiance::Australia,
            OrganismFaction::Mammal,
            OrganismFaction::Mammal,
        );
        let d2 = build_tournament_deck(
            &roster,
            OriginAllegiance::Africa,
            OrganismFaction::Reptile,
            OrganismFaction::Reptile,
        );

        let r1 = run_head_to_head_series(
            &roster,
            &d1,
            &d2,
            ScenarioId::from_index(1),
            0x2072_CAFE,
            4,
            true,
            AiDifficulty::Recruit,
            25,
        );
        let r2 = run_head_to_head_series(
            &roster,
            &d1,
            &d2,
            ScenarioId::from_index(1),
            0x2072_CAFE,
            4,
            true,
            AiDifficulty::Recruit,
            25,
        );

        assert_eq!(r1.total_games, 4);
        assert_eq!(r1.deck_a_wins + r1.deck_b_wins + r1.draws, 4);
        assert_eq!(r1.games[0].seats_swapped, false);
        assert_eq!(r1.games[1].seats_swapped, true);
        assert_eq!(r1.games[0].final_state_hash, r2.games[0].final_state_hash);
        assert!(r1.deck_a_wilson_ci95_lo_pct >= 0.0 && r1.deck_a_wilson_ci95_hi_pct <= 100.0);
        assert!(r1.deck_a_wilson_ci95_lo_pct <= r1.deck_a_wilson_ci95_hi_pct);

        let json = head_to_head_to_json(&r1);
        assert!(json.contains("\"deck_a_wilson_ci95_lo_pct\":"));
        assert!(json.contains("\"games\": ["));

        let csv = head_to_head_to_csv(&r1);
        assert_eq!(csv.lines().count(), 5);
    }

    #[test]
    fn scenario_topology_audit_json_and_csv_cover_all_five_scenarios() {
        let reports: Vec<ScenarioTopologyReport> = ScenarioId::ALL
            .iter()
            .map(|&sid| {
                let sc = wf_core::generate_scenario(sid, 0x2072_0814);
                audit_scenario_topology(&sc)
            })
            .collect();
        assert_eq!(reports.len(), 5);
        assert!(reports.iter().all(|r| r.audit.tournament_ready));
        let json = topology_audit_to_json(&reports);
        assert!(json.contains("\"scenario_count\": 5"));
        assert!(json.contains("\"rotational_180_symmetry_pct\":"));
        let csv = topology_audit_to_csv(&reports);
        assert_eq!(csv.lines().count(), 6);
    }

    #[test]
    fn deck_matchup_audit_is_symmetric_and_exports_json_csv() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/compiled/master_roster.ron"),
        )
        .expect("read master_roster.ron");
        let roster: RosterManifest = ron::from_str(&raw).expect("parse master_roster.ron");

        let d1 = build_tournament_deck(
            &roster,
            OriginAllegiance::Australia,
            OrganismFaction::Mammal,
            OrganismFaction::Bird,
        );
        let d2 = build_tournament_deck(
            &roster,
            OriginAllegiance::Africa,
            OrganismFaction::Reptile,
            OrganismFaction::Fish,
        );

        // Mirror matchup must be strictly symmetric
        let mirror = audit_deck_matchup(&roster, &d1, &d1);
        assert!(mirror.total_pairings > 0);
        assert_eq!(mirror.p1_favorable_pairs, mirror.p2_favorable_pairs);
        assert!((mirror.mean_p1_expected_dmg - mirror.mean_p2_expected_dmg).abs() < 1e-6);

        // Cross-faction matchup
        let cross = audit_deck_matchup(&roster, &d1, &d2);
        assert_eq!(
            cross.p1_favorable_pairs + cross.p2_favorable_pairs + cross.even_pairs,
            cross.total_pairings
        );
        assert!(cross.mean_p1_exchange_ratio.is_finite() && cross.mean_p1_exchange_ratio > 0.0);
        assert!(!cross.top_p1_counter.is_empty());
        assert!(!cross.top_p2_threat.is_empty());

        let json = matchup_audit_to_json(&cross);
        assert!(json.contains("\"schema_version\": \"1.0\""));
        assert!(json.contains("\"mean_p1_exchange_ratio\":"));
        assert!(json.contains("\"pairs\": ["));

        let csv = matchup_audit_to_csv(&cross);
        assert_eq!(csv.lines().count(), 1 + cross.pairs.len());
    }

    #[test]
    fn replay_tempo_logistics_audit_verifies_hash_chain_and_exports_json_csv() {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/compiled/master_roster.ron"),
        )
        .expect("read master_roster.ron");
        let roster: RosterManifest = ron::from_str(&raw).expect("parse master_roster.ron");

        let d1 = build_tournament_deck(
            &roster,
            OriginAllegiance::Australia,
            OrganismFaction::Mammal,
            OrganismFaction::Mammal,
        );
        let d2 = build_tournament_deck(
            &roster,
            OriginAllegiance::Africa,
            OrganismFaction::Reptile,
            OrganismFaction::Reptile,
        );
        let sim = play_headless_match_to_end(
            &roster,
            d1,
            d2,
            ScenarioId::from_index(1),
            0x2072_0911,
            AiDifficulty::Recruit,
            18,
            true,
        );
        let replay = sim.export_replay();
        let audit = audit_match_replay(&roster, &replay).expect("audit replay");

        assert!(audit.hash_chain_verified);
        assert_eq!(audit.total_steps, replay.steps.len());
        assert!(!audit.turn_rows.is_empty());
        assert_eq!(
            audit.p1_economy.total_non_end_actions
                + audit.p1_economy.end_turns
                + audit.p2_economy.total_non_end_actions
                + audit.p2_economy.end_turns,
            replay.steps.len()
        );
        assert!((0.0..=100.0).contains(&audit.p1_mean_supply_pct));
        assert!((0.0..=100.0).contains(&audit.p2_mean_supply_pct));
        assert!((0.0..=100.0).contains(&audit.p1_mean_node_pct));
        assert!((0.0..=100.0).contains(&audit.p2_mean_node_pct));

        let json = replay_audit_to_json(&audit);
        assert!(json.contains("\"hash_chain_verified\": true"));
        assert!(json.contains("\"p1_economy\":"));
        assert!(json.contains("\"turn_rows\": ["));

        let csv = replay_audit_to_csv(&audit);
        assert_eq!(csv.lines().count(), 1 + audit.turn_rows.len());
    }
}
