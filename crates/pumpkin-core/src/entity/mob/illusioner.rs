use std::sync::{Arc, Weak};

use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::Difficulty;

use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        bow_attack::BowAttackGoal, look_at_entity::LookAtEntityGoal, swim::SwimGoal,
        wander_around::WanderAroundGoal,
    },
    mob::{
        Mob, MobEntity,
        equipment::RegionalDifficulty,
        patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster},
        raider::{
            self, ObtainRaidLeaderBannerGoal, PathfindToRaidGoal, Raider, RaiderCelebrationGoal,
            RaiderData, RaiderMoveThroughVillageGoal,
        },
        spawn::{EntitySpawnReason, SpawnGroupData},
        spellcaster::{
            CastingSpellGoal, IllagerSpell, Spell, SpellcasterData, UseSpellGoal, has_living_target,
        },
    },
};
use crate::world::World;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::potion::Effect;

const ILLUSIONER_FLEES: &[Flee] = &[raider::flee_creaking(3, 1.0, 1.2)];

const ILLUSIONER_HUNTS: &[Hunt] = &[
    Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true).forget_unseen_after(300),
    Hunt::new(3, TargetMatch::VILLAGER_LIKE, false).forget_unseen_after(300),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), false).forget_unseen_after(300),
];

/// Ticks of invisibility from the mirror spell and of blindness from the other one.
const MIRROR_DURATION: i32 = 1200;
const BLINDNESS_DURATION: i32 = 400;

pub struct IllusionerEntity {
    pub mob_entity: MobEntity,
    pub raider_data: RaiderData,
    spellcaster: SpellcasterData,
}

impl IllusionerEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        let illusioner = Self {
            mob_entity,
            raider_data: RaiderData::default(),
            spellcaster: SpellcasterData::new(Sound::EntityIllusionerCastSpell),
        };
        let mob_arc = Arc::new(illusioner);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            // Registered in vanilla order: patrol, raider, then the illusioner's own.
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            goal_selector.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
            goal_selector.add_goal(1, Box::new(ObtainRaidLeaderBannerGoal::default()));
            goal_selector.add_goal(3, Box::new(PathfindToRaidGoal::default()));
            goal_selector.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
            goal_selector.add_goal(5, Box::new(RaiderCelebrationGoal));
            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(1, Box::new(CastingSpellGoal::new()));
            fleeing::apply(goal_selector, ILLUSIONER_FLEES);
            goal_selector.add_goal(4, Box::new(UseSpellGoal::new(MirrorSpell)));
            goal_selector.add_goal(
                5,
                Box::new(UseSpellGoal::new(BlindnessSpell {
                    last_target_id: None,
                })),
            );
            goal_selector.add_goal(6, Box::new(BowAttackGoal::new(0.5, 20, 15.0)));
            goal_selector.add_goal(8, Box::new(WanderAroundGoal::new(0.6)));
            goal_selector.add_goal(
                9,
                Box::new(LookAtEntityGoal::new(
                    mob_weak.clone(),
                    &EntityType::PLAYER,
                    3.0,
                    1.0,
                    false,
                )),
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
            target_selector.add_goal(1, raider::revenge_goal());
            hunting::apply(target_selector, &mob_arc.mob_entity, ILLUSIONER_HUNTS);
        };

        mob_arc
    }
}

impl Mob for IllusionerEntity {
    fn mob_considers_entity_as_ally(
        &self,
        other: &dyn crate::entity::EntityBase,
        _brain: Option<&crate::entity::ai::brain::BrainState>,
    ) -> Option<bool> {
        Some(raider::illager_considers_ally(self, other))
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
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

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.spellcaster.tick_down();
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        self.mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::BOW));
        self.default_finalize_spawn(world, group_data)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);
        self.spellcaster.write_nbt(nbt);
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        self.spellcaster.read_nbt(nbt);
    }
}

impl PatrollingMonster for IllusionerEntity {
    fn get_patrol_data(&self) -> &PatrolData {
        &self.raider_data.patrol_data
    }
}

impl Raider for IllusionerEntity {
    fn get_raider_data(&self) -> &RaiderData {
        &self.raider_data
    }

    fn get_celebrate_sound(&self) -> Sound {
        Sound::EntityIllusionerAmbient
    }
}

const fn spell_effect(effect_type: &'static StatusEffect, duration: i32) -> Effect {
    Effect {
        effect_type,
        duration,
        amplifier: 0,
        ambient: false,
        show_particles: true,
        show_icon: true,
        blend: false,
    }
}

/// `IllusionerMirrorSpellGoal`: turns invisible, which is what makes the client draw the copies.
struct MirrorSpell;

impl Spell for MirrorSpell {
    fn can_use(&mut self, mob: &dyn Mob, ready: bool) -> bool {
        ready
            && has_living_target(mob)
            && !mob
                .get_mob_entity()
                .living_entity
                .has_effect(&StatusEffect::INVISIBILITY)
    }

    fn perform(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity()
            .living_entity
            .add_effect(spell_effect(&StatusEffect::INVISIBILITY, MIRROR_DURATION));
    }

    fn casting_time(&self) -> i32 {
        20
    }

    fn casting_interval(&self) -> i32 {
        340
    }

    fn prepare_sound(&self) -> Sound {
        Sound::EntityIllusionerPrepareMirror
    }

    fn spell(&self) -> IllagerSpell {
        IllagerSpell::Disappear
    }
}

/// `IllusionerBlindnessSpellGoal`: once per target, and only where the local difficulty is
/// above 2.
struct BlindnessSpell {
    last_target_id: Option<i32>,
}

impl Spell for BlindnessSpell {
    fn can_use(&mut self, mob: &dyn Mob, ready: bool) -> bool {
        if !ready || !has_living_target(mob) {
            return false;
        }
        let Some(target) = mob.get_mob_entity().get_target() else {
            return false;
        };
        if self.last_target_id == Some(target.get_entity().entity_id) {
            return false;
        }
        let entity = mob.get_entity();
        let world = entity.world.load_full();
        is_harder_than_normal(
            RegionalDifficulty::at(&world, entity.pos.load()).effective_difficulty,
        )
    }

    fn on_start(&mut self, mob: &dyn Mob) {
        if let Some(target) = mob.get_mob_entity().get_target() {
            self.last_target_id = Some(target.get_entity().entity_id);
        }
    }

    fn perform(&mut self, mob: &dyn Mob) {
        let Some(target) = mob.get_mob_entity().get_target() else {
            return;
        };
        if let Some(living) = target.get_living_entity() {
            living.add_effect_with_source(
                spell_effect(&StatusEffect::BLINDNESS, BLINDNESS_DURATION),
                Some(mob),
            );
        }
    }

    fn casting_time(&self) -> i32 {
        20
    }

    fn casting_interval(&self) -> i32 {
        180
    }

    fn prepare_sound(&self) -> Sound {
        Sound::EntityIllusionerPrepareBlindness
    }

    fn spell(&self) -> IllagerSpell {
        IllagerSpell::Blindness
    }
}

/// `DifficultyInstance.isHarderThan(Difficulty.NORMAL.ordinal())`.
fn is_harder_than_normal(effective_difficulty: f32) -> bool {
    effective_difficulty > f32::from(Difficulty::Normal as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::goal::Goal;
    use crate::entity::ai::test_support::world;
    use crate::entity::passive::chicken::ChickenEntity;
    use pumpkin_util::math::vector3::Vector3;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn blindness_needs_a_local_difficulty_above_two() {
        assert!(!is_harder_than_normal(2.0));
        assert!(is_harder_than_normal(2.01));
    }

    #[tokio::test]
    async fn the_mirror_spell_lands_after_twenty_ticks_and_not_while_invisible() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let illusioner = IllusionerEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ILLUSIONER,
        ));
        let chicken = ChickenEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4.5, 64.0, 0.5),
            &EntityType::CHICKEN,
        ));
        world.spawn_entity(illusioner.clone());
        world.spawn_entity(chicken.clone());
        let mob: &dyn Mob = illusioner.as_ref();
        let living = &illusioner.mob_entity.living_entity;

        let mut goal = UseSpellGoal::new(MirrorSpell);
        let without_target = goal.can_start(mob);
        illusioner.mob_entity.set_target(Some(chicken.clone()));
        let with_target = goal.can_start(mob);
        goal.start(mob);
        let casting = illusioner.spellcaster.is_casting();
        let spell = illusioner.spellcaster.current_spell();
        // Goals tick every other tick, so the 20 tick warm-up is ten goal ticks.
        let mut landed_on = None;
        for goal_tick in 1..=10 {
            assert!(goal.should_continue(mob));
            goal.tick(mob);
            if landed_on.is_none() && living.has_effect(&StatusEffect::INVISIBILITY) {
                landed_on = Some(goal_tick);
            }
        }
        let done = !goal.should_continue(mob);
        for _ in 0..20 {
            illusioner.spellcaster.tick_down();
        }
        let again_while_invisible = goal.can_start(mob);

        world.level.shutdown().await;
        assert!(!without_target && with_target);
        assert!(casting && spell == IllagerSpell::Disappear);
        assert_eq!(landed_on, Some(10));
        assert!(done);
        assert!(!again_while_invisible);
        Ok(())
    }
}
