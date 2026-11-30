use std::sync::Mutex;
use std::sync::{Arc, Weak};
use uuid::Uuid;

use pumpkin_data::BlockDirection;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::sound::Sound;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::entity::mob::spawn::{EntitySpawnReason, finalize_spawn};
use crate::entity::mob::vex::VexEntity;
use crate::entity::passive::sheep::SheepEntity;
use crate::world::World;
use crate::world::game_event::GameEventContext;

use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{look_at_entity::LookAtEntityGoal, swim::SwimGoal, wander_around::WanderAroundGoal},
    mob::{
        Mob, MobEntity,
        patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster},
        raider::{
            self, ObtainRaidLeaderBannerGoal, PathfindToRaidGoal, Raider, RaiderCelebrationGoal,
            RaiderData, RaiderMoveThroughVillageGoal,
        },
        spellcaster::{CastingSpellGoal, Spell, SpellcasterData, UseSpellGoal},
    },
    projectile::evoker_fangs::EvokerFangsEntity,
    r#type::from_type,
};

pub use crate::entity::mob::spellcaster::IllagerSpell;

const EVOKER_FLEES: &[Flee] = &[
    Flee::new(2, TargetMatch::Type(&EntityType::PLAYER), 8.0, 0.6, 1.0),
    raider::flee_creaking(3, 0.6, 1.0),
];

const EVOKER_HUNTS: &[Hunt] = &[
    Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true).forget_unseen_after(300),
    Hunt::new(3, TargetMatch::VILLAGER_LIKE, false).forget_unseen_after(300),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), false),
];

/// `DyeColor.BLUE` and `DyeColor.RED` ids.
const BLUE: u8 = 11;
const RED: u8 = 14;

pub struct EvokerEntity {
    pub mob_entity: MobEntity,
    pub raider_data: RaiderData,
    spellcaster: SpellcasterData,
    wololo_target: Mutex<Option<Weak<dyn EntityBase>>>,
}

impl EvokerEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        let evoker = Self {
            mob_entity,
            raider_data: RaiderData::default(),
            spellcaster: SpellcasterData::new(Sound::EntityEvokerCastSpell),
            wololo_target: Mutex::new(None),
        };
        let mob_arc = Arc::new(evoker);
        let mob_weak: Weak<Self> = Arc::downgrade(&mob_arc);
        let mob_interface_weak: Weak<dyn Mob> = {
            let mob_dyn: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_dyn)
        };

        {
            // Registered in vanilla order: patrol, raider, then the evoker's own.
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            goal_selector.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
            goal_selector.add_goal(1, Box::new(ObtainRaidLeaderBannerGoal::default()));
            goal_selector.add_goal(3, Box::new(PathfindToRaidGoal::default()));
            goal_selector.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
            goal_selector.add_goal(5, Box::new(RaiderCelebrationGoal));
            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(
                1,
                Box::new(CastingSpellGoal::new().with_fallback_look(wololo_target_of)),
            );
            fleeing::apply(goal_selector, EVOKER_FLEES);
            goal_selector.add_goal(
                4,
                Box::new(UseSpellGoal::new(SummonSpell {
                    evoker: mob_weak.clone(),
                })),
            );
            goal_selector.add_goal(
                5,
                Box::new(UseSpellGoal::new(FangsSpell {
                    evoker: mob_weak.clone(),
                })),
            );
            goal_selector.add_goal(
                6,
                Box::new(UseSpellGoal::new(WololoSpell { evoker: mob_weak })),
            );
            goal_selector.add_goal(8, Box::new(WanderAroundGoal::new(0.6)));
            goal_selector.add_goal(
                9,
                Box::new(LookAtEntityGoal::new(
                    mob_interface_weak.clone(),
                    &EntityType::PLAYER,
                    3.0,
                    1.0,
                    false,
                )),
            );
            goal_selector.add_goal(
                10,
                Box::new(LookAtEntityGoal::matching(
                    mob_interface_weak,
                    TargetMatch::Mob,
                    8.0,
                    0.02,
                    false,
                )),
            );

            let target_selector = &mob_arc.mob_entity.target_selector;
            target_selector.add_goal(1, raider::revenge_goal());
            hunting::apply(target_selector, &mob_arc.mob_entity, EVOKER_HUNTS);
        };

        mob_arc
    }

    pub fn is_casting_spell(&self) -> bool {
        self.spellcaster.is_casting()
    }

    pub fn get_current_spell(&self) -> IllagerSpell {
        self.spellcaster.current_spell()
    }

    pub fn get_spell_casting_time(&self) -> i32 {
        self.spellcaster.casting_time()
    }

    fn wololo_target(&self) -> Option<Arc<dyn EntityBase>> {
        self.wololo_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(Weak::upgrade)
    }

    fn set_wololo_target(&self, sheep: Option<&Arc<dyn EntityBase>>) {
        *self
            .wololo_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = sheep.map(Arc::downgrade);
    }
}

fn wololo_target_of(mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
    mob.cast_any()
        .downcast_ref::<EvokerEntity>()
        .and_then(EvokerEntity::wololo_target)
}

impl Mob for EvokerEntity {
    fn mob_considers_entity_as_ally(
        &self,
        other: &dyn crate::entity::EntityBase,
        _brain: Option<&crate::entity::ai::brain::BrainState>,
    ) -> Option<bool> {
        use crate::entity::mob::raider::illager_considers_ally;
        if illager_considers_ally(self, other) {
            return Some(true);
        }
        // Its own vexes, and those of anyone it already sides with.
        let owner = other
            .cast_any()
            .downcast_ref::<VexEntity>()
            .and_then(VexEntity::get_owner);
        Some(owner.is_some_and(|owner| {
            owner.get_entity().entity_id == self.get_entity().entity_id
                || illager_considers_ally(self, owner.as_ref())
        }))
    }

    fn as_patrolling_monster(&self) -> Option<&dyn PatrollingMonster> {
        Some(self)
    }

    fn as_raider(&self) -> Option<&dyn Raider> {
        Some(self)
    }

    fn as_spellcaster(&self) -> Option<&SpellcasterData> {
        Some(&self.spellcaster)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);
        self.spellcaster.write_nbt(nbt);
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        self.spellcaster.read_nbt(nbt);
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.spellcaster.tick_down();
    }
}

impl PatrollingMonster for EvokerEntity {
    fn get_patrol_data(&self) -> &PatrolData {
        &self.raider_data.patrol_data
    }
}

impl Raider for EvokerEntity {
    fn get_raider_data(&self) -> &RaiderData {
        &self.raider_data
    }

    fn get_celebrate_sound(&self) -> Sound {
        Sound::EntityEvokerCelebrate
    }
}

/// Where each fang of `EvokerAttackSpellGoal.performSpellCasting` goes, as
/// `(x offset, z offset, angle, warm-up delay)` from the evoker.
#[must_use]
pub fn fang_layout(angle: f32, distance_sq: f64) -> Vec<(f64, f64, f32, u32)> {
    let mut fangs = Vec::with_capacity(16);
    if distance_sq < 9.0 {
        for i in 0..5 {
            let ring = (i as f32 * std::f32::consts::PI).mul_add(0.4, angle);
            fangs.push((
                f64::from(ring.cos()) * 1.5,
                f64::from(ring.sin()) * 1.5,
                ring,
                0,
            ));
        }
        for i in 0..8 {
            let ring = angle + i as f32 * std::f32::consts::PI * 2.0 / 8.0 + 1.256_637_1;
            fangs.push((
                f64::from(ring.cos()) * 2.5,
                f64::from(ring.sin()) * 2.5,
                ring,
                3,
            ));
        }
    } else {
        for i in 0..16 {
            let reach = 1.25 * f64::from(i + 1);
            fangs.push((
                f64::from(angle.cos()) * reach,
                f64::from(angle.sin()) * reach,
                angle,
                i as u32,
            ));
        }
    }
    fangs
}

/// `createSpellEntity`'s search: the first block from `max_y` down to `min_y - 1` standing on a
/// sturdy top face, plus the height of whatever fills it.
fn fang_ground(world: &World, x: f64, z: f64, min_y: f64, max_y: f64) -> Option<f64> {
    let mut pos = BlockPos::floored(x, max_y, z);
    let lowest = min_y.floor() as i32 - 1;
    loop {
        let below = pos.down();
        if world
            .get_block_state(&below)
            .is_side_solid(BlockDirection::Up)
        {
            let state = world.get_block_state(&pos);
            let top = if state.is_air() {
                0.0
            } else {
                state
                    .get_block_collision_shapes()
                    .map(|shape| shape.max.y)
                    .fold(0.0, f64::max)
            };
            return Some(f64::from(pos.0.y) + top);
        }
        pos = below;
        if pos.0.y < lowest {
            return None;
        }
    }
}

struct FangsSpell {
    evoker: Weak<EvokerEntity>,
}

impl Spell for FangsSpell {
    fn perform(&mut self, mob: &dyn Mob) {
        let Some(target) = mob.get_mob_entity().get_target() else {
            return;
        };
        let Some(evoker) = self.evoker.upgrade() else {
            return;
        };
        let entity = mob.get_entity();
        let world = entity.world.load_full();
        let pos = entity.pos.load();
        let target_pos = target.get_entity().pos.load();
        let min_y = target_pos.y.min(pos.y);
        let max_y = target_pos.y.max(pos.y) + 1.0;
        let angle = (target_pos.z - pos.z).atan2(target_pos.x - pos.x) as f32;

        for (dx, dz, fang_angle, delay) in
            fang_layout(angle, pos.squared_distance_to_vec(&target_pos))
        {
            let (x, z) = (pos.x + dx, pos.z + dz);
            let Some(y) = fang_ground(&world, x, z, min_y, max_y) else {
                continue;
            };
            let at = Vector3::new(x, y, z);
            let fangs =
                Entity::from_uuid(Uuid::new_v4(), world.clone(), at, &EntityType::EVOKER_FANGS);
            world.spawn_entity(Arc::new(EvokerFangsEntity::new(
                fangs,
                delay,
                fang_angle,
                Some(entity),
            )));
            world.emit_game_event_with_context(
                GameEvent::EntityPlace.name(),
                at,
                &GameEventContext {
                    source_entity: Some(evoker.as_ref()),
                },
            );
        }
    }

    fn casting_time(&self) -> i32 {
        40
    }

    fn casting_interval(&self) -> i32 {
        100
    }

    fn prepare_sound(&self) -> Sound {
        Sound::EntityEvokerPrepareAttack
    }

    fn spell(&self) -> IllagerSpell {
        IllagerSpell::Fangs
    }
}

struct SummonSpell {
    evoker: Weak<EvokerEntity>,
}

impl Spell for SummonSpell {
    fn can_use(&mut self, mob: &dyn Mob, ready: bool) -> bool {
        if !ready || !crate::entity::mob::spellcaster::has_living_target(mob) {
            return false;
        }
        // Vanilla counts with `forNonCombat().range(16)`, sight and invisibility ignored.
        let entity = mob.get_entity();
        let bb = entity.bounding_box.load().expand(16.0, 16.0, 16.0);
        let pos = entity.pos.load();
        let vex_count = entity
            .world
            .load()
            .get_entities_at_box(&bb)
            .iter()
            .filter(|e| {
                let other = e.get_entity();
                *other.entity_type == EntityType::VEX
                    && other.is_alive()
                    && other.pos.load().squared_distance_to_vec(&pos) <= 16.0 * 16.0
            })
            .count();
        mob.get_random().random_range(0..8) + 1 > vex_count
    }

    fn perform(&mut self, mob: &dyn Mob) {
        let Some(evoker) = self.evoker.upgrade() else {
            return;
        };
        let entity = mob.get_entity();
        let world = entity.world.load_full();
        let origin = entity.block_pos.load();
        let team = evoker.get_team_name();
        let owner: Arc<dyn EntityBase> = evoker.clone();
        for _ in 0..3 {
            let pos = {
                let mut random = mob.get_random();
                let dx = random.random_range(-2..=2);
                let dz = random.random_range(-2..=2);
                BlockPos::new(origin.0.x + dx, origin.0.y + 1, origin.0.z + dz)
            };
            let spawned = from_type(
                &EntityType::VEX,
                pos.to_f64() + Vector3::new(0.5, 0.0, 0.5),
                &world,
                Uuid::new_v4(),
            );
            finalize_spawn(&spawned, &world, EntitySpawnReason::MobSummoned, None);
            if let Some(vex) = spawned.cast_any().downcast_ref::<VexEntity>() {
                vex.set_owner(&owner);
                vex.set_bound_origin(Some(pos));
                let life = 20 * (30 + mob.get_random().random_range(0..90));
                vex.set_limited_life(life);
            }
            if let Some(team) = &team {
                world
                    .scoreboard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .add_player_to_team(&*world, team, spawned.get_scoreboard_name());
            }
            world.spawn_entity(spawned);
            world.emit_game_event_with_context(
                GameEvent::EntityPlace.name(),
                pos.to_f64(),
                &GameEventContext {
                    source_entity: Some(evoker.as_ref()),
                },
            );
        }
    }

    fn casting_time(&self) -> i32 {
        100
    }

    fn casting_interval(&self) -> i32 {
        340
    }

    fn prepare_sound(&self) -> Sound {
        Sound::EntityEvokerPrepareSummon
    }

    fn spell(&self) -> IllagerSpell {
        IllagerSpell::SummonVex
    }
}

struct WololoSpell {
    evoker: Weak<EvokerEntity>,
}

impl Spell for WololoSpell {
    fn can_use(&mut self, mob: &dyn Mob, ready: bool) -> bool {
        if !ready || mob.get_mob_entity().get_target().is_some() {
            return false;
        }
        let Some(evoker) = self.evoker.upgrade() else {
            return false;
        };
        let entity = mob.get_entity();
        let world = entity.world.load();
        if !world.level_info.load().game_rules.mob_griefing {
            return false;
        }
        // `forNonCombat().range(16)` with the blue-sheep selector; sight still counts.
        let bb = entity.bounding_box.load().expand(16.0, 4.0, 16.0);
        let pos = entity.pos.load();
        let sheep: Vec<Arc<dyn EntityBase>> = world
            .get_entities_at_box(&bb)
            .into_iter()
            .filter(|candidate| {
                let other = candidate.get_entity();
                other.is_alive()
                    && other.pos.load().squared_distance_to_vec(&pos) <= 16.0 * 16.0
                    && candidate
                        .cast_any()
                        .downcast_ref::<SheepEntity>()
                        .is_some_and(|sheep| sheep.get_color() == BLUE)
                    && mob.has_line_of_sight(other)
            })
            .collect();
        if sheep.is_empty() {
            return false;
        }
        let pick = mob.get_random().random_range(0..sheep.len());
        evoker.set_wololo_target(Some(&sheep[pick]));
        true
    }

    fn can_continue(&mut self, _mob: &dyn Mob) -> bool {
        self.evoker
            .upgrade()
            .is_some_and(|evoker| evoker.wololo_target().is_some())
    }

    fn on_stop(&mut self, _mob: &dyn Mob) {
        if let Some(evoker) = self.evoker.upgrade() {
            evoker.set_wololo_target(None);
        }
    }

    fn perform(&mut self, _mob: &dyn Mob) {
        let Some(target) = self.evoker.upgrade().and_then(|e| e.wololo_target()) else {
            return;
        };
        if target.get_entity().is_alive()
            && let Some(sheep) = target.cast_any().downcast_ref::<SheepEntity>()
        {
            sheep.set_color(RED);
        }
    }

    fn warmup_time(&self) -> i32 {
        40
    }

    fn casting_time(&self) -> i32 {
        60
    }

    fn casting_interval(&self) -> i32 {
        140
    }

    fn prepare_sound(&self) -> Sound {
        Sound::EntityEvokerPrepareWololo
    }

    fn spell(&self) -> IllagerSpell {
        IllagerSpell::Wololo
    }
}

#[cfg(test)]
mod tests {
    use super::fang_layout;

    #[test]
    fn close_targets_get_two_rings_and_far_ones_a_line() {
        // Vanilla switches at three blocks (`distanceToSqr < 9`).
        let rings = fang_layout(0.0, 8.9);
        assert_eq!(rings.len(), 13);
        assert!(rings[..5].iter().all(|fang| fang.3 == 0));
        assert!(rings[5..].iter().all(|fang| fang.3 == 3));
        assert!((rings[0].0 - 1.5).abs() < 1e-6 && rings[0].1.abs() < 1e-6);
        assert!((rings[5].0.hypot(rings[5].1) - 2.5).abs() < 1e-6);

        let line = fang_layout(0.0, 9.0);
        assert_eq!(line.len(), 16);
        for (i, fang) in line.iter().enumerate() {
            assert!((fang.0 - 1.25 * (i as f64 + 1.0)).abs() < 1e-6);
            assert_eq!(fang.3, i as u32);
        }
    }
}
