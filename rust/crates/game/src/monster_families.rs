//! v21 몬스터 계열(기획: 야수 무리·골렘·정령·독거미, 각 일반·정예). `monsters.rs`의 하위 모듈이다.
//!
//! | 종류 | 일반 | 정예 |
//! |---|---|---|
//! | 야수(4·5) | 3마리 무리, 빠른 물기 | 우두머리: 포효로 무리의 공격이 빨라진다. 우두머리가 죽으면 무리가 약해지고 도망친다 |
//! | 골렘(6·7) | 혼자, 느리고 단단, 넓은 내려치기. 마법 약점 | 바닥 원 예고 내려찍기, 뒤 3초 코어 노출(추가 피해) |
//! | 정령(8·9) | 거리를 두고 구체를 쏜다. 물리 약점 | 가까이 오면 순간이동으로 거리를 벌린다 |
//! | 독거미(10·11) | 땅속 매복(안 보이고 안 맞음), 다가오면 나와 물기·독 장판 | 거미줄(맞으면 둔화) |
//!
//! 수치는 임시(플레이 시험으로 조정). 정예는 경직되지 않는다. 피해 판정·회피는 방이 한다(`Strike`).

use super::{distance, walk, Monster, MonsterEvents, MonsterPlayer, Strike, Tell, Terrain, DEGREES};
use asc_protocol::MonsterState;

/// 종류 번호와 수치. 배열은 [야수, 우두머리, 골렘, 골렘 정예, 정령, 정령 정예, 독거미, 독거미 정예]
pub mod family {
    pub const BEAST: u8 = 4;
    pub const ALPHA: u8 = 5;
    pub const GOLEM: u8 = 6;
    pub const GOLEM_ELITE: u8 = 7;
    pub const SPIRIT: u8 = 8;
    pub const SPIRIT_ELITE: u8 = 9;
    pub const SPIDER: u8 = 10;
    pub const SPIDER_ELITE: u8 = 11;
    /// ToR(Tower of Rivals) 원거리 졸개(원고 9-2 원거리형, `--tor-ranged`). 정령처럼 거리를 두고 쏘지만 ToR 데모 수치를 쓴다
    pub const TOR_RANGED: u8 = 12;
    /// ToR 근접 졸개(원고 9-2 근접형, ToR_Mood TorMonster.cpp 무리 졸개): 다가와 치켜들고 0.6초 뒤 앞을 벤다
    pub const TOR_MELEE: u8 = 13;
    /// ToR 보스(데모 '폐허의 정예', TorMonster.cpp 정예): 주먹 + 1.3초 바닥 원 예고 내려찍기, 찍은 뒤 1.5초 빈틈(+50%)
    pub const TOR_ELITE: u8 = 14;

    pub fn is_family(kind: u8) -> bool {
        (BEAST..=SPIDER_ELITE).contains(&kind) || is_tor(kind)
    }
    /// ToR 졸개(맞기 전에는 덤비지 않는다, 끌리는 거리는 ToR 값)
    pub fn is_tor(kind: u8) -> bool {
        kind == TOR_RANGED || kind == TOR_MELEE || kind == TOR_ELITE
    }
    /// 정예(망령 지휘관 2 포함)
    pub fn is_elite(kind: u8) -> bool {
        matches!(kind, 2 | ALPHA | GOLEM_ELITE | SPIRIT_ELITE | SPIDER_ELITE | TOR_ELITE)
    }
    pub fn index(kind: u8) -> usize {
        if kind == TOR_RANGED {
            8
        } else if kind == TOR_MELEE {
            9
        } else if kind == TOR_ELITE {
            10
        } else {
            (kind - BEAST) as usize
        }
    }

    pub const MAX_HP: [f32; 11] = [45.0, 170.0, 220.0, 520.0, 60.0, 180.0, 70.0, 200.0, TOR_HP, TOR_MELEE_HP, TOR_ELITE_HP];
    /// 추적 속도(cm/s). 플레이어 기본 이동은 약 400
    pub const SPEED: [f32; 11] = [330.0, 300.0, 150.0, 140.0, 190.0, 200.0, 230.0, 230.0, TOR_SPEED, TOR_MELEE_SPEED, TOR_ELITE_SPEED];

    // 부채꼴 근접(물기·내려치기). 0은 쓰지 않음. 마지막 = ToR 근접 졸개(데모: 사거리 1.9m, 치켜들고 0.6초, 간격 2초)
    // 그 다음 = ToR 보스 주먹(데모: 사거리 3m, 예고 약 0.7초, 간격 2.9초)
    pub const MELEE_TRIGGER: [f32; 11] = [140.0, 165.0, 200.0, 0.0, 0.0, 0.0, 140.0, 140.0, 0.0, 260.0, 340.0];
    pub const MELEE_RANGE: [f32; 11] = [150.0, 185.0, 230.0, 0.0, 0.0, 0.0, 150.0, 150.0, 0.0, 300.0, 400.0];
    pub const MELEE_HALF_ANGLE: [f32; 11] = [50.0, 55.0, 70.0, 0.0, 0.0, 0.0, 50.0, 50.0, 0.0, 75.0, 70.0];
    pub const MELEE_DAMAGE: [f32; 11] = [6.0, 14.0, 20.0, 0.0, 0.0, 0.0, 8.0, 11.0, 0.0, TOR_MELEE_DAMAGE, TOR_ELITE_PUNCH];
    pub const MELEE_TELL_MS: [u32; 11] = [380, 520, 950, 0, 0, 0, 450, 450, 0, 600, 700];
    pub const MELEE_RECOVER_MS: [u32; 11] = [450, 800, 1300, 0, 0, 0, 600, 600, 0, 1400, 2200];

    // 야수 우두머리 포효
    pub const HOWL_TRIGGER: f32 = 900.0;
    pub const HOWL_TELL_MS: u32 = 800;
    pub const HOWL_RADIUS: f32 = 1500.0;
    pub const HOWL_COOLDOWN_MS: u32 = 14_000;
    pub const HOWL_RECOVER_MS: u32 = 300;
    /// 포효 효과: 무리의 예고·빈틈 시간 × 0.6, 8초
    pub const FRENZY_MS: u32 = 8000;
    pub const FRENZY_SCALE: f32 = 0.6;
    /// 우두머리를 잃은 무리: 피해 × 0.6, 4초 도망
    pub const ROUTED_DAMAGE: f32 = 0.6;
    pub const FLEE_MS: u32 = 4000;

    // 골렘 정예 내려찍기
    pub const SLAM_TRIGGER: f32 = 520.0;
    pub const SLAM_RADIUS: f32 = 320.0;
    pub const SLAM_TELL_MS: u32 = 1400;
    pub const SLAM_DAMAGE: f32 = 32.0;
    /// 내려찍은 뒤 코어 노출: 3초 동안 서 있고 받는 피해 1.5배
    pub const EXPOSED_MS: u32 = 3000;
    pub const EXPOSED_SCALE: f32 = 1.5;

    // 정령 구체([일반, 정예])
    pub const BOLT_SIGHT: f32 = 1100.0;
    pub const KEEP_NEAR: f32 = 500.0;
    pub const KEEP_FAR: f32 = 850.0;
    pub const BOLT_TELL_MS: [u32; 2] = [650, 480];
    pub const BOLT_RADIUS: f32 = 70.0;
    pub const BOLT_DAMAGE: [f32; 2] = [9.0, 12.0];
    /// 연습 방 시험(정령 20마리 동시)에서 1.9초는 너무 잦아 늘렸다
    pub const BOLT_COOLDOWN_MS: [u32; 2] = [3000, 2400];
    pub const BOLT_RECOVER_MS: u32 = 350;
    pub const BOLT_SPEED: f32 = asc_protocol::MONSTER_BOLT_SPEED;
    // 정예 정령 순간이동
    pub const BLINK_TRIGGER: f32 = 330.0;
    pub const BLINK_DISTANCE: f32 = 650.0;
    pub const BLINK_COOLDOWN_MS: u32 = 6000;
    pub const BLINK_RECOVER_MS: u32 = 250;

    // 독거미
    pub const AMBUSH_RADIUS: f32 = 420.0;
    pub const EMERGE_MS: u32 = 550;
    pub const POOL_TRIGGER: f32 = 750.0;
    pub const POOL_TELL_MS: u32 = 700;
    /// 던진 독이 떨어지기까지
    pub const POOL_FLIGHT_MS: u32 = 350;
    pub const POOL_RADIUS: f32 = 190.0;
    /// 장판이 남는 시간·피해 간격·한 번 피해
    pub const POOL_MS: u32 = 5000;
    pub const POOL_TICK_MS: u32 = 500;
    pub const POOL_TICK_DAMAGE: f32 = 3.0;
    pub const POOL_COOLDOWN_MS: u32 = 6500;
    pub const POOL_RECOVER_MS: u32 = 500;
    // 정예 독거미 거미줄
    pub const WEB_TRIGGER: f32 = 800.0;
    pub const WEB_TELL_MS: u32 = 600;
    pub const WEB_RADIUS: f32 = 60.0;
    pub const WEB_DAMAGE: f32 = 4.0;
    /// 이동 입력 상한 0.45, 2.5초
    pub const WEB_SLOW: f32 = 0.45;
    pub const WEB_SLOW_MS: u32 = 2500;
    pub const WEB_COOLDOWN_MS: u32 = 7000;

    // ToR 원거리 졸개(ToR_Mood TorMonster.cpp 원거리형과 같은 동작, 수치는 온라인 체력 2100·공격력 70 기준 데모 값)
    /// 체력: ToR 대검 기본 3타 한 바퀴 남짓
    pub const TOR_HP: f32 = 420.0;
    /// 이동 초속 3.5m(원고 9-3)
    pub const TOR_SPEED: f32 = 350.0;
    /// 10~16m를 유지하고 18m 안에서 쏜다
    pub const TOR_KEEP_NEAR: f32 = 1000.0;
    pub const TOR_KEEP_FAR: f32 = 1600.0;
    pub const TOR_SIGHT: f32 = 1800.0;
    /// 예고 0.7초 → 초속 20m 구체(쏘는 순간 대상 자리, 반경 0.75m)
    pub const TOR_TELL_MS: u32 = 700;
    pub const TOR_BOLT_SPEED: f32 = 2000.0;
    pub const TOR_BOLT_RADIUS: f32 = 75.0;
    pub const TOR_BOLT_DAMAGE: f32 = 100.0;
    /// 공격 간격 2초(원고 9-3)
    pub const TOR_COOLDOWN_MS: u32 = 2000;
    /// 캠프 중심에서 25m 넘게 끌리면 돌아간다. 12.17: 맞기 전에는 덤비지 않는다(반응 거리 없음, 클라이언트 혼자 판과 같게)
    pub const TOR_LEASH: f32 = 2500.0;
    pub const TOR_LOSE_DISTANCE: f32 = 2300.0;

    // ToR 근접 졸개(원고 9-3 비율: 원거리형 = 근접형의 체력 2/3·공격력 3/4 → 근접형은 원거리 졸개 420·100의 1.5배·4/3배)
    pub const TOR_MELEE_HP: f32 = 630.0;
    pub const TOR_MELEE_SPEED: f32 = 420.0;
    pub const TOR_MELEE_DAMAGE: f32 = 130.0;

    // ToR 보스(데모 정예 체력 1500·주먹 70·내려찍기 147을 졸개와 같이 1.4배, 여럿이 잡으니 체력은 2배 더)
    pub const TOR_ELITE_HP: f32 = 4200.0;
    pub const TOR_ELITE_SPEED: f32 = 380.0;
    pub const TOR_ELITE_PUNCH: f32 = 100.0;
    /// 내려찍기: 6.5m 안이면 대상 쪽(최대 3.2m 앞)에 반경 3m 원을 1.3초 예고하고 찍는다. 8초마다. 찍은 뒤 1.5초 박혀 +50% 피해
    pub const TOR_SMASH_TRIGGER: f32 = 650.0;
    pub const TOR_SMASH_REACH: f32 = 320.0;
    pub const TOR_SMASH_RADIUS: f32 = 300.0;
    pub const TOR_SMASH_TELL_MS: u32 = 1300;
    pub const TOR_SMASH_DAMAGE: f32 = 205.0;
    pub const TOR_SMASH_COOLDOWN_MS: u32 = 8000;
    pub const TOR_SMASH_EXPOSED_MS: u32 = 1500;
}
use family::*;

/// 우두머리 포효가 끝났다: 그 무리 중 (x, y) 반경 안 야수의 공격이 `until`까지 빨라진다
pub(super) struct Howl {
    pub pack: u32,
    pub until: u32,
    pub x: f32,
    pub y: f32,
}

fn reached(now_ms: u32, at_ms: u32) -> bool {
    (now_ms.wrapping_sub(at_ms) as i32) >= 0
}

fn active(until_ms: u32, now_ms: u32) -> bool {
    until_ms != 0 && !reached(now_ms, until_ms)
}

/// 할 일이 없을 때의 상태(독거미는 땅속으로)
pub(super) fn rest_state(kind: u8) -> MonsterState {
    if kind == SPIDER || kind == SPIDER_ELITE {
        MonsterState::Burrowed
    } else {
        MonsterState::Idle
    }
}

/// 땅속 독거미: 같은 구역 플레이어가 가까이(보이는 곳) 오면 나온다(캠프면 그 사람을 쫓는다)
pub(super) fn ambush(terrain: Terrain, m: &mut Monster, now_ms: u32, players: &[MonsterPlayer]) {
    let mut nearest: Option<&MonsterPlayer> = None;
    let mut best = AMBUSH_RADIUS;
    for p in players {
        let d = distance(p.x, p.y, m.x, m.y);
        if p.alive && p.zone == m.zone && d <= best && terrain.line_of_sight(m.x, m.y, p.x, p.y) {
            best = d;
            nearest = Some(p);
        }
    }
    let Some(p) = nearest else { return };
    if m.home.is_some() {
        m.aggro = Some(p.id);
    }
    m.yaw = (p.y - m.y).atan2(p.x - m.x) * DEGREES;
    m.phase = MonsterState::Recover; // 나오는 동작
    m.deadline_ms = now_ms.wrapping_add(EMERGE_MS);
    m.skill_ready_ms = m.deadline_ms;
}

fn speed(m: &Monster) -> f32 {
    SPEED[index(m.kind)] * m.slow_factor
}

/// 예고 시작: (aim_x, aim_y)를 본다. 예고는 `tell_ms` 뒤에 끝나고 피해는 `hit_ms`에 판정한다
#[allow(clippy::too_many_arguments)]
fn tell(m: &mut Monster, aim_x: f32, aim_y: f32, start_ms: u32, tell_ms: u32, hit_ms: u32, strike: Strike, events: &mut MonsterEvents) {
    let (dx, dy) = (aim_x - m.x, aim_y - m.y);
    let length = dx.hypot(dy);
    if length > 1e-3 {
        m.dir_x = dx / length;
        m.dir_y = dy / length;
    }
    m.yaw = m.dir_y.atan2(m.dir_x) * DEGREES;
    m.phase = MonsterState::Tell;
    m.deadline_ms = start_ms.wrapping_add(tell_ms);
    m.pending = strike;
    events.tells.push(Tell { monster_id: m.id, kind: m.kind, cancel: false, x: m.x, y: m.y, yaw: m.yaw, start_ms, hit_ms, power: m.power, strike });
}

/// 부채꼴 근접(포효 효과·도주 무리 반영)
fn melee(m: &mut Monster, target: &MonsterPlayer, now_ms: u32, events: &mut MonsterEvents) {
    let i = index(m.kind);
    let scale = if active(m.frenzy_until_ms, now_ms) { FRENZY_SCALE } else { 1.0 };
    let tell_ms = (MELEE_TELL_MS[i] as f32 * scale) as u32;
    let damage = MELEE_DAMAGE[i] * if m.routed { ROUTED_DAMAGE } else { 1.0 };
    let strike = Strike::Arc { range: MELEE_RANGE[i], half_angle: MELEE_HALF_ANGLE[i], damage };
    tell(m, target.x, target.y, now_ms, tell_ms, now_ms.wrapping_add(tell_ms), strike, events);
}

/// 투사체(정령 구체·거미줄): 예고가 끝나면 날아가 목표 지점에 닿는다
#[allow(clippy::too_many_arguments)]
fn shoot(m: &mut Monster, target: &MonsterPlayer, distance_to: f32, now_ms: u32, tell_ms: u32, radius: f32, damage: f32, web: bool, events: &mut MonsterEvents) {
    let speed = if m.kind == TOR_RANGED { TOR_BOLT_SPEED } else { BOLT_SPEED };
    let travel_ms = (distance_to / speed * 1000.0) as u32;
    let strike = Strike::Bolt { x: target.x, y: target.y, radius, damage, web };
    tell(m, target.x, target.y, now_ms, tell_ms, now_ms.wrapping_add(tell_ms + travel_ms), strike, events);
}

/// 대상이 있는 계열 몬스터의 한 틱(경직·캠프 귀환은 `update_monster`가 먼저 본다)
#[allow(clippy::too_many_arguments)]
pub(super) fn act(terrain: Terrain, m: &mut Monster, target: &MonsterPlayer, dist: f32, now_ms: u32, dt: f32, events: &mut MonsterEvents) -> Option<Howl> {
    let (to_x, to_y) = (target.x - m.x, target.y - m.y);
    // 우두머리를 잃은 무리: 잠시 도망친다
    if m.flee_until_ms != 0 {
        if reached(now_ms, m.flee_until_ms) {
            m.flee_until_ms = 0;
        } else {
            if m.phase == MonsterState::Tell {
                events.tells.push(Tell::canceled(m));
            }
            m.phase = MonsterState::Chase;
            walk(terrain, m, -to_x, -to_y, speed(m) * 1.1, dt);
            return None;
        }
    }
    match m.phase {
        MonsterState::Idle | MonsterState::Chase => {
            m.phase = MonsterState::Chase;
            decide(terrain, m, target, dist, now_ms, dt, events);
            None
        }
        MonsterState::Tell => {
            if !reached(now_ms, m.deadline_ms) {
                return None;
            }
            finish(m, now_ms)
        }
        MonsterState::Recover => {
            if reached(now_ms, m.deadline_ms) {
                m.phase = MonsterState::Chase;
                return None;
            }
            match m.kind {
                BEAST | ALPHA if dist > 170.0 => walk(terrain, m, to_x, to_y, speed(m), dt),
                SPIRIT | SPIRIT_ELITE | TOR_RANGED => keep_distance(terrain, m, target, dist, dt),
                _ => {}
            }
            None
        }
        _ => None,
    }
}

fn decide(terrain: Terrain, m: &mut Monster, target: &MonsterPlayer, dist: f32, now_ms: u32, dt: f32, events: &mut MonsterEvents) {
    let i = index(m.kind);
    let sight = terrain.line_of_sight(m.x, m.y, target.x, target.y);
    let (to_x, to_y) = (target.x - m.x, target.y - m.y);
    match m.kind {
        ALPHA if dist < HOWL_TRIGGER && reached(now_ms, m.skill_ready_ms) => {
            m.skill_ready_ms = now_ms.wrapping_add(HOWL_COOLDOWN_MS);
            let strike = Strike::Howl { radius: HOWL_RADIUS };
            tell(m, target.x, target.y, now_ms, HOWL_TELL_MS, now_ms.wrapping_add(HOWL_TELL_MS), strike, events);
        }
        GOLEM_ELITE => {
            if dist < SLAM_TRIGGER && sight {
                // 대상이 지금 선 자리에 바닥 원을 예고한다(벗어나면 피한다)
                let strike = Strike::Slam { x: target.x, y: target.y, radius: SLAM_RADIUS, damage: SLAM_DAMAGE };
                tell(m, target.x, target.y, now_ms, SLAM_TELL_MS, now_ms.wrapping_add(SLAM_TELL_MS), strike, events);
            } else {
                walk(terrain, m, to_x, to_y, speed(m), dt);
            }
        }
        TOR_ELITE if dist < TOR_SMASH_TRIGGER && sight && reached(now_ms, m.skill_ready_ms) => {
            m.skill_ready_ms = now_ms.wrapping_add(TOR_SMASH_COOLDOWN_MS);
            // 대상 쪽으로 최대 3.2m 앞을 찍는다(데모 정예와 같게, 구르기 3.5m로 원 밖에 나갈 수 있다)
            let reach = dist.min(TOR_SMASH_REACH) / dist.max(1.0);
            let (x, y) = (m.x + to_x * reach, m.y + to_y * reach);
            let strike = Strike::Slam { x, y, radius: TOR_SMASH_RADIUS, damage: TOR_SMASH_DAMAGE };
            tell(m, x, y, now_ms, TOR_SMASH_TELL_MS, now_ms.wrapping_add(TOR_SMASH_TELL_MS), strike, events);
        }
        TOR_RANGED => {
            if dist <= TOR_SIGHT && sight && reached(now_ms, m.skill2_ready_ms) {
                m.skill2_ready_ms = now_ms.wrapping_add(TOR_COOLDOWN_MS);
                shoot(m, target, dist, now_ms, TOR_TELL_MS, TOR_BOLT_RADIUS, TOR_BOLT_DAMAGE, false, events);
            } else {
                keep_distance(terrain, m, target, dist, dt);
            }
        }
        SPIRIT | SPIRIT_ELITE => {
            let e = (m.kind == SPIRIT_ELITE) as usize;
            if e == 1 && dist < BLINK_TRIGGER && reached(now_ms, m.skill_ready_ms) && blink(terrain, m, target, now_ms, events) {
                return;
            }
            if dist <= BOLT_SIGHT && sight && reached(now_ms, m.skill2_ready_ms) {
                m.skill2_ready_ms = now_ms.wrapping_add(BOLT_COOLDOWN_MS[e]);
                shoot(m, target, dist, now_ms, BOLT_TELL_MS[e], BOLT_RADIUS, BOLT_DAMAGE[e], false, events);
            } else {
                keep_distance(terrain, m, target, dist, dt);
            }
        }
        _ => {
            // 야수·우두머리·골렘·독거미: 가까우면 물기·내려치기
            if dist < MELEE_TRIGGER[i] && sight {
                melee(m, target, now_ms, events);
            } else if m.kind == SPIDER_ELITE && dist < WEB_TRIGGER && sight && reached(now_ms, m.skill2_ready_ms) {
                m.skill2_ready_ms = now_ms.wrapping_add(WEB_COOLDOWN_MS);
                shoot(m, target, dist, now_ms, WEB_TELL_MS, WEB_RADIUS, WEB_DAMAGE, true, events);
            } else if (m.kind == SPIDER || m.kind == SPIDER_ELITE) && dist < POOL_TRIGGER && sight && reached(now_ms, m.skill_ready_ms) {
                m.skill_ready_ms = now_ms.wrapping_add(POOL_COOLDOWN_MS);
                let strike = Strike::Pool { x: target.x, y: target.y, radius: POOL_RADIUS };
                tell(m, target.x, target.y, now_ms, POOL_TELL_MS, now_ms.wrapping_add(POOL_TELL_MS + POOL_FLIGHT_MS), strike, events);
            } else {
                walk(terrain, m, to_x, to_y, speed(m), dt);
            }
        }
    }
}

/// 예고가 끝났다: 빈틈으로 넘어간다(피해는 방이 이미 예약했다)
fn finish(m: &mut Monster, now_ms: u32) -> Option<Howl> {
    let i = index(m.kind);
    let end = m.deadline_ms;
    let mut howl = None;
    let recover_ms = match m.pending {
        Strike::Arc { .. } => {
            let scale = if active(m.frenzy_until_ms, now_ms) { FRENZY_SCALE } else { 1.0 };
            (MELEE_RECOVER_MS[i] as f32 * scale) as u32
        }
        Strike::Slam { .. } => {
            let exposed = if m.kind == TOR_ELITE { TOR_SMASH_EXPOSED_MS } else { EXPOSED_MS };
            m.exposed_until_ms = end.wrapping_add(exposed);
            exposed
        }
        Strike::Bolt { .. } => BOLT_RECOVER_MS,
        Strike::Pool { .. } => POOL_RECOVER_MS,
        Strike::Howl { .. } => {
            howl = m.pack.map(|pack| Howl { pack, until: end.wrapping_add(FRENZY_MS), x: m.x, y: m.y });
            HOWL_RECOVER_MS
        }
        Strike::Blink | Strike::Legacy => 0,
    };
    m.pending = Strike::Legacy;
    m.phase = MonsterState::Recover;
    m.deadline_ms = end.wrapping_add(recover_ms);
    howl
}

/// 정령: 가까우면 물러나고, 멀거나 안 보이면 다가간다
fn keep_distance(terrain: Terrain, m: &mut Monster, target: &MonsterPlayer, dist: f32, dt: f32) {
    let (to_x, to_y) = (target.x - m.x, target.y - m.y);
    let (near, far) = if m.kind == TOR_RANGED { (TOR_KEEP_NEAR, TOR_KEEP_FAR) } else { (KEEP_NEAR, KEEP_FAR) };
    // ToR: 캠프 끈 끝 근처(25m의 60%)면 더 물러나지 않고 버틴다(쫓아오면 잡을 수 있게)
    let tethered = m.kind == TOR_RANGED && m.home.is_some_and(|(hx, hy)| distance(m.x, m.y, hx, hy) > TOR_LEASH * 0.6);
    if dist < near && !tethered {
        walk(terrain, m, -to_x, -to_y, speed(m), dt);
        m.yaw = to_y.atan2(to_x) * DEGREES; // 물러나면서도 대상을 본다
    } else if dist > far || !terrain.line_of_sight(m.x, m.y, target.x, target.y) {
        walk(terrain, m, to_x, to_y, speed(m), dt);
    } else {
        m.yaw = to_y.atan2(to_x) * DEGREES;
    }
}

/// 정예 정령 순간이동: 대상 반대쪽(막혔으면 옆으로 꺾어) 6.5m. 갈 곳이 없으면 false
fn blink(terrain: Terrain, m: &mut Monster, target: &MonsterPlayer, now_ms: u32, events: &mut MonsterEvents) -> bool {
    let (mut ax, mut ay) = (m.x - target.x, m.y - target.y);
    let length = ax.hypot(ay).max(1.0);
    ax /= length;
    ay /= length;
    let (half_w, half_d) = terrain.half();
    for degrees in [0.0f32, 45.0, -45.0, 90.0, -90.0] {
        let (c, s) = ((degrees / DEGREES).cos(), (degrees / DEGREES).sin());
        let (dx, dy) = (ax * c - ay * s, ax * s + ay * c);
        let (x, y) = (m.x + dx * BLINK_DISTANCE, m.y + dy * BLINK_DISTANCE);
        if x.abs() > half_w - 100.0 || y.abs() > half_d - 100.0 || terrain.overlaps(x, y, super::t::RADIUS) {
            continue;
        }
        m.x = x;
        m.y = y;
        m.yaw = (target.y - y).atan2(target.x - x) * DEGREES;
        m.skill_ready_ms = now_ms.wrapping_add(BLINK_COOLDOWN_MS);
        m.phase = MonsterState::Recover;
        m.deadline_ms = now_ms.wrapping_add(BLINK_RECOVER_MS);
        events.tells.push(Tell { monster_id: m.id, kind: m.kind, cancel: false, x, y, yaw: m.yaw, start_ms: now_ms, hit_ms: now_ms, power: m.power, strike: Strike::Blink });
        return true;
    }
    false
}

/// 포효: 그 무리 중 반경 안 야수(우두머리 포함)의 공격이 빨라진다
pub(super) fn frenzy(monsters: &mut [Monster], howl: &Howl) {
    for m in monsters.iter_mut() {
        if m.pack == Some(howl.pack) && (m.kind == BEAST || m.kind == ALPHA) && distance(m.x, m.y, howl.x, howl.y) <= HOWL_RADIUS {
            m.frenzy_until_ms = howl.until;
        }
    }
}

/// 우두머리가 죽었다: 무리가 약해지고(피해 감소) 잠시 도망친다
pub(super) fn rout(monsters: &mut [Monster], pack: u32, now_ms: u32, events: &mut MonsterEvents) {
    for m in monsters.iter_mut() {
        if m.pack != Some(pack) || m.kind != BEAST {
            continue;
        }
        if m.phase == MonsterState::Tell {
            events.tells.push(Tell::canceled(m));
            m.phase = MonsterState::Chase;
        }
        m.routed = true;
        m.frenzy_until_ms = 0;
        m.flee_until_ms = now_ms.wrapping_add(FLEE_MS);
    }
}
