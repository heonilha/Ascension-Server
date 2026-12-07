//! 스킬 표와 공식. 표는 클라이언트와 같은 파일(`data/Skills.tsv`, 클라이언트 `Data/Skills.tsv`를 그대로 복사)을 빌드할 때 넣는다.
//!
//! 공식(클라이언트 `UCLSkillComponent`와 같다):
//! - 공격력: 물리 = 20 + 힘 × 2, 마법(지능 계열 스킬) = 20 + 지능 × 2 (v14, 기획 D-14·D-15)
//! - 피해 = 공격력 × 배율 × (1 + 해당 스탯 × 1%) × (1 + 0.2 × (단계 − 1)) × 각성 1.5
//! - 재사용 대기 = 쿨 × (1 − 0.1 × (단계 − 1)) × (1 − 지능 × 0.3%) (v14)
//! - 마나 없음(v14, D-14). 표의 Mana 칸은 읽지 않는다.
//! - 체력(v14): 최대 체력 = 100 + (체력 − 5) × 20, 방어력 = 체력 스탯(임시), 받는 피해 × 100 / (100 + 방어력)

use std::collections::HashMap;
use std::sync::OnceLock;

const TABLE: &str = include_str!("../../../../data/Skills.tsv");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    SelfOnly,
    Circle,
    Cone,
    Line,
    Projectile,
    Dash,
}

#[derive(Clone, Debug)]
pub struct SkillDef {
    pub id: String,
    pub number: u8,
    /// 0 검, 1 활
    pub weapon: u8,
    /// 0 힘, 1 민첩, 2 지능, 3 체력
    pub stat: u8,
    pub tier: u8,
    pub shape: Shape,
    pub range: f32,
    pub radius: f32,
    pub half_angle: f32,
    /// 0보다 크면 투사체(cm/s)
    pub speed: f32,
    pub multiplier: f32,
    pub hits: u32,
    pub interval_ms: u32,
    pub cooldown_ms: u32,
    pub cast_ms: u32,
    pub action_ms: u32,
    pub stagger_ms: u32,
    pub params: HashMap<String, f32>,
}

impl SkillDef {
    pub fn param(&self, key: &str, default: f32) -> f32 {
        self.params.get(key).copied().unwrap_or(default)
    }
    pub fn is_projectile(&self) -> bool {
        self.speed > 0.0
    }
}

fn ms(seconds: f32) -> u32 {
    (seconds * 1000.0).round().max(0.0) as u32
}

/// 표 전체(번호 순). 잘못된 줄이 있으면 빌드 후 첫 사용에서 멈춘다(시험이 잡는다).
pub fn table() -> &'static [SkillDef] {
    static SKILLS: OnceLock<Vec<SkillDef>> = OnceLock::new();
    SKILLS.get_or_init(|| parse(TABLE).expect("data/Skills.tsv"))
}

pub fn find(number: u8) -> Option<&'static SkillDef> {
    table().iter().find(|d| d.number == number)
}

pub fn parse(text: &str) -> Result<Vec<SkillDef>, String> {
    let mut header: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let cells: Vec<&str> = line.split('\t').map(str::trim).collect();
        if header.is_empty() {
            header = cells;
            continue;
        }
        let cell = |name: &str| header.iter().position(|h| *h == name).and_then(|i| cells.get(i).copied()).unwrap_or("");
        let num = |name: &str| cell(name).parse::<f32>().unwrap_or(0.0);
        let pick = |value: &str, names: &[&str]| names.iter().position(|n| *n == value).map(|i| i as u8);
        let id = cell("Id").to_string();
        let weapon = pick(cell("Weapon"), &["Sword", "Bow"]).ok_or(format!("{id}: Weapon"))?;
        let stat = pick(cell("Stat"), &["Strength", "Agility", "Intelligence", "Vitality"]).ok_or(format!("{id}: Stat"))?;
        let tier = pick(cell("Tier"), &["Basic", "Intermediate", "Advanced"]).ok_or(format!("{id}: Tier"))?;
        let shape = match cell("Shape") {
            "Self" => Shape::SelfOnly,
            "Circle" => Shape::Circle,
            "Cone" => Shape::Cone,
            "Line" => Shape::Line,
            "Projectile" => Shape::Projectile,
            "Dash" => Shape::Dash,
            other => return Err(format!("{id}: Shape {other}")),
        };
        let number = weapon * 12 + stat * 3 + tier + 1;
        if cell("Number").parse::<u8>().ok() != Some(number) {
            return Err(format!("{id}: Number {} != {number}", cell("Number")));
        }
        let mut params = HashMap::new();
        for pair in cell("Params").split(';').filter(|p| !p.trim().is_empty()) {
            let (key, value) = pair.split_once('=').ok_or(format!("{id}: Params {pair}"))?;
            params.insert(key.trim().to_string(), value.trim().parse::<f32>().map_err(|_| format!("{id}: Params {pair}"))?);
        }
        out.push(SkillDef {
            id,
            number,
            weapon,
            stat,
            tier,
            shape,
            range: num("Range"),
            radius: num("Radius"),
            half_angle: num("HalfAngle"),
            speed: num("Speed"),
            multiplier: num("Multiplier"),
            hits: num("Hits").round().max(0.0) as u32,
            interval_ms: ms(num("Interval")),
            cooldown_ms: ms(num("Cooldown")),
            cast_ms: ms(num("Cast")),
            action_ms: ms(num("Action")),
            stagger_ms: ms(num("Stagger")),
            params,
        });
    }
    Ok(out)
}

/// 힘·민첩 스탯 번호(클라이언트 ECLStat 순서)
pub const STAT_STR: u8 = 0;
pub const STAT_DEX: u8 = 1;
/// 지능 스탯 번호
pub const STAT_INT: u8 = 2;
/// 체력 스탯 번호
pub const STAT_VIT: u8 = 3;
/// 스탯 시작 값
pub const BASE_STAT: u16 = 5;

/// 공격력. 지능 계열 스킬은 마법 공격력(지능 × 2), 나머지는 물리 공격력(힘 × 2).
pub fn attack_power(stats: [u16; 4], magic: bool) -> f32 {
    20.0 + stats[if magic { STAT_INT as usize } else { 0 }] as f32 * 2.0
}

/// 한 번 맞을 때의 피해. `stats`는 [힘, 민첩, 지능, 체력].
pub fn damage(def: &SkillDef, stats: [u16; 4], rank: u8, awakened: bool) -> f32 {
    let attack = attack_power(stats, def.stat == STAT_INT);
    let rank_bonus = 1.0 + 0.2 * (rank.max(1) - 1) as f32;
    let awaken = if awakened { 1.5 } else { 1.0 };
    attack * def.multiplier * (1.0 + stats[def.stat as usize] as f32 * 0.01) * rank_bonus * awaken
}

/// 재사용 대기. 지능 1당 0.3% 줄어든다(최대 60%까지만).
pub fn cooldown_ms(def: &SkillDef, rank: u8, stats: [u16; 4]) -> u32 {
    let int_scale = 1.0 - (stats[STAT_INT as usize] as f32 * 0.003).min(0.6);
    (def.cooldown_ms as f32 * (1.0 - 0.1 * (rank.max(1) - 1) as f32) * int_scale).round() as u32
}

/// 최대 체력(버프 제외): 100 + (체력 − 5) × 20
pub fn max_hp(stats: [u16; 4]) -> f32 {
    100.0 + (stats[STAT_VIT as usize] as f32 - BASE_STAT as f32) * 20.0
}

/// 치명타(v17, 기획 12.05 G13): 확률 = 민첩 × 0.5%, 피해 배율 = 150% + 힘 × 1%
pub fn crit_chance(stats: [u16; 4]) -> f32 {
    (stats[STAT_DEX as usize] as f32 * 0.005).min(1.0)
}
pub fn crit_multiplier(stats: [u16; 4]) -> f32 {
    1.5 + stats[STAT_STR as usize] as f32 * 0.01
}

/// 공격 속도(v17): 기본 공격 간격 ÷ (1 + 민첩 × 1.5%), 최대 2배
pub fn attack_speed(stats: [u16; 4]) -> f32 {
    (1.0 + stats[STAT_DEX as usize] as f32 * 0.015).min(2.0)
}

/// 방어력(임시: 체력 스탯과 같다)
pub fn armor(stats: [u16; 4]) -> f32 {
    stats[STAT_VIT as usize] as f32
}

/// 방어력으로 줄인 받는 피해 배율: 100 / (100 + 방어력)
pub fn armor_scale(stats: [u16; 4]) -> f32 {
    100.0 / (100.0 + armor(stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_matches_numbering_and_formula() {
        let t = table();
        assert_eq!(t.len(), 24);
        let smash = find(1).unwrap();
        assert_eq!(smash.id, "Sword.Smash");
        assert_eq!((smash.cast_ms, smash.action_ms, smash.stagger_ms), (550, 1300, 500));
        // 클라이언트 시험과 같은 값: (20 + 5×2) × 200% × (1 + 5%) = 63
        assert!((damage(smash, [5; 4], 1, false) - 63.0).abs() < 0.01);
        assert!((damage(smash, [5; 4], 2, false) - 63.0 * 1.2).abs() < 0.01);
        // 재사용 대기: 강화 −10%, 지능 5 × 0.3% = −1.5%
        assert_eq!(cooldown_ms(smash, 2, [5, 5, 0, 5]), 3600);
        assert_eq!(cooldown_ms(smash, 2, [5; 4]), (4000.0f32 * 0.9 * 0.985).round() as u32);
        let multi = find(17).unwrap();
        assert!(multi.is_projectile() && multi.param("arrows", 1.0) == 3.0 && multi.interval_ms == 160);
        assert_eq!(find(24).unwrap().id, "Bow.Heal");
    }

    #[test]
    fn magic_skills_use_int_and_vitality_sets_hp_and_armor() {
        let t = table();
        let magic = t.iter().find(|d| d.stat == STAT_INT && d.multiplier > 0.0).unwrap();
        // 지능 15·힘 5: 마법 공격력 20 + 30 = 50
        let stats = [5, 5, 15, 5];
        let expected = 50.0 * magic.multiplier * (1.0 + 0.15);
        assert!((damage(magic, stats, 1, false) - expected).abs() < 0.01);
        assert_eq!(max_hp([5; 4]), 100.0);
        assert_eq!(max_hp([5, 5, 5, 10]), 200.0);
        assert!((armor_scale([5, 5, 5, 10]) - 100.0 / 110.0).abs() < 1e-6);
    }
}
