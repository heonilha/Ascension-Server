//! 명상(v18, 기획 12.05 G6, 팀 계획 T6).
//!
//! - `C_Meditate`(hold 1)을 누르고 있는 동안, 비전투(마지막 공격·피격 뒤 5초)이면 초당 최대 체력의 5%를 회복한다.
//! - 움직이거나(이동 입력·회피), 공격·스킬을 쓰거나, 맞거나, 자기장 밖이거나, 체력이 가득 차면 끝난다.
//! - 죽음·기절·균열 안에서는 쓸 수 없다. 상태는 `S_Meditate`로 방 전체에 알린다(다른 사람 머리 위 "명상").
//! - 회복은 0.5초마다 묶어 `S_HitResult`(Healed)로 보낸다.

use super::{buffer, Room};
use crate::log;
use asc_game::match_rules;
use asc_protocol::*;

/// 비전투로 치는 시간(마지막 공격·피격 뒤)
pub(super) const MEDITATE_COMBAT_MS: u32 = 5_000;
/// 초당 회복(최대 체력 비율)
pub(super) const MEDITATE_HEAL_PER_S: f32 = 0.05;
/// 회복을 묶어 보내는 간격
const SEND_MS: u32 = 500;
/// 이 길이보다 긴 이동 입력은 움직인 것으로 본다(아날로그 흔들림 무시)
pub(super) const MEDITATE_MOVE_DEADZONE: f32 = 0.1;

/// 명상 끝 이유(`S_Meditate.reason`)
pub(super) mod reason {
    pub const STARTED_OR_RELEASED: u8 = 0;
    pub const IN_COMBAT: u8 = 1;
    pub const OUTSIDE_ZONE: u8 = 2;
    pub const MOVED: u8 = 3;
    pub const HIT: u8 = 4;
    pub const FULL: u8 = 5;
    pub const UNAVAILABLE: u8 = 6;
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Meditation {
    last_ms: u32,
    last_send_ms: u32,
    pending: f32,
}

impl Room {
    pub(super) fn meditate_command(&mut self, player_id: u32, packet: &CMeditate, now_ms: u32) {
        let Some(index) = self.find(player_id) else { return };
        if packet.hold == 0 {
            self.stop_meditation(index, reason::STARTED_OR_RELEASED, now_ms);
            return;
        }
        if self.members[index].meditation.is_some() {
            return;
        }
        if let Some(why) = self.meditation_blocked(index, now_ms) {
            self.send_meditate(index, false, why);
            return;
        }
        self.members[index].meditation = Some(Meditation { last_ms: now_ms, last_send_ms: now_ms, pending: 0.0 });
        log!("방 {} 명상 시작: {}", self.team_code, self.members[index].name);
        self.send_meditate(index, true, reason::STARTED_OR_RELEASED);
    }

    /// 지금 명상할 수 없는 이유(없으면 None)
    fn meditation_blocked(&self, index: usize, now_ms: u32) -> Option<u8> {
        let member = &self.members[index];
        if !member.up() || member.rift_gate.is_some() {
            return Some(reason::UNAVAILABLE);
        }
        if member.last_combat_ms.is_some_and(|t| (now_ms.wrapping_sub(t) as i32) < MEDITATE_COMBAT_MS as i32) {
            return Some(if member.last_hurt_ms != 0 && (now_ms.wrapping_sub(member.last_hurt_ms) as i32) < MEDITATE_COMBAT_MS as i32 { reason::HIT } else { reason::IN_COMBAT });
        }
        if self.running(now_ms).is_some() && match_rules::outside_zone(member.position.x, member.position.y, self.zone_radius(now_ms)) {
            return Some(reason::OUTSIDE_ZONE);
        }
        if member.hp >= self.max_hp_of(index, now_ms) {
            return Some(reason::FULL);
        }
        None
    }

    /// 명상 중이면 끝내고 알린다(쌓인 회복은 먼저 보낸다)
    pub(super) fn stop_meditation(&mut self, index: usize, why: u8, now_ms: u32) {
        let Some(m) = self.members[index].meditation.take() else { return };
        if m.pending > 0.0 {
            self.send_hp(index, m.pending, now_ms);
        }
        log!("방 {} 명상 끝: {} (이유 {})", self.team_code, self.members[index].name, why);
        self.send_meditate(index, false, why);
    }

    /// 그 사람이 움직이거나 행동했다(이동 입력·회피·공격·스킬)
    pub(super) fn meditation_interrupted(&mut self, player_id: u32, now_ms: u32) {
        if let Some(index) = self.find(player_id) {
            self.stop_meditation(index, reason::MOVED, now_ms);
        }
    }

    pub(super) fn update_meditation(&mut self, now_ms: u32) {
        for index in 0..self.members.len() {
            let Some(mut m) = self.members[index].meditation else { continue };
            if let Some(why) = self.meditation_blocked(index, now_ms).filter(|&w| w != reason::FULL) {
                self.stop_meditation(index, why, now_ms);
                continue;
            }
            let max = self.max_hp_of(index, now_ms);
            let elapsed = (now_ms.wrapping_sub(m.last_ms) as i32).max(0) as f32 / 1000.0;
            m.last_ms = now_ms;
            let member = &mut self.members[index];
            let heal = (max * MEDITATE_HEAL_PER_S * elapsed).min(max - member.hp).max(0.0);
            member.hp += heal;
            m.pending += heal;
            let full = member.hp >= max;
            if full || now_ms.wrapping_sub(m.last_send_ms) >= SEND_MS {
                if m.pending > 0.0 {
                    self.send_hp(index, m.pending, now_ms);
                }
                m.pending = 0.0;
                m.last_send_ms = now_ms;
            }
            self.members[index].meditation = Some(m);
            if full {
                self.stop_meditation(index, reason::FULL, now_ms);
            }
        }
    }

    fn send_meditate(&self, index: usize, active: bool, why: u8) {
        let mut packet = make::<SMeditate>();
        packet.player_id = self.members[index].player_id;
        packet.active = active as u8;
        packet.reason = why;
        self.broadcast(buffer(&packet));
    }
}
