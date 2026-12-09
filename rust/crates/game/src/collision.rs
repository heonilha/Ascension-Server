//! 서버 충돌 지형: 클라이언트 맵의 막히는 구조물을 2D 볼록 다각형 + 높이 범위로 들고 있는다.
//!
//! 데이터는 클라이언트 저장소의 `Scripts/ExportServerCollision.py`가 실제 맵 액터에서 뽑은
//! `data/CombatLab.txt`다(손으로 고치지 않는다). 파일 해석과 점-다각형 거리 계산은 클라이언트와 같은
//! C++ 코드(`asc-movement`의 FFI)를 쓰고, 이 파일은 그 위의 서버 전용 판정(공격 엄폐, 몬스터 이동)이다.
//!
//! 서버 시작 때 한 번 읽고 이후에는 읽기만 하므로 여러 방에서 동시에 써도 된다(`Arc<CollisionMap>`).

use asc_movement::{Vec2, World, HALF_HEIGHT};
use asc_protocol::Vec3;
use std::path::Path;

struct Obstacle {
    /// 윗면이 계단 높이(45cm)보다 높다. 공격 엄폐 판정용
    blocking: bool,
    /// 이동에서 단단한 장애물(낮은 받침 포함)
    solid: bool,
    z_min: f32,
    z_max: f32,
    polygon: Vec<Vec2>,
    // 경계 상자(먼 장애물을 빨리 건너뛴다)
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl Obstacle {
    /// 오를 수 없고, 캡슐 높이 범위와 겹치는 장애물만 막는다(머리 위 상인방·제단 덮개는 통과).
    fn relevant(&self, center_z: f32) -> bool {
        self.blocking && self.z_min < center_z + HALF_HEIGHT && self.z_max > center_z - HALF_HEIGHT
    }

    fn outside_bounds(&self, p: Vec2, radius: f32) -> bool {
        p.x < self.min_x - radius || p.x > self.max_x + radius || p.y < self.min_y - radius || p.y > self.max_y + radius
    }
}

/// 맵 배치 표식(`area <kind> <index> <x> <y> <radius>` 줄): 풀숲·캠프·균열 입구·균열 전투장. 막지 않는다.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    pub kind: String,
    pub index: u32,
    pub x: f32,
    pub y: f32,
    pub radius: f32,
}

impl Area {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        (x - self.x).hypot(y - self.y) <= self.radius
    }
}

pub struct CollisionMap {
    world: World,
    obstacles: Vec<Obstacle>,
    areas: Vec<Area>,
    grid: Grid,
}

/// 2km 맵(v22)의 장애물 수천 개를 매번 다 훑지 않도록, 경계 상자가 걸치는 10m 칸마다 장애물 번호를 적어 둔다.
/// 판정 결과는 전부 훑을 때와 같다(경계 상자로 거르던 장애물을 미리 빼 둘 뿐이다).
const GRID_CELL: f32 = 1000.0;

struct Grid {
    x0: f32,
    y0: f32,
    nx: i32,
    ny: i32,
    cells: Vec<Vec<u32>>,
}

impl Grid {
    fn build(obstacles: &[Obstacle]) -> Grid {
        let (mut x0, mut y0, mut x1, mut y1) = (0f32, 0f32, 0f32, 0f32);
        for o in obstacles {
            x0 = x0.min(o.min_x);
            y0 = y0.min(o.min_y);
            x1 = x1.max(o.max_x);
            y1 = y1.max(o.max_y);
        }
        let nx = ((x1 - x0) / GRID_CELL).floor() as i32 + 1;
        let ny = ((y1 - y0) / GRID_CELL).floor() as i32 + 1;
        let mut grid = Grid { x0, y0, nx, ny, cells: vec![Vec::new(); (nx * ny) as usize] };
        for (index, o) in obstacles.iter().enumerate() {
            let (ax, ay, bx, by) = grid.range(o.min_x, o.min_y, o.max_x, o.max_y);
            for cy in ay..=by {
                for cx in ax..=bx {
                    grid.cells[(cy * nx + cx) as usize].push(index as u32);
                }
            }
        }
        grid
    }

    /// 사각형이 걸치는 칸 범위(격자 안으로 자른다). 사각형이 격자 밖이면 빈 범위.
    fn range(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> (i32, i32, i32, i32) {
        let cell = |v: f32, origin: f32| ((v - origin) / GRID_CELL).floor() as i32;
        let (ax, bx) = (cell(min_x, self.x0).max(0), cell(max_x, self.x0).min(self.nx - 1));
        let (ay, by) = (cell(min_y, self.y0).max(0), cell(max_y, self.y0).min(self.ny - 1));
        (ax, ay, bx, by)
    }

    /// 사각형과 겹칠 수 있는 장애물마다 `f`를 부른다. `f`가 true를 돌려주면 멈추고 true. 한 장애물이 여러 번 올 수 있다.
    fn any(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32, mut f: impl FnMut(usize) -> bool) -> bool {
        let (ax, ay, bx, by) = self.range(min_x, min_y, max_x, max_y);
        for cy in ay..=by {
            for cx in ax..=bx {
                if self.cells[(cy * self.nx + cx) as usize].iter().any(|&index| f(index as usize)) {
                    return true;
                }
            }
        }
        false
    }

    /// 사각형과 겹칠 수 있는 장애물 번호(중복 없음, 번호 순 = 전부 훑을 때와 같은 순서)
    fn collect(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32, out: &mut Vec<usize>) {
        out.clear();
        self.any(min_x, min_y, max_x, max_y, |index| {
            out.push(index);
            false
        });
        out.sort_unstable();
        out.dedup();
    }
}

fn flat(v: Vec3) -> Vec2 {
    Vec2 { x: v.x, y: v.y }
}

fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

fn sub(a: Vec2, b: Vec2) -> Vec2 {
    Vec2 { x: a.x - b.x, y: a.y - b.y }
}

impl CollisionMap {
    /// 파일을 읽는다. 형식이 틀리면 이유를 돌려준다.
    pub fn load(path: &Path) -> Result<CollisionMap, String> {
        let text = std::fs::read_to_string(path).map_err(|_| format!("{} 파일을 열 수 없음", path.display()))?;
        Self::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
    }

    /// 충돌 파일 내용을 읽는다.
    pub fn parse(text: &str) -> Result<CollisionMap, String> {
        let world = World::parse(text)?;
        let mut obstacles = Vec::with_capacity(world.obstacle_count());
        for o in world.obstacles() {
            // 반시계 볼록 다각형인지 확인한다(판정 코드가 이 가정을 쓴다).
            let n = o.polygon.len();
            for i in 0..n {
                let (a, b, c) = (o.polygon[i], o.polygon[(i + 1) % n], o.polygon[(i + 2) % n]);
                if cross(sub(b, a), sub(c, b)) < -1e-3 {
                    return Err(format!("{}이 반시계 볼록 다각형이 아님", o.name));
                }
            }
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (1e30f32, 1e30f32, -1e30f32, -1e30f32);
            for v in o.polygon {
                min_x = min_x.min(v.x);
                min_y = min_y.min(v.y);
                max_x = max_x.max(v.x);
                max_y = max_y.max(v.y);
            }
            obstacles.push(Obstacle {
                blocking: o.blocking,
                solid: o.solid,
                z_min: o.z_min,
                z_max: o.z_max,
                polygon: o.polygon.to_vec(),
                min_x,
                min_y,
                max_x,
                max_y,
            });
        }
        let mut areas = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let mut words = line.split_whitespace();
            if words.next() != Some("area") {
                continue;
            }
            let fields: Vec<&str> = words.collect();
            let bad = || format!("area 줄 {}", number + 1);
            if fields.len() != 5 {
                return Err(bad());
            }
            let number = |i: usize| fields[i].parse::<f32>().map_err(|_| bad());
            areas.push(Area { kind: fields[0].to_string(), index: fields[1].parse().map_err(|_| bad())?, x: number(2)?, y: number(3)?, radius: number(4)? });
        }
        areas.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.index.cmp(&b.index)));
        let grid = Grid::build(&obstacles);
        Ok(CollisionMap { world, obstacles, areas, grid })
    }

    /// 배치 표식 중 `kind` 종류(번호 순)
    pub fn areas(&self, kind: &str) -> impl Iterator<Item = &Area> {
        let kind = kind.to_string();
        self.areas.iter().filter(move |a| a.kind == kind)
    }

    /// 이동 계산(`asc_movement::step`)에 넘기는 지형.
    pub fn world(&self) -> &World {
        &self.world
    }

    pub fn obstacle_count(&self) -> usize {
        self.obstacles.len()
    }

    fn distance(&self, index: usize, p: Vec2) -> f32 {
        self.world.signed_distance(index, p).0
    }

    /// 이동에서 단단한 장애물(낮은 받침 포함)까지 가장 가까운 거리(안쪽이면 음수). 단단한 장애물이 없으면 아주 큰 값.
    pub fn solid_clearance(&self, p: Vec2) -> f32 {
        let mut best = 1e9f32;
        for (index, o) in self.obstacles.iter().enumerate() {
            if o.solid {
                best = best.min(self.distance(index, p));
            }
        }
        best
    }

    /// 이동에서 단단한 장애물과 반지름 `radius` 원이 겹치는가. 몬스터 이동·생성 위치 검사용.
    pub fn solid_overlap(&self, p: Vec2, radius: f32) -> bool {
        self.grid.any(p.x - radius, p.y - radius, p.x + radius, p.y + radius, |index| {
            let o = &self.obstacles[index];
            !o.outside_bounds(p, radius) && o.solid && self.distance(index, p) < radius
        })
    }

    /// 원을 단단한 장애물 밖으로 밀어낸다. 밀렸으면 true.
    pub fn push_out_solid(&self, p: &mut Vec2, radius: f32) -> bool {
        let mut moved = false;
        let mut near = Vec::new();
        for _ in 0..4 {
            let mut pushed = false;
            // 한 번 밀리면 최대 반지름만큼 움직이므로 2배 범위의 후보를 모은다
            self.grid.collect(p.x - radius * 3.0, p.y - radius * 3.0, p.x + radius * 3.0, p.y + radius * 3.0, &mut near);
            for &index in &near {
                let o = &self.obstacles[index];
                if o.outside_bounds(*p, radius) || !o.solid {
                    continue;
                }
                let (d, normal) = self.world.signed_distance(index, *p);
                if d >= radius {
                    continue;
                }
                p.x += normal.x * (radius - d);
                p.y += normal.y * (radius - d);
                pushed = true;
                moved = true;
            }
            if !pushed {
                break;
            }
        }
        moved
    }

    fn segment_hits(&self, index: usize, a: Vec2, b: Vec2) -> bool {
        if self.distance(index, a) <= 0.0 || self.distance(index, b) <= 0.0 {
            return true;
        }
        let polygon = &self.obstacles[index].polygon;
        let d = sub(b, a);
        for i in 0..polygon.len() {
            let p = polygon[i];
            let e = sub(polygon[(i + 1) % polygon.len()], p);
            let denominator = cross(d, e);
            if denominator.abs() < 1e-6 {
                continue; // 평행
            }
            let ap = sub(p, a);
            let (t, u) = (cross(ap, e) / denominator, cross(ap, d) / denominator);
            if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
                return true;
            }
        }
        false
    }

    /// 캡슐 중심이 반지름 `radius` 원으로 오를 수 없는 장애물과 겹치는가(머리 위 구조물·낮은 받침 제외).
    pub fn blocked(&self, center: Vec3, radius: f32) -> bool {
        let (p, z) = (flat(center), center.z);
        // 경계 상자 밖은 거리가 반지름보다 멀다(결과는 같고 큰 맵에서 빠르다)
        self.grid.any(p.x - radius, p.y - radius, p.x + radius, p.y + radius, |index| {
            let o = &self.obstacles[index];
            !o.outside_bounds(p, radius) && o.relevant(z) && self.distance(index, p) < radius
        })
    }

    /// `from` → `to`로 반지름 `radius` 원을 밀었을 때 장애물에 걸리는가.
    pub fn sweep_blocked(&self, from: Vec3, to: Vec3, radius: f32) -> bool {
        // 10cm 간격으로 원을 놓아 본다. 반지름보다 촘촘하므로 얇은 벽도 건너뛰지 못한다.
        let (from_x, from_y, from_z, to_x, to_y, to_z) = (from.x, from.y, from.z, to.x, to.y, to.z);
        let distance = (to_x - from_x).hypot(to_y - from_y);
        let steps = ((distance / 10.0).ceil() as i32).max(1);
        (1..=steps).any(|i| {
            let t = i as f32 / steps as f32;
            self.blocked(Vec3 { x: from_x + (to_x - from_x) * t, y: from_y + (to_y - from_y) * t, z: from_z + (to_z - from_z) * t }, radius)
        })
    }

    /// v20: (x, y)의 맨 위 바닥 높이(지면 0, 단상 윗면). 투사체가 지나가는 곳의 높이를 잡을 때 쓴다.
    pub fn surface_height(&self, x: f32, y: f32) -> f32 {
        self.world.floor_height(x, y, 1.0e5)
    }

    /// 선분이 볼록 다각형 안에 있는 구간 [t0, t1](0~1). Cyrus-Beck. 반시계 다각형.
    fn inside_interval(&self, index: usize, a: Vec2, b: Vec2) -> Option<(f32, f32)> {
        let polygon = &self.obstacles[index].polygon;
        let d = sub(b, a);
        let (mut t0, mut t1) = (0f32, 1f32);
        for i in 0..polygon.len() {
            let p = polygon[i];
            let e = sub(polygon[(i + 1) % polygon.len()], p);
            let (num, den) = (cross(e, sub(a, p)), cross(e, d));
            if den.abs() < 1e-9 {
                if num < 0.0 {
                    return None;
                }
            } else if den > 0.0 {
                t0 = t0.max(-num / den);
            } else {
                t1 = t1.min(-num / den);
            }
        }
        (t0 <= t1).then_some((t0, t1))
    }

    /// 두 점(캡슐 중심 높이) 사이 시야가 막혔는가(공격이 기둥 너머로 닿지 않게). 엄폐 장애물만 본다.
    /// 두 점 높이가 같으면 그 높이의 캡슐 범위(±88cm)로 본다. v20: 높이가 다르면 두 점을 잇는 선이 장애물 위를 지나는
    /// 구간의 높이가 장애물 높이 범위와 겹칠 때만 막는다(단상에서 낮은 엄폐물 너머로 쏘기, 아래에서는 단상 가장자리가 엄폐).
    pub fn line_blocked(&self, from: Vec3, to: Vec3) -> bool {
        let (z0, z1) = (from.z, to.z);
        let (a, b) = (flat(from), flat(to));
        let (min_x, max_x, min_y, max_y) = (a.x.min(b.x), a.x.max(b.x), a.y.min(b.y), a.y.max(b.y));
        self.grid.any(min_x, min_y, max_x, max_y, |index| {
            let o = &self.obstacles[index];
            // 선분의 경계 상자와 겹치지 않는 장애물은 맞을 수 없다
            if o.max_x < min_x || o.min_x > max_x || o.max_y < min_y || o.min_y > max_y {
                return false;
            }
            if z0 == z1 {
                return o.relevant(z0) && self.segment_hits(index, a, b);
            }
            if !o.blocking || !self.segment_hits(index, a, b) {
                return false;
            }
            let (t0, t1) = self.inside_interval(index, a, b).unwrap_or((0.0, 1.0));
            let (za, zb) = (z0 + (z1 - z0) * t0, z0 + (z1 - z0) * t1);
            za.min(zb) < o.z_max && za.max(zb) > o.z_min
        })
    }
}

impl std::fmt::Debug for CollisionMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CollisionMap").field("obstacles", &self.obstacles.len()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_clockwise_polygon() {
        let clockwise = "version 1\nobstacle Bad 1 0.0 300.0 4 0.0 0.0 0.0 100.0 100.0 100.0 100.0 0.0\n";
        assert!(CollisionMap::parse(clockwise).unwrap_err().contains("Bad"));
    }

    /// v20: 300cm 단상(x 0~1000)과 그 앞 120cm 낮은 엄폐물(x 1500~1560)
    fn high_ground() -> CollisionMap {
        CollisionMap::parse(
            "version 1\nobstacle Top 1 0.0 300.0 4 0.0 -500.0 1000.0 -500.0 1000.0 500.0 0.0 500.0\n\
             obstacle Cover 1 0.0 120.0 4 1500.0 -200.0 1560.0 -200.0 1560.0 200.0 1500.0 200.0\n",
        )
        .unwrap()
    }

    #[test]
    fn high_ground_shoots_over_low_cover_and_the_ledge_covers_from_below() {
        let map = high_ground();
        let center = |x: f32, feet: f32| Vec3 { x, y: 0.0, z: feet + 90.0 };
        // 평지끼리: 낮은 엄폐물이 막는다(예전과 같음)
        assert!(map.line_blocked(center(1200.0, 0.0), center(2000.0, 0.0)));
        // 단상 가장자리(x 950)에서 엄폐물 뒤(x 2300)로: 엄폐물 위로 지나간다
        assert!(!map.line_blocked(center(950.0, 300.0), center(2300.0, 0.0)));
        // 엄폐물에 바짝 붙은 대상(x 1600)은 여전히 가린다
        assert!(map.line_blocked(center(950.0, 300.0), center(1600.0, 0.0)));
        // 아래(x 1300)에서 단상 깊숙이(x 300) 선 사람: 단상 가장자리가 가린다. 가장자리 사람(x 950)은 보인다
        assert!(map.line_blocked(center(1300.0, 0.0), center(300.0, 300.0)));
        assert!(!map.line_blocked(center(1300.0, 0.0), center(950.0, 300.0)));
        assert_eq!(map.surface_height(500.0, 0.0), 300.0);
        assert_eq!(map.surface_height(1200.0, 0.0), 0.0);
    }

    #[test]
    fn missing_file_is_reported() {
        assert!(CollisionMap::load(Path::new("no/such/file.txt")).unwrap_err().contains("열 수 없음"));
    }
}
