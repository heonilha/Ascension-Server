//! ascension-server [--port 7777] [--threads N] [--map data/CombatLab.txt]
//!                  [--match-monsters 1] [--match-time-scale 1] [--match-rift-time-scale 1] [--match-start-teams 2] [--match-xp-scale 1]
//!                  [--match-base-radius 32000] [--practice-monsters 1] [--practice-camps 1] [--free-respec 1] [--rift 0] [--traits 0] [--practice-slam-ms 0]
//!   --match-monsters: 매치에 서버 몬스터를 둔다(기본 켬). 0이면 플레이어끼리만
//!   --match-time-scale: 매치 시간표(기본 18분)의 모든 시간에 곱한다. 0.2이면 약 3.6분 판(데모·시험용)
//!   --match-rift-time-scale: 균열(대결 3분·보스전 4분·대기 1분·균열 안 부활 20초)에만 따로 곱한다. 기본은 --match-time-scale과 같다.
//!     짧은 데모(시간 0.1)에서 균열을 제대로 해 보려면 0.5 정도로 둔다. 균열이 열리는 시각(2라운드 + 2분)은 --match-time-scale을 따른다
//!   --match-start-teams: 이 수 이상의 팀이 들어오면 카운트다운을 시작한다(기본 2, 1이면 혼자 시험)
//!   --match-xp-scale: 처치 경험치 배율(기본 1). 시간을 줄인 데모에서 레벨을 같은 속도로 올리려면 1 / 시간 배율
//!   --practice-monsters: 연습 방(개발 시험용)에 서버 몬스터를 둔다(기본 켬). 0이면 빈 방
//!   --rift: 균열(기본 0 = 보류, 기획 수정 2026-12-09). 1이면 2라운드에 균열이 열린다
//!   --traits: 학살자 특성(기본 0 = 삭제됨, 선택 거부). 1이면 예전처럼 고를 수 있다
//!   --free-respec: 시험용 다시 찍기(기본 켬): 전투 중 스킬 지우기, 스킬·스탯 전체 초기화. 0이면 기획 규칙(전투 중 지우기 불가, 스탯 되돌리기 없음)
//!   --practice-camps: 연습 방 몬스터를 맵 캠프에 둔다(기본 켬, 매치와 같음). 0이면 예전 증원 몬스터(끝까지 쫓음, 봇 시험용)
//!   --practice-slam-ms: 연습 방에서 이 주기로 서버 내려찍기 시험 패턴을 낸다(회피 판정 시험용, 기본 끔)
//!   --match-base-radius: 팀 기지 원의 반지름(cm, 기본 32000 = 맵의 기지 자리). 봇 시험이 두 팀을 가까이 세울 때만 쓴다
//!   --zone-radii: 라운드 1~4 시작 자기장 반지름(cm, 쉼표 4개, 줄어드는 순). 기본 71000,40000,24000,12000(1km 필드). ToR 대전장 9000,4200,2400,1000
//!   --player-collision: 1이면 플레이어끼리 겹치지 않게 서버가 밀어낸다(v27 ToR, 구르기 중에는 통과, 기본 0)
//!   --respawn-at-base: 1이면 매치 부활을 늘 자기 팀 시작 위치로 한다(ToR 작은 대전장용, 기본 0)
//!   --tor-skills: 1이면 ToR 대검 행동(C_Attack TorSkill)을 데모 수치로 판정한다(v26, room/tor.rs, 기본 0)
//!   --map: 충돌 지형 파일. 기본값은 현재 폴더나 실행 파일 위쪽 폴더에서 찾는다. none이면 지형 검사를 끈다
//!   --max-sessions: 전체 동시 접속 상한(기본 256, 0이면 제한 없음)
//!   --max-sessions-per-ip: IP 하나의 동시 접속 상한(기본 16, 0이면 제한 없음). 루프백(같은 PC)은 보지 않는다
//!   --max-rooms: 동시에 열 수 있는 방 수(기본 64, 0이면 제한 없음). 판 번호만 바꿔 방을 끝없이 만들지 못하게
//!   --login-timeout-ms: 접속 뒤 이 시간 안에 로그인하지 않으면 끊는다(기본 10000)
//!   --idle-timeout-ms: 로그인 뒤 이 시간 동안 패킷이 없으면 끊는다(기본 30000)
//!   (예전 이름 --pve-monsters, --pve-slam-ms도 받는다)

use asc_game::match_rules::MatchSchedule;
use asc_game::CollisionMap;
use asc_server::room::RoomOptions;
use asc_server::room_manager::{RoomManager, DEFAULT_MAX_ROOMS};
use asc_server::server::ConnectionLimits;
use asc_server::{clock, log, platform, server};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

fn main() -> ExitCode {
    platform::init();
    clock::server_time_ms(); // 서버 시계를 지금부터 센다
    let code = run();
    log::flush();
    code
}

fn run() -> ExitCode {
    let mut port = asc_protocol::DEFAULT_PORT;
    let mut threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut options = RoomOptions {
        practice_slam_interval_ms: 0,
        practice_monsters: true,
        practice_camps: true,
        free_respec: true,
        rift_hold: true,
        traits_off: true,
        match_monsters: true,
        schedule: MatchSchedule::default(),
        xp_scale: 1.0,
        map: None,
        base_radius: None,
        start_level: asc_game::progression::DEMO_START_LEVEL,
        respawn_at_base: false,
        tor_skills: false,
        player_collision: false,
        tor_ranged: 0,
        tor_boss: 0,
    };
    let mut time_scale = 1.0f32;
    let mut zone_radii: Option<[f32; 4]> = None;
    let mut rift_time_scale: Option<f32> = None;
    let mut start_teams = options.schedule.start_teams;
    let mut map_path: Option<PathBuf> = Some(platform::find_data_file("data/CombatLab.txt"));
    let mut limits = ConnectionLimits::default();
    let mut max_rooms = DEFAULT_MAX_ROOMS;

    let args: Vec<String> = std::env::args().skip(1).collect();
    for [key, value] in args.as_chunks::<2>().0 {
        let value = value.as_str();
        match key.as_str() {
            "--port" => port = value.parse().unwrap_or(port),
            "--threads" => threads = value.parse().unwrap_or(threads).max(1),
            "--practice-slam-ms" | "--pve-slam-ms" => options.practice_slam_interval_ms = value.parse().unwrap_or(0),
            "--practice-monsters" | "--pve-monsters" => options.practice_monsters = value.parse::<i32>().unwrap_or(1) != 0,
            "--rift" => options.rift_hold = value.parse::<i32>().unwrap_or(0) == 0,
            "--traits" => options.traits_off = value.parse::<i32>().unwrap_or(0) == 0,
            "--free-respec" => options.free_respec = value.parse::<i32>().unwrap_or(1) != 0,
            "--practice-camps" => options.practice_camps = value.parse::<i32>().unwrap_or(1) != 0,
            "--match-monsters" => options.match_monsters = value.parse::<i32>().unwrap_or(1) != 0,
            "--match-time-scale" => time_scale = value.parse().unwrap_or(1.0),
            "--zone-radii" => {
                let radii: Vec<f32> = value.split(',').filter_map(|v| v.trim().parse().ok()).collect();
                match <[f32; 4]>::try_from(radii) {
                    Ok(r) if r.iter().all(|v| v.is_finite() && *v > 0.0) && r.windows(2).all(|w| w[0] >= w[1]) => zone_radii = Some(r),
                    _ => {
                        log!("--zone-radii는 줄어드는 양수 4개(cm, 쉼표): {value}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            "--match-rift-time-scale" => rift_time_scale = value.parse().ok(),
            "--match-start-teams" => start_teams = value.parse().unwrap_or(start_teams),
            "--match-xp-scale" => options.xp_scale = value.parse().unwrap_or(1.0),
            "--start-level" => options.start_level = value.parse().unwrap_or(1),
            "--match-base-radius" => options.base_radius = value.parse().ok(),
            "--respawn-at-base" => options.respawn_at_base = value.parse::<i32>().unwrap_or(0) != 0,
            "--player-collision" => options.player_collision = value.parse::<i32>().unwrap_or(0) != 0,
            "--tor-skills" => options.tor_skills = value.parse::<i32>().unwrap_or(0) != 0,
            "--tor-ranged" => options.tor_ranged = value.parse().unwrap_or(0),
            "--tor-boss" => options.tor_boss = value.parse().unwrap_or(0),
            "--map" => map_path = (value != "none").then(|| PathBuf::from(value)),
            "--max-sessions" => limits.max_sessions = value.parse().unwrap_or(limits.max_sessions),
            "--max-sessions-per-ip" => limits.max_sessions_per_ip = value.parse().unwrap_or(limits.max_sessions_per_ip),
            "--max-rooms" => max_rooms = value.parse().unwrap_or(max_rooms),
            "--login-timeout-ms" => limits.login_timeout = value.parse().map(Duration::from_millis).unwrap_or(limits.login_timeout),
            "--idle-timeout-ms" => limits.idle_timeout = value.parse().map(Duration::from_millis).unwrap_or(limits.idle_timeout),
            _ => {}
        }
    }

    options.schedule = MatchSchedule::scaled(time_scale);
    if let Some(rift_scale) = rift_time_scale {
        let open_after_round2_ms = options.schedule.rift.open_after_round2_ms;
        options.schedule.rift = asc_game::match_rules::RiftSchedule::scaled(rift_scale);
        options.schedule.rift.open_after_round2_ms = open_after_round2_ms;
    }
    options.schedule.start_teams = start_teams.max(1);
    if let Some(radii) = zone_radii {
        options.schedule.zone_radius = radii;
        log!("자기장 반지름(라운드 1~4 시작): {:?} cm, 4라운드 끝에 0", radii);
    }
    log!(
        "매치: 시간 배율 {} (한 판 {}초, 균열 대결 {}초), 경험치 배율 {}, {}팀 이상이면 시작, 몬스터 {}",
        time_scale,
        options.schedule.total_ms() / 1000,
        options.schedule.rift.pvp_ms / 1000,
        options.xp_scale,
        options.schedule.start_teams,
        if options.match_monsters { "켬" } else { "끔" }
    );
    if options.tor_ranged > 0 {
        log!("ToR 졸개 캠프 {}개", options.tor_ranged);
    }
    if options.tor_boss > 0 {
        log!("ToR 보스 {}마리", options.tor_boss);
    }

    match &map_path {
        Some(path) => match CollisionMap::load(path) {
            Ok(map) => {
                log!("충돌 지형: {} (장애물 {}개)", path.display(), map.obstacle_count());
                options.map = Some(Arc::new(map));
            }
            Err(error) => {
                log!("충돌 지형을 읽지 못함: {error} (--map 경로를 지정, 끄려면 --map none)");
                return ExitCode::FAILURE;
            }
        },
        None => log!("충돌 지형 끔(--map none): 이동·공격을 지형으로 검사하지 않음"),
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(threads).enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            log!("치명적 오류: {error}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
            Ok(listener) => listener,
            Err(error) => {
                log!("치명적 오류: 포트 {port}를 열 수 없음: {error}");
                return ExitCode::FAILURE;
            }
        };
        log!("Ascension 서버 시작(Rust): 포트 {}, 스레드 {}, 프로토콜 v{}", port, threads, asc_protocol::VERSION);
        log!(
            "접속 제한: 전체 {}명, IP별 {}명(루프백 제외), 방 {}개, 로그인 기한 {}ms, 무응답 {}ms (0 = 제한 없음)",
            limits.max_sessions,
            limits.max_sessions_per_ip,
            max_rooms,
            limits.login_timeout.as_millis(),
            limits.idle_timeout.as_millis()
        );
        let rooms = Arc::new(RoomManager::with_max_rooms(options, max_rooms));
        tokio::select! {
            _ = server::serve_with(listener, rooms, limits) => {}
            _ = tokio::signal::ctrl_c() => log!("종료 신호 수신"),
        }
        ExitCode::SUCCESS
    })
}
