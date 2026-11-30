//! 스킬 표와 공식. 표는 클라이언트와 같은 파일(`data/Skills.tsv`, 클라이언트 `Data/Skills.tsv`를 그대로 복사)을 빌드할 때 넣는다.
//!
//! 공식(클라이언트 `UCLSkillComponent`와 같다):
//! - 피해 = (20 + 힘 × 2) × 배율 × (1 + 해당 스탯 × 1%) × (1 + 0.2 × (단계 − 1)) × 각성 1.5
//! - 재사용 대기 = 쿨 × (1 − 0.1 × (단계 − 1))
//! - 마나: 최대 100 + 지능 × 5, 초당 4 × (1 + 지능 × 1%) 회복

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
    pub mana: f32,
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
            mana: num("Mana"),
            cast_ms: ms(num("Cast")),
            action_ms: ms(num("Action")),
            stagger_ms: ms(num("Stagger")),
            params,
        });
    }
    Ok(out)
}

/// 한 번 맞을 때의 피해. `stats`는 [힘, 민첩, 지능, 체력].
pub fn damage(def: &SkillDef, stats: [u16; 4], rank: u8, awakened: bool) -> f32 {
    let attack = 20.0 + stats[0] as f32 * 2.0;
    let rank_bonus = 1.0 + 0.2 * (rank.max(1) - 1) as f32;
    let awaken = if awakened { 1.5 } else { 1.0 };
    attack * def.multiplier * (1.0 + stats[def.stat as usize] as f32 * 0.01) * rank_bonus * awaken
}

pub fn cooldown_ms(def: &SkillDef, rank: u8) -> u32 {
    (def.cooldown_ms as f32 * (1.0 - 0.1 * (rank.max(1) - 1) as f32)).round() as u32
}

pub fn max_mana(stats: [u16; 4]) -> f32 {
    100.0 + stats[2] as f32 * 5.0
}

pub fn mana_regen_per_second(stats: [u16; 4]) -> f32 {
    4.0 * (1.0 + stats[2] as f32 * 0.01)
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
        assert_eq!(cooldown_ms(smash, 2), 3600);
        let multi = find(17).unwrap();
        assert!(multi.is_projectile() && multi.param("arrows", 1.0) == 3.0 && multi.interval_ms == 160);
        assert_eq!(find(24).unwrap().id, "Bow.Heal");
    }
}
