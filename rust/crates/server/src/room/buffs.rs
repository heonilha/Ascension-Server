//! 자기 버프 스킬(v11 이후, 기획안 "검 스킬"): 마검 발현·피의 갈증·거대화. 수치는 `data/Skills.tsv`의 추가 값.
//!
//! - 마검 발현(10초): 기본 공격 사거리 +50%, 기본 공격마다 추가 마법 피해 40%.
//! - 피의 갈증(10초): 잃은 체력 10%당 공격력 +5%(최대 +40%, 스킬·기본 공격), 준 피해의 15% 회복(몬스터·플레이어).
//! - 거대화(15초): 최대 체력 +30%(그만큼 회복), 받는 피해 −30%, 주변 8m 캠프 몬스터 도발. 끝나면 체력을 원래 최대치로 맞춘다.
//!   크기 1.5배는 화면 표시(클라이언트가 `S_SkillCast`를 보고 키운다), 넉백 면역은 플레이어 넉백이 없어 할 일이 없다.
//! - 세 버프는 함께 켤 수 있고 공격력 증가는 더한다. 체력 변화는 `S_HitResult` Healed(새 체력)로 알린다.

use super::{buffer, Room};
use crate::log;
use asc_game::skills;
use asc_protocol::*;

const ARCANE: &str = "Sword.Arcane";
const THIRST: &str = "Sword.Thirst";
const GIANT: &str = "Sword.Giant";

fn def(id: &str) -> Option<&'static skills::SkillDef> {
    skills::table().iter().find(|d| d.id == id)
}

fn active(until: u32, now_ms: u32) -> bool {
    until != 0 && (until.wrapping_sub(now_ms) as i32) > 0
}

impl Room {
    /// 버프 스킬인가(추가 값 duration)
    pub(super) fn is_buff(def: &skills::SkillDef) -> bool {
        def.param("duration", 0.0) > 0.0
    }

    /// 버프를 뺀 최대 체력(v14: 체력 스탯)
    pub(super) fn base_max_hp(&self, index: usize) -> f32 {
        if self.options.tor_skills {
            return self.tor_max_hp(); // v26 ToR: 데모 최대 체력
        }
        skills::max_hp(self.members[index].loadout.stats)
    }

    /// 지금 최대 체력: 체력 스탯 + 거대화
    pub(super) fn max_hp_of(&self, index: usize, now_ms: u32) -> f32 {
        let base = self.base_max_hp(index);
        if active(self.members[index].giant_until_ms, now_ms) {
            base * (1.0 + def(GIANT).map_or(0.0, |d| d.param("hp", 0.0)))
        } else {
            base
        }
    }

    /// 공격력 증가(더하기): 피의 갈증
    pub(super) fn attack_bonus(&self, index: usize, now_ms: u32) -> f32 {
        let member = &self.members[index];
        if !active(member.thirst_until_ms, now_ms) {
            return 0.0;
        }
        let Some(d) = def(THIRST) else { return 0.0 };
        let lost = (1.0 - member.hp / self.max_hp_of(index, now_ms)).clamp(0.0, 1.0);
        ((lost * 10.0).floor() * d.param("perLost", 0.0)).min(d.param("maxBonus", 0.0))
    }

    /// 마검 발현: (기본 공격 사거리 배율, 추가 마법 피해 비율)
    pub(super) fn arcane(&self, index: usize, now_ms: u32) -> (f32, f32) {
        match def(ARCANE) {
            Some(d) if active(self.members[index].arcane_until_ms, now_ms) => (1.0 + d.param("range", 0.0), d.param("magic", 0.0)),
            _ => (1.0, 0.0),
        }
    }

    /// 받는 피해 배율: 거대화
    pub(super) fn taken_scale(&self, index: usize, now_ms: u32) -> f32 {
        match def(GIANT) {
            Some(d) if active(self.members[index].giant_until_ms, now_ms) => d.param("taken", 1.0),
            _ => 1.0,
        }
    }

    /// 체력 변화(회복·최대 체력 변화)를 모두에게 알린다(`S_HitResult` Healed, 새 체력·최대 체력)
    pub(super) fn send_hp(&self, index: usize, amount: f32, now_ms: u32) {
        let member = &self.members[index];
        let mut packet = make::<SHitResult>();
        packet.target_id = member.player_id;
        packet.result = HitResult::Healed.raw();
        packet.damage = amount;
        packet.hp_after = member.hp;
        packet.max_hp_after = self.max_hp_of(index, now_ms);
        packet.hit_server_ms = now_ms;
        self.broadcast(buffer(&packet));
    }

    /// 피흡: 피의 갈증 중이면 준 피해의 일부를 회복
    pub(super) fn lifesteal(&mut self, attacker_id: u32, damage: f32, now_ms: u32) {
        let Some(index) = self.find(attacker_id) else { return };
        if self.members[index].dead || damage <= 0.0 || !active(self.members[index].thirst_until_ms, now_ms) {
            return;
        }
        let ratio = def(THIRST).map_or(0.0, |d| d.param("lifesteal", 0.0));
        let max = self.max_hp_of(index, now_ms);
        let member = &mut self.members[index];
        let before = member.hp;
        member.hp = (member.hp + damage * ratio).min(max);
        if member.hp > before {
            self.send_hp(index, self.members[index].hp - before, now_ms);
        }
    }

    /// 버프 스킬을 켠다(skill_cast가 부른다)
    pub(super) fn apply_buff(&mut self, index: usize, d: &skills::SkillDef, now_ms: u32) {
        let until = now_ms + (d.param("duration", 0.0) * 1000.0) as u32;
        let player_id = self.members[index].player_id;
        match d.id.as_str() {
            ARCANE => self.members[index].arcane_until_ms = until,
            THIRST => self.members[index].thirst_until_ms = until,
            GIANT => {
                let was_giant = active(self.members[index].giant_until_ms, now_ms);
                self.members[index].giant_until_ms = until;
                if !was_giant {
                    // 최대 체력이 늘어난 만큼 회복
                    let gain = self.base_max_hp(index) * d.param("hp", 0.0);
                    let max = self.max_hp_of(index, now_ms);
                    let member = &mut self.members[index];
                    member.hp = (member.hp + gain).min(max);
                    self.send_hp(index, gain, now_ms);
                }
                // 도발: 주변 캠프 몬스터가 시전자를 쫓는다
                let p = self.members[index].position;
                if let Some(monsters) = &mut self.monsters {
                    let n = monsters.taunt(p.x, p.y, d.param("taunt", 0.0), player_id);
                    log!("방 {} 거대화 도발: 몬스터 {}마리", self.team_code, n);
                }
            }
            _ => {}
        }
    }

    /// 틱마다: 거대화가 끝나면 체력을 원래 최대치로
    pub(super) fn update_buffs(&mut self, now_ms: u32) {
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.giant_until_ms == 0 || active(member.giant_until_ms, now_ms) {
                continue;
            }
            let base = self.base_max_hp(index);
            let member = &mut self.members[index];
            member.giant_until_ms = 0;
            if member.hp > base {
                let lost = member.hp - base;
                member.hp = base;
                log!("방 {} 거대화 끝: {} 체력 {:.0}", self.team_code, member.name, member.hp);
                self.send_hp(index, -lost, now_ms);
            } else {
                self.send_hp(index, 0.0, now_ms); // 최대 체력만 줄었다
            }
        }
    }

    /// 새 삶·새 판: 버프를 모두 끈다
    pub(super) fn clear_buffs(&mut self, index: usize) {
        let member = &mut self.members[index];
        member.arcane_until_ms = 0;
        member.thirst_until_ms = 0;
        member.giant_until_ms = 0;
    }
}
