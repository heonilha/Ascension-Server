//! 방 하나: 배틀로얄 매치(최대 4팀 × 3명) 또는 개발 시험용 연습 방(최대 3명).
//!
//! 매치: 몬스터 사냥 + 팀 간 전투. 같은 팀끼리는 공격이 맞지 않는다. 대기 → 카운트다운 → 1~4라운드(사이마다 자기장 축소)
//! → 최후의 1팀 → 결과 표시 뒤 다시 대기. 시간표·자기장·부활 대기는 `asc_game::match_rules`가 정한다.
//!
//! 매치 필드(`asc_game::field`): 캠프 몬스터(맞기 전에는 가만히 있다), 풀숲(밖의 적에게 숨는다, `visibility.rs`),
//! 2라운드의 균열(`rift.rs`). 스킬·스탯 포인트 쓰기는 `loadout.rs`.
//!
//! 방의 상태는 방 태스크 하나만 가진다. 세션은 `RoomHandle`로 명령을 보내고, 방 태스크가 받은 순서대로 처리한다.
//! 명령 처리 사이사이에 20Hz 틱이 돈다. 서로 다른 방은 다른 태스크라서 여러 스레드에서 동시에 돌아간다.
//! 방으로 가는 `RoomHandle`이 모두 사라지면(마지막 사람이 나가고 `RoomManager`가 지우면) 방 태스크가 끝난다.

use crate::clock::server_time_ms;
use crate::log;
use crate::session::{Buffer, SessionHandle};
mod bodies;
mod buffs;
mod downed;
mod goblin;
mod loadout;
mod meditate;
mod rift;
mod skills;
mod status;
mod tor;
mod traits;
mod visibility;

use asc_game::combat_rules::{allowed_rewind_ms, capacity_for, clamp_press_time, in_iframe, rules_for, COOLDOWN_SLACK_MS};
use asc_game::field::FieldLayout;
use asc_game::loadout::Loadout;
use asc_game::match_rules::{self, running_phase, MatchSchedule, RunningPhase, ZONE_CENTER};
use asc_game::monsters::{family, tuning, MonsterEvents, MonsterField, MonsterPlayer, Strike};
use asc_game::progression::{self, Progress, MONSTER_XP};

/// 몬스터 경험치를 함께 받는 팀원 거리(cm, 기획 12.05 G14 "일정 거리" → 30m 임시)
const XP_SHARE_RANGE: f32 = 3000.0;
use asc_game::rng::Rng;
use asc_game::room_layout::{practice_spawn_position, team_spawn_position_at, ARENA_HALF_DEPTH, ARENA_HALF_WIDTH, TEAM_BASE_RADIUS};
use asc_game::CollisionMap;
use asc_movement::{World, GROUND_Z, RADIUS, TICK_RATE};
use asc_protocol::*;
use bytemuck::Zeroable;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// 서버 틱 주기. 이동 묶음을 이 주기로 보내고, 판정 유예가 끝난 공격을 확정한다.
const TICK_INTERVAL: Duration = Duration::from_millis(SERVER_TICK_MS as u64); // 20Hz

// 이동 입력 처리량 제한(속도 조작 방지). 실제 시간 1초에 입력 60개(이동 틱 수)의 1.03배만큼 처리권이 쌓이고,
// 입력 하나마다 하나를 쓴다. 네트워크 몰림을 위해 0.5초 분량까지 모아 두고, 넘치는 입력은 버린다.
// 3% 여유: 0.5초 넘는 끊김으로 처리권이 바닥나도 다시 차오르게 한다(여유가 없으면 그 뒤 작은 흔들림마다 입력을 버린다).
// 대가로 속도 조작의 상한이 달리기 속도의 103%가 된다.
const MAX_INPUT_BACKLOG: f64 = TICK_RATE as f64 * 0.5;
const INPUT_RATE_TOLERANCE: f64 = 1.03;

// 전투 수치(P1 시험값)
/// 시작 최대 체력(체력 스탯 5). 실제 최대 체력은 `asc_game::skills::max_hp`(체력 스탯)와 거대화(`max_hp_of`)
const MAX_HP: f32 = 100.0;
/// 부활 지점에 몰린 몬스터에게 바로 다시 죽지 않게
const RESPAWN_PROTECTION_MS: u32 = 2000;
/// 판정 범위에 더하는 몸 반지름
const BODY_RADIUS: f32 = 40.0;
/// 내려찍기 예고
const SLAM_WINDUP_MS: u32 = 800;
const SLAM_RADIUS: f32 = 220.0;
const SLAM_DAMAGE: f32 = 25.0;
/// PvP 근접 공격 재사용
const SLASH_COOLDOWN_MS: u32 = 600;
/// 공격자 앞 이 거리에 판정 원의 중심
const SLASH_REACH: f32 = 120.0;
const SLASH_RADIUS: f32 = 130.0;
const SLASH_DAMAGE: f32 = 20.0;
/// 위치 이력 보관 시간
const HISTORY_MS: u32 = 1000;

// 플레이어 검기(PvE). 1인 데모의 기본값이다. 성장(무기·각성·레벨) 보정은 아직 서버에 없다.
/// 검기 사이 최소 간격(클라이언트 공격 동작 0.72초에 여유)
const WAVE_COOLDOWN_MS: u32 = 600;
/// 캐릭터 앞 이 거리에서 나간다
const WAVE_MUZZLE: f32 = 45.0;
const WAVE_DAMAGE: f32 = 20.0;
const WAVE_RADIUS: f32 = 55.0;
const WAVE_LIFE_MS: u32 = 1200;
const HEAVY_DAMAGE: f32 = 35.0;
const HEAVY_RADIUS: f32 = 70.0;
const HEAVY_RADIUS_PER_CHARGE: f32 = 160.0;
const HEAVY_PIERCES: i32 = 4;
const HEAVY_PIERCES_PER_CHARGE: f32 = 6.0;
const HEAVY_LIFE_PER_CHARGE_MS: f32 = 800.0;
/// 0.6초 / 최대 3초
const MIN_CHARGE: f32 = 0.2;
/// 완충에 필요한 시간 3초에 10% 여유
const FULL_CHARGE_MS: u32 = 2700;

/// 매치 상태(S_MatchState)를 변화가 없어도 다시 보내는 주기
const MATCH_STATE_INTERVAL_MS: u32 = 2000;
/// 자기장 피해 주기(1초마다 초당 피해를 한 번에 준다)
const ZONE_DAMAGE_INTERVAL_MS: u32 = 1000;
/// 부활 위치 후보 수
const RESPAWN_CANDIDATES: usize = 24;

/// 방의 명령 대기열 크기. 가득 차면 보내는 세션의 읽기가 멈춘다(입력을 쏟아붓는 클라이언트가 메모리를 늘리지 못한다).
const COMMAND_QUEUE: usize = 1024;

/// 몬스터 묶음에 넣는 거리(cm, 받는 사람 기준). 클라이언트는 120m(`MonsterViewRadius`) 안의 몬스터를 만들고
/// 이미 있는 것은 135m까지 유지한다(목록에서 빠지면 지운다). 그보다 여유 있게 150m 안의 몬스터만 보낸다.
/// 500m 필드의 캠프 몬스터 전부(최대 160마리)를 모두에게 20Hz로 보내던 것을 주변 것만 보내도록 줄인다.
pub const MONSTER_VIEW_RADIUS: f32 = 15000.0;

#[derive(Clone, Default)]
pub struct RoomOptions {
    /// 연습 방에서 이 주기(ms)로 서버 내려찍기 시험 패턴을 낸다. 0이면 끈다(회피 판정을 정해진 박자로 시험하는 용도).
    pub practice_slam_interval_ms: u32,
    /// 연습 방에 서버 몬스터를 둔다(증원·추적·공격). 끄면 빈 방이다(회피 판정 시험용).
    pub practice_monsters: bool,
    /// 연습 방 몬스터를 맵 캠프에 둔다(매치와 같은 캠프 몬스터: 맞기 전에는 쫓지 않고, 멀어지면 캠프로 돌아간다).
    /// 끄면 예전 개발 시험용 증원 몬스터(가장 가까운 플레이어를 끝까지 쫓음, 봇 시험 mon_*가 쓴다).
    pub practice_camps: bool,
    /// 시험 서버: 스킬 지우기를 전투 중에도 허용하고, 전부 다시 찍기(SkillAction::Reset, 스킬·스탯 초기화)를 받는다
    pub free_respec: bool,
    /// 기획 수정(2026-12-09): 균열 보류. 켜면 균열이 열리지 않는다(입구·전투장 배치는 그대로)
    pub rift_hold: bool,
    /// 기획 수정(2026-12-09): 학살자 특성 삭제. 켜면 특성 선택을 거부한다(스택·피해 배율이 생기지 않는다)
    pub traits_off: bool,
    /// 매치에 서버 몬스터를 둔다. 끄면 플레이어끼리만 싸운다(회피 판정 시험용).
    pub match_monsters: bool,
    /// 매치 시간표(라운드·축소·부활 대기). 기본은 기획안의 18분(라운드 6/5/4/3분). 데모·시험은 `MatchSchedule::scaled`로 줄인다.
    pub schedule: MatchSchedule,
    /// 처치 경험치 배율(1 = 기본). 시간을 줄인 데모에서 레벨이 같은 속도로 오르게 키운다. 0이면 1로 본다.
    pub xp_scale: f32,
    /// 충돌 지형. 있으면 이동(장애물 안·통과)과 공격(엄폐)을 지형으로도 검사한다. 모든 방이 같은 것을 읽기만 한다.
    pub map: Option<Arc<CollisionMap>>,
    /// 매치 팀 기지 원의 반지름(cm). 없으면 맵의 기지 자리(TEAM_BASE_RADIUS). 봇 시험이 두 팀을 가까이 세울 때만 쓴다.
    pub base_radius: Option<f32>,
    /// 시작 레벨(데모 `--start-level`, 0·1 = 기획대로 1레벨). 판을 새로 시작할 때도 이 레벨로 돌아간다.
    pub start_level: u8,
    /// ToR 대전장(`--respawn-at-base 1`): 매치 부활을 자기장 안 무작위 자리 대신 늘 자기 팀 시작 위치로 한다.
    /// 작은 전투장 맵에서 `--match-base-radius`와 함께 써서 맵 밖으로 부활하지 않게 한다.
    pub respawn_at_base: bool,
    /// v26 ToR 대검 행동 판정(`--tor-skills 1`, room/tor.rs): `C_Attack{TorSkill}`을 데모 수치로 판정하고,
    /// 최대 체력 2100, 방어력·치명타 없음, 격노·버티기 피해 배율을 쓴다.
    pub tor_skills: bool,
    /// 플레이어끼리 겹치지 않게 밀어낸다(`--player-collision 1`, room/bodies.rs)
    pub player_collision: bool,
    /// ToR 원거리 졸개 캠프 수(`--tor-ranged N`, room/tor.rs `tor_camps`). 0이면 ToR 매치에 몬스터가 없다.
    /// `match_monsters`가 꺼져 있어도 이 캠프만 둔다(맵 캠프·증원은 쓰지 않는다)
    pub tor_ranged: u8,
    /// ToR 보스 캠프 수(`--tor-boss N`, room/tor.rs `boss_camps`). 졸개 캠프와 함께 둔다
    pub tor_boss: u8,
}

pub enum RoomCommand {
    /// `team`: 매치 팀 번호 1~4(세션이 확인했다). 연습 방은 0
    Enter {
        session: SessionHandle,
        name: String,
        team: u8,
        /// v27 영웅(ToR)
        hero: u8,
    },
    Leave {
        player_id: u32,
    },
    Input {
        player_id: u32,
        packet: CInput,
        commands: Vec<InputCommand>,
    },
    Dodge {
        player_id: u32,
        packet: CDodge,
    },
    Attack {
        player_id: u32,
        packet: CAttack,
    },
    ReportRtt {
        player_id: u32,
        rtt_ms: u32,
    },
    Respawn {
        player_id: u32,
    },
    Skill {
        player_id: u32,
        packet: CSkillCommand,
    },
    Stat {
        player_id: u32,
        packet: CStatCommand,
    },
    Interact {
        player_id: u32,
        packet: CInteract,
    },
    SkillCast {
        player_id: u32,
        packet: CSkillCast,
    },
    Trait {
        player_id: u32,
        packet: CTraitSelect,
    },
    Revive {
        player_id: u32,
        packet: CRevive,
    },
    Meditate {
        player_id: u32,
        packet: CMeditate,
    },
    /// v30 영웅 바꾸기(매치 시작 전)
    SetHero {
        player_id: u32,
        packet: CSetHero,
    },
    /// 시험용: 방 태스크를 패닉시킨다(패닉한 방의 정리를 시험한다)
    #[cfg(test)]
    Panic,
}

/// 방에 명령을 보내는 손잡이.
#[derive(Clone)]
pub struct RoomHandle {
    commands: mpsc::Sender<RoomCommand>,
    /// 방마다 다른 번호. 같은 (모드, 판 번호)에 방이 다시 만들어져도 옛 방과 구분한다(`RoomManager::release`).
    serial: u64,
}

static NEXT_ROOM_SERIAL: AtomicU64 = AtomicU64::new(1);

impl RoomHandle {
    /// 명령을 보낸다. 방 태스크가 끝나 있으면(패닉) false.
    ///
    /// 방 태스크는 손잡이가 모두 사라져야 정상 종료하므로, 손잡이를 가진 쪽에서 보내기가 실패하면 패닉으로 죽은 것이다.
    pub async fn send(&self, command: RoomCommand) -> bool {
        self.commands.send(command).await.is_ok()
    }

    /// 방 태스크가 끝났는지(패닉).
    pub fn is_closed(&self) -> bool {
        self.commands.is_closed()
    }

    /// 방 태스크가 끝날 때까지 기다린다. 세션이 죽은 방에 남아 있지 않고 바로 끊기 위해 쓴다.
    pub async fn closed(&self) {
        self.commands.closed().await
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }
}

/// 방 태스크를 띄운다. tokio 런타임 안에서 불러야 한다.
///
/// 방 태스크가 패닉하면 명령 수신기가 버려진다: 그 방의 세션은 `RoomHandle::closed`로 알아채 연결을 끊고,
/// `RoomManager`는 다음 입장 때 새 방을 만든다. 여기서는 패닉 내용을 서버 로그에 남긴다.
pub fn spawn(mode: RoomMode, team_code: u32, options: RoomOptions) -> RoomHandle {
    let (commands, receiver) = mpsc::channel(COMMAND_QUEUE);
    let task = tokio::spawn(Room::new(mode, team_code, options).run(receiver));
    tokio::spawn(async move {
        if let Err(error) = task.await {
            if error.is_panic() {
                let payload = error.into_panic();
                let message = payload
                    .downcast_ref::<&str>()
                    .map(|text| text.to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "알 수 없는 패닉".into());
                log!("방 {} ({}) 태스크 패닉: {} → 방을 닫고 접속자를 끊음", team_code, mode_name(mode), message);
            }
        }
    });
    RoomHandle { commands, serial: NEXT_ROOM_SERIAL.fetch_add(1, Ordering::Relaxed) }
}

#[derive(Clone, Copy)]
struct DodgeRecord {
    /// 인정한 회피 시작 시각
    server_ms: u32,
    /// 도착 시각 - 인정 시각
    rewind_ms: u32,
}

struct PositionSample {
    server_ms: u32,
    position: Vec3,
}

struct Member {
    session: SessionHandle,
    player_id: u32,
    name: String,
    slot: usize,
    /// 매치 팀 번호 1~4. 연습 방은 0
    team: u8,
    /// 팀 안에서 몇 번째 자리(0~2). 팀 시작 위치를 정한다
    team_slot: usize,
    position: Vec3,
    velocity: Vec3,
    yaw: f32,
    /// `MoveState` 값. 연출용이라 검사하지 않고 그대로 전달한다
    state: u8,
    dirty: bool,

    // 서버 권한 이동
    sim: MoveSimState,
    /// 마지막으로 처리(또는 버림)한 입력 번호
    last_input_sequence: u32,
    has_input: bool,
    ack_dirty: bool,
    input_credits: f64,
    credit_time: Instant,
    dropped_inputs: u32,
    last_drop_log: Option<Instant>,

    hp: f32,
    /// HP 0. C_Respawn까지 몬스터가 노리지 않고 공격·회피를 받지 않는다
    dead: bool,
    /// 부활 직후 보호: 이 시각 전에 명중하는 공격은 맞지 않는다
    protected_until_ms: u32,
    /// 매치: 이 시각에 서버가 부활시킨다
    respawn_at_ms: Option<u32>,
    /// 매치: 4라운드에 죽어 탈락했다(이 판에서는 부활하지 않는다)
    eliminated: bool,
    /// 레벨·경험치·포인트(한 판 동안 유지, 죽어도 잃지 않는다)
    progress: Progress,
    /// 0 = 아직 모름
    rtt_ms: u32,
    /// 최근 회피 몇 개(판정 유예 동안 필요한 만큼)
    dodges: VecDeque<DodgeRecord>,
    /// 마지막 검기(재사용 대기·충전량 상한 기준)
    last_attack_ms: u32,
    has_attacked: bool,
    /// 마지막 근접 공격. 검기와 따로 센다: 클라이언트는 공격 한 번에 근접 공격과 0.28초 뒤 검기를 함께 보낸다
    last_slash_ms: u32,
    has_slashed: bool,
    history: VecDeque<PositionSample>,

    /// 배운 스킬·분배한 스탯(한 판 동안 유지)
    loadout: Loadout,
    /// 마지막으로 피해를 주고받은 시각(스킬 지우기는 전투 중 불가)
    last_combat_ms: Option<u32>,
    /// 들어가 있는 풀숲
    bush: Option<usize>,
    /// 공격하면 이 시각까지 풀숲 안에서도 보인다
    revealed_until_ms: u32,
    /// 균열 안: 들어온 입구 번호
    rift_gate: Option<usize>,
    /// 이 판에서 균열에 들어갔었다(다시 못 들어간다)
    rift_used: bool,
    /// 균열 입구에 서 있기 시작한 (입구, 시각)
    gate_hold: Option<(usize, u32)>,
    /// 골드(황금 고블린 보상). 한 판 동안 유지
    gold: u32,
    /// 스킬(v10): 스킬 번호 → 다시 쓸 수 있는 시각, 스킬 동작이 끝나는 시각. 마나는 v14에 없앴다
    skill_cooldowns: HashMap<u8, u32>,
    skill_action_until_ms: u32,
    /// 보호막(스킬): 이 시각까지 받는 피해를 먼저 흡수
    shield_hp: f32,
    shield_until_ms: u32,
    /// 버프(스킬, room/buffs.rs): 끝나는 시각(0 = 없음)
    arcane_until_ms: u32,
    thirst_until_ms: u32,
    giant_until_ms: u32,
    /// 상태이상(v12, room/status.rs): 끝나는 시각(0 = 없음), 둔화 이동 입력 상한, 슈퍼아머(경직·밀쳐내기 면역)
    stun_until_ms: u32,
    root_until_ms: u32,
    slow_until_ms: u32,
    slow_factor: f32,
    super_armor_until_ms: u32,
    /// 마지막으로 경직된 시각과 그때의 다음 스킬 번호: 그 전에 시전해 아직 판정 전인 스킬은 끊긴다
    interrupt_ms: u32,
    interrupt_tag: u32,
    /// 특성(v13, room/traits.rs): `TraitKind` 값과 스택. 한 판 동안 유지(죽으면 스택 절반)
    trait_kind: u8,
    trait_stacks: u8,
    /// 기절(v15, room/downed.rs). 있으면 HP 0으로 기어가며 살리기를 기다린다
    downed: Option<downed::Downed>,
    /// v18 명상 중
    meditation: Option<meditate::Meditation>,
    /// 마지막으로 피해를 받은 시각(살리기 채널링 취소)
    last_hurt_ms: u32,
    /// v26 ToR 행동 상태(room/tor.rs)
    tor: tor::TorState,
}

#[derive(Clone)]
struct ActiveAttack {
    attack_id: u32,
    attacker_id: u32,
    /// 공격한 플레이어의 팀(매치). 같은 팀은 맞지 않는다. 0 = 몬스터·서버 공격
    attacker_team: u8,
    kind: AttackKind,
    hit_ms: u32,
    /// 엄폐 검사 시작점: 공격자 위치(근접) 또는 범위 중심(내려찍기)
    origin: Vec3,
    center: Vec3,
    radius: f32,
    damage: f32,
    yaw: f32,
    /// 0보다 크면 center에서 yaw 방향 부채꼴(몬스터 베기)
    half_angle: f32,
    /// 몬스터 공격이면 그 몬스터
    monster_id: u16,
    /// 0이 아니면 이 플레이어만 판정한다(돌진 접촉)
    only_target_id: u32,
    /// 0보다 크면 직선(스킬): origin에서 yaw 방향 이 길이, 반폭 radius
    line_length: f32,
    /// 스킬 시전 번호(0 = 스킬 아님). 회피로 취소할 때 쓴다
    skill_tag: u32,
    /// 맞으면 거는 상태이상(스킬)
    effects: status::Effects,
    /// 시전자가 경직되어 끊겼다
    cancelled: bool,
    /// 판정을 끝낸 플레이어
    resolved: Vec<u32>,
    /// v20: 투사체 명중(화살·검기 스킬). 근접 높이 제한을 받지 않는다
    ranged: bool,
    /// v26 ToR 행동 번호(알릴 때 monster_id = 번호 + 1)
    tor_action: Option<u8>,
}

/// v21 독 장판 하나
struct PoisonPool {
    /// 알린 공격 id(던지기 전에 독거미가 맞아 끊기면 지운다)
    attack_id: u32,
    monster_id: u16,
    x: f32,
    y: f32,
    radius: f32,
    /// 다음 피해 시각(첫 피해 = 떨어진 순간)
    next_tick_ms: u32,
    end_ms: u32,
}

/// v20 고지대: 근접·범위 공격은 중심과 대상의 높이 차가 이보다 크면 닿지 않는다(단상 위아래)
pub(crate) const MELEE_HEIGHT_LIMIT: f32 = 150.0;

impl ActiveAttack {
    fn new(kind: AttackKind, hit_ms: u32, origin: Vec3, center: Vec3, radius: f32, damage: f32) -> ActiveAttack {
        ActiveAttack {
            attack_id: 0,
            attacker_id: 0,
            attacker_team: 0,
            kind,
            hit_ms,
            origin,
            center,
            radius,
            damage,
            yaw: 0.0,
            half_angle: 0.0,
            monster_id: 0,
            only_target_id: 0,
            line_length: 0.0,
            skill_tag: 0,
            effects: status::Effects::default(),
            cancelled: false,
            resolved: Vec::new(),
            ranged: false,
            tor_action: None,
        }
    }
}

/// 매치 진행 단계(방 내부 상태). 진행 중 세부 단계(라운드·축소)는 시작 시각으로 계산한다.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Waiting,
    Countdown {
        start_ms: u32,
        end_ms: u32,
    },
    /// `start_ms` = 1라운드 시작
    Running {
        start_ms: u32,
    },
    Ended {
        start_ms: u32,
        end_ms: u32,
        winner: u8,
        round: u8,
    },
}

struct Room {
    members: Vec<Member>,
    attacks: Vec<ActiveAttack>,
    mode: RoomMode,
    rules: ModeRules,
    team_code: u32,
    options: RoomOptions,
    tick: u32,
    next_attack_id: u32,
    next_slam_ms: u32,
    slam_target: usize,

    // 몬스터(PvE 방, 옵션이 켜져 있을 때만)
    monsters: Option<MonsterField>,
    monster_events: MonsterEvents,
    /// 몬스터 → 예고 중인 공격 id
    monster_attacks: HashMap<u16, u32>,
    /// v21 독거미 독 장판(떨어진 뒤 남아 있는 동안 안에 선 플레이어에게 주기적으로 피해)
    pools: Vec<PoisonPool>,
    /// 직전 틱에 몬스터 목록을 보냈는가(0마리가 되면 빈 목록을 한 번 보낸다)
    sent_monsters: bool,
    last_tick_time: Option<Instant>,

    // 매치
    stage: Stage,
    /// 1라운드를 시작할 때 있던 팀 수. 2팀 이상으로 시작했으면 1팀이 남을 때 끝난다
    started_teams: usize,
    /// 가장 마지막에 죽은 사람의 팀(동시 전멸 판정)
    last_death_team: Option<u8>,
    /// 마지막으로 보낸 (단계, 라운드, 남은 팀 수). 바뀌면 바로 다시 보낸다
    sent_match_key: Option<(u8, u8, u8)>,
    next_match_state_ms: u32,
    next_zone_damage_ms: u32,
    rng: Rng,
    /// 필드 배치(캠프·풀숲·균열). 지형 파일의 표식에서 읽는다
    layout: FieldLayout,
    rift: rift::Rift,
    goblin: goblin::Goblin,
    /// 날아가는 스킬 투사체(v10)
    skill_shots: Vec<skills::SkillShot>,
    next_skill_tag: u32,
    /// (받는 사람, 숨은 사람): 지금 숨김 상태로 알린 쌍
    hidden_pairs: HashSet<(u32, u32)>,
    // 틱 처리 시간 통계(10초마다 로그)
    tick_cost_sum_ms: f64,
    tick_cost_max_ms: f64,
    monster_sim_sum_ms: f64,
    monster_sim_max_ms: f64,
    tick_cost_samples: u32,
}

/// 받는 사람(px, py)의 몬스터 묶음에 (x, y)의 몬스터를 넣는지.
fn in_monster_view(px: f32, py: f32, x: f32, y: f32) -> bool {
    let (dx, dy) = (x - px, y - py);
    dx * dx + dy * dy <= MONSTER_VIEW_RADIUS * MONSTER_VIEW_RADIUS
}

fn mode_name(mode: RoomMode) -> &'static str {
    match mode {
        RoomMode::Match => "매치",
        RoomMode::Practice => "연습",
    }
}

/// 지형을 끈 실행에서 이동 계산에 넘기는 빈 지형.
fn empty_world() -> &'static World {
    static EMPTY: OnceLock<World> = OnceLock::new();
    EMPTY.get_or_init(World::empty)
}

fn buffer<T: Packet>(packet: &T) -> Buffer {
    encode(packet).into()
}

fn progress_packet(member: &Member, gained_xp: u32, reason: ProgressReason, levels_gained: u8) -> SPlayerProgress {
    let p = member.progress;
    let mut packet = make::<SPlayerProgress>();
    packet.player_id = member.player_id;
    packet.level = p.level;
    packet.xp = p.xp;
    packet.xp_to_next = p.xp_to_next();
    packet.skill_points = p.skill_points;
    packet.awakening_points = p.awakening_points;
    packet.stat_points = p.stat_points;
    packet.gained_xp = gained_xp;
    packet.reason = reason.raw();
    packet.levels_gained = levels_gained;
    packet.gold = member.gold;
    packet.trait_kind = member.trait_kind;
    packet.trait_stacks = member.trait_stacks;
    packet
}

fn to_info(member: &Member) -> PlayerInfo {
    let mut info = PlayerInfo::zeroed();
    info.player_id = member.player_id;
    copy_name(&mut info.name, &member.name);
    info.position = member.position;
    info.yaw = member.yaw;
    info.team = member.team;
    info.hero = member.tor.hero;
    info
}

/// `server_ms` 이전의 가장 마지막 표본. 이력이 비었으면 현재 위치.
fn position_at(member: &Member, server_ms: u32) -> Vec3 {
    let mut position = member.position;
    for sample in &member.history {
        if sample.server_ms > server_ms {
            break;
        }
        position = sample.position;
    }
    if let Some(first) = member.history.front() {
        if first.server_ms > server_ms {
            position = first.position;
        }
    }
    position
}

impl Room {
    fn new(mode: RoomMode, team_code: u32, options: RoomOptions) -> Room {
        let layout = if mode == RoomMode::Match { FieldLayout::from_map(options.map.as_deref()) } else { FieldLayout::default() };
        Room {
            members: Vec::new(),
            attacks: Vec::new(),
            mode,
            rules: rules_for(mode),
            team_code,
            options,
            tick: 0,
            next_attack_id: 1,
            next_slam_ms: 0,
            slam_target: 0,
            monsters: None,
            monster_events: MonsterEvents::default(),
            monster_attacks: HashMap::new(),
            pools: Vec::new(),
            sent_monsters: false,
            last_tick_time: None,
            stage: Stage::Waiting,
            started_teams: 0,
            last_death_team: None,
            sent_match_key: None,
            next_match_state_ms: 0,
            next_zone_damage_ms: 0,
            rng: Rng::new(team_code.wrapping_mul(2246822519) ^ 0x5bd1_e995),
            layout,
            rift: rift::Rift::default(),
            goblin: goblin::Goblin::default(),
            skill_shots: Vec::new(),
            next_skill_tag: 1,
            hidden_pairs: HashSet::new(),
            tick_cost_sum_ms: 0.0,
            tick_cost_max_ms: 0.0,
            monster_sim_sum_ms: 0.0,
            monster_sim_max_ms: 0.0,
            tick_cost_samples: 0,
        }
    }

    async fn run(mut self, mut commands: mpsc::Receiver<RoomCommand>) {
        let now_ms = server_time_ms();
        self.next_slam_ms = now_ms.wrapping_add(self.options.practice_slam_interval_ms);
        let tor_ranged = self.mode == RoomMode::Match && (self.options.tor_ranged > 0 || self.options.tor_boss > 0);
        let monsters = match self.mode {
            RoomMode::Practice => self.options.practice_monsters,
            RoomMode::Match => self.options.match_monsters || tor_ranged,
        };
        if monsters {
            let mut field = MonsterField::new(self.options.map.clone(), self.team_code.wrapping_mul(2654435761) ^ now_ms, now_ms);
            if tor_ranged {
                // ToR 대전장: 맵 캠프 대신 원거리 졸개 캠프만
                field.set_spawning(false);
                field.set_camps(&tor::tor_camps(self.options.tor_ranged, self.options.tor_boss), now_ms);
            } else if self.mode == RoomMode::Match {
                // 매치 필드: 증원 대신 캠프. 캠프 몬스터는 공격받기 전에는 쫓지 않는다
                field.set_spawning(false);
                field.set_camps(&self.layout.camps, now_ms);
            } else if self.options.practice_camps {
                // 연습 방 기본: 매치와 같은 맵 캠프(멀어지면 돌아간다). 방 배치(균열·풀숲)는 연습 방 그대로 둔다
                field.set_spawning(false);
                field.set_camps(&FieldLayout::from_map(self.options.map.as_deref()).camps, now_ms);
            }
            self.monsters = Some(field);
        }
        let (iframe_ms, rewind_cap_ms) = (self.rules.iframe_ms, self.rules.rewind_cap_ms);
        log!(
            "방 {} 생성 ({}, 무적 {}ms, 되감기 상한 {}ms{})",
            self.team_code,
            mode_name(self.mode),
            iframe_ms,
            rewind_cap_ms,
            if self.monsters.is_some() { ", 몬스터 있음" } else { "" }
        );

        let mut next = Instant::now();
        loop {
            next += TICK_INTERVAL;
            // 멈춰 있다 깨어났을 때 밀린 틱을 몰아서 돌지 않는다.
            let now = Instant::now();
            if now.saturating_duration_since(next) > Duration::from_secs(1) {
                next = now;
            }
            let wake = tokio::time::sleep_until(next.into());
            tokio::pin!(wake);
            loop {
                tokio::select! {
                    command = commands.recv() => match command {
                        Some(command) => self.handle(command),
                        None => {
                            log!("방 {} 닫힘", self.team_code);
                            return;
                        }
                    },
                    _ = &mut wake => break,
                }
            }
            self.update();
        }
    }

    fn handle(&mut self, command: RoomCommand) {
        match command {
            RoomCommand::Enter { session, name, team, hero } => self.enter_as(session, name, team, hero),
            RoomCommand::Leave { player_id } => self.leave(player_id),
            RoomCommand::Input { player_id, packet, commands } => self.input(player_id, &packet, &commands),
            RoomCommand::Dodge { player_id, packet } => self.dodge(player_id, &packet),
            RoomCommand::Attack { player_id, packet } => self.attack(player_id, &packet),
            RoomCommand::ReportRtt { player_id, rtt_ms } => {
                if let Some(index) = self.find(player_id) {
                    self.members[index].rtt_ms = rtt_ms.min(5000);
                }
            }
            RoomCommand::Respawn { player_id } => self.respawn(player_id),
            RoomCommand::Skill { player_id, packet } => self.skill_command(player_id, &packet),
            RoomCommand::Stat { player_id, packet } => self.stat_command(player_id, &packet),
            RoomCommand::Interact { player_id, packet } => self.interact(player_id, &packet, server_time_ms()),
            RoomCommand::SkillCast { player_id, packet } => self.skill_cast(player_id, &packet, server_time_ms()),
            RoomCommand::Trait { player_id, packet } => self.trait_select(player_id, &packet),
            RoomCommand::Revive { player_id, packet } => self.revive_command(player_id, &packet, server_time_ms()),
            RoomCommand::Meditate { player_id, packet } => self.meditate_command(player_id, &packet, server_time_ms()),
            RoomCommand::SetHero { player_id, packet } => self.set_hero_command(player_id, &packet),
            #[cfg(test)]
            RoomCommand::Panic => panic!("시험용 패닉"),
        }
    }

    fn find(&self, player_id: u32) -> Option<usize> {
        self.members.iter().position(|m| m.player_id == player_id)
    }

    fn free_slot(&self) -> Option<usize> {
        (0..capacity_for(self.mode) as usize).find(|slot| self.members.iter().all(|m| m.slot != *slot))
    }

    fn broadcast(&self, buffer: Buffer) {
        for member in &self.members {
            member.session.send(buffer.clone());
        }
    }

    #[cfg(test)]
    fn enter(&mut self, session: SessionHandle, name: String, team: u8) {
        self.enter_as(session, name, team, HERO_GREATSWORD);
    }

    /// v27: 영웅을 정해 들어온다(ToR 모드가 아니면 대검으로 센다)
    fn enter_as(&mut self, session: SessionHandle, name: String, team: u8, hero: u8) {
        if self.find(session.id()).is_some() {
            return;
        }
        let Some(slot) = self.free_slot() else {
            // RoomManager가 정원을 먼저 확인하므로 여기 오면 버그다.
            log!("방 {} 빈 자리 없음 (세션 {})", self.team_code, session.id());
            return;
        };

        let team = if self.mode == RoomMode::Match { team } else { 0 };
        // 팀 안의 빈 자리(0~2). RoomManager가 팀 정원을 먼저 확인했다.
        let team_slot = (0..3).find(|s| self.members.iter().all(|m| m.team != team || m.team_slot != *s)).unwrap_or(0);
        let position = match self.mode {
            RoomMode::Match => self.team_spawn(team, team_slot),
            RoomMode::Practice => practice_spawn_position(slot),
        };
        let mut sim = MoveSimState::zeroed();
        sim.x = position.x;
        sim.y = position.y;
        let now_ms = server_time_ms();
        let member = Member {
            player_id: session.id(),
            session,
            name,
            slot,
            team,
            team_slot,
            position,
            velocity: Vec3::zeroed(),
            yaw: 0.0,
            state: MoveState::Idle.raw(),
            dirty: false,
            sim,
            last_input_sequence: 0,
            has_input: false,
            ack_dirty: false,
            input_credits: MAX_INPUT_BACKLOG,
            credit_time: Instant::now(),
            dropped_inputs: 0,
            last_drop_log: None,
            hp: if self.options.tor_skills { TOR_MAX_HP } else { MAX_HP },
            dead: false,
            protected_until_ms: 0,
            respawn_at_ms: None,
            eliminated: false,
            progress: Progress::at_level_on(self.options.start_level, self.curve()),
            rtt_ms: 0,
            dodges: VecDeque::new(),
            last_attack_ms: 0,
            has_attacked: false,
            last_slash_ms: 0,
            has_slashed: false,
            history: VecDeque::from([PositionSample { server_ms: now_ms, position }]),
            loadout: Loadout::default(),
            last_combat_ms: None,
            bush: None,
            revealed_until_ms: 0,
            rift_gate: None,
            rift_used: false,
            gate_hold: None,
            gold: 0,
            skill_cooldowns: HashMap::new(),
            skill_action_until_ms: 0,
            shield_hp: 0.0,
            shield_until_ms: 0,
            arcane_until_ms: 0,
            thirst_until_ms: 0,
            giant_until_ms: 0,
            stun_until_ms: 0,
            root_until_ms: 0,
            slow_until_ms: 0,
            slow_factor: 1.0,
            super_armor_until_ms: 0,
            interrupt_ms: 0,
            interrupt_tag: 0,
            trait_kind: TraitKind::None.raw(),
            trait_stacks: 0,
            downed: None,
            meditation: None,
            last_hurt_ms: 0,
            tor: tor::TorState::with_hero(if self.options.tor_skills && hero == HERO_BOW { HERO_BOW } else { HERO_GREATSWORD }),
        };

        self.goblin.dirty = true; // 황금 고블린 상태를 새로 온 사람에게도
        // 새로 온 사람에게: 입장 결과 + 판정 규칙 + 이미 있던 사람들
        let others: Vec<PlayerInfo> = self.members.iter().map(to_info).collect();
        let mut reply = make::<SEnterRoom>();
        reply.result = EnterResult::Ok.raw();
        reply.team_code = self.team_code;
        reply.mode = self.mode.raw();
        reply.floor = 1;
        reply.spawn_position = position;
        reply.spawn_yaw = 0.0;
        reply.capacity = capacity_for(self.mode);
        reply.rules = self.rules;
        reply.server_time_ms = now_ms;
        member.session.send(encode_with_entries(reply, &others).into());

        // 이미 있던 사람들에게: 새로 온 사람
        let mut joined = make::<SPlayerJoined>();
        joined.player = to_info(&member);
        self.broadcast(buffer(&joined));

        log!("방 {} 입장: {} (팀 {}, 슬롯 {}, 인원 {}/{})", self.team_code, member.name, team, slot, self.members.len() + 1, capacity_for(self.mode));
        let session = member.session.clone();
        self.members.push(member);
        if self.mode == RoomMode::Match {
            session.send(buffer(&self.match_state(now_ms)));
        }
        // 새로 온 사람에게 방 안 모두의 레벨, 다른 사람들에게 새로 온 사람의 레벨
        for other in &self.members {
            if other.player_id != session.id() {
                session.send(buffer(&progress_packet(other, 0, ProgressReason::None, 0)));
            }
        }
        let newcomer = self.members.last().expect("방금 넣었다");
        self.broadcast(buffer(&progress_packet(newcomer, 0, ProgressReason::None, 0)));
        self.send_loadout(self.members.len() - 1, LoadoutResult::Ok, 0, 0);
        if self.mode == RoomMode::Match {
            session.send(buffer(&self.rift_state(now_ms)));
        }
    }

    /// 몬스터 경험치를 함께 받을 팀원(매치): 같은 팀, 서 있음(죽음·기절 제외), 막타 친 사람과 30m 안, 같은 쪽(둘 다 균열 밖 또는 같은 균열 안).
    fn xp_sharers(&self, killer_id: u32) -> Vec<u32> {
        let Some(k) = self.find(killer_id) else { return Vec::new() };
        if self.mode != RoomMode::Match {
            return Vec::new();
        }
        let killer = &self.members[k];
        self.members
            .iter()
            .filter(|m| {
                m.player_id != killer_id
                    && m.team == killer.team
                    && m.up()
                    && m.rift_gate == killer.rift_gate
                    && (m.position.x - killer.position.x).hypot(m.position.y - killer.position.y) <= XP_SHARE_RANGE
            })
            .map(|m| m.player_id)
            .collect()
    }

    /// 경험치를 주고 모두에게 알린다(배율 적용, 최소 1).
    /// 레벨 곡선: ToR 방(`--tor-skills 1`)은 원고 5-4
    fn curve(&self) -> progression::Curve {
        if self.options.tor_skills { progression::Curve::Tor } else { progression::Curve::Ascension }
    }

    fn award_xp(&mut self, player_id: u32, base: u32, reason: ProgressReason) {
        let Some(index) = self.find(player_id) else { return };
        let scale = if self.options.xp_scale > 0.0 { self.options.xp_scale } else { 1.0 };
        let amount = ((base as f32 * scale).round() as u32).max(1);
        let team_code = self.team_code;
        let member = &mut self.members[index];
        let levels = member.progress.gain(amount);
        if levels > 0 {
            log!("방 {} 레벨업: {} → {}레벨", team_code, member.name, member.progress.level);
        }
        let packet = progress_packet(member, amount, reason, levels);
        self.broadcast(buffer(&packet));
        if levels > 0 {
            self.send_loadout(index, LoadoutResult::Ok, 0, 0); // 남은 포인트가 늘었다
        }
    }

    /// 한 판을 새로 시작할 때 모두 1레벨로
    fn reset_progress(&mut self) {
        let curve = self.curve();
        for member in &mut self.members {
            member.progress = Progress::at_level_on(self.options.start_level, curve);
            member.gold = 0;
            member.loadout = Loadout::default();
            member.last_combat_ms = None;
        }
        self.reset_trait_stacks();
        for member in &self.members {
            self.broadcast(buffer(&progress_packet(member, 0, ProgressReason::None, 0)));
        }
        for index in 0..self.members.len() {
            self.send_loadout(index, LoadoutResult::Ok, 0, 0);
            // 스탯이 초기화되어 최대 체력이 줄었을 수 있다(v14)
            let max = self.max_hp_of(index, server_time_ms());
            if self.members[index].hp > max {
                self.members[index].hp = max;
            }
            self.send_hp(index, 0.0, server_time_ms());
        }
    }

    fn leave(&mut self, player_id: u32) {
        let Some(index) = self.find(player_id) else { return };
        let member = self.members.remove(index);
        log!("방 {} 퇴장: {}", self.team_code, member.name);
        self.cancel_revives_by(player_id, server_time_ms());
        if self.mode == RoomMode::Match {
            self.check_team_wipe(member.team, server_time_ms(), false); // 마지막으로 서 있던 팀원이 나가면 기절한 팀원도 죽는다
        }
        if let Some(monsters) = self.monsters.as_mut() {
            monsters.set_damage_scale(player_id, 1.0);
        }

        self.hidden_pairs.retain(|&(viewer, target)| viewer != player_id && target != player_id);
        let mut left = make::<SPlayerLeft>();
        left.player_id = player_id;
        self.broadcast(buffer(&left));
        if self.mode == RoomMode::Match {
            self.check_winner(server_time_ms());
        }
    }

    fn input(&mut self, player_id: u32, packet: &CInput, commands: &[InputCommand]) {
        let Some(index) = self.find(player_id) else { return };
        let status_ms = server_time_ms();
        // v18 명상: 이동 입력이나 회피가 들어오면 끝난다
        if self.members[index].meditation.is_some()
            && commands.iter().any(|c| { c.move_x }.hypot(c.move_y) > meditate::MEDITATE_MOVE_DEADZONE || c.flags & asc_movement::INPUT_DODGE != 0)
        {
            self.meditation_interrupted(player_id, status_ms);
        }
        let member = &mut self.members[index];

        // 처리권: 실제 시간만큼 쌓인다. 입력을 더 빨리 보내도(속도 조작) 초당 약 62틱(60 × 1.03) 넘게 움직일 수 없다.
        let now = Instant::now();
        member.input_credits =
            (member.input_credits + (now - member.credit_time).as_secs_f64() * TICK_RATE as f64 * INPUT_RATE_TOLERANCE).min(MAX_INPUT_BACKLOG);
        member.credit_time = now;

        let world: &World = match &self.options.map {
            Some(map) => map.world(),
            None => empty_world(),
        };
        let mut dropped = 0;
        for (i, command) in commands.iter().enumerate() {
            let sequence = packet.first_sequence.wrapping_add(i as u32);
            if member.has_input && sequence <= member.last_input_sequence {
                continue; // 이미 처리한 번호
            }
            member.has_input = true;
            member.last_input_sequence = sequence;
            if member.input_credits < 1.0 {
                dropped += 1; // 버린 입력도 번호는 처리한 것으로 친다. 클라이언트는 확정 상태로 재조정된다
                continue;
            }
            member.input_credits -= 1.0;
            let command = status::limit_input(member, command, status_ms); // 경직·속박·둔화
            // v19 이동 속도: 민첩(스탯 1번)만큼. 클라이언트 예측도 같은 배율을 쓴다
            let scale = asc_movement::speed_scale_for(member.loadout.stats[1] as i32);
            if self.options.tor_skills {
                asc_movement::step_tor(&mut member.sim, &command, world, scale); // v28 뛰기·높은 점프
            } else {
                asc_movement::step_scaled(&mut member.sim, &command, world, scale);
            }
        }
        if self.options.map.is_none() {
            // 지형을 끈 시험 실행: 맵 범위만 지킨다
            member.sim.x = { member.sim.x }.clamp(-ARENA_HALF_WIDTH + RADIUS, ARENA_HALF_WIDTH - RADIUS);
            member.sim.y = { member.sim.y }.clamp(-ARENA_HALF_DEPTH + RADIUS, ARENA_HALF_DEPTH - RADIUS);
        }

        if dropped > 0 {
            member.dropped_inputs += dropped;
            if member.last_drop_log.is_none_or(|last| now - last > Duration::from_secs(1)) {
                member.last_drop_log = Some(now);
                log!("방 {} 입력 초과로 버림: {} (누적 {}개)", self.team_code, member.name, member.dropped_inputs);
            }
        }

        member.position = Vec3 { x: member.sim.x, y: member.sim.y, z: GROUND_Z + member.sim.z }; // v20: 발 높이만큼 위
        member.velocity = Vec3 { x: member.sim.vx, y: member.sim.vy, z: member.sim.vz };
        if { packet.yaw }.is_finite() {
            member.yaw = packet.yaw;
        }
        member.state = packet.state;
        member.dirty = true;
        member.ack_dirty = true;

        // 판정 때 "명중 시각에 그 플레이어가 있던 곳"을 찾기 위해 도착 시각과 함께 남긴다.
        let now_ms = server_time_ms();
        member.history.push_back(PositionSample { server_ms: now_ms, position: member.position });
        while member.history.len() > 1 && now_ms.wrapping_sub(member.history[0].server_ms) > HISTORY_MS {
            member.history.pop_front();
        }
    }

    fn dodge(&mut self, player_id: u32, packet: &CDodge) {
        let Some(index) = self.find(player_id) else { return };
        let arrival_ms = server_time_ms();
        if !self.can_dodge(index, arrival_ms) {
            log!("방 {} 회피 거부(경직·속박): {}", self.team_code, self.members[index].name);
            return;
        }
        if self.members[index].dead || self.is_downed(index) {
            return;
        }
        self.cancel_revives_by(player_id, arrival_ms); // 회피하면 살리기가 끊긴다
        self.meditation_interrupted(player_id, arrival_ms);
        let member = &mut self.members[index];

        let press_ms = packet.press_server_ms;
        let allowed = allowed_rewind_ms(&self.rules, member.rtt_ms);
        let accepted_ms = clamp_press_time(press_ms, arrival_ms, allowed);

        // 재사용 대기는 인정한 시각끼리 비교한다. 시각을 앞당겨도 직전 회피보다 앞설 수 없다.
        if let Some(last) = member.dodges.back() {
            if accepted_ms + COOLDOWN_SLACK_MS < last.server_ms + self.rules.dodge_cooldown_ms as u32 {
                log!("방 {} 회피 거부(재사용 대기): {} (직전 {}ms, 이번 {}ms)", self.team_code, member.name, last.server_ms, accepted_ms);
                return;
            }
        }

        member.dodges.push_back(DodgeRecord { server_ms: accepted_ms, rewind_ms: arrival_ms - accepted_ms });
        while member.dodges.len() > 4 {
            member.dodges.pop_front();
        }
        let requested = arrival_ms as i32 as i64 - press_ms as i32 as i64;
        log!("방 {} 회피: {} (요청 되감기 {}ms → 인정 {}ms, 허용 {}ms)", self.team_code, member.name, requested, arrival_ms - accepted_ms, allowed);
        // 회피는 시전 중인 스킬을 끊는다(아직 판정하지 않은 범위·쏘지 않은 투사체)
        member.skill_action_until_ms = arrival_ms;
        self.cancel_skills(player_id, arrival_ms);
    }

    fn attack(&mut self, player_id: u32, packet: &CAttack) {
        let yaw = packet.yaw;
        if !yaw.is_finite() {
            return;
        }
        let Some(index) = self.find(player_id) else { return };
        if AttackKind::from_raw(packet.kind) == Some(AttackKind::TorSkill)
            && self.options.tor_skills
            && self.mode == RoomMode::Match
            && packet.charge.is_finite()
            && (packet.charge + 1e-4).floor() == tor::GUARD_LOWER_ACTION as f32
        {
            self.tor_guard_lower(index, yaw, server_time_ms()); // v30 방패 내림: 알림뿐이라 기절·경직 중에도 보낸다
            return;
        }
        if self.members[index].dead || self.is_downed(index) {
            return; // 기절 중에는 공격하지 못한다
        }
        let now_ms = server_time_ms();
        if self.stunned(index, now_ms) {
            return; // 경직 중에는 공격하지 못한다
        }
        self.cancel_revives_by(player_id, now_ms); // 공격하면 살리기가 끊긴다
        self.meditation_interrupted(player_id, now_ms);
        // 12.17: 공격·기술을 쓰면 그 방향을 바로 바라본다. 이동 입력의 방향만 쓰면 상대 화면은 예전 방향으로
        // 동작을 시작한 뒤 늦게 돈다(시전자 화면과 동작이 어긋남). 다음 이동 묶음에 실어 보낸다
        self.members[index].yaw = yaw;
        self.members[index].dirty = true;
        let kind = AttackKind::from_raw(packet.kind);

        // v26 ToR 대검 행동(room/tor.rs)
        if kind == Some(AttackKind::TorSkill) {
            if self.options.tor_skills && self.mode == RoomMode::Match {
                if packet.charge.is_finite() && (packet.charge + 1e-4).floor() == tor::PARRY_ACTION as f32 {
                    self.tor_parry(index, yaw, packet.press_server_ms, now_ms); // v29 대검 패링
                } else {
                    self.tor_attack(index, yaw, packet.charge, now_ms);
                }
            }
            return;
        }

        // 활 기본 공격(v16): 화살 투사체. 몬스터와 매치의 다른 팀 플레이어를 친다
        if kind == Some(AttackKind::Arrow) {
            self.bow_attack(index, yaw, packet.charge, now_ms);
            return;
        }
        // 검기(투사체)는 몬스터를 친다(두 모드 공통).
        if matches!(kind, Some(AttackKind::Wave | AttackKind::HeavyWave)) {
            if self.monsters.is_some() {
                self.wave(index, packet, kind == Some(AttackKind::HeavyWave), now_ms);
            }
            return;
        }
        // 근접 공격(기본 공격): 앞 부채꼴의 몬스터(몬스터가 있는 모든 방)와, 매치에서는 다른 팀 플레이어를 친다.
        if kind != Some(AttackKind::Slash) {
            return;
        }

        // 시작은 서버 도착 시각 기준이다. 공격 준비 시간이 공격자 쪽 지연을 흡수하므로 되감지 않는다.
        let member = &mut self.members[index];
        // v17 공격 속도: 민첩만큼 기본 공격 간격이 줄어든다(최대 2배)
        let cooldown = (SLASH_COOLDOWN_MS as f32 / asc_game::skills::attack_speed(member.loadout.stats)) as u32;
        if member.has_slashed && now_ms.wrapping_sub(member.last_slash_ms) < cooldown {
            return;
        }
        member.has_slashed = true;
        member.last_slash_ms = now_ms;
        member.revealed_until_ms = now_ms + visibility::ATTACK_REVEAL_MS;
        let origin = member.position;
        let hit_ms = now_ms + self.rules.attack_windup_ms as u32;
        // 버프: 피의 갈증(공격력), 마검 발현(사거리·추가 마법 피해)
        let (reach, magic) = self.arcane(index, now_ms);
        let damage = SLASH_DAMAGE * (1.0 + self.attack_bonus(index, now_ms)) * (1.0 + magic);
        if let Some(monsters) = &mut self.monsters {
            let area = asc_game::monsters::Area::Cone { range: tuning::SLASH_RANGE * reach, half_angle: tuning::SLASH_HALF_ANGLE };
            monsters.queue_area(player_id, 0, area, origin.x, origin.y, yaw, damage, hit_ms, 0);
        }
        if self.mode != RoomMode::Match {
            return;
        }

        let member = &self.members[index];
        let radians = yaw * std::f32::consts::PI / 180.0;
        let center = Vec3 { x: origin.x + SLASH_REACH * reach * radians.cos(), y: origin.y + SLASH_REACH * reach * radians.sin(), z: origin.z };
        let mut attack = ActiveAttack::new(AttackKind::Slash, hit_ms, origin, center, SLASH_RADIUS * reach, damage);
        attack.attacker_id = player_id;
        attack.attacker_team = member.team;
        self.start_attack(attack, now_ms, true);
    }

    fn wave(&mut self, index: usize, packet: &CAttack, heavy: bool, now_ms: u32) {
        let member = &mut self.members[index];
        // 검기 사이 간격. 클라이언트 공격 동작(0.72초)보다 빨리 쏠 수 없다.
        let interval = if member.has_attacked { now_ms.wrapping_sub(member.last_attack_ms) } else { u32::MAX };
        if interval < WAVE_COOLDOWN_MS {
            return;
        }

        let (yaw, requested) = (packet.yaw, packet.charge);
        let mut charge = 0.0f32;
        if heavy {
            // 충전은 직전 공격이 끝난 뒤에야 시작할 수 있으므로, 지난 시간으로 모을 수 있었던 양까지만 인정한다.
            let possible = if interval == u32::MAX { 1.0 } else { ((interval - WAVE_COOLDOWN_MS) as f32 / FULL_CHARGE_MS as f32).min(1.0) };
            charge = (if requested.is_finite() { requested.clamp(0.0, 1.0) } else { 0.0 }).min(possible);
            if charge < MIN_CHARGE - 0.02 {
                log!("방 {} 충전 검기 거부: {} (요청 {:.2}, 가능 {:.2})", self.team_code, member.name, requested, possible);
                return;
            }
        }
        member.has_attacked = true;
        member.last_attack_ms = now_ms;
        member.revealed_until_ms = now_ms + visibility::ATTACK_REVEAL_MS;

        let radians = yaw * std::f32::consts::PI / 180.0;
        let (x, y) = (member.position.x + WAVE_MUZZLE * radians.cos(), member.position.y + WAVE_MUZZLE * radians.sin());
        let damage = if heavy { HEAVY_DAMAGE * (1.0 + charge * 2.0) } else { WAVE_DAMAGE };
        let radius = if heavy { HEAVY_RADIUS + charge * HEAVY_RADIUS_PER_CHARGE } else { WAVE_RADIUS };
        let pierces = if heavy { HEAVY_PIERCES + (charge * HEAVY_PIERCES_PER_CHARGE).round() as i32 } else { 1 };
        let life_ms = if heavy { WAVE_LIFE_MS + (charge * HEAVY_LIFE_PER_CHARGE_MS) as u32 } else { WAVE_LIFE_MS };
        let owner_id = member.player_id;

        let Some(monsters) = &mut self.monsters else { return };
        let mut spawn = make::<SWaveSpawn>();
        spawn.wave_id = monsters.spawn_wave(owner_id, x, y, yaw, damage, radius, pierces, life_ms, now_ms);
        spawn.owner_id = owner_id;
        spawn.x = x;
        spawn.y = y;
        spawn.yaw = yaw;
        spawn.radius = radius;
        spawn.speed = tuning::WAVE_SPEED;
        spawn.life_ms = life_ms as u16;
        spawn.charge = charge;
        self.broadcast(buffer(&spawn));
    }

    /// C_Respawn: 연습 방만 받는다. 매치는 서버가 부활 대기 뒤에 스스로 부활시킨다.
    fn respawn(&mut self, player_id: u32) {
        let Some(index) = self.find(player_id) else { return };
        if self.mode != RoomMode::Practice || !self.members[index].dead {
            return;
        }
        let position = practice_spawn_position(self.members[index].slot);
        self.revive(index, position, server_time_ms());
    }

    /// 살려서 `position`으로 옮기고 HP를 채운 뒤 모두에게 알린다.
    fn revive(&mut self, index: usize, position: Vec3, now_ms: u32) {
        let player_id = self.members[index].player_id;
        let member = &mut self.members[index];
        member.dead = false;
        member.downed = None;
        member.eliminated = false;
        member.respawn_at_ms = None;
        member.rift_gate = None;
        member.gate_hold = None;
        member.hp = if self.options.tor_skills { TOR_MAX_HP } else { asc_game::skills::max_hp(member.loadout.stats) }; // 거대화는 아래 reset_skills가 끈다
        member.tor.reset_life();
        member.protected_until_ms = now_ms + RESPAWN_PROTECTION_MS;
        member.position = position;
        member.velocity = Vec3::zeroed();
        member.sim = MoveSimState::zeroed();
        member.sim.x = member.position.x;
        member.sim.y = member.position.y;
        member.dodges.clear();
        member.history.clear();
        member.history.push_back(PositionSample { server_ms: now_ms, position: member.position });
        // 본인은 S_MoveAck의 새 상태로 재조정된다
        member.dirty = true;
        member.ack_dirty = true;

        let mut packet = make::<SRespawn>();
        packet.player_id = player_id;
        packet.position = member.position;
        packet.hp = member.hp;
        packet.max_hp = member.hp;
        log!("방 {} 부활: {}", self.team_code, member.name);
        self.broadcast(buffer(&packet));
        self.reset_skills(index, now_ms);
    }

    /// 위치만 옮긴다(HP 그대로, 균열 입장·퇴장). 본인은 S_MoveAck의 새 상태로 재조정된다.
    fn teleport(&mut self, index: usize, position: Vec3, yaw: f32, reason: TeleportReason, now_ms: u32) {
        let member = &mut self.members[index];
        member.position = position;
        member.velocity = Vec3::zeroed();
        member.yaw = yaw;
        member.sim = MoveSimState::zeroed();
        member.sim.x = position.x;
        member.sim.y = position.y;
        member.dodges.clear();
        member.history.clear();
        member.history.push_back(PositionSample { server_ms: now_ms, position });
        member.gate_hold = None;
        member.dirty = true;
        member.ack_dirty = true;
        let mut packet = make::<STeleport>();
        packet.player_id = member.player_id;
        packet.position = position;
        packet.yaw = yaw;
        packet.reason = reason.raw();
        let (x, y) = (position.x, position.y);
        log!("방 {} 순간 이동({:?}): {} → ({:.0}, {:.0})", self.team_code, reason, member.name, x, y);
        self.broadcast(buffer(&packet));
    }

    /// 공격을 등록하고(`announce`면 S_AttackStart로 알리고) 공격 id를 돌려준다. `hit_ms`에 판정한다.
    fn start_attack(&mut self, mut attack: ActiveAttack, start_ms: u32, announce: bool) -> u32 {
        attack.attack_id = self.next_attack_id;
        self.next_attack_id = self.next_attack_id.wrapping_add(1);
        if announce {
            let mut start = make::<SAttackStart>();
            start.attack_id = attack.attack_id;
            start.attacker_id = attack.attacker_id;
            start.kind = attack.kind.raw();
            start.start_server_ms = start_ms;
            start.hit_server_ms = attack.hit_ms;
            start.center = attack.center;
            // 부채꼴은 중심 사이 거리 기준 사거리를 알린다(판정은 radius + 몸 반지름으로 한다).
            start.radius = if attack.half_angle > 0.0 { attack.radius + BODY_RADIUS } else { attack.radius };
            start.damage = attack.damage;
            start.monster_id = attack.tor_action.map_or(attack.monster_id, |a| a as u16 + 1);
            start.yaw = attack.yaw;
            start.half_angle = attack.half_angle;
            self.broadcast(buffer(&start));
        }
        let id = attack.attack_id;
        self.attacks.push(attack);
        id
    }

    // ---- 매치 진행 ----

    /// 진행 중이면 지금의 세부 단계(라운드·축소)와 1라운드 시작 뒤 지난 시간
    fn running(&self, now_ms: u32) -> Option<(RunningPhase, u32)> {
        match self.stage {
            Stage::Running { start_ms } => {
                let elapsed = now_ms.wrapping_sub(start_ms);
                Some((running_phase(&self.options.schedule, elapsed), elapsed))
            }
            _ => None,
        }
    }

    /// 지금 자기장 반지름. 시작 전·결과 표시 중에는 1라운드 크기(맵 전체)
    fn zone_radius(&self, now_ms: u32) -> f32 {
        self.running(now_ms).map_or(self.options.schedule.zone_radius[0], |(phase, elapsed)| phase.radius_at(elapsed))
    }

    /// 사람이 한 명이라도 있는 팀 수
    fn present_teams(&self) -> usize {
        let mut teams: Vec<u8> = self.members.iter().map(|m| m.team).collect();
        teams.sort_unstable();
        teams.dedup();
        teams.len()
    }

    /// 탈락하지 않은 사람이 있는 팀(오름차순, 중복 없음). 부활 대기 중인 사람도 살아 있는 팀으로 친다.
    fn alive_teams(&self) -> Vec<u8> {
        let mut teams: Vec<u8> = self.members.iter().filter(|m| !m.eliminated).map(|m| m.team).collect();
        teams.sort_unstable();
        teams.dedup();
        teams
    }

    fn team_spawn(&self, team: u8, slot: usize) -> Vec3 {
        team_spawn_position_at(team, slot, self.options.base_radius.unwrap_or(TEAM_BASE_RADIUS))
    }

    fn match_state(&self, now_ms: u32) -> SMatchState {
        let mut state = make::<SMatchState>();
        state.zone_x = ZONE_CENTER.0;
        state.zone_y = ZONE_CENTER.1;
        let first = self.options.schedule.zone_radius[0];
        state.zone_radius_from = first;
        state.zone_radius_to = first;
        state.zone_next_radius = first;
        state.teams_alive = self.alive_teams().len() as u8;
        state.respawn_allowed = 1;
        match self.stage {
            Stage::Waiting => state.phase = MatchPhase::Waiting.raw(),
            Stage::Countdown { start_ms, end_ms } => {
                state.phase = MatchPhase::Countdown.raw();
                state.phase_start_server_ms = start_ms;
                state.phase_end_server_ms = end_ms;
            }
            Stage::Running { start_ms } => {
                let phase = running_phase(&self.options.schedule, now_ms.wrapping_sub(start_ms));
                state.phase = phase.phase.raw();
                state.round = phase.round;
                state.phase_start_server_ms = start_ms + phase.start_offset_ms;
                state.phase_end_server_ms = start_ms + phase.end_offset_ms;
                state.zone_radius_from = phase.radius_from;
                state.zone_radius_to = phase.radius_to;
                state.zone_next_radius = phase.next_radius;
                state.zone_damage_percent = phase.damage_percent;
                state.respawn_allowed = phase.respawn_wait_ms.is_some() as u8;
            }
            Stage::Ended { start_ms, end_ms, winner, round } => {
                state.phase = MatchPhase::Ended.raw();
                state.round = round;
                state.phase_start_server_ms = start_ms;
                state.phase_end_server_ms = end_ms;
                state.winner_team = winner;
            }
        }
        state
    }

    fn broadcast_match_state(&mut self, now_ms: u32) {
        let state = self.match_state(now_ms);
        self.sent_match_key = Some((state.phase, state.round, state.teams_alive));
        self.next_match_state_ms = now_ms + MATCH_STATE_INTERVAL_MS;
        self.broadcast(buffer(&state));
    }

    /// 틱마다: 단계 진행 → 자기장 피해 → 부활 → 상태 알림.
    fn update_match(&mut self, now_ms: u32) {
        let schedule = self.options.schedule;
        match self.stage {
            Stage::Waiting => {
                if self.present_teams() >= schedule.start_teams as usize {
                    self.stage = Stage::Countdown { start_ms: now_ms, end_ms: now_ms + schedule.countdown_ms };
                    log!("방 {} 매치 카운트다운 ({}팀)", self.team_code, self.present_teams());
                }
            }
            Stage::Countdown { end_ms, .. } => {
                if self.present_teams() < schedule.start_teams as usize {
                    self.stage = Stage::Waiting;
                    log!("방 {} 매치 대기로 돌아감(팀 부족)", self.team_code);
                } else if now_ms >= end_ms {
                    self.start_round_one(now_ms);
                }
            }
            Stage::Running { .. } => {
                if now_ms >= self.next_zone_damage_ms {
                    self.next_zone_damage_ms = now_ms + ZONE_DAMAGE_INTERVAL_MS;
                    self.apply_zone_damage(now_ms);
                    self.apply_rift_zone_damage(now_ms);
                }
                self.update_rift(now_ms);
                self.update_downed(now_ms); // 기절 시간·살리기
            }
            Stage::Ended { end_ms, .. } => {
                if now_ms >= end_ms {
                    self.reset_match(now_ms);
                }
            }
        }

        // 부활 대기가 끝난 사람
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.dead && !member.eliminated && member.respawn_at_ms.is_some_and(|at| now_ms >= at) {
                let position = self.safe_respawn_position(member.team, now_ms);
                self.revive(index, position, now_ms);
            }
        }

        let key = {
            let state = self.match_state(now_ms);
            (state.phase, state.round, state.teams_alive)
        };
        if self.sent_match_key != Some(key) || now_ms >= self.next_match_state_ms {
            self.broadcast_match_state(now_ms);
        }
        self.maybe_broadcast_rift_state(now_ms);
        self.update_goblin(now_ms);
    }

    /// 1라운드 시작: 모두 살려 팀 시작 위치로 옮긴다.
    fn start_round_one(&mut self, now_ms: u32) {
        self.stage = Stage::Running { start_ms: now_ms };
        self.started_teams = self.present_teams();
        self.last_death_team = None;
        self.next_zone_damage_ms = now_ms + ZONE_DAMAGE_INTERVAL_MS;
        log!("방 {} 매치 시작: {}팀 {}명, 총 {}초", self.team_code, self.started_teams, self.members.len(), self.options.schedule.total_ms() / 1000);
        self.reset_rift(now_ms);
        self.reset_goblin();
        self.revive_everyone_at_bases(now_ms);
        self.reset_progress(); // 시작 전에 모은 경험치는 이어지지 않는다
        if let Some(monsters) = &mut self.monsters {
            // 새 판: 캠프를 모두 새로 채운다
            if self.options.tor_ranged > 0 || self.options.tor_boss > 0 {
                monsters.set_camps(&tor::tor_camps(self.options.tor_ranged, self.options.tor_boss), now_ms);
            } else {
                monsters.set_camps(&self.layout.camps, now_ms);
            }
        }
    }

    /// 결과 표시가 끝났다: 다음 판을 위해 대기로 돌아간다.
    fn reset_match(&mut self, now_ms: u32) {
        self.stage = Stage::Waiting;
        self.started_teams = 0;
        log!("방 {} 매치 초기화 → 대기", self.team_code);
        self.reset_rift(now_ms);
        self.reset_goblin();
        self.revive_everyone_at_bases(now_ms);
        self.reset_progress();
    }

    fn revive_everyone_at_bases(&mut self, now_ms: u32) {
        for index in 0..self.members.len() {
            let position = self.team_spawn(self.members[index].team, self.members[index].team_slot);
            self.revive(index, position, now_ms);
        }
    }

    /// 자기장 밖 플레이어에게 1초 분량 피해(초당 최대 체력의 n%).
    /// 같은 피해 틱에 죽은 사람은 동시에 죽은 것으로 본다: 여러 팀이 같이 죽어 아무도 안 남으면 무승부(승리 팀 0).
    fn apply_zone_damage(&mut self, now_ms: u32) {
        let Some((phase, elapsed)) = self.running(now_ms) else { return };
        let radius = phase.radius_at(elapsed);
        if phase.damage_percent <= 0.0 {
            return;
        }
        let mut died_teams: Vec<u8> = Vec::new();
        for index in 0..self.members.len() {
            let max_hp = self.max_hp_of(index, now_ms);
            let damage = max_hp * phase.damage_percent / 100.0; // 초당 최대 체력의 n%
            let member = &mut self.members[index];
            if member.dead || member.downed.is_some() || member.rift_gate.is_some() || !match_rules::outside_zone(member.position.x, member.position.y, radius) {
                continue; // 균열 안은 전투장 자기장(rift.rs)만 받는다. 기절한 사람은 기절 시간이 2배로 준다(downed.rs)
            }
            member.hp = (member.hp - damage).max(0.0);
            let mut result = make::<SHitResult>();
            result.attack_id = 0; // 자기장
            result.target_id = member.player_id;
            result.result = HitResult::Hit.raw();
            result.damage = damage;
            result.hp_after = member.hp;
            result.max_hp_after = max_hp;
            result.hit_server_ms = now_ms;
            let zero = member.hp <= 0.0;
            if zero {
                log!("방 {} 자기장 HP 0: {}", self.team_code, member.name);
            }
            self.broadcast(buffer(&result));
            // HP 0: 기절하거나(팀원이 서 있으면) 죽는다
            if zero && self.hp_zero(index, DeathCause::Zone, 0, now_ms, false) {
                died_teams.push(self.members[index].team);
            }
        }
        if !died_teams.is_empty() {
            died_teams.dedup();
            if died_teams.iter().any(|&t| t != died_teams[0]) {
                self.last_death_team = None; // 여러 팀이 동시에
            }
            self.check_winner(now_ms);
        }
    }

    /// 사망 처리(HP 0이 된 직후). 매치: 부활 시각을 정하거나 탈락시키고 알린 뒤 승패를 본다. 연습 방은 C_Respawn을 기다린다.
    /// `check`가 거짓이면 승패 확인을 부른 쪽이 한다(같은 틱에 여러 명이 죽을 때).
    fn on_death(&mut self, index: usize, cause: DeathCause, killer_id: u32, now_ms: u32, check: bool) {
        self.lose_trait_stacks(index); // 특성: 죽으면 스택 절반
        if self.mode != RoomMode::Match {
            return;
        }
        let in_rift = self.members[index].rift_gate.is_some();
        let wait = match self.stage {
            Stage::Waiting | Stage::Countdown { .. } => Some(self.options.schedule.pregame_respawn_ms),
            // 균열 안에서 죽으면 탈락 없이 밖에서 부활한다(20초)
            Stage::Running { .. } if in_rift => Some(self.options.schedule.rift.respawn_ms),
            Stage::Running { .. } => self.running(now_ms).and_then(|(phase, _)| phase.respawn_wait_ms),
            Stage::Ended { end_ms, .. } => Some(end_ms.saturating_sub(now_ms)), // 초기화 때 모두 살아난다
        };
        if in_rift {
            self.rift_member_died(index, now_ms);
        }
        let member = &mut self.members[index];
        member.respawn_at_ms = wait.map(|w| now_ms + w);
        member.eliminated = wait.is_none();
        self.last_death_team = Some(member.team);
        let mut died = make::<SPlayerDied>();
        died.player_id = member.player_id;
        died.killer_id = killer_id;
        died.cause = cause.raw();
        died.respawn_server_ms = member.respawn_at_ms.unwrap_or(0);
        log!("방 {} {}: {} (팀 {}, 원인 {:?})", self.team_code, if member.eliminated { "탈락" } else { "부활 대기" }, member.name, member.team, cause);
        self.broadcast(buffer(&died));
        if check {
            self.check_winner(now_ms);
        }
    }

    /// 진행 중에 남은 팀이 1팀 이하(2팀 이상으로 시작했을 때) 또는 0팀이면 끝낸다.
    fn check_winner(&mut self, now_ms: u32) {
        let Some((phase, _)) = self.running(now_ms) else { return };
        let alive = self.alive_teams();
        let over = if self.started_teams >= 2 { alive.len() <= 1 } else { alive.is_empty() };
        if !over {
            return;
        }
        let winner = match_rules::winner(&alive, self.last_death_team).unwrap_or(0);
        let end_ms = now_ms + self.options.schedule.ended_ms;
        self.stage = Stage::Ended { start_ms: now_ms, end_ms, winner, round: phase.round };
        if winner == 0 {
            log!("방 {} 매치 종료: 무승부(동시 전멸, {}라운드)", self.team_code, phase.round);
        } else {
            log!("방 {} 매치 종료: 팀 {} 승리 ({}라운드)", self.team_code, winner, phase.round);
        }
        self.broadcast_match_state(now_ms);
    }

    /// 자기장 안 안전한 부활 위치: 후보 중 장애물에 막히지 않고 자기장 안쪽에 있으면서 가장 가까운 적과 가장 먼 곳.
    /// 후보는 팀 시작 위치와 자기장 안 무작위 점들이다. 쓸 만한 곳이 없으면 자기장 중심 근처.
    fn safe_respawn_position(&mut self, team: u8, now_ms: u32) -> Vec3 {
        if self.options.respawn_at_base {
            return self.team_spawn(team, 1);
        }
        let radius = self.zone_radius(now_ms);
        let inner = (radius * 0.75 - 100.0).max(0.0);
        let enemies: Vec<(f32, f32)> = self.members.iter().filter(|m| m.team != team && !m.dead).map(|m| (m.position.x, m.position.y)).collect();
        let mut candidates = vec![self.team_spawn(team, 1)];
        for _ in 0..RESPAWN_CANDIDATES {
            let angle = self.rng.range(0.0, std::f32::consts::TAU);
            let distance = inner * self.rng.range(0.0, 1.0).sqrt();
            candidates.push(Vec3 { x: ZONE_CENTER.0 + distance * angle.cos(), y: ZONE_CENTER.1 + distance * angle.sin(), z: GROUND_Z });
        }
        let usable = |p: &Vec3| {
            let (x, y) = (p.x, p.y);
            x.abs() <= ARENA_HALF_WIDTH - 100.0
                && y.abs() <= ARENA_HALF_DEPTH - 100.0
                && !match_rules::outside_zone(x, y, inner.max(1.0))
                && !self.options.map.as_ref().is_some_and(|map| map.blocked(Vec3 { x, y, z: 92.0 }, 40.0))
        };
        let score = |p: &Vec3| enemies.iter().map(|&(ex, ey)| (p.x - ex).hypot(p.y - ey)).fold(f32::MAX, f32::min);
        candidates.into_iter().filter(|p| usable(p)).max_by(|a, b| score(a).total_cmp(&score(b))).unwrap_or(Vec3 {
            x: ZONE_CENTER.0 + 150.0,
            y: ZONE_CENTER.1,
            z: GROUND_Z,
        })
    }

    // ---- 몬스터 ----

    fn update_monsters(&mut self, now_ms: u32, dt: f32) {
        let Some(monsters) = &mut self.monsters else { return };
        let players: Vec<MonsterPlayer> = self
            .members
            .iter()
            .map(|m| MonsterPlayer { id: m.player_id, x: m.position.x, y: m.position.y, alive: m.up(), zone: m.rift_gate.is_some() as u8 })
            .collect();

        let mut events = std::mem::take(&mut self.monster_events);
        events.clear();
        let sim_start = Instant::now();
        monsters.update(now_ms, dt, &players, &mut events);
        let sim_ms = sim_start.elapsed().as_secs_f64() * 1000.0;
        self.monster_sim_sum_ms += sim_ms;
        self.monster_sim_max_ms = self.monster_sim_max_ms.max(sim_ms);
        self.apply_monster_events(&events, now_ms);
        self.monster_events = events; // 할당한 버퍼를 다음 틱에 다시 쓴다

        // 받는 사람마다 주변(MONSTER_VIEW_RADIUS) 몬스터만 보낸다. 목록에서 빠진 몬스터는 클라이언트가 지운다.
        // 방의 몬스터가 0마리가 되면 빈 목록을 한 번 보내 클라이언트가 지우게 한다.
        let Some(monsters) = &self.monsters else { return };
        let monsters = monsters.monsters();
        if monsters.is_empty() && !self.sent_monsters {
            return;
        }
        self.sent_monsters = !monsters.is_empty();
        let all: Vec<(f32, f32, MonsterEntry)> = monsters
            .iter()
            .map(|monster| {
                let entry = MonsterEntry {
                    id: monster.id,
                    kind: monster.kind,
                    state: monster.shown_state(now_ms).raw(),
                    x: (monster.x / asc_protocol::MONSTER_POS_UNIT).round() as i16,
                    y: (monster.y / asc_protocol::MONSTER_POS_UNIT).round() as i16,
                    yaw: ((monster.yaw / 360.0 * 256.0).round() as i32 & 0xFF) as u8,
                    hp: monster.hp.ceil() as u16,
                };
                (monster.x, monster.y, entry)
            })
            .collect();
        let mut batch = make::<SMonsterBatch>();
        batch.server_tick = self.tick;
        let mut entries: Vec<MonsterEntry> = Vec::with_capacity(all.len());
        for member in &self.members {
            entries.clear();
            let (px, py) = (member.position.x, member.position.y);
            entries.extend(all.iter().filter(|(x, y, _)| in_monster_view(px, py, *x, *y)).map(|(_, _, entry)| *entry));
            member.session.send(encode_with_entries(batch, &entries).into());
        }
    }

    fn apply_monster_events(&mut self, events: &MonsterEvents, now_ms: u32) {
        // 예고 시작·취소는 일어난 순서대로 처리한다.
        for tell in &events.tells {
            if tell.cancel {
                let Some(attack_id) = self.monster_attacks.remove(&tell.monster_id) else { continue };
                // 명중 시각이 이미 지나 판정을 기다리는 공격은 그대로 둔다(이미 휘두른 공격이다).
                if self.attacks.iter().any(|a| a.attack_id == attack_id && a.hit_ms <= now_ms) {
                    continue;
                }
                self.attacks.retain(|a| a.attack_id != attack_id);
                self.pools.retain(|p| p.attack_id != attack_id);
                let mut cancel = make::<SAttackCancel>();
                cancel.attack_id = attack_id;
                self.broadcast(buffer(&cancel));
                continue;
            }
            let at = Vec3 { x: tell.x, y: tell.y, z: GROUND_Z };
            if tell.strike != Strike::Legacy {
                self.start_family_attack(tell, now_ms);
                continue;
            }
            if tell.kind == 1 {
                // 돌진: 예고만 알린다. 피해는 돌진 중 실제로 닿았을 때(DashTouch) 판정한다.
                let attack_id = self.next_attack_id;
                self.next_attack_id = self.next_attack_id.wrapping_add(1);
                let mut start = make::<SAttackStart>();
                start.attack_id = attack_id;
                start.kind = AttackKind::MonsterCharge.raw();
                start.start_server_ms = tell.start_ms;
                start.hit_server_ms = tell.hit_ms; // 출발 시각
                start.center = at;
                start.radius = tuning::DASH_SPEED * tuning::DASH_MS as f32 / 1000.0; // 돌진 거리
                start.damage = tuning::DASH_DAMAGE * tell.power;
                start.monster_id = tell.monster_id;
                start.yaw = tell.yaw;
                self.broadcast(buffer(&start));
                self.monster_attacks.insert(tell.monster_id, attack_id);
            } else {
                let mut attack = ActiveAttack::new(
                    AttackKind::MonsterArc,
                    tell.hit_ms,
                    at,
                    at,
                    tuning::ARC_RANGE - BODY_RADIUS,
                    tuning::ARC_DAMAGE[tell.kind as usize] * tell.power,
                );
                attack.yaw = tell.yaw;
                attack.half_angle = tuning::ARC_HALF_ANGLE;
                attack.monster_id = tell.monster_id;
                let attack_id = self.start_attack(attack, tell.start_ms, true);
                self.monster_attacks.insert(tell.monster_id, attack_id);
            }
        }
        // 돌진 접촉: 닿은 순간이 명중 시각이다. 그 플레이어만, 회피 무적·지연 보정을 거쳐 판정한다.
        for touch in &events.dash_touches {
            let at = Vec3 { x: touch.x, y: touch.y, z: GROUND_Z };
            let mut attack =
                ActiveAttack::new(AttackKind::MonsterCharge, now_ms, at, at, tuning::DASH_HIT_DISTANCE - BODY_RADIUS, tuning::DASH_DAMAGE * touch.power);
            attack.monster_id = touch.monster_id;
            attack.only_target_id = touch.player_id;
            self.start_attack(attack, now_ms, false);
        }
        for hit in &events.hits {
            if hit.attacker_id != 0 {
                self.lifesteal(hit.attacker_id, hit.damage, now_ms); // 피의 갈증
            }
            let mut packet = make::<SMonsterHit>();
            packet.monster_id = hit.monster_id;
            packet.attacker_id = hit.attacker_id;
            packet.damage = hit.damage;
            packet.hp_after = hit.hp_after.ceil() as u16;
            packet.x = hit.x;
            packet.y = hit.y;
            packet.crit = hit.crit as u8;
            self.broadcast(buffer(&packet));
            self.mark_combat(hit.attacker_id, now_ms);
            if hit.hp_after <= 0.0 {
                self.monster_attacks.remove(&hit.monster_id);
                self.gain_trait_stack(hit.attacker_id, TraitKind::MonsterSlayer); // 몬스터 학살자
                if self.goblin_killed(hit.monster_id, hit.attacker_id) {
                    continue; // 황금 고블린: 경험치 대신 잡은 팀에 골드
                }
                // 처치한 사람(막타)과 30m 안의 팀원(매치)에게 같은 경험치(기획 12.05 G14)
                let xp = if self.options.tor_skills {
                    progression::tor_monster_xp(hit.kind)
                } else {
                    MONSTER_XP[(hit.kind as usize).min(MONSTER_XP.len() - 1)]
                };
                self.award_xp(hit.attacker_id, xp, ProgressReason::Monster);
                for mate in self.xp_sharers(hit.attacker_id) {
                    self.award_xp(mate, xp, ProgressReason::Monster);
                }
                self.on_monster_killed(hit.monster_id, now_ms);
            }
        }
        for end in &events.wave_ends {
            let mut packet = make::<SWaveEnd>();
            packet.wave_id = end.wave_id;
            packet.x = end.x;
            packet.y = end.y;
            self.broadcast(buffer(&packet));
        }
    }

    /// v21 새 계열 몬스터의 예고를 판정으로 바꾼다(`monster_attacks`에 넣어 경직으로 끊길 수 있게 한다)
    fn start_family_attack(&mut self, tell: &asc_game::monsters::Tell, now_ms: u32) {
        let at = Vec3 { x: tell.x, y: tell.y, z: GROUND_Z };
        let announce = |room: &mut Room, kind: AttackKind, center: Vec3, radius: f32, extra: f32| -> u32 {
            // 피해 없는 알림(포효·순간이동·독 장판): 판정 목록에 넣지 않는다
            let attack_id = room.next_attack_id;
            room.next_attack_id = room.next_attack_id.wrapping_add(1);
            let mut start = make::<SAttackStart>();
            start.attack_id = attack_id;
            start.kind = kind.raw();
            start.start_server_ms = tell.start_ms;
            start.hit_server_ms = tell.hit_ms;
            start.center = center;
            start.radius = radius;
            start.monster_id = tell.monster_id;
            start.yaw = tell.yaw;
            start.half_angle = extra;
            room.broadcast(buffer(&start));
            attack_id
        };
        let attack_id = match tell.strike {
            Strike::Legacy => return,
            Strike::Arc { range, half_angle, damage } => {
                let mut attack = ActiveAttack::new(AttackKind::MonsterArc, tell.hit_ms, at, at, range - BODY_RADIUS, damage * tell.power);
                attack.yaw = tell.yaw;
                attack.half_angle = half_angle;
                attack.monster_id = tell.monster_id;
                self.start_attack(attack, tell.start_ms, true)
            }
            Strike::Slam { x, y, radius, damage } => {
                let center = Vec3 { x, y, z: GROUND_Z };
                let mut attack = ActiveAttack::new(AttackKind::MonsterSlam, tell.hit_ms, center, center, radius, damage * tell.power);
                attack.monster_id = tell.monster_id;
                self.start_attack(attack, tell.start_ms, true)
            }
            Strike::Bolt { x, y, radius, damage, web } => {
                let center = Vec3 { x, y, z: GROUND_Z };
                let kind = if web { AttackKind::MonsterWeb } else { AttackKind::MonsterBolt };
                let mut attack = ActiveAttack::new(kind, tell.hit_ms, at, center, radius, damage * tell.power);
                attack.monster_id = tell.monster_id;
                attack.yaw = tell.yaw;
                attack.ranged = true; // 투사체: 근접 높이 제한 없음(엄폐는 몬스터 자리에서 본다)
                if web {
                    attack.effects = status::Effects { slow: family::WEB_SLOW, slow_ms: family::WEB_SLOW_MS, ..Default::default() };
                }
                self.start_attack(attack, tell.start_ms, true)
            }
            Strike::Pool { x, y, radius } => {
                let center = Vec3 { x, y, z: GROUND_Z };
                let attack_id = announce(self, AttackKind::MonsterPool, center, radius, family::POOL_MS as f32 / 1000.0);
                self.pools.push(PoisonPool {
                    attack_id,
                    monster_id: tell.monster_id,
                    x,
                    y,
                    radius,
                    next_tick_ms: tell.hit_ms,
                    end_ms: tell.hit_ms.wrapping_add(family::POOL_MS),
                });
                attack_id
            }
            Strike::Howl { radius } => announce(self, AttackKind::MonsterHowl, at, radius, 0.0),
            Strike::Blink => {
                announce(self, AttackKind::MonsterBlink, at, 0.0, 0.0);
                return; // 끊을 것이 없다
            }
        };
        let _ = now_ms;
        self.monster_attacks.insert(tell.monster_id, attack_id);
    }

    /// v21 독 장판: 떨어진 뒤 0.5초마다 안에 선 플레이어에게 피해(회피 무적·엄폐는 다른 공격과 같게 본다)
    fn update_pools(&mut self, now_ms: u32) {
        if self.pools.is_empty() {
            return;
        }
        let mut ticks = Vec::new();
        for pool in &mut self.pools {
            while (now_ms.wrapping_sub(pool.next_tick_ms) as i32) >= 0 && (pool.end_ms.wrapping_sub(pool.next_tick_ms) as i32) > 0 {
                ticks.push((pool.monster_id, pool.x, pool.y, pool.radius, pool.next_tick_ms));
                pool.next_tick_ms = pool.next_tick_ms.wrapping_add(family::POOL_TICK_MS);
            }
        }
        self.pools.retain(|p| (now_ms.wrapping_sub(p.end_ms) as i32) < 0);
        for (monster_id, x, y, radius, hit_ms) in ticks {
            let center = Vec3 { x, y, z: GROUND_Z };
            let mut attack = ActiveAttack::new(AttackKind::MonsterPool, hit_ms, center, center, radius, family::POOL_TICK_DAMAGE);
            attack.monster_id = monster_id;
            self.start_attack(attack, hit_ms, false);
        }
    }

    fn update_combat(&mut self, now_ms: u32) {
        self.update_pools(now_ms);
        // 서버 내려찍기 시험 패턴: 플레이어를 번갈아 노린다.
        if self.options.practice_slam_interval_ms > 0 && self.mode == RoomMode::Practice && !self.members.is_empty() && now_ms >= self.next_slam_ms {
            self.next_slam_ms = now_ms + self.options.practice_slam_interval_ms;
            for _ in 0..self.members.len() {
                let target = &self.members[self.slam_target % self.members.len()];
                self.slam_target = self.slam_target.wrapping_add(1);
                if target.dead {
                    continue;
                }
                let at = target.position;
                self.start_attack(ActiveAttack::new(AttackKind::Slam, now_ms + SLAM_WINDUP_MS, at, at, SLAM_RADIUS, SLAM_DAMAGE), now_ms, true);
                break;
            }
        }

        // 판정 유예: 플레이어마다 "명중 시각 + 허용 되감기"가 지나야 확정한다.
        // 그때까지 도착한 회피는 누른 시각이 명중 전이면 모두 반영된다.
        let mut attacks = std::mem::take(&mut self.attacks);
        for attack in &mut attacks {
            if attack.skill_tag != 0 && self.interrupted(attack) {
                attack.cancelled = true; // 같은 판정 중에 시전자가 경직됐다
                continue;
            }
            for index in 0..self.members.len() {
                let member = &self.members[index];
                let player_id = member.player_id;
                if player_id == attack.attacker_id || attack.resolved.contains(&player_id) {
                    continue;
                }
                if attack.attacker_team != 0 && attack.attacker_team == member.team {
                    continue; // 같은 팀
                }
                if attack.only_target_id != 0 && attack.only_target_id != player_id {
                    continue;
                }
                let allowed = allowed_rewind_ms(&self.rules, member.rtt_ms);
                if now_ms < attack.hit_ms + allowed {
                    continue;
                }
                attack.resolved.push(player_id);
                if !member.dead {
                    self.resolve(attack, index, allowed);
                }
            }
        }
        // 허용 되감기는 상한을 넘지 않으므로 이 시점이면 모든 플레이어 판정이 끝났다.
        let expire_after = self.rules.rewind_cap_ms as u32 + 200;
        attacks.retain(|attack| !attack.cancelled && now_ms <= attack.hit_ms + expire_after);
        self.attacks = attacks;
    }

    fn resolve(&mut self, attack: &ActiveAttack, index: usize, allowed_rewind_ms: u32) {
        // 거대화, 공격자의 인간 학살자, 방어력(v14: 체력 스탯)
        let taken = if self.options.tor_skills {
            self.tor_taken_scale(index, attack.hit_ms) // ToR: 방어력·학살자 없음, 격노·버티기만
        } else {
            self.taken_scale(index, attack.hit_ms)
                * self.player_damage_scale(attack.attacker_id)
                * asc_game::skills::armor_scale(self.members[index].loadout.stats)
        };
        let max_hp = self.max_hp_of(index, attack.hit_ms);
        // v17 치명타: 공격한 플레이어의 민첩(확률)·힘(배율). 몬스터·서버 공격은 없음. 빗나가도 굴리지만 결과에 쓰이지 않는다
        let crit_scale = match self.find(attack.attacker_id).filter(|_| attack.attacker_id != 0 && !self.options.tor_skills) {
            Some(attacker) => {
                let stats = self.members[attacker].loadout.stats;
                if self.rng.range(0.0, 1.0) < asc_game::skills::crit_chance(stats) { asc_game::skills::crit_multiplier(stats) } else { 1.0 }
            }
            None => 1.0,
        };
        let rules = self.rules;
        let team_code = self.team_code;
        let member = &mut self.members[index];
        // 위치 이력은 도착 시각으로 쌓이므로, 클라이언트가 명중 순간에 있던 위치는 한쪽 지연만큼 뒤에 도착한 표본이다.
        let one_way_ms = (member.rtt_ms / 2).min(allowed_rewind_ms);
        let position = position_at(member, attack.hit_ms + one_way_ms);
        let (dx, dy) = (position.x - attack.center.x, position.y - attack.center.y);
        let distance = dx.hypot(dy);
        if attack.line_length > 0.0 {
            // 직선(스킬): 시작점에서 yaw 방향 [0, 길이], 옆으로 반폭 + 몸
            let radians = attack.yaw.to_radians();
            let (ox, oy) = (position.x - attack.origin.x, position.y - attack.origin.y);
            let along = ox * radians.cos() + oy * radians.sin();
            let side = (ox * radians.sin() - oy * radians.cos()).abs();
            if !(0.0..=attack.line_length).contains(&along) || side > attack.radius + BODY_RADIUS {
                return;
            }
        } else if distance > attack.radius + BODY_RADIUS {
            return;
        }
        if attack.hit_ms < member.protected_until_ms {
            return; // 부활 직후 보호
        }
        if !attack.ranged && (position.z - attack.center.z).abs() > MELEE_HEIGHT_LIMIT {
            log!("방 {} 판정: 공격 {} → {} 높이 차 {:.0}cm로 닿지 않음", team_code, attack.attack_id, member.name, (position.z - attack.center.z).abs());
            return;
        }
        if attack.half_angle > 0.0 && attack.line_length <= 0.0 && distance > 1.0 {
            // 부채꼴: 공격 방향과 대상 방향 사이 각이 반각 안이어야 한다.
            let radians = attack.yaw * std::f32::consts::PI / 180.0;
            let dot = (dx * radians.cos() + dy * radians.sin()) / distance;
            if dot < (attack.half_angle * std::f32::consts::PI / 180.0).cos() {
                return;
            }
        }
        // 엄폐: 공격 시작점과 대상 사이를 기둥·벽이 가리면 맞지 않는다(클라이언트 1인 모드의 시야 검사와 같은 원칙).
        if self.options.map.as_ref().is_some_and(|map| map.line_blocked(attack.origin, position)) {
            log!("방 {} 판정: 공격 {} → {} 엄폐로 빗나감", team_code, attack.attack_id, member.name);
            return;
        }
        if self.options.tor_skills && self.tor_parries(index, attack, position) {
            self.tor_parry_success(index, attack); // v29 대검 패링: 회피보다 먼저 본다(반격 기회를 준다)
            return;
        }
        let guard = if self.options.tor_skills { self.tor_guard_scale(index, attack, position) } else { 1.0 }; // v30 방패 든 동안 앞쪽 피해 감소
        let member = &mut self.members[index];

        let dodge = member.dodges.iter().find(|d| in_iframe(&rules, d.server_ms, attack.hit_ms)).copied();

        let mut result = make::<SHitResult>();
        result.attack_id = attack.attack_id;
        result.target_id = member.player_id;
        result.hit_server_ms = attack.hit_ms;
        if let Some(dodge) = dodge {
            result.result = HitResult::Dodged.raw();
            result.damage = 0.0;
            result.dodge_server_ms = dodge.server_ms;
            result.rewind_ms = dodge.rewind_ms as u16;
            log!(
                "방 {} 판정: 공격 {} → {} 회피 (명중 {}ms보다 {}ms 전 회피, 되감기 {}ms)",
                team_code,
                attack.attack_id,
                member.name,
                attack.hit_ms,
                attack.hit_ms - dodge.server_ms,
                dodge.rewind_ms
            );
        } else {
            result.result = HitResult::Hit.raw();
            // 보호막(스킬)이 먼저 받는다(자기장 피해는 따로라 흡수하지 않는다)
            let mut damage = attack.damage * taken * crit_scale * guard;
            result.crit = (crit_scale > 1.0) as u8;
            member.last_hurt_ms = attack.hit_ms;
            if member.shield_hp > 0.0 && attack.hit_ms < member.shield_until_ms {
                let absorbed = member.shield_hp.min(damage);
                member.shield_hp -= absorbed;
                damage -= absorbed;
                log!("방 {} 보호막: {} {:.0} 흡수(남음 {:.0})", team_code, member.name, absorbed, member.shield_hp);
            }
            result.damage = damage;
            if member.downed.is_none() {
                member.hp = (member.hp - damage).max(0.0); // 기절 중이면 확인 사살 피해로 센다(아래 hit_downed)
            }
            member.last_combat_ms = Some(attack.hit_ms);
            log!("방 {} 판정: 공격 {} → {} 피격 {:.0}{} (HP {:.0})", team_code, attack.attack_id, member.name, { result.damage }, if guard < 1.0 { " 방패" } else { "" }, member.hp);
        }
        result.hp_after = member.hp;
        result.max_hp_after = max_hp;

        // HP 0: 기절하거나(downed.rs) 죽는다. 죽으면 부활할 때까지 몬스터가 노리지 않고 공격·회피를 받지 않는다.
        let was_downed = member.downed.is_some();
        let hit = result.result == HitResult::Hit.raw();
        let zero = hit && !was_downed && member.hp <= 0.0;
        let hurt_id = member.player_id;
        self.broadcast(buffer(&result));
        if hit {
            self.mark_combat(attack.attacker_id, attack.hit_ms);
            self.cancel_revives_by(hurt_id, attack.hit_ms); // 살리던 사람이 맞으면 끊긴다
            if attack.attacker_id != 0 {
                self.lifesteal(attack.attacker_id, result.damage, attack.hit_ms); // 피의 갈증
            }
            if !zero && !was_downed {
                self.apply_effects(index, attack, attack.hit_ms); // 경직·속박·둔화·밀쳐내기
            }
            if let Some(action) = attack.tor_action {
                self.tor_on_hit(index, action, attack.hit_ms); // v27 활: 정찰 화살 드러남·꿰뚫기 받는 피해 증가
            }
        }
        let (cause, killer) = match attack.kind {
            AttackKind::Slash | AttackKind::TorSkill => (DeathCause::Player, attack.attacker_id),
            _ => (DeathCause::Monster, 0),
        };
        if hit && was_downed {
            self.hit_downed(index, result.damage, cause, killer, server_time_ms()); // 확인 사살
        } else if zero {
            self.hp_zero(index, cause, killer, server_time_ms(), true);
        }
    }

    /// 플레이어 처치 보상(죽는 순간, 기절 뒤 확인 사살·기절 시간 끝 포함): 경험치(상대 레벨이 높을수록 많다), 인간 학살자
    fn reward_player_kill(&mut self, victim: usize, killer: u32) {
        let victim_level = self.members[victim].progress.level;
        self.gain_trait_stack(killer, TraitKind::HumanSlayer); // 인간 학살자(균열 안 처치 포함)
        if let Some(killer_index) = self.find(killer) {
            let killer_level = self.members[killer_index].progress.level;
            let xp = if self.options.tor_skills {
                progression::tor_kill_xp(killer_level, victim_level) // 원고 8-3 현상금
            } else {
                progression::player_kill_xp(killer_level, victim_level)
            };
            self.award_xp(killer, xp, ProgressReason::Player);
        }
    }

    /// 틱 하나: 몬스터·검기 → 공격 판정 → 이동 확정 상태·묶음 전송.
    fn update(&mut self) {
        self.tick = self.tick.wrapping_add(1);

        // 실제로 지난 시간만큼 진행한다(타이머가 늦게 깨어나도 몬스터 속도가 변하지 않는다).
        let tick_start = Instant::now();
        let dt = self.last_tick_time.map_or(0.05, |last| (tick_start - last).as_secs_f32().clamp(0.001, 0.1));
        self.last_tick_time = Some(tick_start);
        let now_ms = server_time_ms();
        self.sync_crit(); // v17: 스탯(민첩·힘)에 맞춘 치명타를 몬스터 판정에 알린다
        self.update_monsters(now_ms, dt); // 몬스터가 새 공격을 예고한 뒤
        self.update_skill_shots(now_ms, dt); // 스킬 투사체
        self.update_meditation(now_ms); // v18 명상 회복
        self.update_buffs(now_ms); // 거대화 끝
        self.update_tor(now_ms); // v26 ToR 도약 착지
        self.update_combat(now_ms); // 명중 시각이 지난 공격을 판정한다
        if self.mode == RoomMode::Match {
            self.update_match(now_ms); // 단계 진행·자기장 피해·부활
        }

        self.separate_players(); // 겹친 몸 밀어내기(ToR)

        // 입력을 보낸 본인에게 마지막 처리 번호와 확정 상태를 알린다(클라이언트 재조정 기준).
        for member in &mut self.members {
            if !member.ack_dirty {
                continue;
            }
            member.ack_dirty = false;
            let mut ack = make::<SMoveAck>();
            ack.sequence = member.last_input_sequence;
            ack.state = member.sim;
            member.session.send_packet(&ack);
        }

        self.send_move_batches(now_ms); // 풀숲에 숨은 사람은 받는 사람마다 다르게(visibility.rs)

        // 부하 기록: 몬스터가 있는 방의 틱 처리 시간을 10초마다 남긴다.
        let cost_ms = tick_start.elapsed().as_secs_f64() * 1000.0;
        self.tick_cost_sum_ms += cost_ms;
        self.tick_cost_max_ms = self.tick_cost_max_ms.max(cost_ms);
        self.tick_cost_samples += 1;
        if self.tick_cost_samples >= 200 {
            if let (Some(monsters), false) = (&self.monsters, self.members.is_empty()) {
                let samples = self.tick_cost_samples as f64;
                log!(
                    "방 {} 부하: 플레이어 {}명, 몬스터 {}마리(누적 생성 {}, 처치 {}), 틱 평균 {:.3}ms 최대 {:.3}ms (그중 몬스터 계산 평균 {:.3}ms 최대 {:.3}ms)",
                    self.team_code,
                    self.members.len(),
                    monsters.monsters().len(),
                    monsters.total_spawned(),
                    monsters.total_killed(),
                    self.tick_cost_sum_ms / samples,
                    self.tick_cost_max_ms,
                    self.monster_sim_sum_ms / samples,
                    self.monster_sim_max_ms
                );
            }
            self.tick_cost_sum_ms = 0.0;
            self.tick_cost_max_ms = 0.0;
            self.monster_sim_sum_ms = 0.0;
            self.monster_sim_max_ms = 0.0;
            self.tick_cost_samples = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionHandle;

    /// 시작 체력 스탯 5 = 방어력 5: 받는 피해 × 100 / 105 (v14)
    const ARMOR5: f32 = 100.0 / 105.0;

    /// 시험용 짧은 시간표: 1~4라운드 1000/1000/1000/1000ms, 축소 500ms, 부활 대기 300/400/500ms
    fn short_schedule() -> MatchSchedule {
        MatchSchedule {
            round_ms: [1000, 1000, 1000, 1000],
            shrink_ms: 500,
            countdown_ms: 200,
            ended_ms: 300,
            respawn_ms: [300, 400, 500],
            pregame_respawn_ms: 100,
            start_teams: 2,
            zone_radius: match_rules::ZONE_RADIUS,
            // 균열: 2라운드 시작 200ms 뒤 열림, 대기 300, 대결 1000(500부터 축소, 800부터 큰 피해), 합류 200, 보스 800, 부활 200
            rift: match_rules::RiftSchedule {
                open_after_round2_ms: 200,
                wait_ms: 300,
                pvp_ms: 1000,
                pvp_shrink_ms: 500,
                pvp_late_ms: 800,
                join_grace_ms: 200,
                boss_ms: 800,
                respawn_ms: 200,
                result_ms: 100,
                enter_hold_ms: 100,
            },
        }
    }

    fn match_room() -> Room {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../data/CombatLab.txt");
        let options = RoomOptions {
            match_monsters: false,
            schedule: short_schedule(),
            map: Some(Arc::new(CollisionMap::load(&path).unwrap())),
            ..RoomOptions::default()
        };
        Room::new(RoomMode::Match, 1, options)
    }

    /// 입장시키고 보낸 패킷 수신기를 돌려준다(버리면 송신이 조용히 실패할 뿐 방 동작에는 영향이 없다).
    fn join(room: &mut Room, id: u32, team: u8) -> mpsc::Receiver<Buffer> {
        let (session, receiver, _) = SessionHandle::detached(id, 4096);
        room.enter(session, format!("p{id}"), team);
        receiver
    }

    fn member(room: &Room, id: u32) -> &Member {
        &room.members[room.find(id).unwrap()]
    }

    fn place(room: &mut Room, id: u32, x: f32, y: f32) {
        let index = room.find(id).unwrap();
        let m = &mut room.members[index];
        m.position = Vec3 { x, y, z: GROUND_Z };
        m.history.clear();
        m.history.push_back(PositionSample { server_ms: 0, position: m.position });
    }

    /// 대기 → 카운트다운 → 1라운드까지 진행하고 1라운드 시작 시각을 돌려준다.
    fn start(room: &mut Room, now: u32) -> u32 {
        room.update_match(now);
        assert!(matches!(room.stage, Stage::Countdown { .. }));
        room.update_match(now + 200);
        assert_eq!(room.stage, Stage::Running { start_ms: now + 200 });
        now + 200
    }

    fn kill(room: &mut Room, id: u32, now: u32) {
        let index = room.find(id).unwrap();
        room.members[index].hp = 0.0;
        room.members[index].dead = true;
        room.on_death(index, DeathCause::Monster, 0, now, true);
    }

    fn received_ids(receiver: &mut mpsc::Receiver<Buffer>) -> Vec<u16> {
        let mut ids = Vec::new();
        while let Ok(buffer) = receiver.try_recv() {
            ids.push(u16::from_le_bytes([buffer[2], buffer[3]]));
        }
        ids
    }

    /// 받은 패킷 중 `T`만 꺼낸다(고정 부분과 뒤에 붙은 바이트)
    fn received<T: Packet>(receiver: &mut mpsc::Receiver<Buffer>) -> Vec<(T, Vec<u8>)> {
        let mut out = Vec::new();
        while let Ok(buffer) = receiver.try_recv() {
            if u16::from_le_bytes([buffer[2], buffer[3]]) == T::ID.raw() {
                let (packet, tail) = read::<T>(&buffer).expect("packet");
                out.push((packet, tail.to_vec()));
            }
        }
        out
    }

    /// 받은 이동 묶음의 항목 전부
    fn move_entries(receiver: &mut mpsc::Receiver<Buffer>) -> Vec<MoveEntry> {
        let mut entries = Vec::new();
        for (_, mut tail) in received::<SMoveBatch>(receiver) {
            while let Some((entry, rest)) = read::<MoveEntry>(&tail) {
                entries.push(entry);
                tail = rest.to_vec();
            }
        }
        entries
    }

    #[test]
    fn bush_hides_players_from_enemies_outside() {
        let mut room = match_room();
        let mut enemy = join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let mut ally = join(&mut room, 3, 2);
        // 맵의 첫 풀숲(반지름 약 3m) 가운데에 숨는다
        let (bx, by) = (room.layout.bushes[0].x, room.layout.bushes[0].y);
        place(&mut room, 2, bx, by);
        place(&mut room, 1, bx, by + 750.0); // 7.5m 밖
        place(&mut room, 3, bx, by + 850.0);
        move_entries(&mut enemy);
        move_entries(&mut ally);
        room.send_move_batches(1000);
        let seen = |entries: &[MoveEntry]| entries.iter().find(|e| { e.player_id } == 2).map(|e| e.state);
        assert_eq!(seen(&move_entries(&mut enemy)), Some(MoveState::Hidden.raw()), "enemy_gets_hidden_once");
        assert_eq!(seen(&move_entries(&mut ally)), None, "ally_sees_normally_no_hidden_entry");
        // 숨어 있는 동안 움직여도 적은 위치를 받지 않는다
        let index = room.find(2).unwrap();
        room.members[index].dirty = true;
        room.send_move_batches(1050);
        assert_eq!(seen(&move_entries(&mut enemy)), None, "no_updates_while_hidden");
        // 3m 안으로 다가오면 보인다
        place(&mut room, 1, bx, by + 250.0);
        room.send_move_batches(1100);
        assert_eq!(seen(&move_entries(&mut enemy)), Some(MoveState::Idle.raw()), "close_enemy_sees");
        // 멀어지면 다시 숨고, 공격하면 1.5초 드러난다
        place(&mut room, 1, bx, by + 750.0);
        room.send_move_batches(1150);
        assert_eq!(seen(&move_entries(&mut enemy)), Some(MoveState::Hidden.raw()));
        let index = room.find(2).unwrap();
        room.members[index].revealed_until_ms = 1200 + visibility::ATTACK_REVEAL_MS;
        room.send_move_batches(1200);
        assert_eq!(seen(&move_entries(&mut enemy)), Some(MoveState::Idle.raw()), "attack_reveals");
    }

    /// 균열 시각까지 진행: 2라운드 시작 + 200ms
    fn open_rift(room: &mut Room) -> u32 {
        let t0 = start(room, 0);
        let open = t0 + 1000 + 500 + 200;
        room.update_match(open);
        assert!(matches!(room.rift.stage, rift::RiftStage::Open { .. }));
        open
    }

    /// 입구에 세우고 입장에 필요한 시간만큼 진행한다
    fn walk_into_gate(room: &mut Room, id: u32, gate: usize, now: u32) -> u32 {
        let g = room.layout.rift_gates[gate];
        place(room, id, g.x, g.y);
        room.update_match(now);
        room.update_match(now + 100);
        now + 100
    }

    #[test]
    fn rift_duel_rewards_the_winning_team_and_returns_them() {
        let mut room = match_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let mut now = open_rift(&mut room);
        now = walk_into_gate(&mut room, 1, 0, now + 10);
        assert_eq!(member(&room, 1).rift_gate, Some(0));
        assert!(member(&room, 1).position.y > 5000.0, "teleported_to_arena");
        assert!(matches!(room.rift.stage, rift::RiftStage::Waiting { .. }));
        // 다른 팀은 이미 차지한 입구로 못 들어간다
        now = walk_into_gate(&mut room, 2, 0, now + 10);
        assert_eq!(member(&room, 2).rift_gate, None, "gate_taken_by_other_team");
        now = walk_into_gate(&mut room, 2, 1, now + 10);
        assert!(matches!(room.rift.stage, rift::RiftStage::Pvp { .. }), "second_team_starts_duel");
        let stats_before = member(&room, 1).progress.stat_points;
        kill(&mut room, 2, now + 10);
        assert!(member(&room, 2).rift_used && member(&room, 2).respawn_at_ms == Some(now + 10 + 200), "rift_death_respawns_outside_later");
        room.update_match(now + 20);
        assert!(matches!(room.rift.stage, rift::RiftStage::Finished { winner: 1, .. }));
        // 경험치 400으로 오른 레벨마다 3 + 균열 보상 3
        let progress = member(&room, 1).progress;
        assert!(progress.level > 1, "winner_gets_xp");
        assert_eq!(progress.stat_points, stats_before + 3 * (progress.level as u16 - 1) + 3, "winner_gets_3_bonus_stats");
        let p = member(&room, 1).position;
        assert!(member(&room, 1).rift_gate.is_none() && { p.y } < 1000.0, "winner_back_at_gate");
        // 패배 팀은 밖에서 부활하고 다시 들어갈 수 없다
        room.update_match(now + 300);
        assert!(!member(&room, 2).dead && { member(&room, 2).position.y } < 5000.0);
        walk_into_gate(&mut room, 2, 1, now + 400);
        assert_eq!(member(&room, 2).rift_gate, None);
    }

    #[test]
    fn rift_alone_ends_without_opponent_and_unused_rift_closes() {
        let mut room = match_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let mut now = open_rift(&mut room);
        now = walk_into_gate(&mut room, 1, 0, now + 10);
        // 대기 300ms가 지나면 보스전. 몬스터를 끈 방이라 보상 없이 끝나고 밖으로 나온다
        room.update_match(now + 310);
        assert!(matches!(room.rift.stage, rift::RiftStage::Finished { winner: 0, .. }));
        assert!(member(&room, 1).rift_gate.is_none() && { member(&room, 1).position.y } < 1000.0);

        // 아무도 안 들어가면 2라운드가 끝날 때 닫힌다
        let mut room = match_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let open = open_rift(&mut room);
        room.update_match(open + 900); // 2라운드(1500~2500) 끝 → 축소
        assert_eq!(room.rift.stage, rift::RiftStage::Closed);
        let g = room.layout.rift_gates[0];
        place(&mut room, 1, g.x, g.y);
        room.update_match(open + 950);
        room.update_match(open + 1100);
        assert_eq!(member(&room, 1).rift_gate, None, "closed_rift_cannot_be_entered");
    }

    #[test]
    fn skill_and_stat_commands_follow_the_rules() {
        let mut room = match_room();
        let mut rx = join(&mut room, 1, 1);
        let last = |rx: &mut mpsc::Receiver<Buffer>| received::<SLoadout>(rx).pop().expect("loadout").0;
        assert_eq!({ last(&mut rx).skill_points_left }, 1, "loadout_on_enter");
        let command = |action: SkillAction, number: u8| {
            let mut p = make::<CSkillCommand>();
            p.action = action.raw();
            p.skill_number = number;
            p
        };
        room.skill_command(1, &command(SkillAction::Learn, 2)); // 회전베기: 힘 15 필요
        assert_eq!({ last(&mut rx).result }, LoadoutResult::Locked.raw());
        room.skill_command(1, &command(SkillAction::Learn, 1)); // 강타
        let l = last(&mut rx);
        assert_eq!(({ l.result }, { l.slots[0].skill_number }, { l.slots[0].rank }, { l.skill_points_left }), (LoadoutResult::Ok.raw(), 1, 1, 0));
        let mut stat = make::<CStatCommand>();
        stat.stat = 0;
        stat.amount = 1;
        room.stat_command(1, &stat);
        assert_eq!({ last(&mut rx).result }, LoadoutResult::NoPoints.raw());
        room.award_xp(1, 20, ProgressReason::Monster); // 2레벨: 스킬 +1, 스탯 +3
        assert_eq!({ last(&mut rx).skill_points_left }, 1, "loadout_on_level_up");
        stat.amount = 3;
        room.stat_command(1, &stat);
        assert_eq!({ last(&mut rx).stats }, [8, 5, 5, 5]);
        // 전투 중에는 지울 수 없다
        room.mark_combat(1, server_time_ms());
        room.skill_command(1, &command(SkillAction::Remove, 1));
        assert_eq!({ last(&mut rx).result }, LoadoutResult::InCombat.raw());
        room.members[0].last_combat_ms = None;
        room.skill_command(1, &command(SkillAction::Remove, 1));
        let l = last(&mut rx);
        assert_eq!(({ l.result }, { l.slots[0].skill_number }, { l.skill_points_left }), (LoadoutResult::Ok.raw(), 0, 2));
    }

    #[test]
    fn free_respec_resets_skills_and_stats_even_in_combat() {
        let mut room = match_room();
        let mut rx = join(&mut room, 1, 1);
        let last = |rx: &mut mpsc::Receiver<Buffer>| received::<SLoadout>(rx).pop().expect("loadout").0;
        let command = |action: SkillAction, number: u8| {
            let mut p = make::<CSkillCommand>();
            p.action = action.raw();
            p.skill_number = number;
            p
        };
        room.skill_command(1, &command(SkillAction::Reset, 0));
        assert_eq!({ last(&mut rx).result }, LoadoutResult::NotNow.raw(), "reset_needs_free_respec");
        room.options.free_respec = true;
        room.award_xp(1, 20, ProgressReason::Monster); // 2레벨: 스킬 2, 스탯 3
        room.skill_command(1, &command(SkillAction::Learn, 1));
        let mut stat = make::<CStatCommand>();
        stat.stat = 3; // 체력: 최대 체력이 늘었다가 다시 찍으면 준다
        stat.amount = 3;
        room.stat_command(1, &stat);
        let max_raised = room.max_hp_of(0, server_time_ms());
        room.mark_combat(1, server_time_ms());
        room.skill_command(1, &command(SkillAction::Remove, 1));
        assert_eq!({ last(&mut rx).result }, LoadoutResult::Ok.raw(), "free_respec_removes_in_combat");
        room.skill_command(1, &command(SkillAction::Learn, 1));
        room.skill_command(1, &command(SkillAction::Reset, 0));
        let l = last(&mut rx);
        assert_eq!(({ l.result }, { l.slots[0].skill_number }, { l.stats }, { l.skill_points_left }, { l.stat_points_left }), (LoadoutResult::Ok.raw(), 0, [5, 5, 5, 5], 2, 3));
        let now = server_time_ms();
        assert!(room.max_hp_of(0, now) < max_raised && room.members[0].hp <= room.max_hp_of(0, now), "reset_lowers_max_hp");
    }

    #[test]
    fn vitality_raises_max_hp_and_reduces_damage() {
        let mut room = match_room();
        let mut rx = join(&mut room, 1, 1);
        room.award_xp(1, 20, ProgressReason::Monster); // 2레벨: 스탯 +3
        room.members[0].hp = 50.0;
        let mut stat = make::<CStatCommand>();
        stat.stat = 3; // 체력
        stat.amount = 3;
        room.stat_command(1, &stat);
        // 최대 체력 100 + 3 × 20 = 160, 늘어난 60만큼 회복
        let healed = received::<SHitResult>(&mut rx).pop().expect("hp_notice").0;
        assert_eq!(({ healed.result }, { healed.hp_after }, { healed.max_hp_after }, { healed.damage }), (HitResult::Healed.raw(), 110.0, 160.0, 60.0));
        assert_eq!(room.max_hp_of(0, server_time_ms()), 160.0);
        // 방어력 8: 받는 피해 × 100 / 108
        assert!((asc_game::skills::armor_scale(room.members[0].loadout.stats) - 100.0 / 108.0).abs() < 1e-6);
        kill(&mut room, 1, 1000);
        room.revive(0, Vec3::zeroed(), 2000);
        assert_eq!(room.members[0].hp, 160.0, "revive_at_new_max");
    }

    #[test]
    fn waits_for_two_teams_then_counts_down_and_starts_at_bases() {
        let mut room = match_room();
        let mut a = join(&mut room, 1, 1);
        assert!(received_ids(&mut a).contains(&PacketId::SMatchState.raw())); // 입장하면 매치 상태를 받는다
        join(&mut room, 2, 1);
        room.update_match(1000);
        assert_eq!(room.stage, Stage::Waiting); // 한 팀뿐
        join(&mut room, 3, 3);
        place(&mut room, 1, 0.0, 0.0);
        let t0 = start(&mut room, 2000);
        // 1라운드 시작: 팀 시작 위치로
        let p = member(&room, 1).position;
        assert_eq!(({ p.x }, { p.y }), ({ asc_game::room_layout::team_spawn_position(1, 0).x }, { asc_game::room_layout::team_spawn_position(1, 0).y }));
        assert_eq!((member(&room, 2).team_slot, member(&room, 3).team), (1, 3));
        let state = room.match_state(t0 + 1);
        assert_eq!((state.phase, state.round, state.teams_alive, { state.zone_radius_to }), (MatchPhase::Round.raw(), 1, 2, 71000.0));
        assert_eq!({ state.zone_next_radius }, 40000.0, "round_shows_next_zone");
        // 1라운드 끝 → 축소
        let state = room.match_state(t0 + 1100);
        assert_eq!((state.phase, state.round, { state.zone_radius_from }, { state.zone_radius_to }), (MatchPhase::Shrink.raw(), 1, 71000.0, 40000.0));
    }

    #[test]
    fn countdown_returns_to_waiting_when_a_team_leaves() {
        let mut room = match_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        room.update_match(0);
        assert!(matches!(room.stage, Stage::Countdown { .. }));
        room.leave(2);
        room.update_match(100);
        assert_eq!(room.stage, Stage::Waiting);
    }

    #[test]
    fn slash_skips_teammates_and_hits_enemies() {
        let mut room = match_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 1);
        join(&mut room, 3, 2);
        for (id, x) in [(1, 0.0), (2, 100.0), (3, 100.0)] {
            place(&mut room, id, x, if id == 3 { 60.0 } else { -60.0 });
        }
        let center = Vec3 { x: 100.0, y: 0.0, z: GROUND_Z };
        let mut attack = ActiveAttack::new(AttackKind::Slash, 0, Vec3 { x: 0.0, y: -60.0, z: GROUND_Z }, center, SLASH_RADIUS, SLASH_DAMAGE);
        attack.attacker_id = 1;
        attack.attacker_team = 1;
        room.attacks.push(attack);
        room.update_combat(10_000);
        assert_eq!(member(&room, 2).hp, MAX_HP); // 같은 팀
        assert!((member(&room, 3).hp - (MAX_HP - SLASH_DAMAGE * ARMOR5)).abs() < 0.01); // 다른 팀, 방어력
    }

    #[test]
    fn melee_does_not_reach_across_more_than_150cm_of_height_but_arrows_do() {
        // v20 고지대: 300cm 단상 위의 적은 아래에서 베어도 맞지 않고, 화살 판정(ranged)은 높이 제한이 없다
        let hp_after = |feet: f32, ranged: bool| {
            let mut room = match_room();
            join(&mut room, 1, 1);
            join(&mut room, 3, 2);
            place(&mut room, 1, 0.0, -60.0);
            place(&mut room, 3, 100.0, 60.0);
            let index = room.find(3).unwrap();
            let m = &mut room.members[index];
            m.position.z = GROUND_Z + feet;
            m.history.clear();
            m.history.push_back(PositionSample { server_ms: 0, position: m.position });
            let center = Vec3 { x: 100.0, y: 0.0, z: GROUND_Z };
            let mut attack = ActiveAttack::new(AttackKind::Slash, 0, Vec3 { x: 0.0, y: -60.0, z: GROUND_Z }, center, SLASH_RADIUS, SLASH_DAMAGE);
            attack.attacker_id = 1;
            attack.attacker_team = 1;
            attack.ranged = ranged;
            room.attacks.push(attack);
            room.update_combat(10_000);
            member(&room, 3).hp
        };
        assert_eq!(hp_after(300.0, false), MAX_HP, "단상 위는 근접이 닿지 않는다");
        assert!(hp_after(120.0, false) < MAX_HP, "120cm 차이는 닿는다");
        assert!(hp_after(300.0, true) < MAX_HP, "화살 판정은 높이 제한 없음");
    }
    #[test]
    fn deaths_in_rounds_1_to_3_respawn_inside_the_zone_after_the_wait() {
        let mut room = match_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let t0 = start(&mut room, 0);
        kill(&mut room, 1, t0 + 100); // 1라운드: 300ms 대기
        assert_eq!((member(&room, 1).respawn_at_ms, member(&room, 1).eliminated), (Some(t0 + 400), false));
        assert!(matches!(room.stage, Stage::Running { .. })); // 부활할 수 있으니 끝나지 않는다
        room.update_match(t0 + 399);
        assert!(member(&room, 1).dead);
        room.update_match(t0 + 400);
        let m = member(&room, 1);
        assert!(!m.dead && m.hp == MAX_HP);
        assert!(!match_rules::outside_zone(m.position.x, m.position.y, match_rules::ZONE_RADIUS[0]));
        assert!(!room.options.map.as_ref().unwrap().blocked(Vec3 { x: m.position.x, y: m.position.y, z: 92.0 }, 32.0));
        // 3라운드 뒤 축소(4000~4500ms) 중 사망도 마지막 부활 기회(500ms)
        kill(&mut room, 2, t0 + 4200);
        assert_eq!((member(&room, 2).respawn_at_ms, member(&room, 2).eliminated), (Some(t0 + 4700), false));
    }

    /// 팀 1(p1·p2) 대 팀 2(p3), 1라운드 진행 중. 시작 시각을 돌려준다
    fn downed_room() -> (Room, u32) {
        let mut room = match_room();
        room.options.schedule.round_ms = [60_000; 4]; // 기절 시간(10초)보다 긴 라운드: 자기장이 줄지 않게
        join(&mut room, 1, 1);
        join(&mut room, 2, 1);
        join(&mut room, 3, 2);
        let t0 = start(&mut room, 0);
        for id in 1..=3 {
            place(&mut room, id, ZONE_CENTER.0 + id as f32 * 100.0, ZONE_CENTER.1); // 자기장 가운데, 서로 2m 안
        }
        (room, t0)
    }

    fn down(room: &mut Room, id: u32, killer: u32, now: u32) -> bool {
        let index = room.find(id).unwrap();
        room.members[index].hp = 0.0;
        room.hp_zero(index, DeathCause::Player, killer, now, true)
    }

    #[test]
    fn downed_survives_hit_time_slightly_after_room_clock() {
        // 명중 판정 시각이 방 시계보다 50ms 뒤여도 기절 시간이 넘쳐 바로 죽지 않는다(실제 클라이언트 시험에서 발견)
        let (mut room, t0) = downed_room();
        assert!(!down(&mut room, 1, 3, t0 + 1050));
        room.update_downed(t0 + 1000);
        room.update_downed(t0 + 1100);
        let d = member(&room, 1).downed.expect("still_downed");
        assert!(!member(&room, 1).dead && d.bleed_left_ms > 9000.0, "bleed_left={}", d.bleed_left_ms);
    }

    #[test]
    fn monster_xp_shared_with_near_standing_teammates() {
        let (mut room, t0) = downed_room();
        join(&mut room, 4, 1);
        place(&mut room, 4, ZONE_CENTER.0 + 3500.0, ZONE_CENTER.1); // 같은 팀이지만 35m 밖
        assert_eq!(room.xp_sharers(1), vec![2], "same_team_within_30m_only");
        down(&mut room, 2, 3, t0);
        assert!(room.xp_sharers(1).is_empty(), "downed_teammate_gets_no_share");
        let mut practice = Room::new(RoomMode::Practice, 2, RoomOptions::default());
        join(&mut practice, 1, 1);
        join(&mut practice, 2, 1);
        assert!(practice.xp_sharers(1).is_empty(), "practice_room_has_no_sharing");
    }

    fn revive_packet(target: u32, hold: u8) -> CRevive {
        let mut p = make::<CRevive>();
        p.target_id = target;
        p.hold = hold;
        p
    }

    #[test]
    fn downed_player_crawls_and_teammate_revives_at_30_percent() {
        let (mut room, t0) = downed_room();
        assert!(!down(&mut room, 1, 3, t0 + 10), "teammate_up_so_downed_not_dead");
        let m = member(&room, 1);
        assert!(m.downed.is_some() && !m.dead && m.hp == 0.0);
        // 기절: 이동 30%, 회피 불가
        let mut input = InputCommand::zeroed();
        input.move_x = 1.0;
        input.flags = asc_movement::INPUT_DODGE;
        let limited = status::limit_input(member(&room, 1), &input, t0 + 10);
        assert!(({ limited.move_x } - 0.3).abs() < 1e-6 && limited.flags & asc_movement::INPUT_DODGE == 0);
        // 적은 살릴 수 없고 팀원은 2m 안에서 4초
        room.revive_command(3, &revive_packet(1, 1), t0 + 20);
        assert!(member(&room, 1).downed.unwrap().reviver.is_none(), "enemy_cannot_revive");
        room.revive_command(2, &revive_packet(1, 1), t0 + 20);
        room.update_downed(t0 + 4019);
        assert!(member(&room, 1).downed.is_some(), "not_yet_4s");
        room.update_downed(t0 + 4020);
        let m = member(&room, 1);
        assert!(m.downed.is_none() && !m.dead && (m.hp - 30.0).abs() < 0.01, "revived_30_percent: {}", m.hp);
        assert_eq!(member(&room, 3).progress.xp, 0, "no_kill_reward_for_downing");
    }

    #[test]
    fn revive_breaks_when_reviver_is_hit_or_attacks() {
        let (mut room, t0) = downed_room();
        down(&mut room, 1, 3, t0);
        room.revive_command(2, &revive_packet(1, 1), t0 + 10);
        let reviver = room.find(2).unwrap();
        room.members[reviver].last_hurt_ms = t0 + 500; // 살리는 중에 맞았다
        room.update_downed(t0 + 600);
        assert!(member(&room, 1).downed.unwrap().reviver.is_none(), "hit_breaks_revive");
        room.revive_command(2, &revive_packet(1, 1), t0 + 700);
        assert!(member(&room, 1).downed.unwrap().reviver.is_some());
        room.revive_command(2, &revive_packet(1, 0), t0 + 800); // 손을 뗐다
        assert!(member(&room, 1).downed.unwrap().reviver.is_none(), "release_cancels");
        // 멀리서는 시작할 수 없다
        place(&mut room, 2, 2000.0, 0.0);
        room.revive_command(2, &revive_packet(1, 1), t0 + 900);
        assert!(member(&room, 1).downed.unwrap().reviver.is_none(), "too_far");
    }

    #[test]
    fn bleed_out_and_confirm_kill_give_the_kill_reward() {
        let (mut room, t0) = downed_room();
        down(&mut room, 1, 3, t0);
        room.update_downed(t0 + 9_999);
        assert!(member(&room, 1).downed.is_some());
        room.update_downed(t0 + 10_000);
        assert!(member(&room, 1).dead && member(&room, 1).downed.is_none(), "bled_out");
        assert!(member(&room, 3).progress.xp > 0 || member(&room, 3).progress.level > 1, "downer_gets_reward");
        // 확인 사살: 기절 중 피해 100
        let (mut room, t0) = downed_room();
        down(&mut room, 2, 3, t0);
        let index = room.find(2).unwrap();
        assert!(!room.hit_downed(index, 60.0, DeathCause::Player, 3, t0 + 100));
        assert!(room.hit_downed(index, 40.0, DeathCause::Player, 3, t0 + 200), "finished_at_100");
        assert!(member(&room, 2).dead);
    }

    #[test]
    fn last_standing_teammate_falling_wipes_the_team() {
        let (mut room, t0) = downed_room();
        down(&mut room, 1, 3, t0);
        assert!(down(&mut room, 2, 3, t0 + 50), "no_one_left_to_revive_so_dies");
        assert!(member(&room, 1).dead && member(&room, 2).dead && member(&room, 1).downed.is_none(), "team_wiped");
        // 마지막으로 서 있던 팀원이 나가도 전멸
        let (mut room, t0) = downed_room();
        down(&mut room, 1, 3, t0);
        room.leave(2);
        assert!(member(&room, 1).dead, "leaver_wipes_downed_teammate");
        // 기절 시간은 자기장 밖이면 2배로 준다
        let (mut room, t0) = downed_room();
        down(&mut room, 1, 3, t0);
        place(&mut room, 1, 0.0, match_rules::ZONE_RADIUS[0] + 1000.0);
        room.update_downed(t0 + 5_000);
        assert!(member(&room, 1).dead, "outside_zone_bleeds_twice_as_fast");
    }

    /// v26 ToR 대전장 방(지형 없음, 대검 행동 판정 켬). 팀 1: 1, 팀 2: 2·3
    fn tor_room() -> (Room, u32) {
        let options = RoomOptions { match_monsters: false, schedule: short_schedule(), tor_skills: true, ..RoomOptions::default() };
        let mut room = Room::new(RoomMode::Match, 1, options);
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        join(&mut room, 3, 2);
        let t0 = start(&mut room, 0);
        for id in 1..=3 {
            let index = room.find(id).unwrap();
            room.members[index].protected_until_ms = 0;
            room.members[index].hp = TOR_MAX_HP;
        }
        place(&mut room, 1, 0.0, 0.0);
        place(&mut room, 2, 5000.0, 0.0);
        place(&mut room, 3, 0.0, 5000.0);
        (room, t0 + 10)
    }

    fn tor(room: &mut Room, id: u32, yaw: f32, action: u8, now: u32) {
        let index = room.find(id).unwrap();
        room.tor_attack(index, yaw, action as f32, now);
    }

    #[test]
    fn tor_quake_hits_the_line_for_700_percent_and_waits_for_cooldown() {
        let (mut room, t) = tor_room();
        assert_eq!(member(&room, 2).hp, 2100.0); // 데모 최대 체력
        place(&mut room, 2, 500.0, 0.0); // 앞 5m
        place(&mut room, 3, 500.0, 400.0); // 옆 4m(폭 밖)
        tor(&mut room, 1, 0.0, 3, t);
        room.update_combat(t + 5_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 490.0, "지진참 70 × 700%");
        assert_eq!(member(&room, 3).hp, 2100.0, "직선 폭 밖");
        assert!(status::active(member(&room, 2).stun_until_ms, t + 1_500), "넘어뜨림 1.2초");
        tor(&mut room, 1, 0.0, 3, t + 10_000);
        assert!(room.attacks.is_empty(), "재사용 40초 전에는 거부");
    }

    #[test]
    fn tor_smash_hits_only_the_nearest_enemy_in_front() {
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        place(&mut room, 3, 220.0, 40.0);
        tor(&mut room, 1, 0.0, 0, t);
        room.update_combat(t + 5_000);
        assert_eq!((member(&room, 2).hp, member(&room, 3).hp), (2100.0 - 140.0, 2100.0));
    }

    #[test]
    fn tor_leap_moves_the_caster_next_to_the_target_and_hits_around_the_landing() {
        let (mut room, t) = tor_room();
        place(&mut room, 2, 600.0, 0.0);
        tor(&mut room, 1, 90.0, 1, t); // 바라보는 쪽과 달라도 9m 안 적에게 뛴다
        room.update_tor(t + 1_000);
        let p = member(&room, 1).position;
        assert!((p.x - 480.0).abs() < 1.0 && p.y.abs() < 1.0, "적 앞 1.2m에 착지: ({}, {})", { p.x }, { p.y });
        room.update_combat(t + 5_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 105.0, "도약 강타 150%");
    }

    #[test]
    fn tor_brace_and_rage_scale_damage_and_combo_goes_in_order() {
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        tor(&mut room, 2, 180.0, 5, t); // 2: 버티기(받는 피해 -40%)
        tor(&mut room, 1, 0.0, 12, t); // 1: 3타부터는 거부
        assert!(room.attacks.iter().all(|a| a.attacker_id != 1));
        tor(&mut room, 1, 0.0, 10, t); // 1타 100% × 0.6
        room.update_combat(t + 1_000);
        assert!((member(&room, 2).hp - (2100.0 - 42.0)).abs() < 0.01);
        room.update_combat(t + 2_500); // 버티기 끝: 주변 2.5m 100% + 3m 밀침
        assert!((member(&room, 1).hp - (2100.0 - 70.0)).abs() < 0.01, "버티기 끝 밀침 100%");
        assert!(member(&room, 1).position.x < -250.0, "3m 밀려남");
        place(&mut room, 1, 0.0, 0.0);
        tor(&mut room, 1, 0.0, 2, t + 3_000); // 격노: +20%
        tor(&mut room, 1, 0.0, 10, t + 3_700);
        room.update_combat(t + 6_000);
        assert!((member(&room, 2).hp - (2100.0 - 42.0 - 84.0)).abs() < 0.01, "격노 1타 84");
    }

    fn parry(room: &mut Room, id: u32, yaw: f32, now: u32) {
        let index = room.find(id).unwrap();
        room.tor_parry(index, yaw, now, now);
    }

    #[test]
    fn tor_parry_blocks_front_melee_stuns_the_attacker_and_allows_a_counter() {
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        tor(&mut room, 1, 0.0, 10, t); // 1타: 명중 t + 350
        parry(&mut room, 2, 180.0, t + 200); // 1 쪽을 보고 막기(창 t+200 ~ t+500)
        room.update_combat(t + 1_000);
        assert_eq!(member(&room, 2).hp, 2100.0, "패링하면 피해 없음");
        assert!(status::active(member(&room, 1).stun_until_ms, t + 1_300), "공격자 1초 경직");
        tor(&mut room, 2, 180.0, 10, t + 400); // 헛친 경우(t+1000까지 잠김)보다 일찍 반격할 수 있다
        assert!(room.attacks.iter().any(|a| a.attacker_id == 2), "성공하면 바로 반격");
    }

    #[test]
    fn tor_guard_lower_is_only_a_notice() {
        // v30 방패 내림: 막는 창·공격 목록을 바꾸지 않는다(든 자세를 푸는 알림뿐)
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        tor(&mut room, 1, 0.0, 10, t); // 명중 t + 350
        parry(&mut room, 2, 180.0, t + 200);
        let index = room.find(2).unwrap();
        let attacks = room.attacks.len();
        room.tor_guard_lower(index, 180.0, t + 250);
        assert_eq!(room.attacks.len(), attacks, "판정 없음");
        room.update_combat(t + 1_000);
        assert_eq!(member(&room, 2).hp, 2100.0, "놓아도 드는 순간의 창으로 막는다");
    }

    #[test]
    fn tor_guard_halves_front_damage_until_lowered() {
        // v30 방패를 든 동안(창이 끝난 뒤에도) 앞쪽 공격은 절반, 내리면 그대로
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        parry(&mut room, 2, 180.0, t);
        tor(&mut room, 1, 0.0, 10, t + 1_000); // 명중 t + 1350
        room.update_combat(t + 2_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 35.0, "든 동안 앞쪽 -50%");
        let index = room.find(2).unwrap();
        room.tor_guard_lower(index, 180.0, t + 2_100);
        tor(&mut room, 1, 0.0, 11, t + 2_200);
        room.update_combat(t + 3_500);
        assert_eq!(member(&room, 2).hp, 2100.0 - 35.0 - 70.0, "내리면 감소 없음");
    }

    #[test]
    fn tor_guard_counts_at_the_hit_moment_not_when_judged() {
        // 판정은 지연 보정만큼 늦다: 맞은 뒤에 들면 감소 없음, 맞은 뒤에 놓으면 감소 유지
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        tor(&mut room, 1, 0.0, 10, t); // 명중 t + 350
        parry(&mut room, 2, 180.0, t + 360);
        room.update_combat(t + 1_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 70.0, "맞은 뒤에 듦");
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        parry(&mut room, 2, 180.0, t);
        tor(&mut room, 1, 0.0, 10, t + 1_000); // 명중 t + 1350
        let index = room.find(2).unwrap();
        room.tor_guard_lower(index, 180.0, t + 1_360);
        room.update_combat(t + 2_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 35.0, "맞은 뒤에 놓음");
    }

    #[test]
    fn tor_attacking_drops_the_guard() {
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        parry(&mut room, 2, 180.0, t);
        tor(&mut room, 2, 180.0, 10, t + 900); // 든 채로 공격: 들기가 풀린다
        tor(&mut room, 1, 0.0, 10, t + 1_000);
        room.update_combat(t + 2_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 70.0);
    }

    #[test]
    fn tor_parry_faces_the_monster_not_the_slam_circle() {
        // 보스 내려찍기: 원 중심이 등 뒤여도 몬스터 쪽을 보면 막는다
        let (mut room, t, id) = tor_room_with_ranged(300.0, 0.0);
        place(&mut room, 2, 150.0, 0.0);
        let center = Vec3 { x: 50.0, y: 0.0, z: member(&room, 2).position.z };
        let mut attack = ActiveAttack::new(AttackKind::MonsterSlam, t + 350, center, center, 180.0, 100.0);
        attack.monster_id = id;
        attack.only_target_id = 2;
        room.start_attack(attack, t, true);
        parry(&mut room, 2, 0.0, t + 200);
        room.update_combat(t + 1_000);
        assert_eq!(member(&room, 2).hp, 2100.0);
    }

    #[test]
    fn tor_parry_blocks_monster_melee_and_staggers_it() {
        // v30 몬스터 근접 공격도 패링: 피해 0, 몬스터 1초 경직
        let (mut room, t, id) = tor_room_with_ranged(300.0, 0.0);
        place(&mut room, 2, 150.0, 0.0);
        let z = member(&room, 2).position.z;
        let at = Vec3 { x: 300.0, y: 0.0, z };
        let mut attack = ActiveAttack::new(AttackKind::MonsterArc, t + 350, at, at, 300.0, 100.0);
        attack.yaw = 180.0;
        attack.half_angle = 60.0;
        attack.monster_id = id;
        room.start_attack(attack, t, true);
        parry(&mut room, 2, 0.0, t + 200); // 몬스터 쪽을 본다
        room.update_combat(t + 1_000);
        assert_eq!(member(&room, 2).hp, 2100.0, "몬스터 공격을 막음");
        let until = room.monsters.as_ref().unwrap().monster(id).unwrap().stagger_until_ms;
        assert!(until >= t + 350 + 1_000 - 1, "몬스터 1초 경직({until})");
    }

    #[test]
    fn tor_parry_fails_from_behind_late_or_against_arrows() {
        // 뒤를 보고 막으면 맞는다
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        tor(&mut room, 1, 0.0, 10, t);
        parry(&mut room, 2, 0.0, t + 200);
        room.update_combat(t + 1_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 70.0, "등 뒤 공격");
        // 너무 일찍 막으면(창이 끝난 뒤 명중) 맞고, 헛친 0.8초 동안 공격하지 못한다
        let (mut room, t) = tor_room();
        place(&mut room, 2, 150.0, 0.0);
        parry(&mut room, 2, 180.0, t);
        tor(&mut room, 1, 0.0, 10, t + 100); // 명중 t + 450
        room.update_combat(t + 1_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 35.0, "창 0.3초 밖: 막지 못하고 든 방패로 절반(v30)");
        assert!(!status::active(member(&room, 1).stun_until_ms, t + 1_000));
        tor(&mut room, 2, 180.0, 10, t + 500);
        assert!(room.attacks.iter().all(|a| a.attacker_id != 2), "헛친 패링 뒤 잠김");
        // 화살은 막지 못한다
        let (mut room, t) = tor_room();
        let archer = room.find(1).unwrap();
        room.members[archer].tor = tor::TorState::with_hero(HERO_BOW);
        place(&mut room, 1, 1000.0, 0.0);
        place(&mut room, 2, 150.0, 0.0);
        parry(&mut room, 2, 0.0, t); // 사수 쪽을 본다
        room.tor_attack(archer, 180.0, 30.0, t + 10);
        room.update_combat(t + 2_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 35.0, "투사체는 패링 불가(든 방패로 절반만, v30)");
    }

    #[test]
    fn tor_hero_changes_only_before_the_match_starts() {
        let options = RoomOptions { match_monsters: false, schedule: short_schedule(), tor_skills: true, ..RoomOptions::default() };
        let mut room = Room::new(RoomMode::Match, 1, options);
        let mut first = join(&mut room, 1, 1);
        let mut second = join(&mut room, 2, 2);
        received_ids(&mut first);
        received_ids(&mut second);
        let mut packet = make::<CSetHero>();
        packet.hero = HERO_BOW;
        room.set_hero_command(1, &packet);
        assert_eq!(member(&room, 1).tor.hero, HERO_BOW, "대기 중에는 바뀐다");
        let seen: Vec<(u32, u8)> = received::<SPlayerHero>(&mut second).iter().map(|(p, _)| (p.player_id, p.hero)).collect();
        assert_eq!(seen, vec![(1, HERO_BOW)], "상대에게도 알린다");
        // 이상한 값은 대검으로
        packet.hero = 9;
        room.set_hero_command(1, &packet);
        assert_eq!(member(&room, 1).tor.hero, HERO_GREATSWORD);
        start(&mut room, 0);
        received_ids(&mut first);
        packet.hero = HERO_BOW;
        room.set_hero_command(1, &packet);
        assert_eq!(member(&room, 1).tor.hero, HERO_GREATSWORD, "판이 시작되면 잠긴다");
        let back: Vec<(u32, u8)> = received::<SPlayerHero>(&mut first).iter().map(|(p, _)| (p.player_id, p.hero)).collect();
        assert_eq!(back, vec![(1, HERO_GREATSWORD)], "거부하면 본인에게 지금 영웅을 돌려준다");
    }

    #[test]
    fn tor_parry_is_greatsword_only() {
        let (mut room, t) = tor_room();
        let index = room.find(2).unwrap();
        room.members[index].tor = tor::TorState::with_hero(HERO_BOW);
        place(&mut room, 2, 150.0, 0.0);
        tor(&mut room, 1, 0.0, 10, t);
        parry(&mut room, 2, 180.0, t + 200);
        room.update_combat(t + 1_000);
        assert_eq!(member(&room, 2).hp, 2100.0 - 70.0);
    }

    /// ToR 방에 원거리 졸개 캠프 하나(at)
    fn tor_room_with_ranged(x: f32, y: f32) -> (Room, u32, u16) {
        let (mut room, t) = tor_room();
        let mut field = MonsterField::new(None, 1, t);
        field.set_spawning(false);
        field.set_camps(&[asc_game::field::CampSpot { x, y, radius: 1.0, kinds: vec![family::TOR_RANGED] }], t);
        let id = field.monsters()[0].id;
        // 12.17: ToR 졸개는 맞기 전에는 덤비지 않는다. 플레이어 1이 먼저 건드린 상태로 시작한다
        field.monster_mut(id).unwrap().aggro = Some(1);
        room.monsters = Some(field);
        (room, t, id)
    }

    fn step_monsters(room: &mut Room, from: u32, ms: u32) {
        for k in 1..=ms / 50 {
            room.update_monsters(from + k * 50, 0.05);
            room.update_combat(from + k * 50);
        }
    }

    #[test]
    fn tor_greatsword_and_arrows_hit_ranged_minions() {
        let (mut room, t, id) = tor_room_with_ranged(150.0, 0.0);
        tor(&mut room, 1, 0.0, 10, t); // 기본 1타(앞 부채꼴) 70
        step_monsters(&mut room, t, 600);
        let hp = room.monsters.as_ref().unwrap().monster(id).map(|m| m.hp);
        assert_eq!(hp, Some(family::TOR_HP - 70.0), "대검 1타가 졸개에게도 들어감");
        // 활 기본 사격: 직선 위 첫 몬스터
        let (mut room, t, id) = tor_room_with_ranged(1200.0, 0.0);
        let archer = room.find(1).unwrap();
        room.members[archer].tor = tor::TorState::with_hero(HERO_BOW);
        room.tor_attack(archer, 0.0, 30.0, t);
        step_monsters(&mut room, t, 800);
        let hp = room.monsters.as_ref().unwrap().monster(id).map(|m| m.hp);
        assert_eq!(hp, Some(family::TOR_HP - 70.0), "화살이 졸개에게 닿음");
    }

    #[test]
    fn tor_kills_use_the_design_curve_and_bounty() {
        let (mut room, t, id) = tor_room_with_ranged(150.0, 0.0);
        assert_eq!(member(&room, 1).progress.xp_to_next(), 100, "ToR 곡선: Lv1 → 10u");
        room.monsters.as_mut().unwrap().monster_mut(id).unwrap().hp = 50.0;
        tor(&mut room, 1, 0.0, 10, t);
        step_monsters(&mut room, t, 600);
        assert_eq!(member(&room, 1).progress.xp, 50, "원거리 졸개 5u");
        // 처치 현상금(같은 레벨 4u)
        let victim = room.find(2).unwrap();
        room.reward_player_kill(victim, 1);
        assert_eq!((member(&room, 1).progress.level, member(&room, 1).progress.xp), (1, 90));
    }

    #[test]
    fn tor_ranged_minion_bolt_hits_the_player_unless_they_move() {
        let (mut room, t, _) = tor_room_with_ranged(1200.0, 0.0);
        step_monsters(&mut room, t, 1_600); // 예고 0.7초 + 약 0.6초 비행
        assert_eq!(member(&room, 1).hp, 2100.0 - family::TOR_BOLT_DAMAGE, "가만히 있으면 맞는다");
        // 쏜 뒤 옆으로 2m 비키면 빗나간다
        let (mut room, t, _) = tor_room_with_ranged(1200.0, 0.0);
        step_monsters(&mut room, t, 800);
        assert!(!room.attacks.is_empty() || room.monster_attacks.values().count() > 0, "쏘는 중");
        place(&mut room, 1, 0.0, 200.0);
        step_monsters(&mut room, t + 800, 800);
        assert_eq!(member(&room, 1).hp, 2100.0, "옆걸음으로 피함");
    }

    fn put_sim(room: &mut Room, id: u32, x: f32, y: f32) {
        place(room, id, x, y);
        let index = room.find(id).unwrap();
        room.members[index].sim.x = x;
        room.members[index].sim.y = y;
    }

    #[test]
    fn player_collision_pushes_overlapping_bodies_apart_but_dodge_passes() {
        let options = RoomOptions { match_monsters: false, schedule: short_schedule(), player_collision: true, ..RoomOptions::default() };
        let mut room = Room::new(RoomMode::Match, 1, options);
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        put_sim(&mut room, 1, 0.0, 0.0);
        put_sim(&mut room, 2, 30.0, 0.0);
        room.separate_players();
        let (a, b) = ({ member(&room, 1).sim.x }, { member(&room, 2).sim.x });
        assert!((b - a - bodies::BODY_GAP).abs() < 0.01 && (a + 17.0).abs() < 0.01, "반씩 밀림: {a} {b}");
        assert!(member(&room, 1).ack_dirty, "확정 상태를 다시 보낸다");
        // 구르기 중이면 통과
        put_sim(&mut room, 2, 10.0, 0.0);
        put_sim(&mut room, 1, 0.0, 0.0);
        let index = room.find(2).unwrap();
        room.members[index].sim.dodge_tick = 3;
        room.separate_players();
        assert_eq!({ member(&room, 2).sim.x }, 10.0);
    }

    #[test]
    fn zone_radii_option_shrinks_the_small_arena() {
        let mut schedule = short_schedule();
        schedule.zone_radius = [9000.0, 4200.0, 2400.0, 1000.0];
        let options = RoomOptions { match_monsters: false, schedule, ..RoomOptions::default() };
        let mut room = Room::new(RoomMode::Match, 1, options);
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let t0 = start(&mut room, 0);
        assert_eq!(room.zone_radius(t0 + 10), 9000.0);
        assert!((room.zone_radius(t0 + 1250) - 6600.0).abs() < 1.0, "1라운드 뒤 축소 중간"); // 1000 + 500 축소의 절반
        assert_eq!(room.zone_radius(t0 + 1600), 4200.0);
        let last = t0 + 3 * 1500;
        assert!((room.zone_radius(last + 500) - 500.0).abs() < 1.0, "4라운드는 0까지");
        let next = { room.match_state(t0 + 10).zone_next_radius };
        assert_eq!(next, 4200.0);
    }

    #[test]
    fn respawn_at_base_uses_team_start_in_small_arena() {
        // ToR 대전장: 작은 기지 원 + 부활을 팀 시작 위치로 고정하면 무작위 자기장 자리로 가지 않는다
        let options = RoomOptions { match_monsters: false, schedule: short_schedule(), base_radius: Some(700.0), respawn_at_base: true, ..RoomOptions::default() };
        let mut room = Room::new(RoomMode::Match, 1, options);
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let t0 = start(&mut room, 0);
        for team in [1u8, 2] {
            let spot = room.safe_respawn_position(team, t0 + 10);
            let base = team_spawn_position_at(team, 1, 700.0);
            assert!((spot.x - base.x).abs() < 0.01 && (spot.y - base.y).abs() < 0.01, "team {team} respawns at its base");
            assert!(spot.x.hypot(spot.y) < 800.0, "inside_small_arena");
        }
    }

    #[test]
    fn round_4_death_eliminates_and_last_team_wins_then_resets() {
        let mut room = match_room();
        let mut watcher = join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        join(&mut room, 3, 2);
        let t0 = start(&mut room, 0);
        let round4 = t0 + 3 * 1000 + 3 * 500 + 10;
        received_ids(&mut watcher);
        kill(&mut room, 2, round4);
        assert!(member(&room, 2).eliminated);
        assert!(matches!(room.stage, Stage::Running { .. })); // 팀 2에 한 명 남음
        kill(&mut room, 3, round4 + 50);
        assert_eq!(room.stage, Stage::Ended { start_ms: round4 + 50, end_ms: round4 + 350, winner: 1, round: 4 });
        let ids = received_ids(&mut watcher);
        assert!(ids.contains(&PacketId::SPlayerDied.raw()) && ids.contains(&PacketId::SMatchState.raw()));
        // 결과 표시가 끝나면 대기로 돌아가고 모두 살아난다
        room.update_match(round4 + 350);
        assert_eq!(room.stage, Stage::Waiting);
        assert!(room.members.iter().all(|m| !m.dead && !m.eliminated && m.hp == MAX_HP));
    }

    #[test]
    fn kills_give_xp_and_a_new_match_resets_levels() {
        let mut room = match_room();
        let mut watcher = join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let t0 = start(&mut room, 0);
        received_ids(&mut watcher);
        // 몬스터: 지휘관 막타 40
        room.award_xp(1, MONSTER_XP[2], ProgressReason::Monster);
        assert_eq!((member(&room, 1).progress.level, member(&room, 1).progress.xp), (2, 20));
        assert!(received_ids(&mut watcher).contains(&PacketId::SPlayerProgress.raw()));
        // 플레이어 처치: 근접 공격으로 HP 0
        for (id, x) in [(1, 0.0), (2, 100.0)] {
            place(&mut room, id, x, 0.0);
        }
        let victim = room.find(2).unwrap();
        room.members[victim].hp = 10.0;
        room.members[victim].protected_until_ms = 0; // 시작 직후 보호 해제
        let mut attack =
            ActiveAttack::new(AttackKind::Slash, t0, Vec3 { x: 0.0, y: 0.0, z: GROUND_Z }, Vec3 { x: 100.0, y: 0.0, z: GROUND_Z }, SLASH_RADIUS, SLASH_DAMAGE);
        attack.attacker_id = 1;
        attack.attacker_team = 1;
        room.attacks.push(attack);
        room.update_combat(t0 + 1000);
        assert!(member(&room, 2).dead);
        // 2레벨이 1레벨을 잡으면 20 + 10 = 30 → 2레벨 20 + 30 = 50 ≥ 35 → 3레벨 15
        assert_eq!((member(&room, 1).progress.level, member(&room, 1).progress.xp), (3, 15));
        // 다음 판(결과 표시 뒤 초기화)에는 모두 1레벨
        room.stage = Stage::Ended { start_ms: t0, end_ms: t0 + 2000, winner: 1, round: 1 };
        room.update_match(t0 + 2000);
        assert!(room.members.iter().all(|m| m.progress == Progress::default()));
    }

    #[test]
    fn slash_and_wave_cooldowns_are_separate() {
        let mut room = match_room();
        room.options.match_monsters = true;
        room.monsters = Some(MonsterField::new(room.options.map.clone(), 1, 0));
        join(&mut room, 1, 1);
        let mut packet = make::<CAttack>();
        packet.kind = AttackKind::Slash.raw();
        room.attack(1, &packet);
        // 같은 공격 동작에서 0.28초 뒤 나가는 검기는 근접 공격의 재사용 대기에 걸리지 않는다
        packet.kind = AttackKind::Wave.raw();
        let before = room.monsters.as_ref().unwrap().wave_count();
        room.attack(1, &packet);
        assert_eq!(room.monsters.as_ref().unwrap().wave_count(), before + 1);
        // 검기끼리는 0.6초 간격
        room.attack(1, &packet);
        assert_eq!(room.monsters.as_ref().unwrap().wave_count(), before + 1);
    }

    #[test]
    fn xp_scale_multiplies_kill_xp() {
        let mut room = match_room();
        room.options.xp_scale = 3.0;
        join(&mut room, 1, 1);
        room.award_xp(1, 8, ProgressReason::Monster);
        assert_eq!((member(&room, 1).progress.level, member(&room, 1).progress.xp), (2, 4));
        // 24 - 20
    }

    #[test]
    fn zone_damage_hits_outside_players_and_simultaneous_wipe_is_a_draw() {
        let mut room = match_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let t0 = start(&mut room, 0);
        // 1라운드: 반지름 710m 밖(필드 모서리 너머)에 세우면 초당 1%
        place(&mut room, 1, 60000.0, 50000.0);
        room.next_zone_damage_ms = 0;
        room.update_match(t0 + 100);
        assert_eq!((member(&room, 1).hp, member(&room, 2).hp), (MAX_HP - 1.0, MAX_HP));
        // 4라운드: 둘 다 밖, 같은 피해 틱에 동시에 죽으면 무승부
        let round4 = t0 + 3 * 1000 + 3 * 500 + 500;
        for id in [1, 2] {
            place(&mut room, id, 9000.0, 0.0); // 4라운드 절반: 반지름 120m → 60m
            let index = room.find(id).unwrap();
            room.members[index].hp = 5.0;
        }
        room.next_zone_damage_ms = 0;
        room.update_match(round4);
        assert!(member(&room, 1).eliminated && member(&room, 2).eliminated);
        assert!(matches!(room.stage, Stage::Ended { winner: 0, round: 4, .. }));
    }

    // ---- 황금 고블린 ----

    /// 몬스터를 켠 매치 방(증원 없음). 고블린 소멸 3분·흔적 60초가 되도록 균열 대결 시간만 길게 둔다
    fn goblin_room() -> Room {
        let mut room = match_room();
        room.options.schedule.rift.pvp_ms = 180_000;
        let mut field = MonsterField::new(room.options.map.clone(), 7, 0);
        field.set_spawning(false);
        room.monsters = Some(field);
        room
    }

    fn interact_packet() -> CInteract {
        let mut packet = make::<CInteract>();
        packet.action = 1;
        packet
    }

    fn goblin_states(receiver: &mut mpsc::Receiver<Buffer>) -> Vec<SGoblinState> {
        received::<SGoblinState>(receiver).into_iter().map(|(p, _)| p).collect()
    }

    #[test]
    fn goblin_appears_with_rift_and_only_the_investigating_team_sees_the_trail() {
        let mut room = goblin_room();
        let mut first = join(&mut room, 1, 1);
        let mut enemy = join(&mut room, 2, 2);
        let mut ally = join(&mut room, 3, 1);
        let mut now = open_rift(&mut room);
        assert_eq!(room.goblin.phase, GoblinPhase::Active.raw(), "goblin_spawns_with_rift");
        room.options.schedule.round_ms = [1000, 600_000, 600_000, 600_000]; // 조사·흔적(60초) 동안 다음 라운드 고블린이 나오지 않게
        let goblin = room.monsters.as_ref().unwrap().monster(room.goblin.goblin_id).expect("goblin monster").clone();
        assert_eq!(goblin.kind, tuning::GOBLIN_KIND);
        let (fx, fy) = room.goblin.footprint;
        let gap = (goblin.x - fx).hypot(goblin.y - fy);
        assert!((3900.0..=6100.0).contains(&gap), "goblin_40_to_60m_from_footprint: {gap}");
        let states = goblin_states(&mut enemy);
        assert!(states.last().is_some_and(|s| s.phase == GoblinPhase::Active.raw() && s.footprint_x == fx && s.trail_until_server_ms == 0), "footprint_visible_to_all");
        // 발자국에서 멀면 조사할 수 없다
        place(&mut room, 1, fx + 400.0, fy);
        room.interact(1, &interact_packet(), now);
        room.update_goblin(now);
        assert!(goblin_states(&mut first).last().is_some_and(|s| s.channel_end_server_ms == 0), "too_far_to_investigate");
        place(&mut room, 1, fx + 100.0, fy);
        room.interact(1, &interact_packet(), now);
        room.update_goblin(now);
        assert!(goblin_states(&mut first).last().is_some_and(|s| s.channel_end_server_ms == now + goblin::CHANNEL_MS), "channel_started");
        now += goblin::CHANNEL_MS;
        room.update_goblin(now);
        assert_eq!(room.goblin.trail_until[1], now + 60_000, "team_gets_60s_trail");
        goblin_states(&mut ally);
        goblin_states(&mut enemy);
        room.goblin.dirty = true;
        room.update_goblin(now + 10);
        let mine = goblin_states(&mut ally).pop().expect("ally state");
        assert!(mine.trail_until_server_ms == now + 60_000 && { mine.goblin_x } != 0.0, "ally_sees_trail_and_goblin");
        let theirs = goblin_states(&mut enemy).pop().expect("enemy state");
        assert!(theirs.trail_until_server_ms == 0 && { theirs.goblin_x } == 0.0, "enemy_sees_no_trail");
    }

    #[test]
    fn goblin_comes_once_every_round_and_leaves_with_the_round() {
        // 기획 수정(2026-12-09): 라운드마다 1번(라운드 시간 20% 지점), 수명(여기서는 800ms)이 지나거나 다음 라운드 고블린이 나오면 사라진다. 균열은 보류
        let mut room = goblin_room();
        room.options.rift_hold = true;
        room.options.schedule.rift.pvp_ms = 800;
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let t0 = start(&mut room, 0); // 라운드 1000ms, 축소 500ms
        room.update_match(t0 + 150);
        assert_eq!(room.goblin.phase, GoblinPhase::None.raw(), "not_before_20_percent");
        room.update_match(t0 + 200);
        assert_eq!(room.goblin.phase, GoblinPhase::Active.raw(), "round_1_goblin");
        let first = room.goblin.goblin_id;
        room.update_match(t0 + 1000);
        assert_eq!(room.goblin.phase, GoblinPhase::Escaped.raw(), "leaves_after_lifetime");
        assert!(room.monsters.as_ref().unwrap().monster(first).is_none(), "round_1_goblin_removed");
        room.update_match(t0 + 1600);
        assert_eq!(room.goblin.phase, GoblinPhase::Escaped.raw(), "round_2_not_yet");
        room.update_match(t0 + 1700);
        assert_eq!(room.goblin.phase, GoblinPhase::Active.raw(), "round_2_goblin");
        assert!(matches!(room.rift.stage, rift::RiftStage::Closed), "rift_on_hold");
    }

    #[test]
    fn goblin_investigation_breaks_when_hit() {
        let mut room = goblin_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let now = open_rift(&mut room);
        let (fx, fy) = room.goblin.footprint;
        place(&mut room, 1, fx, fy);
        room.interact(1, &interact_packet(), now);
        let index = room.find(1).unwrap();
        room.members[index].hp -= 10.0;
        room.update_goblin(now + 100);
        room.update_goblin(now + goblin::CHANNEL_MS + 100);
        assert_eq!(room.goblin.trail_until[1], 0, "hit_breaks_investigation");
    }

    #[test]
    fn goblin_flees_and_catching_it_gives_the_team_gold_not_xp() {
        let mut room = goblin_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        join(&mut room, 3, 1);
        let now = open_rift(&mut room);
        let id = room.goblin.goblin_id;
        let start = room.monsters.as_ref().unwrap().monster(id).unwrap().clone();
        // 5m 앞에 플레이어가 보이면 반대쪽으로 도망친다
        let players = [MonsterPlayer { id: 1, x: start.x - 500.0, y: start.y, alive: true, zone: 0 }];
        let mut events = MonsterEvents::default();
        for step in 1..=10 {
            room.monsters.as_mut().unwrap().update(now + step * 50, 0.05, &players, &mut events);
        }
        let fled = room.monsters.as_ref().unwrap().monster(id).unwrap().clone();
        let before = (start.x - players[0].x).hypot(start.y - players[0].y);
        let after = (fled.x - players[0].x).hypot(fled.y - players[0].y);
        assert!(after > before + 150.0, "goblin_runs_away: {before} -> {after}");
        let level_before = member(&room, 1).progress.level;
        let xp_before = member(&room, 1).progress.xp;
        events.clear();
        room.monsters.as_mut().unwrap().damage(id, 1, 10_000.0, 1.0, 0.0, now + 600, &mut events);
        room.apply_monster_events(&events, now + 600);
        assert_eq!(room.goblin.phase, GoblinPhase::Caught.raw());
        assert_eq!(room.goblin.caught_team, 1);
        assert!(member(&room, 1).gold == goblin::GOBLIN_GOLD && member(&room, 3).gold == goblin::GOBLIN_GOLD, "team_gets_gold");
        assert_eq!(member(&room, 2).gold, 0, "other_team_gets_nothing");
        assert!(member(&room, 1).progress.level == level_before && member(&room, 1).progress.xp == xp_before, "no_xp_for_goblin");
    }

    #[test]
    fn goblin_escapes_after_three_minutes_and_a_new_match_resets_it() {
        let mut room = goblin_room();
        join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let now = open_rift(&mut room);
        let id = room.goblin.goblin_id;
        room.update_goblin(now + 180_000);
        assert_eq!(room.goblin.phase, GoblinPhase::Escaped.raw(), "escapes_after_lifetime");
        assert!(room.monsters.as_ref().unwrap().monster(id).is_none(), "goblin_removed");
        room.reset_match(now + 180_100);
        assert_eq!(room.goblin.phase, GoblinPhase::None.raw(), "new_match_resets_goblin");
    }

    // ---- 스킬 판정(v10, 1단계: 몬스터) ----

    fn skill_room(skills: &[u8]) -> (Room, u32) {
        let mut room = goblin_room();
        join(&mut room, 1, 1);
        let index = room.find(1).unwrap();
        for (slot, &number) in skills.iter().enumerate() {
            room.members[index].loadout.slots[slot] = Some(asc_game::loadout::LearnedSkill { number, rank: 1, awakened: false });
        }
        place(&mut room, 1, 0.0, -3000.0);
        (room, 1000)
    }

    fn cast(room: &mut Room, number: u8, yaw: f32, now: u32) -> Option<SkillCastResult> {
        let mut packet = make::<CSkillCast>();
        packet.skill_number = number;
        packet.yaw = yaw;
        packet.charge = 1.0;
        let before = room.members[room.find(1).unwrap()].skill_action_until_ms;
        room.skill_cast(1, &packet, now);
        let after = room.members[room.find(1).unwrap()].skill_action_until_ms;
        if after != before { Some(SkillCastResult::Ok) } else { None }
    }

    /// 몬스터만 진행(플레이어를 넘기지 않아 몬스터는 제자리에 있다)
    fn tick_monsters(room: &mut Room, now: u32) {
        let mut events = MonsterEvents::default();
        room.monsters.as_mut().unwrap().update(now, 0.05, &[], &mut events);
        room.apply_monster_events(&events, now);
    }

    fn hp(room: &Room, id: u16) -> f32 {
        room.monsters.as_ref().unwrap().monster(id).map_or(0.0, |m| m.hp)
    }

    /// 받은 몬스터 묶음마다 들어 있던 몬스터 번호
    fn monster_batches(receiver: &mut mpsc::Receiver<Buffer>) -> Vec<Vec<u16>> {
        received::<SMonsterBatch>(receiver)
            .into_iter()
            .map(|(_, mut tail)| {
                let mut ids = Vec::new();
                while let Some((entry, rest)) = read::<MonsterEntry>(&tail) {
                    ids.push(entry.id);
                    tail = rest.to_vec();
                }
                ids
            })
            .collect()
    }

    #[test]
    fn monster_batch_holds_only_monsters_near_each_player() {
        let mut room = match_room();
        room.options.match_monsters = true;
        let mut field = MonsterField::new(room.options.map.clone(), 1, 0);
        field.set_spawning(false);
        room.monsters = Some(field);
        let mut west = join(&mut room, 1, 1);
        let mut east = join(&mut room, 2, 2);
        place(&mut room, 1, -18000.0, 0.0);
        place(&mut room, 2, 18000.0, 0.0);
        let near_west = spawn(&mut room, 0, -17000.0, 0.0);
        let edge_west = spawn(&mut room, 0, -18000.0, 14000.0); // 140m: 반경(150m) 안
        let near_east = spawn(&mut room, 0, 17000.0, 0.0);
        let middle = spawn(&mut room, 0, 0.0, 0.0); // 양쪽에서 180m: 아무도 받지 않는다
        received_ids(&mut west);
        received_ids(&mut east);

        room.update_monsters(1000, 0.05);
        let mut sorted = |mut ids: Vec<u16>| {
            ids.sort();
            ids
        };
        assert_eq!(monster_batches(&mut west).into_iter().map(&mut sorted).collect::<Vec<_>>(), vec![sorted(vec![near_west, edge_west])]);
        assert_eq!(monster_batches(&mut east), vec![vec![near_east]]);
        assert!(!monster_batches(&mut west).iter().flatten().any(|&id| id == middle));

        // 몬스터가 하나도 보이지 않는 곳으로 가면 빈 묶음을 받는다(클라이언트가 남은 몬스터를 지운다)
        place(&mut room, 2, 0.0, -24000.0);
        room.update_monsters(1050, 0.05);
        assert_eq!(monster_batches(&mut east), vec![Vec::<u16>::new()]);
    }

    fn spawn(room: &mut Room, kind: u8, x: f32, y: f32) -> u16 {
        let monsters = room.monsters.as_mut().unwrap();
        let id = monsters.spawn_at(kind, x, y, 0).id;
        id
    }

    #[test]
    fn smash_hits_cone_at_cast_end_with_stagger() {
        let (mut room, now) = skill_room(&[1]);
        let front = spawn(&mut room, 2, 150.0, -3000.0);
        let behind = spawn(&mut room, 2, -150.0, -3000.0);
        assert!(cast(&mut room, 1, 0.0, now).is_some(), "smash_accepted");
        tick_monsters(&mut room, now + 500);
        assert_eq!(hp(&room, front), 150.0, "waits_for_cast_end");
        tick_monsters(&mut room, now + 560);
        assert!((hp(&room, front) - 87.0).abs() < 0.1, "front_takes_63: {}", hp(&room, front));
        assert_eq!(hp(&room, behind), 150.0, "behind_untouched");
        let m = room.monsters.as_ref().unwrap().monster(front).unwrap();
        assert!(m.stagger_until_ms >= now + 550 + 500, "staggered_500ms");
    }

    #[test]
    fn skill_rejects_busy_cooldown_unlearned_and_unsupported() {
        let (mut room, now) = skill_room(&[1, 22]);
        assert!(cast(&mut room, 1, 0.0, now).is_some());
        assert!(cast(&mut room, 1, 0.0, now + 100).is_none(), "busy_during_action");
        assert!(cast(&mut room, 1, 0.0, now + 1500).is_none(), "cooldown_4s");
        // 지능 5: 4초 × (1 − 1.5%) = 3.94초. 3.7초에는 아직(여유 150ms 포함)
        assert!(cast(&mut room, 1, 0.0, now + 3700).is_none(), "cooldown_with_int_reduction");
        assert!(cast(&mut room, 2, 0.0, now + 1500).is_none(), "unlearned");
        assert!(cast(&mut room, 22, 0.0, now + 1500).is_none(), "bow_shield_not_supported_yet");
        assert!(cast(&mut room, 1, 0.0, now + 4200).is_some(), "ready_again_after_cooldown_no_mana_needed");
    }

    #[test]
    fn spin_hits_all_around_three_times_and_quake_line_knocks_down() {
        let (mut room, now) = skill_room(&[2, 3]);
        let near = spawn(&mut room, 2, 0.0, -2750.0);
        let far = spawn(&mut room, 2, 0.0, -2600.0);
        cast(&mut room, 2, 0.0, now);
        for t in [now, now + 300, now + 600] {
            tick_monsters(&mut room, t);
        }
        let per = skills_damage(2);
        assert!((150.0 - hp(&room, near) - per * 3.0).abs() < 0.1, "spin_three_hits");
        assert_eq!(hp(&room, far), 150.0, "spin_radius_3m");
        // 지진참: 1초 준비, 직선 8m, 경직 1.5초
        room.members[0].skill_action_until_ms = 0;
        let line = spawn(&mut room, 2, 700.0, -3000.0);
        let side = spawn(&mut room, 2, 400.0, -2780.0);
        cast(&mut room, 3, 0.0, now + 700);
        tick_monsters(&mut room, now + 1600);
        assert_eq!(hp(&room, line), 150.0, "quake_waits_1s");
        tick_monsters(&mut room, now + 1750);
        assert!(hp(&room, line) <= 0.0 || hp(&room, line) < 150.0, "quake_hits_line");
        assert_eq!(hp(&room, side), 150.0, "quake_side_untouched");
    }

    fn skills_damage(number: u8) -> f32 {
        asc_game::skills::damage(asc_game::skills::find(number).unwrap(), [5; 4], 1, false)
    }

    fn fly(room: &mut Room, from: u32, to: u32) {
        let mut t = from;
        while t <= to {
            room.update_skill_shots(t, 0.05);
            t += 50;
        }
    }

    #[test]
    fn projectiles_pierce_volley_homing_explode_slow_and_knockback() {
        let (mut room, now) = skill_room(&[7, 17, 20, 21]);
        // 검기: 첫 적만
        let first = spawn(&mut room, 2, 400.0, -3000.0);
        let second = spawn(&mut room, 2, 700.0, -3000.0);
        cast(&mut room, 7, 0.0, now);
        fly(&mut room, now, now + 1000);
        assert!(hp(&room, first) < 150.0 && hp(&room, second) == 150.0, "wave_first_only");
        // 다연발: 3발 × 3회 = 9발 예약
        room.members[0].skill_action_until_ms = 0;
        room.skill_shots.clear();
        cast(&mut room, 17, 180.0, now + 1100);
        assert_eq!(room.skill_shots.len(), 9, "multi_3x3");
        room.skill_shots.clear();
        // 추적: 앞쪽 30도에 있는 몬스터를 따라간다
        room.members[0].skill_action_until_ms = 0;
        let off = spawn(&mut room, 2, -800.0, -3000.0 + 800.0 * 0.5);
        cast(&mut room, 20, 180.0, now + 1200);
        fly(&mut room, now + 1200, now + 2500);
        assert!(hp(&room, off) < 150.0, "homing_turns_to_target");
        // 마력 폭풍: 명중 지점 3.2m 폭발
        room.members[0].skill_action_until_ms = 0;
        let hit = spawn(&mut room, 2, 0.0, -2200.0);
        let beside = spawn(&mut room, 2, 250.0, -2100.0);
        cast(&mut room, 21, 90.0, now + 2600);
        fly(&mut room, now + 2600, now + 4000);
        assert!(hp(&room, hit) < 150.0 && hp(&room, beside) < 150.0, "storm_explodes");
    }

    #[test]
    fn ice_slows_and_giant_arrow_knocks_back() {
        let (mut room, now) = skill_room(&[19, 15]);
        let target = spawn(&mut room, 2, 400.0, -3000.0);
        cast(&mut room, 19, 0.0, now);
        fly(&mut room, now, now + 600);
        let m = room.monsters.as_ref().unwrap().monster(target).unwrap();
        assert!((m.slow_factor - 0.55).abs() < 0.01 && m.slow_until_ms > now + 2000, "ice_slow_55_2_5s");
        room.members[0].skill_action_until_ms = 0;
        let big = spawn(&mut room, 2, -400.0, -3000.0);
        if let Some(m) = room.monsters.as_mut().unwrap().monster_mut(big) { m.hp = 2000.0; m.max_hp = 2000.0; } // 거대 화살(346)에 죽지 않게
        cast(&mut room, 15, 180.0, now + 700);
        fly(&mut room, now + 700, now + 1800);
        let m = room.monsters.as_ref().unwrap().monster(big).unwrap();
        assert!(m.hp < 2000.0 && m.stagger_until_ms > now + 1150, "giant_staggers");
        assert!((m.knock_remaining - 160.0).abs() < 1.0 || m.knock_remaining < 160.0, "giant_knockback_set");
    }

    #[test]
    fn dash_moves_through_enemies_hits_path_and_grants_immunity() {
        let (mut room, now) = skill_room(&[5]);
        let path = spawn(&mut room, 2, 300.0, -3000.0);
        let side = spawn(&mut room, 2, 300.0, -2780.0);
        cast(&mut room, 5, 0.0, now);
        let p = room.members[0].position;
        assert!((p.x - 600.0).abs() < 11.0 && (p.y + 3000.0).abs() < 1.0, "dash_600: {p:?}");
        assert!(room.members[0].protected_until_ms >= now + 300, "immune_300ms");
        tick_monsters(&mut room, now);
        assert!(hp(&room, path) < 150.0 && hp(&room, side) == 150.0, "dash_hits_path_only");
    }

    #[test]
    fn dodge_cancels_pending_quake() {
        let (mut room, now) = skill_room(&[3]);
        let line = spawn(&mut room, 2, 700.0, -3000.0);
        cast(&mut room, 3, 0.0, now);
        room.cancel_skills(1, now + 300);
        tick_monsters(&mut room, now + 1100);
        assert_eq!(hp(&room, line), 150.0, "dodge_cancels");
    }

    // ---- 스킬 판정 2단계: 다른 팀 플레이어·보호막·치유 ----

    /// 1번(팀 1, 원점 −30m) + 2번(팀 2) + 3번(팀 1, 아군)
    fn pvp_room(skills: &[u8]) -> (Room, u32) {
        let (mut room, now) = skill_room(skills);
        join(&mut room, 2, 2);
        join(&mut room, 3, 1);
        place(&mut room, 2, 150.0, -3000.0);
        place(&mut room, 3, 3000.0, 3000.0);
        (room, now)
    }

    fn player_hp(room: &Room, id: u32) -> f32 {
        room.members[room.find(id).unwrap()].hp
    }

    /// v21 몬스터 계열 예고 하나를 방에 넣는다(몬스터 AI 없이 판정만 본다)
    fn family_tell(room: &mut Room, strike: Strike, start: u32, hit: u32) {
        let tell = asc_game::monsters::Tell { monster_id: 77, kind: family::SPIDER_ELITE, cancel: false, x: 0.0, y: -3300.0, yaw: 90.0, start_ms: start, hit_ms: hit, power: 1.0, strike };
        room.apply_monster_events(&MonsterEvents { tells: vec![tell], ..Default::default() }, start);
    }

    #[test]
    fn poison_pool_hurts_while_standing_in_it_and_web_slows() {
        let (mut room, now) = skill_room(&[]);
        family_tell(&mut room, Strike::Pool { x: 0.0, y: -3000.0, radius: family::POOL_RADIUS }, now, now + 1000);
        let hp0 = player_hp(&room, 1);
        let mut t = now;
        while t < now + 2200 {
            t += 50;
            room.update_combat(t);
        }
        let hp1 = player_hp(&room, 1);
        assert!(hp1 < hp0, "pool_hurts: {hp0} -> {hp1}");
        while t < now + 4000 {
            t += 50;
            room.update_combat(t);
        }
        assert!(player_hp(&room, 1) < hp1, "pool_keeps_hurting");
        // 장판이 끝나면 더 다치지 않는다
        while t < now + 1000 + family::POOL_MS + 1000 {
            t += 50;
            room.update_combat(t);
        }
        let hp2 = player_hp(&room, 1);
        while t < now + 1000 + family::POOL_MS + 3000 {
            t += 50;
            room.update_combat(t);
        }
        assert_eq!(player_hp(&room, 1), hp2, "pool_ends");
        assert!(room.pools.is_empty());

        // 거미줄: 맞으면 둔화
        let at = t;
        family_tell(&mut room, Strike::Bolt { x: 0.0, y: -3000.0, radius: family::WEB_RADIUS, damage: family::WEB_DAMAGE, web: true }, at, at + 600);
        while t < at + 1000 {
            t += 50;
            room.update_combat(t);
        }
        let member = &room.members[room.find(1).unwrap()];
        assert!(member.slow_factor == family::WEB_SLOW && member.slow_until_ms > t, "web_slows");
    }

    #[test]
    fn interrupted_spider_never_drops_its_pool() {
        let (mut room, now) = skill_room(&[]);
        family_tell(&mut room, Strike::Pool { x: 0.0, y: -3000.0, radius: family::POOL_RADIUS }, now, now + 1000);
        let cancel = asc_game::monsters::Tell { monster_id: 77, kind: family::SPIDER_ELITE, cancel: true, x: 0.0, y: 0.0, yaw: 0.0, start_ms: 0, hit_ms: 0, power: 1.0, strike: Strike::Legacy };
        room.apply_monster_events(&MonsterEvents { tells: vec![cancel], ..Default::default() }, now + 300);
        assert!(room.pools.is_empty(), "canceled_pool_removed");
    }

    #[test]
    fn skills_hit_enemy_players_after_windup_but_not_allies() {
        let (mut room, now) = pvp_room(&[4]);
        place(&mut room, 3, 150.0, -2960.0); // 아군도 범위 안
        cast(&mut room, 4, 0.0, now); // 빠른 베기: 준비 0초지만 매치는 0.35초 뒤
        room.update_combat(now + 340);
        assert_eq!(player_hp(&room, 2), 100.0, "pvp_waits_match_windup");
        room.update_combat(now + 1000);
        let per = skills_damage(4);
        assert!((100.0 - player_hp(&room, 2) - per * 2.0 * ARMOR5).abs() < 0.1, "quick_two_hits_on_enemy: {}", player_hp(&room, 2));
        assert_eq!(player_hp(&room, 3), 100.0, "ally_untouched");
    }

    #[test]
    fn line_skill_and_projectile_hit_enemy_players() {
        let (mut room, now) = pvp_room(&[3, 16]);
        place(&mut room, 2, 700.0, -3000.0);
        place(&mut room, 3, 400.0, -2780.0);
        cast(&mut room, 3, 0.0, now); // 지진참 1초
        room.update_combat(now + 1200);
        assert!(player_hp(&room, 2) <= 0.0 || player_hp(&room, 2) < 100.0, "quake_line_hits_enemy");
        // 속사: 화살이 날아가 닿은 적만
        let (mut room, now) = pvp_room(&[16]);
        place(&mut room, 2, 400.0, -3000.0);
        cast(&mut room, 16, 0.0, now);
        fly(&mut room, now, now + 500);
        room.update_combat(now + 800);
        assert!((100.0 - player_hp(&room, 2) - skills_damage(16) * ARMOR5).abs() < 0.1, "arrow_hits_enemy_player: {}", player_hp(&room, 2));
    }

    #[test]
    fn bow_arrow_hits_enemy_player_and_limits_draw_and_rate() {
        // v16 활 기본 공격: 화살 하나가 날아가 다른 팀만 맞는다
        let (mut room, now) = pvp_room(&[]);
        place(&mut room, 2, 1200.0, -3000.0); // 적 12m 앞
        place(&mut room, 3, 600.0, -2700.0); // 아군은 옆(길 밖)
        let index = room.find(1).unwrap();
        room.bow_attack(index, 0.0, 1.0, now);
        assert_eq!(room.skill_shots.len(), 1, "arrow_spawned");
        fly(&mut room, now, now + 1000);
        room.update_combat(now + 1300);
        assert!((100.0 - player_hp(&room, 2) - skills::ARROW_DAMAGE * ARMOR5).abs() < 0.1, "arrow_hits_enemy: {}", player_hp(&room, 2));
        assert_eq!(player_hp(&room, 3), 100.0, "ally_untouched");
        // 0.45초 안의 연사, 덜 당긴(0.25초 미만) 화살은 거부
        room.bow_attack(index, 0.0, 1.0, now + 2000);
        room.bow_attack(index, 0.0, 1.0, now + 2300);
        assert_eq!(room.skill_shots.len(), 1, "too_fast_rejected");
        // 직전 화살(+2000) 뒤 0.5초면 당긴 정도는 (500 × 공격 속도 1.075 − 250)/550 ≈ 0.52까지만 인정 → 가득 당긴 것보다 느리다
        room.bow_attack(index, 0.0, 1.0, now + 2500);
        assert_eq!(room.skill_shots.len(), 2);
        let speed = room.skill_shots[1].speed_for_test();
        assert!(speed < skills::ARROW_SPEED_MIN + (skills::ARROW_SPEED_MAX - skills::ARROW_SPEED_MIN) * 0.6, "draw_capped_by_interval: {speed}");
        // 0.25초 미만으로 당긴 화살은 거부
        room.bow_attack(index, 0.0, 0.2, now + 3500);
        assert_eq!(room.skill_shots.len(), 2, "short_draw_rejected");
    }

    #[test]
    fn crit_by_dex_and_str_on_players_and_monsters_and_attack_speed() {
        // v17: 민첩 200이면 치명타 확률 100%, 힘 20이면 배율 1.7
        let (mut room, now) = pvp_room(&[]);
        place(&mut room, 2, 1200.0, -3000.0);
        let index = room.find(1).unwrap();
        room.members[index].loadout.stats = [20, 200, 5, 5];
        room.bow_attack(index, 0.0, 1.0, now);
        fly(&mut room, now, now + 1000);
        room.update_combat(now + 1300);
        let expected = skills::ARROW_DAMAGE * 1.7 * ARMOR5;
        assert!((100.0 - player_hp(&room, 2) - expected).abs() < 0.1, "player_crit_damage: {}", player_hp(&room, 2));
        // 몬스터: 틱마다 맞추는 치명타 표
        room.sync_crit();
        let id = spawn(&mut room, 0, 1000.0, -2500.0);
        let before = room.monsters.as_ref().unwrap().monster(id).unwrap().hp;
        let mut events = MonsterEvents::default();
        room.monsters.as_mut().unwrap().damage(id, 1, 10.0, 1.0, 0.0, now, &mut events);
        let hit = events.hits.last().unwrap();
        assert!(hit.crit && (before - hit.hp_after - 17.0).abs() < 0.01, "monster_crit: {:?}", (hit.crit, before - hit.hp_after));
        // 기본 공격 간격: 민첩 200이면 공격 속도 2배(상한) → 0.3초 뒤 다시 벨 수 있다
        assert_eq!(asc_game::skills::attack_speed([5, 200, 5, 5]), 2.0);
        assert!((asc_game::skills::crit_chance([5, 5, 5, 5]) - 0.025).abs() < 1e-6 && (asc_game::skills::crit_multiplier([5, 5, 5, 5]) - 1.55).abs() < 1e-6);
        // 화살 간격도 줄어든다: 기본은 0.45초 / 1.075 ≈ 0.42초, 민첩 200이면 0.225초
        room.bow_attack(index, 180.0, 1.0, now + 5000);
        let shots = room.skill_shots.len();
        room.bow_attack(index, 180.0, 0.5, now + 5250);
        assert_eq!(room.skill_shots.len(), shots + 1, "fast_dex_arrow_interval");
    }

    fn meditate(room: &mut Room, id: u32, hold: u8, now: u32) {
        let mut p = make::<CMeditate>();
        p.hold = hold;
        room.meditate_command(id, &p, now);
    }

    #[test]
    fn meditation_heals_out_of_combat_and_stops_on_move_hit_or_full() {
        let mut room = match_room();
        join(&mut room, 1, 1);
        let index = room.find(1).unwrap();
        room.members[index].hp = 50.0;
        // 초당 최대 체력 5%: 2초면 +10
        meditate(&mut room, 1, 1, 1000);
        assert!(room.members[index].meditation.is_some(), "starts_out_of_combat");
        room.update_meditation(2000);
        room.update_meditation(3000);
        assert!((room.members[index].hp - 60.0).abs() < 0.01, "heals_5_percent_per_second: {}", room.members[index].hp);
        // 움직이면 끝
        let mut input = make::<CInput>();
        input.count = 1;
        let mut command: InputCommand = bytemuck::Zeroable::zeroed();
        command.move_x = 1.0;
        room.input(1, &input, &[command]);
        assert!(room.members[index].meditation.is_none(), "move_cancels");
        // 전투 중(5초 안에 공격·피격)에는 시작하지 못한다
        room.members[index].last_combat_ms = Some(9000);
        meditate(&mut room, 1, 1, 10_000);
        assert!(room.members[index].meditation.is_none(), "blocked_in_combat");
        meditate(&mut room, 1, 1, 14_100);
        assert!(room.members[index].meditation.is_some(), "ok_after_5s");
        // 맞으면 끝(판정이 last_hurt_ms·last_combat_ms를 남긴다)
        room.members[index].last_hurt_ms = 15_000;
        room.members[index].last_combat_ms = Some(15_000);
        room.update_meditation(15_050);
        assert!(room.members[index].meditation.is_none(), "hit_cancels");
        // 가득 차면 끝
        room.members[index].hp = 99.0;
        meditate(&mut room, 1, 1, 30_000);
        room.update_meditation(31_000);
        assert_eq!(room.members[index].hp, 100.0);
        assert!(room.members[index].meditation.is_none(), "stops_when_full");
        // 손을 떼면 끝
        room.members[index].hp = 50.0;
        meditate(&mut room, 1, 1, 40_000);
        meditate(&mut room, 1, 0, 40_100);
        assert!(room.members[index].meditation.is_none(), "release_stops");
    }

    #[test]
    fn projectiles_hit_players_in_room_without_monsters() {
        // 몬스터를 끈 매치(--match-monsters 0)에서도 화살·스킬 투사체가 날아가 적을 맞힌다
        let mut room = match_room();
        assert!(room.monsters.is_none());
        join(&mut room, 1, 1);
        join(&mut room, 3, 2);
        place(&mut room, 1, 0.0, -3000.0);
        place(&mut room, 3, 1000.0, -3000.0);
        let t0 = 1000;
        let index = room.find(1).unwrap();
        room.bow_attack(index, 0.0, 1.0, t0);
        fly(&mut room, t0, t0 + 1000);
        room.update_combat(t0 + 1300);
        assert!(player_hp(&room, 3) < 100.0, "arrow_hits_without_monster_field: {}", player_hp(&room, 3));
    }

    #[test]
    fn bow_arrow_hits_monster_and_stops_at_range() {
        let (mut room, now) = skill_room(&[]);
        let hp_of = |room: &Room, id: u16| room.monsters.as_ref().unwrap().monster(id).map(|m| m.hp);
        let near = spawn(&mut room, 2, 1000.0, -3000.0);
        let before = hp_of(&room, near);
        let index = room.find(1).unwrap();
        room.bow_attack(index, 0.0, 1.0, now);
        fly(&mut room, now, now + 1000);
        let after = hp_of(&room, near);
        assert!(after.is_none() || after < before, "arrow_hits_monster: {before:?} -> {after:?}");
        // 덜 당기면(0.46) 속도 약 1870, 사거리 약 20.6m: 27m 떨어진 몬스터는 맞지 않는다
        let far = spawn(&mut room, 2, 2500.0, -2000.0);
        let before = hp_of(&room, far);
        let yaw = 1000.0f32.atan2(2500.0).to_degrees();
        room.bow_attack(index, yaw, 0.46, now + 2000);
        fly(&mut room, now + 2000, now + 5000);
        assert_eq!(hp_of(&room, far), before, "short_draw_range_limited");
    }

    #[test]
    fn shield_absorbs_and_heal_restores_allies() {
        let (mut room, now) = pvp_room(&[1]);
        let enemy = room.find(2).unwrap();
        room.members[enemy].loadout.slots[0] = Some(asc_game::loadout::LearnedSkill { number: 10, rank: 1, awakened: false });
        let mut packet = make::<CSkillCast>();
        packet.skill_number = 10;
        room.skill_cast(2, &packet, now);
        assert!((room.members[enemy].shield_hp - 20.0).abs() < 0.01, "shield_20");
        cast(&mut room, 1, 0.0, now);
        room.update_combat(now + 900);
        assert!((player_hp(&room, 2) - (100.0 - (63.0 * ARMOR5 - 20.0))).abs() < 0.1, "shield_absorbs_20: {}", player_hp(&room, 2));
        // 치유의 비: 4.5m 안 아군 +45, 최대 100
        let (mut room, now) = pvp_room(&[24]);
        place(&mut room, 3, 300.0, -3000.0);
        let ally = room.find(3).unwrap();
        room.members[ally].hp = 35.0;
        room.members[0].hp = 90.0;
        cast(&mut room, 24, 0.0, now);
        assert_eq!(player_hp(&room, 3), 80.0, "heal_ally_45");
        assert_eq!(player_hp(&room, 1), 100.0, "heal_self_capped");
        assert_eq!(player_hp(&room, 2), 100.0, "enemy_not_healed");
    }

    #[test]
    fn dodge_cancels_pending_player_skill_hits() {
        let (mut room, now) = pvp_room(&[3]);
        place(&mut room, 2, 700.0, -3000.0);
        cast(&mut room, 3, 0.0, now);
        room.cancel_skills(1, now + 300);
        room.update_combat(now + 1500);
        assert_eq!(player_hp(&room, 2), 100.0, "dodge_cancels_player_hit");
    }

    // ---- 버프 스킬(마검 발현·피의 갈증·거대화) ----

    #[test]
    fn thirst_scales_with_lost_hp_and_steals_life() {
        let (mut room, now) = pvp_room(&[11, 1]);
        room.members[0].hp = 50.0;
        assert!(cast(&mut room, 11, 0.0, now).is_some(), "thirst_accepted");
        // 잃은 체력 50% → +25%
        assert!((room.attack_bonus(0, now + 10) - 0.25).abs() < 1e-4, "thirst_bonus_25");
        room.members[0].skill_action_until_ms = 0;
        let front = spawn(&mut room, 2, 150.0, -3000.0);
        if let Some(m) = room.monsters.as_mut().unwrap().monster_mut(front) { m.hp = 1000.0; m.max_hp = 1000.0; }
        place(&mut room, 2, 3000.0, 3000.0);
        cast(&mut room, 1, 0.0, now + 500);
        tick_monsters(&mut room, now + 1100);
        let dealt = 1000.0 - hp(&room, front);
        assert!((dealt - 63.0 * 1.25).abs() < 0.1, "smash_with_thirst: {dealt}");
        assert!((room.members[0].hp - (50.0 + dealt * 0.15)).abs() < 0.1, "lifesteal_15: {}", room.members[0].hp);
    }

    #[test]
    fn arcane_extends_basic_attack_and_adds_magic_damage() {
        let (mut room, now) = pvp_room(&[8]);
        let far = spawn(&mut room, 2, 250.0, -3000.0); // 1.9m 밖, 2.85m 안
        if let Some(m) = room.monsters.as_mut().unwrap().monster_mut(far) { m.hp = 1000.0; m.max_hp = 1000.0; }
        place(&mut room, 2, 3000.0, 3000.0);
        assert!(cast(&mut room, 8, 0.0, now).is_some());
        let mut attack = make::<CAttack>();
        attack.kind = AttackKind::Slash.raw();
        attack.yaw = 0.0;
        room.attack(1, &attack);
        tick_monsters(&mut room, crate::clock::server_time_ms() + 400);
        assert!((1000.0 - hp(&room, far) - SLASH_DAMAGE * 1.4).abs() < 0.1, "arcane_slash_reaches_and_hits_1_4x: {}", hp(&room, far));
    }

    #[test]
    fn giant_raises_max_hp_reduces_damage_taunts_and_expires() {
        let (mut room, now) = pvp_room(&[12]);
        // 캠프 몬스터 하나를 8m 안에 둔다
        let spot = asc_game::field::CampSpot { x: 300.0, y: -3000.0, radius: 200.0, kinds: vec![0] };
        room.monsters.as_mut().unwrap().set_camps(&[spot], now);
        room.members[0].hp = 90.0;
        assert!(cast(&mut room, 12, 0.0, now).is_some(), "giant_accepted");
        assert_eq!(room.members[0].hp, 120.0, "gain_30");
        assert_eq!(room.max_hp_of(0, now + 10), 130.0, "max_130");
        assert!(room.monsters.as_ref().unwrap().monsters().iter().any(|m| m.aggro == Some(1)), "taunted_camp");
        assert!((room.taken_scale(0, now + 10) - 0.7).abs() < 1e-4, "taken_70");
        room.update_buffs(now + 15_100);
        assert_eq!(room.members[0].hp, 100.0, "back_to_100_after_15s");
    }

    // ---- 플레이어 상태이상(v12): 경직·속박·둔화·밀쳐내기 ----

    fn cast_by(room: &mut Room, id: u32, number: u8, yaw: f32, now: u32) -> bool {
        let index = room.find(id).unwrap();
        if !room.members[index].loadout.slots.iter().flatten().any(|s| s.number == number) {
            let free = room.members[index].loadout.slots.iter().position(|s| s.is_none()).unwrap();
            room.members[index].loadout.slots[free] = Some(asc_game::loadout::LearnedSkill { number, rank: 1, awakened: false });
        }
        let mut packet = make::<CSkillCast>();
        packet.skill_number = number;
        packet.yaw = yaw;
        let before = room.members[index].skill_action_until_ms;
        room.skill_cast(id, &packet, now);
        room.members[index].skill_action_until_ms != before
    }

    fn run_input(x: f32, y: f32, dodge: bool) -> InputCommand {
        InputCommand { move_x: x, move_y: y, flags: if dodge { asc_movement::INPUT_DODGE } else { 0 }, dodge_x: 1.0, dodge_y: 0.0 }
    }

    #[test]
    fn smash_stuns_enemy_player_blocks_actions_and_interrupts_casting() {
        let (mut room, now) = pvp_room(&[1]);
        let enemy = room.find(2).unwrap();
        assert!(cast_by(&mut room, 2, 3, 180.0, now), "enemy_starts_quake"); // 1초 준비
        assert!(cast(&mut room, 1, 0.0, now).is_some()); // 강타 0.55초
        room.update_combat(now + 900);
        assert_eq!(room.members[enemy].stun_until_ms, now + 550 + 500, "stun_500ms_from_hit");
        assert!(room.stunned(enemy, now + 700) && !room.can_dodge(enemy, now + 700), "stunned_no_dodge");
        let limited = status::limit_input(&room.members[enemy], &run_input(1.0, 0.0, true), now + 700);
        assert!(limited.move_x == 0.0 && limited.flags & asc_movement::INPUT_DODGE == 0, "stun_blocks_move_and_dodge");
        assert!(!cast_by(&mut room, 2, 4, 180.0, now + 700), "stun_blocks_skill");
        room.update_combat(now + 1600);
        assert_eq!(player_hp(&room, 1), 100.0, "stun_interrupts_enemy_quake");
        assert!(!room.stunned(enemy, now + 1100), "stun_ends");
        let free = status::limit_input(&room.members[enemy], &run_input(1.0, 0.0, false), now + 1100);
        assert_eq!({ free.move_x }, 1.0, "moves_after_stun");
    }

    #[test]
    fn spin_super_armor_ignores_stun() {
        let (mut room, now) = pvp_room(&[1]);
        let enemy = room.find(2).unwrap();
        assert!(cast_by(&mut room, 2, 2, 180.0, now), "enemy_spins");
        cast(&mut room, 1, 0.0, now);
        room.update_combat(now + 900);
        assert!(player_hp(&room, 2) < 100.0 && room.members[enemy].stun_until_ms == 0, "hit_but_not_stunned");
    }

    #[test]
    fn ice_slows_bind_roots_and_giant_arrow_knocks_back() {
        // 얼음 화살: 이동 입력 0.55배, 2.5초
        let (mut room, now) = pvp_room(&[19]);
        place(&mut room, 2, 400.0, -3000.0);
        let enemy = room.find(2).unwrap();
        cast(&mut room, 19, 0.0, now);
        fly(&mut room, now, now + 400);
        room.update_combat(now + 500);
        let m = &room.members[enemy];
        assert!((m.slow_factor - 0.55).abs() < 1e-4 && m.slow_until_ms > now + 2400, "ice_slow_055: {} {}", m.slow_factor, m.slow_until_ms);
        let slowed = status::limit_input(m, &run_input(0.0, -1.0, false), now + 600);
        assert!(({ slowed.move_y } + 0.55).abs() < 1e-4, "slow_limits_input");
        assert!(room.can_dodge(enemy, now + 600), "slow_allows_dodge");
        // 속박 화살: 이동·회피만 막는다(스킬은 된다)
        let (mut room, now) = pvp_room(&[23]);
        place(&mut room, 2, 400.0, -3000.0);
        let enemy = room.find(2).unwrap();
        cast(&mut room, 23, 0.0, now);
        fly(&mut room, now, now + 400);
        room.update_combat(now + 500);
        assert!(room.members[enemy].root_until_ms > now + 1700 && !room.stunned(enemy, now + 600) && !room.can_dodge(enemy, now + 600), "bind_roots_1_8s");
        assert!(cast_by(&mut room, 2, 4, 180.0, now + 600), "rooted_can_cast");
        // 거대 화살: 1.6m 밀쳐냄, 거대화 중이면 면역
        for giant in [false, true] {
            let (mut room, now) = pvp_room(&[15]);
            place(&mut room, 2, 400.0, -3000.0);
            let enemy = room.find(2).unwrap();
            room.members[enemy].hp = 1000.0; // 한 방에 쓰러지지 않게
            if giant {
                room.members[enemy].giant_until_ms = now + 20_000;
            }
            cast(&mut room, 15, 0.0, now);
            fly(&mut room, now, now + 800);
            room.update_combat(now + 1500);
            let x = room.members[enemy].position.x;
            if giant {
                assert_eq!(x, 400.0, "giant_immune_to_knockback");
            } else {
                assert!((x - 560.0).abs() < 25.0, "knockback_160: {x}");
                assert_eq!({ room.members[enemy].sim.x }, x, "sim_moved_with_position");
            }
        }
    }

    fn choose_trait(room: &mut Room, id: u32, kind: u8) -> u8 {
        let mut packet = make::<CTraitSelect>();
        packet.trait_kind = kind;
        room.trait_select(id, &packet);
        member(room, id).trait_kind
    }

    #[test]
    fn trait_choice_locks_after_start_and_death_halves_stacks() {
        let mut room = match_room();
        let mut receiver = join(&mut room, 1, 1);
        join(&mut room, 2, 2);
        let (monster, human) = (TraitKind::MonsterSlayer.raw(), TraitKind::HumanSlayer.raw());
        assert_eq!(choose_trait(&mut room, 1, monster), monster, "pick_before_start");
        assert_eq!(choose_trait(&mut room, 1, human), human, "change_before_start");
        assert_eq!(choose_trait(&mut room, 1, 9), human, "unknown_trait_rejected");
        let progress = received::<SPlayerProgress>(&mut receiver);
        let last = progress.last().unwrap().0;
        assert_eq!(({ last.reason }, { last.trait_kind }), (ProgressReason::Trait.raw(), human), "result_broadcast");
        room.members[0].trait_stacks = 4;
        let now = start(&mut room, 1000);
        assert_eq!(member(&room, 1).trait_stacks, 0, "new_match_clears_stacks");
        assert_eq!(member(&room, 1).trait_kind, human, "new_match_keeps_choice");
        assert_eq!(choose_trait(&mut room, 1, monster), human, "locked_after_start");
        assert_eq!(choose_trait(&mut room, 2, monster), monster, "first_pick_after_start");
        assert_eq!(choose_trait(&mut room, 2, human), monster, "only_once_after_start");
        room.members[0].trait_stacks = 7;
        kill(&mut room, 1, now + 10);
        assert_eq!(member(&room, 1).trait_stacks, 3, "death_keeps_half_rounded_down");
    }

    #[test]
    fn monster_slayer_stacks_on_kills_and_scales_all_monster_damage() {
        let (mut room, now) = skill_room(&[1]);
        choose_trait(&mut room, 1, TraitKind::MonsterSlayer.raw());
        room.members[0].trait_stacks = 48;
        room.sync_trait_scale(0);
        let hit = |room: &mut Room, id: u16, damage: f32| {
            let mut events = MonsterEvents::default();
            room.monsters.as_mut().unwrap().damage(id, 1, damage, 1.0, 0.0, now, &mut events);
            room.apply_monster_events(&events, now);
        };
        for _ in 0..3 {
            let weak = spawn(&mut room, 0, 2000.0, -3000.0);
            hit(&mut room, weak, 10_000.0);
        }
        assert_eq!(member(&room, 1).trait_stacks, 50, "kills_stack_up_to_max");
        // 스킬 피해도 같은 배율(+50%)
        let front = spawn(&mut room, 2, 150.0, -3000.0);
        if let Some(m) = room.monsters.as_mut().unwrap().monster_mut(front) { m.hp = 1000.0; m.max_hp = 1000.0; }
        cast(&mut room, 1, 0.0, now);
        tick_monsters(&mut room, now + 600);
        assert!((1000.0 - hp(&room, front) - 63.0 * 1.5).abs() < 0.1, "smash_with_50_stacks: {}", hp(&room, front));
        // 다른 특성은 쌓이지 않는다
        choose_trait(&mut room, 1, TraitKind::HumanSlayer.raw());
        let weak = spawn(&mut room, 0, 2000.0, -3000.0);
        hit(&mut room, weak, 10_000.0);
        assert_eq!(member(&room, 1).trait_stacks, 0, "human_slayer_ignores_monster_kills");
    }

    #[test]
    fn human_slayer_stacks_on_player_kills_and_scales_player_damage() {
        let (mut room, now) = pvp_room(&[4]);
        choose_trait(&mut room, 1, TraitKind::HumanSlayer.raw());
        choose_trait(&mut room, 2, TraitKind::HumanSlayer.raw());
        room.members[0].trait_stacks = 5;
        room.members[1].trait_stacks = 3;
        cast(&mut room, 4, 0.0, now);
        room.update_combat(now + 1000);
        let per = skills_damage(4);
        assert!((100.0 - player_hp(&room, 2) - per * 2.0 * 1.1 * ARMOR5).abs() < 0.1, "plus_10_percent: {}", player_hp(&room, 2));
        room.members[1].hp = 1.0;
        room.members[0].skill_action_until_ms = 0;
        assert!(cast(&mut room, 4, 0.0, now + 3000).is_some(), "second_cast");
        room.update_combat(now + 4000);
        assert!(member(&room, 2).dead, "victim_dead");
        assert_eq!(member(&room, 1).trait_stacks, 6, "kill_adds_stack");
        assert_eq!(member(&room, 2).trait_stacks, 1, "victim_loses_half");
    }
}
