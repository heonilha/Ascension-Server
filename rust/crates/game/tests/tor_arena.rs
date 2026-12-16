//! ToR 대전장 충돌 지형(data/ToR_ForestHill_Play.txt) 시험.
//! 파일은 클라이언트 저장소(2026GAME_PROJECT_UNIVERSITY)의 tools/ExportCollision.ps1이 만든다(손으로 고치지 않는다).
//! 맵을 다시 내보내면 장애물 수가 바뀌므로 수는 확인하지 않고, 대전장으로 쓸 수 있는지만 본다.

use asc_game::room_layout::{team_spawn_position_at, TERRAIN_RADIUS as R};
use asc_game::CollisionMap;
use asc_protocol::{Vec3, MAX_TEAMS, MAX_TEAM_PLAYERS};
use std::path::Path;

/// Scripts/RunTorArena.ps1의 --match-base-radius
const BASE_RADIUS: f32 = 600.0;

fn load() -> CollisionMap {
    CollisionMap::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../data/ToR_ForestHill_Play.txt")).expect("map loads")
}

fn at(x: f32, y: f32) -> Vec3 {
    Vec3 { x, y, z: 92.0 }
}

#[test]
fn tor_arena_team_starts_are_open() {
    let map = load();
    assert!(!map.blocked(at(0.0, 0.0), R), "시작 자리(원점)가 막힘");
    for team in 1..=MAX_TEAMS as u8 {
        for member in 0..MAX_TEAM_PLAYERS {
            let p = team_spawn_position_at(team, member as usize, BASE_RADIUS);
            let (x, y) = (p.x, p.y); // 묶음(packed) 구조체라 복사해서 쓴다
            assert!(!map.blocked(at(x, y), R), "팀 {team} {member}번 시작 자리 ({x}, {y})가 막힘");
        }
    }
}

#[test]
fn tor_arena_edge_walls_close_the_field() {
    // 12.16부터 맵 전체(지표면 격자): 걸어서 닿는 곳 바깥은 막혀 있고, 가장자리 벽은 지형 끝(약 340m)에 있다.
    // 어느 방향으로든 시작 자리에서 600m 직선은 막힌 곳을 지난다
    let map = load();
    for (x, y) in [(60000.0, 0.0), (-60000.0, 0.0), (0.0, 60000.0), (0.0, -60000.0)] {
        assert!(map.line_blocked(at(0.0, 0.0), at(x, y)), "({x}, {y}) 방향이 열려 있음");
    }
}

#[test]
fn tor_arena_has_no_camps_or_rift() {
    let layout = asc_game::field::FieldLayout::from_map(Some(&load()));
    assert!(layout.camps.is_empty() && layout.bushes.is_empty() && !layout.has_rift());
}
