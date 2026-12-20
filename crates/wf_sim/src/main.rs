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

//! Command-line Headless Match Simulator, Replay Verifier & 102-Match Tournament Benchmark (`wf_sim`).

use std::fs;
use std::path::PathBuf;
use anyhow::Result;
use clap::{Parser, Subcommand};
use ron::ser::{to_string_pretty, PrettyConfig};
use wf_core::{DeckList, OrganismFaction, OriginAllegiance, RosterManifest, ScenarioId};
use wf_sim::tournament::play_headless_match_to_end;
use wf_sim::{
    audit_all_archetype_pairings, audit_deck_list, audit_deck_matchup, audit_match_replay,
    audit_roster_economy, audit_scenario_topology, build_balance_scorecard, build_tournament_deck,
    export_balance_scorecard_csv, export_balance_scorecard_json, export_deck_audit_csv,
    export_deck_audit_json, export_head_to_head_csv, export_head_to_head_json,
    export_matchup_audit_csv, export_matchup_audit_json, export_meta_audit_csv,
    export_meta_audit_json, export_replay_audit_csv, export_replay_audit_json,
    export_roster_audit_csv, export_roster_audit_json, export_topology_audit_csv,
    export_topology_audit_json, run_102_round_robin, run_head_to_head_series, AiDifficulty,
    HeadlessMatch, MatchReplayFile,
};

#[derive(Parser)]
#[command(name = "wf_sim", version, about = "Wildfront Battlegrounds v3.4.1 Headless Sim, 2-Ply AI & Replay CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Simulate a single headless match to completion and optionally export a deterministic `.ron` replay
    Match {
        #[arg(long, default_value = "Australia")]
        p1_origin: String,
        #[arg(long, default_value = "Mammal")]
        p1_primary: String,
        #[arg(long, default_value = "Mammal")]
        p1_secondary: String,
        #[arg(long, default_value = "Africa")]
        p2_origin: String,
        #[arg(long, default_value = "Fish")]
        p2_primary: String,
        #[arg(long, default_value = "Fish")]
        p2_secondary: String,
        #[arg(long, default_value_t = 1)]
        scenario: u8,
        #[arg(long, default_value_t = 0x2072_0814)]
        seed: u64,
        #[arg(long, default_value = "grandmaster")]
        ai: String,
        #[arg(long)]
        save_replay: Option<PathBuf>,
    },
    /// Run the full 102-match symmetric Pure Bio-Type + Continental Round-Robin Tournament
    Tournament {
        #[arg(long, default_value = "veteran")]
        ai: String,
        #[arg(long, default_value_t = 45)]
        max_rounds: u32,
        #[arg(long)]
        export_ron: Option<PathBuf>,
        #[arg(long)]
        export_scorecard_json: Option<PathBuf>,
        #[arg(long)]
        export_scorecard_csv: Option<PathBuf>,
    },
    /// Export faction & lineage EHP/win-rate balance analytics scorecard (JSON / CSV)
    Scorecard {
        #[arg(long, default_value = "veteran")]
        ai: String,
        #[arg(long, default_value_t = 45)]
        max_rounds: u32,
        #[arg(long, default_value_t = false)]
        roster_only: bool,
        #[arg(long)]
        export_json: Option<PathBuf>,
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },
    /// Audit a 250-point two-faction tournament deck (generated or from `--deck-ron`) for legality, logistics readiness, EHP/pt, and class mix
    AuditDeck {
        #[arg(long)]
        deck_ron: Option<PathBuf>,
        #[arg(long, default_value = "Australia")]
        origin: String,
        #[arg(long, default_value = "Mammal")]
        primary: String,
        #[arg(long, default_value = "Bird")]
        secondary: String,
        #[arg(long)]
        export_json: Option<PathBuf>,
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },
    /// Sweep all 270 Continental x Pure/Hybrid Bio-Type 250-pt pairings and rank EHP-per-point meta efficiency
    AuditMeta {
        #[arg(long, default_value_t = 15)]
        top: usize,
        #[arg(long)]
        export_json: Option<PathBuf>,
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },
    /// Run a deterministic multi-seed head-to-head series with optional P1/P2 seat swaps and Wilson 95% CI
    Series {
        #[arg(long, default_value = "Australia")]
        p1_origin: String,
        #[arg(long, default_value = "Mammal")]
        p1_primary: String,
        #[arg(long, default_value = "Mammal")]
        p1_secondary: String,
        #[arg(long, default_value = "Africa")]
        p2_origin: String,
        #[arg(long, default_value = "Reptile")]
        p2_primary: String,
        #[arg(long, default_value = "Reptile")]
        p2_secondary: String,
        #[arg(long, default_value_t = 1)]
        scenario: u8,
        #[arg(long, default_value_t = 10)]
        games: usize,
        #[arg(long, default_value_t = 0x2072_0814)]
        base_seed: u64,
        #[arg(long, default_value_t = true)]
        swap_seats: bool,
        #[arg(long, default_value = "veteran")]
        ai: String,
        #[arg(long, default_value_t = 45)]
        max_rounds: u32,
        #[arg(long)]
        export_json: Option<PathBuf>,
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },
    /// Audit procedural hex battlefield topology, locomotion shortest paths, chokepoints, and terrain symmetry fairness
    AuditMap {
        #[arg(long, default_value_t = 1)]
        scenario: u8,
        #[arg(long, default_value_t = 0x2072_0814)]
        seed: u64,
        #[arg(long, default_value_t = false)]
        all_scenarios: bool,
        #[arg(long)]
        export_json: Option<PathBuf>,
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },
    /// Compute exact 36-outcome analytical pairwise combat matchup & counter-efficiency matrix between two decks
    AuditMatchup {
        #[arg(long)]
        p1_deck_ron: Option<PathBuf>,
        #[arg(long)]
        p2_deck_ron: Option<PathBuf>,
        #[arg(long, default_value = "Australia")]
        p1_origin: String,
        #[arg(long, default_value = "Mammal")]
        p1_primary: String,
        #[arg(long, default_value = "Bird")]
        p1_secondary: String,
        #[arg(long, default_value = "Africa")]
        p2_origin: String,
        #[arg(long, default_value = "Reptile")]
        p2_primary: String,
        #[arg(long, default_value = "Fish")]
        p2_secondary: String,
        #[arg(long, default_value_t = 10)]
        top: usize,
        #[arg(long)]
        export_json: Option<PathBuf>,
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },
    /// Audit a saved `.ron` replay (or freshly simulated match) for action economy, combat tempo, Home-Supply & Control-Node readiness, and momentum swings
    AuditReplay {
        #[arg(long)]
        replay: Option<PathBuf>,
        #[arg(long, default_value = "Australia")]
        p1_origin: String,
        #[arg(long, default_value = "Mammal")]
        p1_primary: String,
        #[arg(long, default_value = "Mammal")]
        p1_secondary: String,
        #[arg(long, default_value = "Africa")]
        p2_origin: String,
        #[arg(long, default_value = "Reptile")]
        p2_primary: String,
        #[arg(long, default_value = "Reptile")]
        p2_secondary: String,
        #[arg(long, default_value_t = 1)]
        scenario: u8,
        #[arg(long, default_value_t = 0x2072_0814)]
        seed: u64,
        #[arg(long, default_value = "veteran")]
        ai: String,
        #[arg(long, default_value_t = 45)]
        max_rounds: u32,
        #[arg(long)]
        export_json: Option<PathBuf>,
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },
    /// Audit the master roster for OLS cost-vs-utility regression residuals, per-class Pareto frontier, and lineage/continent diversity
    AuditRoster {
        #[arg(long)]
        origin: Option<String>,
        #[arg(long)]
        lineage: Option<String>,
        #[arg(long, default_value_t = 8)]
        top_outliers: usize,
        #[arg(long)]
        export_json: Option<PathBuf>,
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },
    /// Deterministically re-simulate and verify every turn state hash of a saved `.ron` replay
    VerifyReplay {
        replay_path: PathBuf,
    },
}

fn parse_ai(label: &str) -> AiDifficulty {
    match label.to_ascii_lowercase().as_str() {
        "recruit" | "easy" => AiDifficulty::Recruit,
        "veteran" | "normal" => AiDifficulty::Veteran,
        _ => AiDifficulty::Grandmaster2Ply,
    }
}

fn load_roster() -> Result<RosterManifest> {
    let db_path = PathBuf::from(wf_core::sqlite_db::DEFAULT_SQLITE_DB_PATH);
    if db_path.exists() {
        if let Ok(r) = wf_core::sqlite_db::load_roster_from_sqlite(&db_path) {
            if !r.units.is_empty() {
                return Ok(r);
            }
        }
    }
    let raw = fs::read_to_string("assets/compiled/master_roster.ron")?;
    Ok(ron::from_str(&raw)?)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let roster = load_roster()?;

    match cli.command {
        Commands::Match {
            p1_origin,
            p1_primary,
            p1_secondary,
            p2_origin,
            p2_primary,
            p2_secondary,
            scenario,
            seed,
            ai,
            save_replay,
        } => {
            let o1 = OriginAllegiance::from_label(&p1_origin)?;
            let b1a = OrganismFaction::from_label(&p1_primary)?;
            let b1b = OrganismFaction::from_label(&p1_secondary)?;
            let o2 = OriginAllegiance::from_label(&p2_origin)?;
            let b2a = OrganismFaction::from_label(&p2_primary)?;
            let b2b = OrganismFaction::from_label(&p2_secondary)?;
            let diff = parse_ai(&ai);
            let scen = ScenarioId::from_index(scenario);

            let d1 = build_tournament_deck(&roster, o1, b1a, b1b);
            let d2 = build_tournament_deck(&roster, o2, b2a, b2b);

            let m = play_headless_match_to_end(
                &roster,
                d1,
                d2,
                scen,
                seed,
                diff,
                50,
                save_replay.is_some(),
            );
            println!(
                "[wf_sim] {} | Winner: P{:?} in {} turns — {} (Final State Hash: 0x{:016X})",
                scen.title(),
                m.winner_team,
                m.turn_number,
                m.win_reason,
                m.compute_state_hash()
            );
            if let Some(rp) = save_replay {
                m.save_replay_ron(&rp)?;
                println!("[wf_sim] Saved deterministic replay ({} steps) to {}", m.steps.len(), rp.display());
            }
        }
        Commands::Tournament {
            ai,
            max_rounds,
            export_ron,
            export_scorecard_json,
            export_scorecard_csv,
        } => {
            let diff = parse_ai(&ai);
            let report = run_102_round_robin(&roster, diff, max_rounds);
            println!(
                "=== WILDFRONT v3.4.1 102-MATCH TOURNAMENT REPORT ({}) ===",
                report.ai_difficulty
            );
            println!(
                "Decisive: {}/{} | P1 Wins: {} | P2 Wins: {} | Median Turns: {:.1}",
                report.decisive_matches,
                report.total_matches,
                report.p1_wins,
                report.p2_wins,
                report.median_turns
            );
            for st in &report.standings {
                println!(
                    "  [{:<13}] {:<18} {:>2}/{:<2} ({:>5.1}%)  Avg {:.1}t",
                    st.category, st.name, st.wins, st.games, st.win_rate_pct, st.avg_turns
                );
            }
            if let Some(out_p) = export_ron {
                if let Some(parent) = out_p.parent() {
                    fs::create_dir_all(parent)?;
                }
                let raw = to_string_pretty(&report, PrettyConfig::new().depth_limit(4))?;
                fs::write(&out_p, raw)?;
                println!("[wf_sim] Exported tournament report to {}", out_p.display());
            }
            if export_scorecard_json.is_some() || export_scorecard_csv.is_some() {
                let sc = build_balance_scorecard(&roster, Some(&report));
                if let Some(ref jp) = export_scorecard_json {
                    export_balance_scorecard_json(jp, &sc).map_err(|e| anyhow::anyhow!(e))?;
                    println!("[wf_sim] Exported balance scorecard JSON to {}", jp.display());
                }
                if let Some(ref cp) = export_scorecard_csv {
                    export_balance_scorecard_csv(cp, &sc).map_err(|e| anyhow::anyhow!(e))?;
                    println!("[wf_sim] Exported balance scorecard CSV to {}", cp.display());
                }
            }
        }
        Commands::Scorecard {
            ai,
            max_rounds,
            roster_only,
            export_json,
            export_csv,
        } => {
            let report = if roster_only {
                None
            } else {
                Some(run_102_round_robin(&roster, parse_ai(&ai), max_rounds))
            };
            let sc = build_balance_scorecard(&roster, report.as_ref());
            println!(
                "=== WILDFRONT v3.4.1 FACTION & LINEAGE BALANCE SCORECARD ({} cards, {}) ===",
                sc.total_cards, sc.ai_difficulty
            );
            for r in &sc.lineages {
                println!(
                    "  [Lineage {:<10}] cards={:>2} avg_pts={:>5.1} avg_EHP={:>5.1} ({:.2}/pt) W={:>2}/{} ({:>5.1}%)",
                    r.lineage, r.card_count, r.avg_deck_points, r.avg_ehp, r.avg_ehp_per_point, r.wins, r.matches_played, r.win_rate_pct
                );
            }
            if let Some(ref jp) = export_json {
                export_balance_scorecard_json(jp, &sc).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported balance scorecard JSON to {}", jp.display());
            }
            if let Some(ref cp) = export_csv {
                export_balance_scorecard_csv(cp, &sc).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported balance scorecard CSV to {}", cp.display());
            }
        }
        Commands::AuditDeck {
            deck_ron,
            origin,
            primary,
            secondary,
            export_json,
            export_csv,
        } => {
            let deck = if let Some(ref p) = deck_ron {
                let raw = fs::read_to_string(p)?;
                ron::from_str::<DeckList>(&raw)?
            } else {
                let orig = OriginAllegiance::from_label(&origin)?;
                let prim = OrganismFaction::from_label(&primary)?;
                let sec = OrganismFaction::from_label(&secondary)?;
                build_tournament_deck(&roster, orig, prim, sec)
            };
            let audit = audit_deck_list(&roster, &deck);
            println!(
                "=== WILDFRONT v3.4.1 DECK AUDIT ({} / {}+{}) ===",
                audit.origin, audit.primary_biotype, audit.secondary_biotype
            );
            println!(
                "Legal: {} | Cards: {} | Points: {}/{} ({} rem) | Max Actions: {} | Total EHP: {:.1} ({:.2}/pt) | Bio Ratio: {:.1}%",
                audit.is_legal,
                audit.total_cards,
                audit.points_used,
                audit.point_budget,
                audit.points_remaining,
                audit.max_actions_per_turn,
                audit.total_ehp,
                audit.mean_ehp_per_point,
                audit.bio_unit_ratio_pct
            );
            for v in &audit.violations {
                println!("  [VIOLATION] {v}");
            }
            for r in &audit.combat_class_mix {
                println!(
                    "  [{:<18}] copies={:>2} pts={:>3} avg_EHP={:>5.1}",
                    r.combat_class, r.total_copies, r.total_points, r.avg_ehp
                );
            }
            if let Some(ref jp) = export_json {
                export_deck_audit_json(jp, &audit).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported deck audit JSON to {}", jp.display());
            }
            if let Some(ref cp) = export_csv {
                export_deck_audit_csv(cp, &audit).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported deck audit CSV to {}", cp.display());
            }
        }
        Commands::AuditMeta {
            top,
            export_json,
            export_csv,
        } => {
            let meta = audit_all_archetype_pairings(&roster);
            println!(
                "=== WILDFRONT v3.4.1 270-PAIRING META AUDIT ({}/{} legal | Mean {:.4} EHP/pt) ===",
                meta.legal_pairings, meta.total_pairings, meta.mean_ehp_per_point_overall
            );
            println!(
                "Top Efficiency: {} | Top Total EHP: {}",
                meta.top_efficiency_label, meta.top_total_ehp_label
            );
            for r in meta.archetypes.iter().take(top.max(1)) {
                println!(
                    "  #{:<3} {:<13} {:<10}+{:<10} pts={:>3} act={} EHP={:>5.1} ({:.4}/pt) bio={:.1}%",
                    r.rank,
                    r.origin,
                    r.primary_biotype,
                    r.secondary_biotype,
                    r.points_used,
                    r.max_actions_per_turn,
                    r.total_ehp,
                    r.mean_ehp_per_point,
                    r.bio_unit_ratio_pct
                );
            }
            if let Some(ref jp) = export_json {
                export_meta_audit_json(jp, &meta).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported meta audit JSON to {}", jp.display());
            }
            if let Some(ref cp) = export_csv {
                export_meta_audit_csv(cp, &meta).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported meta audit CSV to {}", cp.display());
            }
        }
        Commands::Series {
            p1_origin,
            p1_primary,
            p1_secondary,
            p2_origin,
            p2_primary,
            p2_secondary,
            scenario,
            games,
            base_seed,
            swap_seats,
            ai,
            max_rounds,
            export_json,
            export_csv,
        } => {
            let o1 = OriginAllegiance::from_label(&p1_origin)?;
            let b1a = OrganismFaction::from_label(&p1_primary)?;
            let b1b = OrganismFaction::from_label(&p1_secondary)?;
            let o2 = OriginAllegiance::from_label(&p2_origin)?;
            let b2a = OrganismFaction::from_label(&p2_primary)?;
            let b2b = OrganismFaction::from_label(&p2_secondary)?;
            let diff = parse_ai(&ai);
            let scen = ScenarioId::from_index(scenario);

            let d1 = build_tournament_deck(&roster, o1, b1a, b1b);
            let d2 = build_tournament_deck(&roster, o2, b2a, b2b);
            let rep = run_head_to_head_series(
                &roster, &d1, &d2, scen, base_seed, games, swap_seats, diff, max_rounds,
            );
            println!(
                "=== WILDFRONT v3.4.1 HEAD-TO-HEAD SERIES ({} vs {} | {}) ===",
                rep.deck_a_label, rep.deck_b_label, rep.scenario_title
            );
            println!(
                "Games: {} (swap_seats={}) | Deck A: {}W / Deck B: {}W / Draws: {} | Deck A WR: {:.1}% (Wilson 95% CI [{:.1}%, {:.1}%]) | Turns: mean {:.1}, median {:.1}",
                rep.total_games,
                rep.swap_seats,
                rep.deck_a_wins,
                rep.deck_b_wins,
                rep.draws,
                rep.deck_a_win_rate_pct,
                rep.deck_a_wilson_ci95_lo_pct,
                rep.deck_a_wilson_ci95_hi_pct,
                rep.mean_turns,
                rep.median_turns
            );
            if let Some(ref jp) = export_json {
                export_head_to_head_json(jp, &rep).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported head-to-head series JSON to {}", jp.display());
            }
            if let Some(ref cp) = export_csv {
                export_head_to_head_csv(cp, &rep).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported head-to-head series CSV to {}", cp.display());
            }
        }
        Commands::AuditMap {
            scenario,
            seed,
            all_scenarios,
            export_json,
            export_csv,
        } => {
            let ids: Vec<ScenarioId> = if all_scenarios {
                ScenarioId::ALL.to_vec()
            } else {
                vec![ScenarioId::from_index(scenario)]
            };
            let reports: Vec<_> = ids
                .into_iter()
                .map(|sid| {
                    let sc = wf_core::generate_scenario(sid, seed);
                    audit_scenario_topology(&sc)
                })
                .collect();
            println!(
                "=== WILDFRONT v3.4.1 BATTLEFIELD TOPOLOGY & FAIRNESS AUDIT (Seed 0x{:08X}) ===",
                seed
            );
            for r in &reports {
                let a = &r.audit;
                let fmt_opt = |v: Option<u32>| v.map(|n| n.to_string()).unwrap_or_else(|| "BLOCKED".into());
                println!(
                    "  [S{}] {} | {} tiles (r={}) | Paths T/SA/Air={}/{}/{} (axial={}) | Sym 180/Ax={:.1}%/{:.1}% | Cover={:.1}% Water={:.1}% Haz={:.1}% | Cliffs={} | Ready={}",
                    r.scenario_id,
                    r.title,
                    a.total_tiles,
                    a.radius,
                    fmt_opt(a.terrestrial_shortest_path),
                    fmt_opt(a.semi_aquatic_shortest_path),
                    fmt_opt(a.aerial_shortest_path),
                    a.axial_hq_distance,
                    a.rotational_180_symmetry_pct,
                    a.axial_mirror_symmetry_pct,
                    a.cover_tile_pct,
                    a.water_tile_pct,
                    a.hazard_tile_pct,
                    a.cliff_edge_count,
                    a.tournament_ready
                );
            }
            if let Some(ref jp) = export_json {
                export_topology_audit_json(jp, &reports).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported battlefield topology JSON to {}", jp.display());
            }
            if let Some(ref cp) = export_csv {
                export_topology_audit_csv(cp, &reports).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported battlefield topology CSV to {}", cp.display());
            }
        }
        Commands::AuditMatchup {
            p1_deck_ron,
            p2_deck_ron,
            p1_origin,
            p1_primary,
            p1_secondary,
            p2_origin,
            p2_primary,
            p2_secondary,
            top,
            export_json,
            export_csv,
        } => {
            let d1 = if let Some(ref path) = p1_deck_ron {
                let raw = fs::read_to_string(path)?;
                ron::from_str::<DeckList>(&raw)?
            } else {
                let o1 = OriginAllegiance::from_label(&p1_origin)?;
                let b1a = OrganismFaction::from_label(&p1_primary)?;
                let b1b = OrganismFaction::from_label(&p1_secondary)?;
                build_tournament_deck(&roster, o1, b1a, b1b)
            };
            let d2 = if let Some(ref path) = p2_deck_ron {
                let raw = fs::read_to_string(path)?;
                ron::from_str::<DeckList>(&raw)?
            } else {
                let o2 = OriginAllegiance::from_label(&p2_origin)?;
                let b2a = OrganismFaction::from_label(&p2_primary)?;
                let b2b = OrganismFaction::from_label(&p2_secondary)?;
                build_tournament_deck(&roster, o2, b2a, b2b)
            };

            let audit = audit_deck_matchup(&roster, &d1, &d2);
            println!(
                "=== WILDFRONT v3.4.1 EXACT ANALYTICAL DECK MATCHUP MATRIX ==="
            );
            println!(
                "P1: {} ({} combat units) vs P2: {} ({} combat units) | {} pairings",
                audit.p1_deck_name,
                audit.p1_combat_units,
                audit.p2_deck_name,
                audit.p2_combat_units,
                audit.total_pairings
            );
            println!(
                "Favorable: P1 {} ({:.1}%) / P2 {} / Even {} | Mean EV Dmg: P1 {:.2} vs P2 {:.2} | Mean Cost-Adjusted Ratio: {:.3}x",
                audit.p1_favorable_pairs,
                audit.p1_favorable_pct,
                audit.p2_favorable_pairs,
                audit.even_pairs,
                audit.mean_p1_expected_dmg,
                audit.mean_p2_expected_dmg,
                audit.mean_p1_exchange_ratio
            );
            println!(
                "Top P1 Counter: {} | Top P2 Threat: {}",
                audit.top_p1_counter, audit.top_p2_threat
            );
            for row in audit.pairs.iter().take(top.max(1)) {
                println!(
                    "  {} ({}pt) vs {} ({}pt) | P1 {} {:.2} dmg (TTK {:.2}) vs P2 {} {:.2} dmg (TTK {:.2}) | Ratio {:.2}x",
                    row.p1_unit_name,
                    row.p1_cost,
                    row.p2_unit_name,
                    row.p2_cost,
                    row.p1_attack_mode,
                    row.p1_expected_total_dmg,
                    row.p1_expected_ttk,
                    row.p2_attack_mode,
                    row.p2_expected_total_dmg,
                    row.p2_expected_ttk,
                    row.p1_exchange_ratio
                );
            }
            if let Some(ref jp) = export_json {
                export_matchup_audit_json(jp, &audit).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported matchup matrix JSON to {}", jp.display());
            }
            if let Some(ref cp) = export_csv {
                export_matchup_audit_csv(cp, &audit).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported matchup matrix CSV to {}", cp.display());
            }
        }
        Commands::AuditReplay {
            replay,
            p1_origin,
            p1_primary,
            p1_secondary,
            p2_origin,
            p2_primary,
            p2_secondary,
            scenario,
            seed,
            ai,
            max_rounds,
            export_json,
            export_csv,
        } => {
            let replay_data: MatchReplayFile = if let Some(ref path) = replay {
                let raw = fs::read_to_string(path)?;
                ron::from_str::<MatchReplayFile>(&raw)?
            } else {
                let o1 = OriginAllegiance::from_label(&p1_origin)?;
                let b1a = OrganismFaction::from_label(&p1_primary)?;
                let b1b = OrganismFaction::from_label(&p1_secondary)?;
                let o2 = OriginAllegiance::from_label(&p2_origin)?;
                let b2a = OrganismFaction::from_label(&p2_primary)?;
                let b2b = OrganismFaction::from_label(&p2_secondary)?;
                let d1 = build_tournament_deck(&roster, o1, b1a, b1b);
                let d2 = build_tournament_deck(&roster, o2, b2a, b2b);
                let sim = play_headless_match_to_end(
                    &roster,
                    d1,
                    d2,
                    ScenarioId::from_index(scenario),
                    seed,
                    parse_ai(&ai),
                    max_rounds,
                    true,
                );
                sim.export_replay()
            };

            let audit = audit_match_replay(&roster, &replay_data).map_err(|e| anyhow::anyhow!(e))?;
            println!("=== WILDFRONT v3.4.1 REPLAY TEMPO & LOGISTICS EFFICIENCY AUDIT ===");
            println!(
                "Scenario S{} ({}) | Seed 0x{:08X} | {} steps across {} turns | Winner P{:?} | Hash Chain Verified={}",
                audit.scenario_id,
                audit.scenario_title,
                audit.seed,
                audit.total_steps,
                audit.total_turns,
                audit.winner_team,
                audit.hash_chain_verified
            );
            println!(
                "P1 Action Economy ({}): {} acts ({:.2}/turn) | Deploys={} Moves={} Attacks={} ({:.2}/turn) Heals={}",
                audit.p1_economy.deck_name,
                audit.p1_economy.total_non_end_actions,
                audit.p1_economy.actions_per_turn,
                audit.p1_economy.deploys,
                audit.p1_economy.moves,
                audit.p1_economy.attacks,
                audit.p1_economy.combat_tempo_attacks_per_turn,
                audit.p1_economy.heals
            );
            println!(
                "P2 Action Economy ({}): {} acts ({:.2}/turn) | Deploys={} Moves={} Attacks={} ({:.2}/turn) Heals={}",
                audit.p2_economy.deck_name,
                audit.p2_economy.total_non_end_actions,
                audit.p2_economy.actions_per_turn,
                audit.p2_economy.deploys,
                audit.p2_economy.moves,
                audit.p2_economy.attacks,
                audit.p2_economy.combat_tempo_attacks_per_turn,
                audit.p2_economy.heals
            );
            println!(
                "Logistics Readiness: P1 Supply {:.1}% / Node {:.1}% (cutouts={}) | P2 Supply {:.1}% / Node {:.1}% (cutouts={})",
                audit.p1_mean_supply_pct,
                audit.p1_mean_node_pct,
                audit.p1_supply_cutout_turns,
                audit.p2_mean_supply_pct,
                audit.p2_mean_node_pct,
                audit.p2_supply_cutout_turns
            );
            println!(
                "Momentum: Mean P1 STR Adv {:+.2} | Max Lead P1 +{} / P2 +{} | Lead Changes={} | Peak Swing {:+} STR on Turn {}",
                audit.p1_mean_str_advantage,
                audit.p1_max_str_lead,
                audit.p2_max_str_lead,
                audit.lead_changes,
                audit.peak_swing_delta_str,
                audit.peak_swing_turn
            );
            if let Some(ref jp) = export_json {
                export_replay_audit_json(jp, &audit).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported replay tempo & logistics audit JSON to {}", jp.display());
            }
            if let Some(ref cp) = export_csv {
                export_replay_audit_csv(cp, &audit).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported replay tempo & logistics audit CSV to {}", cp.display());
            }
        }
        Commands::AuditRoster {
            origin,
            lineage,
            top_outliers,
            export_json,
            export_csv,
        } => {
            let filter_origin = match origin {
                Some(ref s) => Some(OriginAllegiance::from_label(s)?),
                None => None,
            };
            let filter_lineage = match lineage {
                Some(ref s) => Some(OrganismFaction::from_label(s)?),
                None => None,
            };
            let audit = audit_roster_economy(&roster, filter_origin, filter_lineage);
            println!("=== WILDFRONT v3.4.1 ROSTER ECONOMETRIC & PARETO EFFICIENCY AUDIT ===");
            println!(
                "Cards={} | OLS Cost = {:+.3} + {:.4}*Utility | Pearson r={:.6} (R^2={:.6}) | RMSE={:.3} MAE={:.3}",
                audit.card_count,
                audit.ols_intercept,
                audit.ols_slope,
                audit.pearson_r,
                audit.r_squared,
                audit.residual_rmse,
                audit.residual_mae
            );
            println!(
                "Pricing Tiers: Underpriced={} | Fair={} | Overpriced={} | Class-Pareto Cards={}/{} | Class Entropy={:.3} bits",
                audit.underpriced_count,
                audit.fair_priced_count,
                audit.overpriced_count,
                audit.pareto_optimal_total,
                audit.card_count,
                audit.roster_class_entropy_bits
            );
            println!(
                "Mean EHP/pt={:.3} | Mean Offense/pt={:.3} | Most Underpriced={} | Most Overpriced={}",
                audit.mean_ehp_per_pt,
                audit.mean_offense_per_pt,
                audit.most_underpriced_card,
                audit.most_overpriced_card
            );
            println!("Top {} Cost-Utility Residual Outliers:", top_outliers.min(audit.cards.len()));
            for c in audit.cards.iter().take(top_outliers) {
                println!(
                    "  {:<28} [{:<10} / {:<12}] Pts={:>2} Pred={:>5.2} z={:+5.2} ({:<11}) EHP/pt={:.2} Off/pt={:.3} Pareto={}",
                    c.card_key,
                    c.faction,
                    c.combat_class,
                    c.deck_points,
                    c.predicted_points,
                    c.residual_z_score,
                    c.valuation_tier,
                    c.ehp_per_pt,
                    c.offense_per_pt,
                    c.pareto_optimal_in_class
                );
            }
            if let Some(ref jp) = export_json {
                export_roster_audit_json(jp, &audit).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported roster econometrics audit JSON to {}", jp.display());
            }
            if let Some(ref cp) = export_csv {
                export_roster_audit_csv(cp, &audit).map_err(|e| anyhow::anyhow!(e))?;
                println!("[wf_sim] Exported roster econometrics audit CSV to {}", cp.display());
            }
        }
        Commands::VerifyReplay { replay_path } => {
            let verified = HeadlessMatch::verify_replay_file(roster, &replay_path)?;
            println!(
                "[wf_sim] VERIFIED OK: {} steps across {} turns matched bit-for-bit (Seed 0x{:08X}, Winner P{:?}).",
                verified.steps.len(),
                verified.total_turns,
                verified.seed,
                verified.winner_team
            );
        }
    }
    Ok(())
}
