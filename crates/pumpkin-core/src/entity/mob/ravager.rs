use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::sync::{Arc, Weak};

use pumpkin_data::BlockState;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::entity_status::EntityStatus;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use crate::entity::ageable::AgeableMob;
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        look_at_entity::LookAtEntityGoal, melee_attack::MeleeAttackGoal, swim::SwimGoal,
        wander_around::WanderAroundGoal,
    },
    mob::{
        Mob, MobEntity,
        patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster},
        raider::{
            self, HoldGroundAttackGoal, PathfindToRaidGoal, Raider, RaiderCelebrationGoal,
            RaiderData, RaiderMoveThroughVillageGoal,
        },
    },
};

const RAVAGER_HUNTS: &[Hunt] = &[
    Hunt::new(3, TargetMatch::Type(&EntityType::PLAYER), true),
    Hunt::new(4, TargetMatch::VILLAGER_LIKE, true).only_mobs(is_adult),
    Hunt::new(4, TargetMatch::Type(&EntityType::IRON_GOLEM), true),
];

fn is_adult(mob: &dyn Mob) -> bool {
    !mob.as_ageable().is_some_and(AgeableMob::is_baby)
}

/// Ticks a ravager stands still after a bite, after a shield stopped it, and while it roars.
const ATTACK_TICKS: i32 = 10;
const STUN_TICKS: i32 = 40;
const ROAR_TICKS: i32 = 20;
/// The roar hits when this much of it is left.
const ROAR_HIT_AT: i32 = 10;
const ROAR_DAMAGE: f32 = 6.0;
const ROAR_RANGE: f64 = 4.0;
const WALK_SPEED: f64 = 0.3;
const CHASE_SPEED: f64 = 0.35;

/// Vanilla `strongKnockback`: the push on something `offset` away, stronger the closer it is.
#[must_use]
pub fn strong_knockback(offset: Vector3<f64>) -> Vector3<f64> {
    let distance_sq = offset.x.mul_add(offset.x, offset.z * offset.z).max(0.001);
    Vector3::new(
        offset.x / distance_sq * 4.0,
        0.2,
        offset.z / distance_sq * 4.0,
    )
}

pub struct RavagerEntity {
    pub mob_entity: MobEntity,
    pub raider_data: RaiderData,
    attack_tick: AtomicI32,
    stunned_tick: AtomicI32,
    roar_tick: AtomicI32,
}

impl RavagerEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        let ravager = Self {
            mob_entity,
            raider_data: RaiderData::default(),
            attack_tick: AtomicI32::new(0),
            stunned_tick: AtomicI32::new(0),
            roar_tick: AtomicI32::new(0),
        };
        let mob_arc = Arc::new(ravager);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(2, Box::new(HoldGroundAttackGoal::new(10.0)));
            goal_selector.add_goal(4, Box::new(MeleeAttackGoal::new(1.0, true)));
            goal_selector.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
            goal_selector.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
            goal_selector.add_goal(4, Box::new(PathfindToRaidGoal::default()));
            goal_selector.add_goal(5, Box::new(RaiderCelebrationGoal));
            goal_selector.add_goal(5, Box::new(WanderAroundGoal::water_avoiding(0.4)));
            goal_selector.add_goal(
                6,
                LookAtEntityGoal::with_default(mob_weak.clone(), &EntityType::PLAYER, 6.0),
            );
            goal_selector.add_goal(
                10,
                Box::new(LookAtEntityGoal::matching(
                    mob_weak,
                    TargetMatch::Mob,
                    8.0,
                    0.02,
                    false,
                )),
            );

            let target_selector = &mob_arc.mob_entity.target_selector;
            target_selector.add_goal(2, raider::revenge_goal());
            hunting::apply(target_selector, &mob_arc.mob_entity, RAVAGER_HUNTS);
        };

        mob_arc
    }
}

impl Mob for RavagerEntity {
    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityRavagerStep, 0.15, 1.0);
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn get_attack_bounding_box(
        &self,
        horizontal_expansion: f64,
    ) -> pumpkin_util::math::boundingbox::BoundingBox {
        // Vanilla `Ravager.getAttackBoundingBox`
        super::attack_bounding_box(&self.mob_entity.living_entity.entity, horizontal_expansion)
            .expand(-0.05, 0.0, -0.05)
    }

    fn as_patrolling_monster(&self) -> Option<&dyn PatrollingMonster> {
        Some(self)
    }

    fn as_raider(&self) -> Option<&dyn Raider> {
        Some(self)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);
        nbt.put_int("AttackTick", self.attack_tick.load(Relaxed));
        nbt.put_int("StunTick", self.stunned_tick.load(Relaxed));
        nbt.put_int("RoarTick", self.roar_tick.load(Relaxed));
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        let read = |key| nbt.get_int(key).unwrap_or(0);
        self.attack_tick.store(read("AttackTick"), Relaxed);
        self.stunned_tick.store(read("StunTick"), Relaxed);
        self.roar_tick.store(read("RoarTick"), Relaxed);
    }

    /// Vanilla `isImmobile`: it stands still through a bite, a stun and a roar.
    fn is_mob_immobile(&self) -> bool {
        self.mob_entity.living_entity.is_dead_or_dying()
            || self.attack_tick.load(Relaxed) > 0
            || self.is_dazed()
    }

    /// Vanilla `hasLineOfSight`: a stunned or roaring ravager sees nothing.
    fn has_line_of_sight(&self, target: &Entity) -> bool {
        !self.is_dazed()
            && self
                .mob_entity
                .sensing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .has_line_of_sight(&self.mob_entity.living_entity.entity, target)
    }

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        self.attack_tick.store(ATTACK_TICKS, Relaxed);
        let entity = self.get_entity();
        entity.world.load().send_entity_status(
            entity,
            EntityStatus::StartAttacking,
            ActorEventID::None,
        );
        self.play_entity_sound(Sound::EntityRavagerAttack, 1.0, 1.0);
        self.mob_entity.try_attack(entity, target)
    }

    fn blocked_by_item(&self, defender: &dyn EntityBase) {
        self.blocked_by(defender, rand::random::<f64>() < 0.5);
    }

    fn mob_ai_step(&self) {
        if !self.get_entity().is_alive() {
            return;
        }
        self.update_speed();
        self.trample_leaves();
        self.tick_timers();
    }
}

impl RavagerEntity {
    fn is_dazed(&self) -> bool {
        self.stunned_tick.load(Relaxed) > 0 || self.roar_tick.load(Relaxed) > 0
    }

    /// Vanilla `aiStep`: no speed while it cannot move, else it eases to its walk or chase speed.
    fn update_speed(&self) {
        let living = &self.mob_entity.living_entity;
        let base = if self.is_mob_immobile() {
            0.0
        } else {
            let wanted = if self.mob_entity.get_target().is_some() {
                CHASE_SPEED
            } else {
                WALK_SPEED
            };
            let current = living.get_attribute_base(&Attributes::MOVEMENT_SPEED);
            current + 0.1 * (wanted - current)
        };
        // The speed settles, and an unchanged value is not sent to clients again.
        if (base - living.get_attribute_base(&Attributes::MOVEMENT_SPEED)).abs() > 1e-6 {
            living.set_attribute_base(&Attributes::MOVEMENT_SPEED, base);
        }
    }

    /// Vanilla `aiStep`: leaves in the way of a ravager that bumped into something are torn
    /// down, and if none were it jumps.
    fn trample_leaves(&self) {
        let entity = self.get_entity();
        let world = entity.world.load_full();
        if !entity.horizontal_collision.load(Relaxed)
            || !world.level_info.load().game_rules.mob_griefing
        {
            return;
        }
        let area = entity.bounding_box.load().expand(0.2, 0.2, 0.2);
        let (min, max) = (area.min_block_pos(), area.max_block_pos());
        let mut destroyed = false;
        for pos in BlockPos::iterate(min, max) {
            if world.get_block(&pos).has_tag(&tag::Block::MINECRAFT_LEAVES) {
                destroyed |= world.break_block_naturally(&pos, None, true, BlockFlags::NOTIFY_ALL);
            }
        }
        if !destroyed && entity.on_ground.load(Relaxed) {
            self.mob_entity.living_entity.jump_from_ground(1.0);
        }
    }

    fn tick_timers(&self) {
        let count_down = |timer: &AtomicI32| {
            let left = timer.load(Relaxed);
            if left > 0 {
                timer.store(left - 1, Relaxed);
            }
            (left > 0).then_some(left - 1)
        };
        if count_down(&self.roar_tick) == Some(ROAR_HIT_AT) {
            self.roar();
        }
        count_down(&self.attack_tick);
        if count_down(&self.stunned_tick) == Some(0) {
            self.play_entity_sound(Sound::EntityRavagerRoar, 1.0, 1.0);
            self.roar_tick.store(ROAR_TICKS, Relaxed);
        }
    }

    /// Vanilla `blockedByItem`: a shield either stuns the ravager or gets its holder thrown.
    fn blocked_by(&self, defender: &dyn EntityBase, stunned: bool) {
        if self.roar_tick.load(Relaxed) != 0 {
            return;
        }
        let entity = self.get_entity();
        let offset = defender.get_entity().pos.load() - entity.pos.load();
        if stunned {
            self.stunned_tick.store(STUN_TICKS, Relaxed);
            self.play_entity_sound(Sound::EntityRavagerStunned, 1.0, 1.0);
            entity.world.load().send_entity_status(
                entity,
                EntityStatus::RavagerStunned,
                ActorEventID::None,
            );
            // Vanilla `defender.push(this)`: the two nudge each other apart.
            let distance = offset.x.abs().max(offset.z.abs());
            if distance >= 0.01 {
                let distance = distance.sqrt();
                let scale = (1.0 / distance).min(1.0) * 0.05 / distance;
                let nudge = Vector3::new(offset.x * scale, 0.0, offset.z * scale);
                defender.get_entity().add_velocity(nudge);
                entity.add_velocity(nudge * -1.0);
            }
        } else {
            defender.get_entity().add_velocity(strong_knockback(offset));
        }
    }

    /// Vanilla `roar`: everything living within four blocks is thrown back, and whatever is
    /// not an illager is hurt.
    fn roar(&self) {
        let entity = self.get_entity();
        let world = entity.world.load();
        let griefing = world.level_info.load().game_rules.mob_griefing;
        let area = entity
            .bounding_box
            .load()
            .expand(ROAR_RANGE, ROAR_RANGE, ROAR_RANGE);
        for victim in world.get_all_at_box(&area) {
            let victim_entity = victim.get_entity();
            if victim.get_living_entity().is_none()
                || victim_entity.entity_type == &EntityType::RAVAGER
                || !victim_entity.is_alive()
                || (!griefing && victim_entity.entity_type == &EntityType::ARMOR_STAND)
            {
                continue;
            }
            if !victim_entity
                .entity_type
                .has_tag(&tag::EntityType::MINECRAFT_ILLAGER)
            {
                victim.damage_with_context(
                    victim.as_ref(),
                    ROAR_DAMAGE,
                    DamageType::MOB_ATTACK,
                    None,
                    Some(self),
                    Some(self),
                );
            }
            if victim.get_player().is_none() {
                let offset = victim_entity.pos.load() - entity.pos.load();
                victim_entity.add_velocity(strong_knockback(offset));
            }
        }
        entity.emit_own_game_event(self, GameEvent::EntityAction);
        world.send_entity_status(entity, EntityStatus::RavagerRoared, ActorEventID::None);
    }
}

impl PatrollingMonster for RavagerEntity {
    fn get_patrol_data(&self) -> &PatrolData {
        &self.raider_data.patrol_data
    }

    fn can_be_leader(&self) -> bool {
        false
    }
}

impl Raider for RavagerEntity {
    fn get_raider_data(&self) -> &RaiderData {
        &self.raider_data
    }

    fn get_celebrate_sound(&self) -> Sound {
        Sound::EntityRavagerCelebrate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use crate::entity::mob::pillager::PillagerEntity;
    use crate::entity::passive::chicken::ChickenEntity;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(x: f64) -> Vector3<f64> {
        Vector3::new(x, 64.0, 0.5)
    }

    fn last_damage(entity: &dyn EntityBase) -> f32 {
        entity
            .get_living_entity()
            .map_or(0.0, |living| living.last_damage_taken.load())
    }

    #[test]
    fn the_throw_is_stronger_the_closer_the_victim_stands() {
        let near = strong_knockback(Vector3::new(1.0, 0.0, 0.0));
        let far = strong_knockback(Vector3::new(4.0, 0.0, 0.0));
        let on_top = strong_knockback(Vector3::new(0.0, 0.0, 0.0));

        assert!((near.x - 4.0).abs() < 1e-9 && (near.y - 0.2).abs() < 1e-9);
        assert!((far.x - 1.0).abs() < 1e-9);
        assert!(on_top.x.abs() < 1e-9 && on_top.z.abs() < 1e-9);
    }

    #[tokio::test]
    async fn a_shield_stuns_it_and_it_roars_when_it_comes_to() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let ravager = RavagerEntity::new(Entity::new(world.clone(), at(0.5), &EntityType::RAVAGER));
        let chicken = ChickenEntity::new(Entity::new(world.clone(), at(2.5), &EntityType::CHICKEN));
        let pillager =
            PillagerEntity::new(Entity::new(world.clone(), at(-1.5), &EntityType::PILLAGER));
        let far_chicken =
            ChickenEntity::new(Entity::new(world.clone(), at(9.5), &EntityType::CHICKEN));
        world.spawn_entity(ravager.clone());
        world.spawn_entity(chicken.clone());
        world.spawn_entity(pillager.clone());
        world.spawn_entity(far_chicken.clone());

        let free = !ravager.is_mob_immobile() && ravager.has_line_of_sight(chicken.get_entity());
        ravager.blocked_by(&*chicken, true);
        let stunned = ravager.stunned_tick.load(Relaxed);
        let blind_and_still =
            ravager.is_mob_immobile() && !ravager.has_line_of_sight(chicken.get_entity());
        for _ in 0..STUN_TICKS {
            ravager.tick_timers();
        }
        let roaring = ravager.roar_tick.load(Relaxed);
        // A second block while it roars changes nothing.
        ravager.blocked_by(&*chicken, true);
        let not_stunned_again = ravager.stunned_tick.load(Relaxed) == 0;
        for _ in 0..(ROAR_TICKS - ROAR_HIT_AT - 1) {
            ravager.tick_timers();
        }
        let before_the_hit = last_damage(&*chicken);
        ravager.tick_timers();
        let hits = [
            last_damage(&*chicken),
            last_damage(&*pillager),
            last_damage(&*far_chicken),
        ];
        let pillager_thrown = pillager.get_entity().velocity.load().x < -0.5;
        for _ in 0..ROAR_HIT_AT {
            ravager.tick_timers();
        }
        let free_again = !ravager.is_mob_immobile();
        world.level.shutdown().await;

        assert!(free);
        assert_eq!(stunned, STUN_TICKS);
        assert!(blind_and_still);
        assert_eq!(roaring, ROAR_TICKS);
        assert!(not_stunned_again);
        assert_eq!(before_the_hit.to_bits(), 0.0f32.to_bits());
        assert_eq!(
            hits.map(f32::to_bits),
            [ROAR_DAMAGE, 0.0, 0.0].map(f32::to_bits)
        );
        assert!(
            pillager_thrown,
            "illagers are spared the damage, not the push"
        );
        assert!(free_again);
        Ok(())
    }
}
