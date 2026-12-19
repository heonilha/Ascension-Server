//! v26 ToR(Tower of Rivals, 2026GAME_PROJECT_UNIVERSITY) 대검 행동 판정(`--tor-skills 1`).
//!
//! 클라이언트는 `C_Attack{kind = TorSkill, charge = TorAction 번호}`만 보낸다. 범위·배율·준비 시간·재사용·경직은 서버가
//! 아래 표로 정한다. 수치는 ToR_Mood 데모(TorCharacter.cpp 기본 3타, TorSkills.cpp 기술 8개, 원고 6-2·7-2)와 같다.
//!
//! - 피해 = 공격력 70(데모 레벨 11: 30 + 4 × 10) × 배율 × 격노(+20%). 방어력·치명타 없음(원고 6-2). 최대 체력 2100.
//! - 판정 시각: 데모는 동작 길이 비율(예: 0.36 × 동작 길이)이라 서버는 Greystone 동작 길이로 계산한 ms로 고정했다(근사).
//! - 경직은 서버 상태이상(Stun)으로 건다. 준비 중인 행동은 경직되면 끊긴다(skill_tag).
//! - 도약 강타는 서버가 착지 지점으로 시전자를 옮긴다(S_Teleport SkillDash). 벽이 있으면 벽 앞에서 멈춘다.
//! - 룬(힘·민첩·지능)·파괴 일격·레벨 성장은 아직 서버에 없다(클라이언트 표시만).
//! - v27 활 사수(`HERO_BOW`): 행동 20~27(기술 8개)·30(기본 사격). `charge` = 번호 + 보조값 × 0.99(조준 거리 비율·충전량).
//!   수치는 ToR_Mood TorArcher.cpp(김민성 12.12~12.15)와 같다. 화살은 52m/s 직선(첫 적), 정찰 화살은 포물선 비행 시간.
//! - v29 대검 패링(행동 13, 우클릭): 누른 시각(회피처럼 지연만큼 되감아 인정)부터 0.3초 동안 앞쪽 ±100°에서 온
//!   플레이어 근접 공격(투사체 제외)을 막는다(`HitResult::Parried`, 피해 0). 막힌 공격자는 1초 경직(준비 중인 기술도 끊긴다).
//!   성공하면 바로 반격할 수 있고, 헛치면 0.8초 동안 다른 행동을 못 한다(데모 수치).
//! - 12.16 원거리 졸개(`--tor-ranged N`, 몬스터 종류 12 `family::TOR_RANGED`): `tor_camps` 자리에 캠프. ToR 행동은 같은 모양을
//!   몬스터 판정(`MonsterField::queue_area`)에도 예약한다. 프로토콜은 그대로(S_MonsterBatch·MonsterBolt·S_MonsterHit).

use super::status::{self, Effects};
use super::{buffer, ActiveAttack, Room, BODY_RADIUS, GROUND_Z};
use crate::log;
use asc_game::field::CampSpot;
use asc_game::monsters::{family, Area, MonsterEvents};
use asc_protocol::*;

/// ToR 졸개(`--tor-ranged N`): 12.17 사용자 요청으로 맵 중앙(원점)에만 놓는다. 바깥 캠프는 벽·언덕에 끼어 맞지 않았다.
/// 졸개 N마리를 중앙 3m 고리에 고르게(셋째마다 원거리, 나머지 근접). 팀 시작 자리(45°+90°×팀, 6m)와 겹치지 않게
/// 0°부터 돌린다. 한 마리 = 캠프 하나라 죽은 졸개는 따로 `CAMP_RESPAWN_MS`(30초) 뒤 제자리에 다시 나온다.
/// 맞기 전에는 덤비지 않으니 시작 자리 가까이 있어도 된다
pub(super) fn tor_camps(count: u8, boss: u8) -> Vec<CampSpot> {
    let n = count as usize;
    let minions = (0..n).map(move |k| {
        let angle = (360.0 * k as f32 / n.max(1) as f32).to_radians();
        let kind = if k % 3 == 2 { family::TOR_RANGED } else { family::TOR_MELEE };
        CampSpot { x: CENTER_RING * angle.cos(), y: CENTER_RING * angle.sin(), radius: 0.0, kinds: vec![kind] }
    });
    minions.chain(boss_camps(boss)).collect()
}

/// 중앙 졸개 고리 반지름(cm)
const CENTER_RING: f32 = 300.0;

/// ToR 보스(`--tor-boss N`, 종류 14 `family::TOR_ELITE`): 중앙에서 북쪽(+Y) 15m 빈터. 둘째부터는 90°씩 돌린 자리.
/// 죽으면 30초 뒤 다시 나온다
fn boss_camps(count: u8) -> impl Iterator<Item = CampSpot> {
    (0..count as usize).map(|k| {
        let angle = (90.0 + 90.0 * k as f32).to_radians();
        CampSpot { x: 1_500.0 * angle.cos(), y: 1_500.0 * angle.sin(), radius: 0.0, kinds: vec![family::TOR_ELITE] }
    })
}

/// 데모 공격력(레벨 11)
pub(super) const ATTACK: f32 = TOR_ATTACK;
/// 격노: 주는 피해 +20%, 받는 피해 +10%, 공격 속도 +10%
const RAGE_MS: u32 = 8_000;
const RAGE_DEALT: f32 = 1.2;
const RAGE_TAKEN: f32 = 1.1;
const RAGE_SPEED: f32 = 1.1;
/// 버티기: 2초 받는 피해 -40%
const BRACE_MS: u32 = 2_000;
const BRACE_TAKEN: f32 = 0.6;
/// 기본 3타: 이어 치기 허용 시간(데모 ChainFrac 근처에서 다음 타)
const COMBO_WINDOW_MS: u32 = 1_500;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    /// 시전자 앞 부채꼴(반지름, 반각 도)
    Cone { range: f32, half_angle: f32 },
    /// 부채꼴 안 가장 가까운 적 하나(강타)
    Nearest { range: f32, half_angle: f32 },
    /// 시전자 둘레 원(회전베기·버티기 끝)
    Around { radius: f32 },
    /// 도약 착지 원
    Leap { radius: f32 },
    /// 앞 직선(길이, 반폭)
    Line { length: f32, half_width: f32 },
    /// 앞 직선의 첫 적 하나(검기, 속도 cm/s)
    FirstInLine { length: f32, half_width: f32, speed: f32 },
    /// 가장 가까운 적 자리(사거리 안, 없으면 앞 `fallback`) 원(심판의 검)
    Point { range: f32, fallback: f32, radius: f32 },
    /// 판정 없음(격노·버티기 시작)
    SelfOnly,
    /// v27 조준 지점 원(보조값 × 최대 사거리, 바라보는 쪽). `lob` 속도가 0이 아니면 포물선 비행 시간 뒤 명중
    Aimed { max_range: f32, radius: f32, lob: f32 },
}

/// 화살 속도(cm/s, 클라이언트 FireBowArrow 5200)
const ARROW_SPEED: f32 = 5_200.0;
/// 꿰뚫기: 받는 피해 +15% 4초
const PIERCE_TAKEN: f32 = 1.15;
const PIERCE_MS: u32 = 4_000;
/// 정찰 화살: 맞은 적 4초 드러남
const SCOUT_REVEAL_MS: u32 = 4_000;
/// 후퇴 사격: 뒤로 6m(데모 LaunchCharacter 950cm/s 뒤로 약 0.6초)
const RETREAT_DISTANCE: f32 = 600.0;
/// 밀쳐내기 사격 보호막: 최대 HP 12%, 3초
const PUSH_SHIELD: f32 = 0.12;
const PUSH_SHIELD_MS: u32 = 3_000;

/// v29 대검 패링(행동 번호)
pub(super) const PARRY_ACTION: u8 = 13;
/// v30 방패 내림(행동 번호): 우클릭을 놓았다. 판정 없이 다른 사람 화면의 든 자세를 푼다
pub(super) const GUARD_LOWER_ACTION: u8 = 14;
/// v30 방패를 든 동안(패링 누름 ~ 내림) 앞쪽에서 온 공격의 받는 피해 배율(데모 가설 -50%)
pub(super) const GUARD_TAKEN: f32 = 0.5;
/// 막는 시간(누른 시각부터)
pub(super) const PARRY_WINDOW_MS: u32 = 300;
/// 헛쳤을 때 다른 행동을 못 하는 시간(누른 시각부터). 연타로 늘 막고 있지 못하게 한다
pub(super) const PARRY_RECOVERY_MS: u32 = 800;
/// 앞쪽 판정 반각(도)
const PARRY_HALF_ANGLE: f32 = 100.0;
/// 막힌 공격자 경직
pub(super) const PARRY_STUN_MS: u32 = 1_000;

#[derive(Clone, Copy, Debug)]
struct Def {
    shape: Shape,
    multiplier: f32,
    /// 누른 뒤 첫 판정까지
    windup_ms: u32,
    /// 여러 번 치면 횟수와 간격(회전베기)
    hits: u32,
    interval_ms: u32,
    cooldown_ms: u32,
    /// 이 행동이 끝날 때까지 다른 행동을 받지 않는다
    busy_ms: u32,
    stun_ms: u32,
    knockback: f32,
}

const fn def(shape: Shape, multiplier: f32, windup_ms: u32, cooldown_ms: u32, busy_ms: u32, stun_ms: u32) -> Def {
    Def { shape, multiplier, windup_ms, hits: 1, interval_ms: 0, cooldown_ms, busy_ms, stun_ms, knockback: 0.0 }
}

/// 데모 InArc의 MinDot 0.3 = 반각 약 72.5°, MinDot 0 = 90°
const ARC_NARROW: f32 = 72.5;
const ARC_WIDE: f32 = 90.0;

/// 행동 표. 거리는 데모 값 그대로(판정이 몸 반지름 40cm를 더한다)
fn table(action: u8) -> Option<Def> {
    Some(match action {
        // 기본 3타(데모 Hit Frac 0.36·0.36·0.42 × 동작 약 1초). 재사용 대신 이어 치기 간격으로 막는다
        10 | 11 => def(Shape::Cone { range: 270.0, half_angle: ARC_NARROW }, 1.0, 350, 0, 450, 0),
        12 => def(Shape::Cone { range: 310.0, half_angle: ARC_WIDE }, 1.5, 420, 0, 520, 0),
        // 강타: Q, 5초. 앞 2.8m 가장 가까운 적 하나 200%, 경직 0.5초(동작 46% 지점)
        0 => def(Shape::Nearest { range: 280.0, half_angle: ARC_NARROW }, 2.0, 450, 5_000, 800, 500),
        // 도약 강타: E, 12초. 착지 반경 3m 150%, 경직 0.4초(뛰어오름 18% + 체공 30%)
        1 => def(Shape::Leap { radius: 300.0 }, 1.5, 650, 12_000, 1_100, 400),
        // 격노: F, 30초
        2 => def(Shape::SelfOnly, 0.0, 0, 30_000, 600, 0),
        // 지진참: R, 40초. 1초 준비, 앞 8m × 폭 3m 700%, 넘어뜨림 1.2초
        3 => def(Shape::Line { length: 800.0, half_width: 150.0 }, 7.0, 1_000, 40_000, 1_500, 1_200),
        // 회전베기: 9초. 주변 3m 80% × 3회(1.05초 동안 0.35초 간격)
        4 => Def { hits: 3, interval_ms: 350, ..def(Shape::Around { radius: 300.0 }, 0.8, 210, 9_000, 1_150, 0) },
        // 버티기: 16초. 2초 뒤 주변 2.5m 100% + 3m 밀침, 경직 0.3초
        5 => Def { knockback: 300.0, ..def(Shape::Around { radius: 250.0 }, 1.0, BRACE_MS, 16_000, 400, 300) },
        // 검기 발사: 6초. 15m 직선 첫 적 220%, 검기 22m/s, 판정 반폭 1.3m
        6 => def(Shape::FirstInLine { length: 1_500.0, half_width: 130.0, speed: 2_200.0 }, 2.2, 300, 6_000, 500, 0),
        // 심판의 검: 55초. 15m 안 지점, 1.5초 예고, 반경 5m 700%, 경직 0.5초
        7 => def(Shape::Point { range: 1_500.0, fallback: 800.0, radius: 500.0 }, 7.0, 1_500, 55_000, 1_000, 500),

        // ---- v27 활 사수(TorArcher.cpp BowSkills). 화살 판정 반폭 55cm(거대 화살 145cm) ----
        // 속사: Q, 3초. 35m 70% × 3발(0.11초 간격)
        20 => Def { hits: 3, interval_ms: 110, ..def(Shape::FirstInLine { length: 3_500.0, half_width: 55.0, speed: ARROW_SPEED }, 0.7, 30, 3_000, 440, 0) },
        // 후퇴 사격: E, 12초. 뒤로 6m + 35m 100% × 3발
        21 => Def { hits: 3, interval_ms: 110, ..def(Shape::FirstInLine { length: 3_500.0, half_width: 55.0, speed: ARROW_SPEED }, 1.0, 30, 12_000, 440, 0) },
        // 정찰 화살: F, 12초. 최대 50m 지점 반경 12m 150%, 4초 드러남
        22 => def(Shape::Aimed { max_range: 5_000.0, radius: 1_200.0, lob: 2_700.0 }, 1.5, 30, 12_000, 350, 0),
        // 거대 화살: R, 45초. 1초 준비, 40m 관통 700%, 3m 밀침
        23 => Def { knockback: 300.0, ..def(Shape::Line { length: 4_000.0, half_width: 145.0 }, 7.0, 1_000, 45_000, 1_180, 0) },
        // 강궁 사격: 5초. 충전량에 따라 130~250%, 35~45m(아래 tor_attack에서 보조값으로 바꾼다)
        24 => def(Shape::FirstInLine { length: 3_500.0, half_width: 55.0, speed: ARROW_SPEED }, 1.3, 30, 5_000, 300, 0),
        // 밀쳐내기 사격: 14초. 앞 4m 부채꼴(데모 InArc MinDot 0.5 = 60°) 100% + 3m 밀침, 보호막
        25 => Def { knockback: 300.0, ..def(Shape::Cone { range: 400.0, half_angle: 60.0 }, 1.0, 50, 14_000, 300, 0) },
        // 꿰뚫기: 10초. 0.5초 준비, 30m 첫 적 300%, 받는 피해 +15% 4초
        26 => def(Shape::FirstInLine { length: 3_000.0, half_width: 55.0, speed: ARROW_SPEED }, 3.0, 500, 10_000, 680, 0),
        // 서리 폭풍: 55초. 최대 25m 지점 반경 6m 130% × 4회(1초 간격), 둔화 30%
        27 => Def { hits: 4, interval_ms: 1_000, ..def(Shape::Aimed { max_range: 2_500.0, radius: 600.0, lob: 0.0 }, 1.3, 100, 55_000, 400, 0) },
        // 기본 사격: 0.65초 당겨 놓으면 35m 첫 적 100%. 당기는 시간만큼 연사를 막는다
        30 => def(Shape::FirstInLine { length: 3_500.0, half_width: 55.0, speed: ARROW_SPEED }, 1.0, 0, 0, 600, 0),
        _ => return None,
    })
}

/// 플레이어 하나의 ToR 상태
#[derive(Default)]
pub(super) struct TorState {
    cooldowns: [u32; 8],
    busy_until_ms: u32,
    combo_step: u8,
    last_combo_ms: u32,
    has_combo: bool,
    rage_until_ms: u32,
    brace_until_ms: u32,
    /// 도약 착지(서버가 옮긴다): 시각, 자리, 시전한 시각(그 뒤 경직되면 취소). 후퇴 사격도 같이 쓴다
    leap: Option<(u32, f32, f32, u32)>,
    /// v27 영웅(`HERO_GREATSWORD`·`HERO_BOW`). 입장할 때 정하고 판 중 바뀌지 않는다
    pub(super) hero: u8,
    /// 꿰뚫기에 맞아 받는 피해 +15%인 시각까지
    vulnerable_until_ms: u32,
    /// v29 패링: 인정한 누른 시각과 그때 바라본 방향(없으면 None)
    parry: Option<(u32, f32)>,
    /// v30 방패를 내린 시각(None = 아직 들고 있다). 든 시각은 `parry`. 판정은 지연만큼 늦게 하므로 맞은 순간과 비교한다
    guard_end_ms: Option<u32>,
}

/// `from`이 `position`에서 `yaw` 쪽 ±PARRY_HALF_ANGLE 안인가(겹쳐 서 있으면 앞으로 본다)
fn in_front(yaw: f32, from: Vec3, position: Vec3) -> bool {
    let (dx, dy) = (from.x - position.x, from.y - position.y);
    let distance = dx.hypot(dy);
    if distance < 1.0 {
        return true;
    }
    let radians = yaw.to_radians();
    (dx * radians.cos() + dy * radians.sin()) / distance >= PARRY_HALF_ANGLE.to_radians().cos()
}

/// 행동이 이 영웅의 것인가(대검 0~7·10~12, 활 20~27·30)
fn hero_owns(hero: u8, action: u8) -> bool {
    if hero == HERO_BOW { matches!(action, 20..=27 | 30) } else { matches!(action, 0..=7 | 10..=12) }
}

impl TorState {
    pub(super) fn with_hero(hero: u8) -> TorState {
        TorState { hero, ..TorState::default() }
    }

    /// 새 삶: 버프·준비 중인 도약을 지운다(재사용 시각은 유지)
    pub(super) fn reset_life(&mut self) {
        self.rage_until_ms = 0;
        self.brace_until_ms = 0;
        self.leap = None;
        self.busy_until_ms = 0;
        self.vulnerable_until_ms = 0;
        self.has_combo = false;
        self.parry = None;
        self.guard_end_ms = None;
    }
}

impl Room {
    /// v30 `C_SetHero`: 매치가 시작되기 전(대기·카운트다운)에만 영웅을 바꾼다. 바뀌면 방 전체에,
    /// 거부하면(판 중·ToR 기술 꺼짐) 본인에게만 지금 영웅을 `S_PlayerHero`로 알린다
    pub(super) fn set_hero_command(&mut self, player_id: u32, packet: &CSetHero) {
        let Some(index) = self.find(player_id) else { return };
        let want = if packet.hero == HERO_BOW { HERO_BOW } else { HERO_GREATSWORD };
        let open = self.options.tor_skills && matches!(self.stage, super::Stage::Waiting | super::Stage::Countdown { .. });
        let mut reply = make::<SPlayerHero>();
        reply.player_id = player_id;
        if !open || self.members[index].tor.hero == want {
            reply.hero = self.members[index].tor.hero;
            self.members[index].session.send(buffer(&reply));
            return;
        }
        self.members[index].tor = TorState::with_hero(want);
        log!("방 {} 영웅 바꿈: {} → {}", self.team_code, self.members[index].name, if want == HERO_BOW { "활" } else { "대검" });
        reply.hero = want;
        self.broadcast(buffer(&reply));
    }
}

impl Room {
    /// 최대 체력(ToR 모드)
    pub(super) fn tor_max_hp(&self) -> f32 {
        TOR_MAX_HP
    }

    /// 받는 피해 배율(ToR 모드): 격노 +10%, 버티기 -40%
    pub(super) fn tor_taken_scale(&self, index: usize, now_ms: u32) -> f32 {
        let tor = &self.members[index].tor;
        let mut scale = 1.0;
        if status::active(tor.rage_until_ms, now_ms) {
            scale *= RAGE_TAKEN;
        }
        if status::active(tor.brace_until_ms, now_ms) {
            scale *= BRACE_TAKEN;
        }
        if status::active(tor.vulnerable_until_ms, now_ms) {
            scale *= PIERCE_TAKEN;
        }
        scale
    }

    /// `C_Attack{TorSkill}`: 행동 하나를 받아 판정을 예약한다(기절·경직·사망 확인은 부른 쪽에서 했다)
    pub(super) fn tor_attack(&mut self, index: usize, yaw: f32, raw_action: f32, now_ms: u32) {
        if !raw_action.is_finite() || !(0.0..=255.0).contains(&raw_action) {
            return;
        }
        // 정수 부분 = 행동 번호, 소수 부분 ÷ 0.99 = 보조값(조준 거리 비율·충전량). v26 대검은 정수만 보낸다
        let action = (raw_action + 1e-4).floor() as u8;
        let aux = ((raw_action - action as f32) / 0.99).clamp(0.0, 1.0);
        let Some(mut d) = table(action) else { return };
        let member = &mut self.members[index];
        let name = member.name.clone();
        if !hero_owns(member.tor.hero, action) {
            log!("방 {} ToR 거부: {} 영웅 {}에 없는 행동 {}", self.team_code, name, member.tor.hero, action);
            return;
        }
        if action == 24 {
            // 강궁: 충전량 0~1 → 130~250%, 35~45m
            d.multiplier = 1.3 + 1.2 * aux;
            d.shape = Shape::FirstInLine { length: 3_500.0 + 1_000.0 * aux, half_width: 55.0, speed: ARROW_SPEED };
        }
        let raging = status::active(member.tor.rage_until_ms, now_ms);
        if status::active(member.tor.busy_until_ms, now_ms) {
            return; // 앞 행동 중(클라이언트도 같은 잠금으로 막는다. 지연 차이로 겹친 입력은 버린다)
        }
        let combo = (10..=12).contains(&action);
        if combo {
            // 기본 3타는 순서대로만(1타 → 2타 → 3타), 끊기면 1타부터
            let step = action - 10;
            let chained = member.tor.has_combo && now_ms.wrapping_sub(member.tor.last_combo_ms) < COMBO_WINDOW_MS;
            let expected = if chained { (member.tor.combo_step + 1) % 3 } else { 0 };
            if step != expected && step != 0 {
                log!("방 {} ToR 거부: {} 기본 {}타(기대 {}타)", self.team_code, name, step + 1, expected + 1);
                return;
            }
            member.tor.combo_step = step;
            member.tor.last_combo_ms = now_ms;
            member.tor.has_combo = true;
        } else {
            let slot = (action % 10) as usize; // 대검 0~7, 활 20~27 → 0~7(한 사람은 영웅 하나), 활 기본 사격 30 → 0이지만 재사용 0
            if d.cooldown_ms > 0 && status::active(member.tor.cooldowns[slot], now_ms) {
                log!("방 {} ToR 거부: {} 행동 {} 재사용 대기", self.team_code, name, action);
                return;
            }
            if d.cooldown_ms > 0 {
                member.tor.cooldowns[slot] = now_ms + d.cooldown_ms;
            }
            member.tor.has_combo = false;
        }
        let speed = if raging { RAGE_SPEED } else { 1.0 };
        member.tor.busy_until_ms = now_ms + (d.busy_ms as f32 / speed) as u32;
        member.tor.guard_end_ms.get_or_insert(now_ms); // v30 공격·기술을 쓰면 든 방패가 풀린다
        member.revealed_until_ms = now_ms + super::visibility::ATTACK_REVEAL_MS;
        let origin = member.position;
        let team = member.team;
        let player_id = member.player_id;
        let damage = ATTACK * d.multiplier * if raging { RAGE_DEALT } else { 1.0 };
        let windup = (d.windup_ms as f32 / if combo { speed } else { 1.0 }) as u32;
        let (cos, sin) = (yaw.to_radians().cos(), yaw.to_radians().sin());
        let effects = Effects { stun_ms: d.stun_ms, knockback: d.knockback, ..Effects::default() };
        let tag = self.next_skill_tag;
        self.next_skill_tag = self.next_skill_tag.wrapping_add(1).max(1);

        let mut attack = ActiveAttack::new(AttackKind::TorSkill, now_ms + windup, origin, origin, 0.0, damage);
        attack.attacker_id = player_id;
        attack.attacker_team = team;
        attack.yaw = yaw;
        attack.skill_tag = tag;
        attack.effects = effects;
        attack.tor_action = Some(action);
        match d.shape {
            Shape::SelfOnly => {
                let tor = &mut self.members[index].tor;
                if action == 2 {
                    tor.rage_until_ms = now_ms + RAGE_MS;
                }
                log!("방 {} ToR: {} 행동 {} (자기 강화)", self.team_code, name, action);
                return;
            }
            Shape::Cone { range, half_angle } => {
                attack.radius = range;
                attack.half_angle = half_angle;
            }
            Shape::Nearest { range, half_angle } => {
                attack.radius = range;
                attack.half_angle = half_angle;
                // 지금 부채꼴 안 가장 가까운 적 하나만(명중 순간에도 범위 안이어야 맞는다)
                attack.only_target_id = self.tor_nearest_enemy(index, range + BODY_RADIUS, Some((yaw, half_angle))).unwrap_or(u32::MAX);
            }
            Shape::Around { radius } => {
                attack.radius = radius;
                if action == 5 {
                    self.members[index].tor.brace_until_ms = now_ms + BRACE_MS;
                }
            }
            Shape::Leap { radius } => {
                // 데모: 900cm 안 적이 250cm보다 멀면 그 앞 120cm에, 아니면 바라보는 쪽 700cm
                let target = self.tor_nearest_enemy(index, 900.0, None).map(|id| self.members[self.find(id).unwrap()].position);
                let (mut tx, mut ty) = (origin.x + cos * 700.0, origin.y + sin * 700.0);
                if let Some(t) = target {
                    let (dx, dy) = (t.x - origin.x, t.y - origin.y);
                    let distance = dx.hypot(dy);
                    if distance > 250.0 {
                        tx = t.x - dx / distance * 120.0;
                        ty = t.y - dy / distance * 120.0;
                        attack.yaw = dy.atan2(dx).to_degrees();
                    }
                }
                let (lx, ly) = self.tor_clear_path(origin.x, origin.y, tx, ty);
                attack.center = Vec3 { x: lx, y: ly, z: origin.z };
                attack.origin = attack.center;
                attack.radius = radius;
                self.members[index].tor.leap = Some((now_ms + windup, lx, ly, now_ms));
            }
            Shape::Line { length, half_width } => {
                attack.line_length = length;
                attack.radius = half_width;
                attack.center = Vec3 { x: origin.x + cos * length * 0.5, y: origin.y + sin * length * 0.5, z: origin.z };
            }
            Shape::FirstInLine { length, half_width, speed } => {
                attack.line_length = length;
                attack.radius = half_width;
                attack.ranged = true;
                attack.center = Vec3 { x: origin.x + cos * length * 0.5, y: origin.y + sin * length * 0.5, z: origin.z };
                // 지금 직선 위 가장 가까운 적 하나. 검기가 닿는 시각에 판정한다
                match self.tor_first_in_line(index, yaw, length, half_width) {
                    Some((id, along)) => {
                        attack.only_target_id = id;
                        attack.hit_ms = now_ms + windup + (along / speed * 1000.0) as u32;
                    }
                    None => attack.only_target_id = u32::MAX,
                }
            }
            Shape::Aimed { max_range, radius, lob } => {
                // 조준 지점: 바라보는 쪽 보조값 × 사거리(벽 앞에서 멈춘다). 포물선이면 날아가는 시간 뒤(데모 거리 ÷ 27m/s, 0.45~1.85초)
                let want = (aux * max_range).clamp(100.0, max_range);
                let (tx, ty) = self.tor_clear_path(origin.x, origin.y, origin.x + cos * want, origin.y + sin * want);
                attack.center = Vec3 { x: tx, y: ty, z: origin.z };
                attack.origin = attack.center;
                attack.radius = radius;
                attack.ranged = true;
                if lob > 0.0 {
                    let flight = ((tx - origin.x).hypot(ty - origin.y) / lob).clamp(0.45, 1.85);
                    attack.hit_ms = attack.hit_ms + (flight * 1000.0) as u32;
                }
            }
            Shape::Point { range, fallback, radius } => {
                let at = match self.tor_nearest_enemy(index, range, None) {
                    Some(id) => self.members[self.find(id).unwrap()].position,
                    None => Vec3 { x: origin.x + cos * fallback, y: origin.y + sin * fallback, z: origin.z },
                };
                attack.center = Vec3 { x: at.x, y: at.y, z: origin.z };
                attack.origin = attack.center;
                attack.radius = radius;
                attack.ranged = true;
            }
        }
        if action == 21 {
            // 후퇴 사격: 조준 반대쪽으로 6m(벽 앞에서 멈춤), 0.15초 뒤 서버가 옮긴다
            let (bx, by) = self.tor_clear_path(origin.x, origin.y, origin.x - cos * RETREAT_DISTANCE, origin.y - sin * RETREAT_DISTANCE);
            self.members[index].tor.leap = Some((now_ms + 150, bx, by, now_ms));
        }
        if action == 25 {
            // 밀쳐내기 사격: 자신 보호막(판정 쪽 member.shield_hp가 먼저 받는다)
            let max_hp = self.tor_max_hp();
            let me = &mut self.members[index];
            me.shield_hp = max_hp * PUSH_SHIELD;
            me.shield_until_ms = now_ms + PUSH_SHIELD_MS;
        }
        if action == 27 {
            attack.effects.slow = 0.7; // 둔화 30%(이동 입력 상한 70%), 다음 판정까지
            attack.effects.slow_ms = 1_100;
        }
        log!("방 {} ToR: {} 행동 {} (피해 {:.0}, 명중 {}ms 뒤)", self.team_code, name, action, damage, attack.hit_ms.wrapping_sub(now_ms));
        // 몬스터(원거리 졸개): 같은 모양을 몬스터 판정에도 예약한다. 플레이어 쪽 '한 명만'(강타·화살)은 몬스터에서는
        // 부채꼴 전체·직선 위 첫 몬스터로 근사한다
        let first_monster = match d.shape {
            Shape::FirstInLine { length, half_width, speed } => self.monsters.as_ref().and_then(|monsters| {
                let area = Area::Line { length, half_width };
                monsters
                    .monsters_in(area, origin.x, origin.y, cos, sin)
                    .into_iter()
                    .filter_map(|id| monsters.monster(id).map(|m| (m.x, m.y, (m.x - origin.x) * cos + (m.y - origin.y) * sin)))
                    .min_by(|a, b| a.2.total_cmp(&b.2))
                    .map(|(x, y, along)| (x, y, (along / speed * 1000.0) as u32))
            }),
            _ => None,
        };
        let hits = d.hits.max(1);
        for hit in 0..hits {
            let mut a = attack.clone();
            a.hit_ms = attack.hit_ms + hit * d.interval_ms;
            if hit > 0 && matches!(d.shape, Shape::FirstInLine { .. }) {
                // 여러 발 화살(속사·후퇴 사격): 그때 직선 위 첫 적을 다시 고른다(후퇴 중 위치는 시작 위치 기준 근사)
                a.only_target_id = attack.only_target_id;
            }
            if hit > 0 && matches!(d.shape, Shape::Around { .. }) {
                a.center = self.members[index].position; // 회전베기는 제자리(첫 위치 기준)
                a.origin = a.center;
            }
            let monster_hit = match d.shape {
                Shape::Cone { range, half_angle } | Shape::Nearest { range, half_angle } => Some((Area::Cone { range, half_angle }, origin, a.hit_ms)),
                Shape::Line { length, half_width } => Some((Area::Line { length, half_width }, origin, a.hit_ms)),
                Shape::FirstInLine { .. } => first_monster.map(|(x, y, travel)| {
                    (Area::Circle { radius: 90.0 }, Vec3 { x, y, z: origin.z }, now_ms + windup + hit * d.interval_ms + travel)
                }),
                Shape::Around { radius } | Shape::Leap { radius } | Shape::Point { radius, .. } | Shape::Aimed { radius, .. } => {
                    Some((Area::Circle { radius }, a.center, a.hit_ms))
                }
                Shape::SelfOnly => None,
            };
            if let (Some(monsters), Some((area, at, hit_ms))) = (self.monsters.as_mut(), monster_hit) {
                monsters.queue_area(player_id, 0, area, at.x, at.y, yaw, damage, hit_ms, d.stun_ms);
            }
            self.start_attack(a, now_ms, true);
        }
    }

    /// v29 대검 패링 입력(`C_Attack{TorSkill, charge = 13}`). 기절·경직·사망 확인은 부른 쪽에서 했다
    pub(super) fn tor_parry(&mut self, index: usize, yaw: f32, press_ms: u32, now_ms: u32) {
        let rules = self.rules;
        let member = &mut self.members[index];
        if member.tor.hero != HERO_GREATSWORD {
            log!("방 {} ToR 거부: {} 패링은 대검만", self.team_code, member.name);
            return;
        }
        if status::active(member.tor.busy_until_ms, now_ms) {
            return; // 앞 행동 중
        }
        let accepted = asc_game::combat_rules::clamp_press_time(press_ms, now_ms, asc_game::combat_rules::allowed_rewind_ms(&rules, member.rtt_ms));
        member.tor.parry = Some((accepted, yaw));
        member.tor.guard_end_ms = None;
        member.tor.busy_until_ms = accepted + PARRY_RECOVERY_MS;
        member.tor.has_combo = false;
        log!("방 {} ToR 패링: {} (되감기 {}ms)", self.team_code, member.name, now_ms - accepted);
        // 다른 사람 화면에 막는 동작을 보여 준다(판정 없는 알림)
        let mut start = make::<SAttackStart>();
        start.attack_id = self.next_attack_id;
        self.next_attack_id = self.next_attack_id.wrapping_add(1);
        start.attacker_id = member.player_id;
        start.kind = AttackKind::TorSkill.raw();
        start.start_server_ms = accepted;
        start.hit_server_ms = accepted;
        start.center = member.position;
        start.monster_id = PARRY_ACTION as u16 + 1;
        start.yaw = yaw;
        self.broadcast(buffer(&start));
    }

    /// v30 방패 내림(`C_Attack{TorSkill, charge = 14}`). 판정·잠김 없이 방 전체에 알린다(죽음·경직 중에도: 든 자세가 남지 않게)
    pub(super) fn tor_guard_lower(&mut self, index: usize, yaw: f32, now_ms: u32) {
        let (hero, player_id, position) = {
            let member = &self.members[index];
            (member.tor.hero, member.player_id, member.position)
        };
        if hero != HERO_GREATSWORD {
            return;
        }
        self.members[index].tor.guard_end_ms.get_or_insert(now_ms); // 이미 내렸으면(공격으로 풀림) 먼저 시각을 둔다
        let mut start = make::<SAttackStart>();
        start.attack_id = self.next_attack_id;
        self.next_attack_id = self.next_attack_id.wrapping_add(1);
        start.attacker_id = player_id;
        start.kind = AttackKind::TorSkill.raw();
        start.start_server_ms = now_ms;
        start.hit_server_ms = now_ms;
        start.center = position;
        start.monster_id = GUARD_LOWER_ACTION as u16 + 1;
        start.yaw = yaw;
        self.broadcast(buffer(&start));
    }

    /// 이 공격을 `index`가 패링으로 막는가(`position` = 명중 순간 대상 위치)
    pub(super) fn tor_parries(&self, index: usize, attack: &ActiveAttack, position: Vec3) -> bool {
        if attack.ranged || (attack.attacker_id == 0 && attack.monster_id == 0) {
            return false; // 화살·검기 같은 투사체와 서버 공격(자기장 등)은 막지 못한다. v30: 몬스터 근접 공격은 막는다
        }
        let Some((from_ms, yaw)) = self.members[index].tor.parry else { return false };
        if !(from_ms <= attack.hit_ms && attack.hit_ms <= from_ms + PARRY_WINDOW_MS) {
            return false;
        }
        // 공격이 온 쪽(근접은 공격자 자리, 도약은 착지 중심)이 바라본 방향 앞쪽이어야 한다
        in_front(yaw, self.tor_attack_source(attack), position)
    }

    /// 공격이 온 자리. 몬스터 공격은 몬스터가 선 곳(보스 내려찍기는 origin이 바닥 원 중심이라 내 뒤일 수 있다)
    fn tor_attack_source(&self, attack: &ActiveAttack) -> Vec3 {
        let monster = if attack.monster_id == 0 { None } else { self.monsters.as_ref().and_then(|m| m.monster(attack.monster_id)) };
        monster.map_or(attack.origin, |m| Vec3 { x: m.x, y: m.y, z: attack.origin.z })
    }

    /// v30 방패를 든 동안 앞쪽에서 온 공격은 피해 `GUARD_TAKEN`배(투사체 포함, 바라보는 방향 = 든 순간 방향)
    pub(super) fn tor_guard_scale(&self, index: usize, attack: &ActiveAttack, position: Vec3) -> f32 {
        let tor = &self.members[index].tor;
        match tor.parry {
            Some((from_ms, yaw))
                if from_ms <= attack.hit_ms
                    && tor.guard_end_ms.is_none_or(|end| attack.hit_ms < end)
                    && in_front(yaw, self.tor_attack_source(attack), position) =>
            {
                GUARD_TAKEN
            }
            _ => 1.0,
        }
    }

    /// 패링 성공: 피해 없이 알리고, 막은 사람은 바로 반격할 수 있게, 공격자는 경직
    pub(super) fn tor_parry_success(&mut self, index: usize, attack: &ActiveAttack) {
        let max_hp = self.max_hp_of(index, attack.hit_ms);
        let member = &mut self.members[index];
        member.tor.busy_until_ms = member.tor.busy_until_ms.min(attack.hit_ms);
        member.last_combat_ms = Some(attack.hit_ms);
        let mut result = make::<SHitResult>();
        result.attack_id = attack.attack_id;
        result.target_id = member.player_id;
        result.hit_server_ms = attack.hit_ms;
        result.result = HitResult::Parried.raw();
        result.hp_after = member.hp;
        result.max_hp_after = max_hp;
        log!("방 {} 판정: 공격 {} → {} 패링", self.team_code, attack.attack_id, member.name);
        self.broadcast(buffer(&result));
        self.mark_combat(attack.attacker_id, attack.hit_ms);
        if attack.attacker_id == 0 && attack.monster_id != 0 {
            // v30 몬스터 공격을 막았다: 그 몬스터 1초 경직(정예는 경직되지 않는다, 몬스터 규칙)
            let mut events = MonsterEvents::default();
            if let Some(monsters) = self.monsters.as_mut() {
                monsters.stagger(attack.monster_id, PARRY_STUN_MS, attack.hit_ms, &mut events);
            }
            self.apply_monster_events(&events, attack.hit_ms);
            return;
        }
        if let Some(attacker) = self.find(attack.attacker_id) {
            if !self.members[attacker].dead && !self.is_downed(attacker) {
                let mut stun = attack.clone();
                stun.effects = Effects { stun_ms: PARRY_STUN_MS, ..Effects::default() };
                self.members[attacker].tor.has_combo = false;
                self.apply_effects(attacker, &stun, attack.hit_ms);
            }
        }
    }

    /// v27 활 사수 기술이 맞았을 때 붙는 효과(정찰 화살 드러남, 꿰뚫기 받는 피해 증가)
    pub(super) fn tor_on_hit(&mut self, index: usize, action: u8, hit_ms: u32) {
        let member = &mut self.members[index];
        match action {
            22 => member.revealed_until_ms = member.revealed_until_ms.max(hit_ms + SCOUT_REVEAL_MS),
            26 => member.tor.vulnerable_until_ms = hit_ms + PIERCE_MS,
            _ => {}
        }
    }

    /// 틱마다: 도약 착지(시전자를 옮긴다)
    pub(super) fn update_tor(&mut self, now_ms: u32) {
        if !self.options.tor_skills {
            return;
        }
        for index in 0..self.members.len() {
            let Some((land_ms, x, y, cast_ms)) = self.members[index].tor.leap else { continue };
            if !status::active(land_ms, now_ms) {
                self.members[index].tor.leap = None;
                let member = &self.members[index];
                // 시전 뒤 경직·기절·사망이면 도약도 끊긴다
                let interrupted = member.dead || member.downed.is_some() || (member.interrupt_ms != 0 && !status::active(cast_ms, member.interrupt_ms));
                if !interrupted {
                    let yaw = member.yaw;
                    self.teleport(index, Vec3 { x, y, z: GROUND_Z }, yaw, TeleportReason::SkillDash, now_ms);
                }
            }
        }
    }

    /// 다른 팀의 서 있는 플레이어 중 가장 가까운 사람(부채꼴 조건 선택)
    fn tor_nearest_enemy(&self, index: usize, range: f32, cone: Option<(f32, f32)>) -> Option<u32> {
        let me = &self.members[index];
        let mut best: Option<(f32, u32)> = None;
        for other in &self.members {
            if other.team == me.team || other.dead || other.downed.is_some() || other.rift_gate.is_some() != me.rift_gate.is_some() {
                continue;
            }
            let (dx, dy) = (other.position.x - me.position.x, other.position.y - me.position.y);
            let distance = dx.hypot(dy);
            if distance > range {
                continue;
            }
            if let Some((yaw, half_angle)) = cone {
                if distance > 1.0 {
                    let r = yaw.to_radians();
                    if (dx * r.cos() + dy * r.sin()) / distance < half_angle.to_radians().cos() {
                        continue;
                    }
                }
            }
            if best.is_none_or(|(d, _)| distance < d) {
                best = Some((distance, other.player_id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// 직선 위 첫 적: (id, 시전자에서 앞으로 거리)
    fn tor_first_in_line(&self, index: usize, yaw: f32, length: f32, half_width: f32) -> Option<(u32, f32)> {
        let me = &self.members[index];
        let (cos, sin) = (yaw.to_radians().cos(), yaw.to_radians().sin());
        let mut best: Option<(f32, u32)> = None;
        for other in &self.members {
            if other.team == me.team || other.dead || other.downed.is_some() {
                continue;
            }
            let (ox, oy) = (other.position.x - me.position.x, other.position.y - me.position.y);
            let along = ox * cos + oy * sin;
            let side = (ox * sin - oy * cos).abs();
            if (0.0..=length).contains(&along) && side <= half_width + BODY_RADIUS && best.is_none_or(|(a, _)| along < a) {
                // 벽 뒤는 검기가 닿지 않는다
                if self.options.map.as_ref().is_some_and(|map| map.line_blocked(me.position, other.position)) {
                    continue;
                }
                best = Some((along, other.player_id));
            }
        }
        best.map(|(a, id)| (id, a))
    }

    /// (x0, y0)에서 (x1, y1)로 25cm씩 나아가 벽·장애물 앞에서 멈춘 자리
    fn tor_clear_path(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> (f32, f32) {
        let Some(map) = self.options.map.as_ref() else { return (x1, y1) };
        let (dx, dy) = (x1 - x0, y1 - y0);
        let length = dx.hypot(dy);
        if length < 1.0 {
            return (x0, y0);
        }
        let steps = (length / 25.0).ceil() as i32;
        let (mut x, mut y) = (x0, y0);
        for i in 1..=steps {
            let t = (i as f32 * 25.0 / length).min(1.0);
            let next = Vec3 { x: x0 + dx * t, y: y0 + dy * t, z: 92.0 };
            if map.blocked(next, 32.0) {
                break;
            }
            (x, y) = (next.x, next.y);
        }
        (x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_follows_the_demo() {
        // 원고 7-2: 강타 200%, 도약 150%, 지진참 700%, 회전 80% × 3, 검기 220%, 심판 700%
        let mult = |a| table(a).unwrap().multiplier;
        assert_eq!((mult(0), mult(1), mult(3), mult(4), mult(6), mult(7)), (2.0, 1.5, 7.0, 0.8, 2.2, 7.0));
        assert_eq!((mult(10), mult(11), mult(12)), (1.0, 1.0, 1.5));
        let cd = |a| table(a).unwrap().cooldown_ms;
        assert_eq!([cd(0), cd(1), cd(2), cd(3), cd(4), cd(5), cd(6), cd(7)], [5_000, 12_000, 30_000, 40_000, 9_000, 16_000, 6_000, 55_000]);
        assert_eq!(table(4).unwrap().hits, 3);
        assert!(table(8).is_none() && table(13).is_none());
        assert_eq!(ATTACK, 70.0);
    }

    #[test]
    fn bow_table_follows_the_demo() {
        // TorArcher.cpp BowSkills: 속사 70%×3, 후퇴 100%×3, 정찰 150%, 거대 700%, 강궁 130%~, 밀쳐내기 100%, 꿰뚫기 300%, 서리 130%×4
        let mult = |a| table(a).unwrap().multiplier;
        assert_eq!([mult(20), mult(21), mult(22), mult(23), mult(24), mult(25), mult(26), mult(27), mult(30)], [0.7, 1.0, 1.5, 7.0, 1.3, 1.0, 3.0, 1.3, 1.0]);
        let cd = |a| table(a).unwrap().cooldown_ms;
        assert_eq!([cd(20), cd(21), cd(22), cd(23), cd(24), cd(25), cd(26), cd(27), cd(30)], [3_000, 12_000, 12_000, 45_000, 5_000, 14_000, 10_000, 55_000, 0]);
        assert_eq!((table(20).unwrap().hits, table(27).unwrap().hits), (3, 4));
        assert!(table(28).is_none() && table(31).is_none());
        // 영웅마다 자기 행동만
        assert!(hero_owns(HERO_BOW, 30) && hero_owns(HERO_BOW, 23) && !hero_owns(HERO_BOW, 3) && !hero_owns(HERO_BOW, 10));
        assert!(hero_owns(HERO_GREATSWORD, 12) && !hero_owns(HERO_GREATSWORD, 20) && !hero_owns(HERO_GREATSWORD, 30));
    }
}
