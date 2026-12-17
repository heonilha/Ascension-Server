//! v21 몬스터 계열(야수 무리·골렘·정령·독거미) 규칙 시험. 지형 없이(맵 범위만) 돌린다.

use asc_game::monsters::{family, MonsterEvents, MonsterField, MonsterPlayer, Strike, Tell};
use asc_protocol::MonsterState;

fn player(x: f32, y: f32) -> MonsterPlayer {
    MonsterPlayer { id: 1, x, y, alive: true, zone: 0 }
}

/// `ms`만큼 50ms 틱으로 돌리고 그동안 생긴 예고를 모은다
fn run(field: &mut MonsterField, now: &mut u32, ms: u32, players: &[MonsterPlayer]) -> Vec<Tell> {
    let mut tells = Vec::new();
    let mut events = MonsterEvents::default();
    for _ in 0..ms / 50 {
        *now += 50;
        events.clear();
        field.update(*now, 0.05, players, &mut events);
        tells.extend(events.tells.iter().copied());
    }
    tells
}

fn field() -> MonsterField {
    let mut field = MonsterField::new(None, 7, 0);
    field.set_spawning(false);
    field
}

#[test]
fn reinforcements_bring_every_family_and_an_elite_at_60s() {
    let map = std::sync::Arc::new(
        asc_game::CollisionMap::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../data/CombatLab.txt")).expect("map loads"),
    );
    let mut f = MonsterField::new(Some(map.clone()), 20261209, 0);
    let mut now = 0;
    let players = [player(-750.0, 0.0), MonsterPlayer { id: 2, x: 600.0, y: 400.0, alive: true, zone: 0 }];
    let mut seen = [false; 12];
    let mut events = MonsterEvents::default();
    for _ in 0..(65 * 20) {
        now += 50;
        events.clear();
        f.update(now, 0.05, &players, &mut events);
        for m in f.monsters() {
            seen[m.kind as usize] = true;
            assert!(map.solid_clearance(asc_movement::Vec2 { x: m.x, y: m.y }) > 34.0, "monster_outside_obstacles");
        }
        if now == 59_000 {
            // 상한에 걸려 있으면 60초 정예가 생길 자리가 없다: 몇 마리 잡아 자리를 낸다
            for _ in 0..10 {
                let id = f.monsters().iter().find(|m| m.hittable()).unwrap().id;
                f.damage(id, 1, 1000.0, 0.0, 0.0, now, &mut events);
            }
        }
    }
    assert!(seen[..4].iter().all(|s| !s), "no_legacy_kinds: {seen:?}");
    for kind in [family::BEAST, family::GOLEM, family::SPIRIT, family::SPIDER] {
        assert!(seen[kind as usize], "family_{kind}_spawns: {seen:?}");
    }
    assert!([family::ALPHA, family::GOLEM_ELITE, family::SPIRIT_ELITE, family::SPIDER_ELITE].iter().any(|&k| seen[k as usize]), "elite_at_60s: {seen:?}");
}

#[test]
fn beast_bites_fast_and_golem_slowly() {
    let mut f = field();
    let beast = f.spawn_at(family::BEAST, 0.0, 0.0, 0).id;
    let golem = f.spawn_at(family::GOLEM, 3000.0, 0.0, 0).id;
    let mut now = 0;
    let tells = run(&mut f, &mut now, 100, &[player(120.0, 0.0), player(3150.0, 0.0)]);
    let bite = tells.iter().find(|t| t.monster_id == beast && !t.cancel).expect("beast_bites");
    assert!(matches!(bite.strike, Strike::Arc { .. }) && bite.hit_ms - bite.start_ms == 380, "beast_bite_380ms: {bite:?}");
    let slam = tells.iter().find(|t| t.monster_id == golem && !t.cancel).expect("golem_slams");
    assert_eq!(slam.hit_ms - slam.start_ms, 950, "golem_tell_950ms");
}

#[test]
fn alpha_howl_speeds_up_the_pack_and_its_death_routs_it() {
    let mut f = field();
    let alpha = f.spawn_at(family::ALPHA, 0.0, 0.0, 0).id;
    f.monster_mut(alpha).unwrap().pack = Some(9);
    let mut pack = Vec::new();
    for k in 0..3 {
        let id = f.spawn_at(family::BEAST, -200.0, -150.0 + k as f32 * 150.0, 0).id;
        f.monster_mut(id).unwrap().pack = Some(9);
        pack.push(id);
    }
    let mut now = 0;
    let p = [player(700.0, 0.0)];
    let tells = run(&mut f, &mut now, 100, &p);
    let howl = tells.iter().find(|t| t.monster_id == alpha).expect("alpha_howls");
    assert!(matches!(howl.strike, Strike::Howl { .. }) && howl.hit_ms - howl.start_ms == family::HOWL_TELL_MS, "howl_tell: {howl:?}");
    run(&mut f, &mut now, family::HOWL_TELL_MS + 100, &p);
    for &id in &pack {
        assert!(f.monster(id).unwrap().frenzy_until_ms > now, "pack_frenzied");
    }
    // 무리가 물러 붙으면 물기 예고가 0.6배로 빨라진다
    let p = [player(f.monster(pack[0]).unwrap().x + 100.0, f.monster(pack[0]).unwrap().y)];
    let tells = run(&mut f, &mut now, 300, &p);
    let bite = tells.iter().find(|t| t.monster_id == pack[0] && !t.cancel).expect("frenzied_bite");
    assert_eq!(bite.hit_ms - bite.start_ms, (380.0 * family::FRENZY_SCALE) as u32, "frenzied_bite_faster");

    let mut events = MonsterEvents::default();
    let hp = f.monster(alpha).unwrap().hp;
    f.damage(alpha, 1, hp + 1.0, 1.0, 0.0, now, &mut events);
    for &id in &pack {
        let m = f.monster(id).unwrap();
        assert!(m.routed && m.flee_until_ms > now && m.frenzy_until_ms == 0, "pack_routed_after_alpha_dies");
    }
    // 도망치는 동안 대상에게서 멀어진다
    let gap = |f: &MonsterField| {
        let m = f.monster(pack[1]).unwrap();
        (m.x - p[0].x).hypot(m.y - p[0].y)
    };
    let before = gap(&f);
    run(&mut f, &mut now, 1000, &p);
    assert!(gap(&f) > before + 200.0, "routed_pack_flees");
}

#[test]
fn golem_elite_slams_the_spot_then_exposes_its_core() {
    let mut f = field();
    let golem = f.spawn_at(family::GOLEM_ELITE, 0.0, 0.0, 0).id;
    let mut now = 0;
    let p = [player(400.0, 50.0)];
    let tells = run(&mut f, &mut now, 100, &p);
    let slam = tells.iter().find(|t| t.monster_id == golem).expect("elite_slams");
    match slam.strike {
        Strike::Slam { x, y, radius, .. } => assert!(x == 400.0 && y == 50.0 && radius == family::SLAM_RADIUS, "slam_at_target_spot"),
        other => panic!("slam expected: {other:?}"),
    }
    // 정예는 맞아도 끊기지 않는다
    let mut events = MonsterEvents::default();
    f.damage(golem, 1, 10.0, 1.0, 0.0, now, &mut events);
    assert!(events.tells.iter().all(|t| !t.cancel) && f.monster(golem).unwrap().phase == MonsterState::Tell, "elite_not_interrupted");
    run(&mut f, &mut now, family::SLAM_TELL_MS, &p);
    let m = f.monster(golem).unwrap();
    assert!(m.phase == MonsterState::Recover && m.exposed_until_ms > now, "core_exposed_after_slam");
    let hp = m.hp;
    f.damage(golem, 1, 10.0, 1.0, 0.0, now, &mut events);
    assert_eq!(hp - f.monster(golem).unwrap().hp, 10.0 * family::EXPOSED_SCALE, "exposed_core_takes_more");
    f.damage_typed(golem, 1, 10.0, true, 1.0, 0.0, now, &mut events);
    assert_eq!(hp - f.monster(golem).unwrap().hp, 15.0 + 22.5, "golem_weak_to_magic");
}

#[test]
fn spirit_keeps_its_distance_and_shoots_bolts() {
    let mut f = field();
    let spirit = f.spawn_at(family::SPIRIT, 0.0, 0.0, 0).id;
    f.monster_mut(spirit).unwrap().skill2_ready_ms = 2000; // 첫 구체를 늦춰 물러나는지 먼저 본다
    let mut now = 0;
    let p = [player(300.0, 0.0)];
    run(&mut f, &mut now, 1000, &p);
    assert!(f.monster(spirit).unwrap().x < -100.0, "spirit_backs_off");
    let tells = run(&mut f, &mut now, 1500, &p);
    let bolt = tells.iter().find(|t| t.monster_id == spirit).expect("spirit_shoots");
    match bolt.strike {
        Strike::Bolt { x, web, .. } => assert!(x == 300.0 && !web, "bolt_aims_at_target"),
        other => panic!("bolt expected: {other:?}"),
    }
    assert!(bolt.hit_ms > bolt.start_ms + family::BOLT_TELL_MS[0], "bolt_travels_after_tell");
    let mut events = MonsterEvents::default();
    let hp = f.monster(spirit).unwrap().hp;
    f.damage(spirit, 1, 10.0, 1.0, 0.0, now, &mut events);
    assert_eq!(hp - f.monster(spirit).unwrap().hp, 15.0, "spirit_weak_to_physical");
}

#[test]
fn spirit_elite_blinks_away_when_rushed() {
    let mut f = field();
    let spirit = f.spawn_at(family::SPIRIT_ELITE, 0.0, 0.0, 0).id;
    let mut now = 0;
    let tells = run(&mut f, &mut now, 100, &[player(200.0, 0.0)]);
    let blink = tells.iter().find(|t| t.monster_id == spirit).expect("elite_blinks");
    assert_eq!(blink.strike, Strike::Blink);
    let m = f.monster(spirit).unwrap();
    assert!((m.x + family::BLINK_DISTANCE).abs() < 1.0 && (blink.x - m.x).abs() < 1.0, "blinked_650cm_away: {}", m.x);
}

#[test]
fn spider_hides_until_close_then_pools_and_bites() {
    let mut f = field();
    let spider = f.spawn_at(family::SPIDER, 0.0, 0.0, 0).id;
    let mut now = 0;
    let mut events = MonsterEvents::default();
    run(&mut f, &mut now, 500, &[player(700.0, 0.0)]);
    assert_eq!(f.monster(spider).unwrap().phase, MonsterState::Burrowed, "stays_burrowed_far");
    let hp = f.monster(spider).unwrap().hp;
    f.damage(spider, 1, 10.0, 1.0, 0.0, now, &mut events);
    assert_eq!(f.monster(spider).unwrap().hp, hp, "burrowed_spider_cannot_be_hit");
    let p = [player(380.0, 0.0)];
    run(&mut f, &mut now, 100, &p);
    assert_eq!(f.monster(spider).unwrap().phase, MonsterState::Recover, "emerges_when_close");
    let tells = run(&mut f, &mut now, family::EMERGE_MS + 100, &p);
    let pool = tells.iter().find(|t| t.monster_id == spider).expect("spider_throws_poison");
    assert!(matches!(pool.strike, Strike::Pool { .. }) && pool.hit_ms - pool.start_ms == family::POOL_TELL_MS + family::POOL_FLIGHT_MS, "pool: {pool:?}");
    let near = [player(f.monster(spider).unwrap().x + 100.0, 0.0)];
    let tells = run(&mut f, &mut now, family::POOL_TELL_MS + family::POOL_RECOVER_MS + 200, &near);
    assert!(tells.iter().any(|t| t.monster_id == spider && matches!(t.strike, Strike::Arc { .. })), "spider_bites_up_close");
}

#[test]
fn spider_elite_webs_from_range() {
    let mut f = field();
    let spider = f.spawn_at(family::SPIDER_ELITE, 0.0, 0.0, 0).id;
    let mut now = 0;
    let p = [player(400.0, 0.0)];
    let tells = run(&mut f, &mut now, family::EMERGE_MS + 200, &p);
    let web = tells.iter().find(|t| t.monster_id == spider).expect("elite_webs");
    assert!(matches!(web.strike, Strike::Bolt { web: true, .. }), "web: {web:?}");
    // 정예는 경직되지 않는다
    let mut events = MonsterEvents::default();
    f.damage(spider, 1, 10.0, 1.0, 0.0, now, &mut events);
    assert!(f.monster(spider).unwrap().stagger_until_ms <= now, "elite_spider_not_staggered");
}

#[test]
fn tor_ranged_camp_waits_until_hit_keeps_10_to_16m_and_shoots_fast_bolts() {
    use asc_game::field::CampSpot;
    let mut f = field();
    f.set_camps(&[CampSpot { x: 0.0, y: 0.0, radius: 100.0, kinds: vec![family::TOR_RANGED] }], 0);
    let id = f.monsters()[0].id;
    assert_eq!(f.monster(id).unwrap().max_hp, family::TOR_HP);
    let mut now = 0;
    // 12.17: 가까이(5m) 와도 맞기 전에는 덤비지 않는다
    let near = run(&mut f, &mut now, 1500, &[player(500.0, 0.0)]);
    assert!(near.is_empty() && f.monster(id).unwrap().aggro.is_none(), "tor_ranged_waits_until_hit");
    // 맞으면 쏜다(예고 0.7초 + 초속 20m)
    f.damage(id, 1, 10.0, 0.0, 0.0, now, &mut MonsterEvents::default());
    let tells = run(&mut f, &mut now, 500, &[player(1200.0, 0.0)]);
    let bolt = tells.iter().find(|t| t.monster_id == id && !t.cancel).expect("tor_ranged_shoots_at_12m");
    match bolt.strike {
        Strike::Bolt { x, damage, radius, web, .. } => assert!(x == 1200.0 && damage == family::TOR_BOLT_DAMAGE && radius == family::TOR_BOLT_RADIUS && !web),
        other => panic!("bolt expected: {other:?}"),
    }
    let travel = bolt.hit_ms - bolt.start_ms - family::TOR_TELL_MS;
    let expect = ((1200.0 - f.monster(id).unwrap().x) / family::TOR_BOLT_SPEED * 1000.0) as u32;
    assert!(travel.abs_diff(expect) <= 60, "tor_bolt_flies_at_20mps: {travel} vs {expect}");
    // 5m까지 다가오면 물러난다
    let x0 = f.monster(id).unwrap().x;
    run(&mut f, &mut now, 1000, &[player(x0 + 500.0, 0.0)]);
    assert!(f.monster(id).unwrap().x < x0 - 100.0, "tor_ranged_backs_off");
}

#[test]
fn tor_melee_camp_waits_until_hit_then_swings_in_front() {
    use asc_game::field::CampSpot;
    let mut f = field();
    f.set_camps(&[CampSpot { x: 0.0, y: 0.0, radius: 320.0, kinds: vec![family::TOR_MELEE, family::TOR_RANGED, family::TOR_MELEE] }], 0);
    assert_eq!(f.monsters().len(), 3);
    let melee: Vec<u16> = f.monsters().iter().filter(|m| m.kind == family::TOR_MELEE).map(|m| m.id).collect();
    assert_eq!(melee.len(), 2);
    assert_eq!(f.monster(melee[0]).unwrap().max_hp, family::TOR_MELEE_HP);
    let mut now = 0;
    // 캠프 한가운데 서 있어도 맞기 전에는 가만히 있다
    let quiet = run(&mut f, &mut now, 2000, &[player(0.0, 0.0)]);
    assert!(quiet.is_empty() && f.monsters().iter().all(|m| m.aggro.is_none()), "tor_camp_waits_until_hit");
    // 하나를 치면 캠프 전체가 쫓고, 근접 졸개는 0.6초 예고 뒤 앞을 벤다
    f.damage(melee[0], 1, 10.0, 0.0, 0.0, now, &mut MonsterEvents::default());
    assert!(f.monsters().iter().all(|m| m.aggro == Some(1)), "tor_camp_chases_together");
    let tells = run(&mut f, &mut now, 3000, &[player(0.0, 0.0)]);
    let swing = tells.iter().find(|t| melee.contains(&t.monster_id) && !t.cancel).expect("tor_melee_swings");
    assert_eq!(swing.hit_ms - swing.start_ms, 600);
    match swing.strike {
        Strike::Arc { damage, range, .. } => assert!(damage == family::TOR_MELEE_DAMAGE && range == 300.0),
        other => panic!("arc expected: {other:?}"),
    }
}

#[test]
fn tor_elite_waits_until_hit_then_smashes_and_stays_exposed() {
    use asc_game::field::CampSpot;
    let mut f = field();
    f.set_camps(&[CampSpot { x: 0.0, y: 0.0, radius: 400.0, kinds: vec![family::TOR_ELITE] }], 0);
    let id = f.monsters()[0].id;
    assert_eq!(f.monster(id).unwrap().max_hp, family::TOR_ELITE_HP);
    let mut now = 0;
    let quiet = run(&mut f, &mut now, 2000, &[player(300.0, 0.0)]);
    assert!(quiet.is_empty() && f.monster(id).unwrap().aggro.is_none(), "tor_elite_waits_until_hit");
    f.damage(id, 1, 10.0, 0.0, 0.0, now, &mut MonsterEvents::default());
    // 6m: 대상 쪽 최대 3.2m 앞에 1.3초 바닥 원
    let tells = run(&mut f, &mut now, 1500, &[player(600.0, 0.0)]);
    let smash = tells.iter().find(|t| t.monster_id == id && !t.cancel).expect("tor_elite_smashes");
    assert_eq!(smash.hit_ms - smash.start_ms, family::TOR_SMASH_TELL_MS);
    match smash.strike {
        Strike::Slam { x, radius, damage, .. } => {
            let mx = f.monster(id).unwrap().x;
            assert!(x - mx <= family::TOR_SMASH_REACH + 1.0 && radius == family::TOR_SMASH_RADIUS && damage == family::TOR_SMASH_DAMAGE)
        }
        other => panic!("slam expected: {other:?}"),
    }
    // 찍은 뒤 박힌 동안 더 아프게 맞는다
    run(&mut f, &mut now, 100, &[player(600.0, 0.0)]);
    let hp = f.monster(id).unwrap().hp;
    f.damage(id, 1, 100.0, 0.0, 0.0, now, &mut MonsterEvents::default());
    assert_eq!(hp - f.monster(id).unwrap().hp, 100.0 * family::EXPOSED_SCALE, "tor_elite_exposed_after_smash");
}
