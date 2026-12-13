//! 플레이어끼리 겹치지 않기(`--player-collision 1`, ToR 대전장).
//!
//! 공용 이동 코드(`AscensionMovement.h`의 Step)는 장애물만 안다. 서버는 틱마다 입력을 모두 처리한 뒤, 몸(반지름 32cm)이
//! 겹친 두 사람을 겹친 만큼 반씩 서로 밀어낸다. 밀린 자리는 다음 `S_MoveAck` 확정 상태로 클라이언트에 간다.
//! 클라이언트 예측도 같은 규칙(자기 몫 절반)을 써서 대부분 보정 없이 맞는다.
//!
//! - 구르기 중(dodge_tick > 0)인 사람은 통과한다(데모 회피 = 몸을 빠져나가는 동작).
//! - 죽은 사람·균열 안/밖이 다른 사람은 무시한다. 기절한 사람은 몸이 있다.
//! - 밀린 자리가 벽·장애물이면 그 사람은 밀리지 않는다(벽을 뚫지 않는다).

use super::Room;
use asc_movement::{GROUND_Z, RADIUS};
use asc_protocol::Vec3;

/// 두 사람 중심 사이 최소 거리
pub(super) const BODY_GAP: f32 = 2.0 * RADIUS;

impl Room {
    pub(super) fn separate_players(&mut self) {
        if !self.options.player_collision {
            return;
        }
        let n = self.members.len();
        for i in 0..n {
            for j in (i + 1)..n {
                let (a, b) = (&self.members[i], &self.members[j]);
                if a.dead || b.dead || a.rift_gate.is_some() != b.rift_gate.is_some() || { a.sim.dodge_tick } > 0 || { b.sim.dodge_tick } > 0 {
                    continue;
                }
                let (dx, dy) = ({ b.sim.x } - { a.sim.x }, { b.sim.y } - { a.sim.y });
                let distance = dx.hypot(dy);
                if distance >= BODY_GAP {
                    continue;
                }
                // 완전히 겹쳤으면 번호 순서로 정한 방향(양쪽 클라이언트가 같은 결과를 내도록 x축)
                let (nx, ny) = if distance > 0.01 { (dx / distance, dy / distance) } else { (1.0, 0.0) };
                let half = (BODY_GAP - distance) * 0.5;
                self.nudge(i, -nx * half, -ny * half);
                self.nudge(j, nx * half, ny * half);
            }
        }
    }

    /// 한 사람을 (dx, dy)만큼 옮긴다(벽이면 그대로)
    fn nudge(&mut self, index: usize, dx: f32, dy: f32) {
        let member = &self.members[index];
        let (x, y) = ({ member.sim.x } + dx, { member.sim.y } + dy);
        let center_z = GROUND_Z + { member.sim.z }; // 캡슐 중심(지면에서 GROUND_Z)
        if let Some(map) = &self.options.map {
            if map.blocked(Vec3 { x, y, z: center_z }, RADIUS) {
                return;
            }
        }
        let member = &mut self.members[index];
        member.sim.x = x;
        member.sim.y = y;
        member.position.x = x;
        member.position.y = y;
        member.dirty = true;
        member.ack_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::BODY_GAP;

    #[test]
    fn gap_is_two_bodies() {
        assert_eq!(BODY_GAP, 64.0);
    }
}
