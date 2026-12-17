// AscensionProtocol.h
// 서버(GCC, C++26)와 언리얼 클라이언트(MSVC)가 함께 쓰는 패킷 정의.
// 두 컴파일러에서 같은 메모리 배치가 나와야 하므로 이 파일에는 C++20 기능까지만 쓴다.
//
// 규칙
// - 모든 패킷은 PacketHeader로 시작한다. size는 헤더를 포함한 전체 바이트 수다.
// - 바이트 순서는 리틀 엔디언(x64 Windows/Linux 공통)이다.
// - 가변 길이 패킷은 고정 부분 뒤에 count개의 항목이 이어 붙는다.
// - 패킷을 바꾸면 kVersion을 올린다. 버전이 다르면 서버가 로그인을 거부한다.
#pragma once

#include <cstddef>
#include <cstdint>
#include <cstring>

namespace asc::proto
{
    inline constexpr std::uint16_t kVersion = 30;
    inline constexpr std::uint16_t kMaxPacketSize = 4096;
    inline constexpr std::size_t kNameLength = 32;     // UTF-8, 널 문자 포함
    inline constexpr std::uint8_t kMaxPracticePlayers = 3; // 연습 방 최대 인원
    inline constexpr std::uint8_t kMaxTeams = 4;           // 매치 하나의 최대 팀 수(팀 번호 1~4)
    inline constexpr std::uint8_t kMaxTeamPlayers = 3;     // 팀 하나의 최대 인원
    inline constexpr std::uint8_t kMaxMatchPlayers = kMaxTeams * kMaxTeamPlayers; // 매치 최대 인원(12)
    inline constexpr std::uint8_t kMaxMonsters = 48;       // 연습 방의 최대 몬스터 수(무작위 증원 상한)
    inline constexpr std::uint8_t kMaxMatchMonsters = 240; // 매치(v24: 1km 필드)의 최대 몬스터 수
    inline constexpr std::uint16_t kDefaultPort = 7777;
    inline constexpr std::uint32_t kServerTickMs = 50; // 서버 틱 20Hz. S_MoveBatch.serverTick × 이 값 = 서버 시간
    inline constexpr std::uint8_t kSkillSlots = 4;         // 배울 수 있는 스킬 수(검·활 합쳐서)
    inline constexpr std::uint8_t kSkillMaxRank = 3;       // 배우기 1 + 강화 2
    inline constexpr std::uint8_t kSkillCount = 24;        // 스킬 번호 1~24(아래 SkillNumber)
    inline constexpr std::uint16_t kStartStat = 5;         // 시작 스탯(힘·민첩·지능·체력 모두)

    enum class PacketId : std::uint16_t
    {
        C_Login = 1,
        S_Login = 2,
        C_EnterRoom = 3,
        S_EnterRoom = 4,
        S_PlayerJoined = 5,
        S_PlayerLeft = 6,
        // 7(C_Move), 9(S_Correction)는 v3에서 입력 전송 + 서버 이동 계산으로 바뀌어 없어졌다
        S_MoveBatch = 8,
        C_Ping = 10,
        S_Pong = 11,
        C_Dodge = 12,
        C_Attack = 13,
        S_AttackStart = 14,
        S_HitResult = 15,
        C_Input = 16,
        S_MoveAck = 17,
        S_AttackCancel = 18,
        S_MonsterBatch = 19,
        S_MonsterHit = 20,
        S_WaveSpawn = 21,
        S_WaveEnd = 22,
        C_Respawn = 23,
        S_Respawn = 24,
        S_MatchState = 25,
        S_PlayerDied = 26,
        S_PlayerProgress = 27,
        S_Teleport = 28,
        S_RiftState = 29,
        C_SkillCommand = 30,
        C_StatCommand = 31,
        S_Loadout = 32,
        C_Interact = 33,     // v9: 상호작용(황금 고블린 발자국)
        S_GoblinState = 34,  // v9: 황금 고블린 상태
        C_SkillCast = 35,    // v10: 스킬 사용
        S_SkillCast = 36,    // v10: 스킬 사용 결과(방 전체)
        S_PlayerStatus = 37, // v12: 플레이어 상태이상(경직·속박·둔화·밀쳐내기)
        C_TraitSelect = 38,  // v13: 특성(패시브) 고르기
        S_DownedState = 39,  // v15: 기절·살리기 상태(방 전체)
        C_Revive = 40,       // v15: 기절한 팀원 살리기 시작·취소
        C_Meditate = 41,     // v18: 명상 시작·그만
        S_Meditate = 42,     // v18: 명상 상태(방 전체)
        C_SetHero = 43,      // v30: 대기·카운트다운 중 영웅 바꾸기
        S_PlayerHero = 44,   // v30: 플레이어 영웅(방 전체)
    };

    // v15: 기절 단계(S_DownedState)
    enum class DownedPhase : std::uint8_t
    {
        Up = 0,       // 기절 아님(살아났거나 죽었다. 죽음은 S_PlayerDied로 따로 알린다)
        Downed = 1,   // 기절: 느리게 기어감, 공격·스킬·회피 불가
        Reviving = 2, // 기절 + 팀원이 살리는 중
    };

    // v13: 특성(패시브). 한 판에 하나. 처치하면 스택이 쌓이고 죽으면 절반을 잃는다.
    enum class TraitKind : std::uint8_t
    {
        None = 0,
        MonsterSlayer = 1, // 몬스터 처치마다 몬스터에게 주는 피해 +1%(최대 50스택)
        HumanSlayer = 2,   // 플레이어 처치마다 플레이어에게 주는 피해 +2%(최대 10스택, 균열 안 처치 포함)
    };

    // v12: 플레이어 상태이상. 서버가 이동 입력을 제한하고, 클라이언트도 같은 제한으로 예측한다.
    enum class StatusKind : std::uint8_t
    {
        Stun = 1,      // 경직: 이동·회피·공격·스킬 불가
        Root = 2,      // 속박: 이동·회피 불가(공격·스킬은 가능)
        Slow = 3,      // 둔화: 이동 입력 길이를 factor 이하로
        Knockback = 4, // 밀쳐내기: 서버가 위치를 x, y로 옮겼다(벽 앞까지)
    };

    // v10: 스킬 사용 결과
    enum class SkillCastResult : std::uint8_t
    {
        Ok = 0,
        NotLearned = 1,  // 배우지 않은 스킬
        Cooldown = 2,    // 재사용 대기 중
        NoMana = 3,      // v14부터 쓰지 않음(마나 제거). 번호만 남겨 둔다
        Busy = 4,        // 다른 동작 중
        Dead = 5,        // 죽었거나 균열 밖·안 등 쓸 수 없는 상태
        Unsupported = 6, // 서버 판정이 아직 없는 스킬
    };

    // 방 종류. 같은 teamCode라도 모드가 다르면 다른 방이다.
    enum class RoomMode : std::uint8_t
    {
        Practice = 0, // 개발 시험용 연습 방(최대 3명, 같은 편). 게임 기획에는 없다. 회피·몬스터 판정 시험에 쓴다
        Match = 1,    // 배틀로얄 한 판(최대 4팀 × 3명). 몬스터 사냥 + 팀 간 전투 + 라운드·자기장
    };

    enum class AttackKind : std::uint8_t
    {
        Slam = 1,  // 서버가 내는 범위 공격(연습 방 내려찍기 시험 패턴)
        Slash = 2, // 플레이어 근접 공격(매치: 다른 팀 플레이어를 친다)
        MonsterArc = 3,    // 몬스터 부채꼴 베기(center에서 yaw 방향, 반지름 radius, 반각 halfAngle)
        MonsterCharge = 4, // 폭주 망령 돌진(center에서 yaw 방향 직선, hitServerMs에 출발)
        Wave = 5,          // 플레이어 일반 검기(C_Attack). 몬스터를 친다
        HeavyWave = 6,     // 플레이어 충전 검기(C_Attack). charge 0~1
        Arrow = 7,         // v16: 활 기본 공격(C_Attack). charge = 당긴 정도 0~1. S_AttackStart로 알릴 때 radius = 화살 속도(cm/s), halfAngle = 사거리(cm)
        MonsterSlam = 8,   // v21 골렘 정예 내려찍기: center 중심 radius 원(바닥 예고)
        MonsterBolt = 9,   // v21 정령 구체: hitServerMs에 center(목표 지점)에 닿는다. 몬스터 자리에서 kMonsterBoltSpeed로 날아간다
        MonsterWeb = 10,   // v21 정예 독거미 거미줄(MonsterBolt와 같고 맞으면 둔화)
        MonsterPool = 11,  // v21 독거미 독 장판: hitServerMs에 center에 떨어져 halfAngle초 동안 남는다(장판 피해도 이 종류)
        MonsterHowl = 12,  // v21 야수 우두머리 포효(피해 없음): radius 안 무리의 공격이 빨라진다
        MonsterBlink = 13, // v21 정예 정령 순간이동: center = 새 자리(피해 없음)
        // v26 ToR(Tower of Rivals) 대검 행동(서버 --tor-skills 1). C_Attack.charge = TorAction 번호.
        // S_AttackStart로 알릴 때 monsterId = TorAction 번호 + 1(몬스터 아님), center·radius·yaw·halfAngle = 판정 범위
        TorSkill = 14,
    };

    // v26 ToR 행동 번호(C_Attack.charge). 수치는 ToR_Mood 데모(원고 6-2·7-2)와 같다: 공격력 70(레벨 11) × 배율
    enum class TorAction : std::uint8_t
    {
        Smash = 0,     // 강타: 앞 2.8m 가장 가까운 적 하나 200%, 경직 0.5초
        Leap = 1,      // 도약 강타: 최대 7m 도약(서버가 옮김), 착지 반경 3m 150%, 경직 0.4초
        Rage = 2,      // 격노: 8초 주는 피해 +20%, 받는 피해 +10%, 공격 속도 +10%
        Quake = 3,     // 지진참: 1초 준비, 앞 8m × 폭 3m 700%, 경직 1.2초
        Spin = 4,      // 회전베기: 주변 3m 80% × 3회
        Brace = 5,     // 버티기: 2초 받는 피해 -40%, 끝날 때 주변 2.5m 100% + 3m 밀침
        WaveShot = 6,  // 검기 발사: 앞 15m 직선 첫 적 220%
        Judgment = 7,  // 심판의 검: 15m 안 가장 가까운 적 자리(없으면 앞 8m), 1.5초 뒤 반경 5m 700%
        Combo1 = 10,   // 기본 1타 100%
        Combo2 = 11,   // 기본 2타 100%
        Combo3 = 12,   // 기본 3타 150%
        Parry = 13,       // v29 대검 패링: 누른 뒤 0.3초 앞쪽 근접 공격을 막음. 알림은 놓을 때까지 든 자세(v30)
        GuardLower = 14,  // v30 방패 내림(우클릭 놓음·끊김): 판정 없이 방 전체에 알림(S_AttackStart)
        // v27 활 사수(Hero::Bow). C_Attack.charge = 번호 + 보조값 × 0.99(보조값 0~1: 조준 거리 ÷ 사거리, 강궁은 충전량)
        BowRapid = 20,    // 속사: 35m 직선 첫 적 70% × 3발(0.11초 간격)
        BowRetreat = 21,  // 후퇴 사격: 뒤로 6m(서버가 옮김) + 35m 직선 첫 적 100% × 3발
        BowScout = 22,    // 정찰 화살: 조준 지점(최대 50m) 반경 12m 150%, 맞은 적 4초 드러남
        BowGiant = 23,    // 거대 화살: 1초 준비, 앞 40m × 폭 2.9m 관통 700%, 3m 밀침
        BowCharged = 24,  // 강궁 사격: 충전량 0~1 → 130~250%, 사거리 35~45m 직선 첫 적
        BowPush = 25,     // 밀쳐내기 사격: 앞 4m 부채꼴 100% + 3m 밀침, 자신 보호막 최대 HP 12%(3초)
        BowPierce = 26,   // 꿰뚫기: 0.5초 준비, 30m 직선 첫 적 300%, 4초 받는 피해 +15%
        BowFrost = 27,    // 서리 폭풍: 조준 지점(최대 25m) 반경 6m 130% × 4회(1초 간격), 둔화 30%
        BowShot = 30,     // 기본 사격: 35m 직선 첫 적 100%(0.65초 당긴 뒤 놓을 때 보낸다)
    };

    // v27 영웅(C_EnterRoom.hero, PlayerInfo.hero). 판 중 바꿀 수 없다(원고 9장 입장 화면)
    enum class Hero : std::uint8_t
    {
        Greatsword = 0, // 대검 공격수(Greystone)
        Bow = 1,        // 활 사수(Sparrow)
    };
    inline constexpr float kTorMaxHp = 2100.f;  // v26 ToR 최대 체력(데모 HpMax)
    inline constexpr float kTorAttack = 70.f;   // v26 ToR 공격력(데모 30 + 4 × (레벨 11 - 1))
    inline constexpr float kMonsterBoltSpeed = 1100.f; // v21 정령 구체·거미줄 속도(cm/s)

    enum class HitResult : std::uint8_t
    {
        Hit = 0,
        Dodged = 1, // 회피 무적 구간 안에서 맞음 → 정확한 회피
        Healed = 2, // v11: 회복(치유의 비). damage는 회복량(음수 아님), hpAfter가 새 체력
        Parried = 3, // v29 ToR: 대검 패링(행동 13) 창 안에서 앞쪽 근접 공격을 막음. 피해 0, 공격자는 경직
    };

    // 클라이언트 애니메이션 상태. 판정에는 쓰지 않고 원격 플레이어 연출에만 쓴다.
    enum class MoveState : std::uint8_t
    {
        Idle = 0,
        Run = 1,
        Attack = 2,
        Heavy = 3,
        Dodge = 4,
        Dead = 5,
        Hidden = 6, // 서버만 쓴다: 풀숲에 숨어 받는 사람에게 보이지 않는다(위치 값은 의미 없음). 다시 보이면 보통 상태로 온다
    };

    enum class LoginResult : std::uint8_t
    {
        Ok = 0,
        VersionMismatch = 1,
        AlreadyLoggedIn = 2,
    };

    enum class EnterResult : std::uint8_t
    {
        Ok = 0,
        RoomFull = 1,
        NotLoggedIn = 2,
        AlreadyInRoom = 3,
        InvalidMode = 4,
        TeamFull = 5,    // 매치: 그 팀이 이미 3명
        InvalidTeam = 6, // 매치: 팀 번호가 1~4가 아님
    };

    // 매치 진행 단계. S_MatchState로 알린다.
    enum class MatchPhase : std::uint8_t
    {
        Waiting = 0,   // 팀이 모자라 시작 대기
        Countdown = 1, // 시작까지 카운트다운
        Round = 2,     // 라운드 진행(자기장 고정, 4라운드는 계속 축소)
        Shrink = 3,    // 라운드 사이 자기장 축소
        Ended = 4,     // 최후의 1팀 결정. 잠시 뒤 Waiting으로 돌아간다
    };

    // 경험치를 얻은 이유
    enum class ProgressReason : std::uint8_t
    {
        None = 0,    // 입장·초기화 때 현재 값 알림
        Monster = 1, // 몬스터 처치
        Player = 2,  // 플레이어 처치
        Rift = 3,    // 균열 승리·보스 처치 보상(경험치 + 스탯 포인트)
        Goblin = 4,  // 황금 고블린 처치 보상(골드, 경험치 없음)
        Death = 5,   // v13: 죽어서 특성 스택 절반을 잃었다
        Trait = 6,   // v13: 특성 고르기 결과(C_TraitSelect). 바뀌지 않았으면 거부된 것
    };

    // 황금 고블린 단계. S_GoblinState로 알린다.
    enum class GoblinPhase : std::uint8_t
    {
        None = 0,    // 아직 없음(2라운드 + 2분에 균열과 함께 나온다)
        Active = 1,  // 발자국이 보이고 고블린이 필드에 있다
        Caught = 2,  // 잡혔다(caughtTeam이 보상을 받았다)
        Escaped = 3, // 3분 동안 못 잡아 사라졌다
    };

    // 사망 원인
    enum class DeathCause : std::uint8_t
    {
        Player = 0,
        Monster = 1,
        Zone = 2, // 자기장
    };

#pragma pack(push, 1)
    // 균열(2라운드 시작 2분 뒤 열린다). 기준: 11.26 기획안 "균열"
    enum class RiftPhase : std::uint8_t
    {
        Closed = 0,   // 아직 안 열렸거나 끝났다
        Open = 1,     // 입구 2개가 열려 있다(아무도 안 들어감)
        Waiting = 2,  // 한 팀이 들어가 상대를 기다린다(phaseEnd까지 없으면 보스전)
        Pvp = 3,      // 두 팀 대결(자기장이 phase 중간부터 좁아진다)
        Boss = 4,     // 한 팀 보스전
        Finished = 5, // 결과 표시(winnerTeam). 잠시 뒤 Closed
    };

    enum class TeleportReason : std::uint8_t
    {
        RiftEnter = 1,
        RiftExit = 2,
        SkillDash = 3, // v10: 돌진 스킬(그림자 이동·벽력일섬)
    };

    // 스킬 번호 = 무기 × 12 + 스탯 × 3 + 티어 + 1 (무기 0 검·1 활, 스탯 0 힘·1 민첩·2 지능·3 체력, 티어 0 초급·1 중급·2 고급)
    enum class SkillAction : std::uint8_t
    {
        Learn = 1,   // 스킬 포인트 1. 빈 칸이 있고 해금 조건(스탯 5/15/25, 고급은 12레벨)을 채워야 한다
        Upgrade = 2, // 스킬 포인트 1. 최대 3단계
        Awaken = 3,  // 각성 포인트 1. 3단계 고급 스킬만, 스킬당 1번
        Remove = 4,  // 쓴 포인트를 모두 돌려받는다. 전투 중(최근 5초 안에 주고받은 피해) 불가(시험 서버 --free-respec 1이면 가능)
        Reset = 5,   // v25 시험용 다시 찍기: 스킬을 모두 지우고 스탯을 처음(5)으로 되돌려 모든 포인트를 돌려받는다(skillNumber 0).
                     // 서버 --free-respec 1(기본)일 때만, 아니면 NotNow
    };

    enum class LoadoutResult : std::uint8_t
    {
        Ok = 0,
        NoPoints = 1,
        SlotsFull = 2,
        Locked = 3,        // 스탯·레벨 조건 부족
        NotLearned = 4,
        MaxRank = 5,
        InCombat = 6,
        Invalid = 7,
        AlreadyLearned = 8,
        NotNow = 9,        // 매치가 끝났거나 죽어 있다
    };

    struct PacketHeader
    {
        std::uint16_t size;
        PacketId id;
    };

    struct Vec3
    {
        float x, y, z; // 언리얼 좌표계(cm)
    };

    struct PlayerInfo
    {
        std::uint32_t playerId;
        char name[kNameLength];
        Vec3 position;
        float yaw;
        std::uint8_t team; // 매치 팀 번호 1~4. 연습 방은 0
        Hero hero;         // v27
    };

    struct MoveEntry
    {
        std::uint32_t playerId;
        Vec3 position;
        Vec3 velocity;
        float yaw;
        MoveState state;
    };

    // ---- 접속 ----
    struct C_Login
    {
        PacketHeader header;
        std::uint16_t version;
        char name[kNameLength];
    };

    struct S_Login
    {
        PacketHeader header;
        LoginResult result;
        std::uint32_t playerId;
        std::uint16_t serverVersion;
    };

    // 방 모드별 전투 판정 규칙. 서버가 정해 S_EnterRoom으로 알려 준다.
    struct ModeRules
    {
        std::uint16_t iframeMs;        // 회피 시작부터 무적 시간
        std::uint16_t rewindCapMs;     // 회피 입력 시각을 도착 시각보다 최대 이만큼 과거로 인정한다
        std::uint16_t dodgeCooldownMs; // 회피 재사용 대기
        std::uint16_t attackWindupMs;  // 플레이어 공격 입력 → 서버 명중 시각까지(PvP)
    };

    // ---- 방 ----
    // 같은 모드·teamCode를 보낸 플레이어끼리 같은 방에 들어간다. 매치에서 teamCode는 "판 번호"이고,
    // 소속 팀은 team(1~4)으로 고른다. 같은 팀끼리는 서로 공격이 맞지 않는다.
    struct C_EnterRoom
    {
        PacketHeader header;
        std::uint32_t teamCode;
        RoomMode mode;
        std::uint8_t team; // 매치: 1~4. 연습 방은 무시
        Hero hero;         // v27 영웅(ToR). 그 밖의 모드는 무시
    };

    // 뒤에 PlayerInfo[count]가 붙는다: 이미 방에 있던 다른 플레이어들.
    struct S_EnterRoom
    {
        PacketHeader header;
        EnterResult result;
        std::uint32_t teamCode;
        RoomMode mode;
        std::uint16_t floor;
        Vec3 spawnPosition;
        float spawnYaw;
        std::uint8_t capacity;
        ModeRules rules;
        std::uint32_t serverTimeMs; // 시계 맞추기 첫 추정값
        std::uint8_t count;
    };

    struct S_PlayerJoined
    {
        PacketHeader header;
        PlayerInfo player;
    };

    struct S_PlayerLeft
    {
        PacketHeader header;
        std::uint32_t playerId;
    };

    // ---- 이동 (v3: 서버 권한) ----
    // 클라이언트는 60Hz 틱마다 입력 하나를 만들어 몇 개씩 묶어 보낸다. 서버는 AscensionMovement.h로
    // 입력을 하나씩 계산해 위치를 정하고, 마지막으로 처리한 입력 번호와 상태를 S_MoveAck로 돌려준다.
    inline constexpr std::uint8_t kMaxInputsPerPacket = 16;

    struct InputCommand
    {
        float moveX, moveY; // 월드 좌표 이동 방향(길이 1 이하)
        std::uint8_t flags; // move::kInputDodge, kInputJump(v20), kInputSprint(v28 ToR)
        float dodgeX, dodgeY;
    };

    // 뒤에 InputCommand[count]가 붙는다. 번호는 firstSequence부터 1씩 늘어난다.
    struct C_Input
    {
        PacketHeader header;
        std::uint32_t firstSequence;
        float yaw;       // 바라보는 방향(연출용)
        MoveState state; // 애니메이션 상태(연출용)
        std::uint8_t count;
    };

    // 이동 계산 상태(AscensionMovement.h move::State와 같은 내용)
    struct MoveSimState
    {
        float x, y, vx, vy;
        std::uint16_t dodgeTick, cooldown;
        float dodgeX, dodgeY;
        float z, vz; // v20 고지대: 발 높이(바닥 0, cm)와 수직 속도(cm/s)
    };

    // 서버가 sequence번 입력까지 처리한 결과. 입력을 보낸 본인에게만 보낸다.
    struct S_MoveAck
    {
        PacketHeader header;
        std::uint32_t sequence;
        MoveSimState state;
    };

    // 뒤에 MoveEntry[count]가 붙는다. 서버 틱마다 바뀐 플레이어만 보낸다.
    struct S_MoveBatch
    {
        PacketHeader header;
        std::uint32_t serverTick;
        std::uint8_t count;
    };


    // ---- 지연 측정 ----
    struct C_Ping
    {
        PacketHeader header;
        std::uint32_t clientTimeMs;
        std::uint32_t lastRttMs; // 직전에 잰 왕복 시간(0 = 아직 없음, 잰 뒤에는 1 이상). 서버는 판정 유예 계산에 쓰고 상한으로 제한한다
    };

    struct S_Pong
    {
        PacketHeader header;
        std::uint32_t clientTimeMs; // C_Ping 값을 그대로 돌려준다 → 왕복 시간 계산
        std::uint32_t serverTimeMs; // 서버 시작 후 경과 시간
    };

    // ---- 전투 (P1: 서버 판정) ----
    // 시각은 모두 서버 시계(ServerTimeMs) 기준이다. 클라이언트는 S_Pong으로 추정한 서버 시각을 넣는다.
    // 서버는 누른 시각을 [도착 시각 - 허용 되감기, 도착 시각]으로 제한해서 쓴다.
    struct C_Dodge
    {
        PacketHeader header;
        std::uint32_t sequence;
        std::uint32_t pressServerMs;
        float yaw;
    };

    struct C_Attack
    {
        PacketHeader header;
        std::uint32_t sequence;
        std::uint32_t pressServerMs;
        float yaw;
        AttackKind kind;
        float charge; // HeavyWave의 충전량 0~1. 서버가 직전 공격 뒤 지난 시간으로 상한을 건다
    };

    // 서버가 공격을 시작했다. 클라이언트는 hitServerMs에 맞춰 예고를 재생한다(보간 지연 없이).
    struct S_AttackStart
    {
        PacketHeader header;
        std::uint32_t attackId;
        std::uint32_t attackerId; // 0 = 서버(몬스터·시험 패턴)
        AttackKind kind;
        std::uint32_t startServerMs;
        std::uint32_t hitServerMs;
        Vec3 center;
        float radius;
        float damage;
        std::uint16_t monsterId; // 0 = 몬스터 공격이 아님
        float yaw;               // MonsterArc·MonsterCharge의 방향(도)
        float halfAngle;         // MonsterArc의 반각(도). 0이면 원
    };

    // 예고한 공격이 취소됐다(몬스터가 맞아서 경직됨). 클라이언트는 예고 표시를 지운다.
    struct S_AttackCancel
    {
        PacketHeader header;
        std::uint32_t attackId;
    };

    // ---- 몬스터 (서버 권한) ----
    enum class MonsterState : std::uint8_t
    {
        Idle = 0,    // 노릴 플레이어가 없다
        Chase = 1,   // 추적
        Tell = 2,    // 공격 예고(제자리)
        Dash = 3,    // 폭주 망령 돌진
        Recover = 4, // 공격 뒤 빈틈
        Stagger = 5, // 피격 경직(넉백 중)
        Burrowed = 6, // v21 땅속 매복(독거미): 보이지 않고 맞지 않는다
    };

    // v22: 위치는 kMonsterPosUnit(4cm) 단위 정수(±1310m, v24 1km 필드), 방향은 360도를 256단계로 줄여 보낸다.
    inline constexpr float kMonsterPosUnit = 4.f;
    struct MonsterEntry
    {
        std::uint16_t id;
        std::uint8_t kind; // 0 망령 검병, 1 폭주 망령, 2 망령 지휘관, 3 황금 고블린(v9), v21: 4 야수, 5 야수 우두머리, 6 골렘, 7 골렘 정예, 8 정령, 9 정령 정예, 10 독거미, 11 독거미 정예
        MonsterState state;
        std::int16_t x, y;
        std::uint8_t yaw; // 도 = yaw × 360 / 256
        std::uint16_t hp;
    };

    // 뒤에 MonsterEntry[count]가 붙는다. 살아 있는 몬스터 전부를 서버 틱마다 보낸다(목록에 없으면 사라진 것).
    struct S_MonsterBatch
    {
        PacketHeader header;
        std::uint32_t serverTick;
        std::uint8_t count;
    };

    // 몬스터가 피해를 입었다. hpAfter가 0이면 죽었다. 방 전체에 보낸다.
    struct S_MonsterHit
    {
        PacketHeader header;
        std::uint16_t monsterId;
        std::uint32_t attackerId;
        float damage;
        std::uint16_t hpAfter;
        float x, y; // 맞은 순간의 몬스터 위치
        std::uint8_t crit; // v17: 1 = 치명타
    };

    // 플레이어 검기가 나갔다(서버가 판정하는 투사체). 방 전체에 보낸다.
    struct S_WaveSpawn
    {
        PacketHeader header;
        std::uint32_t waveId;
        std::uint32_t ownerId;
        float x, y;
        float yaw;
        float radius;
        float speed;
        std::uint16_t lifeMs;
        float charge;
    };

    // 검기가 수명 전에 끝났다(관통 수 소진 또는 벽).
    struct S_WaveEnd
    {
        PacketHeader header;
        std::uint32_t waveId;
        float x, y;
    };

    // ---- 사망·부활 ----
    // 서버 HP가 0이 되면 그 플레이어는 죽은 상태다(몬스터가 노리지 않고 공격·이동 입력을 무시한다).
    struct C_Respawn
    {
        PacketHeader header;
    };

    // 부활: 위치를 옮기고 HP를 채운다. 방 전체에 보낸다.
    // 매치에서는 서버가 부활 대기(1라운드 10초 / 2라운드 20초 / 3라운드 30초)가 끝나면 자기장 안 안전한 곳에서 스스로 부활시킨다(C_Respawn 무시).
    struct S_Respawn
    {
        PacketHeader header;
        std::uint32_t playerId;
        Vec3 position;
        float hp;
        float maxHp;                 // v14: 최대 체력(체력 스탯·거대화 반영)
    };

    // ---- 매치 진행 ----
    // 단계가 바뀔 때, 남은 팀 수가 바뀔 때, 입장했을 때, 그리고 2초마다 보낸다.
    // 자기장 반지름은 [phaseStartServerMs, phaseEndServerMs] 동안 zoneRadiusFrom → zoneRadiusTo로 일정하게 줄어든다(같으면 고정).
    struct S_MatchState
    {
        PacketHeader header;
        MatchPhase phase;
        std::uint8_t round;              // 1~4. 시작 전 0
        std::uint32_t phaseStartServerMs;
        std::uint32_t phaseEndServerMs;  // 0 = 끝 시각 없음(대기·4라운드 축소 완료 뒤)
        float zoneX, zoneY;              // 자기장 중심
        float zoneRadiusFrom, zoneRadiusTo;
        float zoneDamagePercent;         // 자기장 밖 피해: 초당 최대 체력의 이 퍼센트(0 = 피해 없음)
        float zoneNextRadius;            // 다음 축소가 끝날 반지름(라운드 중 미리 보여 준다). 축소 중이면 zoneRadiusTo와 같다
        std::uint8_t teamsAlive;         // 탈락하지 않은 팀 수
        std::uint8_t winnerTeam;         // Ended일 때 이긴 팀(0 = 없음)
        std::uint8_t respawnAllowed;     // 1 = 지금 죽으면 부활한다(1~3라운드), 0 = 탈락(4라운드)
    };

    // 플레이어가 죽었다. 방 전체에 보낸다.
    struct S_PlayerDied
    {
        PacketHeader header;
        std::uint32_t playerId;
        std::uint32_t killerId;          // cause가 Player일 때 죽인 플레이어
        DeathCause cause;
        std::uint32_t respawnServerMs;   // 이 시각에 부활한다. 0 = 탈락(다시 부활하지 않음)
    };

    // 레벨·경험치·포인트(방 전체에 보낸다: 다른 사람 레벨도 이름표에 쓴다). 경험치를 얻었을 때, 입장했을 때(방 안 모두의 값),
    // 매치가 시작·초기화될 때(1레벨로) 보낸다. 포인트는 받은 합이다(쓰는 것은 클라이언트 스킬·스탯 화면).
    struct S_PlayerProgress
    {
        PacketHeader header;
        std::uint32_t playerId;
        std::uint8_t level;          // 1~20
        std::uint32_t xp;            // 지금 레벨 안에서 모은 경험치
        std::uint32_t xpToNext;      // 다음 레벨까지 필요한 경험치(최대 레벨이면 0)
        std::uint8_t skillPoints;    // 받은 스킬 포인트 합(1~12레벨에 1개씩)
        std::uint8_t awakeningPoints; // 받은 각성 포인트 합(15·17레벨)
        std::uint16_t statPoints;    // 받은 스탯 포인트 합(레벨업마다 3)
        std::uint32_t gainedXp;      // 이번에 얻은 경험치(0 = 값 알림만)
        ProgressReason reason;
        std::uint8_t levelsGained;   // 이번에 오른 레벨 수
        std::uint32_t gold;          // v9: 가진 골드(황금 고블린 보상). 한 판 동안 유지
        TraitKind traitKind;         // v13: 고른 특성
        std::uint8_t traitStacks;    // v13: 특성 스택
    };

    // 위치만 옮긴다(HP 그대로). 균열 입장·퇴장. 방 전체에 보낸다. 본인은 S_MoveAck의 새 상태로 재조정된다.
    struct S_Teleport
    {
        PacketHeader header;
        std::uint32_t playerId;
        Vec3 position;
        float yaw;
        TeleportReason reason;
    };

    // 균열 상태. 바뀔 때와 2초마다 방 전체에 보낸다(매치만).
    // 입구에 1초 서 있으면 들어간다(입구 하나에 한 팀, 팀마다 입구 하나, 한 판에 한 번).
    // 전투장 자기장: [zoneShrinkStart, zoneShrinkEnd] 동안 arenaRadius → 0. 밖 피해는 zoneLate 전 zoneDamageEarly, 뒤 zoneDamageLate(초당 최대 체력 %).
    struct S_RiftState
    {
        PacketHeader header;
        RiftPhase phase;
        std::uint8_t gateTeam[2];        // 입구를 차지한 팀(0 = 비어 있음)
        float gateX[2], gateY[2];
        float gateRadius;
        float arenaX, arenaY, arenaRadius;
        std::uint32_t phaseStartServerMs;
        std::uint32_t phaseEndServerMs;
        std::uint32_t zoneShrinkStartServerMs; // Pvp만. 0 = 자기장 없음
        std::uint32_t zoneShrinkEndServerMs;
        std::uint32_t zoneLateServerMs;
        float zoneDamageEarly, zoneDamageLate;
        std::uint16_t bossId;            // Boss: 보스 몬스터 id
        std::uint8_t winnerTeam;         // Finished: 이긴 팀(0 = 없음)
        std::uint8_t rewardStats;        // 보상 스탯 포인트(팀원 모두)
        std::uint32_t rewardXp;          // 보상 경험치(팀원 모두, 배율 적용 전)
    };

    // 스킬 배우기·강화·각성·지우기. 서버가 확인하고 S_Loadout으로 답한다.
    struct C_SkillCommand
    {
        PacketHeader header;
        SkillAction action;
        std::uint8_t skillNumber; // 1~24
    };

    // 스탯 포인트 분배(되돌릴 수 없다). 서버가 확인하고 S_Loadout으로 답한다.
    struct C_StatCommand
    {
        PacketHeader header;
        std::uint8_t stat;   // 0 힘, 1 민첩, 2 지능, 3 체력
        std::uint8_t amount; // 1 이상
    };

    // v9: 상호작용. 발자국 2.5m 안에서 누르면 3초 동안 조사한다(움직이거나 맞으면 끊긴다).
    struct C_Interact
    {
        PacketHeader header;
        std::uint8_t action; // 1 = 발자국 조사 시작
    };

    // v9: 황금 고블린. 바뀔 때와 0.5초마다 방 안 모두에게 보낸다(받는 사람의 팀마다 흔적·조사 값이 다르다).
    // 발자국은 모두에게 보이고, 조사를 마친 팀에게만 60초 동안 고블린 위치(흔적)를 보낸다.
    struct S_GoblinState
    {
        PacketHeader header;
        GoblinPhase phase;
        float footprintX, footprintY, footprintRadius;
        std::uint32_t spawnServerMs, despawnServerMs; // 나타난 시각, 사라질 시각(3분 뒤)
        std::uint16_t goblinId;                       // 몬스터 id(S_MonsterBatch에 kind 3으로 온다)
        std::uint32_t trailUntilServerMs;             // 내 팀 흔적이 보이는 마지막 시각(0 = 흔적 없음)
        float goblinX, goblinY;                       // 흔적이 있을 때만: 고블린 위치
        std::uint32_t channelEndServerMs;             // 내가 조사 중이면 끝나는 시각(0 = 아님)
        std::uint8_t caughtTeam;                      // Caught: 잡은 팀
        std::uint32_t rewardGold;                     // 잡은 팀 한 사람마다 받는 골드
    };

    // v10: 스킬 사용. 서버가 배운 스킬·재사용 대기·마나를 확인하고 명중 시각에 몬스터와 다른 팀 플레이어를 판정한다.
    struct C_SkillCast
    {
        PacketHeader header;
        std::uint8_t skillNumber;     // 1~24 (Data/Skills.tsv)
        float yaw;                    // 조준 방향(도)
        std::uint32_t pressServerMs;  // 누른 시각(서버 시각 추정)
        float charge;                 // 충전형(강궁 사격) 0~1, 그 밖은 0
    };

    // v10: 스킬 사용 결과. 방 전체에 보낸다(다른 사람 화면 표시용). result가 Ok가 아니면 쓴 사람에게만 보낸다.
    struct S_SkillCast
    {
        PacketHeader header;
        std::uint32_t playerId;
        std::uint8_t skillNumber;
        SkillCastResult result;
        float yaw;
        float x, y;                       // 시전 위치
        std::uint32_t startServerMs;      // 시전 시작
        std::uint32_t hitServerMs;        // 첫 판정 시각(준비 시간 끝)
        std::uint32_t cooldownEndServerMs; // 이 스킬을 다시 쓸 수 있는 시각
    };

    // v12: 플레이어 상태이상. 방 전체에 보낸다(다른 사람 표시용).
    struct S_PlayerStatus
    {
        PacketHeader header;
        std::uint32_t targetId;
        StatusKind kind;
        std::uint32_t untilServerMs; // 끝나는 시각(밀쳐내기는 적용 시각)
        float factor;                // 둔화: 이동 입력 길이 상한(0~1). 그 밖은 0
        float x, y;                  // 밀쳐내기: 옮겨진 위치. 그 밖은 맞은 위치
    };

    // v13: 특성 고르기. 매치 시작 전(대기·카운트다운)에는 바꿀 수 있고, 시작한 뒤에는 아직 안 고른 사람만 한 번 고른다.
    // 연습 방은 언제나 바꿀 수 있다. 바꾸면 스택은 0. 결과는 S_PlayerProgress(reason Trait)로 방 전체에 알린다.
    struct C_TraitSelect
    {
        PacketHeader header;
        TraitKind traitKind;
    };

    // v15: 기절·살리기(기획 12.05 D-17). 매치 1~4라운드 진행 중, 균열 밖에서 HP가 0이 되면 바로 죽지 않고 기절한다.
    // 기절 시간(1~3라운드 10초, 4라운드 15초)이 끝나거나 추가 피해(확인 사살)를 finishLeft만큼 받으면 죽는다(S_PlayerDied).
    // 자기장 밖이면 기절 시간이 2배로 빨리 준다. 팀원이 2m 안에서 4초 살리면 최대 체력 30%로 일어난다(살리는 사람이 맞으면 취소).
    // 팀 전원이 기절·사망이면 기절한 팀원도 모두 죽는다(전멸). 바뀔 때와 기절 중 0.5초마다 방 전체에 보낸다.
    struct S_DownedState
    {
        PacketHeader header;
        std::uint32_t playerId;
        DownedPhase phase;
        std::uint32_t bleedLeftMs;   // 기절이 끝나 죽을 때까지 남은 시간(자기장 밖이면 2배로 준다)
        std::uint32_t reviverId;     // 살리는 팀원(0 = 없음)
        float reviveProgress;        // 살리기 진행 0~1
        float finishLeft;            // 확인 사살까지 남은 피해
        std::uint32_t attackerId;    // 기절시킨 플레이어(0 = 몬스터·자기장)
    };

    // v15: 기절한 팀원 살리기. hold 1 = 시작(계속 누르는 중), 0 = 취소. 서버가 거리·팀·상태를 확인한다.
    struct C_Revive
    {
        PacketHeader header;
        std::uint32_t targetId;
        std::uint8_t hold;
    };

    // v18: 명상(기획 12.05 G6, T6). hold 1 = 시작(누르고 있는 중), 0 = 그만. 비전투(공격·피격 뒤 5초)에서만, 초당 최대 체력 5% 회복
    struct C_Meditate
    {
        PacketHeader header;
        std::uint8_t hold;
    };

    // v18: 명상이 시작·끝났다. reason: 0 시작/손을 뗌, 1 전투 중(5초 안), 2 자기장 밖, 3 움직이거나 행동함, 4 맞음, 5 체력이 가득, 6 쓸 수 없는 상태(죽음·기절·균열)
    struct S_Meditate
    {
        PacketHeader header;
        std::uint32_t playerId;
        std::uint8_t active;
        std::uint8_t reason;
    };

    // v30: 영웅 바꾸기(0 대검 공격수, 1 활 사수). 매치가 시작되기 전(대기·카운트다운)에만 받는다
    struct C_SetHero
    {
        PacketHeader header;
        std::uint8_t hero;
    };

    // v30: 플레이어의 현재 영웅(방 전체). C_SetHero를 거부했을 때도 본인에게 지금 영웅을 다시 보낸다
    struct S_PlayerHero
    {
        PacketHeader header;
        std::uint32_t playerId;
        std::uint8_t hero;
    };

    struct SkillSlot
    {
        std::uint8_t skillNumber; // 0 = 빈 칸
        std::uint8_t rank;        // 1~3
        std::uint8_t awakened;    // 0·1
    };

    // 본인의 스킬·스탯. 명령의 답, 입장·레벨업·균열 보상·새 판 때 본인에게만 보낸다.
    struct S_Loadout
    {
        PacketHeader header;
        std::uint32_t playerId;
        LoadoutResult result;     // 명령의 답일 때 결과(값 알림은 Ok)
        std::uint8_t action;      // 답한 명령(SkillAction 값, 스탯은 0x10 + stat, 값 알림 0)
        std::uint8_t skillNumber; // 답한 명령의 스킬 번호
        SkillSlot slots[4];
        std::uint16_t stats[4];   // 힘·민첩·지능·체력(시작 5 + 분배)
        std::uint8_t skillPointsLeft;
        std::uint8_t awakeningPointsLeft;
        std::uint16_t statPointsLeft;
    };

    // 공격 범위 안에 있던 플레이어 한 명의 판정 결과. 방 전체에 보낸다.
    // attackId 0 = 자기장 피해(1초마다).
    struct S_HitResult
    {
        PacketHeader header;
        std::uint32_t attackId;
        std::uint32_t targetId;
        HitResult result;
        float damage;
        float hpAfter;
        std::uint32_t hitServerMs;
        std::uint32_t dodgeServerMs; // 판정에 쓴 회피 시각(0 = 없음)
        std::uint16_t rewindMs;      // 그 회피를 도착 시각보다 얼마나 과거로 인정했는지
        float maxHpAfter;            // v14: 대상의 최대 체력(체력 스탯·거대화 반영). 최대치만 바뀌어도 Healed(damage 0)로 보낸다
        std::uint8_t crit;           // v17: 1 = 치명타
    };
#pragma pack(pop)

    // 두 컴파일러의 배치가 같은지 컴파일 시간에 확인한다.
    static_assert(sizeof(PacketHeader) == 4);
    static_assert(sizeof(Vec3) == 12);
    static_assert(sizeof(PlayerInfo) == 54);
    static_assert(sizeof(MoveEntry) == 33);
    static_assert(sizeof(C_Login) == 38);
    static_assert(sizeof(S_Login) == 11);
    static_assert(sizeof(ModeRules) == 8);
    static_assert(sizeof(C_EnterRoom) == 11);
    static_assert(sizeof(S_EnterRoom) == 42);
    static_assert(sizeof(S_PlayerJoined) == 58);
    static_assert(sizeof(S_PlayerLeft) == 8);
    static_assert(sizeof(InputCommand) == 17);
    static_assert(sizeof(C_Input) == 14);
    static_assert(sizeof(MoveSimState) == 36);
    static_assert(sizeof(S_MoveAck) == 44);
    static_assert(sizeof(S_MoveBatch) == 9);
    static_assert(sizeof(C_Ping) == 12);
    static_assert(sizeof(S_Pong) == 12);
    static_assert(sizeof(C_Dodge) == 16);
    static_assert(sizeof(C_Attack) == 21);
    static_assert(sizeof(S_AttackStart) == 51);
    static_assert(sizeof(S_AttackCancel) == 8);
    static_assert(sizeof(MonsterEntry) == 11);
    static_assert(sizeof(S_MonsterBatch) == 9);
    static_assert(sizeof(S_MonsterHit) == 25);
    static_assert(sizeof(S_WaveSpawn) == 38);
    static_assert(sizeof(S_WaveEnd) == 16);
    static_assert(sizeof(C_Respawn) == 4);
    static_assert(sizeof(S_Respawn) == 28);
    static_assert(sizeof(S_HitResult) == 36);
    static_assert(sizeof(S_MatchState) == 41);
    static_assert(sizeof(S_PlayerDied) == 17);
    static_assert(sizeof(S_PlayerProgress) == 33);
    static_assert(sizeof(S_Teleport) == 25);
    static_assert(sizeof(S_RiftState) == 75);
    static_assert(sizeof(C_SkillCommand) == 6);
    static_assert(sizeof(C_StatCommand) == 6);
    static_assert(sizeof(SkillSlot) == 3);
    static_assert(sizeof(S_Loadout) == 35);
    static_assert(sizeof(C_Interact) == 5);
    static_assert(sizeof(S_GoblinState) == 48);
    static_assert(sizeof(C_SkillCast) == 17);
    static_assert(sizeof(S_SkillCast) == 34);
    static_assert(sizeof(S_PlayerStatus) == 25);
    static_assert(sizeof(C_TraitSelect) == 5);
    static_assert(sizeof(S_DownedState) == 29);
    static_assert(sizeof(C_Revive) == 9);
    static_assert(sizeof(C_Meditate) == 5);
    static_assert(sizeof(S_Meditate) == 10);
    static_assert(sizeof(C_SetHero) == 5);
    static_assert(sizeof(S_PlayerHero) == 9);

    // 패킷 타입 → PacketId
    template <class T> struct IdOf;
    template <> struct IdOf<C_Login> { static constexpr PacketId value = PacketId::C_Login; };
    template <> struct IdOf<S_Login> { static constexpr PacketId value = PacketId::S_Login; };
    template <> struct IdOf<C_EnterRoom> { static constexpr PacketId value = PacketId::C_EnterRoom; };
    template <> struct IdOf<S_EnterRoom> { static constexpr PacketId value = PacketId::S_EnterRoom; };
    template <> struct IdOf<S_PlayerJoined> { static constexpr PacketId value = PacketId::S_PlayerJoined; };
    template <> struct IdOf<S_PlayerLeft> { static constexpr PacketId value = PacketId::S_PlayerLeft; };
    template <> struct IdOf<C_Input> { static constexpr PacketId value = PacketId::C_Input; };
    template <> struct IdOf<S_MoveAck> { static constexpr PacketId value = PacketId::S_MoveAck; };
    template <> struct IdOf<S_AttackCancel> { static constexpr PacketId value = PacketId::S_AttackCancel; };
    template <> struct IdOf<S_MonsterBatch> { static constexpr PacketId value = PacketId::S_MonsterBatch; };
    template <> struct IdOf<S_MonsterHit> { static constexpr PacketId value = PacketId::S_MonsterHit; };
    template <> struct IdOf<S_WaveSpawn> { static constexpr PacketId value = PacketId::S_WaveSpawn; };
    template <> struct IdOf<S_WaveEnd> { static constexpr PacketId value = PacketId::S_WaveEnd; };
    template <> struct IdOf<C_Respawn> { static constexpr PacketId value = PacketId::C_Respawn; };
    template <> struct IdOf<S_Respawn> { static constexpr PacketId value = PacketId::S_Respawn; };
    template <> struct IdOf<S_MoveBatch> { static constexpr PacketId value = PacketId::S_MoveBatch; };
    template <> struct IdOf<C_Ping> { static constexpr PacketId value = PacketId::C_Ping; };
    template <> struct IdOf<S_Pong> { static constexpr PacketId value = PacketId::S_Pong; };
    template <> struct IdOf<C_Dodge> { static constexpr PacketId value = PacketId::C_Dodge; };
    template <> struct IdOf<C_Attack> { static constexpr PacketId value = PacketId::C_Attack; };
    template <> struct IdOf<S_AttackStart> { static constexpr PacketId value = PacketId::S_AttackStart; };
    template <> struct IdOf<S_HitResult> { static constexpr PacketId value = PacketId::S_HitResult; };
    template <> struct IdOf<S_MatchState> { static constexpr PacketId value = PacketId::S_MatchState; };
    template <> struct IdOf<S_PlayerDied> { static constexpr PacketId value = PacketId::S_PlayerDied; };
    template <> struct IdOf<S_PlayerProgress> { static constexpr PacketId value = PacketId::S_PlayerProgress; };
    template <> struct IdOf<S_Teleport> { static constexpr PacketId value = PacketId::S_Teleport; };
    template <> struct IdOf<S_RiftState> { static constexpr PacketId value = PacketId::S_RiftState; };
    template <> struct IdOf<C_SkillCommand> { static constexpr PacketId value = PacketId::C_SkillCommand; };
    template <> struct IdOf<C_StatCommand> { static constexpr PacketId value = PacketId::C_StatCommand; };
    template <> struct IdOf<S_Loadout> { static constexpr PacketId value = PacketId::S_Loadout; };
    template <> struct IdOf<C_Interact> { static constexpr PacketId value = PacketId::C_Interact; };
    template <> struct IdOf<S_GoblinState> { static constexpr PacketId value = PacketId::S_GoblinState; };
    template <> struct IdOf<C_SkillCast> { static constexpr PacketId value = PacketId::C_SkillCast; };
    template <> struct IdOf<S_SkillCast> { static constexpr PacketId value = PacketId::S_SkillCast; };
    template <> struct IdOf<S_PlayerStatus> { static constexpr PacketId value = PacketId::S_PlayerStatus; };
    template <> struct IdOf<C_TraitSelect> { static constexpr PacketId value = PacketId::C_TraitSelect; };
    template <> struct IdOf<S_DownedState> { static constexpr PacketId value = PacketId::S_DownedState; };
    template <> struct IdOf<C_Revive> { static constexpr PacketId value = PacketId::C_Revive; };
    template <> struct IdOf<C_Meditate> { static constexpr PacketId value = PacketId::C_Meditate; };
    template <> struct IdOf<S_Meditate> { static constexpr PacketId value = PacketId::S_Meditate; };
    template <> struct IdOf<C_SetHero> { static constexpr PacketId value = PacketId::C_SetHero; };
    template <> struct IdOf<S_PlayerHero> { static constexpr PacketId value = PacketId::S_PlayerHero; };

    // 헤더가 채워진 빈 패킷을 만든다. 예: auto p = Make<C_Login>();
    template <class T>
    T Make()
    {
        T packet{};
        packet.header.size = static_cast<std::uint16_t>(sizeof(T));
        packet.header.id = IdOf<T>::value;
        return packet;
    }

    // 이름을 고정 길이 배열에 복사한다. 넘치면 자르고 항상 널 문자로 끝낸다.
    inline void CopyName(char (&destination)[kNameLength], const char* source)
    {
        std::memset(destination, 0, kNameLength);
        if (source != nullptr)
        {
            std::size_t length = std::strlen(source);
            if (length >= kNameLength) length = kNameLength - 1;
            std::memcpy(destination, source, length);
        }
    }
}
