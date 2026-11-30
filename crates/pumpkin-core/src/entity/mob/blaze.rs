use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Weak};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::entity::EntityType;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::goal::revenge::RevengeGoal;
use crate::entity::ai::pathfinder::node::PathType;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::ai::util::RandomExt;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        look_around::RandomLookAroundGoal, look_at_entity::LookAtEntityGoal,
        move_towards_restriction::MoveTowardsRestrictionGoal, wander_around::WanderAroundGoal,
    },
    mob::{Mob, MobEntity},
};

const BLAZE_HUNTS: &[Hunt] = &[Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true)];

/// Ticks between two rolls of how far above itself a blaze tolerates its target.
const HEIGHT_OFFSET_INTERVAL: i32 = 100;

pub struct BlazeEntity {
    pub entity: Arc<MobEntity>,
    pub is_charged: AtomicBool,
    /// Vanilla `allowedHeightOffset`: a target whose eyes are higher than this above the
    /// blaze's makes it rise.
    allowed_height_offset: AtomicCell<f32>,
    next_height_offset_change_tick: AtomicI32,
}

impl BlazeEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let entity = Arc::new(MobEntity::new(entity));
        let mut navigator = entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        navigator.set_pathfinding_malus(PathType::Water, -1.0);
        navigator.set_pathfinding_malus(PathType::Lava, 8.0);
        navigator.set_pathfinding_malus(PathType::DangerFire, 0.0);
        navigator.set_pathfinding_malus(PathType::DamageFire, 0.0);
        drop(navigator);
        let blaze = Self {
            entity,
            is_charged: AtomicBool::new(false),
            allowed_height_offset: AtomicCell::new(0.5),
            next_height_offset_change_tick: AtomicI32::new(0),
        };
        let mob_arc = Arc::new(blaze);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };
        {
            let goal_selector = &mob_arc.entity.goals_selector;
            let target_selector = &mob_arc.entity.target_selector;

            goal_selector.add_goal(
                4,
                Box::new(
                    crate::entity::ai::goal::blaze_attack::BlazeShootFireballGoal::new(
                        Arc::downgrade(&mob_arc),
                    ),
                ),
            );
            goal_selector.add_goal(5, Box::new(MoveTowardsRestrictionGoal::new(1.0)));
            goal_selector.add_goal(
                7,
                Box::new(WanderAroundGoal::water_avoiding_with_probability(1.0, 0.0)),
            );
            goal_selector.add_goal(
                8,
                LookAtEntityGoal::with_default(mob_weak, &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(8, Box::new(RandomLookAroundGoal::default()));

            target_selector.add_goal(1, Box::new(RevengeGoal::new(true).alerting_others()));
            hunting::apply(target_selector, &mob_arc.entity, BLAZE_HUNTS);
        };

        mob_arc
    }

    pub fn is_charged(&self) -> bool {
        self.is_charged.load(Ordering::Relaxed)
    }

    pub fn set_charged(&self, charged: bool) {
        self.is_charged.store(charged, Ordering::Relaxed);
        let flags = i8::from(charged);
        self.entity
            .living_entity
            .entity
            .set_synced_data(pumpkin_data::tracked_data::blaze::DATA_FLAGS_ID, flags);
    }
}

/// The upward pull of vanilla `Blaze.customServerAiStep`: a third of the way to 0.3 per tick.
#[must_use]
pub fn rise_towards_target(vertical_speed: f64) -> f64 {
    let lift = f64::from(0.3f32);
    (lift - vertical_speed).mul_add(lift, vertical_speed)
}

impl Mob for BlazeEntity {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.entity
    }

    /// Water and rain hurt it, through the shared `LivingEntity` rule.
    fn is_sensitive_to_water(&self) -> bool {
        true
    }

    fn mob_tick(&self, _caller: &dyn EntityBase) {
        let base_entity = &self.entity.living_entity.entity;
        if !base_entity.is_alive() {
            return;
        }

        let on_ground = base_entity.on_ground.load(Ordering::Relaxed);
        let vel = base_entity.velocity.load();
        if !on_ground && vel.y < 0.0 {
            base_entity
                .velocity
                .store(Vector3::new(vel.x, vel.y * 0.6, vel.z));
        }
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        let countdown = self
            .next_height_offset_change_tick
            .fetch_sub(1, Ordering::Relaxed)
            - 1;
        if countdown <= 0 {
            self.next_height_offset_change_tick
                .store(HEIGHT_OFFSET_INTERVAL, Ordering::Relaxed);
            self.allowed_height_offset
                .store(self.get_random().triangle(0.5, 6.891) as f32);
        }

        let Some(target) = self.entity.get_target() else {
            return;
        };
        let entity = self.get_entity();
        let allowed = f64::from(self.allowed_height_offset.load());
        if target.get_entity().get_eye_y() > entity.get_eye_y() + allowed
            && self.can_attack(target.as_ref())
        {
            let velocity = entity.velocity.load();
            entity.velocity.store(Vector3::new(
                velocity.x,
                rise_towards_target(velocity.y),
                velocity.z,
            ));
            entity.velocity_dirty.store(true, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use crate::entity::passive::chicken::ChickenEntity;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn the_lift_closes_in_on_three_tenths() {
        assert!((rise_towards_target(0.0) - 0.09).abs() < 1e-6);
        assert!((rise_towards_target(0.3) - 0.3).abs() < 1e-6);
        assert!(rise_towards_target(-0.5) > -0.5);
    }

    #[tokio::test]
    async fn a_blaze_rises_only_towards_a_target_well_above_it() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let spawn = |y: f64| {
            let chicken = ChickenEntity::new(Entity::new(
                world.clone(),
                Vector3::new(3.5, y, 0.5),
                &EntityType::CHICKEN,
            ));
            world.spawn_entity(chicken.clone());
            chicken
        };
        let blaze = BlazeEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::BLAZE,
        ));
        world.spawn_entity(blaze.clone());
        let level_target = spawn(64.0);
        let high_target = spawn(80.0);
        let mob: &dyn Mob = blaze.as_ref();
        let vertical = || blaze.get_entity().velocity.load().y;
        let step = || {
            // Keep the roll out of the test: the offset is at most 0.5 + 6.891.
            blaze
                .next_height_offset_change_tick
                .store(HEIGHT_OFFSET_INTERVAL, Ordering::Relaxed);
            mob.custom_server_ai_step(mob);
        };

        step();
        let without_target = vertical();
        blaze.entity.set_target(Some(level_target));
        step();
        let level = vertical();
        blaze.entity.set_target(Some(high_target));
        step();
        let below = vertical();
        world.level.shutdown().await;

        assert!(without_target.abs() < 1e-9 && level.abs() < 1e-9);
        assert!((below - 0.09).abs() < 1e-6);
        assert!(Mob::is_sensitive_to_water(mob));
        Ok(())
    }
}
