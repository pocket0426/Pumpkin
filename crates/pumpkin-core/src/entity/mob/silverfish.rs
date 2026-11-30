use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pumpkin_data::BlockState;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::Sound;
use pumpkin_util::math::position::BlockPos;

use crate::block::blocks::infested::{InfestedBlock, spawn_anim};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls, Goal, climb_on_top_of_powder_snow::ClimbOnTopOfPowderSnowGoal,
        melee_attack::MeleeAttackGoal, revenge::RevengeGoal, swim::SwimGoal, to_goal_ticks,
        wander_around::WanderAroundGoal,
    },
    mob::{Mob, MobEntity},
};
use pumpkin_data::BlockDirection;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;
use rand::RngExt;

const SILVERFISH_HUNTS: &[Hunt] = &[Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true)];

pub struct SilverfishEntity {
    pub entity: Arc<MobEntity>,
    /// Vanilla `friendsGoal.notifyHurt()`, picked up by the goal.
    hurt_notice: AtomicBool,
}

impl SilverfishEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let entity = Arc::new(MobEntity::new(entity));
        let silverfish = Self {
            entity,
            hurt_notice: AtomicBool::new(false),
        };
        let mob_arc = Arc::new(silverfish);
        {
            let goal_selector = &mob_arc.entity.goals_selector;
            let target_selector = &mob_arc.entity.target_selector;

            goal_selector.add_goal(1, Box::new(SwimGoal::default()));
            goal_selector.add_goal(1, Box::new(ClimbOnTopOfPowderSnowGoal));
            goal_selector.add_goal(3, Box::new(WakeUpFriendsGoal::default()));
            goal_selector.add_goal(4, Box::new(MeleeAttackGoal::new(1.0, false)));
            goal_selector.add_goal(5, Box::new(MergeWithStoneGoal::new()));

            target_selector.add_goal(1, Box::new(RevengeGoal::new(true).alerting_others()));
            hunting::apply(target_selector, &mob_arc.entity, SILVERFISH_HUNTS);
        };

        mob_arc
    }
}

impl Mob for SilverfishEntity {
    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntitySilverfishStep, 0.15, 1.0);
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.entity
    }

    fn as_silverfish(&self) -> Option<&Self> {
        Some(self)
    }

    /// Vanilla `Silverfish.tick`: the body always faces where it moves.
    fn mob_tick(&self, _caller: &dyn EntityBase) {
        let entity = &self.entity.living_entity.entity;
        if entity.is_alive() {
            entity.body_yaw.store(entity.yaw.load());
        }
    }

    /// Vanilla `hurtServer`: an attacker, or magic, makes it call the others out of the stone.
    fn on_damage_with_context(
        &self,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if cause.or(source).is_some()
            || damage_type.has_tag(&tag::DamageType::MINECRAFT_ALWAYS_TRIGGERS_SILVERFISH)
        {
            self.hurt_notice.store(true, Ordering::Relaxed);
        }
        true
    }

    /// Vanilla `getWalkTargetValue`: stone it could hide in above all, else the dark.
    fn get_walk_target_value(&self, pos: &BlockPos) -> f32 {
        let world = self.get_entity().world.load();
        if InfestedBlock::is_compatible_host_block(world.get_block(&pos.down())) {
            10.0
        } else {
            -world.get_pathfinding_cost_from_light_levels(pos)
        }
    }
}

/// How far the call reaches: up and down, and to the sides.
const WAKE_UP_RANGE_Y: i32 = 5;
const WAKE_UP_RANGE_XZ: i32 = 10;

/// Vanilla's search order: 0, 1, -1, 2, -2, ... up to `range` either way.
fn outward(range: i32) -> impl Iterator<Item = i32> {
    std::iter::successors(Some(0i32), |offset: &i32| {
        Some(if *offset <= 0 { 1 - offset } else { -offset })
    })
    .take_while(move |offset| offset.abs() <= range)
}

/// Vanilla `SilverfishWakeUpFriendsGoal`: a second after it was hurt, the infested blocks
/// around it break open, each with an even chance of being the last.
#[derive(Default)]
struct WakeUpFriendsGoal {
    look_for_friends: i32,
}

impl WakeUpFriendsGoal {
    fn wake_up_friends(mob: &dyn Mob) {
        let entity = mob.get_entity();
        let world = entity.world.load_full();
        let base = entity.block_pos.load();
        let griefing = world.level_info.load().game_rules.mob_griefing;
        let mut random = mob.get_random();
        for y in outward(WAKE_UP_RANGE_Y) {
            for x in outward(WAKE_UP_RANGE_XZ) {
                for z in outward(WAKE_UP_RANGE_XZ) {
                    let pos = base.offset(Vector3::new(x, y, z));
                    let (block, state) = world.get_block_and_state(&pos);
                    if !InfestedBlock::is_infested(block) {
                        continue;
                    }
                    if griefing {
                        world.break_block(&pos, None, BlockFlags::NOTIFY_ALL);
                        InfestedBlock::spawn_infestation(&world, &pos);
                    } else if let Some(host) =
                        InfestedBlock::host_state_by_infested(block, state.id)
                    {
                        world.set_block_state(&pos, host, BlockFlags::NOTIFY_ALL);
                    }
                    if random.random::<bool>() {
                        return;
                    }
                }
            }
        }
    }
}

impl Goal for WakeUpFriendsGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if let Some(notice) = hurt_notice(mob)
            && notice.swap(false, Ordering::Relaxed)
            && self.look_for_friends == 0
        {
            self.look_for_friends = to_goal_ticks(20);
        }
        self.look_for_friends > 0
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.look_for_friends -= 1;
        if self.look_for_friends <= 0 {
            Self::wake_up_friends(mob);
        }
    }

    fn controls(&self) -> Controls {
        Controls::empty()
    }
}

/// The silverfish's hurt flag, reached through the mob it is a goal of.
fn hurt_notice(mob: &dyn Mob) -> Option<&AtomicBool> {
    mob.as_silverfish()
        .map(|silverfish| &silverfish.hurt_notice)
}

/// Vanilla `SilverfishMergeWithStoneGoal`: strolls, and now and then slips into a stone
/// block beside it.
struct MergeWithStoneGoal {
    stroll: WanderAroundGoal,
    selected_direction: Option<BlockDirection>,
}

impl MergeWithStoneGoal {
    const fn new() -> Self {
        Self {
            stroll: WanderAroundGoal::with_interval(1.0, 10),
            selected_direction: None,
        }
    }

    /// The block next to the silverfish's middle in `direction`.
    fn neighbour(mob: &dyn Mob, direction: BlockDirection) -> BlockPos {
        let pos = mob.get_entity().pos.load();
        BlockPos::floored(pos.x, pos.y + 0.5, pos.z).offset(direction.to_offset())
    }
}

impl Goal for MergeWithStoneGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if mob.get_mob_entity().get_target().is_some() || !mob.is_navigator_idle() {
            return false;
        }
        let world = mob.get_entity().world.load();
        let mut random = mob.get_random();
        if world.level_info.load().game_rules.mob_griefing
            && random.random_range(0..to_goal_ticks(10)) == 0
        {
            let direction = BlockDirection::all()[random.random_range(0..6)];
            self.selected_direction = Some(direction);
            if InfestedBlock::is_compatible_host_block(
                world.get_block(&Self::neighbour(mob, direction)),
            ) {
                return true;
            }
        }
        self.selected_direction = None;
        self.stroll.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.selected_direction.is_none() && self.stroll.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        let Some(direction) = self.selected_direction else {
            self.stroll.start(mob);
            return;
        };
        let world = mob.get_entity().world.load_full();
        let pos = Self::neighbour(mob, direction);
        let (block, state) = world.get_block_and_state(&pos);
        if let Some(infested) = InfestedBlock::infested_state_by_host(block, state.id) {
            world.set_block_state(&pos, infested, BlockFlags::NOTIFY_ALL);
            spawn_anim(mob);
            mob.get_entity().remove();
        }
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.stroll.stop(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.stroll.tick(mob);
    }

    fn should_run_every_tick(&self) -> bool {
        self.stroll.should_run_every_tick()
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use crate::entity::passive::chicken::ChickenEntity;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn the_call_spreads_outward_from_the_silverfish() {
        assert_eq!(outward(2).collect::<Vec<_>>(), [0, 1, -1, 2, -2]);
        assert_eq!(outward(WAKE_UP_RANGE_Y).count(), 11);
        assert_eq!(outward(WAKE_UP_RANGE_XZ).count(), 21);
    }

    #[tokio::test]
    async fn an_attacker_or_magic_makes_it_call_its_friends_a_second_later() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let at = Vector3::new(0.5, 64.0, 0.5);
        let silverfish =
            SilverfishEntity::new(Entity::new(world.clone(), at, &EntityType::SILVERFISH));
        let attacker = ChickenEntity::new(Entity::new(world.clone(), at, &EntityType::CHICKEN));
        let mut goal = WakeUpFriendsGoal::default();

        let calm = goal.can_start(&*silverfish);
        silverfish.on_damage_with_context(DamageType::FALL, None, None);
        let after_a_fall = goal.can_start(&*silverfish);
        silverfish.on_damage_with_context(DamageType::MAGIC, None, None);
        let after_magic = goal.can_start(&*silverfish);
        let countdown = goal.look_for_friends;
        goal.look_for_friends = 0;
        silverfish.on_damage_with_context(
            DamageType::MOB_ATTACK,
            Some(&*attacker),
            Some(&*attacker),
        );
        let after_an_attack = goal.can_start(&*silverfish);
        // A second hit while it is counting down does not start the count again.
        goal.look_for_friends = 3;
        silverfish.on_damage_with_context(DamageType::MAGIC, None, None);
        let still_counting = goal.can_start(&*silverfish) && goal.look_for_friends == 3;
        world.level.shutdown().await;

        assert!(!calm);
        assert!(!after_a_fall);
        assert!(after_magic);
        assert_eq!(countdown, 10);
        assert!(after_an_attack);
        assert!(still_counting);
        Ok(())
    }
}
