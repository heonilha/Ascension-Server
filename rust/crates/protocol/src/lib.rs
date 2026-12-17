//! 패킷 정의. 원본은 `protocol/AscensionProtocol.h`(언리얼 클라이언트가 복사해 쓰는 C++ 헤더)이고,
//! 이 파일은 같은 바이트 배치를 Rust로 옮긴 것이다.
//!
//! 규칙
//! - 헤더를 바꾸면 이 파일도 같이 바꾸고 `VERSION`을 올린다.
//! - 모든 구조체는 `#[repr(C, packed)]`이고 크기를 컴파일 시간에 헤더의 `static_assert`와 같은 값으로 확인한다.
//! - 열거형 필드는 받은 값이 범위 밖일 수 있으므로 정수로 두고, `PacketId::from_raw`처럼 변환해서 쓴다.
//! - 바이트 순서는 리틀 엔디언이다.

use bytemuck::{Pod, Zeroable};

#[cfg(not(target_endian = "little"))]
compile_error!("프로토콜은 리틀 엔디언 전용이다.");

pub const VERSION: u16 = 30;
/// v21 정령 구체·거미줄 속도(cm/s). C++ `kMonsterBoltSpeed`와 같다
pub const MONSTER_BOLT_SPEED: f32 = 1100.0;
pub const MAX_PACKET_SIZE: u16 = 4096;
/// UTF-8, 널 문자 포함
pub const NAME_LENGTH: usize = 32;
/// 연습 방 최대 인원
pub const MAX_PRACTICE_PLAYERS: u8 = 3;
/// 매치 하나의 최대 팀 수(팀 번호 1~4)
pub const MAX_TEAMS: u8 = 4;
/// 팀 하나의 최대 인원
pub const MAX_TEAM_PLAYERS: u8 = 3;
/// 매치 최대 인원(12)
pub const MAX_MATCH_PLAYERS: u8 = MAX_TEAMS * MAX_TEAM_PLAYERS;
/// 연습 방의 최대 몬스터 수(무작위 증원 상한)
pub const MAX_MONSTERS: u8 = 48;
/// 매치(500m 필드 캠프)의 최대 몬스터 수
pub const MAX_MATCH_MONSTERS: u8 = 240;
/// v22: 몬스터 위치(MonsterEntry x, y)는 이 단위(cm)의 i16이다. ±1310m라 2km 필드와 균열 전투장이 들어간다.
pub const MONSTER_POS_UNIT: f32 = 4.0;
pub const DEFAULT_PORT: u16 = 7777;
/// 서버 틱 20Hz. `SMoveBatch::server_tick` × 이 값 = 서버 시간
pub const SERVER_TICK_MS: u32 = 50;
pub const MAX_INPUTS_PER_PACKET: u8 = 16;
/// 배울 수 있는 스킬 수(검·활 합쳐서)
pub const SKILL_SLOTS: usize = 4;
/// 배우기 1 + 강화 2
pub const SKILL_MAX_RANK: u8 = 3;
/// 스킬 번호 1~24 = 무기 × 12 + 스탯 × 3 + 티어 + 1
pub const SKILL_COUNT: u8 = 24;
/// 시작 스탯(힘·민첩·지능·체력 모두)
pub const START_STAT: u16 = 5;

/// 정수로 오가는 열거형. `from_raw`는 모르는 값이면 `None`.
macro_rules! wire_enum {
    ($(#[$m:meta])* $name:ident : $repr:ident { $($(#[$vm:meta])* $variant:ident = $value:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr($repr)]
        pub enum $name { $($(#[$vm])* $variant = $value),* }

        impl $name {
            pub const fn from_raw(raw: $repr) -> Option<Self> {
                match raw {
                    $($value => Some(Self::$variant),)*
                    _ => None,
                }
            }

            pub const fn raw(self) -> $repr {
                self as $repr
            }
        }
    };
}

wire_enum! {
    PacketId: u16 {
        CLogin = 1,
        SLogin = 2,
        CEnterRoom = 3,
        SEnterRoom = 4,
        SPlayerJoined = 5,
        SPlayerLeft = 6,
        // 7(C_Move), 9(S_Correction)는 v3에서 없어졌다
        SMoveBatch = 8,
        CPing = 10,
        SPong = 11,
        CDodge = 12,
        CAttack = 13,
        SAttackStart = 14,
        SHitResult = 15,
        CInput = 16,
        SMoveAck = 17,
        SAttackCancel = 18,
        SMonsterBatch = 19,
        SMonsterHit = 20,
        SWaveSpawn = 21,
        SWaveEnd = 22,
        CRespawn = 23,
        SRespawn = 24,
        SMatchState = 25,
        SPlayerDied = 26,
        SPlayerProgress = 27,
        STeleport = 28,
        SRiftState = 29,
        CSkillCommand = 30,
        CStatCommand = 31,
        SLoadout = 32,
        CInteract = 33,
        SGoblinState = 34,
        CSkillCast = 35,
        SSkillCast = 36,
        SPlayerStatus = 37,
        CTraitSelect = 38,
        SDownedState = 39,
        CRevive = 40,
        CMeditate = 41,
        SMeditate = 42,
        CSetHero = 43,
        SPlayerHero = 44,
    }
}

wire_enum! {
    /// 기절 단계(`SDownedState`, v15)
    DownedPhase: u8 {
        Up = 0,
        Downed = 1,
        Reviving = 2,
    }
}

wire_enum! {
    /// 특성(패시브, v13). 처치하면 스택이 쌓이고 죽으면 절반을 잃는다
    TraitKind: u8 {
        None = 0,
        /// 몬스터 처치마다 몬스터에게 주는 피해 +1%(최대 50)
        MonsterSlayer = 1,
        /// 플레이어 처치마다 플레이어에게 주는 피해 +2%(최대 10)
        HumanSlayer = 2,
    }
}

wire_enum! {
    /// 플레이어 상태이상(`SPlayerStatus`, v12)
    StatusKind: u8 {
        /// 이동·회피·공격·스킬 불가
        Stun = 1,
        /// 이동·회피 불가
        Root = 2,
        /// 이동 입력 길이를 factor 이하로
        Slow = 3,
        /// 서버가 위치를 x, y로 옮겼다
        Knockback = 4,
    }
}

wire_enum! {
    /// 방 종류. 같은 teamCode라도 모드가 다르면 다른 방이다.
    RoomMode: u8 {
        /// 개발 시험용 연습 방(최대 3명, 같은 편). 게임 기획에는 없다. 회피·몬스터 판정 시험에 쓴다
        Practice = 0,
        /// 배틀로얄 한 판(최대 4팀 × 3명). 몬스터 사냥 + 팀 간 전투 + 라운드·자기장
        Match = 1,
    }
}

wire_enum! {
    AttackKind: u8 {
        /// 서버가 내는 범위 공격(연습 방 내려찍기 시험 패턴)
        Slam = 1,
        /// 플레이어 근접 공격(매치: 다른 팀 플레이어를 친다)
        Slash = 2,
        /// 몬스터 부채꼴 베기
        MonsterArc = 3,
        /// 폭주 망령 돌진
        MonsterCharge = 4,
        /// 플레이어 일반 검기. 몬스터를 친다
        Wave = 5,
        /// 플레이어 충전 검기. charge 0~1
        HeavyWave = 6,
        /// v16 활 기본 공격. charge = 당긴 정도 0~1. 알릴 때 radius = 속도, half_angle = 사거리
        Arrow = 7,
        /// v21 골렘 정예 내려찍기: center를 중심으로 radius 원(바닥 예고)
        MonsterSlam = 8,
        /// v21 정령 구체: hitServerMs에 center(목표 지점)에 닿는다. 몬스터 자리에서 MONSTER_BOLT_SPEED로 날아간다
        MonsterBolt = 9,
        /// v21 정예 독거미 거미줄(MonsterBolt와 같고 맞으면 둔화)
        MonsterWeb = 10,
        /// v21 독거미 독 장판: hitServerMs에 center에 떨어져 half_angle초 동안 남는다(장판 피해도 이 종류)
        MonsterPool = 11,
        /// v21 야수 우두머리 포효(피해 없음): radius 안 무리의 공격이 빨라진다
        MonsterHowl = 12,
        /// v21 정예 정령 순간이동: center = 새 자리(피해 없음)
        MonsterBlink = 13,
        /// v26 ToR 대검 행동(--tor-skills 1). C_Attack.charge = TorAction 번호. 알릴 때 monster_id = 번호 + 1
        TorSkill = 14,
    }
}

/// v26 ToR 최대 체력(데모 HpMax)
pub const TOR_MAX_HP: f32 = 2100.0;
/// v26 ToR 공격력(데모 30 + 4 × (레벨 11 - 1))
pub const TOR_ATTACK: f32 = 70.0;
/// v27 영웅(`CEnterRoom.hero`, `PlayerInfo.hero`): 0 대검 공격수, 1 활 사수
pub const HERO_GREATSWORD: u8 = 0;
pub const HERO_BOW: u8 = 1;

wire_enum! {
    HitResult: u8 {
        Hit = 0,
        /// 회피 무적 구간 안에서 맞음 → 정확한 회피
        Dodged = 1,
        /// 회복(치유의 비): damage = 회복량, hp_after = 새 체력
        Healed = 2,
        /// v29 ToR: 대검 패링으로 막음(피해 0, 공격자 경직)
        Parried = 3,
    }
}

wire_enum! {
    /// 클라이언트 애니메이션 상태. 판정에는 쓰지 않고 원격 플레이어 연출에만 쓴다.
    MoveState: u8 {
        Idle = 0,
        Run = 1,
        Attack = 2,
        Heavy = 3,
        Dodge = 4,
        Dead = 5,
        /// 서버만 쓴다: 풀숲에 숨어 받는 사람에게 보이지 않는다(위치 값은 의미 없음)
        Hidden = 6,
    }
}

wire_enum! {
    LoginResult: u8 {
        Ok = 0,
        VersionMismatch = 1,
        AlreadyLoggedIn = 2,
    }
}

wire_enum! {
    EnterResult: u8 {
        Ok = 0,
        RoomFull = 1,
        NotLoggedIn = 2,
        AlreadyInRoom = 3,
        InvalidMode = 4,
        /// 매치: 그 팀이 이미 3명
        TeamFull = 5,
        /// 매치: 팀 번호가 1~4가 아님
        InvalidTeam = 6,
    }
}

wire_enum! {
    /// 매치 진행 단계. `SMatchState`로 알린다.
    MatchPhase: u8 {
        /// 팀이 모자라 시작 대기
        Waiting = 0,
        /// 시작까지 카운트다운
        Countdown = 1,
        /// 라운드 진행(자기장 고정, 4라운드는 계속 축소)
        Round = 2,
        /// 라운드 사이 자기장 축소
        Shrink = 3,
        /// 최후의 1팀 결정. 잠시 뒤 Waiting으로 돌아간다
        Ended = 4,
    }
}

wire_enum! {
    /// 경험치를 얻은 이유
    ProgressReason: u8 {
        /// 입장·초기화 때 현재 값 알림
        None = 0,
        Monster = 1,
        Player = 2,
        /// 균열 승리·보스 처치 보상
        Rift = 3,
        /// 황금 고블린 처치 보상(골드)
        Goblin = 4,
        /// 죽어서 특성 스택 절반을 잃었다(v13)
        Death = 5,
        /// 특성 고르기 결과(v13)
        Trait = 6,
    }
}

wire_enum! {
    /// 황금 고블린 단계. `SGoblinState`로 알린다.
    GoblinPhase: u8 {
        None = 0,
        /// 발자국이 보이고 고블린이 필드에 있다
        Active = 1,
        Caught = 2,
        /// 3분 동안 못 잡아 사라졌다
        Escaped = 3,
    }
}

wire_enum! {
    /// 균열 단계. `SRiftState`로 알린다.
    RiftPhase: u8 {
        /// 아직 안 열렸거나 끝났다
        Closed = 0,
        /// 입구 2개가 열려 있다(아무도 안 들어감)
        Open = 1,
        /// 한 팀이 들어가 상대를 기다린다
        Waiting = 2,
        /// 두 팀 대결
        Pvp = 3,
        /// 한 팀 보스전
        Boss = 4,
        /// 결과 표시
        Finished = 5,
    }
}

wire_enum! {
    TeleportReason: u8 {
        RiftEnter = 1,
        RiftExit = 2,
        /// 돌진 스킬(그림자 이동·벽력일섬)
        SkillDash = 3,
    }
}

wire_enum! {
    /// 스킬 사용 결과(`SSkillCast`)
    SkillCastResult: u8 {
        Ok = 0,
        NotLearned = 1,
        Cooldown = 2,
        NoMana = 3,
        Busy = 4,
        Dead = 5,
        Unsupported = 6,
    }
}

wire_enum! {
    /// 스킬 명령(`CSkillCommand`)
    SkillAction: u8 {
        Learn = 1,
        Upgrade = 2,
        Awaken = 3,
        Remove = 4,
        Reset = 5,
    }
}

wire_enum! {
    /// 스킬·스탯 명령의 결과(`SLoadout`)
    LoadoutResult: u8 {
        Ok = 0,
        NoPoints = 1,
        SlotsFull = 2,
        /// 스탯·레벨 조건 부족
        Locked = 3,
        NotLearned = 4,
        MaxRank = 5,
        InCombat = 6,
        Invalid = 7,
        AlreadyLearned = 8,
        /// 매치가 끝났거나 죽어 있다
        NotNow = 9,
    }
}

wire_enum! {
    /// 사망 원인
    DeathCause: u8 {
        Player = 0,
        Monster = 1,
        /// 자기장
        Zone = 2,
    }
}

wire_enum! {
    MonsterState: u8 {
        /// 노릴 플레이어가 없다
        Idle = 0,
        /// 추적
        Chase = 1,
        /// 공격 예고(제자리)
        Tell = 2,
        /// 폭주 망령 돌진
        Dash = 3,
        /// 공격 뒤 빈틈
        Recover = 4,
        /// 피격 경직(넉백 중)
        Stagger = 5,
        /// v21 땅속 매복(독거미): 보이지 않고 맞지 않는다
        Burrowed = 6,
    }
}

/// 고정 배치 구조체. 대괄호 안은 헤더의 `static_assert(sizeof(...) == N)`과 같은 값이다.
macro_rules! wire_struct {
    ($(#[$m:meta])* $name:ident [$size:expr] { $($(#[$fm:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
        #[repr(C, packed)]
        pub struct $name { $($(#[$fm])* pub $field: $ty),* }

        const _: () = assert!(core::mem::size_of::<$name>() == $size);
    };
}

/// `PacketHeader`로 시작하는 패킷. `make::<T>()`로 헤더가 채워진 빈 패킷을 만든다.
pub trait Packet: Pod {
    const ID: PacketId;
}

macro_rules! packet {
    ($(#[$m:meta])* $name:ident [$size:expr] { $($body:tt)* }) => {
        wire_struct! { $(#[$m])* $name [$size] { header: PacketHeader, $($body)* } }

        impl Packet for $name {
            const ID: PacketId = PacketId::$name;
        }
    };
}

wire_struct! {
    /// 모든 패킷의 머리. `size`는 헤더를 포함한 전체 바이트 수다.
    PacketHeader [4] {
        size: u16,
        /// `PacketId` 값
        id: u16,
    }
}

wire_struct! {
    /// 언리얼 좌표계(cm)
    Vec3 [12] { x: f32, y: f32, z: f32 }
}

wire_struct! {
    PlayerInfo [54] {
        player_id: u32,
        name: [u8; NAME_LENGTH],
        position: Vec3,
        yaw: f32,
        /// 매치 팀 번호 1~4. 연습 방은 0
        team: u8,
        /// v27 `Hero` 값
        hero: u8,
    }
}

wire_struct! {
    MoveEntry [33] {
        player_id: u32,
        position: Vec3,
        velocity: Vec3,
        yaw: f32,
        /// `MoveState` 값
        state: u8,
    }
}

wire_struct! {
    /// 방 모드별 전투 판정 규칙. 서버가 정해 `SEnterRoom`으로 알려 준다.
    ModeRules [8] {
        /// 회피 시작부터 무적 시간
        iframe_ms: u16,
        /// 회피 입력 시각을 도착 시각보다 최대 이만큼 과거로 인정한다
        rewind_cap_ms: u16,
        /// 회피 재사용 대기
        dodge_cooldown_ms: u16,
        /// 플레이어 공격 입력 → 서버 명중 시각까지(PvP)
        attack_windup_ms: u16,
    }
}

wire_struct! {
    InputCommand [17] {
        /// 월드 좌표 이동 방향(길이 1 이하)
        move_x: f32,
        move_y: f32,
        /// `asc_movement::INPUT_DODGE`, `INPUT_JUMP`(v20)
        flags: u8,
        dodge_x: f32,
        dodge_y: f32,
    }
}

wire_struct! {
    /// 이동 계산 상태(`AscensionMovement.h`의 `move::State`와 같은 내용)
    MoveSimState [36] {
        x: f32,
        y: f32,
        vx: f32,
        vy: f32,
        /// 0 = 회피 아님, 1~39 = 다음에 진행할 회피 틱
        dodge_tick: u16,
        /// 다음 회피까지 남은 틱
        cooldown: u16,
        dodge_x: f32,
        dodge_y: f32,
        /// v20 고지대: 발 높이(바닥 0, cm)
        z: f32,
        /// v20 고지대: 수직 속도(cm/s)
        vz: f32,
    }
}

wire_struct! {
    /// 위치는 cm 정수, 방향은 360도를 256단계로 줄여 보낸다.
    MonsterEntry [11] {
        id: u16,
        /// 0 망령 검병, 1 폭주 망령, 2 망령 지휘관, 3 황금 고블린
        kind: u8,
        /// `MonsterState` 값
        state: u8,
        x: i16,
        y: i16,
        /// 도 = yaw × 360 / 256
        yaw: u8,
        hp: u16,
    }
}

// ---- 접속 ----
packet! {
    CLogin [38] {
        version: u16,
        name: [u8; NAME_LENGTH],
    }
}

packet! {
    SLogin [11] {
        /// `LoginResult` 값
        result: u8,
        player_id: u32,
        server_version: u16,
    }
}

// ---- 방 ----
packet! {
    /// 같은 모드·teamCode를 보낸 플레이어끼리 같은 방에 들어간다. 매치에서 teamCode는 "판 번호"이고,
    /// 소속 팀은 `team`(1~4)으로 고른다. 같은 팀끼리는 서로 공격이 맞지 않는다.
    CEnterRoom [11] {
        team_code: u32,
        /// `RoomMode` 값
        mode: u8,
        /// 매치: 1~4. 연습 방은 무시
        team: u8,
        /// v27 `Hero` 값(ToR). 그 밖의 모드는 무시
        hero: u8,
    }
}

packet! {
    /// 뒤에 `PlayerInfo[count]`가 붙는다: 이미 방에 있던 다른 플레이어들.
    SEnterRoom [42] {
        /// `EnterResult` 값
        result: u8,
        team_code: u32,
        /// `RoomMode` 값
        mode: u8,
        floor: u16,
        spawn_position: Vec3,
        spawn_yaw: f32,
        capacity: u8,
        rules: ModeRules,
        /// 시계 맞추기 첫 추정값
        server_time_ms: u32,
        count: u8,
    }
}

packet! {
    SPlayerJoined [58] { player: PlayerInfo }
}

packet! {
    SPlayerLeft [8] { player_id: u32 }
}

// ---- 이동 (v3: 서버 권한) ----
packet! {
    /// 뒤에 `InputCommand[count]`가 붙는다. 번호는 `first_sequence`부터 1씩 늘어난다.
    CInput [14] {
        first_sequence: u32,
        /// 바라보는 방향(연출용)
        yaw: f32,
        /// `MoveState` 값(연출용)
        state: u8,
        count: u8,
    }
}

packet! {
    /// 서버가 `sequence`번 입력까지 처리한 결과. 입력을 보낸 본인에게만 보낸다.
    SMoveAck [44] {
        sequence: u32,
        state: MoveSimState,
    }
}

packet! {
    /// 뒤에 `MoveEntry[count]`가 붙는다. 서버 틱마다 바뀐 플레이어만 보낸다.
    SMoveBatch [9] {
        server_tick: u32,
        count: u8,
    }
}

// ---- 지연 측정 ----
packet! {
    CPing [12] {
        client_time_ms: u32,
        /// 직전에 잰 왕복 시간(0 = 아직 없음)
        last_rtt_ms: u32,
    }
}

packet! {
    SPong [12] {
        /// `CPing` 값을 그대로 돌려준다
        client_time_ms: u32,
        /// 서버 시작 후 경과 시간
        server_time_ms: u32,
    }
}

// ---- 전투 (P1: 서버 판정). 시각은 모두 서버 시계 기준이다. ----
packet! {
    CDodge [16] {
        sequence: u32,
        press_server_ms: u32,
        yaw: f32,
    }
}

packet! {
    CAttack [21] {
        sequence: u32,
        press_server_ms: u32,
        yaw: f32,
        /// `AttackKind` 값
        kind: u8,
        /// HeavyWave의 충전량 0~1
        charge: f32,
    }
}

packet! {
    /// 서버가 공격을 시작했다. 클라이언트는 `hit_server_ms`에 맞춰 예고를 재생한다.
    SAttackStart [51] {
        attack_id: u32,
        /// 0 = 서버(몬스터·시험 패턴)
        attacker_id: u32,
        /// `AttackKind` 값
        kind: u8,
        start_server_ms: u32,
        hit_server_ms: u32,
        center: Vec3,
        radius: f32,
        damage: f32,
        /// 0 = 몬스터 공격이 아님
        monster_id: u16,
        /// MonsterArc·MonsterCharge의 방향(도)
        yaw: f32,
        /// MonsterArc의 반각(도). 0이면 원
        half_angle: f32,
    }
}

packet! {
    /// 예고한 공격이 취소됐다(몬스터가 맞아서 경직됨).
    SAttackCancel [8] { attack_id: u32 }
}

// ---- 몬스터 (서버 권한) ----
packet! {
    /// 뒤에 `MonsterEntry[count]`가 붙는다. 살아 있는 몬스터 전부를 서버 틱마다 보낸다.
    SMonsterBatch [9] {
        server_tick: u32,
        count: u8,
    }
}

packet! {
    /// 몬스터가 피해를 입었다. `hp_after`가 0이면 죽었다.
    SMonsterHit [25] {
        monster_id: u16,
        attacker_id: u32,
        damage: f32,
        hp_after: u16,
        /// 맞은 순간의 몬스터 위치
        x: f32,
        y: f32,
        /// v17: 1 = 치명타
        crit: u8,
    }
}

packet! {
    /// 플레이어 검기가 나갔다(서버가 판정하는 투사체).
    SWaveSpawn [38] {
        wave_id: u32,
        owner_id: u32,
        x: f32,
        y: f32,
        yaw: f32,
        radius: f32,
        speed: f32,
        life_ms: u16,
        charge: f32,
    }
}

packet! {
    /// 검기가 수명 전에 끝났다(관통 수 소진 또는 벽).
    SWaveEnd [16] {
        wave_id: u32,
        x: f32,
        y: f32,
    }
}

// ---- 사망·부활 ----
packet! {
    CRespawn [4] {}
}

packet! {
    /// 부활: 시작 위치로 옮기고 HP를 채운다.
    SRespawn [28] {
        player_id: u32,
        position: Vec3,
        hp: f32,
        /// v14: 최대 체력
        max_hp: f32,
    }
}

// ---- 매치 진행 ----
packet! {
    /// 단계가 바뀔 때, 남은 팀 수가 바뀔 때, 입장했을 때, 그리고 2초마다 보낸다.
    /// 자기장 반지름은 [phase_start_server_ms, phase_end_server_ms] 동안 zone_radius_from → zone_radius_to로 일정하게 줄어든다.
    SMatchState [41] {
        /// `MatchPhase` 값
        phase: u8,
        /// 1~4. 시작 전 0
        round: u8,
        phase_start_server_ms: u32,
        /// 0 = 끝 시각 없음
        phase_end_server_ms: u32,
        zone_x: f32,
        zone_y: f32,
        zone_radius_from: f32,
        zone_radius_to: f32,
        /// 자기장 밖 피해: 초당 최대 체력의 이 퍼센트(0 = 피해 없음)
        zone_damage_percent: f32,
        /// 다음 축소가 끝날 반지름(라운드 중 미리 보여 준다). 축소 중이면 zone_radius_to와 같다
        zone_next_radius: f32,
        teams_alive: u8,
        /// Ended일 때 이긴 팀(0 = 없음)
        winner_team: u8,
        /// 1 = 지금 죽으면 부활한다(1~3라운드), 0 = 탈락
        respawn_allowed: u8,
    }
}

packet! {
    /// 플레이어가 죽었다. 방 전체에 보낸다.
    SPlayerDied [17] {
        player_id: u32,
        /// cause가 Player일 때 죽인 플레이어
        killer_id: u32,
        /// `DeathCause` 값
        cause: u8,
        /// 이 시각에 부활한다. 0 = 탈락
        respawn_server_ms: u32,
    }
}

packet! {
    /// 레벨·경험치·포인트. 방 전체에 보낸다(경험치를 얻었을 때, 입장했을 때 방 안 모두의 값, 매치 시작·초기화 때).
    SPlayerProgress [33] {
        player_id: u32,
        level: u8,
        /// 지금 레벨 안에서 모은 경험치
        xp: u32,
        /// 다음 레벨까지(최대 레벨이면 0)
        xp_to_next: u32,
        /// 받은 포인트 합
        skill_points: u8,
        awakening_points: u8,
        stat_points: u16,
        /// 이번에 얻은 경험치(0 = 값 알림만)
        gained_xp: u32,
        /// `ProgressReason` 값
        reason: u8,
        levels_gained: u8,
        /// 가진 골드(황금 고블린 보상). 한 판 동안 유지
        gold: u32,
        /// `TraitKind` 값(v13)
        trait_kind: u8,
        trait_stacks: u8,
    }
}

packet! {
    /// 위치만 옮긴다(HP 그대로). 균열 입장·퇴장. 방 전체에 보낸다.
    STeleport [25] {
        player_id: u32,
        position: Vec3,
        yaw: f32,
        /// `TeleportReason` 값
        reason: u8,
    }
}

packet! {
    /// 균열 상태. 바뀔 때와 2초마다 방 전체에 보낸다(매치만).
    SRiftState [75] {
        /// `RiftPhase` 값
        phase: u8,
        /// 입구를 차지한 팀(0 = 비어 있음)
        gate_team: [u8; 2],
        gate_x: [f32; 2],
        gate_y: [f32; 2],
        gate_radius: f32,
        arena_x: f32,
        arena_y: f32,
        arena_radius: f32,
        phase_start_server_ms: u32,
        phase_end_server_ms: u32,
        /// Pvp만. 0 = 자기장 없음. 이 동안 arena_radius → 0
        zone_shrink_start_server_ms: u32,
        zone_shrink_end_server_ms: u32,
        /// 이 시각 전 zone_damage_early, 뒤 zone_damage_late(초당 최대 체력 %)
        zone_late_server_ms: u32,
        zone_damage_early: f32,
        zone_damage_late: f32,
        /// Boss: 보스 몬스터 id
        boss_id: u16,
        /// Finished: 이긴 팀(0 = 없음)
        winner_team: u8,
        reward_stats: u8,
        reward_xp: u32,
    }
}

packet! {
    /// 스킬 배우기·강화·각성·지우기
    CSkillCommand [6] {
        /// `SkillAction` 값
        action: u8,
        /// 1~24
        skill_number: u8,
    }
}

packet! {
    /// 스탯 포인트 분배(되돌릴 수 없다)
    CStatCommand [6] {
        /// 0 힘, 1 민첩, 2 지능, 3 체력
        stat: u8,
        amount: u8,
    }
}

wire_struct! {
    SkillSlot [3] {
        /// 0 = 빈 칸
        skill_number: u8,
        rank: u8,
        awakened: u8,
    }
}

packet! {
    /// 본인의 스킬·스탯. 명령의 답, 입장·레벨업·균열 보상·새 판 때 본인에게만 보낸다.
    SLoadout [35] {
        player_id: u32,
        /// `LoadoutResult` 값
        result: u8,
        /// 답한 명령(SkillAction 값, 스탯은 0x10 + stat, 값 알림 0)
        action: u8,
        skill_number: u8,
        slots: [SkillSlot; 4],
        stats: [u16; 4],
        skill_points_left: u8,
        awakening_points_left: u8,
        stat_points_left: u16,
    }
}

packet! {
    /// 스킬 사용. 서버가 배운 스킬·재사용 대기·마나를 확인하고 명중 시각에 판정한다.
    CSkillCast [17] {
        /// 1~24 (Data/Skills.tsv)
        skill_number: u8,
        yaw: f32,
        press_server_ms: u32,
        /// 충전형(강궁 사격) 0~1
        charge: f32,
    }
}

packet! {
    /// 스킬 사용 결과. Ok면 방 전체, 아니면 쓴 사람에게만.
    SSkillCast [34] {
        player_id: u32,
        skill_number: u8,
        /// `SkillCastResult` 값
        result: u8,
        yaw: f32,
        x: f32,
        y: f32,
        start_server_ms: u32,
        hit_server_ms: u32,
        cooldown_end_server_ms: u32,
    }
}

packet! {
    /// 기절·살리기 상태(v15). 바뀔 때와 기절 중 0.5초마다 방 전체에 보낸다
    SDownedState [29] {
        player_id: u32,
        /// `DownedPhase` 값
        phase: u8,
        bleed_left_ms: u32,
        reviver_id: u32,
        revive_progress: f32,
        finish_left: f32,
        attacker_id: u32,
    }
}

packet! {
    /// 기절한 팀원 살리기 시작(hold 1)·취소(0) (v15)
    CRevive [9] {
        target_id: u32,
        hold: u8,
    }
}

packet! {
    /// v18: 명상 시작(1)·그만(0)
    CMeditate [5] {
        hold: u8,
    }
}

packet! {
    /// v18: 명상 상태. reason 0 시작/손을 뗌, 1 전투 중, 2 자기장 밖, 3 움직임·행동, 4 맞음, 5 체력 가득, 6 쓸 수 없는 상태
    SMeditate [10] {
        player_id: u32,
        active: u8,
        reason: u8,
    }
}

packet! {
    /// v30: 영웅 바꾸기(0 대검, 1 활). 매치 시작 전(대기·카운트다운)에만 받는다
    CSetHero [5] {
        hero: u8,
    }
}

packet! {
    /// v30: 플레이어의 현재 영웅(방 전체). 거부했을 때도 본인에게 지금 영웅을 보낸다
    SPlayerHero [9] {
        player_id: u32,
        hero: u8,
    }
}

packet! {
    /// 특성 고르기(v13). 결과는 `SPlayerProgress`(reason Trait)
    CTraitSelect [5] {
        /// `TraitKind` 값
        trait_kind: u8,
    }
}

packet! {
    /// 플레이어 상태이상(v12). 방 전체에 보낸다.
    SPlayerStatus [25] {
        target_id: u32,
        /// `StatusKind` 값
        kind: u8,
        /// 끝나는 시각(밀쳐내기는 적용 시각)
        until_server_ms: u32,
        /// 둔화: 이동 입력 길이 상한
        factor: f32,
        x: f32,
        y: f32,
    }
}

packet! {
    /// 상호작용. 발자국 2.5m 안에서 1(조사 시작)을 보내면 3초 동안 조사한다(움직이거나 맞으면 끊긴다).
    CInteract [5] { action: u8 }
}

packet! {
    /// 황금 고블린. 바뀔 때와 0.5초마다 방 안 모두에게 보낸다(받는 사람의 팀마다 흔적·조사 값이 다르다).
    SGoblinState [48] {
        /// `GoblinPhase` 값
        phase: u8,
        footprint_x: f32,
        footprint_y: f32,
        footprint_radius: f32,
        spawn_server_ms: u32,
        despawn_server_ms: u32,
        goblin_id: u16,
        /// 내 팀 흔적이 보이는 마지막 시각(0 = 흔적 없음)
        trail_until_server_ms: u32,
        /// 흔적이 있을 때만: 고블린 위치
        goblin_x: f32,
        goblin_y: f32,
        /// 내가 조사 중이면 끝나는 시각(0 = 아님)
        channel_end_server_ms: u32,
        caught_team: u8,
        reward_gold: u32,
    }
}

packet! {
    /// 공격 범위 안에 있던 플레이어 한 명의 판정 결과. attack_id 0 = 자기장 피해(1초마다).
    SHitResult [36] {
        attack_id: u32,
        target_id: u32,
        /// `HitResult` 값
        result: u8,
        damage: f32,
        hp_after: f32,
        hit_server_ms: u32,
        /// 판정에 쓴 회피 시각(0 = 없음)
        dodge_server_ms: u32,
        /// 그 회피를 도착 시각보다 얼마나 과거로 인정했는지
        rewind_ms: u16,
        /// v14: 대상의 최대 체력. 최대치만 바뀌어도 Healed(damage 0)로 보낸다
        max_hp_after: f32,
        /// v17: 1 = 치명타
        crit: u8,
    }
}

/// 헤더가 채워진 빈 패킷을 만든다. 가변 길이 패킷은 항목을 붙인 뒤 `header.size`를 다시 넣는다.
pub fn make<T: Packet>() -> T {
    let mut packet = T::zeroed();
    let header = PacketHeader { size: core::mem::size_of::<T>() as u16, id: T::ID.raw() };
    bytemuck::bytes_of_mut(&mut packet)[..core::mem::size_of::<PacketHeader>()].copy_from_slice(bytemuck::bytes_of(&header));
    packet
}

/// 바이트 앞부분을 `T`로 읽고 나머지를 돌려준다. 길이가 모자라면 `None`.
/// 패킷의 고정 부분과 뒤에 붙은 항목(`PlayerInfo`, `InputCommand` 등)을 차례로 읽는 데 쓴다.
pub fn read<T: Pod>(bytes: &[u8]) -> Option<(T, &[u8])> {
    let size = core::mem::size_of::<T>();
    if bytes.len() < size {
        return None;
    }
    let (head, tail) = bytes.split_at(size);
    Some((bytemuck::pod_read_unaligned(head), tail))
}

/// 받은 바이트 전체를 고정 길이 패킷 `T`로 읽는다. 크기가 정확히 같지 않으면 `None`.
pub fn read_exact<T: Packet>(bytes: &[u8]) -> Option<T> {
    (bytes.len() == core::mem::size_of::<T>()).then(|| bytemuck::pod_read_unaligned(bytes))
}

/// 고정 부분 뒤에 항목 배열이 붙는 패킷(`count` 필드가 있다).
pub trait Counted: Packet {
    fn set_count(&mut self, count: u8);
}

macro_rules! counted {
    ($($name:ident),*) => {
        $(impl Counted for $name {
            fn set_count(&mut self, count: u8) {
                self.count = count;
            }
        })*
    };
}
counted!(SEnterRoom, CInput, SMoveBatch, SMonsterBatch);

/// 고정 길이 패킷 하나를 보낼 바이트로 만든다.
pub fn encode<T: Packet>(packet: &T) -> Vec<u8> {
    bytemuck::bytes_of(packet).to_vec()
}

/// 고정 부분 + 항목 배열로 이뤄진 가변 길이 패킷을 보낼 바이트로 만든다. `count`와 `header.size`는 여기서 채운다.
pub fn encode_with_entries<T: Counted, E: Pod>(mut packet: T, entries: &[E]) -> Vec<u8> {
    let entry_bytes: &[u8] = bytemuck::cast_slice(entries);
    let total = core::mem::size_of::<T>() + entry_bytes.len();
    assert!(total <= MAX_PACKET_SIZE as usize && entries.len() <= u8::MAX as usize, "패킷이 너무 크다: {total}바이트, 항목 {}개", entries.len());
    packet.set_count(entries.len() as u8);
    let mut bytes = Vec::with_capacity(total);
    bytes.extend_from_slice(bytemuck::bytes_of(&packet));
    bytes.extend_from_slice(entry_bytes);
    bytes[..2].copy_from_slice(&(total as u16).to_le_bytes());
    bytes
}

/// 이름을 고정 길이 배열에 복사한다. 넘치면 글자 경계에서 자르고 항상 널 문자로 끝낸다.
pub fn copy_name(destination: &mut [u8; NAME_LENGTH], source: &str) {
    *destination = [0; NAME_LENGTH];
    let mut length = source.len().min(NAME_LENGTH - 1);
    while !source.is_char_boundary(length) {
        length -= 1;
    }
    destination[..length].copy_from_slice(&source.as_bytes()[..length]);
}

/// 고정 길이 배열에서 이름을 읽는다(첫 널 문자 앞까지). UTF-8이 아닌 바이트는 대체 문자가 된다.
pub fn name_str(name: &[u8; NAME_LENGTH]) -> std::borrow::Cow<'_, str> {
    let length = name.iter().position(|&b| b == 0).unwrap_or(NAME_LENGTH);
    String::from_utf8_lossy(&name[..length])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_fills_header() {
        let login = make::<CLogin>();
        let bytes = bytemuck::bytes_of(&login);
        assert_eq!(bytes.len(), 38);
        assert_eq!(&bytes[..4], &[38, 0, 1, 0]);
        assert!(bytes[4..].iter().all(|&b| b == 0));

        let hit = make::<SHitResult>();
        assert_eq!({ hit.header.size }, 36);
        assert_eq!(PacketId::from_raw(hit.header.id), Some(PacketId::SHitResult));
    }

    #[test]
    fn fields_sit_at_packed_offsets() {
        // 헤더 주석의 배치를 몇 개 직접 확인한다(정렬 채움이 없어야 한다).
        let mut ack = make::<SMoveAck>();
        ack.sequence = 0x0403_0201;
        ack.state.dodge_tick = 0x0605;
        let bytes = bytemuck::bytes_of(&ack);
        assert_eq!(&bytes[4..8], &[1, 2, 3, 4]);
        assert_eq!(&bytes[8 + 16..8 + 18], &[5, 6]);

        let mut attack = make::<CAttack>();
        attack.kind = AttackKind::HeavyWave.raw();
        attack.charge = 1.0;
        let bytes = bytemuck::bytes_of(&attack);
        assert_eq!(bytes[16], 6);
        assert_eq!(&bytes[17..21], &1.0f32.to_le_bytes());
    }

    #[test]
    fn read_splits_fixed_part_and_entries() {
        let mut batch = make::<SMoveBatch>();
        batch.count = 2;
        let entry = MoveEntry { player_id: 7, position: Vec3 { x: 1.0, y: 2.0, z: 3.0 }, velocity: Vec3::zeroed(), yaw: 90.0, state: MoveState::Run.raw() };
        let mut bytes = bytemuck::bytes_of(&batch).to_vec();
        bytes.extend_from_slice(bytemuck::bytes_of(&entry));
        bytes.extend_from_slice(bytemuck::bytes_of(&entry));

        let (head, tail) = read::<SMoveBatch>(&bytes).unwrap();
        assert_eq!(head.count, 2);
        let (first, tail) = read::<MoveEntry>(tail).unwrap();
        let (second, tail) = read::<MoveEntry>(tail).unwrap();
        assert_eq!(first, entry);
        assert_eq!(second, entry);
        assert!(read::<MoveEntry>(tail).is_none());
    }

    #[test]
    fn encode_with_entries_fills_count_and_size() {
        let entries = [MonsterEntry { id: 1, kind: 0, state: 1, x: -5, y: 7, yaw: 64, hp: 50 }; 3];
        let mut batch = make::<SMonsterBatch>();
        batch.server_tick = 9;
        let bytes = encode_with_entries(batch, &entries);
        assert_eq!(bytes.len(), 9 + 3 * 11);
        let (head, tail) = read::<SMonsterBatch>(&bytes).unwrap();
        assert_eq!(({ head.header.size }, head.count, { head.server_tick }), (42, 3, 9));
        assert_eq!(read::<MonsterEntry>(tail).unwrap().0, entries[0]);

        // 항목이 없어도 고정 부분은 그대로 나간다(입장 거부 응답)
        let empty = encode_with_entries(make::<SEnterRoom>(), &[] as &[PlayerInfo]);
        assert_eq!(empty.len(), 42);
        assert_eq!(&empty[..2], &[42, 0]);
    }

    #[test]
    fn read_exact_requires_exact_size() {
        let bytes = encode(&make::<CPing>());
        assert!(read_exact::<CPing>(&bytes).is_some());
        assert!(read_exact::<CPing>(&bytes[..11]).is_none());
        assert!(read_exact::<CRespawn>(&bytes).is_none());
    }

    #[test]
    fn unknown_enum_values_are_rejected() {
        assert_eq!(PacketId::from_raw(7), None);
        assert_eq!(PacketId::from_raw(45), None);
        assert_eq!(DownedPhase::from_raw(3), None);
        assert_eq!(TraitKind::from_raw(3), None);
        assert_eq!(SkillCastResult::from_raw(7), None);
        assert_eq!(StatusKind::from_raw(5), None);
        assert_eq!(StatusKind::from_raw(0), None);
        assert_eq!(GoblinPhase::from_raw(4), None);
        assert_eq!(MoveState::from_raw(7), None);
        assert_eq!(RiftPhase::from_raw(6), None);
        assert_eq!(SkillAction::from_raw(0), None);
        assert_eq!(SkillAction::from_raw(6), None);
        assert_eq!(RoomMode::from_raw(2), None);
        assert_eq!(MatchPhase::from_raw(5), None);
        assert_eq!(AttackKind::from_raw(0), None);
        assert_eq!(AttackKind::from_raw(15), None);
        assert_eq!(MonsterState::from_raw(7), None);
    }

    #[test]
    fn names_are_truncated_and_terminated() {
        let mut name = [0xffu8; NAME_LENGTH];
        copy_name(&mut name, "player1");
        assert_eq!(name_str(&name), "player1");
        assert!(name[7..].iter().all(|&b| b == 0));

        // 한글 11자 = 33바이트 → 31바이트 안에 들어가는 10자까지만
        copy_name(&mut name, "가나다라마바사아자차카");
        assert_eq!(name_str(&name), "가나다라마바사아자차");
        assert_eq!(name[NAME_LENGTH - 1], 0);
    }
}
