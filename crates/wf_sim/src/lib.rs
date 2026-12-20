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

#![forbid(unsafe_code)]

//! Headless deterministic match simulator, 2-ply tactical lookahead AI planner,
//! action-stream replay verifier, and automated 102-match tournament benchmark suite
//! for *Wildfront Battlegrounds* (`v3.4.0`).

pub mod ai_planner;
pub mod roster_audit;
pub mod sim_engine;
pub mod tournament;

pub use ai_planner::{
    compute_attack_ev, evaluate_board, select_best_action, AiDifficulty, AttackEvSummary,
};
pub use roster_audit::{
    audit_roster_economy, card_benchmark_expected_damage, card_weighted_utility,
    export_roster_audit_csv, export_roster_audit_json, roster_audit_to_csv, roster_audit_to_json,
    CardEconometricRow, ContinentEconomyRow, LineageEconomyRow, RosterEconometricAudit,
};
pub use sim_engine::{
    HeadlessMatch, MatchReplayFile, RecordedActionStep, SimAction, SimEntity, TurnTelemetryPoint,
};
pub use tournament::{
    audit_all_archetype_pairings, audit_deck_list, audit_deck_matchup, audit_match_replay,
    audit_scenario_topology, build_balance_scorecard, build_tournament_deck, deck_audit_to_csv,
    deck_audit_to_json, export_balance_scorecard_csv, export_balance_scorecard_json,
    export_deck_audit_csv, export_deck_audit_json, export_head_to_head_csv,
    export_head_to_head_json, export_matchup_audit_csv, export_matchup_audit_json,
    export_meta_audit_csv, export_meta_audit_json, export_replay_audit_csv,
    export_replay_audit_json, export_topology_audit_csv, export_topology_audit_json,
    head_to_head_to_csv, head_to_head_to_json, matchup_audit_to_csv, matchup_audit_to_json,
    meta_audit_to_csv, meta_audit_to_json, replay_audit_to_csv, replay_audit_to_json,
    run_102_round_robin, run_head_to_head_series, scorecard_to_csv, scorecard_to_json,
    topology_audit_to_csv, topology_audit_to_json, ArchetypeStanding, BalanceScorecard,
    CombatClassMixRow, ContinentBalanceRow, DeckAuditSummary, DeckMatchupAudit, HeadToHeadGameRow,
    HeadToHeadSeriesReport, LineageBalanceRow, MatchSummaryRow, MetaArchetypeAudit,
    MetaArchetypeRow, ReplayTempoLogisticsAudit, ScenarioTopologyReport, TeamActionEconomy,
    TournamentReport, TurnLogisticsRow, UnitMatchupRow,
};
