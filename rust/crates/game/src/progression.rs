//! 레벨·경험치·포인트(스킬·각성·스탯). 네트워크를 모르는 순수 계산이다.
//!
//! 기준: Ascension-Team `Docs/11.26기획안.md` "레벨과 스킬 포인트", "스탯".
//! - 최대 레벨 20. 1레벨부터 레벨마다 스킬 포인트 1개(12레벨에 12개), 15·17레벨에 각성 포인트 1개.
//! - 레벨업마다 스탯 포인트 3개(12레벨 33 · 15레벨 42 · 17레벨 48 · 20레벨 57).
//! - 경험치는 몬스터 처치 + 플레이어 처치. 나보다 레벨 높은 플레이어를 잡으면 더 많이 받는다.
//!
//! 기획안에 아직 없는 값(임시, 플레이 시험으로 조정): 레벨별 필요 경험치(`xp_to_next`),
//! 몬스터 처치 경험치(`MONSTER_XP`, 1인 데모 경험치 구슬 값), 플레이어 처치 경험치(`player_kill_xp`).
//! 1라운드(15분) 끝에 12레벨이 되려면 1,045 경험치가 필요하다(몬스터 검병 기준 약 9초에 한 마리).

pub const MAX_LEVEL: u8 = 20;
/// 이 레벨까지 레벨마다 스킬 포인트를 1개 받는다
pub const SKILL_POINT_LAST_LEVEL: u8 = 12;
/// 각성 포인트를 받는 레벨
pub const AWAKENING_LEVELS: [u8; 2] = [15, 17];
/// 레벨업 한 번에 받는 스탯 포인트
pub const STAT_POINTS_PER_LEVEL: u16 = 3;
/// 데모 서버의 시작 레벨(`--start-level`, 기본 12): 시험하기 쉽게 스킬 포인트 12개를 모두 받은 채 시작한다.
/// 기획(1레벨 시작)은 `--start-level 1`.
pub const DEMO_START_LEVEL: u8 = 12;
/// 몬스터 종류별 처치 경험치: 0 망령 검병, 1 폭주 망령, 2 망령 지휘관, 3 황금 고블린(골드로 받음),
/// v21: 4 야수, 5 우두머리, 6 골렘, 7 골렘 정예, 8 정령, 9 정령 정예, 10 독거미, 11 독거미 정예
pub const MONSTER_XP: [u32; 13] = [8, 12, 40, 0, 6, 40, 30, 75, 14, 45, 14, 45, 14];

/// 레벨 곡선. Ascension(기본)과 ToR(원고 5-4, `--tor-skills 1` 방)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Curve {
    #[default]
    Ascension,
    Tor,
}

/// ToR 경험치 단위 u(원고 5-4: 일반 몬스터 1마리). 서버 정수 경험치 10 = 1u(현상금 2.4u 같은 소수를 담으려고)
pub const TOR_U: u32 = 10;
/// ToR 최대 레벨(원고 18)
pub const TOR_MAX_LEVEL: u8 = 18;

impl Curve {
    pub fn max_level(self) -> u8 {
        match self {
            Curve::Ascension => MAX_LEVEL,
            Curve::Tor => TOR_MAX_LEVEL,
        }
    }

    /// `level`에서 다음 레벨까지. 최대 레벨이면 0
    pub fn xp_to_next(self, level: u8) -> u32 {
        match self {
            Curve::Ascension => xp_to_next(level),
            // 원고 5-4: 10 + (레벨 − 1) u. Lv15부터 크게 늘리는 폭은 아직 미정(클라이언트 데모와 같이 그대로)
            Curve::Tor if level >= TOR_MAX_LEVEL => 0,
            Curve::Tor => (10 + level.max(1) as u32 - 1) * TOR_U,
        }
    }

    /// 1레벨 0 경험치에서 `level`까지
    pub fn total_xp_for(self, level: u8) -> u32 {
        (1..level.min(self.max_level())).map(|l| self.xp_to_next(l)).sum()
    }
}

/// ToR 몬스터 처치 경험치(원고 8-2 u 단위 × TOR_U). 원거리 졸개 5u = 데모 1인 라운드와 같은 값(4마리 = Lv11→12)
pub fn tor_monster_xp(kind: u8) -> u32 {
    match kind {
        crate::monsters::family::TOR_RANGED | crate::monsters::family::TOR_MELEE => 5 * TOR_U,
        crate::monsters::family::TOR_ELITE => 10 * TOR_U, // 데모 정예와 같게 10u
        _ => TOR_U,
    }
}

/// ToR 처치 현상금(원고 8-3): 4u × (1 + 0.2 × (상대 레벨 − 내 레벨)), 0.5배(2u)~2배(8u)
pub fn tor_kill_xp(killer: u8, victim: u8) -> u32 {
    let tenths = (10 + 2 * (victim as i32 - killer as i32)).clamp(5, 20) as u32; // 배율 × 10
    4 * TOR_U * tenths / 10
}

/// `level`에서 다음 레벨까지 필요한 경험치. 최대 레벨이면 0.
pub fn xp_to_next(level: u8) -> u32 {
    if level >= MAX_LEVEL {
        return 0;
    }
    20 + 15 * (level.max(1) as u32 - 1)
}

/// 1레벨 0 경험치에서 `level`까지 필요한 경험치 합
pub fn total_xp_for(level: u8) -> u32 {
    (1..level.min(MAX_LEVEL)).map(xp_to_next).sum()
}

/// 레벨 `victim`인 플레이어를 레벨 `killer`가 쓰러뜨렸을 때의 경험치.
/// 기본 20 + 상대 레벨 × 10. 기획 수정(2026-12-09) "레벨 차이만큼 경험치 현상금": 상대가 높으면
/// 그 레벨 차이만큼(상대 레벨까지 오르는 데 필요한 경험치) 현상금을 더 받는다. 낮은 상대는 기본만.
/// (이전: 레벨 차 1마다 25%씩, 최대 2배)
pub fn player_kill_xp(killer: u8, victim: u8) -> u32 {
    20 + 10 * victim as u32 + kill_bounty_xp(killer, victim)
}

/// 레벨 차이 현상금: `killer`가 `victim` 레벨까지 오르는 데 필요한 경험치(상대가 낮거나 같으면 0)
pub fn kill_bounty_xp(killer: u8, victim: u8) -> u32 {
    total_xp_for(victim).saturating_sub(total_xp_for(killer))
}

/// 플레이어 한 명의 성장 상태(한 판 동안 유지, 죽어도 잃지 않는다).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub level: u8,
    /// 현재 레벨 안에서 모은 경험치
    pub xp: u32,
    /// 받은 포인트 합(쓰는 것은 클라이언트의 스킬·스탯 화면이 맡는다)
    pub skill_points: u8,
    pub awakening_points: u8,
    pub stat_points: u16,
    /// 레벨 곡선(ToR 방은 `Curve::Tor`)
    pub curve: Curve,
}

impl Default for Progress {
    fn default() -> Self {
        // 1레벨에 첫 스킬 포인트 1개
        Progress { level: 1, xp: 0, skill_points: 1, awakening_points: 0, stat_points: 0, curve: Curve::Ascension }
    }
}

impl Progress {
    /// `level` 레벨 0 경험치에서 시작하는 진행(그 레벨까지 받는 포인트를 모두 받은 상태). 0·1은 기본값.
    pub fn at_level(level: u8) -> Self {
        Self::at_level_on(level, Curve::Ascension)
    }

    /// `curve` 곡선으로 `level` 레벨 0 경험치
    pub fn at_level_on(level: u8, curve: Curve) -> Self {
        let mut p = Progress { curve, ..Progress::default() };
        p.gain(curve.total_xp_for(level.clamp(1, curve.max_level())));
        p
    }

    /// 다음 레벨까지(이 진행의 곡선)
    pub fn xp_to_next(&self) -> u32 {
        self.curve.xp_to_next(self.level)
    }

    /// 경험치를 더하고 오른 레벨 수를 돌려준다. 최대 레벨에서는 경험치가 더 쌓이지 않는다.
    /// 포인트 규칙은 곡선과 상관없이 같다(ToR 클라이언트는 포인트를 쓰지 않는다).
    pub fn gain(&mut self, amount: u32) -> u8 {
        let curve = self.curve;
        let max_level = curve.max_level();
        let mut gained = 0;
        if self.level >= max_level {
            return 0;
        }
        self.xp += amount;
        while self.level < max_level && self.xp >= curve.xp_to_next(self.level) {
            self.xp -= curve.xp_to_next(self.level);
            self.level += 1;
            gained += 1;
            self.stat_points += STAT_POINTS_PER_LEVEL;
            if self.level <= SKILL_POINT_LAST_LEVEL {
                self.skill_points += 1;
            }
            if AWAKENING_LEVELS.contains(&self.level) {
                self.awakening_points += 1;
            }
        }
        if self.level >= max_level {
            self.xp = 0;
        }
        gained
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_reaches_round_targets() {
        assert_eq!((xp_to_next(1), xp_to_next(11), xp_to_next(19), xp_to_next(20)), (20, 170, 290, 0));
        assert_eq!(total_xp_for(12), 1045);
        assert_eq!(total_xp_for(15), 1645);
        assert_eq!(total_xp_for(17), 2120);
        assert_eq!(total_xp_for(20), 2945);
    }

    #[test]
    fn points_follow_the_plan_table() {
        let at = |level: u8| {
            let mut p = Progress::default();
            p.gain(total_xp_for(level));
            assert_eq!((p.level, p.xp), (level, 0));
            (p.skill_points, p.awakening_points, p.stat_points)
        };
        assert_eq!(at(1), (1, 0, 0));
        assert_eq!(at(4), (4, 0, 9));
        assert_eq!(at(12), (12, 0, 33));
        assert_eq!(at(15), (12, 1, 42));
        assert_eq!(at(17), (12, 2, 48));
        assert_eq!(at(20), (12, 2, 57));
    }

    #[test]
    fn gain_carries_over_and_stops_at_max() {
        let mut p = Progress::default();
        assert_eq!(p.gain(19), 0);
        assert_eq!(p.gain(1 + 35 + 5), 2); // 20 → 2레벨, 35 → 3레벨, 남은 5
        assert_eq!((p.level, p.xp), (3, 5));
        assert!(p.gain(100_000) > 0);
        assert_eq!((p.level, p.xp), (MAX_LEVEL, 0));
        assert_eq!(p.gain(500), 0);
        assert_eq!(p.xp, 0);
    }

    #[test]
    fn higher_level_victims_give_more() {
        assert_eq!(player_kill_xp(5, 5), 70);
        assert_eq!(player_kill_xp(10, 5), 70); // 낮은 상대는 현상금 없음
        assert_eq!(kill_bounty_xp(5, 7), xp_to_next(5) + xp_to_next(6)); // 80 + 95
        assert_eq!(player_kill_xp(5, 7), 90 + 175);
        let mut p = Progress::default();
        p.gain(total_xp_for(5));
        p.gain(player_kill_xp(5, 7));
        assert!(p.level >= 7, "bounty_lifts_killer_to_victim_level");
    }

    #[test]
    fn tor_curve_follows_design_5_4_and_bounty_8_3() {
        let c = Curve::Tor;
        assert_eq!((c.xp_to_next(1), c.xp_to_next(11), c.xp_to_next(17), c.xp_to_next(18)), (100, 200, 260, 0));
        assert_eq!(c.total_xp_for(4), 330, "Lv4 누적 33u");
        let mut p = Progress::at_level_on(11, c);
        assert_eq!((p.level, p.xp), (11, 0));
        for _ in 0..4 {
            p.gain(tor_monster_xp(crate::monsters::family::TOR_RANGED));
        }
        assert_eq!((p.level, p.xp), (12, 0), "원거리 졸개 4마리 = Lv11→12");
        assert_eq!(Progress::at_level_on(30, c).level, 18);
        assert_eq!((tor_kill_xp(5, 5), tor_kill_xp(5, 7), tor_kill_xp(5, 1), tor_kill_xp(1, 18)), (40, 56, 20, 80));
    }
}
