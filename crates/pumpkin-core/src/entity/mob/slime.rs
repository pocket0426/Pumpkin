use pumpkin_data::tag::Taggable as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use pumpkin_data::attributes::Attributes;
use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::Sound;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::Difficulty;
use pumpkin_util::math::boundingbox::EntityDimensions;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::custom_sound::CustomSound;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::Goal,
    mob::{
        Mob, MobEntity,
        cube_mob::{
            CubeMob, CubeMobData, CubeMobFloatGoal, CubeMobKeepOnJumpingGoal, CubeMobMoveControl,
            CubeMobRandomDirectionGoal,
        },
        spawn::EntitySpawnReason,
    },
};
use crate::world::World;
use pumpkin_util::random::RandomImpl;
use rand::RngExt;

const PASSENGER_SINK_PER_SIZE: f64 = 0.015_625;

const SLIME_HUNTS: &[Hunt] = &[
    Hunt::new(1, TargetMatch::Type(&EntityType::PLAYER), true)
        .matching(hunting::within_four_blocks_height),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), true),
];

pub struct SlimeEntity {
    entity: Arc<MobEntity>,
    cube: CubeMobData,
    has_split: AtomicBool,
    /// Vanilla `MagmaCube`, which shares everything with `Slime` but its numbers and sounds.
    magma: bool,
}

impl SlimeEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let magma = entity.entity_type == &EntityType::MAGMA_CUBE;
        let mob_entity = MobEntity::new(entity);
        let slime = Self {
            entity: Arc::new(mob_entity),
            cube: CubeMobData::default(),
            has_split: AtomicBool::new(false),
            magma,
        };
        let mob_arc = Arc::new(slime);
        let weak = {
            let cube: Arc<dyn CubeMob> = mob_arc.clone();
            Arc::downgrade(&cube)
        };

        {
            let mut move_control = mob_arc
                .entity
                .move_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *move_control = Box::new(CubeMobMoveControl::new(weak.clone()));

            let goal_selector = &mob_arc.entity.goals_selector;
            let target_selector = &mob_arc.entity.target_selector;

            goal_selector.add_goal(1, Box::new(CubeMobFloatGoal::new(weak.clone())));
            goal_selector.add_goal(2, Box::new(SlimeAttackGoal::new(Arc::downgrade(&mob_arc))));
            goal_selector.add_goal(3, Box::new(CubeMobRandomDirectionGoal::new(weak.clone())));
            goal_selector.add_goal(5, Box::new(CubeMobKeepOnJumpingGoal::new(weak)));

            hunting::apply(target_selector, &mob_arc.entity, SLIME_HUNTS);
        };

        mob_arc.randomize_size();

        mob_arc
    }

    pub fn randomize_size(&self) {
        let mut size_scale = rand::random_range(0..3);
        if size_scale < 2 && rand::random_range(0.0..1.0) < 0.5 {
            size_scale += 1;
        }
        let size = 1 << size_scale;
        self.set_size(size, true);
    }

    pub fn set_size(&self, size: i32, update_health: bool) {
        let actual_size = size.clamp(1, 127);
        let entity = &self.entity.living_entity.entity;
        entity.data.store(actual_size, Ordering::Relaxed);

        // Update attributes
        {
            let mut attributes = self
                .entity
                .living_entity
                .attributes
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(health) = attributes.get_mut(&Attributes::MAX_HEALTH.id) {
                health.base_value = (actual_size * actual_size) as f64;
                health.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(speed) = attributes.get_mut(&Attributes::MOVEMENT_SPEED.id) {
                speed.base_value = (0.2 + 0.1 * actual_size as f32) as f64;
                speed.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(damage) = attributes.get_mut(&Attributes::ATTACK_DAMAGE.id) {
                damage.base_value = actual_size as f64;
                damage.dirty.store(true, Ordering::Relaxed);
            }
            if self.magma
                && let Some(armor) = attributes.get_mut(&Attributes::ARMOR.id)
            {
                armor.base_value = f64::from(actual_size * 3);
                armor.dirty.store(true, Ordering::Relaxed);
            }
        }

        if update_health {
            let max_health = self
                .entity
                .living_entity
                .get_attribute_value(&Attributes::MAX_HEALTH) as f32;
            self.entity.living_entity.health.store(max_health);
        }

        // Refresh dimensions
        let scaled_dimensions = EntityDimensions {
            width: entity.entity_type.dimension[0] * actual_size as f32,
            height: entity.entity_type.dimension[1] * actual_size as f32,
            eye_height: entity.entity_type.eye_height * actual_size as f32,
        };
        entity.set_default_dimensions(scaled_dimensions);

        entity.set_synced_data(pumpkin_data::tracked_data::slime::ID_SIZE, actual_size);
        if let Some(meta) = self.mob_metadata() {
            entity.send_bedrock_actor_data(&meta.to_bedrock_actor_data());
        }
    }

    /// Vanilla `AbstractCubeMob.dealDamage`: touching isn't enough, the player must be in
    /// melee range and in sight. Sight is checked fresh, not through the sensing cache, which
    /// `NoAI` cubes never clear.
    pub fn deal_damage(&self, player: &crate::entity::player::Player) {
        if self.entity.is_in_attack_range(player)
            && self.get_entity().has_line_of_sight(player.get_entity())
            && self.hurt_with_attack_damage(player)
        {
            self.on_attack(player);
        }
    }

    /// Vanilla `getAttackDamage`: the attribute, plus two for a magma cube.
    #[must_use]
    pub fn attack_damage(&self) -> f32 {
        let base = self
            .entity
            .living_entity
            .get_attribute_value(&Attributes::ATTACK_DAMAGE) as f32;
        if self.magma { base + 2.0 } else { base }
    }

    /// Vanilla `canDealDamage`: tiny slimes are harmless, tiny magma cubes are not.
    #[must_use]
    pub fn can_deal_damage(&self) -> bool {
        (self.magma || !self.is_tiny()) && !self.entity.is_no_ai()
    }

    #[must_use]
    pub const fn is_magma(&self) -> bool {
        self.magma
    }

    fn hurt_with_attack_damage(&self, target: &dyn EntityBase) -> bool {
        if self.entity.living_entity.dead.load(Ordering::Relaxed) {
            return false;
        }
        let hurt = target.damage_with_context(
            target,
            self.attack_damage(),
            pumpkin_data::damage::DamageType::MOB_ATTACK,
            None,
            Some(self),
            Some(self),
        );
        if hurt {
            let entity = self.get_entity();
            entity.world.load().play_sound_fine(
                Sound::EntitySlimeAttack,
                self.cube_sound_category(),
                &entity.pos.load(),
                1.0,
                (rand::random::<f32>() - rand::random::<f32>()).mul_add(0.2, 1.0),
            );
        }
        hurt
    }

    pub fn get_size(&self) -> i32 {
        CubeMob::get_size(self)
    }

    pub fn is_tiny(&self) -> bool {
        CubeMob::is_tiny(self)
    }

    pub fn check_slime_spawn_rules(
        entity_type: &'static EntityType,
        world: &World,
        pos: &BlockPos,
        reason: EntitySpawnReason,
    ) -> bool {
        if world.level_info.load().difficulty == Difficulty::Peaceful {
            return false;
        }
        if reason.is_spawner() {
            return MobEntity::check_mob_spawn_rules(entity_type, world, pos, reason);
        }

        // Swamps and the like: on the surface, by the moon and in the dark.
        if world
            .get_biome(pos)
            .has_tag(&pumpkin_data::tag::WorldgenBiome::MINECRAFT_ALLOWS_SURFACE_SLIME_SPAWNS)
            && Self::is_surface_spawn_height(pos.0.y)
        {
            let mut rng = rand::rng();
            if rng.random::<f32>() < world.surface_slime_spawn_chance(pos)
                && i32::from(world.get_max_local_raw_brightness(pos)) <= rng.random_range(0..8)
            {
                return MobEntity::check_mob_spawn_rules(entity_type, world, pos, reason);
            }
        }

        // Slime Chunk Spawning
        let chunk_pos = pos.chunk_position();
        let world_seed = world.level.seed.0;
        let slime_seed = pumpkin_util::random::seed_slime_chunk(
            chunk_pos.x,
            chunk_pos.y,
            world_seed,
            987_234_911,
        );
        let mut slime_rand = pumpkin_util::random::legacy_rand::LegacyRand::from_seed(slime_seed);

        let mut rng = rand::rng();
        if rng.random_range(0..10) == 0 && slime_rand.next_bounded_i32(10) == 0 && pos.0.y < 40 {
            return MobEntity::check_mob_spawn_rules(entity_type, world, pos, reason);
        }

        false
    }

    /// Vanilla surface slimes spawn strictly between y 50 and 70.
    const fn is_surface_spawn_height(y: i32) -> bool {
        y > 50 && y < 70
    }
}

impl CubeMob for SlimeEntity {
    fn cube_data(&self) -> &CubeMobData {
        &self.cube
    }

    fn get_jump_sound(&self) -> Sound {
        match (self.magma, self.is_tiny()) {
            (true, _) => Sound::EntityMagmaCubeJump,
            (false, true) => Sound::EntitySlimeJumpSmall,
            (false, false) => Sound::EntitySlimeJump,
        }
    }

    fn get_squish_sound(&self) -> Sound {
        match (self.magma, self.is_tiny()) {
            (true, true) => Sound::EntityMagmaCubeSquishSmall,
            (true, false) => Sound::EntityMagmaCubeSquish,
            (false, true) => Sound::EntitySlimeSquishSmall,
            (false, false) => Sound::EntitySlimeSquish,
        }
    }

    /// A magma cube waits four times as long between jumps.
    fn get_jump_delay(&self) -> i32 {
        let delay = rand::random_range(10..30);
        if self.magma { delay * 4 } else { delay }
    }
}

/// Vanilla `MagmaCube.jumpFromGround`: the usual jump plus a tenth of a block per size.
#[must_use]
pub fn magma_jump_velocity(jump_power: f64, size: i32) -> f64 {
    jump_power + f64::from(size as f32 * 0.1)
}

/// Vanilla `MagmaCube.jumpInLiquid` for lava.
#[must_use]
pub fn magma_lava_jump_velocity(size: i32) -> f64 {
    f64::from((size as f32).mul_add(0.05, 0.22))
}

impl CustomSound for SlimeEntity {
    fn death_sound(&self) -> Option<Sound> {
        Some(match (self.magma, self.is_tiny()) {
            (true, true) => Sound::EntityMagmaCubeDeathSmall,
            (true, false) => Sound::EntityMagmaCubeDeath,
            (false, true) => Sound::EntitySlimeDeathSmall,
            (false, false) => Sound::EntitySlimeDeath,
        })
    }
    fn hurt_sound(&self) -> Option<Sound> {
        Some(match (self.magma, self.is_tiny()) {
            (true, true) => Sound::EntityMagmaCubeHurtSmall,
            (true, false) => Sound::EntityMagmaCubeHurt,
            (false, true) => Sound::EntitySlimeHurtSmall,
            (false, false) => Sound::EntitySlimeHurt,
        })
    }
}

impl Mob for SlimeEntity {
    fn xp_reward(&self) -> u32 {
        u32::try_from(self.get_size()).unwrap_or(0)
    }

    fn as_custom_sound(&self) -> Option<&dyn crate::entity::custom_sound::CustomSound> {
        Some(self)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_int("Size", self.get_size() - 1);
        nbt.put_bool(
            "wasOnGround",
            self.cube.was_on_ground.load(Ordering::Relaxed),
        );
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.set_size(nbt.get_int("Size").unwrap_or(0) + 1, false);
        self.cube.was_on_ground.store(
            nbt.get_bool("wasOnGround").unwrap_or(false),
            Ordering::Relaxed,
        );
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.entity
    }

    fn mob_passenger_attachment_point(
        &self,
        _passenger: &dyn EntityBase,
        _index: usize,
    ) -> Option<Vector3<f64>> {
        let living = &self.entity.living_entity;
        let scale = living.get_attribute_value(&Attributes::SCALE);
        Some(Vector3::new(
            0.0,
            f64::from(living.entity.height())
                - PASSENGER_SINK_PER_SIZE * f64::from(self.get_size()) * scale,
            0.0,
        ))
    }

    fn mob_metadata(&self) -> Option<crate::entity::mob::MobMetadata> {
        Some(crate::entity::mob::MobMetadata::new().slime_size(self.get_size()))
    }

    fn mob_tick(&self, _caller: &dyn EntityBase) {
        crate::entity::mob::cube_mob::tick_cube_mob(self);
    }

    fn mob_receives_player_touch(&self) -> bool {
        true
    }

    fn mob_player_collision(&self, player: &Arc<crate::entity::player::Player>) {
        if self.can_deal_damage() {
            self.deal_damage(player);
        }
    }

    fn on_jump_from_ground(&self) {
        if !self.magma {
            return;
        }
        let entity = self.get_entity();
        let mut velocity = entity.velocity.load();
        velocity.y = magma_jump_velocity(
            self.entity.living_entity.get_jump_velocity(1.0),
            self.get_size(),
        );
        entity.velocity.store(velocity);
        entity.velocity_dirty.store(true, Ordering::SeqCst);
    }

    fn jump_in_liquid(&self, in_lava: bool) -> bool {
        if !self.magma || !in_lava {
            return false;
        }
        let entity = self.get_entity();
        let mut velocity = entity.velocity.load();
        velocity.y = magma_lava_jump_velocity(self.get_size());
        entity.velocity.store(velocity);
        entity.velocity_dirty.store(true, Ordering::SeqCst);
        true
    }

    fn post_tick(&self) {
        if self.entity.living_entity.dead.load(Ordering::Relaxed)
            && self.get_size() > 1
            && self
                .has_split
                .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            let size = self.get_size();
            let world = self.entity.living_entity.entity.world.load();
            let pos = self.entity.living_entity.entity.pos.load();
            let half_size = size / 2;
            let count = 2 + rand::random_range(0..3);

            let width = self
                .entity
                .living_entity
                .entity
                .entity_dimension
                .load()
                .width;
            let xz_offset = width / 4.0;

            for i in 0..count {
                let xd = ((i % 2) as f32 - 0.5) * xz_offset;
                let zd = ((i / 2) as f32 - 0.5) * xz_offset;

                let new_pos = pumpkin_util::math::vector3::Vector3::new(
                    pos.x + xd as f64,
                    pos.y + 0.5,
                    pos.z + zd as f64,
                );
                // Through the type table, so that a magma cube's pieces are magma cubes.
                let piece = crate::entity::r#type::from_type(
                    self.entity.living_entity.entity.entity_type,
                    new_pos,
                    &world,
                    uuid::Uuid::new_v4(),
                );
                if let Some(cube) = cube_of(piece.as_ref()) {
                    cube.set_size(half_size, true);
                }
                piece.get_entity().yaw.store(rand::random_range(0.0..360.0));
                world.spawn_entity_non_save(piece);
            }
        }
    }
}

/// The slime inside `entity`, whether it is one or a magma cube wrapping one.
#[must_use]
pub fn cube_of(entity: &dyn EntityBase) -> Option<&SlimeEntity> {
    let any = entity.cast_any();
    any.downcast_ref::<SlimeEntity>().or_else(|| {
        any.downcast_ref::<crate::entity::mob::magma_cube::MagmaCubeEntity>()
            .map(|cube| cube.slime.as_ref())
    })
}

pub struct SlimeAttackGoal {
    slime: Weak<SlimeEntity>,
    grow_tired_timer: i32,
}

impl SlimeAttackGoal {
    #[must_use]
    pub const fn new(slime: Weak<SlimeEntity>) -> Self {
        Self {
            slime,
            grow_tired_timer: 0,
        }
    }
}

/// Vanilla `Mob.lookAt` for the yaw alone: at most `max_turn` degrees towards the target.
#[must_use]
pub fn turn_towards(current_yaw: f32, from: Vector3<f64>, to: Vector3<f64>, max_turn: f32) -> f32 {
    let wanted = ((to.z - from.z).atan2(to.x - from.x).to_degrees() - 90.0) as f32;
    let turn = pumpkin_util::math::wrap_degrees(wanted - current_yaw).clamp(-max_turn, max_turn);
    current_yaw + turn
}

impl SlimeAttackGoal {
    fn attackable_target(mob: &dyn Mob) -> bool {
        mob.get_mob_entity()
            .get_target()
            .is_some_and(|target| mob.can_attack(target.as_ref()))
    }
}

impl Goal for SlimeAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        Self::attackable_target(mob)
    }

    fn start(&mut self, _mob: &dyn Mob) {
        // `reducedTickDelay(300)`, counted down once per check.
        self.grow_tired_timer = 150;
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        if !Self::attackable_target(mob) {
            return false;
        }
        self.grow_tired_timer -= 1;
        self.grow_tired_timer > 0
    }

    fn tick(&mut self, _mob: &dyn Mob) {
        let Some(slime) = self.slime.upgrade() else {
            return;
        };
        let entity = slime.get_entity();
        if let Some(target) = slime.entity.get_target() {
            entity.yaw.store(turn_towards(
                entity.yaw.load(),
                entity.pos.load(),
                target.get_entity().pos.load(),
                10.0,
            ));
        }
        let data = slime.cube_data();
        data.target_yaw.store(entity.yaw.load());
        data.is_aggressive
            .store(slime.can_deal_damage(), Ordering::Relaxed);
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> crate::entity::ai::goal::Controls {
        crate::entity::ai::goal::Controls::LOOK
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn surface_slimes_spawn_between_y_50_and_70_exclusive() {
        let allowed: Vec<i32> = (48..=72)
            .filter(|y| super::SlimeEntity::is_surface_spawn_height(*y))
            .collect();
        assert_eq!(allowed, (51..=69).collect::<Vec<_>>());
    }

    use super::*;
    use crate::entity::ai::test_support::world;

    #[tokio::test]
    async fn zero_speed_requests_are_consumed_as_movement_operations()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let slime = SlimeEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::SLIME,
        ));
        let living = &slime.entity.living_entity;
        living.entity.on_ground.store(true, Ordering::Relaxed);
        slime.cube.jump_delay.store(10, Ordering::Relaxed);
        slime.entity.set_speed(0.5);
        let (speed, delay, pending) = {
            let mut control = slime
                .entity
                .move_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            control.set_wanted_position(0.0, 64.0, 8.0, 0.0);
            control.tick(&*slime);
            (
                living.get_speed(),
                slime.cube.jump_delay.load(Ordering::Relaxed),
                control.has_wanted(),
            )
        };
        slime.entity.set_speed(0.5);
        let waiting_speed = {
            let mut control = slime
                .entity
                .move_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            control.tick(&*slime);
            living.get_speed()
        };
        world.level.shutdown().await;
        assert_eq!((speed, delay, pending), (0.0, 9, false));
        assert_eq!(waiting_speed, 0.5);
        assert_eq!(living.movement_input.load().z, 0.0);
        Ok(())
    }

    #[test]
    fn the_attack_turns_ten_degrees_a_tick_towards_the_target() {
        let origin = Vector3::new(0.0, 64.0, 0.0);
        let east = Vector3::new(5.0, 64.0, 0.0);
        let south = Vector3::new(0.0, 64.0, 5.0);
        // Yaw 0 looks south (+z) and yaw -90 looks east (+x).
        assert!(turn_towards(0.0, origin, south, 10.0).abs() < 1e-4);
        assert!((turn_towards(0.0, origin, east, 180.0) + 90.0).abs() < 1e-4);
        assert!((turn_towards(0.0, origin, east, 10.0) + 10.0).abs() < 1e-4);
        assert!((turn_towards(170.0, origin, east, 10.0) - 180.0).abs() < 1e-4);
    }

    #[test]
    fn magma_cubes_jump_higher_with_size() {
        assert!((magma_jump_velocity(0.42, 1) - 0.52).abs() < 1e-6);
        assert!((magma_jump_velocity(0.42, 4) - 0.82).abs() < 1e-6);
        assert!((magma_lava_jump_velocity(2) - 0.32).abs() < 1e-6);
    }

    #[tokio::test]
    async fn a_magma_cube_differs_from_a_slime_in_its_numbers()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::mob::magma_cube::MagmaCubeEntity;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let at = Vector3::new(0.5, 64.0, 0.5);
        let slime = SlimeEntity::new(Entity::new(world.clone(), at, &EntityType::SLIME));
        let magma = MagmaCubeEntity::new(Entity::new(world.clone(), at, &EntityType::MAGMA_CUBE));
        let armor = |cube: &SlimeEntity| {
            cube.entity
                .living_entity
                .get_attribute_value(&Attributes::ARMOR)
        };

        slime.set_size(1, true);
        magma.slime.set_size(1, true);
        let tiny = (slime.can_deal_damage(), magma.slime.can_deal_damage());
        slime.set_size(2, true);
        magma.slime.set_size(2, true);
        let damage = (slime.attack_damage(), magma.slime.attack_damage());
        let armors = (armor(&slime), armor(&magma.slime));
        let delays_ok = (0..50).all(|_| {
            (10..30).contains(&slime.get_jump_delay())
                && (40..120).contains(&magma.slime.get_jump_delay())
        });
        let sounds = (slime.get_jump_sound(), magma.slime.get_jump_sound());

        // A dying magma cube splits into magma cubes that keep their armour.
        world.spawn_entity(magma.clone());
        magma
            .slime
            .entity
            .living_entity
            .dead
            .store(true, Ordering::Relaxed);
        magma.slime.post_tick();
        let pieces: Vec<(bool, i32, f64)> = world
            .entities
            .load()
            .iter()
            .filter(|entity| entity.get_entity().entity_id != magma.get_entity().entity_id)
            .filter_map(|entity| cube_of(entity.as_ref()))
            .map(|cube| (cube.is_magma(), cube.get_size(), armor(cube)))
            .collect();
        world.level.shutdown().await;

        assert_eq!(tiny, (false, true));
        assert_eq!(damage, (2.0, 4.0));
        assert_eq!(armors, (0.0, 6.0));
        assert!(delays_ok);
        assert_eq!(sounds, (Sound::EntitySlimeJump, Sound::EntityMagmaCubeJump));
        assert!((2..=4).contains(&pieces.len()));
        assert!(pieces.iter().all(|piece| *piece == (true, 1, 3.0)));
        Ok(())
    }
}
