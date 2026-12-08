//! 스킬 판정(v10). 클라이언트가 `C_SkillCast`를 보내면 서버가 확인하고 명중 시각에 판정한다.
//!
//! - 확인: 살아 있음, 배운 스킬(`Loadout`), 다른 스킬 동작 중이 아님, 재사용 대기(지연 여유 150ms). 마나는 v14에 없앴다.
//! - 수치: `data/Skills.tsv`(클라이언트와 같은 파일). 피해 공식은 `asc_game::skills`.
//! - 범위(부채꼴·원·직선): 준비 시간 뒤부터 간격마다 타수만큼 몬스터 범위 판정을 예약한다(경직 포함).
//! - 투사체(속도 > 0): 서버가 날린다. 관통 수, 한 번에 여러 발(각도), 연속 발사, 추적, 명중 폭발, 둔화·밀쳐내기·경직.
//! - 돌진: 벽까지만 옮기고(`S_Teleport` SkillDash) 지나간 길을 직선 판정, 무적(부활 보호와 같은 방식).
//! - 회피를 하면 아직 판정하지 않은 범위와 아직 쏘지 않은 투사체는 취소된다.
//! - 플레이어(매치, 다른 팀): 범위·돌진은 기존 공격 판정(회피 무적·지연 보정·엄폐·같은 팀 제외)으로, 최소 0.35초(매치 공격 준비) 뒤.
//!   투사체는 날아가다 닿은 그 사람만 같은 판정으로, 폭발은 원 판정. 플레이어 경직·둔화·밀쳐내기는 아직 없다.
//! - 보호막: 받는 피해를 먼저 흡수(resolve). 치유: 시전한 순간 범위 안 아군(연습 방은 모두) 체력 회복, `S_HitResult` Healed로 알린다.
//! - 버프 스킬(마검 발현·피의 갈증·거대화)은 아직 Unsupported.

use super::status::Effects;
use super::{buffer, ActiveAttack, Room, BODY_RADIUS};
use crate::log;
use asc_game::monsters::Area;
use asc_game::skills::{self, Shape, SkillDef};
use asc_movement::GROUND_Z;
use asc_protocol::*;

/// 재사용 대기·동작 중 확인의 여유(지연으로 조금 일찍 도착한 입력)
const SLACK_MS: u32 = 150;
/// 투사체가 몬스터에 닿는 거리 = 반경 + 몸(클라이언트 화살과 같다)
const SHOT_BODY: f32 = 35.0;
/// 돌진이 벽에서 멈출 때의 몸 반경
const DASH_BODY: f32 = 40.0;

/// 투사체가 한 틱에 닿은 대상: (길 위 비율, 몬스터 id, 플레이어 id, x, y)
type Contact = (f32, Option<u16>, Option<u32>, f32, f32);

pub(super) struct SkillShot {
    owner_id: u32,
    owner_team: u8,
    /// 0 필드, 1 균열 전투장
    zone: u8,
    hit_players: Vec<u32>,
    launch_ms: u32,
    launched: bool,
    x: f32,
    y: f32,
    dir_x: f32,
    dir_y: f32,
    speed: f32,
    remaining: f32,
    radius: f32,
    pierces: i32,
    damage: f32,
    hit: Vec<u16>,
    homing_angle: f32,
    turn_rate: f32,
    target: Option<u16>,
    stagger_ms: u32,
    knockback: f32,
    slow: f32,
    slow_ms: u32,
    explode: f32,
    /// 다른 팀 플레이어에게 거는 상태이상
    effects: Effects,
    /// 마법 피해(지능 계열 스킬): 몬스터 약점에만 쓴다
    magic: bool,
    /// v20: 쏜 높이(캡슐 중심 + 40cm). 벽 판정은 쏜 곳에서 지금 위치(그 자리 바닥의 가슴 높이)까지 본다
    launch: Vec3,
}

/// v20: 캡슐 중심에서 화살이 나가는 높이
const SHOT_HEIGHT: f32 = 40.0;

/// 활 기본 공격(v16, 클라이언트 `HeroBow`와 맞춤): 당기기 0.55초에 가득, 0.25초 미만이면 쏘지 않음, 쏜 뒤 0.25초 지나야 다시 당김
pub(super) const ARROW_FULL_DRAW_MS: u32 = 550;
pub(super) const ARROW_MIN_DRAW: f32 = 0.25 / 0.55;
/// 쏜 뒤 다음 화살까지 최소 간격(쏜 뒤 대기 0.25초 + 최소 당기기 0.25초, 지연 흔들림 50ms 여유)
pub(super) const ARROW_MIN_INTERVAL_MS: u32 = 450;
pub(super) const ARROW_DAMAGE: f32 = 20.0;
/// 클라이언트 화살 속도 1250~2600cm/s(당긴 만큼). 중력·공기 저항으로 수평으로 쏘면 약 1.1초 날아가므로 사거리 = 속도 × 1.1
pub(super) const ARROW_SPEED_MIN: f32 = 1250.0;
pub(super) const ARROW_SPEED_MAX: f32 = 2600.0;
pub(super) const ARROW_FLIGHT_S: f32 = 1.1;
const ARROW_RADIUS: f32 = 15.0;
/// 활 손에서 나가는 거리
const ARROW_MUZZLE: f32 = 45.0;

#[cfg(test)]
impl SkillShot {
    pub(super) fn speed_for_test(&self) -> f32 {
        self.speed
    }
}

impl Room {
    /// C_Attack Arrow(v16): 화살 하나를 스킬 투사체로 쏜다. 몬스터(모든 방)와 다른 팀 플레이어(매치)를 친다.
    /// 당긴 정도는 직전 화살 뒤 지난 시간으로 상한을 건다(당기기를 건너뛴 연사 방지).
    pub(super) fn bow_attack(&mut self, index: usize, yaw: f32, requested: f32, now_ms: u32) {
        let member = &self.members[index];
        let interval = if member.has_attacked { now_ms.wrapping_sub(member.last_attack_ms) } else { u32::MAX };
        // v17 공격 속도: 민첩만큼 활 동작(쏜 뒤 대기·당기기)이 빨라진다(최대 2배). 지난 시간을 공격 속도로 늘려 본다
        let elapsed = if interval == u32::MAX { f32::MAX } else { interval as f32 * skills::attack_speed(member.loadout.stats) };
        if elapsed < ARROW_MIN_INTERVAL_MS as f32 {
            return;
        }
        let possible = if interval == u32::MAX { 1.0 } else { ((elapsed - 250.0).max(0.0) / ARROW_FULL_DRAW_MS as f32).min(1.0) };
        let draw = (if requested.is_finite() { requested.clamp(0.0, 1.0) } else { 0.0 }).min(possible);
        if draw < ARROW_MIN_DRAW - 0.05 {
            log!("방 {} 화살 거부: {} (요청 {:.2}, 가능 {:.2})", self.team_code, member.name, requested, possible);
            return;
        }
        let damage = ARROW_DAMAGE * (1.0 + self.attack_bonus(index, now_ms));
        let member = &mut self.members[index];
        member.has_attacked = true;
        member.last_attack_ms = now_ms;
        member.revealed_until_ms = now_ms + super::visibility::ATTACK_REVEAL_MS;
        let speed = ARROW_SPEED_MIN + (ARROW_SPEED_MAX - ARROW_SPEED_MIN) * draw;
        let range = speed * ARROW_FLIGHT_S;
        let r = yaw.to_radians();
        let (x, y) = (member.position.x + ARROW_MUZZLE * r.cos(), member.position.y + ARROW_MUZZLE * r.sin());
        let (owner_id, owner_team, zone) = (member.player_id, member.team, member.rift_gate.is_some() as u8);
        let launch = Vec3 { x, y, z: member.position.z + SHOT_HEIGHT };
        self.skill_shots.push(SkillShot {
            launch,
            owner_id,
            owner_team,
            zone,
            hit_players: Vec::new(),
            launch_ms: now_ms,
            launched: false,
            x,
            y,
            dir_x: r.cos(),
            dir_y: r.sin(),
            speed,
            remaining: range,
            radius: ARROW_RADIUS,
            pierces: 1,
            damage,
            hit: Vec::new(),
            homing_angle: 0.0,
            turn_rate: 0.0,
            target: None,
            effects: Effects::default(),
            stagger_ms: 0,
            knockback: 0.0,
            slow: 1.0,
            slow_ms: 0,
            explode: 0.0,
            magic: false,
        });
        // 다른 사람 화면에 화살을 그리도록 알린다(radius = 속도, half_angle = 사거리)
        let mut start = make::<SAttackStart>();
        start.attacker_id = owner_id;
        start.kind = AttackKind::Arrow.raw();
        start.start_server_ms = now_ms;
        start.hit_server_ms = now_ms;
        start.center = Vec3 { x, y, z: self.members[index].position.z };
        start.radius = speed;
        start.half_angle = range;
        start.yaw = yaw;
        start.damage = damage;
        self.broadcast(buffer(&start));
    }

    /// 새 삶·새 판: 재사용 대기 없음
    pub(super) fn reset_skills(&mut self, index: usize, now_ms: u32) {
        let member = &mut self.members[index];
        member.skill_cooldowns.clear();
        member.skill_action_until_ms = now_ms;
        member.shield_hp = 0.0;
        member.shield_until_ms = 0;
        self.clear_buffs(index);
        self.clear_status(index);
        let member = &mut self.members[index];
        let id = member.player_id;
        self.cancel_skills(id, now_ms);
    }

    fn reply_skill(&self, index: usize, def_number: u8, result: SkillCastResult, yaw: f32, hit_ms: u32, now_ms: u32) {
        let member = &self.members[index];
        let mut packet = make::<SSkillCast>();
        packet.player_id = member.player_id;
        packet.skill_number = def_number;
        packet.result = result.raw();
        packet.yaw = yaw;
        packet.x = member.position.x;
        packet.y = member.position.y;
        packet.start_server_ms = now_ms;
        packet.hit_server_ms = hit_ms;
        packet.cooldown_end_server_ms = member.skill_cooldowns.get(&def_number).copied().unwrap_or(0);
        if result == SkillCastResult::Ok {
            self.broadcast(buffer(&packet));
        } else {
            member.session.send(buffer(&packet));
        }
    }

    /// 서버 판정이 있는 스킬인가: 피해를 주거나, 보호막·치유
    fn supported(def: &SkillDef) -> bool {
        match def.shape {
            Shape::SelfOnly => def.param("shield", 0.0) > 0.0 || Self::is_buff(def),
            _ => def.multiplier > 0.0 || def.param("heal", 0.0) > 0.0,
        }
    }

    /// 다른 팀 플레이어용 범위 공격(매치). 판정 시각은 최소 매치 공격 준비 시간 뒤
    #[allow(clippy::too_many_arguments)]
    fn player_area(&mut self, owner: u32, team: u8, tag: u32, area: Area, x: f32, y: f32, yaw: f32, damage: f32, hit_ms: u32, now_ms: u32, effects: Effects) {
        if self.mode != RoomMode::Match {
            return; // 연습 방은 모두 같은 편
        }
        let hit_ms = hit_ms.max(now_ms + self.rules.attack_windup_ms as u32);
        // v20: 시전자 높이(단상 위 범위 공격은 아래로 150cm 넘게 닿지 않는다)
        let z = self.find(owner).map_or(GROUND_Z, |index| self.members[index].position.z);
        let origin = Vec3 { x, y, z };
        let mut attack = ActiveAttack::new(AttackKind::Slash, hit_ms, origin, origin, 0.0, damage);
        attack.attacker_id = owner;
        attack.attacker_team = team;
        attack.skill_tag = tag;
        attack.yaw = yaw;
        attack.effects = effects;
        match area {
            Area::Cone { range, half_angle } => {
                attack.radius = range;
                attack.half_angle = half_angle;
            }
            Area::Circle { radius } => attack.radius = radius,
            Area::Line { length, half_width } => {
                attack.radius = half_width;
                attack.line_length = length.max(1.0);
            }
        }
        self.start_attack(attack, now_ms, false);
    }

    /// `C_SkillCast`
    pub(super) fn skill_cast(&mut self, player_id: u32, packet: &CSkillCast, now_ms: u32) {
        let Some(index) = self.find(player_id) else { return };
        let number = packet.skill_number;
        let yaw = if packet.yaw.is_finite() { packet.yaw } else { 0.0 };
        let reject = |room: &Room, result: SkillCastResult| {
            log!("방 {} 스킬 거부: {} 스킬 {} ({:?})", room.team_code, room.members[index].name, number, result);
            room.reply_skill(index, number, result, yaw, 0, now_ms);
        };
        if self.members[index].dead || self.is_downed(index) {
            return reject(self, SkillCastResult::Dead); // 기절 중에도 스킬 불가
        }
        self.cancel_revives_by(player_id, now_ms); // 스킬을 쓰면 살리기가 끊긴다
        self.meditation_interrupted(player_id, now_ms);
        let Some(def) = skills::find(number) else { return reject(self, SkillCastResult::NotLearned) };
        let Some(learned) = self.members[index].loadout.slots.iter().flatten().find(|s| s.number == number).copied() else {
            return reject(self, SkillCastResult::NotLearned);
        };
        if !Self::supported(def) {
            return reject(self, SkillCastResult::Unsupported);
        }
        if self.stunned(index, now_ms) || now_ms.wrapping_add(SLACK_MS).wrapping_sub(self.members[index].skill_action_until_ms) as i32 <= 0 {
            return reject(self, SkillCastResult::Busy);
        }
        if let Some(&ready) = self.members[index].skill_cooldowns.get(&number) {
            if now_ms.wrapping_add(SLACK_MS).wrapping_sub(ready) as i32 <= 0 {
                return reject(self, SkillCastResult::Cooldown);
            }
        }

        // 받아들임(v14: 마나 없음, 재사용 대기만)
        let member = &mut self.members[index];
        member.skill_cooldowns.insert(number, now_ms + skills::cooldown_ms(def, learned.rank, member.loadout.stats));
        member.skill_action_until_ms = now_ms + def.action_ms.max(def.cast_ms);
        if def.param("superArmor", 0.0) > 0.0 {
            member.super_armor_until_ms = member.skill_action_until_ms; // 시전 중 경직·밀쳐내기 면역
        }
        member.revealed_until_ms = now_ms + super::visibility::ATTACK_REVEAL_MS;
        let mut damage = skills::damage(def, member.loadout.stats, learned.rank, learned.awakened);
        let bonus = self.attack_bonus(index, now_ms); // 피의 갈증(더하기)
        damage *= 1.0 + bonus;
        let member = &mut self.members[index];
        let charge_ms = (def.param("charge", 0.0) * 1000.0) as u32;
        if charge_ms > 0 {
            // 충전형(강궁 사격): 보낸 충전량만큼 최소 비율 → 100%, 쏘는 시각은 충전한 만큼 뒤
            let charge = if packet.charge.is_finite() { packet.charge.clamp(0.0, 1.0) } else { 0.0 };
            damage *= def.param("chargeMin", 1.0) + (1.0 - def.param("chargeMin", 1.0)) * charge;
        }
        let hit_ms = now_ms + def.cast_ms;
        let (x, y, caster_z) = (member.position.x, member.position.y, member.position.z);
        let radians = yaw.to_radians();
        let (dir_x, dir_y) = (radians.cos(), radians.sin());
        let tag = self.next_skill_tag;
        self.next_skill_tag = self.next_skill_tag.wrapping_add(1).max(1);
        let team = self.members[index].team;
        let zone = self.members[index].rift_gate.is_some() as u8;
        log!("방 {} 스킬: {} {} (피해 {:.1})", self.team_code, self.members[index].name, def.id, damage);

        let hits = def.hits.max(1);
        match def.shape {
            _ if def.is_projectile() => {
                let arrows = def.param("arrows", 1.0).round().max(1.0) as i32;
                let spread = def.param("spread", 0.0);
                for volley in 0..hits {
                    for arrow in 0..arrows {
                        let turn = (arrow as f32 - (arrows - 1) as f32 * 0.5) * spread;
                        let r = (yaw + turn).to_radians();
                        self.skill_shots.push(SkillShot {
                            launch: Vec3 { x, y, z: caster_z + SHOT_HEIGHT },
                            owner_id: player_id,
                            owner_team: team,
                            zone,
                            hit_players: Vec::new(),
                            launch_ms: hit_ms + charge_ms + volley * def.interval_ms,
                            launched: false,
                            x,
                            y,
                            dir_x: r.cos(),
                            dir_y: r.sin(),
                            speed: def.speed,
                            remaining: def.range,
                            radius: def.radius,
                            pierces: def.param("pierce", 1.0).round().max(1.0) as i32,
                            damage,
                            hit: Vec::new(),
                            homing_angle: def.param("homingAngle", 0.0),
                            turn_rate: def.param("turnRate", 270.0),
                            target: None,
                            effects: Effects::of(def),
                            stagger_ms: def.stagger_ms,
                            knockback: def.param("knockback", 0.0),
                            slow: def.param("slow", 1.0),
                            slow_ms: (def.param("slowTime", 0.0) * 1000.0) as u32,
                            explode: def.param("explode", 0.0),
                            magic: def.stat == skills::STAT_INT,
                        });
                    }
                }
            }
            Shape::Cone | Shape::Circle | Shape::Line => {
                let area = match def.shape {
                    Shape::Cone => Area::Cone { range: def.range, half_angle: def.half_angle },
                    Shape::Circle => Area::Circle { radius: def.radius },
                    _ => Area::Line { length: def.range, half_width: def.radius },
                };
                let heal = def.param("heal", 0.0);
                if heal > 0.0 {
                    self.heal_area(index, heal, def.radius, now_ms);
                } else {
                    if let Some(monsters) = &mut self.monsters {
                        for k in 0..hits {
                            monsters.queue_area_typed(player_id, tag, area, x, y, yaw, damage, def.stat == skills::STAT_INT, hit_ms + k * def.interval_ms, def.stagger_ms);
                        }
                    }
                    for k in 0..hits {
                        self.player_area(player_id, team, tag, area, x, y, yaw, damage, hit_ms + k * def.interval_ms, now_ms, Effects::of(def));
                    }
                }
            }
            Shape::Dash => {
                // 벽(고정 지형)까지만, 적은 뚫고 지나간다
                let mut travel = 0.0f32;
                while travel + 10.0 <= def.range {
                    let next = Vec3 { x: x + dir_x * (travel + 10.0), y: y + dir_y * (travel + 10.0), z: GROUND_Z };
                    if self.options.map.as_ref().is_some_and(|map| map.blocked(next, DASH_BODY)) {
                        break;
                    }
                    travel += 10.0;
                }
                let end = Vec3 { x: x + dir_x * travel, y: y + dir_y * travel, z: GROUND_Z };
                let immune_ms = (def.param("immune", 0.0) * 1000.0) as u32;
                let member = &mut self.members[index];
                if (now_ms + immune_ms).wrapping_sub(member.protected_until_ms) as i32 > 0 {
                    member.protected_until_ms = now_ms + immune_ms;
                }
                self.teleport(index, end, yaw, TeleportReason::SkillDash, now_ms);
                let path = Area::Line { length: travel, half_width: def.radius };
                if let Some(monsters) = &mut self.monsters {
                    monsters.queue_area_typed(player_id, tag, path, x, y, yaw, damage, def.stat == skills::STAT_INT, now_ms, def.stagger_ms);
                }
                self.player_area(player_id, team, tag, path, x, y, yaw, damage, now_ms, now_ms, Effects::of(def));
            }
            Shape::SelfOnly if Self::is_buff(def) => self.apply_buff(index, def, now_ms),
            Shape::SelfOnly => {
                let shield = def.param("shield", 0.0) * self.base_max_hp(index);
                let member = &mut self.members[index];
                member.shield_hp = shield;
                member.shield_until_ms = now_ms + (def.param("shieldTime", 0.0) * 1000.0) as u32;
            }
            Shape::Projectile => {}
        }
        self.reply_skill(index, number, SkillCastResult::Ok, yaw, hit_ms, now_ms);
    }

    /// 치유: 시전자와 범위 안 아군(연습 방은 모두) 체력 회복
    fn heal_area(&mut self, index: usize, amount: f32, radius: f32, now_ms: u32) {
        let (cx, cy, team, zone) = {
            let m = &self.members[index];
            (m.position.x, m.position.y, m.team, m.rift_gate.is_some())
        };
        for i in 0..self.members.len() {
            let max = self.max_hp_of(i, now_ms);
            let m = &mut self.members[i];
            if !m.up() || m.team != team || m.rift_gate.is_some() != zone || (m.position.x - cx).hypot(m.position.y - cy) > radius {
                continue;
            }
            let before = m.hp;
            m.hp = (m.hp + amount).min(max);
            let mut packet = make::<SHitResult>();
            packet.attack_id = 0;
            packet.target_id = m.player_id;
            packet.result = HitResult::Healed.raw();
            packet.damage = m.hp - before;
            packet.hp_after = m.hp;
            packet.max_hp_after = max;
            packet.hit_server_ms = now_ms;
            log!("방 {} 치유: {} +{:.0} (HP {:.0})", self.team_code, m.name, m.hp - before, m.hp);
            self.broadcast(buffer(&packet));
        }
    }

    /// 회피·사망: 아직 판정하지 않은 범위와 아직 쏘지 않은 투사체를 지운다
    pub(super) fn cancel_skills(&mut self, player_id: u32, now_ms: u32) {
        if let Some(monsters) = &mut self.monsters {
            monsters.cancel_pending(player_id);
        }
        self.skill_shots.retain(|s| s.owner_id != player_id || s.launched);
        self.attacks.retain(|a| a.attacker_id != player_id || a.skill_tag == 0 || (a.hit_ms.wrapping_sub(now_ms) as i32) <= 0);
    }

    /// 틱마다: 투사체 진행 → 몬스터 명중·효과
    pub(super) fn update_skill_shots(&mut self, now_ms: u32, dt: f32) {
        if self.skill_shots.is_empty() {
            return;
        }
        // 플레이어 후보(살아 있음): id, 팀, 위치, 구역
        let players: Vec<(u32, u8, f32, f32, u8, f32)> = self
            .members
            .iter()
            .filter(|m| !m.dead)
            .map(|m| (m.player_id, m.team, m.position.x, m.position.y, m.rift_gate.is_some() as u8, m.position.z))
            .collect();
        let pvp = self.mode == RoomMode::Match;
        let mut player_hits: Vec<ActiveAttack> = Vec::new();
        // 몬스터가 없는 방(--match-monsters 0 등)에서도 플레이어는 맞아야 하므로 빈 필드로 돈다
        let mut no_monsters;
        let monsters = match &mut self.monsters {
            Some(field) => field,
            None => {
                no_monsters = asc_game::monsters::MonsterField::new(None, 0, now_ms);
                no_monsters.set_spawning(false);
                &mut no_monsters
            }
        };
        let mut events = std::mem::take(&mut self.monster_events);
        events.clear();
        let map = self.options.map.clone();
        let mut shots = std::mem::take(&mut self.skill_shots);
        shots.retain_mut(|shot| {
            if (now_ms.wrapping_sub(shot.launch_ms) as i32) < 0 {
                return true;
            }
            if !shot.launched {
                shot.launched = true;
                if shot.homing_angle > 0.0 {
                    // 추적: 쏘는 순간 앞쪽 반각 안의 가장 가까운 몬스터
                    let cone = Area::Cone { range: shot.remaining, half_angle: shot.homing_angle };
                    shot.target = monsters
                        .monsters_in(cone, shot.x, shot.y, shot.dir_x, shot.dir_y)
                        .into_iter()
                        .filter_map(|id| monsters.monster(id).map(|m| (id, (m.x - shot.x).hypot(m.y - shot.y))))
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .map(|(id, _)| id);
                }
            }
            if let Some(target) = shot.target.and_then(|id| monsters.monster(id)) {
                let (tx, ty) = (target.x - shot.x, target.y - shot.y);
                let want = ty.atan2(tx);
                let have = shot.dir_y.atan2(shot.dir_x);
                let mut delta = want - have;
                while delta > std::f32::consts::PI {
                    delta -= std::f32::consts::TAU;
                }
                while delta < -std::f32::consts::PI {
                    delta += std::f32::consts::TAU;
                }
                let step = (shot.turn_rate.to_radians() * dt).min(delta.abs()) * delta.signum();
                let angle = have + step;
                shot.dir_x = angle.cos();
                shot.dir_y = angle.sin();
            }
            let length = (shot.speed * dt).min(shot.remaining);
            let (sx, sy) = (shot.x, shot.y);
            let (mut ex, mut ey) = (sx + shot.dir_x * length, sy + shot.dir_y * length);
            // v20: 쏜 곳(쏜 사람 높이)에서 이 지점(그 자리 바닥 위 가슴 높이)까지 보이는가. 평지에서는 예전과 같은 높이(GROUND_Z + 40)다.
            // 단상 위에서 쏘면 낮은 엄폐물 위로 지나가고, 아래에서 단상 위를 쏘면 단상 가장자리가 막는다.
            let launch = shot.launch;
            let blocked_at = |px: f32, py: f32| {
                map.as_ref().is_some_and(|m| m.line_blocked(launch, Vec3 { x: px, y: py, z: m.surface_height(px, py) + GROUND_Z + SHOT_HEIGHT }))
            };
            let wall = blocked_at(ex, ey);
            if wall {
                // 벽에 닿기 직전까지(10cm 단위)
                let mut d = 0.0;
                while d + 10.0 <= length && !blocked_at(sx + shot.dir_x * (d + 10.0), sy + shot.dir_y * (d + 10.0)) {
                    d += 10.0;
                }
                ex = sx + shot.dir_x * d;
                ey = sy + shot.dir_y * d;
            }
            // 이번 구간에 닿은 몬스터를 가까운 순서로
            let reach = shot.radius + SHOT_BODY;
            let (seg_x, seg_y) = (ex - sx, ey - sy);
            let seg_len2 = (seg_x * seg_x + seg_y * seg_y).max(1e-6);
            let mut contacts: Vec<(f32, u16, f32, f32)> = monsters
                .monsters()
                .iter()
                .filter(|m| !m.returning && !shot.hit.contains(&m.id))
                .filter_map(|m| {
                    let along = (((m.x - sx) * seg_x + (m.y - sy) * seg_y) / seg_len2).clamp(0.0, 1.0);
                    let (cx, cy) = (sx + seg_x * along, sy + seg_y * along);
                    ((m.x - cx).hypot(m.y - cy) <= reach).then_some((along, m.id, m.x, m.y))
                })
                .collect();
            // 다른 팀 플레이어(매치): 몸 반경으로 닿는다. id는 u16 몬스터와 겹치지 않게 따로 표시
            let mut people: Vec<(f32, u32, f32, f32)> = if pvp {
                players
                    .iter()
                    .filter(|p| p.0 != shot.owner_id && p.1 != shot.owner_team && p.4 == shot.zone && !shot.hit_players.contains(&p.0))
                    .filter_map(|&(id, _, px, py, _, _)| {
                        let along = (((px - sx) * seg_x + (py - sy) * seg_y) / seg_len2).clamp(0.0, 1.0);
                        let (cx, cy) = (sx + seg_x * along, sy + seg_y * along);
                        ((px - cx).hypot(py - cy) <= shot.radius + BODY_RADIUS).then_some((along, id, px, py))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            people.sort_by(|a, b| a.0.total_cmp(&b.0));
            contacts.sort_by(|a, b| a.0.total_cmp(&b.0));
            shot.x = ex;
            shot.y = ey;
            shot.remaining -= length;
            // 몬스터와 사람을 가까운 순서로 섞는다(사람은 id를 u16 범위 밖 표시로 구분)
            let mut ordered: Vec<Contact> =
                contacts.into_iter().map(|(a, id, x, y)| (a, Some(id), None, x, y)).chain(people.into_iter().map(|(a, id, x, y)| (a, None, Some(id), x, y))).collect();
            ordered.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (along, monster, person, mx, my) in ordered {
                if let Some(target) = person {
                    shot.hit_players.push(target);
                    // v20: 대상의 실제 높이. 시야는 쏜 곳에서 본다(높이 제한 없음)
                    let z = players.iter().find(|p| p.0 == target).map_or(GROUND_Z, |p| p.5);
                    let at = Vec3 { x: mx, y: my, z };
                    let mut attack = ActiveAttack::new(AttackKind::Slash, now_ms, shot.launch, at, shot.radius + 60.0, shot.damage);
                    attack.ranged = true;
                    attack.attacker_id = shot.owner_id;
                    attack.attacker_team = shot.owner_team;
                    attack.only_target_id = target;
                    attack.yaw = shot.dir_y.atan2(shot.dir_x).to_degrees();
                    attack.effects = shot.effects;
                    player_hits.push(attack);
                    if shot.explode > 0.0 {
                        let mut blast = ActiveAttack::new(AttackKind::Slash, now_ms, at, at, shot.explode, shot.damage);
                        blast.attacker_id = shot.owner_id;
                        blast.attacker_team = shot.owner_team;
                        player_hits.push(blast);
                    }
                    shot.pierces -= 1;
                    if shot.pierces <= 0 {
                        shot.x = sx + seg_x * along;
                        shot.y = sy + seg_y * along;
                        return false;
                    }
                    continue;
                }
                let Some(id) = monster else { continue };
                shot.hit.push(id);
                monsters.damage_typed(id, shot.owner_id, shot.damage, shot.magic, shot.dir_x, shot.dir_y, now_ms, &mut events);
                if shot.knockback > 0.0 {
                    monsters.push(id, shot.dir_x, shot.dir_y, shot.knockback);
                }
                if shot.stagger_ms > 0 {
                    monsters.stagger(id, shot.stagger_ms, now_ms, &mut events);
                }
                if shot.slow < 1.0 && shot.slow_ms > 0 {
                    monsters.slow(id, shot.slow, shot.slow_ms, now_ms);
                }
                if shot.explode > 0.0 && pvp {
                    let at = Vec3 { x: mx, y: my, z: GROUND_Z + map.as_ref().map_or(0.0, |m| m.surface_height(mx, my)) };
                    let mut blast = ActiveAttack::new(AttackKind::Slash, now_ms, at, at, shot.explode, shot.damage);
                    blast.attacker_id = shot.owner_id;
                    blast.attacker_team = shot.owner_team;
                    player_hits.push(blast);
                }
                if shot.explode > 0.0 {
                    for other in monsters.monsters_in(Area::Circle { radius: shot.explode }, mx, my, 1.0, 0.0) {
                        if other != id {
                            let (px, py) = monsters.monster(other).map_or((1.0, 0.0), |m| (m.x - mx, m.y - my));
                            monsters.damage_typed(other, shot.owner_id, shot.damage, shot.magic, px, py, now_ms, &mut events);
                        }
                    }
                }
                shot.pierces -= 1;
                if shot.pierces <= 0 {
                    shot.x = sx + seg_x * along;
                    shot.y = sy + seg_y * along;
                    return false;
                }
            }
            !(wall || shot.remaining <= 0.0)
        });
        self.skill_shots = shots;
        for attack in player_hits {
            self.start_attack(attack, now_ms, false);
        }
        self.apply_monster_events(&events, now_ms);
        self.monster_events = events;
    }
}
