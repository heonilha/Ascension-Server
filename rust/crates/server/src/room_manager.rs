//! (모드, teamCode) → 방 대응표. 매치에서 teamCode는 판 번호다.
//!
//! 정원(방 전체, 매치는 팀별 3명도) 확인을 여기서 뮤텍스 안에 끝내기 때문에, 두 명이 동시에 마지막 자리에
//! 들어오려 해도 한 명만 성공한다. 방에 들어가는 일 자체는 방 태스크에서 처리한다.
//!
//! 방 태스크가 패닉으로 끝나면 그 방의 세션은 끊긴다(`RoomHandle::closed`). 대응표에 남은 죽은 방은 다음 입장 때
//! 새 방으로 바꾸고, 끊기는 옛 세션의 `release`는 방 번호(`RoomHandle::serial`)가 달라 새 방의 자리를 건드리지 않는다.
//!
//! 판 번호(teamCode)는 클라이언트가 정하므로, 번호만 바꿔 방을 끝없이 만들지 못하게 동시에 열 수 있는 방 수를 제한한다.

use crate::room::{self, RoomHandle, RoomOptions};
use asc_game::combat_rules::capacity_for;
use crate::log;
use asc_protocol::{EnterResult, RoomMode, MAX_TEAMS, MAX_TEAM_PLAYERS};
use std::collections::HashMap;
use std::sync::Mutex;

struct Entry {
    room: RoomHandle,
    reserved: u32,
    /// 매치 팀별 자리(인덱스 = 팀 번호, 0은 쓰지 않음)
    team_reserved: [u32; MAX_TEAMS as usize + 1],
}

/// 동시에 열 수 있는 방 수 기본값. 매치 방 하나가 몬스터를 최대 160마리 계산하므로 넉넉하지만 끝없지는 않게.
pub const DEFAULT_MAX_ROOMS: usize = 64;

pub struct RoomManager {
    options: RoomOptions,
    rooms: Mutex<HashMap<u64, Entry>>,
    max_rooms: usize,
}

fn key(mode: RoomMode, team_code: u32) -> u64 {
    ((mode.raw() as u64) << 32) | team_code as u64
}

impl RoomManager {
    pub fn new(options: RoomOptions) -> RoomManager {
        Self::with_max_rooms(options, DEFAULT_MAX_ROOMS)
    }

    /// `max_rooms`: 동시에 열 수 있는 방 수(0이면 제한 없음). 넘으면 새 방 입장을 `RoomFull`로 거부한다.
    pub fn with_max_rooms(options: RoomOptions, max_rooms: usize) -> RoomManager {
        RoomManager { options, rooms: Mutex::new(HashMap::new()), max_rooms }
    }

    /// 매치 팀 번호가 맞는지. 연습 방은 팀을 보지 않는다.
    pub fn valid_team(mode: RoomMode, team: u8) -> bool {
        mode == RoomMode::Practice || (1..=MAX_TEAMS).contains(&team)
    }

    /// 자리를 하나 잡는다. 방이 없으면 만든다(tokio 런타임 안에서 불러야 한다).
    /// 방이 가득 찼으면 `RoomFull`, 매치에서 그 팀이 3명이면 `TeamFull`. `team`은 `valid_team`으로 확인한 값이어야 한다.
    pub fn reserve(&self, mode: RoomMode, team_code: u32, team: u8) -> Result<RoomHandle, EnterResult> {
        let mut rooms = self.rooms.lock().unwrap();
        let key = key(mode, team_code);
        if rooms.get(&key).is_some_and(|entry| entry.room.is_closed()) {
            // 패닉으로 끝난 방: 남은 세션은 끊기는 중이다. 새 방을 만든다.
            log!("방 {team_code}: 끝난 방을 새 방으로 바꿈");
            rooms.remove(&key);
        }
        if !rooms.contains_key(&key) && self.max_rooms > 0 && rooms.len() >= self.max_rooms {
            log!("방 {team_code}: 열린 방이 {}개라 새 방을 만들지 않음", rooms.len());
            return Err(EnterResult::RoomFull);
        }
        let entry = rooms.entry(key).or_insert_with(|| Entry {
            room: room::spawn(mode, team_code, self.options.clone()),
            reserved: 0,
            team_reserved: [0; MAX_TEAMS as usize + 1],
        });
        if entry.reserved >= capacity_for(mode) as u32 {
            return Err(EnterResult::RoomFull);
        }
        if mode == RoomMode::Match && entry.team_reserved[team as usize] >= MAX_TEAM_PLAYERS as u32 {
            return Err(EnterResult::TeamFull);
        }
        entry.reserved += 1;
        if mode == RoomMode::Match {
            entry.team_reserved[team as usize] += 1;
        }
        Ok(entry.room.clone())
    }

    /// `reserve`로 잡은 자리를 돌려준다. 마지막 자리면 방을 닫는다:
    /// 대응표에서 지우면 방으로 가는 채널이 모두 닫히고, 방 태스크는 남은 명령을 처리한 뒤 끝난다.
    /// `room_serial`: 자리를 잡은 방의 번호. 그 사이 방이 새로 만들어졌으면(옛 방 패닉) 아무것도 하지 않는다.
    pub fn release(&self, mode: RoomMode, team_code: u32, team: u8, room_serial: u64) {
        let mut rooms = self.rooms.lock().unwrap();
        let key = key(mode, team_code);
        if let Some(entry) = rooms.get_mut(&key).filter(|entry| entry.room.serial() == room_serial) {
            entry.reserved = entry.reserved.saturating_sub(1);
            if mode == RoomMode::Match {
                entry.team_reserved[team as usize] = entry.team_reserved[team as usize].saturating_sub(1);
            }
            if entry.reserved == 0 {
                rooms.remove(&key);
            }
        }
    }

    pub fn room_count(&self) -> usize {
        self.rooms.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::RoomCommand;
    use std::time::Duration;

    async fn wait_closed(room: &RoomHandle) {
        tokio::time::timeout(Duration::from_secs(5), room.closed()).await.expect("방 태스크가 끝나야 한다");
    }

    #[tokio::test]
    async fn panicked_room_is_replaced_and_old_release_is_ignored() {
        let rooms = RoomManager::new(RoomOptions::default());
        let old = rooms.reserve(RoomMode::Practice, 5, 0).unwrap();
        let _ = old.send(RoomCommand::Panic).await;
        wait_closed(&old).await;
        assert!(old.is_closed());

        // 다음 입장은 새 방으로 간다. 옛 방 세션의 release는 새 방의 자리를 건드리지 않는다.
        let new = rooms.reserve(RoomMode::Practice, 5, 0).unwrap();
        assert_ne!(new.serial(), old.serial());
        assert!(!new.is_closed());
        rooms.release(RoomMode::Practice, 5, 0, old.serial());
        assert_eq!(rooms.room_count(), 1);
        rooms.release(RoomMode::Practice, 5, 0, new.serial());
        assert_eq!(rooms.room_count(), 0);
    }

    #[tokio::test]
    async fn room_count_is_capped() {
        let rooms = RoomManager::with_max_rooms(RoomOptions::default(), 2);
        let a = rooms.reserve(RoomMode::Practice, 1, 0).unwrap();
        rooms.reserve(RoomMode::Practice, 2, 0).unwrap();
        assert!(matches!(rooms.reserve(RoomMode::Practice, 3, 0), Err(EnterResult::RoomFull)));
        assert!(rooms.reserve(RoomMode::Practice, 1, 0).is_ok(), "이미 있는 방에는 들어갈 수 있다");
        rooms.release(RoomMode::Practice, 1, 0, a.serial());
        rooms.release(RoomMode::Practice, 1, 0, a.serial());
        assert!(rooms.reserve(RoomMode::Practice, 3, 0).is_ok(), "방이 닫히면 새 방을 열 수 있다");
    }
}
