use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::{Arc, Weak};

use pumpkin_data::attributes::Attributes;
use pumpkin_data::entity::EntityType;
use pumpkin_data::entity_status::EntityStatus;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data::guardian::{DATA_ID_ATTACK_TARGET, DATA_ID_MOVING};
use pumpkin_data::{damage::DamageType, sound::Sound};
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::Difficulty;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::control::{
    Control, MoveControlTrait,
    move_control::{MoveControl, Operation},
};
use crate::entity::ai::goal::move_towards_restriction::MoveTowardsRestrictionGoal;
use crate::entity::ai::goal::{Controls, Goal, GoalReach};
use crate::entity::ai::pathfinder::{Navigator, node::PathType};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::custom_sound::CustomSound;
use crate::entity::living::LivingEntity;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        look_around::RandomLookAroundGoal, look_at_entity::LookAtEntityGoal,
        wander_around::WanderAroundGoal,
    },
    mob::{Mob, MobEntity},
};
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::world::World;

const GUARDIAN_PREY: TargetMatch = TargetMatch::AnyOf(&[
    &EntityType::PLAYER,
    &EntityType::SQUID,
    &EntityType::GLOW_SQUID,
    &EntityType::AXOLOTL,
]);

const GUARDIANS: TargetMatch =
    TargetMatch::AnyOf(&[&EntityType::GUARDIAN, &EntityType::ELDER_GUARDIAN]);

/// Vanilla `GuardianAttackSelector`: nothing within 3 blocks.
fn outside_melee_range(hunter: &dyn Mob, target: &LivingEntity, _world: &World) -> bool {
    let hunter_pos = hunter.get_mob_entity().living_entity.entity.pos.load();
    target
        .entity
        .pos
        .load()
        .squared_distance_to_vec(&hunter_pos)
        > MELEE_RANGE_SQ
}

pub const GUARDIAN_HUNTS: &[Hunt] =
    &[Hunt::new(1, GUARDIAN_PREY, true).matching(outside_melee_range)];

const MELEE_RANGE_SQ: f64 = 9.0;
/// Ticks a guardian holds its beam before it hurts, and an elder's.
const ATTACK_DURATION: i32 = 80;
const ELDER_ATTACK_DURATION: i32 = 60;
const STROLL_INTERVAL: i32 = 80;
const WATER_ACCELERATION: f64 = 0.1;
const WATER_FRICTION: f64 = 0.9;
const SINK_SPEED: f64 = 0.005;
const THORNS_DAMAGE: f32 = 2.0;
const AMBIENT_SOUND_INTERVAL: i32 = 160;

/// What a guardian and an elder guardian share.
pub struct GuardianData {
    elder: bool,
    /// Mirrors the synced `DATA_ID_MOVING`: spikes are in while it swims.
    moving: AtomicBool,
    /// The entity the beam is on, the synced `DATA_ID_ATTACK_TARGET`.
    attack_target: AtomicI32,
    /// Vanilla `randomStrollGoal.trigger()`, picked up by the stroll goal.
    stroll_trigger: AtomicBool,
}

impl GuardianData {
    #[must_use]
    pub const fn new(elder: bool) -> Self {
        Self {
            elder,
            moving: AtomicBool::new(false),
            attack_target: AtomicI32::new(0),
            stroll_trigger: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn is_moving(&self) -> bool {
        self.moving.load(Relaxed)
    }

    fn set_moving(&self, entity: &Entity, moving: bool) {
        if self.moving.swap(moving, Relaxed) != moving {
            entity.set_synced_data(DATA_ID_MOVING, moving);
        }
    }

    #[must_use]
    pub fn has_active_attack_target(&self) -> bool {
        self.attack_target.load(Relaxed) != 0
    }

    fn set_active_attack_target(&self, entity: &Entity, target_id: i32) {
        if self.attack_target.swap(target_id, Relaxed) != target_id {
            entity.set_synced_data(DATA_ID_ATTACK_TARGET, target_id);
        }
    }

    #[must_use]
    pub const fn attack_duration(&self) -> i32 {
        if self.elder {
            ELDER_ATTACK_DURATION
        } else {
            ATTACK_DURATION
        }
    }

    pub fn trigger_stroll(&self) {
        self.stroll_trigger.store(true, Relaxed);
    }
}

/// Water navigation and the guardian's own steering, set before the mob is shared.
pub fn initialize_guardian_movement(mob: &mut MobEntity) {
    let navigator = mob
        .navigator
        .get_mut()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *navigator = Navigator::water_bound(false);
    navigator.set_pathfinding_malus(PathType::Water, 0.0);
    *mob.move_control
        .get_mut()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Box::new(GuardianMoveControl::default());
}

/// Vanilla `Guardian.registerGoals`, shared with the elder.
pub fn register_guardian_goals(mob: &MobEntity, mob_weak: &Weak<dyn Mob>) {
    let goals = &mob.goals_selector;
    let moving_and_looking = Controls::MOVE.union(Controls::LOOK);
    goals.add_goal(4, Box::new(GuardianAttackGoal::default()));
    goals.add_goal(
        5,
        Box::new(MoveTowardsRestrictionGoal::new(1.0).with_controls(moving_and_looking)),
    );
    goals.add_goal(
        7,
        Box::new(GuardianStrollGoal {
            inner: WanderAroundGoal::with_interval(1.0, STROLL_INTERVAL)
                .with_controls(moving_and_looking),
        }),
    );
    goals.add_goal(
        8,
        LookAtEntityGoal::with_default(mob_weak.clone(), &EntityType::PLAYER, 8.0),
    );
    goals.add_goal(
        8,
        Box::new(LookAtEntityGoal::matching(
            mob_weak.clone(),
            GUARDIANS,
            12.0,
            0.01,
            false,
        )),
    );
    goals.add_goal(9, Box::new(RandomLookAroundGoal::default()));

    hunting::apply(&mob.target_selector, mob, GUARDIAN_HUNTS);
}

/// Vanilla `Guardian.hurtServer`: resting spikes prick whoever strikes it directly, and it
/// swims off.
pub fn on_guardian_damaged(
    mob: &dyn Mob,
    data: &GuardianData,
    damage_type: DamageType,
    direct: Option<&dyn EntityBase>,
) {
    if !data.is_moving()
        && !damage_type.has_tag(&tag::DamageType::MINECRAFT_AVOIDS_GUARDIAN_THORNS)
        && damage_type != DamageType::THORNS
        && let Some(attacker) = direct
        && attacker.get_living_entity().is_some()
    {
        attacker.damage_with_context(
            attacker,
            THORNS_DAMAGE,
            DamageType::THORNS,
            None,
            Some(mob),
            Some(mob),
        );
    }
    data.trigger_stroll();
}

/// Vanilla `Guardian.getWalkTargetValue`: water above all, otherwise the dark like any monster.
pub fn guardian_walk_target_value(mob: &dyn Mob, pos: &BlockPos) -> f32 {
    let world = mob.get_entity().world.load();
    let cost = world.get_pathfinding_cost_from_light_levels(pos);
    if world.get_fluid(pos).matches_type(&Fluid::WATER) {
        10.0 + cost
    } else {
        -cost
    }
}

/// The server half of vanilla `Guardian.aiStep`: breath under water, flopping on land, and
/// the body turned along the beam.
pub fn guardian_ai_step(mob: &dyn Mob, data: &GuardianData) {
    let entity = mob.get_entity();
    if !entity.is_alive() {
        return;
    }
    if entity.is_in_water() {
        entity.set_air_supply(300);
    } else if entity.on_ground.load(Relaxed) {
        let mut random = mob.get_random();
        let mut flop = || f64::from((random.random::<f32>() * 2.0 - 1.0) * 0.4);
        let push = Vector3::new(flop(), 0.5, flop());
        entity.velocity.store(entity.velocity.load() + push);
        entity.yaw.store(mob.get_random().random::<f32>() * 360.0);
        entity.on_ground.store(false, Relaxed);
        entity.velocity_dirty.store(true, Relaxed);
    }
    if data.has_active_attack_target() {
        entity.yaw.store(entity.head_yaw.load());
    }
}

/// Vanilla `Guardian.travelInWater`.
pub fn guardian_travel_in_water(mob: &dyn Mob, data: &GuardianData, caller: &dyn EntityBase) {
    let mob_entity = mob.get_mob_entity();
    let living = &mob_entity.living_entity;
    let entity = &living.entity;
    entity.update_velocity_from_input(living.movement_input.load(), WATER_ACCELERATION);
    living.make_move(caller);
    let mut velocity = entity.velocity.load() * WATER_FRICTION;
    if !data.is_moving() && mob_entity.get_target().is_none() {
        velocity.y -= SINK_SPEED;
    }
    entity.velocity.store(velocity);
}

/// Vanilla `GuardianMoveControl`: swims at its target with a wobble, spikes in.
#[derive(Default)]
pub struct GuardianMoveControl {
    inner: MoveControl,
}

impl Control for GuardianMoveControl {}

impl MoveControlTrait for GuardianMoveControl {
    fn tick(&mut self, mob: &dyn Mob) {
        let Some(data) = mob.as_guardian() else {
            return;
        };
        let mob_entity = mob.get_mob_entity();
        let living = &mob_entity.living_entity;
        let entity = &living.entity;
        if self.inner.operation != Operation::MoveTo || mob_entity.steered().navigator().is_done() {
            mob_entity.set_speed(0.0);
            data.set_moving(entity, false);
            return;
        }

        let pos = entity.pos.load();
        let delta = Vector3::new(
            self.inner.wanted_x - pos.x,
            self.inner.wanted_y - pos.y,
            self.inner.wanted_z - pos.z,
        );
        let length = delta.length();
        let direction = delta * (1.0 / length);
        let yaw = MoveControl::rotlerp(
            entity.yaw.load(),
            delta.z.atan2(delta.x).to_degrees() as f32 - 90.0,
            MoveControl::MAX_TURN,
        );
        entity.yaw.store(yaw);
        entity.body_yaw.store(yaw);

        let target_speed = (self.inner.speed_modifier
            * living.get_attribute_value(&Attributes::MOVEMENT_SPEED))
            as f32;
        let speed = living.get_speed() + 0.125 * (target_speed - living.get_speed());
        mob_entity.set_speed(speed);

        let age = f64::from(entity.tick_count.load(Relaxed) + entity.entity_id);
        let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
        let sway = (age * 0.5).sin() * 0.05;
        let bob = (age * 0.75).sin() * 0.05;
        entity.velocity.store(entity.velocity.load().add_raw(
            sway * cos,
            bob * (sin + cos) * 0.25 + f64::from(speed) * direction.y * 0.1,
            sway * sin,
        ));

        let mut look_control = mob_entity
            .look_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ahead = Vector3::new(
            pos.x + direction.x * 2.0,
            entity.get_eye_y() + direction.y / length,
            pos.z + direction.z * 2.0,
        );
        // Eases from where it was already looking, if it still is.
        let from = look_control
            .wanted_position()
            .filter(|_| look_control.is_looking_at_target())
            .unwrap_or(ahead);
        let eased = from + (ahead - from) * 0.125;
        look_control.look_at_with_range(eased.x, eased.y, eased.z, 10.0, 40.0);
        drop(look_control);
        data.set_moving(entity, true);
    }

    fn set_wanted_position(&mut self, x: f64, y: f64, z: f64, speed_modifier: f64) {
        self.inner.set_wanted_position(x, y, z, speed_modifier);
    }

    fn strafe(&mut self, forwards: f32, right: f32) {
        self.inner.strafe(forwards, right);
    }

    fn has_wanted(&self) -> bool {
        self.inner.has_wanted()
    }

    fn get_speed_modifier(&self) -> f64 {
        self.inner.get_speed_modifier()
    }

    fn get_wanted_position(&self) -> Vector3<f64> {
        MoveControlTrait::get_wanted_position(&self.inner)
    }
}

/// The stroll of vanilla `Guardian.randomStrollGoal`, which the guardian can set off itself.
struct GuardianStrollGoal {
    inner: WanderAroundGoal,
}

impl Goal for GuardianStrollGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if mob
            .as_guardian()
            .is_some_and(|data| data.stroll_trigger.swap(false, Relaxed))
        {
            self.inner.trigger();
        }
        self.inner.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.inner.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.inner.start(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.inner.stop(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.inner.tick(mob);
    }

    fn should_run_every_tick(&self) -> bool {
        self.inner.should_run_every_tick()
    }

    fn controls(&self) -> Controls {
        self.inner.controls()
    }

    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        self.inner.tick_reach(mob, running)
    }
}

/// Damage of the beam beyond the guardian's melee attack.
#[must_use]
pub const fn beam_damage(hard: bool, elder: bool) -> f32 {
    let mut damage = 1.0;
    if hard {
        damage += 2.0;
    }
    if elder {
        damage += 2.0;
    }
    damage
}

/// Vanilla `GuardianAttackGoal`: holds a beam on its target and hurts when it has charged.
#[derive(Default)]
pub struct GuardianAttackGoal {
    attack_time: i32,
}

impl GuardianAttackGoal {
    fn living_target(mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
        mob.get_mob_entity()
            .get_target()
            .filter(|target| target.get_entity().is_alive())
    }

    fn look_at(mob: &dyn Mob, target: &Arc<dyn EntityBase>) {
        mob.get_mob_entity()
            .look_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .look_at_entity_with_range(target, 90.0, 90.0);
    }

    fn stop_navigation(mob: &dyn Mob) {
        mob.get_mob_entity().steered().navigator().stop();
    }

    fn fire(mob: &dyn Mob, data: &GuardianData, target: &Arc<dyn EntityBase>) {
        let world = mob.get_entity().world.load();
        let hard = world.level_info.load().difficulty == Difficulty::Hard;
        target.damage_with_context(
            target.as_ref(),
            beam_damage(hard, data.elder),
            DamageType::INDIRECT_MAGIC,
            None,
            Some(mob),
            Some(mob),
        );
        mob.get_mob_entity()
            .try_attack(mob.get_entity(), target.as_ref());
        mob.set_mob_target(None, TargetReason::ForgotTarget);
    }
}

impl Goal for GuardianAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        Self::living_target(mob).is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let Some(data) = mob.as_guardian() else {
            return false;
        };
        Self::living_target(mob).is_some_and(|target| {
            data.elder
                || mob
                    .get_entity()
                    .pos
                    .load()
                    .squared_distance_to_vec(&target.get_entity().pos.load())
                    > MELEE_RANGE_SQ
        })
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.attack_time = -10;
        Self::stop_navigation(mob);
        if let Some(target) = mob.get_mob_entity().get_target() {
            Self::look_at(mob, &target);
        }
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(data) = mob.as_guardian() {
            data.set_active_attack_target(mob.get_entity(), 0);
            data.trigger_stroll();
        }
        mob.set_mob_target(None, TargetReason::ForgotTarget);
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let (Some(data), Some(target)) = (mob.as_guardian(), mob.get_mob_entity().get_target())
        else {
            return;
        };
        Self::stop_navigation(mob);
        Self::look_at(mob, &target);
        if !mob.has_line_of_sight(target.get_entity()) {
            mob.set_mob_target(None, TargetReason::ForgotTarget);
            return;
        }

        self.attack_time += 1;
        let entity = mob.get_entity();
        if self.attack_time == 0 {
            data.set_active_attack_target(entity, target.get_entity().entity_id);
            if !entity.is_silent() {
                entity.world.load().send_entity_status(
                    entity,
                    EntityStatus::GuardianAttackSound,
                    ActorEventID::None,
                );
            }
        } else if self.attack_time >= data.attack_duration() {
            Self::fire(mob, data, &target);
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE.union(Controls::LOOK)
    }
}

pub struct GuardianEntity {
    pub mob_entity: MobEntity,
    data: GuardianData,
}

impl GuardianEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let mut mob_entity = MobEntity::new(entity);
        initialize_guardian_movement(&mut mob_entity);
        let mob_arc = Arc::new(Self {
            mob_entity,
            data: GuardianData::new(false),
        });
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };
        register_guardian_goals(&mob_arc.mob_entity, &mob_weak);
        mob_arc
    }
}

impl CustomSound for GuardianEntity {
    fn hurt_sound(&self) -> Option<Sound> {
        let entity = self.get_entity();
        let is_water = entity.touching_water.load(Relaxed);
        Some(if is_water {
            Sound::EntityGuardianHurt
        } else {
            Sound::EntityGuardianHurtLand
        })
    }

    fn death_sound(&self) -> Option<Sound> {
        let entity = self.get_entity();
        let is_water = entity.touching_water.load(Relaxed);
        Some(if is_water {
            Sound::EntityGuardianDeath
        } else {
            Sound::EntityGuardianDeathLand
        })
    }
}

/// The `Mob` methods a guardian and an elder guardian share. Needs a `data` field.
#[macro_export]
macro_rules! guardian_mob_hooks {
    () => {
        fn as_guardian(&self) -> Option<&$crate::entity::mob::guardian::GuardianData> {
            Some(&self.data)
        }

        fn on_damage(
            &self,
            damage_type: pumpkin_data::damage::DamageType,
            source: Option<&dyn $crate::entity::EntityBase>,
        ) {
            $crate::entity::mob::guardian::on_guardian_damaged(
                self,
                &self.data,
                damage_type,
                source,
            );
        }

        fn get_walk_target_value(&self, pos: &pumpkin_util::math::position::BlockPos) -> f32 {
            $crate::entity::mob::guardian::guardian_walk_target_value(self, pos)
        }

        fn before_mob_ai_step(&self) {
            $crate::entity::mob::guardian::guardian_ai_step(self, &self.data);
        }

        fn travel_in_water(
            &self,
            caller: &dyn $crate::entity::EntityBase,
            _gravity: f64,
            _falling: bool,
        ) {
            $crate::entity::mob::guardian::guardian_travel_in_water(self, &self.data, caller);
        }

        fn get_ambient_sound_interval(&self) -> i32 {
            $crate::entity::mob::guardian::GUARDIAN_AMBIENT_SOUND_INTERVAL
        }

        /// Vanilla `getMaxHeadXRot`: it can look straight up and down.
        fn get_max_look_pitch_change(&self) -> f32 {
            180.0
        }

        fn check_spawn_obstruction(&self, world: &$crate::world::World) -> bool {
            world.is_unobstructed($crate::entity::EntityBase::get_entity(self))
        }
    };
}

pub const GUARDIAN_AMBIENT_SOUND_INTERVAL: i32 = AMBIENT_SOUND_INTERVAL;

impl Mob for GuardianEntity {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    guardian_mob_hooks!();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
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
    fn the_beam_hits_harder_on_hard_and_from_an_elder() {
        assert_eq!(beam_damage(false, false).to_bits(), 1.0f32.to_bits());
        assert_eq!(beam_damage(true, false).to_bits(), 3.0f32.to_bits());
        assert_eq!(beam_damage(false, true).to_bits(), 3.0f32.to_bits());
        assert_eq!(beam_damage(true, true).to_bits(), 5.0f32.to_bits());
    }

    #[tokio::test]
    async fn the_beam_locks_on_after_ten_ticks_and_fires_after_eighty() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let guardian =
            GuardianEntity::new(Entity::new(world.clone(), at(0.5), &EntityType::GUARDIAN));
        let squid = ChickenEntity::new(Entity::new(world.clone(), at(6.5), &EntityType::CHICKEN));
        world.spawn_entity(guardian.clone());
        world.spawn_entity(squid.clone());
        let target_id = squid.get_entity().entity_id;
        guardian.mob_entity.set_target(Some(squid.clone()));
        let mut goal = GuardianAttackGoal::default();

        let starts = goal.can_start(&*guardian);
        goal.start(&*guardian);
        for _ in 0..9 {
            goal.tick(&*guardian);
        }
        let warming_up = !guardian.data.has_active_attack_target();
        goal.tick(&*guardian);
        let locked_on = guardian.data.attack_target.load(Relaxed);
        for _ in 0..79 {
            goal.tick(&*guardian);
        }
        let still_charging =
            guardian.mob_entity.get_target().is_some() && last_damage(&*squid) == 0.0;
        goal.tick(&*guardian);
        let fired = last_damage(&*squid) > 0.0;
        let let_go = guardian.mob_entity.get_target().is_none();
        goal.stop(&*guardian);
        let beam_off = !guardian.data.has_active_attack_target();
        let strolls_next = guardian.data.stroll_trigger.load(Relaxed);
        world.level.shutdown().await;

        assert!(starts);
        assert!(warming_up);
        assert_eq!(locked_on, target_id);
        assert!(still_charging);
        assert!(fired);
        assert!(let_go);
        assert!(beam_off);
        assert!(strolls_next);
        Ok(())
    }

    #[tokio::test]
    async fn resting_spikes_prick_a_direct_attacker_only() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let guardian =
            GuardianEntity::new(Entity::new(world.clone(), at(0.5), &EntityType::GUARDIAN));
        let attacker =
            || ChickenEntity::new(Entity::new(world.clone(), at(1.5), &EntityType::CHICKEN));
        let (melee, magic, while_swimming) = (attacker(), attacker(), attacker());

        guardian.on_damage(DamageType::MOB_ATTACK, Some(&*melee));
        let swims_off = guardian.data.stroll_trigger.load(Relaxed);
        guardian.on_damage(DamageType::MAGIC, Some(&*magic));
        guardian.data.set_moving(guardian.get_entity(), true);
        guardian.on_damage(DamageType::MOB_ATTACK, Some(&*while_swimming));
        let pricked = [
            last_damage(&*melee),
            last_damage(&*magic),
            last_damage(&*while_swimming),
        ];
        let dry_land = guardian.get_walk_target_value(&BlockPos::new(0, 64, 0));
        world.level.shutdown().await;

        assert!(swims_off);
        assert_eq!(
            pricked.map(f32::to_bits),
            [THORNS_DAMAGE, 0.0, 0.0].map(f32::to_bits)
        );
        // No water in the fixture world: the dark is all it likes there.
        assert!(dry_land > 0.0 && dry_land < 10.0);
        Ok(())
    }
}
