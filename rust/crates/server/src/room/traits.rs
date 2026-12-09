//! 특성(패시브, v13). 기획안 "특성 (패시브)": 한 판에 하나 고른다. 처치하면 스택이 쌓이고, 죽으면 스택의 절반을 잃는다.
//!
//! - 몬스터 학살자: 몬스터(황금 고블린·균열 보스 포함) 막타마다 +1스택, 스택당 몬스터에게 주는 피해 +1%(최대 50).
//! - 인간 학살자: 플레이어 막타마다 +1스택(균열 안 처치 포함), 스택당 플레이어에게 주는 피해 +2%(최대 10).
//! - 죽으면 남는 스택 = 스택 / 2(내림). 1스택이면 0이 된다.
//! - 고르기: 매치 시작 전(대기·카운트다운·끝난 뒤)에는 바꿀 수 있고, 진행 중에는 아직 안 고른 사람만 한 번. 연습 방은 언제나.
//!   바꾸면 스택은 0. 새 판이 시작되면 특성은 그대로 두고 스택만 0으로.
//!
//! 값은 S_PlayerProgress(trait_kind, trait_stacks)로 방 전체에 알린다.

use super::{buffer, progress_packet, Room, Stage};
use crate::log;
use asc_protocol::*;

pub(super) const MONSTER_SLAYER_MAX: u8 = 50;
pub(super) const MONSTER_SLAYER_PER_STACK: f32 = 0.01;
pub(super) const HUMAN_SLAYER_MAX: u8 = 10;
pub(super) const HUMAN_SLAYER_PER_STACK: f32 = 0.02;

impl Room {
    pub(super) fn trait_select(&mut self, player_id: u32, packet: &CTraitSelect) {
        let Some(index) = self.find(player_id) else { return };
        let open = self.mode == RoomMode::Practice
            || matches!(self.stage, Stage::Waiting | Stage::Countdown { .. } | Stage::Ended { .. })
            || self.members[index].trait_kind == TraitKind::None.raw();
        let wanted = TraitKind::from_raw(packet.trait_kind);
        let enabled = !self.options.traits_off; // 기획 수정(2026-12-09): 학살자 특성 삭제
        let member = &mut self.members[index];
        let accepted = enabled && open && wanted.is_some_and(|kind| kind.raw() != member.trait_kind);
        if accepted {
            member.trait_kind = packet.trait_kind;
            member.trait_stacks = 0;
        }
        log!("방 {} 특성: {} → {:?} ({})", self.team_code, member.name, wanted, if accepted { "바꿈" } else { "거부" });
        let packet = progress_packet(member, 0, ProgressReason::Trait, 0);
        self.broadcast(buffer(&packet));
        if accepted {
            self.sync_trait_scale(index);
        }
    }

    /// 몬스터에게 주는 피해 배율(몬스터 학살자)
    pub(super) fn monster_damage_scale(&self, index: usize) -> f32 {
        let member = &self.members[index];
        if member.trait_kind == TraitKind::MonsterSlayer.raw() {
            1.0 + member.trait_stacks as f32 * MONSTER_SLAYER_PER_STACK
        } else {
            1.0
        }
    }

    /// 이 플레이어가 다른 플레이어에게 주는 피해 배율(인간 학살자). 몬스터·서버 공격(0)은 1
    pub(super) fn player_damage_scale(&self, attacker_id: u32) -> f32 {
        match self.find(attacker_id).map(|i| &self.members[i]) {
            Some(member) if member.trait_kind == TraitKind::HumanSlayer.raw() => 1.0 + member.trait_stacks as f32 * HUMAN_SLAYER_PER_STACK,
            _ => 1.0,
        }
    }

    /// v17: 몬스터 판정 쪽에 모두의 치명타 확률·배율을 맞춘다(틱마다, 12명 이하라 싸다)
    pub(super) fn sync_crit(&mut self) {
        let Some(monsters) = self.monsters.as_mut() else { return };
        for member in &self.members {
            let stats = member.loadout.stats;
            monsters.set_crit(member.player_id, asc_game::skills::crit_chance(stats), asc_game::skills::crit_multiplier(stats));
        }
    }

    /// 몬스터 판정 쪽(MonsterField)에 몬스터 피해 배율을 맞춘다
    pub(super) fn sync_trait_scale(&mut self, index: usize) {
        let (player_id, scale) = (self.members[index].player_id, self.monster_damage_scale(index));
        if let Some(monsters) = self.monsters.as_mut() {
            monsters.set_damage_scale(player_id, scale);
        }
    }

    /// 처치 스택. 그 특성을 고른 사람이면 1 쌓는다(최대까지). 알림은 뒤따르는 경험치·골드 S_PlayerProgress가 한다.
    pub(super) fn gain_trait_stack(&mut self, player_id: u32, kind: TraitKind) -> bool {
        let Some(index) = self.find(player_id) else { return false };
        let member = &mut self.members[index];
        let max = match kind {
            TraitKind::MonsterSlayer => MONSTER_SLAYER_MAX,
            TraitKind::HumanSlayer => HUMAN_SLAYER_MAX,
            TraitKind::None => return false,
        };
        if member.trait_kind != kind.raw() || member.trait_stacks >= max {
            return false;
        }
        member.trait_stacks += 1;
        self.sync_trait_scale(index);
        true
    }

    /// 죽으면 스택 절반을 잃는다(남는 스택 = 스택 / 2 내림)
    pub(super) fn lose_trait_stacks(&mut self, index: usize) {
        let member = &mut self.members[index];
        if member.trait_stacks == 0 {
            return;
        }
        let before = member.trait_stacks;
        member.trait_stacks /= 2;
        log!("방 {} 특성 스택: {} {} → {} (사망)", self.team_code, member.name, before, member.trait_stacks);
        let packet = progress_packet(member, 0, ProgressReason::Death, 0);
        self.broadcast(buffer(&packet));
        self.sync_trait_scale(index);
    }

    /// 새 판: 고른 특성은 두고 스택만 지운다(S_PlayerProgress는 reset_progress가 보낸다)
    pub(super) fn reset_trait_stacks(&mut self) {
        for index in 0..self.members.len() {
            self.members[index].trait_stacks = 0;
            self.sync_trait_scale(index);
        }
    }
}
