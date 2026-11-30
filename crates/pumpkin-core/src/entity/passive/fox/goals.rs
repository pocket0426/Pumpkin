//! Vanilla `Fox` inner goals.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Weak};

use pumpkin_data::block_properties::NetherWartLikeProperties;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::{Block, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::{rot_lerp, signum};
use pumpkin_world::world::BlockFlags;
use rand::RngExt;

use super::{FoxEntity, as_fox};
use crate::block::blocks::plant::cave_vines::CaveVinesBlock;
use crate::entity::EntityBase;
use crate::entity::ai::goal::ParentHandle;
use crate::entity::ai::goal::flee_sun::FleeSunGoal;
use crate::entity::ai::goal::melee_attack::MeleeAttackGoal;
use crate::entity::ai::goal::move_to_target_pos::{MoveToTargetPos, MoveToTargetPosGoal};
use crate::entity::ai::goal::track_target::TrackTargetGoal;
use crate::entity::ai::goal::{Controls, Goal, GoalReach, to_goal_ticks};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::ai::target_predicate::TargetPredicate;
use crate::entity::mob::Mob;
use crate::entity::mob::neutral::find_by_uuid;
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::world::World;

type FoxCheck = fn(&FoxEntity) -> bool;

/// A shared goal with the checks and start step of vanilla's fox subclass.
pub struct FoxGoal<G> {
    inner: G,
    start_if: Option<FoxCheck>,
    continue_if: Option<FoxCheck>,
    on_start: Option<fn(&FoxEntity)>,
}

impl<G: Goal> FoxGoal<G> {
    pub const fn new(inner: G) -> Self {
        Self {
            inner,
            start_if: None,
            continue_if: None,
            on_start: None,
        }
    }

    /// Extra `canUse` check.
    pub const fn start_if(mut self, check: FoxCheck) -> Self {
        self.start_if = Some(check);
        self
    }

    /// Extra `canUse` and `canContinueToUse` check.
    pub const fn gated(mut self, check: FoxCheck) -> Self {
        self.start_if = Some(check);
        self.continue_if = Some(check);
        self
    }

    pub const fn on_start(mut self, step: fn(&FoxEntity)) -> Self {
        self.on_start = Some(step);
        self
    }

    fn passes(mob: &dyn Mob, check: Option<FoxCheck>) -> bool {
        check.is_none_or(|check| as_fox(mob).is_some_and(check))
    }
}

impl<G: Goal> Goal for FoxGoal<G> {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        Self::passes(mob, self.start_if) && self.inner.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        Self::passes(mob, self.continue_if) && self.inner.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(step) = self.on_start
            && let Some(fox) = as_fox(mob)
        {
            step(fox);
        }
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

    fn can_stop(&self) -> bool {
        self.inner.can_stop()
    }

    fn controls(&self) -> Controls {
        self.inner.controls()
    }

    /// The fox checks only read the fox itself.
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        self.inner.tick_reach(mob, running)
    }
}

/// Vanilla `FoxMeleeAttackGoal`: bites without a swing, never from a sitting or crouched pose.
pub fn melee_attack(speed: f64) -> FoxGoal<MeleeAttackGoal> {
    FoxGoal::new(MeleeAttackGoal::new(speed, true).performing(bite))
        .start_if(|fox| {
            !fox.is_sitting() && !fox.is_sleeping() && !fox.is_crouching() && !fox.is_faceplanted()
        })
        .on_start(|fox| fox.set_interested(false))
}

fn bite(mob: &dyn Mob, target: &dyn EntityBase) {
    if mob.get_mob_entity().try_attack(mob.get_entity(), target) {
        mob.on_attack(target);
    }
    mob.get_entity().play_sound(Sound::EntityFoxBite);
}

fn look_at(mob: &dyn Mob, target: &Arc<dyn EntityBase>, max_yaw: f32, max_pitch: f32) {
    mob.get_mob_entity()
        .look_control
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .look_at_entity_with_range(target, max_yaw, max_pitch);
}

fn stop_navigation(mob: &dyn Mob) {
    mob.get_mob_entity().steered().navigator().stop();
}

fn living_target(mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
    mob.get_mob_entity()
        .get_target()
        .filter(|target| target.get_entity().is_alive())
}

/// Vanilla `Fox.isPathClear`: room to leap at six points along the way.
fn is_path_clear(mob: &dyn Mob, target: &dyn EntityBase) -> bool {
    let entity = mob.get_entity();
    let fox = entity.pos.load();
    let target = target.get_entity().pos.load();
    let zdiff = target.z - fox.z;
    let xdiff = target.x - fox.x;
    let slope = zdiff / xdiff;
    let world = entity.world.load();
    (0..6u8).all(|i| {
        let step = f64::from(f32::from(i) / 6.0);
        let z = if slope == 0.0 { 0.0 } else { zdiff * step };
        let x = if slope == 0.0 {
            xdiff * step
        } else {
            z / slope
        };
        (1..4u8).all(|j| {
            let pos = BlockPos::floored(fox.x + x, fox.y + f64::from(j), fox.z + z);
            world.get_block_state(&pos).replaceable()
        })
    })
}

/// Vanilla `DefendTrustedTargetGoal`: attacks whatever last hurt the first trusted entity found.
pub struct DefendTrustedTargetGoal {
    track_target_goal: TrackTargetGoal,
    target_predicate: TargetPredicate,
    trusted: Option<Weak<dyn EntityBase>>,
    attacker: Option<Weak<dyn EntityBase>>,
    timestamp: i32,
}

impl DefendTrustedTargetGoal {
    #[must_use]
    pub fn new() -> Self {
        Self {
            track_target_goal: TrackTargetGoal::with_default(false),
            target_predicate: TargetPredicate::create_attackable(),
            trusted: None,
            attacker: None,
            timestamp: 0,
        }
    }

    /// Vanilla `TRUSTED_TARGET_SELECTOR` and the untrusted check.
    fn is_valid_attacker(fox: &FoxEntity, attacker: &dyn EntityBase) -> bool {
        attacker.get_living_entity().is_some_and(|living| {
            living.last_attacking_id.load(Relaxed) != 0
                && living.last_attack_time.load(Relaxed)
                    < living.entity.tick_count.load(Relaxed) + 600
        }) && !fox.trusts(attacker.get_entity().entity_uuid)
    }
}

impl Goal for DefendTrustedTargetGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if mob.get_random().random_range(0..to_goal_ticks(10)) != 0 {
            return false;
        }
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        let world = mob.get_entity().world.load();
        let Some(trusted) = fox.trusted.load().into_iter().flatten().find_map(|uuid| {
            find_by_uuid(&world, uuid).filter(|entity| entity.get_living_entity().is_some())
        }) else {
            return false;
        };
        let Some(living) = trusted.get_living_entity() else {
            return false;
        };
        let timestamp = living.get_last_hurt_by_mob_timestamp();
        let attacker = living.get_last_hurt_by_mob();
        self.trusted = Some(Arc::downgrade(&trusted));
        self.attacker = attacker.as_ref().map(Arc::downgrade);
        if timestamp == self.timestamp {
            return false;
        }
        let Some(attacker) = attacker else {
            return false;
        };
        self.target_predicate.base_max_distance =
            self.track_target_goal.follow_range(mob.get_mob_entity());
        Self::is_valid_attacker(fox, attacker.as_ref())
            && self.track_target_goal.can_track(
                mob,
                Some(attacker.as_ref()),
                &self.target_predicate,
            )
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.track_target_goal.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.track_target_goal.start_targeting(
            mob,
            self.attacker.as_ref().and_then(Weak::upgrade),
            TargetReason::TargetAttackedOwner,
        );
        if let Some(trusted) = self.trusted.as_ref().and_then(Weak::upgrade)
            && let Some(living) = trusted.get_living_entity()
        {
            self.timestamp = living.get_last_hurt_by_mob_timestamp();
        }
        if let Some(fox) = as_fox(mob) {
            fox.get_entity().play_sound(Sound::EntityFoxAggro);
            fox.set_defending(true);
            fox.set_sleeping(false);
        }
        self.track_target_goal.start(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.trusted = None;
        self.attacker = None;
        self.track_target_goal.stop(mob);
    }

    fn controls(&self) -> Controls {
        self.track_target_goal.controls()
    }
}

/// Vanilla `FaceplantGoal`: stuck head first in snow for 40 ticks.
#[derive(Default)]
pub struct FaceplantGoal {
    countdown: i32,
}

impl Goal for FaceplantGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        as_fox(mob).is_some_and(FoxEntity::is_faceplanted)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.can_start(mob) && self.countdown > 0
    }

    fn start(&mut self, _mob: &dyn Mob) {
        self.countdown = self.get_tick_count(40);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.set_faceplanted(false);
        }
    }

    fn tick(&mut self, _mob: &dyn Mob) {
        self.countdown -= 1;
    }

    fn controls(&self) -> Controls {
        Controls::LOOK | Controls::JUMP | Controls::MOVE
    }
}

/// Within this squared distance the fox stops and crouches.
const STALK_DISTANCE_SQ: f64 = 36.0;

/// Vanilla `StalkPreyGoal`: sneaks up on chickens and rabbits, then crouches to pounce.
#[derive(Default)]
pub struct StalkPreyGoal;

impl StalkPreyGoal {
    fn crouch(mob: &dyn Mob, fox: &FoxEntity) {
        fox.set_interested(true);
        fox.set_crouching(true);
        stop_navigation(mob);
    }
}

impl Goal for StalkPreyGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        if fox.is_sleeping() {
            return false;
        }
        let Some(target) = living_target(mob) else {
            return false;
        };
        let target_entity = target.get_entity();
        let prey = target_entity.entity_type == &EntityType::CHICKEN
            || target_entity.entity_type == &EntityType::RABBIT;
        prey && mob
            .get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&target_entity.pos.load())
            > STALK_DISTANCE_SQ
            && !fox.is_crouching()
            && !fox.is_interested()
            && !mob.get_mob_entity().living_entity.jumping.load(Relaxed)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.set_sitting(false);
            fox.set_faceplanted(false);
        }
    }

    fn stop(&mut self, mob: &dyn Mob) {
        let Some(fox) = as_fox(mob) else {
            return;
        };
        match mob.get_mob_entity().get_target() {
            Some(target) if is_path_clear(mob, target.as_ref()) => {
                Self::crouch(mob, fox);
                look_at(
                    mob,
                    &target,
                    mob.get_max_head_rotation(),
                    mob.get_max_look_pitch_change(),
                );
            }
            _ => {
                fox.set_interested(false);
                fox.set_crouching(false);
            }
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let (Some(fox), Some(target)) = (as_fox(mob), mob.get_mob_entity().get_target()) else {
            return;
        };
        look_at(
            mob,
            &target,
            mob.get_max_head_rotation(),
            mob.get_max_look_pitch_change(),
        );
        let pos = mob.get_entity().pos.load();
        let target_pos = target.get_entity().pos.load();
        if pos.squared_distance_to_vec(&target_pos) <= STALK_DISTANCE_SQ {
            Self::crouch(mob, fox);
        } else {
            mob.get_mob_entity()
                .steered()
                .navigator()
                .set_progress(NavigatorGoal::new(pos, target_pos, 1.5));
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }
}

/// Vanilla `FoxPounceGoal`: the leap from a full crouch, nose first into snow when it lands there.
#[derive(Default)]
pub struct PounceGoal;

impl PounceGoal {
    /// Pitch follows the leap's arc, then levels out once it is flat.
    fn tilt(mob: &dyn Mob) {
        let entity = mob.get_entity();
        let movement = entity.velocity.load();
        let pitch = entity.pitch.load();
        if movement.y * movement.y < f64::from(0.03f32) && pitch != 0.0 {
            entity.set_pitch(rot_lerp(0.2, pitch, 0.0));
            return;
        }
        let direction = movement.horizontal_length();
        let jumping = mob.get_mob_entity().living_entity.jumping.load(Relaxed);
        let upwards_bias = if jumping && movement.y > 0.0 {
            6.5
        } else {
            1.0
        };
        let biased_y = movement.y * upwards_bias;
        let len = direction.hypot(biased_y);
        if len > f64::from(1.0e-5f32) {
            let rotation = signum(-biased_y) * (direction / len).acos() * f64::from(180.0f32)
                / f64::from(std::f32::consts::PI);
            entity.set_pitch(rotation as f32);
        }
    }
}

impl Goal for PounceGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        if !fox.is_fully_crouched() {
            return false;
        }
        // Vanilla also compares the target's motion and facing direction, always equal for mobs.
        let Some(target) = living_target(mob) else {
            return false;
        };
        let clear = is_path_clear(mob, target.as_ref());
        if !clear {
            fox.set_crouching(false);
            fox.set_interested(false);
        }
        clear
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        if living_target(mob).is_none() {
            return false;
        }
        let entity = mob.get_entity();
        let dy = entity.velocity.load().y;
        let landed = dy * dy < f64::from(0.05f32)
            && entity.pitch.load().abs() < 15.0
            && entity.on_ground.load(Relaxed);
        !landed && !fox.is_faceplanted()
    }

    fn can_stop(&self) -> bool {
        false
    }

    fn start(&mut self, mob: &dyn Mob) {
        // Vanilla's `setJumping(true)` is reset by the jump control before it acts.
        if let Some(fox) = as_fox(mob) {
            fox.set_pouncing(true);
            fox.set_interested(false);
        }
        if let Some(target) = mob.get_mob_entity().get_target() {
            look_at(mob, &target, 60.0, 30.0);
            let entity = mob.get_entity();
            let offset = target.get_entity().pos.load() - entity.pos.load();
            let length = offset.length();
            let direction = if length < f64::from(1.0e-5f32) {
                Vector3::default()
            } else {
                offset / length
            };
            entity.set_velocity(
                entity.velocity.load() + Vector3::new(direction.x * 0.8, 0.9, direction.z * 0.8),
            );
        }
        stop_navigation(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.set_crouching(false);
            fox.crouch_amount.store(0.0);
            fox.set_interested(false);
            fox.set_pouncing(false);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(fox) = as_fox(mob) else {
            return;
        };
        let target = mob.get_mob_entity().get_target();
        if let Some(target) = &target {
            look_at(mob, target, 60.0, 30.0);
        }
        if !fox.is_faceplanted() {
            Self::tilt(mob);
        }

        let entity = mob.get_entity();
        if let Some(target) = target {
            let offset = entity.pos.load() - target.get_entity().pos.load();
            let (x, y, z) = (offset.x as f32, offset.y as f32, offset.z as f32);
            if (x * x + y * y + z * z).sqrt() <= 2.0 {
                if mob.get_mob_entity().try_attack(entity, target.as_ref()) {
                    mob.on_attack(target.as_ref());
                }
                return;
            }
        }
        let world = entity.world.load();
        if entity.pitch.load() > 0.0
            && entity.on_ground.load(Relaxed)
            && entity.velocity.load().y as f32 != 0.0
            && world.get_block(&entity.block_pos.load()).id == Block::SNOW.id
        {
            entity.set_pitch(60.0);
            mob.set_mob_target(None, TargetReason::Unknown);
            fox.set_faceplanted(true);
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::JUMP
    }
}

/// Vanilla `FoxAlertableEntitiesSelector`: who keeps a fox from settling down.
fn is_alerting(fox: &FoxEntity, candidate: &dyn EntityBase) -> bool {
    let entity = candidate.get_entity();
    let entity_type = entity.entity_type;
    if entity_type == &EntityType::FOX {
        return false;
    }
    let mob = candidate.get_mob();
    if entity_type == &EntityType::CHICKEN
        || entity_type == &EntityType::RABBIT
        || mob.is_some_and(Mob::is_monster_class)
    {
        return true;
    }
    if let Some(tamable) = mob.filter(|mob| mob.as_tamable().is_some()) {
        return !tamable.is_tamed();
    }
    let player = candidate.get_player();
    if player.is_some_and(|player| player.is_spectator() || player.is_creative())
        || fox.trusts(entity.entity_uuid)
    {
        return false;
    }
    !player.is_some_and(crate::entity::player::Player::is_sleeping) && !entity.is_sneaking()
}

/// Reach of the alert scan, as vanilla inflates the fox's box.
const ALERT_RANGE: f64 = 12.0;

/// Vanilla `FoxBehaviorGoal.alertable`: someone unsettling within twelve blocks.
fn alertable(mob: &dyn Mob, fox: &FoxEntity) -> bool {
    let entity = mob.get_entity();
    let world = entity.world.load();
    let area = entity
        .bounding_box
        .load()
        .expand(ALERT_RANGE, 6.0, ALERT_RANGE);
    let predicate = TargetPredicate::create_attackable()
        .set_base_max_distance(ALERT_RANGE)
        .ignore_visibility();
    let alerts = |candidate: &dyn EntityBase| {
        is_alerting(fox, candidate) && predicate.test(&world, Some(mob), candidate)
    };
    world
        .get_entities_at_box(&area)
        .iter()
        .any(|candidate| alerts(candidate.as_ref()))
        || world
            .get_players_at_box(&area)
            .iter()
            .any(|player| alerts(player.as_ref()))
}

/// Vanilla `FoxBehaviorGoal.hasShelter`: a roof overhead and ground the fox likes.
fn has_shelter(mob: &dyn Mob) -> bool {
    let entity = mob.get_entity();
    let pos = entity.pos.load();
    let top = BlockPos::floored(pos.x, entity.bounding_box.load().max.y, pos.z);
    !entity.world.load().can_see_sky(&top) && mob.get_walk_target_value(&top) >= 0.0
}

const ALERT_REACH: GoalReach = GoalReach {
    entities: ALERT_RANGE,
    players: ALERT_RANGE,
    speed: 0.0,
    changes_blocks: false,
    links: Vec::new(),
};

/// Vanilla `SeekShelterGoal`: out of the open by day or in a thunderstorm.
pub struct SeekShelterGoal {
    flee: FleeSunGoal,
    interval: i32,
}

impl SeekShelterGoal {
    #[must_use]
    pub const fn new(speed: f64) -> Self {
        Self {
            flee: FleeSunGoal::new(speed),
            interval: to_goal_ticks(100),
        }
    }
}

impl Goal for SeekShelterGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        if fox.is_sleeping() || mob.get_mob_entity().get_target().is_some() {
            return false;
        }
        let entity = mob.get_entity();
        let world = entity.world.load();
        let pos = entity.block_pos.load();
        if super::is_thundering(&world) && world.can_see_sky(&pos) {
            return self.flee.set_wanted_pos(mob);
        }
        if self.interval > 0 {
            self.interval -= 1;
            return false;
        }
        self.interval = 100;
        world.is_bright_outside()
            && world.can_see_sky(&pos)
            && !world.is_village(&pos)
            && self.flee.set_wanted_pos(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.flee.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.clear_states();
        }
        self.flee.start(mob);
    }

    fn controls(&self) -> Controls {
        self.flee.controls()
    }

    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach::default())
    }
}

/// Vanilla `WAIT_TIME_BEFORE_SLEEP`.
const WAIT_TIME_BEFORE_SLEEP: i32 = to_goal_ticks(140);

/// Vanilla `SleepGoal`: a sheltered, undisturbed fox naps through the day.
pub struct SleepGoal {
    countdown: i32,
}

impl SleepGoal {
    #[must_use]
    pub fn new() -> Self {
        Self {
            countdown: rand::random_range(0..WAIT_TIME_BEFORE_SLEEP),
        }
    }

    fn can_sleep(&mut self, mob: &dyn Mob) -> bool {
        if self.countdown > 0 {
            self.countdown -= 1;
            return false;
        }
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        let entity = mob.get_entity();
        entity.world.load().is_bright_outside()
            && has_shelter(mob)
            && !alertable(mob, fox)
            && !entity.is_in_powder_snow.load(Relaxed)
    }
}

impl Goal for SleepGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let input = mob.get_mob_entity().living_entity.movement_input.load();
        if input.x != 0.0 || input.y != 0.0 || input.z != 0.0 {
            return false;
        }
        self.can_sleep(mob) || as_fox(mob).is_some_and(FoxEntity::is_sleeping)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.can_sleep(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        let Some(fox) = as_fox(mob) else {
            return;
        };
        fox.set_sitting(false);
        fox.set_crouching(false);
        fox.set_interested(false);
        let mob_entity = mob.get_mob_entity();
        mob_entity.living_entity.jumping.store(false, Relaxed);
        fox.set_sleeping(true);
        stop_navigation(mob);
        let pos = mob.get_entity().pos.load();
        mob_entity
            .move_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_wanted_position(pos.x, pos.y, pos.z, 0.0);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.countdown = mob.get_random().random_range(0..WAIT_TIME_BEFORE_SLEEP);
        if let Some(fox) = as_fox(mob) {
            fox.clear_states();
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK | Controls::JUMP
    }

    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(ALERT_REACH)
    }
}

/// Vanilla `PerchAndSearchGoal`: sits down and looks around a few times.
#[derive(Default)]
pub struct PerchAndSearchGoal {
    rel_x: f64,
    rel_z: f64,
    look_time: i32,
    looks_remaining: i32,
}

impl PerchAndSearchGoal {
    fn reset_look(&mut self, mob: &dyn Mob) {
        let mut random = mob.get_random();
        let angle = std::f64::consts::TAU * random.random::<f64>();
        self.rel_x = angle.cos();
        self.rel_z = angle.sin();
        self.look_time = to_goal_ticks(80 + random.random_range(0..20));
    }
}

impl Goal for PerchAndSearchGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        let mob_entity = mob.get_mob_entity();
        mob_entity.living_entity.get_last_hurt_by_mob().is_none()
            && mob.get_random().random::<f32>() < 0.02
            && !fox.is_sleeping()
            && mob_entity.get_target().is_none()
            && mob.is_navigator_idle()
            && !alertable(mob, fox)
            && !fox.is_pouncing()
            && !fox.is_crouching()
    }

    fn should_continue(&mut self, _mob: &dyn Mob) -> bool {
        self.looks_remaining > 0
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.reset_look(mob);
        self.looks_remaining = 2 + mob.get_random().random_range(0..3);
        if let Some(fox) = as_fox(mob) {
            fox.set_sitting(true);
        }
        stop_navigation(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(fox) = as_fox(mob) {
            fox.set_sitting(false);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.look_time -= 1;
        if self.look_time <= 0 {
            self.looks_remaining -= 1;
            self.reset_look(mob);
        }
        let entity = mob.get_entity();
        let pos = entity.pos.load();
        mob.get_mob_entity()
            .look_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .look_at_with_range(
                pos.x + self.rel_x,
                entity.get_eye_y(),
                pos.z + self.rel_z,
                mob.get_max_head_rotation(),
                mob.get_max_look_pitch_change(),
            );
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }

    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(ALERT_REACH)
    }
}

/// Items a fox goes after: alive and free to pick up.
fn wanted_items(mob: &dyn Mob) -> Vec<Arc<dyn EntityBase>> {
    let entity = mob.get_entity();
    let area = entity.bounding_box.load().expand(8.0, 8.0, 8.0);
    entity
        .world
        .load()
        .get_entities_of_type_at_box(&area, |entity_type| entity_type == &EntityType::ITEM)
        .into_iter()
        .filter(|candidate| {
            candidate.get_entity().is_alive()
                && candidate
                    .get_item_entity()
                    .is_some_and(|item| item.get_pickup_delay() == 0)
        })
        .collect()
}

/// Vanilla `FoxSearchForItemsGoal`: an empty-mouthed fox trots to a dropped item.
pub struct SearchForItemsGoal;

impl SearchForItemsGoal {
    fn move_to_first(mob: &dyn Mob, items: &[Arc<dyn EntityBase>]) {
        let Some(item) = items.first() else {
            return;
        };
        mob.get_mob_entity()
            .steered()
            .navigator()
            .set_progress(NavigatorGoal::new(
                mob.get_entity().pos.load(),
                item.get_entity().pos.load(),
                1.2,
            ));
    }
}

impl Goal for SearchForItemsGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(fox) = as_fox(mob) else {
            return false;
        };
        let mob_entity = mob.get_mob_entity();
        fox.main_hand_item().is_empty()
            && mob_entity.get_target().is_none()
            && mob_entity.living_entity.get_last_hurt_by_mob().is_none()
            && fox.can_move()
            && mob.get_random().random_range(0..to_goal_ticks(10)) == 0
            && !wanted_items(mob).is_empty()
    }

    fn start(&mut self, mob: &dyn Mob) {
        Self::move_to_first(mob, &wanted_items(mob));
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if as_fox(mob).is_some_and(|fox| fox.main_hand_item().is_empty()) {
            Self::move_to_first(mob, &wanted_items(mob));
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach {
            entities: 8.0,
            speed: 1.2,
            ..GoalReach::default()
        })
    }
}

/// Vanilla `FoxEatBerriesGoal.isValidTarget`: a ripe berry bush or berried cave vines.
struct BerryTarget;

static BERRY_TARGET: BerryTarget = BerryTarget;

impl MoveToTargetPos for BerryTarget {
    fn is_target_pos(&self, world: &World, block_pos: BlockPos) -> bool {
        let (block, state) = world.get_block_and_state(&block_pos);
        (block == &Block::SWEET_BERRY_BUSH
            && NetherWartLikeProperties::from_state_id(state.id).age >= 2)
            || CaveVinesBlock::has_glow_berries(block, state.id)
    }

    fn get_desired_distance_to_target(&self) -> f64 {
        2.0
    }

    fn should_recalculate_path(&self, trying_time: i32) -> bool {
        trying_time % 100 == 0
    }
}

/// Vanilla `FoxEatBerriesGoal`: walks to berries, waits two seconds, then picks them.
pub struct EatBerriesGoal {
    move_to_block: MoveToTargetPosGoal<BerryTarget>,
    ticks_waited: i32,
}

impl EatBerriesGoal {
    #[must_use]
    pub fn new(speed: f64, range: i32, max_y_difference: i32) -> Self {
        Self {
            move_to_block: MoveToTargetPosGoal::new(
                ParentHandle::from_static(&BERRY_TARGET),
                speed,
                range,
                max_y_difference,
            ),
            ticks_waited: 0,
        }
    }

    /// Vanilla `onReachedTarget`.
    fn pick(&self, mob: &dyn Mob, fox: &FoxEntity) {
        let world = mob.get_entity().world.load_full();
        if !world.level_info.load().game_rules.mob_griefing {
            return;
        }
        let pos = self.move_to_block.target_pos;
        let (block, state) = world.get_block_and_state(&pos);
        if block == &Block::SWEET_BERRY_BUSH {
            Self::pick_sweet_berries(&world, pos, state.id, fox);
        } else if CaveVinesBlock::has_glow_berries(block, state.id) {
            CaveVinesBlock::pick_berries(&world, &pos, mob);
        }
    }

    /// Vanilla `pickSweetBerries`: one berry goes into an empty mouth, the rest drop.
    fn pick_sweet_berries(
        world: &Arc<World>,
        pos: BlockPos,
        state_id: BlockStateId,
        fox: &FoxEntity,
    ) {
        let mut props = NetherWartLikeProperties::from_state_id(state_id);
        let mut count = sweet_berry_count(props.age, rand::random_range(0..2));
        if fox.main_hand_item().is_empty() {
            fox.hold(ItemStack::new(1, &Item::SWEET_BERRIES));
            count -= 1;
        }
        if count > 0 {
            world.drop_stack(&pos, ItemStack::new(count, &Item::SWEET_BERRIES));
        }
        let entity = fox.get_entity();
        entity.play_sound(Sound::BlockSweetBerryBushPickBerries);
        props.age = 1;
        world.set_block_state(
            &pos,
            props.to_state_id(&Block::SWEET_BERRY_BUSH),
            BlockFlags::NOTIFY_LISTENERS,
        );
        world.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            pos.to_centered_f64(),
            &crate::world::game_event::GameEventContext {
                source_entity: Some(fox),
            },
        );
    }
}

/// Vanilla `1 + nextInt(2) + (age == 3 ? 1 : 0)`.
const fn sweet_berry_count(age: u8, roll: u8) -> u8 {
    1 + roll + (age == 3) as u8
}

impl Goal for EatBerriesGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        as_fox(mob).is_some_and(|fox| !fox.is_sleeping()) && self.move_to_block.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.move_to_block.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.ticks_waited = 0;
        if let Some(fox) = as_fox(mob) {
            fox.set_sitting(false);
        }
        self.move_to_block.start(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if self.move_to_block.is_reached_target() {
            if self.ticks_waited >= 40 {
                if let Some(fox) = as_fox(mob) {
                    self.pick(mob, fox);
                }
            } else {
                self.ticks_waited += 1;
            }
        } else if mob.get_random().random::<f32>() < 0.05 {
            mob.get_entity().play_sound(Sound::EntityFoxSniff);
        }
        self.move_to_block.tick(mob);
    }

    fn should_run_every_tick(&self) -> bool {
        self.move_to_block.should_run_every_tick()
    }

    fn controls(&self) -> Controls {
        self.move_to_block.controls()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::test_support::world;
    use crate::entity::passive::chicken::ChickenEntity;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const HOME: Vector3<f64> = Vector3::new(0.5, 64.0, 0.5);

    #[tokio::test]
    async fn a_napping_fox_is_roused_by_prey_wandering_close() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let fox = FoxEntity::new(Entity::new(world.clone(), HOME, &EntityType::FOX));
        world.spawn_entity(fox.clone());
        fox.set_sitting(true);
        let mut goal = SleepGoal { countdown: 0 };

        goal.start(&*fox);
        let asleep = fox.is_sleeping() && !fox.is_sitting();
        let calm = !alertable(&*fox, &fox);

        let chicken = ChickenEntity::new(Entity::new(
            world.clone(),
            Vector3::new(3.5, 64.0, 0.5),
            &EntityType::CHICKEN,
        ));
        world.spawn_entity(chicken);
        let disturbed = alertable(&*fox, &fox) && !goal.should_continue(&*fox);
        goal.stop(&*fox);
        let woke = !fox.is_sleeping();
        let waits_again = goal.countdown;
        world.level.shutdown().await;

        assert!(asleep);
        assert!(calm, "another fox, itself included, alerts nobody");
        assert!(disturbed, "a chicken in range keeps the fox up");
        assert!(woke);
        assert!((0..WAIT_TIME_BEFORE_SLEEP).contains(&waits_again));
        Ok(())
    }

    #[tokio::test]
    async fn a_fox_without_liked_ground_overhead_cover_stays_awake() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let fox = FoxEntity::new(Entity::new(world.clone(), HOME, &EntityType::FOX));
        let mut goal = SleepGoal { countdown: 1 };

        let counting_down = goal.can_start(&*fox);
        // Dark bare ground: the walk target value is below zero.
        let unsheltered = goal.can_start(&*fox);
        world.level.shutdown().await;

        assert!(!counting_down);
        assert_eq!(goal.countdown, 0);
        assert!(!unsheltered);
        Ok(())
    }

    #[tokio::test]
    async fn a_perching_fox_sits_for_a_few_looks() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let fox = FoxEntity::new(Entity::new(world.clone(), HOME, &EntityType::FOX));
        let mut goal = PerchAndSearchGoal::default();

        goal.start(&*fox);
        let sitting = fox.is_sitting();
        let looks = goal.looks_remaining;
        let look_time = goal.look_time;
        goal.look_time = 1;
        goal.tick(&*fox);
        let looks_after = goal.looks_remaining;
        goal.looks_remaining = 0;
        let done = !goal.should_continue(&*fox);
        goal.stop(&*fox);
        let stood_up = !fox.is_sitting();
        world.level.shutdown().await;

        assert!(sitting);
        assert!((2..=4).contains(&looks));
        assert!((40..50).contains(&look_time));
        assert_eq!(looks_after, looks - 1);
        assert!(done);
        assert!(stood_up);
        Ok(())
    }

    #[tokio::test]
    async fn only_some_neighbours_unsettle_a_fox() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let fox = FoxEntity::new(Entity::new(world.clone(), HOME, &EntityType::FOX));
        let other_fox = FoxEntity::new(Entity::new(world.clone(), HOME, &EntityType::FOX));
        let chicken = ChickenEntity::new(Entity::new(world.clone(), HOME, &EntityType::CHICKEN));
        let cow = crate::entity::passive::cow::CowEntity::new(Entity::new(
            world.clone(),
            HOME,
            &EntityType::COW,
        ));

        let by_fox = is_alerting(&fox, &*other_fox);
        let by_chicken = is_alerting(&fox, &*chicken);
        let by_cow = is_alerting(&fox, &*cow);
        cow.get_entity().set_sneaking(true);
        let by_sneaking_cow = is_alerting(&fox, &*cow);
        world.level.shutdown().await;

        assert!(!by_fox);
        assert!(by_chicken);
        assert!(by_cow, "anything not sneaking or asleep counts");
        assert!(!by_sneaking_cow);
        Ok(())
    }

    #[test]
    fn a_fully_grown_bush_gives_one_more_berry() {
        assert_eq!(sweet_berry_count(2, 0), 1);
        assert_eq!(sweet_berry_count(2, 1), 2);
        assert_eq!(sweet_berry_count(3, 0), 2);
        assert_eq!(sweet_berry_count(3, 1), 3);
    }

    #[tokio::test]
    async fn an_empty_mouthed_fox_goes_for_a_dropped_item_once_it_can_be_taken() -> TestResult {
        use crate::entity::item::ItemEntity;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let fox = FoxEntity::new(Entity::new(world.clone(), HOME, &EntityType::FOX));
        world.spawn_entity(fox.clone());
        let nothing_around = wanted_items(&*fox).len();
        let item = Arc::new(ItemEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(4.5, 64.0, 0.5),
                &EntityType::ITEM,
            ),
            ItemStack::new(1, &Item::FEATHER),
        ));
        world.spawn_entity(item.clone());
        let still_delayed = wanted_items(&*fox).len();
        item.set_pickup_delay(0);
        let ready = wanted_items(&*fox).len();

        let mut goal = SearchForItemsGoal;
        let started = (0..200).any(|_| goal.can_start(&*fox));
        goal.start(&*fox);
        let walking = !fox.is_navigator_idle();
        fox.hold(ItemStack::new(1, &Item::EGG));
        let full_mouth = (0..200).any(|_| goal.can_start(&*fox));
        world.level.shutdown().await;

        assert_eq!((nothing_around, still_delayed, ready), (0, 0, 1));
        assert!(started);
        assert!(walking);
        assert!(!full_mouth);
        Ok(())
    }
}
