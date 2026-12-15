//! 공유 이동 계산. 계산 자체는 C++ 원본(`protocol/AscensionMovement.h`)이 하고, 이 크레이트는 FFI로 부른다.
//!
//! 언리얼 클라이언트가 같은 헤더로 미리 움직이므로(예측), 서버가 같은 코드를 써야 같은 입력에서
//! 같은 위치가 나온다. 그래서 이동·지형 기하 계산은 Rust로 다시 쓰지 않는다.
//!
//! 상수는 편의를 위해 Rust에도 적어 두고, 헤더 값과 같은지 시험(`constants_match_header`)으로 확인한다.

use asc_protocol::{InputCommand, MoveSimState};
use std::ptr::NonNull;

pub const TICK_RATE: i32 = 60;
pub const TICK: f32 = 1.0 / TICK_RATE as f32;
/// 달리기 450cm/s
pub const RUN_SPEED: f32 = 450.0;
pub const ACCELERATION: f32 = 2048.0;
pub const BRAKING: f32 = 2048.0;
/// 주인공 캡슐 반지름
pub const RADIUS: f32 = 32.0;
/// 캡슐 반높이
pub const HALF_HEIGHT: f32 = 88.0;
/// z=0 바닥에 선 캡슐 중심 높이
pub const GROUND_Z: f32 = 90.0;
/// 회피: 0.65초(39틱) 동안 300cm
pub const DODGE_TICKS: i32 = 39;
pub const DODGE_DISTANCE: f32 = 300.0;
/// 재사용 대기 5초(v14). 서버 실제 시간 검사보다 2틱 짧다
pub const DODGE_COOLDOWN_TICKS: i32 = DODGE_TICKS - 2;
/// `InputCommand::flags`의 회피 비트
pub const INPUT_DODGE: u8 = 1;
/// v20 고지대: `InputCommand::flags`의 점프 비트(땅에서만)
pub const INPUT_JUMP: u8 = 2;
/// v28 ToR: 뛰기 비트(`step_tor`에서만 뜻이 있다)
pub const INPUT_SPRINT: u8 = 4;
/// v20: 걸어서 오르내리는 한 칸 높이(cm). 경사로는 이 높이 이하 계단으로 만든다
pub const STEP_UP: f32 = 45.0;
/// v20: 중력(cm/s²)·점프 속도(cm/s), UE 기본값
pub const GRAVITY: f32 = 980.0;
pub const JUMP_SPEED: f32 = 420.0;

mod ffi {
    use asc_protocol::{InputCommand, MoveSimState};

    #[repr(C)]
    pub struct AscWorld {
        _opaque: [u8; 0],
    }

    #[repr(C)]
    pub struct ObstacleView {
        pub name: *const u8,
        pub name_length: usize,
        pub points: *const f32,
        pub point_count: usize,
        pub z_min: f32,
        pub z_max: f32,
        pub blocking: u8,
        pub solid: u8,
        pub no_step: u8,
    }

    #[cfg(test)]
    #[repr(C)]
    #[derive(Default)]
    pub struct Constants {
        pub tick_rate: i32,
        pub dodge_ticks: i32,
        pub dodge_cooldown_ticks: i32,
        pub tick: f32,
        pub run_speed: f32,
        pub acceleration: f32,
        pub braking: f32,
        pub radius: f32,
        pub half_height: f32,
        pub ground_z: f32,
        pub dodge_distance: f32,
        pub input_dodge: u8,
        pub protocol_version: u16,
        pub step_up: f32,
        pub gravity: f32,
        pub jump_speed: f32,
        pub input_jump: u8,
    }

    extern "C" {
        pub fn asc_world_parse(text: *const u8, length: usize, error: *mut u8, error_capacity: usize) -> *mut AscWorld;
        pub fn asc_world_empty() -> *mut AscWorld;
        pub fn asc_world_free(world: *mut AscWorld);
        pub fn asc_world_obstacle_count(world: *const AscWorld) -> usize;
        pub fn asc_world_obstacle(world: *const AscWorld, index: usize, out: *mut ObstacleView) -> i32;
        pub fn asc_world_signed_distance(world: *const AscWorld, index: usize, x: f32, y: f32, outward: *mut f32) -> f32;
        pub fn asc_world_floor_height(world: *const AscWorld, x: f32, y: f32, feet_z: f32) -> f32;
        pub fn asc_world_solid_at(world: *const AscWorld, index: usize, feet_z: f32) -> i32;
        pub fn asc_move_step(state: *mut MoveSimState, input: *const InputCommand, world: *const AscWorld);
        pub fn asc_move_step_scaled(state: *mut MoveSimState, input: *const InputCommand, world: *const AscWorld, speed_scale: f32);
        pub fn asc_move_speed_scale(agility: i32) -> f32;
        pub fn asc_move_step_tor(state: *mut MoveSimState, input: *const InputCommand, world: *const AscWorld, speed_scale: f32);
        #[cfg(test)]
        pub fn asc_move_constants(out: *mut Constants);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

/// 장애물 하나. `World`에서 빌려 온다.
#[derive(Clone, Copy, Debug)]
pub struct Obstacle<'a> {
    pub name: &'a str,
    /// 윗면이 계단 높이(45cm)보다 높다. 공격 엄폐 판정용
    pub blocking: bool,
    /// 지면(z=0)에 선 캐릭터의 이동을 막는가(v20: 45cm 이하 받침은 올라서므로 막지 않음, 머리 위 구조물 제외)
    pub solid: bool,
    /// v20: 낮아도 올라설 수 없다(모닥불·균열 턱)
    pub no_step: bool,
    pub z_min: f32,
    pub z_max: f32,
    /// 반시계 볼록 다각형(cm)
    pub polygon: &'a [Vec2],
}

/// 충돌 지형. 서버 시작 때 한 번 읽고 이후에는 읽기만 한다.
pub struct World {
    raw: NonNull<ffi::AscWorld>,
}

// 만든 뒤에는 바꾸지 않고, C++ 쪽 함수도 읽기만 한다. 여러 방(태스크)에서 동시에 써도 된다.
unsafe impl Send for World {}
unsafe impl Sync for World {}

impl World {
    /// 서버용 충돌 파일(`data/CombatLab.txt`) 내용을 읽는다. 실패하면 이유를 돌려준다.
    pub fn parse(text: &str) -> Result<World, String> {
        let mut error = [0u8; 256];
        // SAFETY: text와 error는 호출 동안 유효하고 길이를 함께 넘긴다. C++ 쪽은 error를 널 문자로 끝낸다.
        let raw = unsafe { ffi::asc_world_parse(text.as_ptr(), text.len(), error.as_mut_ptr(), error.len()) };
        match NonNull::new(raw) {
            Some(raw) => Ok(World { raw }),
            None => {
                let length = error.iter().position(|&b| b == 0).unwrap_or(error.len());
                Err(String::from_utf8_lossy(&error[..length]).into_owned())
            }
        }
    }

    /// 장애물이 없는 지형. 지형 검사를 끈 실행(`--map none`)에서 이동 계산에 넘긴다.
    pub fn empty() -> World {
        // SAFETY: 인자가 없고, 돌려준 포인터는 Drop에서 한 번 해제한다.
        let raw = unsafe { ffi::asc_world_empty() };
        World { raw: NonNull::new(raw).expect("out of memory") }
    }

    pub fn obstacle_count(&self) -> usize {
        // SAFETY: raw는 Drop 전까지 유효하다.
        unsafe { ffi::asc_world_obstacle_count(self.raw.as_ptr()) }
    }

    pub fn obstacle(&self, index: usize) -> Option<Obstacle<'_>> {
        let mut view = std::mem::MaybeUninit::<ffi::ObstacleView>::uninit();
        // SAFETY: 성공(1)하면 view가 모두 채워지고, 포인터는 self가 살아 있는 동안 유효하다(World는 바뀌지 않는다).
        // move::Vec2는 float 2개라 Vec2(#[repr(C)])와 배치가 같다.
        unsafe {
            if ffi::asc_world_obstacle(self.raw.as_ptr(), index, view.as_mut_ptr()) == 0 {
                return None;
            }
            let view = view.assume_init();
            let name = std::slice::from_raw_parts(view.name, view.name_length);
            Some(Obstacle {
                name: std::str::from_utf8(name).unwrap_or("?"),
                blocking: view.blocking != 0,
                solid: view.solid != 0,
                no_step: view.no_step != 0,
                z_min: view.z_min,
                z_max: view.z_max,
                polygon: std::slice::from_raw_parts(view.points.cast::<Vec2>(), view.point_count),
            })
        }
    }

    pub fn obstacles(&self) -> impl Iterator<Item = Obstacle<'_>> {
        (0..self.obstacle_count()).filter_map(|index| self.obstacle(index))
    }

    /// v20: (x, y)에서 발 높이 `feet_z`(바닥 0)인 캐릭터가 설 바닥 높이
    pub fn floor_height(&self, x: f32, y: f32, feet_z: f32) -> f32 {
        // SAFETY: 값만 넘기고 C++ 쪽은 world를 읽기만 한다.
        unsafe { ffi::asc_world_floor_height(self.raw.as_ptr(), x, y, feet_z) }
    }

    /// v20: 발 높이 `feet_z`에서 `index`번 장애물이 이동을 막는가
    pub fn solid_at(&self, index: usize, feet_z: f32) -> bool {
        assert!(index < self.obstacle_count(), "obstacle index {index} out of range");
        // SAFETY: index는 위에서 확인했다.
        unsafe { ffi::asc_world_solid_at(self.raw.as_ptr(), index, feet_z) != 0 }
    }

    /// 점에서 `index`번 장애물 경계까지 거리(안쪽이면 음수)와 밀어낼 방향(바깥쪽 단위 벡터).
    /// 경계 위에 정확히 있으면 방향은 (0, 0)이다.
    pub fn signed_distance(&self, index: usize, point: Vec2) -> (f32, Vec2) {
        assert!(index < self.obstacle_count(), "obstacle index {index} out of range");
        let mut outward = [0f32; 2];
        // SAFETY: index는 위에서 확인했고 outward는 float 2개다.
        let distance = unsafe { ffi::asc_world_signed_distance(self.raw.as_ptr(), index, point.x, point.y, outward.as_mut_ptr()) };
        (distance, Vec2 { x: outward[0], y: outward[1] })
    }
}

impl std::fmt::Debug for World {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("World").field("obstacles", &self.obstacle_count()).finish()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // SAFETY: asc_world_parse가 돌려준 포인터를 한 번만 해제한다.
        unsafe { ffi::asc_world_free(self.raw.as_ptr()) }
    }
}

/// 1틱(1/60초) 진행. 클라이언트 예측과 같은 계산이다.
pub fn step(state: &mut MoveSimState, input: &InputCommand, world: &World) {
    // SAFETY: 두 구조체는 헤더의 packed 구조체와 같은 배치이고(asc-protocol이 크기를 확인한다) C++ 쪽은 world를 읽기만 한다.
    unsafe { ffi::asc_move_step(state, input, world.raw.as_ptr()) }
}

/// v19: 이동 속도 배율(`speed_scale_for`)을 넣어 1틱 진행. 배율 1이면 `step`과 같다.
pub fn step_scaled(state: &mut MoveSimState, input: &InputCommand, world: &World, speed_scale: f32) {
    // SAFETY: step과 같다.
    unsafe { ffi::asc_move_step_scaled(state, input, world.raw.as_ptr(), speed_scale) }
}

/// v28 ToR 대전: `step_scaled`에 뛰기(`INPUT_SPRINT`, 750cm/s)와 높은 점프(1.2m, 중력 1.6배)를 더한 1틱. 계산은 C++ 원본(`move::UseTorTuning`)
pub fn step_tor(state: &mut MoveSimState, input: &InputCommand, world: &World, speed_scale: f32) {
    // SAFETY: step과 같다.
    unsafe { ffi::asc_move_step_tor(state, input, world.raw.as_ptr(), speed_scale) }
}

/// v19: 민첩 1당 이동 속도 +0.2%(민첩 5가 1배, 최대 1.5배). 계산은 C++ 원본(`move::SpeedScaleFor`)이 한다
pub fn speed_scale_for(agility: i32) -> f32 {
    // SAFETY: 값만 주고받는다.
    unsafe { ffi::asc_move_speed_scale(agility) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: &str = "version 1\nobstacle Box 1 0.0 300.0 4 100.0 -100.0 300.0 -100.0 300.0 100.0 100.0 100.0\n";

    #[test]
    fn constants_match_header() {
        let mut c = ffi::Constants::default();
        // SAFETY: c는 C++의 AscMoveConstants와 같은 배치다.
        unsafe { ffi::asc_move_constants(&mut c) };
        assert_eq!(c.tick_rate, TICK_RATE);
        assert_eq!(c.dodge_ticks, DODGE_TICKS);
        assert_eq!(c.dodge_cooldown_ticks, DODGE_COOLDOWN_TICKS);
        assert_eq!(c.tick.to_bits(), TICK.to_bits());
        assert_eq!(c.run_speed, RUN_SPEED);
        assert_eq!(c.acceleration, ACCELERATION);
        assert_eq!(c.braking, BRAKING);
        assert_eq!(c.radius, RADIUS);
        assert_eq!(c.half_height, HALF_HEIGHT);
        assert_eq!(c.ground_z, GROUND_Z);
        assert_eq!(c.dodge_distance, DODGE_DISTANCE);
        assert_eq!(c.input_dodge, INPUT_DODGE);
        assert_eq!(c.protocol_version, asc_protocol::VERSION);
        assert_eq!((c.step_up, c.gravity, c.jump_speed, c.input_jump), (STEP_UP, GRAVITY, JUMP_SPEED, INPUT_JUMP));
    }

    #[test]
    fn speed_scale_by_agility() {
        // 민첩 5 = 기준 1배(배율 1이면 step과 비트까지 같다), 105 = 1.2배, 상한 1.5배
        assert_eq!(speed_scale_for(5), 1.0);
        assert!((speed_scale_for(105) - 1.2).abs() < 1e-6);
        assert_eq!(speed_scale_for(1000), 1.5);
        assert_eq!(speed_scale_for(0), 1.0);
        let world = World::parse("version 1
obstacle Far 1 0.0 300.0 4 -90000.0 -90100.0 -89900.0 -90100.0 -89900.0 -89900.0 -90000.0 -89900.0
").unwrap(); // 멀리 있는 상자 하나(빈 지형은 읽지 않는다)
        let input = InputCommand { move_x: 1.0, move_y: 0.0, flags: 0, dodge_x: 0.0, dodge_y: 0.0 };
        let zero = MoveSimState { x: 0.0, y: 0.0, vx: 0.0, vy: 0.0, dodge_tick: 0, cooldown: 0, dodge_x: 0.0, dodge_y: 0.0, z: 0.0, vz: 0.0 };
        let (mut a, mut b, mut fast) = (zero, zero, zero);
        for _ in 0..120 {
            step(&mut a, &input, &world);
            step_scaled(&mut b, &input, &world, 1.0);
            step_scaled(&mut fast, &input, &world, speed_scale_for(105));
        }
        assert_eq!(({ a.x }.to_bits(), { a.vx }.to_bits()), ({ b.x }.to_bits(), { b.vx }.to_bits()));
        assert!((({ fast.vx }) - RUN_SPEED * 1.2).abs() < 0.01, "fast_top_speed: {}", { fast.vx });
        // 배율을 넘기거나 이상한 값이면 1~1.5로 막는다
        let mut cheat = zero;
        for _ in 0..120 {
            step_scaled(&mut cheat, &input, &world, 9.0);
        }
        assert!(({ cheat.vx } - RUN_SPEED * 1.5).abs() < 0.01);
    }

    #[test]
    fn parse_reports_errors() {
        assert!(World::parse("version 2\n").unwrap_err().contains("version 2"));
        assert!(World::parse("version 1\nobstacle Bad 1 0 10 2 0 0 1 1\n").unwrap_err().contains("line 2"));
    }

    #[test]
    fn obstacles_are_exposed() {
        let world = World::parse(SQUARE).unwrap();
        assert_eq!(world.obstacle_count(), 1);
        let box_ = world.obstacle(0).unwrap();
        assert_eq!(box_.name, "Box");
        assert!(box_.blocking && box_.solid);
        assert_eq!((box_.z_min, box_.z_max), (0.0, 300.0));
        assert_eq!(box_.polygon.len(), 4);
        assert_eq!(box_.polygon[2], Vec2 { x: 300.0, y: 100.0 });
        assert!(world.obstacle(1).is_none());

        let (outside, normal) = world.signed_distance(0, Vec2 { x: 50.0, y: 0.0 });
        assert_eq!(outside, 50.0);
        assert_eq!(normal, Vec2 { x: -1.0, y: 0.0 });
        let (inside, _) = world.signed_distance(0, Vec2 { x: 120.0, y: 0.0 });
        assert_eq!(inside, -20.0);
    }

    #[test]
    fn empty_world_has_no_obstacles_and_allows_free_movement() {
        let world = World::empty();
        assert_eq!(world.obstacle_count(), 0);
        let mut state = MoveSimState { x: 0.0, y: 0.0, vx: 0.0, vy: 0.0, dodge_tick: 0, cooldown: 0, dodge_x: 0.0, dodge_y: 0.0, z: 0.0, vz: 0.0 };
        let input = InputCommand { move_x: 1.0, move_y: 0.0, flags: 0, dodge_x: 0.0, dodge_y: 0.0 };
        for _ in 0..120 {
            step(&mut state, &input, &world);
        }
        assert!({ state.x } > 800.0, "x = {}", { state.x });
    }

    #[test]
    fn running_into_a_wall_stops_at_radius() {
        let world = World::parse(SQUARE).unwrap();
        let mut state = MoveSimState { x: 0.0, y: 0.0, vx: 0.0, vy: 0.0, dodge_tick: 0, cooldown: 0, dodge_x: 0.0, dodge_y: 0.0, z: 0.0, vz: 0.0 };
        let input = InputCommand { move_x: 1.0, move_y: 0.0, flags: 0, dodge_x: 0.0, dodge_y: 0.0 };
        for _ in 0..120 {
            step(&mut state, &input, &world);
        }
        // 벽(x=100)에서 반지름만큼 떨어진 곳에 멈추고, 벽 쪽 속도는 없어진다.
        assert!(({ state.x } - (100.0 - RADIUS)).abs() < 0.01, "x = {}", { state.x });
        assert!({ state.vx }.abs() < 0.01);
    }

    #[test]
    fn dodge_travels_fixed_distance_and_starts_cooldown() {
        let world = World::parse("version 1\nobstacle Far 1 0.0 300.0 3 9000.0 9000.0 9100.0 9000.0 9000.0 9100.0\n").unwrap();
        let mut state = MoveSimState { x: 0.0, y: 0.0, vx: 0.0, vy: 0.0, dodge_tick: 0, cooldown: 0, dodge_x: 0.0, dodge_y: 0.0, z: 0.0, vz: 0.0 };
        let dodge = InputCommand { move_x: 0.0, move_y: 0.0, flags: INPUT_DODGE, dodge_x: 0.0, dodge_y: 2.0 };
        let idle = InputCommand { move_x: 0.0, move_y: 0.0, flags: 0, dodge_x: 0.0, dodge_y: 0.0 };
        step(&mut state, &dodge, &world);
        assert_eq!({ state.cooldown }, DODGE_COOLDOWN_TICKS as u16);
        for _ in 1..DODGE_TICKS {
            step(&mut state, &idle, &world);
        }
        assert_eq!({ state.dodge_tick }, 0);
        assert!(({ state.y } - DODGE_DISTANCE).abs() < 0.01, "y = {}", { state.y });
        assert_eq!({ state.x }, 0.0);
    }

    // ---- v20 고지대 ----

    fn boxed(name: &str, flags: u8, z_max: f32, x0: f32, x1: f32) -> String {
        format!("obstacle {name} {flags} 0.0 {z_max:.1} 4 {x0:.1} -300.0 {x1:.1} -300.0 {x1:.1} 300.0 {x0:.1} 300.0\n")
    }

    fn walk(state: &mut MoveSimState, world: &World, move_x: f32, flags: u8, ticks: usize) {
        let input = InputCommand { move_x, move_y: 0.0, flags, dodge_x: 0.0, dodge_y: 0.0 };
        for _ in 0..ticks {
            step(state, &input, world);
        }
    }

    fn standing(x: f32, z: f32) -> MoveSimState {
        MoveSimState { x, y: 0.0, vx: 0.0, vy: 0.0, dodge_tick: 0, cooldown: 0, dodge_x: 0.0, dodge_y: 0.0, z, vz: 0.0 }
    }

    /// 40cm 계단 4칸 뒤 200cm 단상. 계단 없는 300cm 벽은 x=1500
    fn stairs_world() -> World {
        let mut text = String::from("version 1\n");
        for k in 0..4 {
            text += &boxed(&format!("Step{k}"), 0, 40.0 * (k + 1) as f32, 100.0 + 100.0 * k as f32, 200.0 + 100.0 * k as f32);
        }
        text += &boxed("Top", 1, 200.0, 500.0, 900.0);
        text += &boxed("Wall", 1, 300.0, 1500.0, 1600.0);
        World::parse(&text).unwrap()
    }

    #[test]
    fn stairs_climb_to_the_platform_and_low_steps_are_not_walls() {
        let world = stairs_world();
        assert!(!world.solid_at(0, 0.0) && world.solid_at(4, 0.0) && !world.solid_at(4, 200.0));
        assert_eq!(world.floor_height(150.0, 0.0, 0.0), 40.0);
        assert_eq!(world.floor_height(650.0, 0.0, 0.0), 0.0, "200cm 윗면은 발 0에서 닿지 않는다");
        let mut state = standing(0.0, 0.0);
        walk(&mut state, &world, 1.0, 0, 90); // 1.5초
        assert!({ state.x } > 520.0, "x = {}", { state.x });
        assert_eq!(({ state.z }, { state.vz }), (200.0, 0.0));
    }

    #[test]
    fn high_platform_without_stairs_is_a_wall() {
        let world = stairs_world();
        let mut state = standing(1300.0, 0.0);
        walk(&mut state, &world, 1.0, 0, 120);
        assert!(({ state.x } - (1500.0 - RADIUS)).abs() < 0.01 && { state.z } == 0.0, "x = {} z = {}", { state.x }, { state.z });
    }

    #[test]
    fn walking_off_a_ledge_falls_with_gravity() {
        let world = stairs_world();
        let mut state = standing(800.0, 200.0);
        let mut fell = false;
        let input = InputCommand { move_x: 1.0, move_y: 0.0, flags: 0, dodge_x: 0.0, dodge_y: 0.0 };
        for _ in 0..120 {
            step(&mut state, &input, &world);
            fell |= { state.vz } < -100.0 && { state.z } > 0.0;
        }
        assert!(fell, "공중에서 떨어지는 틱이 없다");
        assert_eq!(({ state.z }, { state.vz }), (0.0, 0.0));
        assert!({ state.x } > 900.0);
    }

    #[test]
    fn jump_reaches_about_90cm_once_and_lands() {
        let world = World::parse(&format!("version 1\n{}", boxed("Far", 1, 300.0, 90000.0, 90100.0))).unwrap();
        let mut state = standing(0.0, 0.0);
        walk(&mut state, &world, 0.0, INPUT_JUMP, 1);
        assert_eq!({ state.vz }, JUMP_SPEED - GRAVITY * TICK);
        let mut apex = 0f32;
        for _ in 0..30 {
            walk(&mut state, &world, 0.0, INPUT_JUMP, 1); // 공중에서 다시 눌러도 이단 점프 없음
            apex = apex.max(state.z);
        }
        assert!((85.0..95.0).contains(&apex), "apex {apex}");
        walk(&mut state, &world, 0.0, 0, 60);
        assert_eq!(({ state.z }, { state.vz }), (0.0, 0.0));
    }

    #[test]
    fn tor_jump_is_higher_and_sprint_is_faster() {
        // v28 ToR: 점프 약 1.2m·0.8초, 뛰기 750cm/s. 뛰기 비트는 step_scaled(다른 게임)에서 아무 일도 하지 않는다
        let world = World::empty();
        let mut state = standing(0.0, 0.0);
        let jump = InputCommand { move_x: 0.0, move_y: 0.0, flags: INPUT_JUMP, dodge_x: 0.0, dodge_y: 0.0 };
        let (mut apex, mut air) = (0f32, 0);
        for _ in 0..120 {
            step_tor(&mut state, &jump, &world, 1.0);
            apex = apex.max(state.z);
            if { state.z } > 0.0 {
                air += 1;
            } else if air > 0 {
                break;
            }
        }
        assert!((115.0..130.0).contains(&apex), "apex {apex}");
        assert!((44..52).contains(&air), "air ticks {air}");

        let sprint = InputCommand { move_x: 1.0, move_y: 0.0, flags: INPUT_SPRINT, dodge_x: 0.0, dodge_y: 0.0 };
        let (mut tor, mut other) = (standing(0.0, 0.0), standing(0.0, 0.0));
        for _ in 0..120 {
            step_tor(&mut tor, &sprint, &world, 1.0);
            step_scaled(&mut other, &sprint, &world, 1.0);
        }
        assert!(({ tor.vx } - 750.0).abs() < 1.0, "tor vx {}", { tor.vx });
        assert!(({ other.vx } - RUN_SPEED).abs() < 1.0, "other vx {}", { other.vx });
    }

    #[test]
    fn no_step_curb_blocks_even_though_it_is_low() {
        // 플래그 2(오를 수 없음): 30cm 균열 턱. 플래그 3은 엄폐 + 오를 수 없음
        let world = World::parse(&format!("version 1\n{}", boxed("Chasm", 2, 30.0, 100.0, 140.0))).unwrap();
        let chasm = world.obstacle(0).unwrap();
        assert!(chasm.no_step && !chasm.blocking && chasm.solid);
        let mut state = standing(0.0, 0.0);
        walk(&mut state, &world, 1.0, 0, 120);
        assert!(({ state.x } - (100.0 - RADIUS)).abs() < 0.01, "x = {}", { state.x });
    }
}