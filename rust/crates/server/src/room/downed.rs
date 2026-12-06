//! 기절·살리기(v15, 기획 12.05 D-17 통합안 U).
//!
//! - 매치 1~4라운드 진행 중, 균열 밖에서 HP가 0이 되면 바로 죽지 않고 **기절**한다. 같은 팀에 서 있는 사람(살아 있고
//!   기절하지 않았고 균열 밖)이 없으면 기절하지 않고 바로 죽는다(전멸).
//! - 기절: 1~3라운드 10초, 4라운드 15초. 자기장 밖이면 2배로 빨리 준다(제안 R-4). 이동 입력 30%, 공격·스킬·회피 불가,
//!   몬스터가 노리지 않는다(범위 공격에는 맞는다).
//! - 확인 사살: 기절 중 받은 피해가 `FINISH_HP`에 이르면 죽는다. 처치 보상(경험치·인간 학살자)은 죽는 순간에 준다.
//!   기절 시간이 끝나 죽으면 기절시킨 플레이어가 받는다.
//! - 살리기(`C_Revive`): 같은 팀이 2m 안에서 4초 채널링. 살리는 사람이 맞거나, 공격·스킬·회피를 하거나, 멀어지면 취소.
//!   끝나면 최대 체력 30%로 일어난다.
//! - 팀 전원이 기절·사망이면 기절한 팀원도 모두 죽는다.
//! - 균열·시작 전(대기·카운트다운)·연습 방은 지금처럼 바로 죽는다.
//!
//! 시간은 데모 시간 배율(`--match-time-scale`)을 받지 않는다: 살리기 4초가 1초 안으로 줄면 할 수 없기 때문이다.

use super::{buffer, Member, Room, Stage};
use crate::log;
use asc_game::match_rules;
use asc_protocol::*;

/// 1~3라운드 기절 시간
pub(super) const DOWNED_MS: u32 = 10_000;
/// 4라운드 기절 시간(제안 수치)
pub(super) const DOWNED_FINAL_MS: u32 = 15_000;
/// 확인 사살까지 받아야 하는 피해(임시)
pub(super) const FINISH_HP: f32 = 100.0;
/// 살리기 채널링
pub(super) const REVIVE_MS: u32 = 4_000;
/// 살리기 거리(2m + 몸 두께 여유). 시작할 때 이 안, 채널링 중 `REVIVE_KEEP`을 넘으면 취소
pub(super) const REVIVE_RANGE: f32 = 250.0;
pub(super) const REVIVE_KEEP: f32 = 320.0;
/// 일어날 때 최대 체력 비율
pub(super) const REVIVE_HP_RATIO: f32 = 0.3;
/// 기절 중 이동 입력 상한(기어가기)
pub(super) const DOWNED_MOVE: f32 = 0.3;
/// 기절 중 상태 알림 주기
const SEND_INTERVAL_MS: u32 = 500;

#[derive(Clone, Copy, Debug)]
pub(super) struct Downed {
    /// 기절이 끝날 때까지 남은 시간(자기장 밖이면 2배로 준다)
    pub bleed_left_ms: f32,
    pub last_ms: u32,
    /// 기절시킨 플레이어(0 = 몬스터·자기장)와 원인. 기절 시간이 끝나 죽을 때 쓴다
    pub attacker_id: u32,
    pub cause: DeathCause,
    pub finish_left: f32,
    /// (살리는 사람, 시작 시각)
    pub reviver: Option<(u32, u32)>,
    pub next_send_ms: u32,
}

impl Member {
    /// 서 있다: 살아 있고 기절하지 않았다
    pub(super) fn up(&self) -> bool {
        !self.dead && self.downed.is_none()
    }
}

impl Room {
    pub(super) fn is_downed(&self, index: usize) -> bool {
        self.members[index].downed.is_some()
    }

    /// 이 사람이 HP 0이 되면 기절하는가(죽지 않고)
    fn can_go_down(&self, index: usize, now_ms: u32) -> bool {
        let member = &self.members[index];
        if self.mode != RoomMode::Match || member.rift_gate.is_some() || self.running(now_ms).is_none() {
            return false;
        }
        // 같은 팀에 서 있는 사람이 있어야 살릴 수 있다
        self.members.iter().any(|m| m.player_id != member.player_id && m.team == member.team && m.up() && m.rift_gate.is_none())
    }

    fn send_downed(&self, index: usize, now_ms: u32) {
        let member = &self.members[index];
        let mut packet = make::<SDownedState>();
        packet.player_id = member.player_id;
        match member.downed {
            Some(d) => {
                packet.phase = if d.reviver.is_some() { DownedPhase::Reviving } else { DownedPhase::Downed }.raw();
                packet.bleed_left_ms = d.bleed_left_ms.max(0.0) as u32;
                packet.finish_left = d.finish_left.max(0.0);
                packet.attacker_id = d.attacker_id;
                if let Some((reviver, start)) = d.reviver {
                    packet.reviver_id = reviver;
                    packet.revive_progress = (since(now_ms, start) as f32 / REVIVE_MS as f32).clamp(0.0, 1.0);
                }
            }
            None => packet.phase = DownedPhase::Up.raw(),
        }
        self.broadcast(buffer(&packet));
    }

    /// HP가 0이 됐다(피해 판정·자기장): 기절하거나 죽는다. 죽으면 true.
    /// `check`가 거짓이면 승패 확인을 부른 쪽이 한다(같은 틱에 여러 명이 죽을 때).
    pub(super) fn hp_zero(&mut self, index: usize, cause: DeathCause, killer_id: u32, now_ms: u32, check: bool) -> bool {
        if self.can_go_down(index, now_ms) {
            self.go_down(index, cause, killer_id, now_ms);
            return false;
        }
        self.downed_death(index, cause, killer_id, now_ms, check);
        true
    }

    fn go_down(&mut self, index: usize, cause: DeathCause, attacker_id: u32, now_ms: u32) {
        let round = self.running(now_ms).map_or(1, |(phase, _)| phase.round);
        let player_id = self.members[index].player_id;
        let member = &mut self.members[index];
        member.hp = 0.0;
        member.downed = Some(Downed {
            bleed_left_ms: if round >= 4 { DOWNED_FINAL_MS } else { DOWNED_MS } as f32,
            last_ms: now_ms,
            attacker_id,
            cause,
            finish_left: FINISH_HP,
            reviver: None,
            next_send_ms: now_ms + SEND_INTERVAL_MS,
        });
        member.skill_action_until_ms = now_ms;
        member.gate_hold = None;
        log!("방 {} 기절: {} (팀 {}, 원인 {:?}, 기절시킨 사람 {})", self.team_code, member.name, member.team, cause, attacker_id);
        self.cancel_skills(player_id, now_ms); // 준비 중인 스킬이 끊긴다
        self.cancel_revives_by(player_id, now_ms); // 살리던 중이었으면 취소
        self.send_downed(index, now_ms);
    }

    /// 기절 중 받은 피해(확인 사살). 죽으면 true
    pub(super) fn hit_downed(&mut self, index: usize, damage: f32, cause: DeathCause, killer_id: u32, now_ms: u32) -> bool {
        let Some(downed) = self.members[index].downed.as_mut() else { return false };
        downed.finish_left -= damage;
        if downed.finish_left > 0.0 {
            self.send_downed(index, now_ms);
            return false;
        }
        log!("방 {} 확인 사살: {}", self.team_code, self.members[index].name);
        self.downed_death(index, cause, killer_id, now_ms, true);
        true
    }

    /// 죽는다(기절 중이었으면 기절을 끝낸다): 처치 보상 → 사망 처리 → 전멸 확인.
    pub(super) fn downed_death(&mut self, index: usize, cause: DeathCause, killer_id: u32, now_ms: u32, check: bool) {
        let was_downed = self.members[index].downed.take().is_some();
        let player_id = self.members[index].player_id;
        let team = self.members[index].team;
        self.members[index].hp = 0.0;
        self.members[index].dead = true;
        log!("방 {} 사망: {}", self.team_code, self.members[index].name);
        self.cancel_revives_by(player_id, now_ms);
        if was_downed {
            self.send_downed(index, now_ms);
        }
        if cause == DeathCause::Player && killer_id != 0 {
            self.reward_player_kill(index, killer_id);
        }
        self.on_death(index, cause, killer_id, now_ms, check);
        self.check_team_wipe(team, now_ms, check);
    }

    /// 팀에 서 있는 사람이 없으면 기절한 팀원도 모두 죽는다
    pub(super) fn check_team_wipe(&mut self, team: u8, now_ms: u32, check: bool) {
        if team == 0 || self.members.iter().any(|m| m.team == team && m.up()) {
            return;
        }
        while let Some(index) = self.members.iter().position(|m| m.team == team && m.downed.is_some()) {
            let d = self.members[index].downed.expect("기절 중");
            log!("방 {} 전멸로 사망: {} (팀 {})", self.team_code, self.members[index].name, team);
            self.downed_death(index, d.cause, d.attacker_id, now_ms, check);
        }
    }

    /// 이 사람이 살리던 채널링을 취소한다(맞음·공격·스킬·회피·기절·사망·퇴장)
    pub(super) fn cancel_revives_by(&mut self, reviver_id: u32, now_ms: u32) {
        for index in 0..self.members.len() {
            let Some(d) = self.members[index].downed.as_mut() else { continue };
            if d.reviver.is_some_and(|(id, _)| id == reviver_id) {
                d.reviver = None;
                log!("방 {} 살리기 취소: {}", self.team_code, self.members[index].name);
                self.send_downed(index, now_ms);
            }
        }
    }

    /// `C_Revive`
    pub(super) fn revive_command(&mut self, player_id: u32, packet: &CRevive, now_ms: u32) {
        let Some(reviver) = self.find(player_id) else { return };
        if packet.hold == 0 {
            self.cancel_revives_by(player_id, now_ms);
            return;
        }
        let Some(target) = self.find(packet.target_id) else { return };
        let (r, t) = (&self.members[reviver], &self.members[target]);
        let ok = reviver != target
            && r.up()
            && r.team != 0
            && r.team == t.team
            && r.rift_gate.is_none()
            && t.downed.is_some_and(|d| d.reviver.is_none_or(|(id, _)| id == player_id))
            && (r.position.x - t.position.x).hypot(r.position.y - t.position.y) <= REVIVE_RANGE;
        if !ok {
            log!("방 {} 살리기 거부: {} → {}", self.team_code, r.name, t.name);
            return;
        }
        if t.downed.is_some_and(|d| d.reviver.is_some()) {
            return; // 이미 살리는 중(계속 누름)
        }
        self.cancel_revives_by(player_id, now_ms); // 다른 사람을 살리던 중이었으면 바꾼다
        log!("방 {} 살리기 시작: {} → {}", self.team_code, self.members[reviver].name, self.members[target].name);
        if let Some(d) = self.members[target].downed.as_mut() {
            d.reviver = Some((player_id, now_ms));
        }
        self.send_downed(target, now_ms);
    }

    /// 틱마다: 기절 시간(자기장 밖 2배), 살리기 진행·취소, 상태 알림
    pub(super) fn update_downed(&mut self, now_ms: u32) {
        if !matches!(self.stage, Stage::Running { .. }) {
            return;
        }
        let radius = self.zone_radius(now_ms);
        for index in 0..self.members.len() {
            if index >= self.members.len() {
                break; // 전멸 처리 중 여러 명이 죽어도 목록은 그대로지만 안전하게
            }
            let Some(mut d) = self.members[index].downed else { continue };
            let (x, y) = (self.members[index].position.x, self.members[index].position.y);
            // 명중 판정 시각(되감기)이 방 시계보다 조금 뒤일 수 있다: 거꾸로 간 시간은 0으로 본다(u32 뺄셈이 넘쳐 즉사하던 문제)
            let elapsed = since(now_ms, d.last_ms) as f32;
            let rate = if match_rules::outside_zone(x, y, radius) { 2.0 } else { 1.0 };
            d.bleed_left_ms -= elapsed * rate;
            d.last_ms = d.last_ms.max(now_ms);
            let mut changed = false;
            if let Some((reviver_id, start)) = d.reviver {
                let keep = self.find(reviver_id).is_some_and(|r| {
                    let m = &self.members[r];
                    m.up() && m.last_hurt_ms.wrapping_sub(start) as i32 <= 0 && (m.position.x - x).hypot(m.position.y - y) <= REVIVE_KEEP
                });
                if !keep {
                    d.reviver = None;
                    changed = true;
                    log!("방 {} 살리기 끊김: {}", self.team_code, self.members[index].name);
                } else if since(now_ms, start) >= REVIVE_MS {
                    self.members[index].downed = None;
                    self.stand_up(index, reviver_id, now_ms);
                    continue;
                }
            }
            if d.bleed_left_ms <= 0.0 {
                log!("방 {} 기절 시간 끝: {}", self.team_code, self.members[index].name);
                self.members[index].downed = Some(d);
                self.downed_death(index, d.cause, d.attacker_id, now_ms, true);
                continue;
            }
            if changed || now_ms >= d.next_send_ms {
                d.next_send_ms = now_ms + SEND_INTERVAL_MS;
                changed = true;
            }
            self.members[index].downed = Some(d);
            if changed {
                self.send_downed(index, now_ms);
            }
        }
    }

    /// 살리기 완료: 최대 체력 30%로 일어난다
    fn stand_up(&mut self, index: usize, reviver_id: u32, now_ms: u32) {
        let max = self.max_hp_of(index, now_ms);
        let member = &mut self.members[index];
        member.hp = (max * REVIVE_HP_RATIO).max(1.0);
        let reviver = self.find(reviver_id).map_or(String::new(), |r| self.members[r].name.clone());
        log!("방 {} 살아남: {} (살린 사람 {}, HP {:.0})", self.team_code, self.members[index].name, reviver, self.members[index].hp);
        self.send_downed(index, now_ms);
        let hp = self.members[index].hp;
        self.send_hp(index, hp, now_ms);
    }
}

/// `earlier`부터 `now`까지 지난 ms. `earlier`가 더 뒤면 0(서로 다른 시각 출처를 섞어도 넘치지 않게)
fn since(now: u32, earlier: u32) -> u32 {
    (now.wrapping_sub(earlier) as i32).max(0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_follow_the_plan() {
        assert_eq!((DOWNED_MS, DOWNED_FINAL_MS, REVIVE_MS), (10_000, 15_000, 4_000));
        assert!((REVIVE_HP_RATIO - 0.3).abs() < 1e-6 && (DOWNED_MOVE - 0.3).abs() < 1e-6);
    }
}

