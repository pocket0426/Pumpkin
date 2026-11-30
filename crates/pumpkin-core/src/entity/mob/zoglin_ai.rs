//! Vanilla `Zoglin`'s brain: it attacks every living thing it sees except creepers and
//! other zoglins, and otherwise wanders.

use std::sync::Arc;

use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::Activity;
use pumpkin_data::sound::Sound;

use crate::entity::EntityBase;
use crate::entity::ai::brain::activity::ActivityData;
use crate::entity::ai::brain::behavior::utils::is_other_target_much_further_away_than_current_attack_target;
use crate::entity::ai::brain::behavior::{self, BehaviorControl};
use crate::entity::ai::brain::memory::{MemoryModuleId, types};
use crate::entity::ai::brain::sensing::{SensorType, is_entity_attackable};
use crate::entity::ai::brain::{BrainProvider, BrainTick};
use crate::entity::mob::Mob;

const ATTACK_DURATION: i64 = 200;
const ATTACK_INTERVAL: i32 = 40;
const BABY_ATTACK_INTERVAL: i32 = 15;
const SPEED_MULTIPLIER_WHEN_IDLING: f32 = 0.4;

fn is_adult(mob: &dyn Mob) -> bool {
    !mob.get_mob_entity().living_entity.is_baby()
}

fn init_core_activity() -> ActivityData {
    ActivityData::with_priority_start(
        Activity::Core,
        0,
        vec![
            Box::new(behavior::Timed::new(behavior::LookAtTargetSink::new(
                45, 90,
            ))),
            Box::new(behavior::Timed::new(behavior::MoveToTargetSink::default())),
        ],
    )
}

fn idle_movement_behaviors() -> Box<dyn BehaviorControl> {
    Box::new(behavior::run_one(vec![
        (
            Box::new(behavior::random_stroll::stroll(
                SPEED_MULTIPLIER_WHEN_IDLING,
            )),
            2,
        ),
        (
            Box::new(behavior::set_walk_target_from_look_target::create(
                SPEED_MULTIPLIER_WHEN_IDLING,
                3,
            )),
            2,
        ),
        (Box::new(behavior::DoNothing::new(30, 60)), 1),
    ]))
}

fn init_idle_activity() -> ActivityData {
    ActivityData::with_priority_start(
        Activity::Idle,
        10,
        vec![
            Box::new(behavior::start_attacking::create(
                |_| true,
                find_nearest_valid_attack_target,
            )),
            Box::new(behavior::set_entity_look_target_sometimes::create(
                8.0, 30, 60,
            )),
            idle_movement_behaviors(),
        ],
    )
}

fn init_fight_activity() -> ActivityData {
    ActivityData::with_gate_memory(
        Activity::Fight,
        10,
        vec![
            Box::new(
                behavior::set_walk_target_from_attack_target_if_target_out_of_reach::create(|_| {
                    1.0
                }),
            ),
            Box::new(behavior::melee_attack::create_with(
                is_adult,
                ATTACK_INTERVAL,
            )),
            Box::new(behavior::melee_attack::create_with(
                |mob| !is_adult(mob),
                BABY_ATTACK_INTERVAL,
            )),
            Box::new(behavior::stop_attacking_if_target_invalid::create()),
        ],
        types::ATTACK_TARGET.id(),
    )
}

/// Vanilla `findNearestValidAttackTarget`: the closest visible living entity that is
/// neither a zoglin nor a creeper and can be attacked.
fn find_nearest_valid_attack_target(tick: &BrainTick<'_>) -> Option<Arc<dyn EntityBase>> {
    let visibility = tick.visibility();
    tick.state
        .get(types::NEAREST_VISIBLE_LIVING_ENTITIES)?
        .find_closest(&visibility, |entity| is_valid_prey(entity.as_ref()))
        .filter(|entity| is_entity_attackable(&visibility, entity.as_ref()))
}

/// Everything but its own kind and creepers.
#[must_use]
pub fn is_valid_prey(entity: &dyn EntityBase) -> bool {
    let entity_type = entity.get_entity().entity_type;
    entity_type != &EntityType::ZOGLIN && entity_type != &EntityType::CREEPER
}

/// Vanilla `Zoglin.updateActivity`.
pub fn update_activity(tick: &mut BrainTick<'_>) {
    let old_activity = tick.state.get_active_non_core_activity();
    tick.state
        .set_active_activity_to_first_valid(&[Activity::Fight, Activity::Idle]);
    let new_activity = tick.state.get_active_non_core_activity();
    if new_activity == Some(Activity::Fight) && old_activity != Some(Activity::Fight) {
        tick.mob.make_sound(Sound::EntityZoglinAngry);
    }
    let has_attack_target = tick.state.has_memory_value(types::ATTACK_TARGET.id());
    tick.mob.get_mob_entity().set_attacking(has_attack_target);
}

/// The brain half of vanilla `Zoglin.hurtServer`: turn on whoever hurt it, unless that one
/// is much further away than the current target.
pub fn was_hurt_by(tick: &mut BrainTick<'_>, attacker: &Arc<dyn EntityBase>) {
    if !tick.mob.can_attack(attacker.as_ref())
        || is_other_target_much_further_away_than_current_attack_target(
            tick.state,
            tick.mob.get_entity(),
            attacker.as_ref(),
            4.0,
        )
    {
        return;
    }
    tick.state.erase(types::CANT_REACH_WALK_TARGET_SINCE.id());
    tick.state
        .set_with_expiry(types::ATTACK_TARGET, attacker.clone(), ATTACK_DURATION);
}

pub const MEMORY_TYPES: &[MemoryModuleId] = &[
    types::ATTACK_TARGET.id(),
    types::CANT_REACH_WALK_TARGET_SINCE.id(),
];

pub const SENSOR_TYPES: &[SensorType] = &[
    SensorType::NearestLivingEntities,
    SensorType::NearestPlayers,
];

pub static ZOGLIN_PROVIDER: BrainProvider = BrainProvider {
    memory_types: MEMORY_TYPES,
    sensor_types: SENSOR_TYPES,
    activities: |_| {
        vec![
            init_core_activity(),
            init_idle_activity(),
            init_fight_activity(),
        ]
    },
};
