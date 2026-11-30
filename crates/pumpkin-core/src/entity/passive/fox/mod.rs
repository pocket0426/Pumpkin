mod goals;

use std::sync::{
    Arc, Weak,
    atomic::{AtomicI32, AtomicU8, Ordering},
};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::data_component_impl::food::ConsumableImpl;
use pumpkin_data::data_component_impl::{EquipmentSlot, FoodImpl};
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::world::WorldEvent;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;
use uuid::Uuid;

use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::goal::active_target::ActiveTargetGoal;
use crate::entity::ai::goal::avoid_entity::not_creative_or_spectator;
use crate::entity::ai::goal::climb_on_top_of_powder_snow::ClimbOnTopOfPowderSnowGoal;
use crate::entity::ai::goal::leap_at_target::LeapAtTargetGoal;
use crate::entity::ai::goal::stroll_through_village::StrollThroughVillageGoal;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::item::ItemEntity;
use crate::entity::mob::spawn::SpawnGroupData;
use crate::entity::passive::tamable::is_untamed;
use crate::entity::{
    Entity, EntityBase,
    ageable::{AgeableData, AgeableMob, BABY_START_AGE},
    ai::goal::{
        breed::BreedGoal, escape_danger::EscapeDangerGoal, follow_parent::FollowParentGoal,
        look_at_entity::LookAtEntityGoal, swim::SwimGoal, wander_around::WanderAroundGoal,
    },
    mob::{Mob, MobEntity},
    passive::animal::Animal,
    player::Player,
};
use crate::world::World;
use goals::{
    DefendTrustedTargetGoal, EatBerriesGoal, FaceplantGoal, FoxGoal, PerchAndSearchGoal,
    PounceGoal, SearchForItemsGoal, SeekShelterGoal, SleepGoal, StalkPreyGoal, melee_attack,
};

const FOX_FLEES: &[Flee] = &[
    Flee::new(4, TargetMatch::Type(&EntityType::PLAYER), 16.0, 1.6, 1.4)
        .when(is_not_defending)
        .matching(is_untrusted_player),
    Flee::new(4, TargetMatch::Type(&EntityType::WOLF), 8.0, 1.6, 1.4)
        .when(is_not_defending)
        .matching(is_untamed_wolf),
    Flee::new(4, TargetMatch::Type(&EntityType::POLAR_BEAR), 8.0, 1.6, 1.4).when(is_not_defending),
];

/// Vanilla `landTargetGoal`, `turtleEggTargetGoal` and `fishTargetGoal`.
const fn land_prey(priority: u8) -> Hunt {
    Hunt::new(
        priority,
        TargetMatch::AnyOf(&[&EntityType::CHICKEN, &EntityType::RABBIT]),
        false,
    )
}

const fn fish_prey(priority: u8) -> Hunt {
    Hunt::new(priority, TargetMatch::FISH, false).every(20)
}

/// Red foxes hunt on land first, snow foxes fish first.
const RED_FOX_HUNTS: &[Hunt] = &[land_prey(4), hunting::baby_turtles(4, false), fish_prey(6)];
const SNOW_FOX_HUNTS: &[Hunt] = &[fish_prey(4), land_prey(6), hunting::baby_turtles(6, false)];

/// Vanilla `MAX_CROUCH_AMOUNT`: a full crouch, ready to pounce.
const MAX_CROUCH_AMOUNT: f32 = 5.0;

fn as_fox(mob: &dyn Mob) -> Option<&FoxEntity> {
    mob.cast_any().downcast_ref::<FoxEntity>()
}

fn is_not_defending(mob: &dyn Mob) -> bool {
    as_fox(mob).is_some_and(|fox| !fox.is_defending())
}

/// Sneaking players and the ones the fox trusts are left alone.
fn is_untrusted_player(mob: &dyn Mob, candidate: &dyn EntityBase) -> bool {
    let entity = candidate.get_entity();
    not_creative_or_spectator(mob, candidate)
        && !entity.is_sneaking()
        && as_fox(mob).is_some_and(|fox| !fox.trusts(entity.entity_uuid))
}

fn is_untamed_wolf(_mob: &dyn Mob, candidate: &dyn EntityBase) -> bool {
    candidate.get_mob().is_some_and(is_untamed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum FoxVariant {
    #[default]
    Red = 0,
    Snow = 1,
}

impl FoxVariant {
    #[must_use]
    pub const fn from_id(id: i32) -> Self {
        match id {
            1 => Self::Snow,
            _ => Self::Red,
        }
    }

    #[must_use]
    pub const fn id(self) -> i32 {
        self as i32
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Snow => "snow",
        }
    }

    #[must_use]
    pub fn from_name(s: &str) -> Self {
        match s {
            "snow" | "minecraft:snow" => Self::Snow,
            _ => Self::Red,
        }
    }
}

/// Represents a Fox, a passive/neutral mob.
///
/// Wiki: <https://minecraft.wiki/w/Fox>
pub struct FoxEntity {
    pub mob_entity: MobEntity,
    pub ageable_data: AgeableData,
    pub variant: AtomicI32,
    pub flags: AtomicU8,
    /// Vanilla's two trust slots.
    pub trusted: AtomicCell<[Option<Uuid>; 2]>,
    /// Server-side crouch progress, the pounce waits for a full crouch.
    crouch_amount: AtomicCell<f32>,
    /// Vanilla `ticksSinceEaten`: a held snack is eaten after thirty seconds.
    ticks_since_eaten: AtomicI32,
}

impl FoxEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        mob_entity.set_can_pick_up_loot(true);
        // Vanilla `dropAllDeathLoot`: whatever is in the mouth always drops.
        mob_entity.set_guaranteed_drop(&EquipmentSlot::MAIN_HAND);
        let fox = Self {
            mob_entity,
            ageable_data: AgeableData::default(),
            variant: AtomicI32::new(FoxVariant::Red.id()),
            flags: AtomicU8::new(0),
            trusted: AtomicCell::new([None; 2]),
            crouch_amount: AtomicCell::new(0.0),
            ticks_since_eaten: AtomicI32::new(0),
        };
        let mob_arc = Arc::new(fox);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;
            let not_defending: fn(&Self) -> bool = |fox| !fox.is_defending();

            goal_selector.add_goal(
                0,
                Box::new(FoxGoal::new(SwimGoal::default()).on_start(Self::clear_states)),
            );
            goal_selector.add_goal(0, Box::new(ClimbOnTopOfPowderSnowGoal));
            goal_selector.add_goal(1, Box::new(FaceplantGoal::default()));
            goal_selector.add_goal(
                2,
                Box::new(FoxGoal::new(*EscapeDangerGoal::new(2.2)).start_if(not_defending)),
            );
            goal_selector.add_goal(
                3,
                Box::new(FoxGoal::new(*BreedGoal::new(1.0)).on_start(Self::clear_states)),
            );
            fleeing::apply(goal_selector, FOX_FLEES);
            goal_selector.add_goal(5, Box::new(StalkPreyGoal));
            goal_selector.add_goal(6, Box::new(PounceGoal));
            goal_selector.add_goal(6, Box::new(SeekShelterGoal::new(1.25)));
            goal_selector.add_goal(7, Box::new(melee_attack(1.2)));
            goal_selector.add_goal(7, Box::new(SleepGoal::new()));
            goal_selector.add_goal(
                8,
                Box::new(
                    FoxGoal::new(FollowParentGoal::new(1.25))
                        .gated(not_defending)
                        .on_start(Self::clear_states),
                ),
            );
            goal_selector.add_goal(
                9,
                Box::new(
                    FoxGoal::new(StrollThroughVillageGoal::new(200))
                        .gated(|fox| {
                            !fox.is_sleeping()
                                && !fox.is_sitting()
                                && !fox.is_defending()
                                && fox.mob_entity.get_target().is_none()
                        })
                        .on_start(Self::clear_states),
                ),
            );
            goal_selector.add_goal(10, Box::new(EatBerriesGoal::new(1.2, 12, 1)));
            goal_selector.add_goal(10, Box::new(LeapAtTargetGoal::new(0.4)));
            goal_selector.add_goal(11, Box::new(WanderAroundGoal::water_avoiding(1.0)));
            goal_selector.add_goal(11, Box::new(SearchForItemsGoal));
            goal_selector.add_goal(
                12,
                Box::new(
                    FoxGoal::new(*LookAtEntityGoal::with_default(
                        mob_weak,
                        &EntityType::PLAYER,
                        24.0,
                    ))
                    .gated(|fox| !fox.is_faceplanted() && !fox.is_interested()),
                ),
            );
            goal_selector.add_goal(13, Box::new(PerchAndSearchGoal::default()));

            mob_arc
                .mob_entity
                .target_selector
                .add_goal(3, Box::new(DefendTrustedTargetGoal::new()));
        };

        mob_arc
    }

    #[must_use]
    pub fn get_variant(&self) -> FoxVariant {
        FoxVariant::from_id(self.variant.load(Ordering::Relaxed))
    }

    pub fn set_variant(&self, variant: FoxVariant) {
        self.variant.store(variant.id(), Ordering::Relaxed);
        let entity = self.get_entity();
        entity.set_synced_data(
            pumpkin_data::tracked_data::fox::TYPE_ID,
            VarInt(variant.id()),
        );
    }

    fn get_flag(&self, flag: u8) -> bool {
        (self.flags.load(Ordering::Relaxed) & flag) != 0
    }

    fn set_flag(&self, flag: u8, value: bool) {
        let current = self.flags.load(Ordering::Relaxed);
        let new_flags = if value {
            current | flag
        } else {
            current & !flag
        };
        self.flags.store(new_flags, Ordering::Relaxed);
        let entity = self.get_entity();
        entity.set_synced_data(pumpkin_data::tracked_data::fox::FLAGS_ID, new_flags);
    }

    #[must_use]
    pub fn is_sitting(&self) -> bool {
        self.get_flag(1)
    }

    pub fn set_sitting(&self, val: bool) {
        self.set_flag(1, val);
    }

    #[must_use]
    pub fn is_crouching(&self) -> bool {
        self.get_flag(4)
    }

    pub fn set_crouching(&self, val: bool) {
        self.set_flag(4, val);
    }

    #[must_use]
    pub fn is_interested(&self) -> bool {
        self.get_flag(8)
    }

    pub fn set_interested(&self, val: bool) {
        self.set_flag(8, val);
    }

    #[must_use]
    pub fn is_pouncing(&self) -> bool {
        self.get_flag(16)
    }

    pub fn set_pouncing(&self, val: bool) {
        self.set_flag(16, val);
    }

    #[must_use]
    pub fn is_sleeping(&self) -> bool {
        self.get_flag(32)
    }

    pub fn set_sleeping(&self, val: bool) {
        self.set_flag(32, val);
    }

    #[must_use]
    pub fn is_faceplanted(&self) -> bool {
        self.get_flag(64)
    }

    pub fn set_faceplanted(&self, val: bool) {
        self.set_flag(64, val);
    }

    #[must_use]
    pub fn is_defending(&self) -> bool {
        self.get_flag(128)
    }

    pub fn set_defending(&self, val: bool) {
        self.set_flag(128, val);
    }

    /// With both slots taken the second is replaced.
    pub fn add_trusted(&self, uuid: Uuid) {
        let trusted = match self.trusted.load() {
            [Some(first), _] => [Some(first), Some(uuid)],
            [None, _] => [Some(uuid), None],
        };
        self.trusted.store(trusted);
    }

    #[must_use]
    pub fn trusts(&self, uuid: Uuid) -> bool {
        self.trusted.load().contains(&Some(uuid))
    }

    #[must_use]
    pub fn is_fully_crouched(&self) -> bool {
        self.crouch_amount.load() == MAX_CROUCH_AMOUNT
    }

    /// Vanilla `setTargetGoals`, run on spawn and load: the hunts in the variant's order.
    fn set_target_goals(&self) {
        let targets = &self.mob_entity.target_selector;
        targets.remove_goal::<ActiveTargetGoal>(self);
        let hunts = match self.get_variant() {
            FoxVariant::Red => RED_FOX_HUNTS,
            FoxVariant::Snow => SNOW_FOX_HUNTS,
        };
        hunting::apply(targets, &self.mob_entity, hunts);
    }

    /// Vanilla `Fox.tick` after the AI step.
    fn tick_states(&self) {
        let entity = self.get_entity();
        let world = entity.world.load();
        if !self.mob_entity.is_no_ai() {
            let in_water = entity.touching_water.load(Ordering::Relaxed);
            if self.is_sleeping()
                && (in_water || self.mob_entity.get_target().is_some() || is_thundering(&world))
            {
                self.set_sleeping(false);
            }
            if self.is_sitting() && (in_water || self.is_sleeping()) {
                self.set_sitting(false);
            }
            if self.is_faceplanted() && rand::random::<f32>() < 0.2 {
                let pos = entity.block_pos.load();
                let state = world.get_block_state_id(&pos);
                world.sync_world_event(
                    WorldEvent::ParticlesAndSoundDestroyBlock,
                    pos,
                    i32::from(state.as_u16()),
                );
            }
        }
        let crouch = if self.is_crouching() {
            (self.crouch_amount.load() + 0.2).min(MAX_CROUCH_AMOUNT)
        } else {
            0.0
        };
        self.crouch_amount.store(crouch);
    }

    /// Vanilla `canMove`.
    #[must_use]
    pub fn can_move(&self) -> bool {
        !self.is_sleeping() && !self.is_sitting() && !self.is_faceplanted()
    }

    #[must_use]
    pub fn main_hand_item(&self) -> ItemStack {
        self.mob_entity
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&EquipmentSlot::MAIN_HAND)
    }

    /// Vanilla `isConsumableFood`.
    fn is_consumable_food(stack: &ItemStack) -> bool {
        stack.get_data_component::<FoodImpl>().is_some()
            && stack.get_data_component::<ConsumableImpl>().is_some()
    }

    /// Vanilla `canEat`.
    fn can_eat(&self, stack: &ItemStack) -> bool {
        Self::is_consumable_food(stack)
            && self.mob_entity.get_target().is_none()
            && self.get_entity().on_ground.load(Ordering::Relaxed)
            && !self.is_sleeping()
    }

    /// Vanilla `aiStep`: chews on a held snack, then swallows it.
    fn tick_eating(&self) {
        let ticks = self.ticks_since_eaten.fetch_add(1, Ordering::Relaxed) + 1;
        let stack = self.main_hand_item();
        if !self.can_eat(&stack) {
            return;
        }
        if ticks > 600 {
            let left = self
                .mob_entity
                .living_entity
                .finish_using_item_as_mob(self, stack);
            self.mob_entity
                .set_item_slot(&EquipmentSlot::MAIN_HAND, left);
            self.ticks_since_eaten.store(0, Ordering::Relaxed);
        } else if ticks > 560 && rand::random::<f32>() < 0.1 {
            self.play_eating_sound();
            let entity = self.get_entity();
            entity.world.load().send_entity_status(
                entity,
                pumpkin_data::entity_status::EntityStatus::FoxEat,
                pumpkin_protocol::bedrock::server::ActorEventID::None,
            );
        }
    }

    /// Vanilla `spitOutItem`: tossed a block ahead, out of reach for two seconds.
    fn spit_out_item(&self, stack: ItemStack) {
        if stack.is_empty() {
            return;
        }
        let entity = self.get_entity();
        let (yaw, pitch) = (
            f64::from(entity.yaw.load()).to_radians(),
            f64::from(entity.pitch.load()).to_radians(),
        );
        let look = Vector3::new(-yaw.sin() * pitch.cos(), 0.0, yaw.cos() * pitch.cos());
        let world = entity.world.load_full();
        let item = ItemEntity::new(
            Entity::new(
                world.clone(),
                entity.pos.load() + Vector3::new(look.x, 1.0, look.z),
                &EntityType::ITEM,
            ),
            stack,
        );
        item.set_pickup_delay(40);
        item.set_thrower(entity.entity_uuid);
        entity.play_sound(Sound::EntityFoxSpit);
        world.spawn_entity(Arc::new(item));
    }

    /// Vanilla `Fox.setItemSlot` callers that fill the mouth: the item is the fox's to lose.
    pub fn hold(&self, stack: ItemStack) {
        self.mob_entity
            .set_item_slot_and_drop_when_killed(&EquipmentSlot::MAIN_HAND, stack);
    }

    pub fn clear_states(&self) {
        self.set_interested(false);
        self.set_crouching(false);
        self.set_sitting(false);
        self.set_sleeping(false);
        self.set_defending(false);
        self.set_faceplanted(false);
    }
}

impl AgeableMob for FoxEntity {
    fn get_ageable_data(&self) -> &AgeableData {
        &self.ageable_data
    }
}

impl Animal for FoxEntity {
    fn play_eating_sound(&self) {
        self.play_entity_sound(Sound::EntityFoxEat, 1.0, 1.0);
    }

    fn is_food(&self, item_stack: &ItemStack) -> bool {
        item_stack.item.has_tag(&tag::Item::MINECRAFT_FOX_FOOD)
    }

    /// Vanilla `Fox.getBreedOffspring`: the cub takes either parent's variant.
    /// No `finalizeSpawn`, so like vanilla its hunts wait for the next load.
    fn get_breed_offspring(&self, partner: &dyn EntityBase) -> Arc<dyn EntityBase> {
        let entity = self.get_entity();
        let baby = Self::new(Entity::new(
            entity.world.load_full(),
            entity.pos.load(),
            &EntityType::FOX,
        ));
        let partner_variant = partner
            .cast_any()
            .downcast_ref::<Self>()
            .map_or_else(|| self.get_variant(), Self::get_variant);
        baby.set_variant(if self.get_random().random::<bool>() {
            self.get_variant()
        } else {
            partner_variant
        });
        baby
    }
}

/// Vanilla `Level.isThundering`.
fn is_thundering(world: &World) -> bool {
    let weather = world
        .weather
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    weather.thunder_level * weather.rain_level > 0.9
}

impl Mob for FoxEntity {
    fn can_dispenser_equip_into_slot(
        &self,
        slot: &pumpkin_data::data_component_impl::EquipmentSlot,
    ) -> bool {
        *slot == pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND
            && self.mob_entity.can_pick_up_loot()
    }

    /// Vanilla `canHoldItem`: an empty mouth takes anything, a full one only trades up to food.
    fn can_hold_item(&self, stack: &ItemStack) -> bool {
        let held = self.main_hand_item();
        held.is_empty()
            || (self.ticks_since_eaten.load(Ordering::Relaxed) > 0
                && Self::is_consumable_food(stack)
                && !Self::is_consumable_food(&held))
    }

    /// Vanilla `pickUpItem`: keeps one, drops the rest of the stack and spits out the old item.
    fn pick_up_item(&self, item: &ItemEntity) {
        let stack = item
            .get_item_stack()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if !self.can_hold_item(&stack) {
            return;
        }
        let count = stack.item_count;
        let Some(mut taken) = self
            .mob_entity
            .living_entity
            .pick_up_from(item, count, |ground| ground.split(count))
        else {
            return;
        };
        if taken.item_count > 1 {
            self.get_entity()
                .spawn_at_location(taken.split(taken.item_count - 1));
        }
        self.spit_out_item(self.main_hand_item());
        self.hold(taken);
        self.ticks_since_eaten.store(0, Ordering::Relaxed);
    }

    /// Vanilla `populateDefaultEquipmentSlots`: one fox in five spawns carrying something.
    fn populate_default_equipment_slots(
        &self,
        _world: &Arc<World>,
        _difficulty: &crate::entity::mob::equipment::RegionalDifficulty,
    ) {
        if rand::random::<f32>() >= 0.2 {
            return;
        }
        let roll = rand::random::<f32>();
        let item = if roll < 0.05 {
            &Item::EMERALD
        } else if roll < 0.2 {
            &Item::EGG
        } else if roll < 0.4 {
            if rand::random::<bool>() {
                &Item::RABBIT_FOOT
            } else {
                &Item::RABBIT_HIDE
            }
        } else if roll < 0.6 {
            &Item::WHEAT
        } else if roll < 0.8 {
            &Item::LEATHER
        } else {
            &Item::FEATHER
        };
        self.mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, item));
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: crate::entity::mob::spawn::EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        let (variant, size) = if let Some(SpawnGroupData::Fox { variant, size }) = group_data {
            (variant, size)
        } else {
            let biome = world.get_biome(&self.get_entity().block_pos.load());
            let bare = biome
                .registry_id
                .strip_prefix("minecraft:")
                .unwrap_or(biome.registry_id);
            let snowy = tag::WorldgenBiome::MINECRAFT_SPAWNS_SNOW_FOXES
                .0
                .contains(&bare);
            (
                if snowy {
                    FoxVariant::Snow
                } else {
                    FoxVariant::Red
                },
                0,
            )
        };
        self.set_variant(variant);
        if size >= 2 {
            self.set_age(BABY_START_AGE);
        }
        self.set_target_goals();
        let difficulty = crate::entity::mob::equipment::RegionalDifficulty::at(
            world,
            self.get_entity().pos.load(),
        );
        self.populate_default_equipment_slots(world, &difficulty);
        self.mob_entity.finalize_spawn_base();
        Some(SpawnGroupData::Fox {
            variant,
            size: size + 1,
        })
    }

    fn mob_tick(&self, _caller: &dyn EntityBase) {
        if self.get_entity().is_alive() && !self.mob_entity.is_no_ai() {
            self.tick_eating();
        }
        // Vanilla `aiStep`: a sleeping fox neither jumps nor drifts.
        if self.is_sleeping() || !self.get_entity().is_alive() {
            let living = &self.mob_entity.living_entity;
            living.jumping.store(false, Ordering::Relaxed);
            let input = living.movement_input.load();
            living.movement_input.store(Vector3::new(0.0, input.y, 0.0));
        }
        // Vanilla `aiStep`: a lost target ends the stalk.
        if !self.mob_entity.is_no_ai()
            && (self.is_crouching() || self.is_interested())
            && self
                .mob_entity
                .get_target()
                .is_none_or(|target| !target.get_entity().is_alive())
        {
            self.set_crouching(false);
            self.set_interested(false);
        }
    }

    fn post_tick(&self) {
        self.tick_states();
        if self.is_defending() && rand::random::<f32>() < 0.05 {
            self.get_entity().play_sound(Sound::EntityFoxAggro);
        }
    }

    fn apply_mob_target(&self, target: Option<Arc<dyn EntityBase>>) {
        if target.is_none() && self.is_defending() {
            self.set_defending(false);
        }
        self.mob_entity.set_target(target);
    }

    fn look_resets_pitch(&self) -> bool {
        !self.is_pouncing()
            && !self.is_crouching()
            && !self.is_interested()
            && !self.is_faceplanted()
    }

    fn as_ageable(&self) -> Option<&dyn AgeableMob> {
        Some(self)
    }

    fn as_animal(&self) -> Option<&dyn Animal> {
        Some(self)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_string("Type", self.get_variant().as_str().to_string());
        nbt.put_bool("Sleeping", self.is_sleeping());
        nbt.put_bool("Sitting", self.is_sitting());
        nbt.put_bool("Crouching", self.is_crouching());
        let trusted = self.trusted.load().into_iter().flatten().map(NbtTag::uuid);
        nbt.put_list("Trusted", trusted.collect());
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        if let Some(variant_str) = nbt.get_string("Type") {
            self.set_variant(FoxVariant::from_name(variant_str));
        }
        if let Some(sleeping) = nbt.get_bool("Sleeping") {
            self.set_sleeping(sleeping);
        }
        if let Some(sitting) = nbt.get_bool("Sitting") {
            self.set_sitting(sitting);
        }
        if let Some(crouching) = nbt.get_bool("Crouching") {
            self.set_crouching(crouching);
        }
        self.trusted.store([None; 2]);
        for uuid in nbt
            .get_list("Trusted")
            .unwrap_or_default()
            .iter()
            .filter_map(NbtTag::extract_uuid)
        {
            self.add_trusted(uuid);
        }
        self.set_target_goals();
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn mob_set_variant_name(&self, name: &str) {
        self.set_variant(FoxVariant::from_name(name));
    }

    fn on_bred_by(&self, player: Uuid) {
        self.add_trusted(player);
    }

    fn mob_init_data_tracker(&self) {
        let entity = self.get_entity();
        let is_baby = entity.age.load(Ordering::Relaxed) < 0;
        if is_baby {
            entity.set_synced_data(pumpkin_data::tracked_data::fox::BABY_ID, true);
        }
        entity.set_synced_data(
            pumpkin_data::tracked_data::fox::TYPE_ID,
            VarInt(self.get_variant().id()),
        );
        entity.set_synced_data(
            pumpkin_data::tracked_data::fox::FLAGS_ID,
            self.flags.load(Ordering::Relaxed),
        );
    }

    fn mob_interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        self.animal_interact(player, item_stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const HOME: Vector3<f64> = Vector3::new(0.5, 64.0, 0.5);

    fn fox(world: &Arc<World>) -> Arc<FoxEntity> {
        let fox = FoxEntity::new(Entity::new(world.clone(), HOME, &EntityType::FOX));
        world.spawn_entity(fox.clone());
        fox
    }

    fn ground_item(world: &Arc<World>, stack: ItemStack) -> Arc<ItemEntity> {
        let item = Arc::new(ItemEntity::new(
            Entity::new(world.clone(), HOME, &EntityType::ITEM),
            stack,
        ));
        world.spawn_entity(item.clone());
        item
    }

    /// Item entities lying in the world, as (item, count, pickup delay, thrower).
    fn items_on_the_ground(world: &World) -> Vec<(&'static str, u8, u8, Option<Uuid>)> {
        let mut found: Vec<_> = world
            .entities
            .load()
            .iter()
            .filter(|entity| !entity.get_entity().is_removed())
            .filter_map(|entity| {
                let item = entity.get_item_entity()?;
                let stack = item
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                Some((
                    stack.item.registry_key,
                    stack.item_count,
                    item.get_pickup_delay(),
                    item.get_thrower(),
                ))
            })
            .collect();
        found.sort_unstable();
        found
    }

    #[tokio::test]
    async fn a_fox_spits_its_item_out_for_food_and_keeps_one_of_the_stack() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let fox = fox(&world);
        fox.hold(ItemStack::new(1, &Item::FEATHER));
        let berries = ItemStack::new(3, &Item::SWEET_BERRIES);

        // Vanilla `ticksSinceEaten > 0`: nothing is traded the tick an item was taken.
        let just_fed = fox.can_hold_item(&berries);
        fox.ticks_since_eaten.store(1, Ordering::Relaxed);
        let trades_up = fox.can_hold_item(&berries);
        let keeps_feather_over_egg = !fox.can_hold_item(&ItemStack::new(1, &Item::EGG));

        let item = ground_item(&world, berries);
        fox.pick_up_item(&item);
        let held = fox.main_hand_item();
        let keeps_food = !fox.can_hold_item(&ItemStack::new(1, &Item::CHICKEN));
        let ticks = fox.ticks_since_eaten.load(Ordering::Relaxed);
        let ground = items_on_the_ground(&world);
        let uuid = fox.get_entity().entity_uuid;
        world.level.shutdown().await;

        assert!(!just_fed);
        assert!(trades_up);
        assert!(keeps_feather_over_egg);
        assert_eq!(
            (held.item.registry_key, held.item_count),
            ("sweet_berries", 1)
        );
        assert!(keeps_food, "food is not traded for other food");
        assert_eq!(ticks, 0);
        assert_eq!(
            ground,
            vec![
                ("feather", 1, 40, Some(uuid)),
                ("sweet_berries", 2, ItemEntity::DEFAULT_PICKUP_DELAY, None),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_fox_swallows_held_food_after_thirty_seconds_on_the_ground() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let fox = fox(&world);
        fox.hold(ItemStack::new(1, &Item::SWEET_BERRIES));
        fox.get_entity().on_ground.store(true, Ordering::Relaxed);

        fox.ticks_since_eaten.store(599, Ordering::Relaxed);
        fox.tick_eating();
        let still_chewing = !fox.main_hand_item().is_empty();
        fox.set_sleeping(true);
        fox.tick_eating();
        let asleep_keeps_it = !fox.main_hand_item().is_empty();
        fox.set_sleeping(false);
        fox.tick_eating();
        let swallowed = fox.main_hand_item().is_empty();
        let ticks = fox.ticks_since_eaten.load(Ordering::Relaxed);

        fox.hold(ItemStack::new(1, &Item::FEATHER));
        fox.ticks_since_eaten.store(700, Ordering::Relaxed);
        fox.tick_eating();
        let feather_kept = !fox.main_hand_item().is_empty();
        world.level.shutdown().await;

        assert!(still_chewing, "600 ticks are not yet more than 600");
        assert!(asleep_keeps_it);
        assert!(swallowed);
        assert_eq!(ticks, 0);
        assert!(feather_kept, "only food is eaten");
        Ok(())
    }
}
