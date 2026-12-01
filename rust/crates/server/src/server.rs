//! 접속을 받아 세션을 만든다.
//!
//! 접속 수 제한: 전체 동시 접속과 IP 하나의 동시 접속에 상한을 둔다. 넘는 접속은 받자마자 닫는다.
//! 같은 PC에서 클라이언트·봇을 여러 개 띄워 시험하므로 루프백(127.0.0.1, ::1)은 IP별 상한을 보지 않는다(전체 상한은 본다).

use crate::log;
use crate::room_manager::RoomManager;
use crate::session;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

/// 접속 제한. 0인 상한은 제한하지 않는다.
#[derive(Clone, Copy, Debug)]
pub struct ConnectionLimits {
    /// 전체 동시 접속 수
    pub max_sessions: usize,
    /// IP 하나의 동시 접속 수(루프백 제외)
    pub max_sessions_per_ip: usize,
    /// 접속 뒤 이 시간 안에 로그인(C_Login)하지 않으면 끊는다
    pub login_timeout: Duration,
    /// 로그인 뒤 이 시간 동안 아무 패킷도 오지 않으면 끊는다. 클라이언트는 방에서 0.2초마다 C_Ping을 보낸다
    pub idle_timeout: Duration,
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        ConnectionLimits {
            max_sessions: 256,
            max_sessions_per_ip: 16,
            login_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Default)]
struct Counts {
    total: usize,
    per_ip: HashMap<IpAddr, usize>,
    rejected: u64,
    last_reject_log: Option<Instant>,
}

/// 세션 하나가 끝날 때(패닉 포함) 접속 수를 돌려준다.
struct Slot {
    counts: Arc<Mutex<Counts>>,
    ip: IpAddr,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut counts = self.counts.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        counts.total = counts.total.saturating_sub(1);
        if let Some(count) = counts.per_ip.get_mut(&self.ip) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.per_ip.remove(&self.ip);
            }
        }
    }
}

/// 접속 자리를 하나 잡는다. 상한을 넘으면 `None`(거부 로그는 1초에 한 번).
fn try_acquire(counts: &Arc<Mutex<Counts>>, limits: &ConnectionLimits, ip: IpAddr) -> Option<Slot> {
    let mut guard = counts.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let per_ip = guard.per_ip.get(&ip).copied().unwrap_or(0);
    let over_total = limits.max_sessions > 0 && guard.total >= limits.max_sessions;
    let over_ip = limits.max_sessions_per_ip > 0 && !ip.is_loopback() && per_ip >= limits.max_sessions_per_ip;
    if over_total || over_ip {
        guard.rejected += 1;
        let now = Instant::now();
        if guard.last_reject_log.is_none_or(|last| now - last >= Duration::from_secs(1)) {
            guard.last_reject_log = Some(now);
            log!(
                "접속 거부: {} ({}, 전체 {}명, 이 IP {}명, 누적 거부 {})",
                ip,
                if over_total { "전체 접속 상한" } else { "IP별 접속 상한" },
                guard.total,
                per_ip,
                guard.rejected
            );
        }
        return None;
    }
    guard.total += 1;
    *guard.per_ip.entry(ip).or_insert(0) += 1;
    Some(Slot { counts: counts.clone(), ip })
}

/// 기본 접속 제한으로 접속을 받는다.
pub async fn serve(listener: TcpListener, rooms: Arc<RoomManager>) {
    serve_with(listener, rooms, ConnectionLimits::default()).await
}

/// 접속을 계속 받는다. 세션마다 태스크를 띄운다. 끝나지 않는다(런타임이 내려가면 같이 끝난다).
///
/// Windows에서 tokio는 SO_REUSEADDR를 켜지 않는다: 이미 떠 있는 서버와 같은 포트를 또 열 수 없다(두 번째 서버는 오류로 끝난다).
pub async fn serve_with(listener: TcpListener, rooms: Arc<RoomManager>, limits: ConnectionLimits) {
    let counts = Arc::new(Mutex::new(Counts::default()));
    let mut next_session_id = 0u32;
    loop {
        match listener.accept().await {
            Ok((socket, remote)) => {
                let Some(slot) = try_acquire(&counts, &limits, remote.ip()) else {
                    drop(socket); // 받자마자 닫는다
                    continue;
                };
                let _ = socket.set_nodelay(true); // 작은 이동 패킷을 모으지 않고 바로 보낸다
                next_session_id = next_session_id.wrapping_add(1);
                let rooms = rooms.clone();
                let id = next_session_id;
                tokio::spawn(async move {
                    let _slot = slot;
                    session::run(socket, remote, rooms, id, limits).await;
                });
            }
            Err(error) => log!("accept 실패: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(total: usize, per_ip: usize) -> ConnectionLimits {
        ConnectionLimits { max_sessions: total, max_sessions_per_ip: per_ip, ..ConnectionLimits::default() }
    }

    #[test]
    fn per_ip_limit_applies_to_remote_addresses_only() {
        let counts = Arc::new(Mutex::new(Counts::default()));
        let remote: IpAddr = "192.168.0.10".parse().unwrap();
        let other: IpAddr = "192.168.0.11".parse().unwrap();
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let limits = limits(10, 2);
        let a = try_acquire(&counts, &limits, remote).expect("first");
        let _b = try_acquire(&counts, &limits, remote).expect("second");
        assert!(try_acquire(&counts, &limits, remote).is_none(), "third from same IP is rejected");
        assert!(try_acquire(&counts, &limits, other).is_some(), "other IP is fine");
        let local: Vec<_> = (0..5).map(|_| try_acquire(&counts, &limits, loopback).expect("loopback ignores per-IP limit")).collect();
        drop(a);
        assert!(try_acquire(&counts, &limits, remote).is_some(), "slot returns when a session ends");
        drop(local);
        assert_eq!(counts.lock().unwrap().per_ip.get(&loopback), None);
    }

    use crate::room::{RoomCommand, RoomOptions};
    use asc_protocol::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn start(limits: ConnectionLimits) -> (std::net::SocketAddr, Arc<RoomManager>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let rooms = Arc::new(RoomManager::new(RoomOptions::default()));
        tokio::spawn(serve_with(listener, rooms.clone(), limits));
        (address, rooms)
    }

    /// 서버가 연결을 닫을 때까지 받은 것을 버린다. `within` 안에 닫히면 true.
    async fn closed_within(socket: &mut TcpStream, within: Duration) -> bool {
        let drain = async {
            let mut buffer = [0u8; 4096];
            while matches!(socket.read(&mut buffer).await, Ok(n) if n > 0) {}
        };
        tokio::time::timeout(within, drain).await.is_ok()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn silent_connection_is_closed_after_login_timeout() {
        let limits = ConnectionLimits { login_timeout: Duration::from_millis(200), ..ConnectionLimits::default() };
        let (address, _) = start(limits).await;
        let mut socket = TcpStream::connect(address).await.unwrap();
        assert!(closed_within(&mut socket, Duration::from_secs(3)).await, "로그인하지 않으면 끊는다");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idle_session_is_closed_and_room_panic_disconnects_players() {
        let limits = ConnectionLimits { idle_timeout: Duration::from_millis(300), ..ConnectionLimits::default() };
        let (address, rooms) = start(limits).await;

        // 로그인 뒤 아무것도 보내지 않으면 끊는다
        let mut idle = TcpStream::connect(address).await.unwrap();
        let mut login = make::<CLogin>();
        login.version = VERSION;
        copy_name(&mut login.name, "idle");
        idle.write_all(&encode(&login)).await.unwrap();
        assert!(closed_within(&mut idle, Duration::from_secs(3)).await, "패킷이 없으면 끊는다");

        // 방에 들어간 사람은 방 태스크가 패닉하면 바로 끊긴다(무응답 기한보다 먼저 확인하도록 기한을 늘린다)
        let limits = ConnectionLimits { idle_timeout: Duration::from_secs(30), ..ConnectionLimits::default() };
        let (address, rooms_b) = start(limits).await;
        drop(rooms);
        let mut player = TcpStream::connect(address).await.unwrap();
        player.write_all(&encode(&login)).await.unwrap();
        let mut enter = make::<CEnterRoom>();
        enter.mode = RoomMode::Practice.raw();
        enter.team_code = 9;
        player.write_all(&encode(&enter)).await.unwrap();
        let mut room = None;
        for _ in 0..100 {
            if rooms_b.room_count() == 1 {
                room = rooms_b.reserve(RoomMode::Practice, 9, 0).ok();
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let room = room.expect("방이 만들어져야 한다");
        let _ = room.send(RoomCommand::Panic).await;
        assert!(closed_within(&mut player, Duration::from_secs(3)).await, "방이 죽으면 끊는다");
    }

    #[test]
    fn total_limit_includes_loopback() {
        let counts = Arc::new(Mutex::new(Counts::default()));
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let limits = limits(2, 0);
        let _a = try_acquire(&counts, &limits, loopback).unwrap();
        let _b = try_acquire(&counts, &limits, loopback).unwrap();
        assert!(try_acquire(&counts, &limits, loopback).is_none());
    }
}
