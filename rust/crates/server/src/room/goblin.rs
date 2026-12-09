//! 황금 고블린(기획안 "황금 고블린"): 필드에 나오는 추격·쟁탈전. 기획 수정(2026-12-09): 라운드마다 1번,
//! 라운드 진행 시간의 20%가 지나면 나온다(알림은 클라이언트가 Active 상태를 받을 때 띄운다). 3분(균열 대결 시간)이 지나거나
//! 다음 라운드 고블린이 나오면 사라진다.
//!
//! - 필드에 발자국 1개가 생기고 모두에게 보인다. 고블린은 발자국에서 40~60m 떨어진 곳에 숨어 있다.
//! - 발자국 2.5m 안에서 조사(`C_Interact`)하면 3초 뒤 그 팀에게만 60초 동안 흔적(고블린 위치)이 보인다.
//!   조사 중 맞거나(체력이 줄면) 3m 넘게 벗어나면 끊긴다. 발자국은 사라지지 않아 다른 팀도 조사할 수 있고, 흔적이 끝나면 다시 조사한다.
//! - 고블린은 플레이어를 보면 도망친다(몬스터 필드의 `update_goblin`). 잡은 팀(막타) 모두 골드를 받는다(경험치 없음).
//! - 나온 지 3분이 지나면 사라진다. 판이 끝나거나 새 판이 시작되면 처음 상태로 돌아간다.
//! - 시간을 줄인 시험 서버에서는 균열 시간 배율을 따른다(소멸 = 균열 대결 시간, 흔적 = 그 1/3).

use super::{buffer, Member, Room};
use crate::log;
use asc_game::match_rules;
use asc_movement::GROUND_Z;
use asc_protocol::*;

/// 이 거리 안에서 조사를 시작할 수 있다
pub(super) const FOOTPRINT_RADIUS: f32 = 250.0;
/// 조사 시간(기획안 3초)
pub(super) const CHANNEL_MS: u32 = 3000;
/// 조사 중 발자국에서 이보다 멀어지면 끊긴다
const CHANNEL_KEEP_RADIUS: f32 = 300.0;
/// 잡은 팀 한 사람마다 받는 골드(임시 수치, 기획안 "남은 결정 사항")
pub(super) const GOBLIN_GOLD: u32 = 300;
const STATE_INTERVAL_MS: u32 = 500;

#[derive(Default)]
pub(super) struct Goblin {
    pub(super) phase: u8,
    /// 이 판에서 마지막으로 나온 라운드(0 = 아직)
    spawned_round: u8,
    pub(super) footprint: (f32, f32),
    pub(super) goblin_id: u16,
    spawn_ms: u32,
    despawn_ms: u32,
    /// 팀(1~4)마다 흔적이 보이는 마지막 시각
    pub(super) trail_until: [u32; 5],
    /// 조사 중: (플레이어, 끝나는 시각, 시작할 때 체력)
    channels: Vec<(u32, u32, f32)>,
    pub(super) caught_team: u8,
    next_state_ms: u32,
    /// 바뀌었다: 다음 틱에 모두에게 알린다
    pub(super) dirty: bool,
}

impl Room {
    fn goblin_lifetime_ms(&self) -> u32 {
        self.options.schedule.rift.pvp_ms
    }

    fn goblin_trail_ms(&self) -> u32 {
        self.options.schedule.rift.pvp_ms / 3
    }

    /// 새 판·판 초기화: 고블린을 치우고 처음 상태로
    pub(super) fn reset_goblin(&mut self) {
        if self.goblin.phase == GoblinPhase::Active.raw() {
            self.remove_goblin_monster();
        }
        self.goblin = Goblin { dirty: true, ..Goblin::default() };
    }

    fn remove_goblin_monster(&mut self) {
        let id = self.goblin.goblin_id;
        if let Some(monsters) = &mut self.monsters {
            let mut events = std::mem::take(&mut self.monster_events);
            events.clear();
            monsters.remove(id, &mut events);
            self.apply_monster_events(&events, crate::clock::server_time_ms());
            self.monster_events = events;
        }
    }

    /// 틱마다(진행 중): 나타남 → 조사 진행 → 소멸 → 상태 알림
    pub(super) fn update_goblin(&mut self, now_ms: u32) {
        if self.mode != RoomMode::Match || self.monsters.is_none() {
            return;
        }
        if let Some((phase, elapsed)) = self.running(now_ms) {
            let length = phase.end_offset_ms.saturating_sub(phase.start_offset_ms);
            if phase.phase == MatchPhase::Round
                && phase.round > self.goblin.spawned_round
                && elapsed >= phase.start_offset_ms + length / 5
            {
                if self.goblin.phase == GoblinPhase::Active.raw() {
                    self.remove_goblin_monster(); // 지난 라운드 고블린이 남아 있으면 새 고블린으로 바꾼다
                    self.goblin.channels.clear();
                    self.goblin.trail_until = [0; 5];
                }
                self.spawn_goblin(now_ms, phase.round);
            }
        }
        if self.goblin.phase == GoblinPhase::Active.raw() {
            if now_ms >= self.goblin.despawn_ms {
                self.remove_goblin_monster();
                self.goblin.phase = GoblinPhase::Escaped.raw();
                self.goblin.channels.clear();
                self.goblin.dirty = true;
                log!("방 {} 황금 고블린 사라짐(못 잡음)", self.team_code);
            } else {
                self.update_channels(now_ms);
            }
        }
        if self.goblin.dirty || (self.goblin.phase == GoblinPhase::Active.raw() && now_ms >= self.goblin.next_state_ms) {
            self.goblin.dirty = false;
            self.goblin.next_state_ms = now_ms + STATE_INTERVAL_MS;
            self.broadcast_goblin_state(now_ms);
        }
    }

    fn spawn_goblin(&mut self, now_ms: u32, round: u8) {
        self.goblin.spawned_round = round;
        let zone = self.zone_radius(now_ms);
        let blocked = |room: &Room, x: f32, y: f32, radius: f32| {
            room.options.map.as_ref().is_some_and(|map| map.blocked(Vec3 { x, y, z: GROUND_Z }, radius))
        };
        // 발자국: 광장과 팀 기지 사이(60~130m), 자기장 안, 장애물·균열 입구가 아닌 곳
        let mut footprint = None;
        for _ in 0..60 {
            let angle = self.rng.range(0.0, std::f32::consts::TAU);
            let radius = self.rng.range(6000.0, 13000.0);
            let (x, y) = (radius * angle.cos(), radius * angle.sin());
            let near_gate = self.layout.rift_gates.iter().any(|g| (g.x - x).hypot(g.y - y) < g.radius + 600.0);
            if !match_rules::outside_zone(x, y, zone - 1000.0) && !blocked(self, x, y, 150.0) && !near_gate {
                footprint = Some((x, y, angle));
                break;
            }
        }
        let Some((fx, fy, angle)) = footprint else {
            log!("방 {} 황금 고블린: 발자국 자리를 찾지 못함", self.team_code);
            return;
        };
        // 고블린: 발자국에서 40~60m, 바깥쪽 반원 방향
        let mut place = (fx, fy);
        for _ in 0..60 {
            let turn = angle + self.rng.range(-1.6, 1.6);
            let distance = self.rng.range(4000.0, 6000.0);
            let (x, y) = (fx + distance * turn.cos(), fy + distance * turn.sin());
            if x.abs() < 22000.0 && y.abs() < 22000.0 && !match_rules::outside_zone(x, y, zone - 500.0) && !blocked(self, x, y, 80.0) {
                place = (x, y);
                break;
            }
        }
        let Some(monsters) = &mut self.monsters else { return };
        let id = monsters.spawn_goblin(place.0, place.1, now_ms);
        let lifetime = self.goblin_lifetime_ms();
        self.goblin.phase = GoblinPhase::Active.raw();
        self.goblin.footprint = (fx, fy);
        self.goblin.goblin_id = id;
        self.goblin.spawn_ms = now_ms;
        self.goblin.despawn_ms = now_ms + lifetime;
        self.goblin.dirty = true;
        log!(
            "방 {} 황금 고블린 등장: 발자국 ({:.0}, {:.0}), 고블린 {} ({:.0}, {:.0}), {}초 뒤 사라짐",
            self.team_code,
            fx,
            fy,
            id,
            place.0,
            place.1,
            lifetime / 1000
        );
    }

    /// `C_Interact`: 발자국 조사 시작
    pub(super) fn interact(&mut self, player_id: u32, packet: &CInteract, now_ms: u32) {
        if packet.action != 1 || self.goblin.phase != GoblinPhase::Active.raw() {
            return;
        }
        let Some(index) = self.find(player_id) else { return };
        let member = &self.members[index];
        if !member.up() || member.rift_gate.is_some() || self.goblin.channels.iter().any(|c| c.0 == player_id) {
            return;
        }
        let (fx, fy) = self.goblin.footprint;
        if (member.position.x - fx).hypot(member.position.y - fy) > FOOTPRINT_RADIUS {
            return;
        }
        self.goblin.channels.push((player_id, now_ms + CHANNEL_MS, member.hp));
        self.goblin.dirty = true;
        log!("방 {} 황금 고블린 발자국 조사 시작: {}", self.team_code, member.name);
    }

    fn update_channels(&mut self, now_ms: u32) {
        let (fx, fy) = self.goblin.footprint;
        let trail_ms = self.goblin_trail_ms();
        let mut index = 0;
        while index < self.goblin.channels.len() {
            let (player_id, end_ms, start_hp) = self.goblin.channels[index];
            let member = self.find(player_id).map(|i| &self.members[i]);
            let broken = member.is_none_or(|m| {
                m.dead || m.rift_gate.is_some() || m.hp < start_hp || (m.position.x - fx).hypot(m.position.y - fy) > CHANNEL_KEEP_RADIUS
            });
            if broken {
                self.goblin.channels.swap_remove(index);
                self.goblin.dirty = true;
                if let Some(m) = member {
                    log!("방 {} 황금 고블린 조사 끊김: {}", self.team_code, m.name);
                }
                continue;
            }
            if now_ms >= end_ms {
                let member = member.expect("checked above");
                let team = member.team as usize;
                log!("방 {} 황금 고블린 흔적: 팀 {} ({}초)", self.team_code, team, trail_ms / 1000);
                if team < self.goblin.trail_until.len() {
                    self.goblin.trail_until[team] = now_ms + trail_ms;
                }
                self.goblin.channels.swap_remove(index);
                self.goblin.dirty = true;
                continue;
            }
            index += 1;
        }
    }

    /// 몬스터가 죽었다: 고블린이면 잡은 팀에 골드를 주고 true
    pub(super) fn goblin_killed(&mut self, monster_id: u16, killer_id: u32) -> bool {
        if self.goblin.phase != GoblinPhase::Active.raw() || monster_id != self.goblin.goblin_id {
            return false;
        }
        let team = self.find(killer_id).map_or(0, |i| self.members[i].team);
        self.goblin.phase = GoblinPhase::Caught.raw();
        self.goblin.caught_team = team;
        self.goblin.channels.clear();
        self.goblin.dirty = true;
        log!("방 {} 황금 고블린 잡힘: 팀 {} (한 사람 골드 {})", self.team_code, team, GOBLIN_GOLD);
        if team != 0 {
            for member in self.members.iter_mut().filter(|m| m.team == team) {
                member.gold += GOBLIN_GOLD;
            }
            for member in self.members.iter().filter(|m| m.team == team) {
                self.broadcast(buffer(&super::progress_packet(member, 0, ProgressReason::Goblin, 0)));
            }
        }
        true
    }

    fn goblin_state_for(&self, member: &Member, now_ms: u32) -> SGoblinState {
        let g = &self.goblin;
        let mut state = make::<SGoblinState>();
        state.phase = g.phase;
        state.footprint_x = g.footprint.0;
        state.footprint_y = g.footprint.1;
        state.footprint_radius = FOOTPRINT_RADIUS;
        state.spawn_server_ms = g.spawn_ms;
        state.despawn_server_ms = g.despawn_ms;
        state.goblin_id = g.goblin_id;
        state.caught_team = g.caught_team;
        state.reward_gold = GOBLIN_GOLD;
        if g.phase == GoblinPhase::Active.raw() {
            let until = g.trail_until.get(member.team as usize).copied().unwrap_or(0);
            if until > now_ms {
                state.trail_until_server_ms = until;
                if let Some(goblin) = self.monsters.as_ref().and_then(|m| m.monster(g.goblin_id)) {
                    state.goblin_x = goblin.x;
                    state.goblin_y = goblin.y;
                }
            }
            if let Some(channel) = g.channels.iter().find(|c| c.0 == member.player_id) {
                state.channel_end_server_ms = channel.1;
            }
        }
        state
    }

    /// 받는 사람의 팀마다 흔적·조사 값이 다르므로 한 사람씩 보낸다
    pub(super) fn broadcast_goblin_state(&self, now_ms: u32) {
        for member in &self.members {
            member.session.send(buffer(&self.goblin_state_for(member, now_ms)));
        }
    }
}
