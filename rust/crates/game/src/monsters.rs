//! PvE 방 하나의 몬스터와 플레이어 검기(투사체) 시뮬레이션.
//!
//! 1인 데모(클라이언트 CombatLab.cpp의 ACLEnemy·ACLBladeWave·TickSurvival)의 규칙을 서버로 옮긴 것이다.
//! - 종류: 0 망령 검병(부채꼴 베기), 1 폭주 망령(직선 돌진), 2 망령 지휘관(2연속 베기, 경직에 끊기지 않음)
//! - 추적: 가장 가까운 살아 있는 플레이어. 정면이 막히면 ±45·±90·±135도로 돌아간다.
//! - 캠프 몬스터(매치 필드): 공격받기 전에는 제자리에 서 있다. 맞으면 그 캠프 전체가 공격한 사람을 쫓고,
//!   캠프에서 너무 멀어지거나 대상을 놓치면 제자리로 돌아가 체력을 채운다(돌아가는 동안은 맞지 않는다).
//!   다 잡힌 캠프는 잠시 뒤 다시 채워진다.
//! - 피격: 경직 중 넉백(지형에 막히면 멈춤), 0.35초 동안은 다시 경직되지 않는다. 지휘관 외에는 예고가 끊긴다.
//! - 증원: 주기적 증원 + 목표 수 보충 + 60초마다 지휘관, 층당 최대 48마리.
//! - 검기: 가까운 순서로 관통하고 같은 몬스터를 두 번 맞히지 않는다. 벽에 막히고, 기둥 뒤 몬스터는 맞지 않는다.
//!
//! - v21 새 계열(종류 4~11, `monster_families.rs`): 야수 무리·골렘·정령·독거미와 각 정예. 망령 3종(0~2)은 기준 기록 비교용으로 남긴다.
//!
//! 네트워크를 모른다. 방이 `update`를 부르고, 생긴 일(`MonsterEvents`)을 패킷으로 바꿔 보낸다.
//! 플레이어에게 가는 피해는 여기서 정하지 않는다: 예고(`Tell`)와 돌진 접촉(`DashTouch`)을 알리면
//! 방이 회피 무적·지연 보정 판정을 거쳐 확정한다.
//!
//! 계산 순서는 C++ 원본(`src/game/Monsters.cpp`)과 같게 둔다. 증원을 끈 시나리오는 두 구현의 결과가
//! 비트 단위로 같은지 `tests/golden.rs`가 비교한다(증원은 난수 구현이 달라 규칙만 시험한다).

use crate::collision::CollisionMap;
use crate::field::CampSpot;
use crate::rng::Rng;
use crate::room_layout::{ARENA_HALF_DEPTH, ARENA_HALF_WIDTH, WORLD_HALF_DEPTH, WORLD_HALF_WIDTH};
use asc_movement::{Vec2, GROUND_Z};
use asc_protocol::{MonsterState, Vec3, MAX_MATCH_MONSTERS, MAX_MONSTERS};
use std::collections::HashMap;
use std::sync::Arc;

#[path = "monster_families.rs"]
mod families;
pub use families::family;

/// 몬스터 수치. 배열은 종류별 [검병, 폭주, 지휘관].
pub mod tuning {
    pub const MAX_HP: [f32; 3] = [50.0, 70.0, 150.0];
    /// 몬스터 캡슐 반지름
    pub const RADIUS: f32 = 35.0;
    pub const CHASE_SPEED: f32 = 220.0;
    /// 이 거리 앞까지 막혔는지 본다
    pub const STEER_PROBE: f32 = 110.0;
    pub const STEER_RADIUS: f32 = 30.0;
    // 베기(검병·지휘관)
    /// 이 거리 안이면 예고 시작
    pub const ARC_TRIGGER: f32 = 155.0;
    pub const ARC_RANGE: f32 = 180.0;
    pub const ARC_HALF_ANGLE: f32 = 55.0;
    pub const ARC_TELL_MS: u32 = 600;
    pub const ARC_SECOND_TELL_MS: u32 = 450;
    pub const ARC_DAMAGE: [f32; 3] = [10.0, 0.0, 16.0];
    pub const ARC_RECOVER_MS: [u32; 3] = [800, 0, 1500];
    // 돌진(폭주 망령)
    pub const CHARGE_TRIGGER: f32 = 360.0;
    pub const CHARGE_TELL_MS: u32 = 900;
    pub const DASH_MS: u32 = 500;
    pub const DASH_RECOVER_MS: u32 = 1200;
    pub const DASH_SPEED: f32 = 1200.0;
    /// 돌진 중 이 거리 안의 플레이어가 맞는다
    pub const DASH_HIT_DISTANCE: f32 = 105.0;
    pub const DASH_DAMAGE: f32 = 15.0;
    // 피격 반응
    pub const STAGGER_MS: u32 = 160;
    pub const ELITE_STAGGER_MS: u32 = 80;
    pub const REACTION_COOLDOWN_MS: u32 = 350;
    pub const ELITE_KNOCKBACK: f32 = 15.0;
    pub const KNOCKBACK_PER_DAMAGE: f32 = 1.5;
    pub const KNOCKBACK_MIN: f32 = 25.0;
    pub const KNOCKBACK_MAX: f32 = 65.0;
    // 증원(생존 모드 규칙)
    pub const SPAWN_MIN_DISTANCE: f32 = 650.0;
    pub const SPAWN_MAX_DISTANCE: f32 = 1250.0;
    /// 다른 몬스터와 이 이상 떨어져 생긴다
    pub const SPAWN_SEPARATION: f32 = 160.0;
    pub const SPAWN_CLEAR_RADIUS: f32 = 45.0;
    /// 다른 플레이어 바로 옆에는 생기지 않는다
    pub const SPAWN_PLAYER_DISTANCE: f32 = 400.0;
    // 검기
    pub const WAVE_SPEED: f32 = 1400.0;
    /// 검기 반지름에 더하는 몬스터 몸 크기
    pub const WAVE_HIT_PADDING: f32 = 32.0;
    pub const WAVE_WALL_RADIUS: f32 = 15.0;
    // 기본 공격(근접 베기): 공격자 앞 부채꼴. 클라이언트 ACLHero::AttackRange·AttackHalfAngle과 같다
    pub const SLASH_RANGE: f32 = 190.0;
    pub const SLASH_HALF_ANGLE: f32 = 50.0;
    // 황금 고블린(임시 수치, 기획안 "황금 고블린"). 플레이어를 보면 플레이어(450cm/s)보다 살짝 빠르게 도망친다.
    // 계속 도망치면 못 잡으므로 몇 초 달린 뒤 잠깐 헐떡인다(이때와 경직 중에 잡는다).
    pub const GOBLIN_KIND: u8 = 3;
    pub const GOBLIN_HP: f32 = 300.0;
    pub const GOBLIN_SPEED: f32 = 480.0;
    /// 이 거리 안에 플레이어가 보이면 도망친다
    pub const GOBLIN_SIGHT: f32 = 1500.0;
    pub const GOBLIN_RUN_MS: u32 = 4000;
    pub const GOBLIN_REST_MS: u32 = 2000;
    /// 맵 끝에서 이만큼 안쪽부터는 가운데로 꺾어 도망친다
    pub const GOBLIN_EDGE_MARGIN: f32 = 3000.0;
    // 캠프(임시 수치)
    /// 다 잡힌 캠프가 다시 채워질 때까지
    pub const CAMP_RESPAWN_MS: u32 = 30_000;
    /// 캠프 중심에서 이보다 멀어지면 돌아간다
    pub const CAMP_LEASH: f32 = 1400.0;
    /// 쫓던 대상이 이보다 멀어지면 놓친다
    pub const CAMP_LOSE_DISTANCE: f32 = 1600.0;
    /// 제자리로 돌아가는 속도
    pub const RETURN_SPEED: f32 = 360.0;
}
use tuning as t;

const PI: f32 = std::f32::consts::PI;
const DEGREES: f32 = 180.0 / PI;

fn distance(ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    (ax - bx).hypot(ay - by)
}

#[derive(Clone, Debug)]
pub struct Monster {
    pub id: u16,
    pub kind: u8,
    /// Idle·Chase·Tell·Dash·Recover (경직은 따로 겹친다)
    pub phase: MonsterState,
    pub x: f32,
    pub y: f32,
    /// 도
    pub yaw: f32,
    pub hp: f32,
    /// 지금 단계가 끝나는 시각
    pub deadline_ms: u32,
    // 예고·돌진 방향
    pub dir_x: f32,
    pub dir_y: f32,
    /// 지휘관의 몇 번째 베기인가
    pub strike: u8,
    pub stagger_until_ms: u32,
    pub reaction_ready_ms: u32,
    pub knock_x: f32,
    pub knock_y: f32,
    pub knock_remaining: f32,
    /// 이번 돌진에 이미 맞은 플레이어
    pub dash_hits: Vec<u32>,
    pub max_hp: f32,
    /// 공격 피해 배율(균열 보스 등). 1 = 기본
    pub power: f32,
    /// 0 필드, 1 균열 전투장. 같은 구역의 플레이어만 노린다
    pub zone: u8,
    /// 캠프 몬스터의 제자리. `None`이면 생존 모드 몬스터(항상 가장 가까운 플레이어를 쫓는다)
    pub home: Option<(f32, f32)>,
    /// 속한 캠프 번호
    pub camp: Option<usize>,
    /// 캠프 몬스터가 쫓는 플레이어
    pub aggro: Option<u32>,
    /// 제자리로 돌아가는 중(맞지 않는다)
    pub returning: bool,
    /// 둔화(스킬): 이 시각까지 이동 속도에 slow_factor를 곱한다
    pub slow_until_ms: u32,
    pub slow_factor: f32,
    /// v21 무리 번호(야수: 같은 번호끼리 우두머리 포효·도주를 나눈다)
    pub pack: Option<u32>,
    /// v21 포효 효과가 끝나는 시각(예고·빈틈이 빨라진다)
    pub frenzy_until_ms: u32,
    /// v21 우두머리를 잃은 무리: 피해 감소
    pub routed: bool,
    /// v21 이 시각까지 플레이어에게서 도망친다
    pub flee_until_ms: u32,
    /// v21 특수 행동(포효·순간이동·독 장판) 준비 시각
    pub skill_ready_ms: u32,
    /// v21 두 번째 특수 행동(정령 구체·거미줄) 준비 시각
    pub skill2_ready_ms: u32,
    /// v21 골렘 정예 코어 노출(추가 피해)이 끝나는 시각
    pub exposed_until_ms: u32,
    /// v21 예고가 끝날 때 할 공격
    pub pending: Strike,
}

impl Monster {
    /// 맞을 수 있는가(제자리로 돌아가는 중·땅속 매복 중에는 맞지 않는다)
    pub fn hittable(&self) -> bool {
        !self.returning && self.phase != MonsterState::Burrowed
    }

    /// 클라이언트에 보여 줄 상태(경직이 단계보다 우선한다).
    pub fn shown_state(&self, now_ms: u32) -> MonsterState {
        if now_ms < self.stagger_until_ms {
            MonsterState::Stagger
        } else {
            self.phase
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonsterPlayer {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub alive: bool,
    /// 0 필드, 1 균열 전투장
    pub zone: u8,
}

/// v21 새 계열 공격의 모양. 방이 이것으로 판정을 만든다(망령 3종은 `Legacy`: 종류로 정한다).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Strike {
    Legacy,
    /// 몬스터 앞 부채꼴(물기·내려치기): 중심 사이 거리, 반각(도)
    Arc { range: f32, half_angle: f32, damage: f32 },
    /// 바닥 원(골렘 정예 내려찍기)
    Slam { x: f32, y: f32, radius: f32, damage: f32 },
    /// 날아가는 구체(정령)·거미줄(정예 독거미, 맞으면 둔화). x·y = 목표 지점
    Bolt { x: f32, y: f32, radius: f32, damage: f32, web: bool },
    /// 독 장판(독거미): 떨어진 자리에 남는다
    Pool { x: f32, y: f32, radius: f32 },
    /// 포효(야수 우두머리): 피해 없음
    Howl { radius: f32 },
    /// 순간이동(정예 정령): 몬스터의 새 자리
    Blink,
}

/// 공격 예고 시작(`hit_ms`에 베기 명중 또는 돌진 출발) 또는 취소(`cancel`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tell {
    pub monster_id: u16,
    pub kind: u8,
    pub cancel: bool,
    pub x: f32,
    pub y: f32,
    pub yaw: f32,
    pub start_ms: u32,
    pub hit_ms: u32,
    /// 피해 배율(`Monster::power`)
    pub power: f32,
    /// v21 공격 모양(망령은 `Legacy`)
    pub strike: Strike,
}

impl Tell {
    fn canceled(monster: &Monster) -> Tell {
        Tell { monster_id: monster.id, kind: monster.kind, cancel: true, x: 0.0, y: 0.0, yaw: 0.0, start_ms: 0, hit_ms: 0, power: monster.power, strike: Strike::Legacy }
    }
}

/// 돌진하는 몬스터가 플레이어에 닿았다.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DashTouch {
    pub monster_id: u16,
    pub player_id: u32,
    pub x: f32,
    pub y: f32,
    pub power: f32,
}

/// 몬스터가 피해를 입었다(`hp_after` 0 = 사망).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub monster_id: u16,
    /// 0 망령 검병, 1 폭주 망령, 2 망령 지휘관(처치 경험치 계산용)
    pub kind: u8,
    pub attacker_id: u32,
    pub damage: f32,
    pub hp_after: f32,
    pub x: f32,
    pub y: f32,
    /// v17: 치명타였다
    pub crit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaveEnd {
    pub wave_id: u32,
    pub x: f32,
    pub y: f32,
}

/// `update`·피해 처리 중에 생긴 일. 방이 읽어 패킷과 공격 판정으로 바꾼다.
#[derive(Debug, Default)]
pub struct MonsterEvents {
    /// 일어난 순서대로 쌓인다: 같은 틱에 예고를 시작하고 곧바로 맞아 끊길 수 있으므로 순서를 지켜 처리해야 한다.
    pub tells: Vec<Tell>,
    pub dash_touches: Vec<DashTouch>,
    pub hits: Vec<Hit>,
    pub wave_ends: Vec<WaveEnd>,
}

impl MonsterEvents {
    pub fn clear(&mut self) {
        self.tells.clear();
        self.dash_touches.clear();
        self.hits.clear();
        self.wave_ends.clear();
    }
}

/// 범위 판정 모양(기본 공격·스킬). 거리는 몬스터 중심 기준(클라이언트 스킬 판정과 같다)
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Area {
    /// 앞 부채꼴: 거리, 반각(도)
    Cone { range: f32, half_angle: f32 },
    /// 원: 반경
    Circle { radius: f32 },
    /// 앞 직선: 길이, 반폭(몬스터 몸 35cm를 더해 본다)
    Line { length: f32, half_width: f32 },
}

/// 예약한 범위 판정: 명중 시각에 그 자리·방향의 모양 안 몬스터를 모두 친다(벽 너머는 맞지 않는다).
struct Slash {
    owner_id: u32,
    /// 스킬 시전 번호(0 = 기본 공격). 회피로 취소할 때 쓴다
    tag: u32,
    area: Area,
    x: f32,
    y: f32,
    dir_x: f32,
    dir_y: f32,
    damage: f32,
    hit_ms: u32,
    stagger_ms: u32,
    /// 마법 피해(지능 계열 스킬). 몬스터 약점에만 쓴다
    magic: bool,
}

/// 몬스터 약점(기획 12.05 D-15, T7): 정령(폭주 망령, 종류 1) = 물리 약점, 골렘 정예(지휘관, 종류 2) = 마법 약점. 약점이면 1.5배
pub const WEAKNESS_SCALE: f32 = 1.5;
/// v21: 골렘(6·7) = 마법 약점, 정령(8·9) = 물리 약점
pub fn weakness_scale(kind: u8, magic: bool) -> f32 {
    match (kind, magic) {
        (1, false) | (2, true) | (6 | 7, true) | (8 | 9, false) => WEAKNESS_SCALE,
        _ => 1.0,
    }
}

struct Wave {
    id: u32,
    owner_id: u32,
    x: f32,
    y: f32,
    dir_x: f32,
    dir_y: f32,
    damage: f32,
    radius: f32,
    pierces: i32,
    end_ms: u32,
    hit_monsters: Vec<u16>,
}

/// 지형 검사 묶음. 지형이 없으면(지형 끔) 맵 범위만 지킨다.
#[derive(Clone, Copy)]
struct Terrain<'a>(Option<&'a CollisionMap>);

impl Terrain<'_> {
    /// 이동 범위(반폭, 반높이). 지형이 있으면 필드 + 균열 전투장 전체(필드 경계는 벽이 막는다), 없으면 필드만.
    fn half(self) -> (f32, f32) {
        if self.0.is_some() {
            (WORLD_HALF_WIDTH, WORLD_HALF_DEPTH)
        } else {
            (ARENA_HALF_WIDTH, ARENA_HALF_DEPTH)
        }
    }

    /// 단단한 장애물 또는 맵 밖
    fn overlaps(self, x: f32, y: f32, radius: f32) -> bool {
        let (half_width, half_depth) = self.half();
        if x.abs() > half_width - radius || y.abs() > half_depth - radius {
            return true;
        }
        self.0.is_some_and(|map| map.solid_overlap(Vec2 { x, y }, radius))
    }

    fn sweep_blocked(self, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> bool {
        let length = distance(x0, y0, x1, y1);
        let steps = ((length / 10.0).ceil() as i32).max(1);
        (1..=steps).any(|i| {
            let t = i as f32 / steps as f32;
            self.overlaps(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, radius)
        })
    }

    fn push_out(self, x: &mut f32, y: &mut f32, radius: f32) {
        if let Some(map) = self.0 {
            let mut p = Vec2 { x: *x, y: *y };
            if map.push_out_solid(&mut p, radius) {
                *x = p.x;
                *y = p.y;
            }
        }
        let (half_width, half_depth) = self.half();
        *x = x.clamp(-half_width + radius, half_width - radius);
        *y = y.clamp(-half_depth + radius, half_depth - radius);
    }

    fn line_of_sight(self, x0: f32, y0: f32, x1: f32, y1: f32) -> bool {
        self.0.is_none_or(|map| !map.line_blocked(Vec3 { x: x0, y: y0, z: GROUND_Z }, Vec3 { x: x1, y: y1, z: GROUND_Z }))
    }
}

struct Camp {
    spot: CampSpot,
    /// 다 잡혔다: 이 시각에 다시 채운다
    respawn_at_ms: Option<u32>,
}

pub struct MonsterField {
    map: Option<Arc<CollisionMap>>,
    camps: Vec<Camp>,
    rng: Rng,
    monsters: Vec<Monster>,
    waves: Vec<Wave>,
    slashes: Vec<Slash>,
    next_monster_id: u16,
    next_wave_id: u32,
    start_ms: u32,
    reinforcement_ready_ms: u32,
    refill_ready_ms: u32,
    elite_ready_ms: u32,
    total_spawned: u32,
    total_killed: u32,
    spawning: bool,
    /// 플레이어별 몬스터 피해 배율(특성 몬스터 학살자). 없으면 1
    damage_scale: HashMap<u32, f32>,
    /// v17 치명타: 플레이어별 (확률, 배율). 없으면 치명타 없음(C++ 원본·기준 기록과 같다)
    crit: HashMap<u32, (f32, f32)>,
    /// 증원을 망령 3종으로(시험용). 기본은 v21 새 계열
    legacy_spawning: bool,
    /// 증원 무리 번호(캠프 번호와 겹치지 않게 크게 시작)
    next_pack: u32,
}

impl MonsterField {
    /// 증원을 망령 3종(0~2)으로 되돌린다(예전 규칙 시험용)
    pub fn set_legacy_spawning(&mut self, legacy: bool) {
        self.legacy_spawning = legacy;
    }

    /// v21 새 계열 증원 한 번: 일반은 야수 무리(3)·골렘·정령·독거미 중 하나, 정예는 우두머리(+야수 3)·골렘 정예·정령 정예·독거미 정예 중 하나
    fn spawn_family(&mut self, elite: bool, x: f32, y: f32, now_ms: u32) {
        let roll = self.rng.range(0.0, 1.0);
        let kind = if elite {
            [family::ALPHA, family::GOLEM_ELITE, family::SPIRIT_ELITE, family::SPIDER_ELITE][((roll * 4.0) as usize).min(3)]
        } else if roll < 0.35 {
            family::BEAST
        } else if roll < 0.55 {
            family::GOLEM
        } else if roll < 0.8 {
            family::SPIRIT
        } else {
            family::SPIDER
        };
        let pack = self.next_pack;
        self.next_pack = self.next_pack.wrapping_add(1);
        self.spawn_at(kind, x, y, now_ms).pack = Some(pack);
        if kind == family::BEAST || kind == family::ALPHA {
            // 무리: 둘레 1.2m에 야수를 더 놓는다(막힌 자리는 건너뛴다)
            for k in 0..3 {
                if kind == family::BEAST && k == 2 {
                    break; // 일반 무리는 모두 3마리
                }
                if self.monsters.len() >= MAX_MONSTERS as usize {
                    break;
                }
                let angle = k as f32 * 2.0 * PI / 3.0 + 0.5;
                let (bx, by) = (x + 120.0 * angle.cos(), y + 120.0 * angle.sin());
                if self.terrain().overlaps(bx, by, t::SPAWN_CLEAR_RADIUS) {
                    continue;
                }
                self.spawn_at(family::BEAST, bx, by, now_ms).pack = Some(pack);
            }
        }
    }

    /// `map`이 없으면(지형 끔) 맵 범위만 지킨다.
    pub fn new(map: Option<Arc<CollisionMap>>, seed: u32, now_ms: u32) -> MonsterField {
        MonsterField {
            map,
            camps: Vec::new(),
            rng: Rng::new(seed),
            monsters: Vec::new(),
            waves: Vec::new(),
            slashes: Vec::new(),
            next_monster_id: 1,
            next_wave_id: 1,
            start_ms: now_ms,
            reinforcement_ready_ms: now_ms.wrapping_add(2500),
            refill_ready_ms: now_ms.wrapping_add(1000),
            elite_ready_ms: now_ms.wrapping_add(60000),
            total_spawned: 0,
            total_killed: 0,
            spawning: true,
            damage_scale: HashMap::new(),
            crit: HashMap::new(),
            legacy_spawning: false,
            next_pack: 100_000,
        }
    }

    /// 이 플레이어가 몬스터에게 주는 모든 피해에 곱한다(1이면 지운다)
    /// v17 치명타 확률·배율(스탯이 바뀔 때). 확률 0이면 지운다
    pub fn set_crit(&mut self, player_id: u32, chance: f32, multiplier: f32) {
        if chance <= 0.0 {
            self.crit.remove(&player_id);
        } else {
            self.crit.insert(player_id, (chance, multiplier));
        }
    }

    pub fn set_damage_scale(&mut self, player_id: u32, scale: f32) {
        if (scale - 1.0).abs() < 1e-6 {
            self.damage_scale.remove(&player_id);
        } else {
            self.damage_scale.insert(player_id, scale);
        }
    }

    pub fn monsters(&self) -> &[Monster] {
        &self.monsters
    }

    pub fn monster(&self, id: u16) -> Option<&Monster> {
        self.monsters.iter().find(|m| m.id == id)
    }

    pub fn monster_mut(&mut self, id: u16) -> Option<&mut Monster> {
        self.monsters.iter_mut().find(|m| m.id == id)
    }

    pub fn wave_count(&self) -> usize {
        self.waves.len()
    }

    pub fn total_spawned(&self) -> u32 {
        self.total_spawned
    }

    pub fn total_killed(&self) -> u32 {
        self.total_killed
    }

    /// 증원을 켜거나 끈다(시험·`--pve-monsters 0`).
    pub fn set_spawning(&mut self, enabled: bool) {
        self.spawning = enabled;
    }

    fn terrain(&self) -> Terrain<'_> {
        Terrain(self.map.as_deref())
    }

    /// 원하는 자리에 몬스터를 놓는다(증원 규칙을 거치지 않는다). 증원도 자리를 정한 뒤 이 함수를 쓴다.
    pub fn spawn_at(&mut self, kind: u8, x: f32, y: f32, now_ms: u32) -> &mut Monster {
        let id = self.next_monster_id;
        self.next_monster_id = self.next_monster_id.wrapping_add(1);
        if self.next_monster_id == 0 {
            self.next_monster_id = 1; // 0은 "몬스터 아님"으로 쓴다
        }
        let kind = if kind <= 2 || family::is_family(kind) { kind } else { 0 };
        let max_hp = if family::is_family(kind) { family::MAX_HP[family::index(kind)] } else { t::MAX_HP[kind as usize] };
        self.total_spawned += 1;
        self.monsters.push(Monster {
            id,
            kind,
            phase: MonsterState::Chase,
            x,
            y,
            yaw: 0.0,
            hp: max_hp,
            deadline_ms: now_ms,
            dir_x: 1.0,
            dir_y: 0.0,
            strike: 0,
            stagger_until_ms: 0,
            reaction_ready_ms: 0,
            knock_x: 0.0,
            knock_y: 0.0,
            knock_remaining: 0.0,
            dash_hits: Vec::new(),
            max_hp,
            power: 1.0,
            zone: 0,
            home: None,
            camp: None,
            aggro: None,
            returning: false,
            slow_until_ms: 0,
            slow_factor: 1.0,
            pack: None,
            frenzy_until_ms: 0,
            routed: false,
            flee_until_ms: 0,
            skill_ready_ms: now_ms,
            skill2_ready_ms: now_ms,
            exposed_until_ms: 0,
            pending: Strike::Legacy,
        });
        if kind == family::SPIDER || kind == family::SPIDER_ELITE {
            self.monsters.last_mut().unwrap().phase = MonsterState::Burrowed;
        }
        self.monsters.last_mut().unwrap()
    }

    /// 몬스터 하나를 없앤다(균열 보스 정리 등). 예고 중이면 취소를 알린다.
    pub fn remove(&mut self, id: u16, events: &mut MonsterEvents) {
        if let Some(index) = self.monsters.iter().position(|m| m.id == id) {
            if self.monsters[index].phase == MonsterState::Tell {
                events.tells.push(Tell::canceled(&self.monsters[index]));
            }
            self.monsters.remove(index);
        }
    }

    /// 캠프를 등록하고 바로 채운다(매치 필드). 캠프 몬스터는 공격받기 전에는 움직이지 않는다.
    pub fn set_camps(&mut self, spots: &[CampSpot], now_ms: u32) {
        self.monsters.retain(|m| m.camp.is_none());
        self.camps = spots.iter().map(|spot| Camp { spot: spot.clone(), respawn_at_ms: None }).collect();
        for index in 0..self.camps.len() {
            self.fill_camp(index, now_ms);
        }
    }

    fn fill_camp(&mut self, index: usize, now_ms: u32) {
        let spot = self.camps[index].spot.clone();
        let count = spot.kinds.len().max(1);
        for (k, &kind) in spot.kinds.iter().enumerate() {
            if self.monsters.len() >= MAX_MATCH_MONSTERS as usize {
                return;
            }
            // 캠프 중심 둘레에 고르게. 막힌 자리면 조금씩 돌려 본다.
            let mut place = (spot.x, spot.y);
            for attempt in 0..12 {
                let angle = (k as f32 + attempt as f32 * 0.37) * 2.0 * PI / count as f32;
                let ring = spot.radius * if family::is_elite(kind) { 0.15 } else { 0.55 };
                let (x, y) = (spot.x + ring * angle.cos(), spot.y + ring * angle.sin());
                if !self.terrain().overlaps(x, y, t::SPAWN_CLEAR_RADIUS) {
                    place = (x, y);
                    break;
                }
            }
            let monster = self.spawn_at(kind, place.0, place.1, now_ms);
            monster.home = Some(place);
            monster.camp = Some(index);
            monster.pack = Some(index as u32);
            if monster.phase != MonsterState::Burrowed {
                monster.phase = MonsterState::Idle;
            }
            monster.yaw = (place.1 - spot.y).atan2(place.0 - spot.x) * DEGREES;
        }
    }

    fn update_camps(&mut self, now_ms: u32) {
        for index in 0..self.camps.len() {
            if self.monsters.iter().any(|m| m.camp == Some(index)) {
                continue;
            }
            match self.camps[index].respawn_at_ms {
                None => self.camps[index].respawn_at_ms = Some(now_ms.wrapping_add(t::CAMP_RESPAWN_MS)),
                Some(at) if now_ms >= at => {
                    self.camps[index].respawn_at_ms = None;
                    self.fill_camp(index, now_ms);
                }
                Some(_) => {}
            }
        }
    }

    /// 황금 고블린을 놓는다. 플레이어가 보이기 전에는 제자리에 있다.
    pub fn spawn_goblin(&mut self, x: f32, y: f32, now_ms: u32) -> u16 {
        let monster = self.spawn_at(0, x, y, now_ms);
        monster.kind = t::GOBLIN_KIND;
        monster.hp = t::GOBLIN_HP;
        monster.max_hp = t::GOBLIN_HP;
        monster.phase = MonsterState::Idle;
        monster.id
    }

    /// 한 틱 진행: 증원 → 몬스터 AI·이동 → 검기. `dt`는 초.
    pub fn update(&mut self, now_ms: u32, dt: f32, players: &[MonsterPlayer], events: &mut MonsterEvents) {
        if self.spawning {
            self.update_spawning(now_ms, players);
        }
        if !self.camps.is_empty() {
            self.update_camps(now_ms);
        }
        let terrain = Terrain(self.map.as_deref());
        let mut howls: Vec<families::Howl> = Vec::new();
        for monster in &mut self.monsters {
            if let Some(howl) = update_monster(terrain, monster, now_ms, dt, players, events) {
                howls.push(howl);
            }
        }
        for howl in &howls {
            families::frenzy(&mut self.monsters, howl);
        }
        self.separate();
        self.update_slashes(now_ms, events);
        self.update_waves(now_ms, dt, events); // 몬스터를 지울 수 있으므로 마지막에 한다
    }

    // ---- 증원 ----

    fn update_spawning(&mut self, now_ms: u32, players: &[MonsterPlayer]) {
        if !players.iter().any(|p| p.alive) {
            return;
        }
        let elapsed = now_ms.wrapping_sub(self.start_ms) as f32 / 1000.0;
        if now_ms >= self.reinforcement_ready_ms {
            self.spawn_batch((4 + (elapsed / 60.0) as i32).min(8), false, now_ms, players);
            self.reinforcement_ready_ms = now_ms.wrapping_add(((2.5 - elapsed / 240.0).max(1.5) * 1000.0) as u32);
        }
        if now_ms >= self.refill_ready_ms {
            let target = (12 + (elapsed / 30.0) as i32 * 2).min(28);
            self.spawn_batch((target - self.monsters.len() as i32).clamp(0, 4), false, now_ms, players);
            self.refill_ready_ms = now_ms.wrapping_add(1000);
        }
        if now_ms >= self.elite_ready_ms {
            self.spawn_batch(1, true, now_ms, players);
            self.elite_ready_ms = now_ms.wrapping_add(60000);
        }
    }

    fn spawn_batch(&mut self, count: i32, elite: bool, now_ms: u32, players: &[MonsterPlayer]) {
        let alive: Vec<MonsterPlayer> = players.iter().copied().filter(|p| p.alive).collect();
        if alive.is_empty() {
            return;
        }
        let elapsed = now_ms.wrapping_sub(self.start_ms) as f32 / 1000.0;

        // v21: 야수 무리는 마리 수만큼 증원 수를 쓴다(무리 하나 = 3)
        let mut extra = 0;
        for _ in 0..count {
            if extra > 0 {
                extra -= 1;
                continue;
            }
            if self.monsters.len() >= MAX_MONSTERS as usize {
                break;
            }
            for _attempt in 0..150 {
                // 플레이어 한 명을 골라 그 둘레 6.5~12.5m 고리 안에 놓는다.
                let anchor = alive[self.rng.index(alive.len())];
                let angle = self.rng.range(0.0, 2.0 * PI);
                let ring = self.rng.range(t::SPAWN_MIN_DISTANCE, t::SPAWN_MAX_DISTANCE);
                let (x, y) = (anchor.x + ring * angle.cos(), anchor.y + ring * angle.sin());
                if x.abs() > ARENA_HALF_WIDTH - 100.0 || y.abs() > ARENA_HALF_DEPTH - 100.0 {
                    continue;
                }
                if self.terrain().overlaps(x, y, t::SPAWN_CLEAR_RADIUS) {
                    continue;
                }
                if alive.iter().any(|p| distance(x, y, p.x, p.y) < t::SPAWN_PLAYER_DISTANCE) {
                    continue;
                }
                if self.monsters.iter().any(|m| distance(x, y, m.x, m.y) < t::SPAWN_SEPARATION) {
                    continue;
                }
                if self.legacy_spawning {
                    let kind = if elite {
                        2
                    } else if self.rng.range(0.0, 1.0) < (if elapsed < 120.0 { 0.25 } else { 0.5 }) {
                        1
                    } else {
                        0
                    };
                    self.spawn_at(kind, x, y, now_ms);
                } else {
                    let before = self.monsters.len();
                    self.spawn_family(elite, x, y, now_ms);
                    extra = (self.monsters.len() - before).saturating_sub(1);
                }
                break;
            }
        }
    }

    /// 서로 겹친 몬스터를 떼어 놓는다. 예고·돌진·경직 중인 몬스터는 자리를 지키고 다른 쪽이 비킨다.
    fn separate(&mut self) {
        fn movable(m: &Monster) -> bool {
            m.knock_remaining <= 0.0 && matches!(m.phase, MonsterState::Chase | MonsterState::Recover | MonsterState::Idle)
        }
        const MIN_DISTANCE: f32 = t::RADIUS * 2.0;
        let terrain = Terrain(self.map.as_deref());
        let monsters = &mut self.monsters;
        for i in 0..monsters.len() {
            for j in i + 1..monsters.len() {
                let (left, right) = monsters.split_at_mut(j);
                let (a, b) = (&mut left[i], &mut right[0]);
                let (mut dx, mut dy) = (b.x - a.x, b.y - a.y);
                if dx.abs() >= MIN_DISTANCE || dy.abs() >= MIN_DISTANCE {
                    continue;
                }
                let mut d = dx.hypot(dy);
                if d >= MIN_DISTANCE {
                    continue;
                }
                let (move_a, move_b) = (movable(a), movable(b));
                if !move_a && !move_b {
                    continue;
                }
                if d < 1e-3 {
                    // 완전히 겹쳤으면 아무 방향으로나
                    dx = 1.0;
                    dy = 0.0;
                    d = 1.0;
                }
                let push = MIN_DISTANCE - d.min(MIN_DISTANCE);
                let share_a: f32 = if move_a {
                    if move_b {
                        0.5
                    } else {
                        1.0
                    }
                } else {
                    0.0
                };
                a.x -= dx / d * push * share_a;
                a.y -= dy / d * push * share_a;
                b.x += dx / d * push * (1.0 - share_a);
                b.y += dy / d * push * (1.0 - share_a);
                if move_a {
                    terrain.push_out(&mut a.x, &mut a.y, t::RADIUS);
                }
                if move_b {
                    terrain.push_out(&mut b.x, &mut b.y, t::RADIUS);
                }
            }
        }
    }

    /// 몬스터 하나에 피해. 없는 id면 false.
    #[allow(clippy::too_many_arguments)]
    pub fn damage(&mut self, monster_id: u16, attacker_id: u32, damage: f32, push_x: f32, push_y: f32, now_ms: u32, events: &mut MonsterEvents) -> bool {
        self.damage_typed(monster_id, attacker_id, damage, false, push_x, push_y, now_ms, events)
    }

    /// 물리/마법을 구분한 피해(약점 1.5배)
    #[allow(clippy::too_many_arguments)]
    pub fn damage_typed(&mut self, monster_id: u16, attacker_id: u32, damage: f32, magic: bool, push_x: f32, push_y: f32, now_ms: u32, events: &mut MonsterEvents) -> bool {
        let Some(index) = self.monsters.iter().position(|m| m.id == monster_id) else {
            return false;
        };
        if !self.monsters[index].hittable() {
            return true; // 제자리로 돌아가는 중·땅속 매복 중에는 맞지 않는다
        }
        // 캠프 몬스터: 맞으면 그 캠프 전체가 공격한 사람을 쫓는다
        if let (Some(camp), true) = (self.monsters[index].camp, attacker_id != 0) {
            for other in &mut self.monsters {
                if other.camp == Some(camp) && !other.returning && other.aggro.is_none() {
                    other.aggro = Some(attacker_id);
                    if other.phase == MonsterState::Idle {
                        other.phase = MonsterState::Chase;
                    }
                }
            }
        }
        let mut damage = damage * self.damage_scale.get(&attacker_id).copied().unwrap_or(1.0) * weakness_scale(self.monsters[index].kind, magic);
        if now_ms < self.monsters[index].exposed_until_ms {
            damage *= family::EXPOSED_SCALE; // 골렘 정예 코어 노출
        }
        let mut crit = false;
        if let Some(&(chance, multiplier)) = self.crit.get(&attacker_id) {
            if self.rng.range(0.0, 1.0) < chance {
                crit = true;
                damage *= multiplier;
            }
        }
        let monster = &mut self.monsters[index];
        monster.hp = (monster.hp - damage).max(0.0);
        events.hits.push(Hit { monster_id: monster.id, kind: monster.kind, attacker_id, damage, hp_after: monster.hp, x: monster.x, y: monster.y, crit });

        if monster.hp <= 0.0 {
            if monster.phase == MonsterState::Tell {
                events.tells.push(Tell::canceled(monster));
            }
            let (kind, pack) = (monster.kind, monster.pack);
            self.monsters.remove(index);
            self.total_killed += 1;
            if let (family::ALPHA, Some(pack)) = (kind, pack) {
                families::rout(&mut self.monsters, pack, now_ms, events); // 우두머리를 잃은 무리는 약해지고 도망친다
            }
            return true;
        }
        if now_ms < monster.reaction_ready_ms {
            return true; // 방금 경직됐으면 피해만 받는다
        }
        if family::is_family(monster.kind) && family::is_elite(monster.kind) {
            return true; // v21 정예는 경직되지 않는다
        }

        let elite = monster.kind == 2;
        let duration = if elite { t::ELITE_STAGGER_MS } else { t::STAGGER_MS };
        monster.stagger_until_ms = now_ms.wrapping_add(duration);
        monster.reaction_ready_ms = now_ms.wrapping_add(t::REACTION_COOLDOWN_MS);
        let length = push_x.hypot(push_y);
        monster.knock_x = if length > 1e-3 { push_x / length } else { 0.0 };
        monster.knock_y = if length > 1e-3 { push_y / length } else { 0.0 };
        monster.knock_remaining = if elite { t::ELITE_KNOCKBACK } else { (damage * t::KNOCKBACK_PER_DAMAGE).clamp(t::KNOCKBACK_MIN, t::KNOCKBACK_MAX) };

        let telling = monster.phase == MonsterState::Tell;
        if monster.kind == t::GOBLIN_KIND {
            // 황금 고블린: 경직만 겹친다. 헐떡이는 시간·도망 시간은 그대로(맞아서 쉬는 시간이 줄지 않게)
            return true;
        }
        if !elite {
            // 검병·폭주 망령: 하던 공격이 끊기고 경직이 끝나면 다시 추적한다.
            if telling {
                events.tells.push(Tell::canceled(monster));
            }
            monster.phase = MonsterState::Recover;
            monster.deadline_ms = monster.stagger_until_ms;
            monster.strike = 0;
        } else {
            // 지휘관: 끊기지 않고 경직 시간만큼 늦어진다. 예고 중이면 새 명중 시각으로 다시 알린다.
            monster.deadline_ms = monster.deadline_ms.wrapping_add(duration);
            if telling {
                events.tells.push(Tell::canceled(monster));
                events.tells.push(Tell {
                    monster_id: monster.id,
                    kind: monster.kind,
                    cancel: false,
                    x: monster.x,
                    y: monster.y,
                    yaw: monster.yaw,
                    start_ms: now_ms,
                    hit_ms: monster.deadline_ms,
                    power: monster.power,
                    strike: Strike::Legacy,
                });
            }
        }
        true
    }

    // ---- 검기 ----

    /// 검기 발사. 만든 검기 id를 돌려준다.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_wave(&mut self, owner_id: u32, x: f32, y: f32, yaw_degrees: f32, damage: f32, radius: f32, pierces: i32, life_ms: u32, now_ms: u32) -> u32 {
        let id = self.next_wave_id;
        self.next_wave_id = self.next_wave_id.wrapping_add(1);
        self.waves.push(Wave {
            id,
            owner_id,
            x,
            y,
            dir_x: (yaw_degrees / DEGREES).cos(),
            dir_y: (yaw_degrees / DEGREES).sin(),
            damage,
            radius,
            pierces: pierces.max(1),
            end_ms: now_ms.wrapping_add(life_ms),
            hit_monsters: Vec::new(),
        });
        id
    }

    /// 기본 공격을 예약한다. `hit_ms`(서버 시각)가 지난 첫 틱에 판정한다.
    pub fn queue_slash(&mut self, owner_id: u32, x: f32, y: f32, yaw_degrees: f32, damage: f32, hit_ms: u32) {
        let area = Area::Cone { range: t::SLASH_RANGE, half_angle: t::SLASH_HALF_ANGLE };
        self.queue_area(owner_id, 0, area, x, y, yaw_degrees, damage, hit_ms, 0);
    }

    /// 범위 판정을 예약한다(스킬). `tag`가 0이 아니면 `cancel_pending`으로 취소할 수 있다.
    #[allow(clippy::too_many_arguments)]
    pub fn queue_area(&mut self, owner_id: u32, tag: u32, area: Area, x: f32, y: f32, yaw_degrees: f32, damage: f32, hit_ms: u32, stagger_ms: u32) {
        self.queue_area_typed(owner_id, tag, area, x, y, yaw_degrees, damage, false, hit_ms, stagger_ms);
    }

    /// 물리/마법을 구분한 범위 판정 예약
    #[allow(clippy::too_many_arguments)]
    pub fn queue_area_typed(&mut self, owner_id: u32, tag: u32, area: Area, x: f32, y: f32, yaw_degrees: f32, damage: f32, magic: bool, hit_ms: u32, stagger_ms: u32) {
        let radians = yaw_degrees / DEGREES;
        self.slashes.push(Slash { owner_id, tag, area, x, y, dir_x: radians.cos(), dir_y: radians.sin(), damage, hit_ms, stagger_ms, magic });
    }

    /// 그 사람의 아직 판정하지 않은 스킬 범위를 지운다(회피로 시전이 끊김)
    pub fn cancel_pending(&mut self, owner_id: u32) -> usize {
        let before = self.slashes.len();
        self.slashes.retain(|s| s.owner_id != owner_id || s.tag == 0);
        before - self.slashes.len()
    }

    /// 범위 안 몬스터 id(살아 있고 벽에 가리지 않음)
    pub fn monsters_in(&self, area: Area, x: f32, y: f32, dir_x: f32, dir_y: f32) -> Vec<u16> {
        let terrain = Terrain(self.map.as_deref());
        self.monsters
            .iter()
            .filter(|m| m.hittable() && area_contains(area, x, y, dir_x, dir_y, m.x, m.y) && terrain.line_of_sight(x, y, m.x, m.y))
            .map(|m| m.id)
            .collect()
    }

    /// 경직(스킬): 그 시간 동안 멈춘다. 예고 중이던 공격은 끊긴다(지휘관은 공격 시각만 늦춘다)
    pub fn stagger(&mut self, monster_id: u16, ms: u32, now_ms: u32, events: &mut MonsterEvents) {
        let Some(monster) = self.monsters.iter_mut().find(|m| m.id == monster_id) else { return };
        if ms == 0 || monster.hp <= 0.0 || !monster.hittable() || (family::is_family(monster.kind) && family::is_elite(monster.kind)) {
            return; // v21 정예·매복 중에는 경직되지 않는다
        }
        let until = now_ms.wrapping_add(ms);
        if (until.wrapping_sub(monster.stagger_until_ms) as i32) > 0 {
            monster.stagger_until_ms = until;
        }
        if monster.kind == t::GOBLIN_KIND {
            return;
        }
        if monster.kind == 2 {
            monster.deadline_ms = monster.deadline_ms.wrapping_add(ms);
            return;
        }
        if monster.phase == MonsterState::Tell {
            events.tells.push(Tell::canceled(monster));
        }
        monster.phase = MonsterState::Recover;
        monster.deadline_ms = monster.stagger_until_ms;
        monster.strike = 0;
    }

    /// 도발(거대화): 반경 안 캠프 몬스터가 그 플레이어를 쫓는다. 도발한 수를 돌려준다
    pub fn taunt(&mut self, x: f32, y: f32, radius: f32, player_id: u32) -> usize {
        let mut count = 0;
        for monster in &mut self.monsters {
            if monster.camp.is_some() && monster.hittable() && distance(monster.x, monster.y, x, y) <= radius {
                monster.aggro = Some(player_id);
                if monster.phase == MonsterState::Idle {
                    monster.phase = MonsterState::Chase;
                }
                count += 1;
            }
        }
        count
    }

    /// 둔화(스킬): `ms` 동안 이동 속도 × `factor`
    pub fn slow(&mut self, monster_id: u16, factor: f32, ms: u32, now_ms: u32) {
        if let Some(monster) = self.monsters.iter_mut().find(|m| m.id == monster_id) {
            monster.slow_factor = factor.clamp(0.05, 1.0);
            monster.slow_until_ms = now_ms.wrapping_add(ms);
        }
    }

    /// 밀쳐내기(스킬): 다음 경직 동안 `distance`만큼 민다(지형에 막히면 거기까지)
    pub fn push(&mut self, monster_id: u16, dir_x: f32, dir_y: f32, distance: f32) {
        if let Some(monster) = self.monsters.iter_mut().find(|m| m.id == monster_id) {
            let length = dir_x.hypot(dir_y);
            if length > 1e-3 {
                monster.knock_x = dir_x / length;
                monster.knock_y = dir_y / length;
                monster.knock_remaining = distance;
            }
        }
    }

    fn update_slashes(&mut self, now_ms: u32, events: &mut MonsterEvents) {
        if self.slashes.is_empty() {
            return;
        }
        let mut index = 0;
        while index < self.slashes.len() {
            if (now_ms.wrapping_sub(self.slashes[index].hit_ms) as i32) < 0 {
                index += 1;
                continue;
            }
            let slash = self.slashes.swap_remove(index);
            let terrain = Terrain(self.map.as_deref());
            let targets: Vec<u16> = self
                .monsters
                .iter()
                .filter(|m| {
                    area_contains(slash.area, slash.x, slash.y, slash.dir_x, slash.dir_y, m.x, m.y) && terrain.line_of_sight(slash.x, slash.y, m.x, m.y)
                })
                .map(|m| m.id)
                .collect();
            for id in targets {
                if self.damage_typed(id, slash.owner_id, slash.damage, slash.magic, slash.dir_x, slash.dir_y, now_ms, events) && slash.stagger_ms > 0 {
                    self.stagger(id, slash.stagger_ms, now_ms, events);
                }
            }
        }
    }

    fn update_waves(&mut self, now_ms: u32, dt: f32, events: &mut MonsterEvents) {
        struct Contact {
            monster_id: u16,
            /// 이번 구간에서 검기가 그 몬스터에 닿기 시작하는 거리
            entry: f32,
        }
        let mut contacts: Vec<Contact> = Vec::new();

        let mut index = 0;
        while index < self.waves.len() {
            let terrain = Terrain(self.map.as_deref());
            let wave = &self.waves[index];
            // 이번 틱에 갈 구간. 벽이나 맵 끝에 막히면 그 앞에서 멈춘다.
            let mut length = t::WAVE_SPEED * dt;
            let mut blocked = false;
            let mut s = 10.0f32;
            while s <= length {
                let (x, y) = (wave.x + wave.dir_x * s, wave.y + wave.dir_y * s);
                let (half_width, half_depth) = terrain.half();
                let outside = x.abs() > half_width || y.abs() > half_depth;
                if outside || terrain.0.is_some_and(|map| map.blocked(Vec3 { x, y, z: GROUND_Z }, t::WAVE_WALL_RADIUS)) {
                    blocked = true;
                    length = s - 10.0;
                    break;
                }
                s += 10.0;
            }
            let (end_x, end_y) = (wave.x + wave.dir_x * length, wave.y + wave.dir_y * length);

            // 구간에 걸친 몬스터를 가까운 순서로. 이미 맞힌 몬스터와 기둥 뒤 몬스터는 뺀다.
            contacts.clear();
            let reach = wave.radius + t::WAVE_HIT_PADDING;
            for monster in &self.monsters {
                if wave.hit_monsters.contains(&monster.id) || monster.phase == MonsterState::Burrowed {
                    continue;
                }
                let (offset_x, offset_y) = (monster.x - wave.x, monster.y - wave.y);
                let along = offset_x * wave.dir_x + offset_y * wave.dir_y;
                let nearest = along.clamp(0.0, length);
                let (gap_x, gap_y) = (offset_x - wave.dir_x * nearest, offset_y - wave.dir_y * nearest);
                if gap_x * gap_x + gap_y * gap_y > reach * reach || !terrain.line_of_sight(wave.x, wave.y, monster.x, monster.y) {
                    continue;
                }
                let side_squared = (offset_x * offset_x + offset_y * offset_y - along * along).max(0.0);
                contacts.push(Contact { monster_id: monster.id, entry: (along - (reach * reach - side_squared).max(0.0).sqrt()).clamp(0.0, length) });
            }
            contacts.sort_by(|a, b| a.entry.partial_cmp(&b.entry).unwrap_or(std::cmp::Ordering::Equal).then(a.monster_id.cmp(&b.monster_id)));

            let mut spent = false;
            let (mut stop_x, mut stop_y) = (end_x, end_y);
            let (wave_id, owner_id, damage, dir_x, dir_y, start_x, start_y) = (wave.id, wave.owner_id, wave.damage, wave.dir_x, wave.dir_y, wave.x, wave.y);
            for contact in &contacts {
                self.waves[index].hit_monsters.push(contact.monster_id);
                self.damage(contact.monster_id, owner_id, damage, dir_x, dir_y, now_ms, events);
                self.waves[index].pierces -= 1;
                if self.waves[index].pierces <= 0 {
                    spent = true;
                    stop_x = start_x + dir_x * contact.entry;
                    stop_y = start_y + dir_y * contact.entry;
                    break;
                }
            }

            if spent || blocked {
                events.wave_ends.push(WaveEnd { wave_id, x: stop_x, y: stop_y });
                self.waves.remove(index);
                continue;
            }
            self.waves[index].x = end_x;
            self.waves[index].y = end_y;
            if now_ms >= self.waves[index].end_ms {
                self.waves.remove(index); // 수명이 다함: 클라이언트도 life_ms로 안다
                continue;
            }
            index += 1;
        }
    }
}

// ---- 몬스터 한 마리 ----

fn begin_tell(monster: &mut Monster, target: &MonsterPlayer, start_ms: u32, events: &mut MonsterEvents) {
    let (to_x, to_y) = (target.x - monster.x, target.y - monster.y);
    let length = to_x.hypot(to_y);
    if length > 1e-3 {
        monster.dir_x = to_x / length;
        monster.dir_y = to_y / length;
    }
    monster.yaw = monster.dir_y.atan2(monster.dir_x) * DEGREES;
    monster.phase = MonsterState::Tell;
    let tell_ms = if monster.kind == 1 {
        t::CHARGE_TELL_MS
    } else if monster.strike == 1 {
        t::ARC_SECOND_TELL_MS
    } else {
        t::ARC_TELL_MS
    };
    monster.deadline_ms = start_ms.wrapping_add(tell_ms);
    events.tells.push(Tell {
        monster_id: monster.id,
        kind: monster.kind,
        cancel: false,
        x: monster.x,
        y: monster.y,
        yaw: monster.yaw,
        start_ms,
        hit_ms: monster.deadline_ms,
        power: monster.power,
        strike: Strike::Legacy,
    });
}

fn chase(terrain: Terrain, monster: &mut Monster, to_x: f32, to_y: f32, dt: f32) {
    // 둔화 중이면 slow_factor(평소 1.0)를 곱한다. 끝나는 시각은 update_monster가 본다
    walk(terrain, monster, to_x, to_y, t::CHASE_SPEED * monster.slow_factor, dt);
}

/// 범위 모양 안에 있는가(몬스터 중심 기준)
pub fn area_contains(area: Area, x: f32, y: f32, dir_x: f32, dir_y: f32, px: f32, py: f32) -> bool {
    let (dx, dy) = (px - x, py - y);
    let length = dx.hypot(dy);
    match area {
        Area::Cone { range, half_angle } => length <= range && (length < 1.0 || (dx * dir_x + dy * dir_y) / length >= (half_angle / DEGREES).cos()),
        Area::Circle { radius } => length <= radius,
        Area::Line { length: reach, half_width } => {
            let along = dx * dir_x + dy * dir_y;
            let side = (dx * dir_y - dy * dir_x).abs();
            (0.0..=reach).contains(&along) && side <= half_width + 35.0
        }
    }
}

fn walk(terrain: Terrain, monster: &mut Monster, to_x: f32, to_y: f32, speed: f32, dt: f32) {
    let length = to_x.hypot(to_y);
    if length < 1e-3 {
        return;
    }
    let (desired_x, desired_y) = (to_x / length, to_y / length);
    // 정면부터 좌우로 넓혀 가며 막히지 않은 첫 방향으로 간다.
    for degrees in [0.0f32, 45.0, -45.0, 90.0, -90.0, 135.0, -135.0] {
        let (c, s) = ((degrees / DEGREES).cos(), (degrees / DEGREES).sin());
        let (dir_x, dir_y) = (desired_x * c - desired_y * s, desired_x * s + desired_y * c);
        if terrain.sweep_blocked(monster.x, monster.y, monster.x + dir_x * t::STEER_PROBE, monster.y + dir_y * t::STEER_PROBE, t::STEER_RADIUS) {
            continue;
        }
        if speed * dt >= length {
            // 목적지에 닿는다(제자리로 돌아가기)
            monster.x += to_x;
            monster.y += to_y;
        } else {
            monster.x += dir_x * speed * dt;
            monster.y += dir_y * speed * dt;
        }
        monster.yaw = dir_y.atan2(dir_x) * DEGREES;
        break;
    }
    terrain.push_out(&mut monster.x, &mut monster.y, t::RADIUS);
}

/// 황금 고블린: 보이는 플레이어 반대쪽으로 도망친다(맵 끝에서는 가운데로 꺾는다). 달리다 잠깐 헐떡이고, 아무도 안 보이면 멈춘다.
/// 단계: Idle 멈춤, Chase 도망(deadline = 헐떡이기 시작), Recover 헐떡임·경직(deadline = 끝).
fn update_goblin(terrain: Terrain, monster: &mut Monster, now_ms: u32, dt: f32, players: &[MonsterPlayer]) {
    if monster.phase == MonsterState::Recover {
        if (now_ms.wrapping_sub(monster.deadline_ms) as i32) < 0 {
            return;
        }
        monster.phase = MonsterState::Idle;
    }
    let mut nearest: Option<&MonsterPlayer> = None;
    let mut best = t::GOBLIN_SIGHT;
    for player in players {
        let d = distance(player.x, player.y, monster.x, monster.y);
        if player.alive && player.zone == monster.zone && d < best && terrain.line_of_sight(monster.x, monster.y, player.x, player.y) {
            best = d;
            nearest = Some(player);
        }
    }
    let Some(threat) = nearest else {
        monster.phase = MonsterState::Idle;
        return;
    };
    if monster.phase != MonsterState::Chase {
        monster.phase = MonsterState::Chase;
        monster.deadline_ms = now_ms.wrapping_add(t::GOBLIN_RUN_MS);
    } else if (now_ms.wrapping_sub(monster.deadline_ms) as i32) >= 0 {
        monster.phase = MonsterState::Recover;
        monster.deadline_ms = now_ms.wrapping_add(t::GOBLIN_REST_MS);
        return;
    }
    let (mut away_x, mut away_y) = (monster.x - threat.x, monster.y - threat.y);
    let length = away_x.hypot(away_y).max(1.0);
    away_x /= length;
    away_y /= length;
    // 맵 끝에 몰리면 가운데 쪽을 섞는다(구석에 갇혀 제자리걸음하지 않게)
    let (half_w, half_d) = terrain.half();
    let edge = ((monster.x.abs() - (half_w - t::GOBLIN_EDGE_MARGIN)).max(0.0) + (monster.y.abs() - (half_d - t::GOBLIN_EDGE_MARGIN)).max(0.0))
        / t::GOBLIN_EDGE_MARGIN;
    if edge > 0.0 {
        let center = monster.x.hypot(monster.y).max(1.0);
        away_x -= monster.x / center * edge * 2.0;
        away_y -= monster.y / center * edge * 2.0;
    }
    walk(terrain, monster, away_x * 1000.0, away_y * 1000.0, t::GOBLIN_SPEED, dt);
}

/// 한 몬스터의 한 틱. 우두머리가 포효를 끝내면 그 효과를 돌려준다.
fn update_monster(terrain: Terrain, monster: &mut Monster, now_ms: u32, dt: f32, players: &[MonsterPlayer], events: &mut MonsterEvents) -> Option<families::Howl> {
    if monster.slow_until_ms != 0 && (now_ms.wrapping_sub(monster.slow_until_ms) as i32) >= 0 {
        monster.slow_until_ms = 0;
        monster.slow_factor = 1.0;
    }
    // 경직: AI를 멈추고 남은 넉백 거리를 경직 시간에 나눠 민다. 지형에 막히면 거기서 끝난다.
    if now_ms < monster.stagger_until_ms {
        if monster.knock_remaining > 0.0 {
            let remaining_time = (monster.stagger_until_ms - now_ms) as f32 / 1000.0;
            let step = monster.knock_remaining.min(monster.knock_remaining * dt / dt.max(remaining_time + dt));
            let (x, y) = (monster.x + monster.knock_x * step, monster.y + monster.knock_y * step);
            if terrain.overlaps(x, y, t::RADIUS) {
                monster.knock_remaining = 0.0;
            } else {
                monster.x = x;
                monster.y = y;
                monster.knock_remaining -= step;
            }
        }
        return None;
    }
    if monster.knock_remaining > 0.0 {
        // 경직이 틱 사이에 끝났다: 남은 넉백을 마저 민다(20Hz 틱에서 마지막 조각을 잃지 않게).
        let (x, y) = (monster.x + monster.knock_x * monster.knock_remaining, monster.y + monster.knock_y * monster.knock_remaining);
        if !terrain.overlaps(x, y, t::RADIUS) {
            monster.x = x;
            monster.y = y;
        }
        monster.knock_remaining = 0.0;
    }

    if monster.kind == t::GOBLIN_KIND {
        update_goblin(terrain, monster, now_ms, dt, players);
        return None;
    }
    if monster.phase == MonsterState::Burrowed {
        families::ambush(terrain, monster, now_ms, players);
        return None;
    }

    // 캠프 몬스터: 제자리로 돌아가는 중이거나, 쫓을 대상이 없거나 너무 멀리 왔으면 돌아간다.
    if let Some((home_x, home_y)) = monster.home {
        if !monster.returning && monster.phase != MonsterState::Dash {
            // ToR 원거리 졸개: 맞기 전에도 15m 안에 보이는 플레이어가 오면 그 사람을 쫓는다(원고 9-2)
            if monster.kind == family::TOR_RANGED && monster.aggro.is_none() {
                monster.aggro = players
                    .iter()
                    .filter(|p| p.alive && p.zone == monster.zone && distance(p.x, p.y, monster.x, monster.y) <= family::TOR_REACT)
                    .filter(|p| terrain.line_of_sight(monster.x, monster.y, p.x, p.y))
                    .min_by(|a, b| distance(a.x, a.y, monster.x, monster.y).total_cmp(&distance(b.x, b.y, monster.x, monster.y)))
                    .map(|p| p.id);
            }
            let target = monster.aggro.and_then(|id| players.iter().find(|p| p.id == id && p.alive && p.zone == monster.zone));
            let (lose, leash) = if monster.kind == family::TOR_RANGED { (family::TOR_LOSE_DISTANCE, family::TOR_LEASH) } else { (t::CAMP_LOSE_DISTANCE, t::CAMP_LEASH) };
            let lost = match target {
                Some(p) => distance(p.x, p.y, monster.x, monster.y) > lose || distance(monster.x, monster.y, home_x, home_y) > leash,
                None => true,
            };
            if lost {
                if monster.phase == MonsterState::Tell {
                    events.tells.push(Tell::canceled(monster));
                }
                monster.aggro = None;
                monster.strike = 0;
                if distance(monster.x, monster.y, home_x, home_y) > 20.0 {
                    monster.returning = true;
                    monster.phase = MonsterState::Chase;
                } else {
                    monster.phase = families::rest_state(monster.kind);
                    return None;
                }
            }
        }
        if monster.returning {
            let (to_x, to_y) = (home_x - monster.x, home_y - monster.y);
            if to_x.hypot(to_y) <= 20.0 {
                monster.x = home_x;
                monster.y = home_y;
                monster.returning = false;
                monster.hp = monster.max_hp;
                monster.phase = families::rest_state(monster.kind);
            } else {
                walk(terrain, monster, to_x, to_y, t::RETURN_SPEED, dt);
            }
            return None;
        }
    }

    // 대상: 캠프 몬스터는 공격한 사람, 아니면 같은 구역에서 가장 가까운 살아 있는 플레이어
    let mut target: Option<&MonsterPlayer> = None;
    let mut target_distance = 1e30f32;
    for player in players {
        if monster.aggro.is_some_and(|id| id != player.id) || player.zone != monster.zone {
            continue;
        }
        let d = distance(player.x, player.y, monster.x, monster.y);
        if player.alive && d < target_distance {
            target = Some(player);
            target_distance = d;
        }
    }
    let Some(target) = target else {
        if monster.phase == MonsterState::Tell {
            events.tells.push(Tell::canceled(monster));
        }
        monster.phase = families::rest_state(monster.kind);
        monster.strike = 0;
        return None;
    };
    if family::is_family(monster.kind) {
        return families::act(terrain, monster, target, target_distance, now_ms, dt, events);
    }
    if monster.phase == MonsterState::Idle {
        monster.phase = MonsterState::Chase;
    }
    let (to_x, to_y) = (target.x - monster.x, target.y - monster.y);

    match monster.phase {
        MonsterState::Chase => {
            let trigger = if monster.kind == 1 { t::CHARGE_TRIGGER } else { t::ARC_TRIGGER };
            if target_distance < trigger && terrain.line_of_sight(monster.x, monster.y, target.x, target.y) {
                begin_tell(monster, target, now_ms, events);
            } else {
                chase(terrain, monster, to_x, to_y, dt);
            }
        }
        MonsterState::Tell => {
            if now_ms < monster.deadline_ms {
                return None;
            }
            // 예고가 끝난 정확한 시각(deadline_ms) 기준으로 다음 단계를 잡는다. 틱(50ms) 경계에 밀리지 않는다.
            if monster.kind == 1 {
                monster.phase = MonsterState::Dash;
                monster.deadline_ms = monster.deadline_ms.wrapping_add(t::DASH_MS);
                monster.dash_hits.clear();
            } else if monster.kind == 2 && monster.strike == 0 {
                monster.strike = 1;
                begin_tell(monster, target, monster.deadline_ms, events); // 지휘관: 첫 베기 직후 두 번째 예고
            } else {
                monster.phase = MonsterState::Recover;
                monster.deadline_ms = monster.deadline_ms.wrapping_add(t::ARC_RECOVER_MS[monster.kind as usize]);
                monster.strike = 0;
            }
        }
        MonsterState::Dash => {
            // 10cm씩 나눠 움직여 벽을 뚫지 않고, 지나가며 닿은 플레이어를 놓치지 않는다.
            let total = t::DASH_SPEED * dt;
            let steps = ((total / 10.0).ceil() as i32).max(1);
            for _ in 0..steps {
                let (x, y) = (monster.x + monster.dir_x * total / steps as f32, monster.y + monster.dir_y * total / steps as f32);
                if terrain.overlaps(x, y, t::RADIUS) {
                    monster.phase = MonsterState::Recover;
                    monster.deadline_ms = now_ms.wrapping_add(t::DASH_RECOVER_MS);
                    break;
                }
                monster.x = x;
                monster.y = y;
                for player in players {
                    if !player.alive || player.zone != monster.zone || monster.dash_hits.contains(&player.id) {
                        continue;
                    }
                    if distance(player.x, player.y, x, y) >= t::DASH_HIT_DISTANCE || !terrain.line_of_sight(x, y, player.x, player.y) {
                        continue;
                    }
                    monster.dash_hits.push(player.id);
                    events.dash_touches.push(DashTouch { monster_id: monster.id, player_id: player.id, x, y, power: monster.power });
                }
            }
            if monster.phase == MonsterState::Dash && now_ms >= monster.deadline_ms {
                monster.phase = MonsterState::Recover;
                monster.deadline_ms = now_ms.wrapping_add(t::DASH_RECOVER_MS);
            }
        }
        MonsterState::Recover => {
            if monster.kind != 2 && target_distance > 170.0 {
                chase(terrain, monster, to_x, to_y, dt);
            }
            if now_ms >= monster.deadline_ms {
                monster.phase = MonsterState::Chase;
            }
        }
        MonsterState::Idle | MonsterState::Stagger | MonsterState::Burrowed => {}
    }
    None
}

#[cfg(test)]
mod weakness_tests {
    use super::*;

    #[test]
    fn spirit_is_weak_to_physical_and_golem_to_magic() {
        let mut field = MonsterField::new(None, 1, 0);
        let mut events = MonsterEvents::default();
        let beast = field.spawn_at(0, 0.0, 0.0, 0).id;
        let spirit = field.spawn_at(1, 500.0, 0.0, 0).id;
        let golem = field.spawn_at(2, 1000.0, 0.0, 0).id;
        let hp = |field: &MonsterField, id: u16| field.monster(id).unwrap().hp;
        let (b0, s0, g0) = (hp(&field, beast), hp(&field, spirit), hp(&field, golem));
        field.damage_typed(beast, 1, 10.0, false, 1.0, 0.0, 0, &mut events);
        field.damage_typed(spirit, 1, 10.0, false, 1.0, 0.0, 0, &mut events);
        field.damage_typed(golem, 1, 10.0, false, 1.0, 0.0, 0, &mut events);
        assert_eq!((b0 - hp(&field, beast), s0 - hp(&field, spirit), g0 - hp(&field, golem)), (10.0, 15.0, 10.0), "physical");
        field.damage_typed(spirit, 1, 10.0, true, 1.0, 0.0, 1000, &mut events);
        field.damage_typed(golem, 1, 10.0, true, 1.0, 0.0, 1000, &mut events);
        assert_eq!((s0 - hp(&field, spirit), g0 - hp(&field, golem)), (25.0, 25.0), "magic: spirit normal, golem weak");
    }
}
