//! 플레이어 상태이상(v12): 경직·속박·둔화·밀쳐내기. 다른 팀 스킬에 맞았을 때(`resolve`의 Hit) 건다.
//!
//! - 경직(스킬 표 Stagger 초): 이동·회피·공격·스킬 불가, 준비 중인 스킬을 끊는다.
//! - 속박(추가 값 root=1이면 Stagger 초를 속박으로): 이동·회피 불가, 공격·스킬은 된다.
//! - 둔화(slow·slowTime): 이동 입력 길이를 slow 이하로.
//! - 밀쳐내기(knockback cm): 공격 원점에서 먼 쪽으로 서버가 위치를 옮긴다(벽 앞까지). 클라이언트는 확정 상태로 따라온다.
//! - 면역: 슈퍼아머(superArmor=1 스킬 동작 중) → 경직·밀쳐내기, 거대화 → 밀쳐내기.
//!
//! 이동 제한은 서버가 입력에 걸고(`limit_input`), 클라이언트도 `SPlayerStatus`를 받아 같은 제한으로 예측한다.
//! 같은 제한을 두 번 걸어도 결과가 같다(0으로 만들기·길이 상한).

use super::{buffer, ActiveAttack, Member, Room};
use crate::log;
use asc_game::skills::SkillDef;
use asc_movement::{GROUND_Z, INPUT_DODGE, INPUT_JUMP, INPUT_SPRINT, RADIUS};
use asc_protocol::*;

/// 밀쳐낼 때 벽과 남길 거리(돌진과 같은 몸 반경)
const PUSH_BODY: f32 = 40.0;

/// 스킬 하나가 맞은 플레이어에게 거는 효과
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Effects {
    pub stun_ms: u32,
    pub root_ms: u32,
    /// 이동 입력 길이 상한(0 = 둔화 없음)
    pub slow: f32,
    pub slow_ms: u32,
    pub knockback: f32,
}

impl Effects {
    pub fn of(def: &SkillDef) -> Effects {
        let root = def.param("root", 0.0) > 0.0;
        let slow = def.param("slow", 1.0);
        Effects {
            stun_ms: if root { 0 } else { def.stagger_ms },
            root_ms: if root { def.stagger_ms } else { 0 },
            slow: if slow < 1.0 { slow.max(0.0) } else { 0.0 },
            slow_ms: (def.param("slowTime", 0.0) * 1000.0) as u32,
            knockback: def.param("knockback", 0.0),
        }
    }
    pub fn any(&self) -> bool {
        self.stun_ms > 0 || self.root_ms > 0 || (self.slow > 0.0 && self.slow_ms > 0) || self.knockback > 0.0
    }
}

pub(super) fn active(until: u32, now_ms: u32) -> bool {
    until != 0 && (until.wrapping_sub(now_ms) as i32) > 0
}

fn later(a: u32, b: u32) -> u32 {
    if a == 0 || (b.wrapping_sub(a) as i32) > 0 {
        b
    } else {
        a
    }
}

/// 상태이상에 맞게 이동 입력을 줄인다(서버 권한). 클라이언트도 같은 계산으로 예측한다.
pub(super) fn limit_input(member: &Member, command: &InputCommand, now_ms: u32) -> InputCommand {
    let mut out = *command;
    if member.downed.is_some() {
        // 기절(v15): 기어가기(입력 30%), 회피·점프·뛰기 불가. 클라이언트도 S_DownedState를 받아 같은 제한으로 예측한다
        out.flags &= !(INPUT_DODGE | INPUT_JUMP | INPUT_SPRINT);
        let (x, y) = ({ out.move_x }, { out.move_y });
        let length = (x * x + y * y).sqrt();
        let cap = super::downed::DOWNED_MOVE;
        if length.is_finite() && length > cap {
            out.move_x = x * cap / length;
            out.move_y = y * cap / length;
        }
        return out;
    }
    if active(member.stun_until_ms, now_ms) || active(member.root_until_ms, now_ms) {
        out.move_x = 0.0;
        out.move_y = 0.0;
        out.flags &= !(INPUT_DODGE | INPUT_JUMP | INPUT_SPRINT);
    } else if active(member.slow_until_ms, now_ms) {
        let (x, y) = ({ out.move_x }, { out.move_y });
        let length = (x * x + y * y).sqrt();
        if length.is_finite() && length > member.slow_factor {
            let scale = member.slow_factor / length;
            out.move_x = x * scale;
            out.move_y = y * scale;
        }
    }
    out
}

impl Room {
    pub(super) fn stunned(&self, index: usize, now_ms: u32) -> bool {
        active(self.members[index].stun_until_ms, now_ms)
    }

    /// 회피 가능한가(경직·속박 중에는 불가)
    pub(super) fn can_dodge(&self, index: usize, now_ms: u32) -> bool {
        let member = &self.members[index];
        !active(member.stun_until_ms, now_ms) && !active(member.root_until_ms, now_ms)
    }

    fn send_status(&self, index: usize, kind: StatusKind, until_ms: u32, factor: f32) {
        let member = &self.members[index];
        let mut packet = make::<SPlayerStatus>();
        packet.target_id = member.player_id;
        packet.kind = kind.raw();
        packet.until_server_ms = until_ms;
        packet.factor = factor;
        packet.x = member.position.x;
        packet.y = member.position.y;
        self.broadcast(buffer(&packet));
    }

    /// 스킬에 맞은 플레이어에게 효과를 건다(resolve가 Hit이고 살아 있을 때 부른다)
    pub(super) fn apply_effects(&mut self, index: usize, attack: &ActiveAttack, now_ms: u32) {
        let effects = attack.effects;
        if !effects.any() || self.members[index].dead {
            return;
        }
        let armored = active(self.members[index].super_armor_until_ms, now_ms);
        let giant = active(self.members[index].giant_until_ms, now_ms);
        let player_id = self.members[index].player_id;
        if effects.stun_ms > 0 && !armored {
            let until = later(self.members[index].stun_until_ms, now_ms + effects.stun_ms);
            self.members[index].stun_until_ms = until;
            self.members[index].skill_action_until_ms = later(self.members[index].skill_action_until_ms, until);
            self.members[index].interrupt_ms = now_ms;
            self.members[index].interrupt_tag = self.next_skill_tag;
            self.cancel_skills(player_id, now_ms); // 준비 중인 스킬이 끊긴다
            log!("방 {} 경직: {} {}ms", self.team_code, self.members[index].name, effects.stun_ms);
            self.send_status(index, StatusKind::Stun, until, 0.0);
        }
        if effects.root_ms > 0 {
            let until = later(self.members[index].root_until_ms, now_ms + effects.root_ms);
            self.members[index].root_until_ms = until;
            log!("방 {} 속박: {} {}ms", self.team_code, self.members[index].name, effects.root_ms);
            self.send_status(index, StatusKind::Root, until, 0.0);
        }
        if effects.slow > 0.0 && effects.slow_ms > 0 {
            let member = &mut self.members[index];
            // 더 강한 둔화가 이긴다. 같은 세기면 늦게 끝나는 쪽
            if !active(member.slow_until_ms, now_ms) || effects.slow <= member.slow_factor {
                member.slow_factor = effects.slow;
                member.slow_until_ms = later(if active(member.slow_until_ms, now_ms) { member.slow_until_ms } else { 0 }, now_ms + effects.slow_ms);
            }
            let (until, factor) = (member.slow_until_ms, member.slow_factor);
            self.send_status(index, StatusKind::Slow, until, factor);
        }
        if effects.knockback > 0.0 && !armored && !giant {
            self.knock_back(index, attack, effects.knockback, now_ms);
        }
    }

    /// 공격 원점에서 먼 쪽으로 밀어낸다(10cm씩, 벽 앞에서 멈춘다)
    fn knock_back(&mut self, index: usize, attack: &ActiveAttack, distance: f32, now_ms: u32) {
        let p = self.members[index].position;
        let (mut dx, mut dy) = (p.x - attack.origin.x, p.y - attack.origin.y);
        let length = (dx * dx + dy * dy).sqrt();
        if length < 1.0 {
            let radians = attack.yaw.to_radians();
            (dx, dy) = (radians.cos(), radians.sin());
        } else {
            (dx, dy) = (dx / length, dy / length);
        }
        let mut moved = 0.0f32;
        while moved + 10.0 <= distance {
            let next = Vec3 { x: p.x + dx * (moved + 10.0), y: p.y + dy * (moved + 10.0), z: GROUND_Z };
            if self.options.map.as_ref().is_some_and(|map| map.blocked(next, PUSH_BODY)) {
                break;
            }
            moved += 10.0;
        }
        let (mut x, mut y) = (p.x + dx * moved, p.y + dy * moved);
        if self.options.map.is_none() {
            // 지형을 끈 시험 실행: 맵 범위만 지킨다(input과 같다)
            x = x.clamp(-super::ARENA_HALF_WIDTH + RADIUS, super::ARENA_HALF_WIDTH - RADIUS);
            y = y.clamp(-super::ARENA_HALF_DEPTH + RADIUS, super::ARENA_HALF_DEPTH - RADIUS);
        }
        let member = &mut self.members[index];
        member.sim.x = x;
        member.sim.y = y;
        member.sim.vx = 0.0;
        member.sim.vy = 0.0;
        member.position = Vec3 { x: member.sim.x, y: member.sim.y, z: GROUND_Z };
        member.velocity = Vec3 { x: 0.0, y: 0.0, z: 0.0 };
        member.dirty = true;
        member.ack_dirty = true;
        member.history.push_back(super::PositionSample { server_ms: now_ms, position: member.position });
        log!("방 {} 밀쳐냄: {} {:.0}cm", self.team_code, member.name, moved);
        self.send_status(index, StatusKind::Knockback, now_ms, 0.0);
    }

    /// 시전자가 경직되어 끊긴 스킬 공격인가(경직 전에 시전했고 판정이 경직 뒤)
    pub(super) fn interrupted(&self, attack: &ActiveAttack) -> bool {
        self.find(attack.attacker_id).is_some_and(|i| {
            let m = &self.members[i];
            m.interrupt_tag != 0 && attack.skill_tag < m.interrupt_tag && (attack.hit_ms.wrapping_sub(m.interrupt_ms) as i32) > 0
        })
    }

    /// 새 삶: 상태이상을 모두 지운다
    pub(super) fn clear_status(&mut self, index: usize) {
        let member = &mut self.members[index];
        member.stun_until_ms = 0;
        member.root_until_ms = 0;
        member.slow_until_ms = 0;
        member.slow_factor = 1.0;
        member.super_armor_until_ms = 0;
        member.interrupt_ms = 0;
        member.interrupt_tag = 0;
    }
}
