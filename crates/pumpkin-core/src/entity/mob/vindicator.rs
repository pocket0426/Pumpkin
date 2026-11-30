use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::Sound;
use pumpkin_nbt::compound::NbtCompound;

use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::living::LivingEntity;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls, Goal, active_target::ActiveTargetGoal, break_door::BreakDoorGoal,
        look_at_entity::LookAtEntityGoal, melee_attack::MeleeAttackGoal, open_door::OpenDoorGoal,
        swim::SwimGoal, to_goal_ticks, wander_around::WanderAroundGoal,
    },
    mob::{
        Mob, MobEntity,
        patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster},
        raider::{
            self, HoldGroundAttackGoal, ObtainRaidLeaderBannerGoal, PathfindToRaidGoal, Raider,
            RaiderCelebrationGoal, RaiderData, RaiderMoveThroughVillageGoal,
        },
    },
};
use crate::world::World;

const VINDICATOR_FLEES: &[Flee] = &[raider::flee_creaking(1, 1.0, 1.2)];

const VINDICATOR_HUNTS: &[Hunt] = &[
    Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true),
    Hunt::new(3, TargetMatch::VILLAGER_LIKE, true),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), true),
];

/// The custom name that turns a vindicator on every living thing.
const JOHNNY: &str = "Johnny";

pub struct VindicatorEntity {
    pub mob_entity: MobEntity,
    pub raider_data: RaiderData,
    /// Vanilla `isJohnny`: set by the name or the `Johnny` tag, never cleared.
    johnny: AtomicBool,
    /// The name came from saved data whose `Johnny` tag said no. Vanilla reads the tag
    /// after the name, so `/summon` with only `CustomName:"Johnny"` is not a Johnny.
    loaded_name_overruled: AtomicBool,
}

impl VindicatorEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        let vindicator = Self {
            mob_entity,
            raider_data: RaiderData::default(),
            johnny: AtomicBool::new(false),
            loaded_name_overruled: AtomicBool::new(false),
        };
        let mob_arc = Arc::new(vindicator);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            // Registered in vanilla order: patrol, raider, then the vindicator's own.
            goal_selector.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
            goal_selector.add_goal(1, Box::new(ObtainRaidLeaderBannerGoal::default()));
            goal_selector.add_goal(3, Box::new(PathfindToRaidGoal::default()));
            goal_selector.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
            goal_selector.add_goal(5, Box::new(RaiderCelebrationGoal));
            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            fleeing::apply(goal_selector, VINDICATOR_FLEES);
            goal_selector.add_goal(2, Box::new(VindicatorBreakDoorGoal::new()));
            goal_selector.add_goal(3, Box::new(RaiderOpenDoorGoal::new()));
            goal_selector.add_goal(4, Box::new(HoldGroundAttackGoal::new(10.0)));
            goal_selector.add_goal(5, Box::new(MeleeAttackGoal::new(1.0, false)));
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
            hunting::apply(target_selector, &mob_arc.mob_entity, VINDICATOR_HUNTS);
            // Vanilla `VindicatorJohnnyAttackGoal`: every tick, sight and reach checked,
            // `LivingEntity::attackable` as the selector (only armor stands fail it).
            target_selector.add_goal(
                4,
                Box::new(ActiveTargetGoal::new(
                    &mob_arc.mob_entity,
                    TargetMatch::Any,
                    0,
                    true,
                    true,
                    Some(|target: &LivingEntity, _: &World| {
                        target.entity.entity_type != &EntityType::ARMOR_STAND
                    }),
                ))
                .gated_by(|mob| {
                    mob.cast_any()
                        .downcast_ref::<Self>()
                        .is_some_and(Self::is_johnny)
                }),
            );
        };

        mob_arc
    }

    fn is_named_johnny(&self) -> bool {
        self.mob_entity
            .living_entity
            .entity
            .custom_name
            .load()
            .as_ref()
            .as_ref()
            .is_some_and(|name| name.clone().get_text() == JOHNNY)
    }

    /// Vanilla sets the flag in `setCustomName`. Naming has no per-mob hook here, so the
    /// name is read on the goal's every-tick check and on save instead.
    pub fn is_johnny(&self) -> bool {
        if self.johnny.load(Ordering::Relaxed) {
            return true;
        }
        if !self.is_named_johnny() {
            self.loaded_name_overruled.store(false, Ordering::Relaxed);
            return false;
        }
        if self.loaded_name_overruled.load(Ordering::Relaxed) {
            return false;
        }
        self.johnny.store(true, Ordering::Relaxed);
        true
    }
}

impl Mob for VindicatorEntity {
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

    /// Vanilla lets the navigation plan through doors only inside a raid's radius.
    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        let entity = self.get_entity();
        let raided = entity
            .world
            .load()
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_raid_at(&entity.block_pos.load())
            .is_some();
        let mut navigator = self
            .mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if navigator.can_navigate_ground() {
            navigator.set_can_open_doors(raided);
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);
        if self.is_johnny() {
            nbt.put_bool("Johnny", true);
        }
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        let tagged = nbt.get_bool("Johnny").unwrap_or(false);
        self.loaded_name_overruled
            .store(!tagged && self.is_named_johnny(), Ordering::Relaxed);
        self.johnny.store(tagged, Ordering::Relaxed);
    }
}

fn in_active_raid(mob: &dyn Mob) -> bool {
    mob.as_raider().is_some_and(Raider::has_active_raid)
}

/// Vanilla `AbstractIllager.RaiderOpenDoorGoal`: doors are only opened during a raid.
struct RaiderOpenDoorGoal {
    inner: OpenDoorGoal,
}

impl RaiderOpenDoorGoal {
    const fn new() -> Self {
        Self {
            inner: OpenDoorGoal::new(false),
        }
    }
}

impl Goal for RaiderOpenDoorGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        self.inner.can_start(mob) && in_active_raid(mob)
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
}

/// Vanilla `Vindicator.VindicatorBreakDoorGoal`: on normal and hard, during a raid, and only
/// on one check in five.
struct VindicatorBreakDoorGoal {
    inner: BreakDoorGoal,
}

impl VindicatorBreakDoorGoal {
    fn new() -> Self {
        Self {
            inner: BreakDoorGoal::with_door_break_time(
                6,
                Arc::new(|difficulty| {
                    matches!(
                        difficulty,
                        pumpkin_util::Difficulty::Normal | pumpkin_util::Difficulty::Hard
                    )
                }),
            ),
        }
    }
}

impl Goal for VindicatorBreakDoorGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        use rand::RngExt;
        in_active_raid(mob)
            && mob.get_random().random_range(0..to_goal_ticks(10)) == 0
            && self.inner.can_start(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        in_active_raid(mob) && self.inner.should_continue(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.inner.start(mob);
        mob.get_mob_entity()
            .living_entity
            .no_action_time
            .store(0, Ordering::Relaxed);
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
        Controls::MOVE
    }
}

impl PatrollingMonster for VindicatorEntity {
    fn get_patrol_data(&self) -> &PatrolData {
        &self.raider_data.patrol_data
    }
}

impl Raider for VindicatorEntity {
    fn get_raider_data(&self) -> &RaiderData {
        &self.raider_data
    }

    fn get_celebrate_sound(&self) -> Sound {
        Sound::EntityVindicatorCelebrate
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_util::text::TextComponent;

    use super::*;
    use crate::entity::EntityBase;
    use crate::entity::ai::goal::goal_selector::GoalSelector;
    use crate::entity::ai::test_support::world;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn vindicator(world: &Arc<World>) -> Arc<VindicatorEntity> {
        VindicatorEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::VINDICATOR,
        ))
    }

    fn name(vindicator: &VindicatorEntity, name: &str) {
        vindicator
            .get_entity()
            .set_custom_name(TextComponent::text(name.to_string()));
    }

    fn saved_tag(vindicator: &VindicatorEntity) -> Option<bool> {
        let mut nbt = NbtCompound::new();
        vindicator.mob_write_nbt(&mut nbt);
        nbt.get_bool("Johnny")
    }

    #[tokio::test]
    async fn the_name_johnny_sticks_and_is_saved() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let plain = vindicator(&world);
        let named = vindicator(&world);
        name(&plain, "Jonny");
        name(&named, "Johnny");
        let before = (plain.is_johnny(), named.is_johnny());
        name(&named, "Bob");
        let after_rename = named.is_johnny();
        let tags = (saved_tag(&plain), saved_tag(&named));
        world.level.shutdown().await;

        assert_eq!(before, (false, true));
        assert!(after_rename);
        assert_eq!(tags, (None, Some(true)));
        Ok(())
    }

    #[tokio::test]
    async fn saved_tag_overrules_the_saved_name() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        // `/summon vindicator ~ ~ ~ {CustomName:"Johnny"}`: name first, then no tag.
        let summoned = vindicator(&world);
        name(&summoned, "Johnny");
        summoned.mob_read_nbt(&NbtCompound::new());
        let summoned_is = summoned.is_johnny();
        // Renamed by hand afterwards.
        name(&summoned, "Bob");
        let renamed_away = summoned.is_johnny();
        name(&summoned, "Johnny");
        let renamed_back = summoned.is_johnny();

        let tagged = vindicator(&world);
        let mut nbt = NbtCompound::new();
        nbt.put_bool("Johnny", true);
        tagged.mob_read_nbt(&nbt);
        let tagged_is = tagged.is_johnny();
        world.level.shutdown().await;

        assert!(!summoned_is);
        assert!(!renamed_away);
        assert!(renamed_back);
        assert!(tagged_is);
        Ok(())
    }

    #[tokio::test]
    async fn only_johnny_goes_for_a_cow_and_spares_illagers() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = crate::entity::r#type::from_type(
            &EntityType::COW,
            Vector3::new(3.5, 64.0, 0.5),
            &world,
            uuid::Uuid::new_v4(),
        );
        world.spawn_entity(cow.clone());
        // Closer than the cow, but a fellow illager.
        world.spawn_entity(crate::entity::r#type::from_type(
            &EntityType::PILLAGER,
            Vector3::new(1.5, 64.0, 0.5),
            &world,
            uuid::Uuid::new_v4(),
        ));
        let hunter = vindicator(&world);
        let targets = |hunter: &Arc<VindicatorEntity>| {
            for _ in 0..4 {
                GoalSelector::tick(&hunter.mob_entity.target_selector, &**hunter);
            }
            hunter
                .mob_entity
                .target
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .and_then(Weak::upgrade)
                .map(|target| target.get_entity().entity_id)
        };
        let plain_target = targets(&hunter);
        name(&hunter, "Johnny");
        let johnny_target = targets(&hunter);
        world.level.shutdown().await;

        assert_eq!(plain_target, None);
        assert_eq!(johnny_target, Some(cow.get_entity().entity_id));
        Ok(())
    }

    #[tokio::test]
    async fn a_mob_with_a_home_tracks_no_target_outside_of_it() -> TestResult {
        use crate::entity::ai::goal::track_target::TrackTargetGoal;
        use crate::entity::ai::target_predicate::TargetPredicate;
        use pumpkin_util::math::position::BlockPos;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = crate::entity::r#type::from_type(
            &EntityType::COW,
            Vector3::new(8.5, 64.0, 0.5),
            &world,
            uuid::Uuid::new_v4(),
        );
        world.spawn_entity(cow.clone());
        let hunter = vindicator(&world);
        let mut goal = TrackTargetGoal::with_default(false);
        let predicate = TargetPredicate::create_non_attackable().ignore_visibility();
        let mut tracks = || goal.can_track(&*hunter, Some(cow.as_ref()), &predicate);

        let free = tracks();
        hunter.mob_entity.set_home_to(BlockPos::new(0, 64, 0), 4);
        let tied_down = tracks();
        hunter.mob_entity.set_home_to(BlockPos::new(0, 64, 0), 12);
        let wider_home = tracks();
        world.level.shutdown().await;

        assert!(free);
        assert!(!tied_down);
        assert!(wider_home);
        Ok(())
    }

    #[tokio::test]
    async fn doors_are_only_its_business_during_a_raid() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let raider = vindicator(&world);
        let mob: &dyn Mob = raider.as_ref();

        let outside_a_raid = in_active_raid(mob);
        raider.raider_data.raid_id.store(Some(1));
        let in_a_raid = in_active_raid(mob);
        // No door in the way: the wrapped goals still decide the rest.
        let opens = RaiderOpenDoorGoal::new().can_start(mob);
        let breaks = (0..40).any(|_| VindicatorBreakDoorGoal::new().can_start(mob));
        world.level.shutdown().await;

        assert!(!outside_a_raid && in_a_raid);
        assert!(!opens && !breaks);
        Ok(())
    }
}
