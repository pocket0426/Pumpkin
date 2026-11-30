use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use crate::entity::EntityBase;
use crate::entity::ai::behavior::fleeing::Flee;
use crate::entity::ai::goal::revenge::RevengeGoal;
use crate::entity::ai::goal::{Controls, Goal};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::ai::pathfinder::path::Path;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::mob::Mob;
use crate::entity::mob::patrol::{PatrolData, PatrollingMonster};
use pumpkin_data::attributes::Attributes;
use rustc_hash::FxHashMap;
use std::sync::Arc;

#[must_use]
pub fn is_raider(entity_type: &'static EntityType) -> bool {
    entity_type.has_tag(&tag::EntityType::MINECRAFT_RAIDERS)
}

/// Vanilla `HurtByTargetGoal(this, Raider.class).setAlertOthers()`.
#[must_use]
/// Vanilla `AbstractIllager.considersEntityAsAlly`: teammates, plus every
/// `illager_friends` type as long as neither side is on a team.
pub fn illager_considers_ally(illager: &dyn EntityBase, other: &dyn EntityBase) -> bool {
    if !other
        .get_entity()
        .entity_type
        .has_tag(&tag::EntityType::MINECRAFT_ILLAGER_FRIENDS)
    {
        return illager.is_on_same_team(other);
    }
    match (illager.get_team_name(), other.get_team_name()) {
        (None, None) => true,
        (Some(mine), Some(theirs)) => mine == theirs,
        _ => false,
    }
}

pub fn revenge_goal() -> Box<RevengeGoal> {
    Box::new(RevengeGoal::new(true).ignoring(is_raider).alerting_others())
}

/// Illagers keep 8 blocks from a creaking.
#[must_use]
pub const fn flee_creaking(priority: u8, walk_speed: f64, sprint_speed: f64) -> Flee {
    Flee::new(
        priority,
        TargetMatch::Type(&EntityType::CREAKING),
        8.0,
        walk_speed,
        sprint_speed,
    )
}

#[must_use]
pub fn create_ominous_banner() -> ItemStack {
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::{CustomNameImpl, DataComponentImpl};
    let mut stack = ItemStack::new(1, &Item::WHITE_BANNER);
    stack.patch.push((
        DataComponent::CustomName,
        Some(
            CustomNameImpl {
                name: TextComponent::translate("block.minecraft.ominous_banner", []),
            }
            .to_dyn(),
        ),
    ));
    stack
}

/// `ItemStack.matches(stack, Raid.getOminousBannerInstance())`, for the banner this fork
/// builds in `create_ominous_banner`: a white banner carrying the ominous banner's name.
#[must_use]
pub fn is_ominous_banner(stack: &ItemStack) -> bool {
    use pumpkin_data::data_component_impl::CustomNameImpl;
    stack.item.id == Item::WHITE_BANNER.id
        && stack
            .get_data_component::<CustomNameImpl>()
            .is_some_and(|custom| {
                custom.name == TextComponent::translate("block.minecraft.ominous_banner", [])
            })
}

/// The raid a raider belongs to, as far as banners go: whether it is over, and whether the
/// raider's wave still has a living leader.
struct BannerRaidState {
    over: bool,
    has_leader: bool,
}

fn banner_raid_state<M: Mob + ?Sized>(mob: &M) -> Option<BannerRaidState> {
    let raider = mob.as_raider()?;
    let raid_id = raider.get_raider_data().raid_id.load()?;
    let world = mob.get_entity().world.load();
    let (over, leader) = {
        let raids = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let raid = raids.get(raid_id).filter(|raid| raid.is_active())?;
        (
            raid.is_over(),
            raid.group_to_leader_map.get(&raider.get_wave()).copied(),
        )
    };
    // Vanilla drops a dead leader from the raid; here the entry stays, so look the mob up.
    let has_leader = leader
        .and_then(|uuid| world.get_entity_by_uuid(uuid))
        .is_some_and(|leader| leader.get_entity().is_alive());
    Some(BannerRaidState { over, has_leader })
}

fn head_item<M: Mob + ?Sized>(mob: &M) -> ItemStack {
    mob.get_mob_entity()
        .living_entity
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&EquipmentSlot::HEAD)
}

/// Vanilla `ObtainRaidLeaderBannerGoal.cannotPickUpBanner`.
fn cannot_pick_up_banner(mob: &dyn Mob) -> bool {
    let Some(raider) = mob.as_raider() else {
        return true;
    };
    if !raider.has_active_raid() || !raider.can_be_leader() {
        return true;
    }
    let Some(state) = banner_raid_state(mob) else {
        return true;
    };
    state.over || state.has_leader || is_ominous_banner(&head_item(mob))
}

/// The raider half of vanilla `Raider.pickUpItem`: in a raid whose wave has no leader, an
/// ominous banner goes on the head and makes the mob that leader. Returns whether it did.
pub fn pick_up_raid_banner<M: Mob + ?Sized>(
    mob: &M,
    item: &crate::entity::item::ItemEntity,
) -> bool {
    let Some(raider) = mob.as_raider() else {
        return false;
    };
    if !raider.has_active_raid() {
        return false;
    }
    let stack = item
        .get_item_stack()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if !is_ominous_banner(&stack) {
        return false;
    }
    let Some(state) = banner_raid_state(mob) else {
        return false;
    };
    if state.has_leader {
        return false;
    }

    let mob_entity = mob.get_mob_entity();
    let count = stack.item_count;
    let Some(banner) = mob_entity
        .living_entity
        .pick_up_from(item, count, |ground| ground.split(count))
    else {
        return true;
    };
    let worn = head_item(mob);
    let drop_chance = mob_entity.drop_chance(&EquipmentSlot::HEAD);
    if !worn.is_empty() && (rand::random::<f32>() - 0.1).max(0.0) < drop_chance {
        mob.get_entity().spawn_at_location(worn);
    }
    mob_entity.set_item_slot(&EquipmentSlot::HEAD, banner);

    let entity = mob.get_entity();
    if let Some(raid_id) = raider.get_raider_data().raid_id.load()
        && let Some(raid) = entity
            .world
            .load()
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(raid_id)
    {
        raid.group_to_leader_map
            .insert(raider.get_wave(), entity.entity_uuid);
    }
    raider.set_patrol_leader(true);
    true
}

pub struct RaiderData {
    pub patrol_data: PatrolData,
    pub wave: AtomicI32,
    pub can_join_raid: AtomicBool,
    pub ticks_outside_raid: AtomicI32,
    pub is_celebrating: AtomicBool,
    pub raid_id: AtomicCell<Option<i32>>,
}

impl Default for RaiderData {
    fn default() -> Self {
        Self {
            patrol_data: PatrolData::default(),
            wave: AtomicI32::new(0),
            can_join_raid: AtomicBool::new(false),
            ticks_outside_raid: AtomicI32::new(0),
            is_celebrating: AtomicBool::new(false),
            raid_id: AtomicCell::new(None),
        }
    }
}

pub trait Raider: PatrollingMonster {
    fn get_raider_data(&self) -> &RaiderData;

    fn can_join_raid(&self) -> bool {
        self.get_raider_data().can_join_raid.load(Ordering::Relaxed)
    }

    fn set_can_join_raid(&self, can_join: bool) {
        self.get_raider_data()
            .can_join_raid
            .store(can_join, Ordering::Relaxed);
    }

    fn get_wave(&self) -> i32 {
        self.get_raider_data().wave.load(Ordering::Relaxed)
    }

    fn set_wave(&self, wave: i32) {
        self.get_raider_data().wave.store(wave, Ordering::Relaxed);
    }

    fn is_celebrating(&self) -> bool {
        self.get_raider_data()
            .is_celebrating
            .load(Ordering::Relaxed)
    }

    fn set_celebrating(&self, celebrating: bool) {
        self.get_raider_data()
            .is_celebrating
            .store(celebrating, Ordering::Relaxed);
        let entity = &self.get_mob_entity().living_entity.entity;
        entity.set_synced_data(tracked_data::pillager::IS_CELEBRATING, celebrating);
    }

    fn has_active_raid(&self) -> bool {
        self.get_raider_data().raid_id.load().is_some()
    }

    fn is_captain(&self) -> bool {
        self.is_patrol_leader()
    }

    fn get_celebrate_sound(&self) -> Sound;

    fn apply_raid_buffs(&self, _wave: i32, _is_captain: bool) {}

    fn write_raider_nbt(&self, nbt: &mut NbtCompound) {
        self.write_patrol_nbt(nbt);
        let data = self.get_raider_data();
        nbt.put_int("Wave", data.wave.load(Ordering::Relaxed));
        nbt.put_bool("CanJoinRaid", data.can_join_raid.load(Ordering::Relaxed));
        if let Some(raid_id) = data.raid_id.load() {
            nbt.put_int("RaidId", raid_id);
        }
    }

    fn read_raider_nbt(&self, nbt: &NbtCompound) {
        self.read_patrol_nbt(nbt);
        let data = self.get_raider_data();
        if let Some(wave) = nbt.get_int("Wave") {
            data.wave.store(wave, Ordering::Relaxed);
        }
        if let Some(can_join) = nbt.get_bool("CanJoinRaid") {
            data.can_join_raid.store(can_join, Ordering::Relaxed);
        }
        if let Some(raid_id) = nbt.get_int("RaidId") {
            data.raid_id.store(Some(raid_id));
        }
    }
}

/// Goal for raiders holding ground during patrols when spotting distant targets, alerting nearby raiders.
pub struct HoldGroundAttackGoal {
    hostile_radius_sqr: f64,
}

impl HoldGroundAttackGoal {
    #[must_use]
    pub fn new(hostile_radius: f32) -> Self {
        Self {
            hostile_radius_sqr: f64::from(hostile_radius * hostile_radius),
        }
    }
}

impl Goal for HoldGroundAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        if raider.has_active_raid() || !raider.is_patrolling() {
            return false;
        }
        let target = mob.get_mob_entity().get_target().clone();
        target.is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let target = mob.get_mob_entity().get_target().clone();
        target.is_some()
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity().steered().navigator().stop();

        let target = mob.get_mob_entity().get_target().clone();
        if let Some(target) = target {
            let entity = mob.get_entity();
            let world = entity.world.load();
            let bb = entity.bounding_box.load().expand(8.0, 8.0, 8.0);
            let nearby = world.get_entities_at_box(&bb);

            for cand in nearby {
                if cand.get_entity().entity_id != entity.entity_id
                    && let Some(cand_mob) = cand.get_mob()
                    && cand_mob.as_raider().is_some()
                {
                    cand_mob.get_mob_entity().set_target(Some(target.clone()));
                }
            }
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let target = mob.get_mob_entity().get_target().clone();
        if let Some(target) = target {
            let mob_pos = mob.get_entity().pos.load();
            let target_pos = target.get_entity().pos.load();
            let dist_sq = mob_pos.squared_distance_to_vec(&target_pos);

            if dist_sq > self.hostile_radius_sqr {
                mob.get_mob_entity()
                    .look_control
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .look_at_entity_with_range(&target, 30.0, 30.0);
            }
        }
    }
}

/// How long a banner the mob found no way to is left alone, vanilla's 600 ticks.
const UNREACHABLE_BANNER_TICKS: i64 = 600;

/// Vanilla `Raider.ObtainRaidLeaderBannerGoal`: a raider whose wave lost its leader walks to
/// a dropped ominous banner and picks it up.
#[derive(Default)]
pub struct ObtainRaidLeaderBannerGoal {
    path_to_banner: Option<Path>,
    pursued_banner: Option<Arc<dyn EntityBase>>,
    /// Item entity id to the game time until which it is skipped.
    unreachable_banner_cache: FxHashMap<i32, i64>,
}

impl ObtainRaidLeaderBannerGoal {
    /// `Raider.ALLOWED_ITEMS`.
    fn is_wanted_banner(candidate: &dyn EntityBase) -> bool {
        candidate.get_item_entity().is_some_and(|item| {
            item.get_pickup_delay() == 0
                && candidate.get_entity().is_alive()
                && is_ominous_banner(
                    &item
                        .get_item_stack()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                )
        })
    }
}

impl Goal for ObtainRaidLeaderBannerGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if cannot_pick_up_banner(mob) {
            return false;
        }
        let mob_entity = mob.get_mob_entity();
        let entity = mob.get_entity();
        let world = entity.world.load();
        let now = world.get_world_age();
        let follow_range = mob_entity
            .living_entity
            .get_attribute_value(&Attributes::FOLLOW_RANGE);
        let search = entity
            .bounding_box
            .load()
            .expand(follow_range, 8.0, follow_range);

        let mut still_unreachable = FxHashMap::default();
        for candidate in world.get_entities_at_box(&search) {
            if !Self::is_wanted_banner(candidate.as_ref()) {
                continue;
            }
            let id = candidate.get_entity().entity_id;
            if let Some(&until) = self.unreachable_banner_cache.get(&id)
                && now < until
            {
                still_unreachable.insert(id, until);
                continue;
            }
            let steered = mob_entity.steered();
            let path = steered.navigator().create_path(
                &steered.mob_entity().living_entity,
                candidate.get_entity().pos.load(),
                1,
            );
            if let Some(path) = path.filter(Path::can_reach) {
                self.path_to_banner = Some(path);
                self.pursued_banner = Some(candidate);
                return true;
            }
            still_unreachable.insert(id, now + UNREACHABLE_BANNER_TICKS);
        }
        self.unreachable_banner_cache = still_unreachable;
        false
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        // Vanilla asks its path whether it is done; the path is the navigation's by then.
        self.pursued_banner
            .as_ref()
            .is_some_and(|banner| !banner.get_entity().is_removed())
            && !mob.is_navigator_idle()
            && !cannot_pick_up_banner(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        let steered = mob.get_mob_entity().steered();
        steered.navigator().move_to_path(
            self.path_to_banner.take(),
            1.15,
            &steered.mob_entity().living_entity,
        );
    }

    fn stop(&mut self, _mob: &dyn Mob) {
        self.path_to_banner = None;
        self.pursued_banner = None;
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(banner) = &self.pursued_banner else {
            return;
        };
        let offset = banner.get_entity().pos.load() - mob.get_entity().pos.load();
        if offset.length_squared() < 1.414 * 1.414
            && let Some(item) = banner.get_item_entity()
        {
            mob.pick_up_item(item);
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }
}

/// Goal for raiders celebrating victory.
pub struct RaiderCelebrationGoal;

impl Goal for RaiderCelebrationGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        let target = mob.get_mob_entity().get_target().clone();
        target.is_none() && raider.is_celebrating()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        let target = mob.get_mob_entity().get_target().clone();
        target.is_none() && raider.is_celebrating()
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(raider) = mob.as_raider() {
            raider.set_celebrating(true);
        }
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(raider) = mob.as_raider() {
            raider.set_celebrating(false);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(raider) = mob.as_raider() else {
            return;
        };
        let entity = mob.get_entity();
        let pos = entity.pos.load();
        let world = entity.world.load();

        let r: f32 = rand::random();
        if r < 0.02 && !entity.silent.load(Ordering::Relaxed) {
            world.play_sound(
                raider.get_celebrate_sound(),
                pumpkin_data::sound::SoundCategory::Hostile,
                &pos,
            );
        }
    }
}

/// Goal for moving through village homes during active raids.
pub struct RaiderMoveThroughVillageGoal {
    speed_modifier: f64,
}

impl RaiderMoveThroughVillageGoal {
    #[must_use]
    pub const fn new(speed_modifier: f64) -> Self {
        Self { speed_modifier }
    }
}

impl Goal for RaiderMoveThroughVillageGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        if !raider.has_active_raid() {
            return false;
        }
        let target = mob.get_mob_entity().get_target().clone();
        target.is_none()
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let entity = mob.get_entity();
        let pos = entity.pos.load();
        let steered = mob.get_mob_entity().steered();
        let mut nav = steered.navigator();

        if nav.is_idle() {
            let dx: f64 = (rand::random::<f64>() - 0.5) * 32.0;
            let dz: f64 = (rand::random::<f64>() - 0.5) * 32.0;
            let dest = Vector3::new(pos.x + dx, pos.y, pos.z + dz);
            nav.set_progress(NavigatorGoal {
                current_progress: pos,
                destination: dest,
                speed: self.speed_modifier,
            });
        }
    }
}

pub use crate::entity::ai::goal::pathfind_to_raid::PathfindToRaidGoal;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::test_support::world;
    use crate::entity::item::ItemEntity;
    use crate::entity::mob::pillager::PillagerEntity;
    use crate::world::raid::Raid;
    use pumpkin_util::Difficulty;
    use pumpkin_util::math::position::BlockPos;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn only_the_named_white_banner_is_ominous() {
        assert!(is_ominous_banner(&create_ominous_banner()));
        assert!(!is_ominous_banner(&ItemStack::new(1, &Item::WHITE_BANNER)));
        assert!(!is_ominous_banner(&ItemStack::new(1, &Item::EMERALD)));
    }

    #[tokio::test]
    async fn a_dropped_banner_only_matters_to_a_leaderless_raid_wave() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let at = Vector3::new(0.5, 64.0, 0.5);
        let pillager = PillagerEntity::new(Entity::new(world.clone(), at, &EntityType::PILLAGER));
        world.spawn_entity(pillager.clone());
        let drop = |stack: ItemStack| {
            let item = Arc::new(ItemEntity::new_with_velocity(
                Entity::new(world.clone(), at, &EntityType::ITEM),
                stack,
                Vector3::new(0.0, 0.0, 0.0),
                0,
            ));
            world.spawn_entity(item.clone());
            item
        };
        let mob: &dyn Mob = pillager.as_ref();
        let mut goal = ObtainRaidLeaderBannerGoal::default();

        // Outside a raid neither the goal nor the pickup rule cares about items on the ground.
        let emerald = drop(ItemStack::new(1, &Item::EMERALD));
        let banner = drop(create_ominous_banner());
        let goal_outside_raid = goal.can_start(mob);
        let taken_outside_raid = pick_up_raid_banner(mob, &banner);

        world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .raid_map
            .insert(7, Raid::new(7, BlockPos::new(0, 64, 0), Difficulty::Normal));
        pillager.raider_data.raid_id.store(Some(7));
        pillager.set_wave(1);
        let blocked_before = cannot_pick_up_banner(mob);
        let emerald_taken = pick_up_raid_banner(mob, &emerald);
        let banner_taken = pick_up_raid_banner(mob, &banner);
        let leader = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(7)
            .and_then(|raid| raid.group_to_leader_map.get(&1).copied());
        let wears_banner = is_ominous_banner(&head_item(mob));
        let blocked_after = cannot_pick_up_banner(mob);
        let second = drop(create_ominous_banner());
        let second_taken = pick_up_raid_banner(mob, &second);
        world.level.shutdown().await;

        assert!(!goal_outside_raid && !taken_outside_raid);
        assert!(!blocked_before);
        assert!(!emerald_taken && banner_taken);
        assert_eq!(leader, Some(pillager.get_entity().entity_uuid));
        assert!(wears_banner && pillager.is_patrol_leader());
        assert!(banner.get_entity().is_removed());
        assert!(blocked_after && !second_taken);
        Ok(())
    }
}
