use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pumpkin_data::BlockState;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::sound::Sound;
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use crate::entity::ai::brain::memory::types;
use crate::entity::{
    Entity, EntityBase,
    mob::{
        Mob, MobEntity, MobMetadata,
        hoglin::{hurt_and_throw_target, throw_target},
        zoglin_ai,
    },
};
use crate::world::World;

pub struct ZoglinEntity {
    pub mob_entity: MobEntity,
    pub is_baby: AtomicBool,
}

impl ZoglinEntity {
    pub const XP_REWARD: u32 = 5;
    const BABY_ATTACK_DAMAGE: f64 = 0.5;

    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        {
            let mut attributes = mob_entity
                .living_entity
                .attributes
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(health) = attributes.get_mut(&Attributes::MAX_HEALTH.id) {
                health.base_value = 40.0;
                health.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(speed) = attributes.get_mut(&Attributes::MOVEMENT_SPEED.id) {
                speed.base_value = 0.3;
                speed.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(knockback_res) = attributes.get_mut(&Attributes::KNOCKBACK_RESISTANCE.id) {
                knockback_res.base_value = 0.6;
                knockback_res.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(attack_kb) = attributes.get_mut(&Attributes::ATTACK_KNOCKBACK.id) {
                attack_kb.base_value = 1.0;
                attack_kb.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(damage) = attributes.get_mut(&Attributes::ATTACK_DAMAGE.id) {
                damage.base_value = 6.0;
                damage.dirty.store(true, Ordering::Relaxed);
            }
        }
        mob_entity.living_entity.health.store(40.0);

        let zoglin = Self {
            mob_entity,
            is_baby: AtomicBool::new(false),
        };
        // No goals: vanilla drives a zoglin entirely from its brain.
        Arc::new(zoglin)
    }

    #[must_use]
    pub fn is_baby(&self) -> bool {
        self.is_baby.load(Ordering::Relaxed)
    }

    /// Vanilla `Zoglin.setBaby`; growing up keeps the lowered attack damage, as in vanilla.
    pub fn set_baby(&self, baby: bool) {
        self.mob_entity
            .set_baby_flag(&self.is_baby, tracked_data::zoglin::DATA_BABY_ID, baby);
        if baby {
            self.mob_entity
                .living_entity
                .set_attribute_base(&Attributes::ATTACK_DAMAGE, Self::BABY_ATTACK_DAMAGE);
        }
    }
}

impl Mob for ZoglinEntity {
    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityZoglinStep, 0.15, 1.0);
    }

    fn mob_metadata(&self) -> Option<MobMetadata> {
        self.is_baby().then(|| MobMetadata::new().baby(true))
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn make_brain(
        &self,
        packed: &crate::entity::ai::brain::memory::PackedMemories,
    ) -> crate::entity::ai::brain::Brain {
        zoglin_ai::ZOGLIN_PROVIDER.make_brain(self, packed)
    }

    fn after_brain_tick(&self, tick: &mut crate::entity::ai::brain::BrainTick<'_>) {
        zoglin_ai::update_activity(tick);
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        if !crate::entity::ai::brain::behavior::utils::is_alive(self) {
            // No AI while dying, but still drain the inbox
            self.mob_entity.apply_brain_inbox(self);
            return;
        }
        self.mob_entity.tick_brain(self);
    }

    /// The brain half of vanilla `Zoglin.hurtServer`: whoever is behind the damage.
    fn on_damage_with_context(
        &self,
        _damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let Some(attacker) = cause.or(source) else {
            return true;
        };
        let world = self.get_entity().world.load_full();
        let id = attacker.get_entity().entity_id;
        if let Some(attacker) = world
            .get_entity_by_id(id)
            .or_else(|| {
                world
                    .get_player_by_id(id)
                    .map(|player| player as Arc<dyn EntityBase>)
            })
            .filter(|attacker| attacker.get_living_entity().is_some())
        {
            self.mob_entity.post_to_brain(Box::new(move |tick| {
                zoglin_ai::was_hurt_by(tick, &attacker);
            }));
        }
        true
    }

    /// Vanilla `blockedByItem`: an adult still throws whoever blocked it.
    fn blocked_by_item(&self, defender: &dyn EntityBase) {
        if !self.is_baby() {
            throw_target(&self.mob_entity.living_entity, defender);
        }
    }

    /// Vanilla `getAmbientSound`: angry while it has someone to attack.
    fn get_ambient_sound(&self) -> Option<Sound> {
        let angry = self.mob_entity.with_brain(self, |brain| {
            brain.has_memory_value(types::ATTACK_TARGET.id())
        });
        Some(if angry {
            Sound::EntityZoglinAngry
        } else {
            Sound::EntityZoglinAmbient
        })
    }

    fn finalize_spawn(
        &self,
        _world: &Arc<World>,
        _reason: crate::entity::mob::spawn::EntitySpawnReason,
        group_data: Option<crate::entity::mob::spawn::SpawnGroupData>,
    ) -> Option<crate::entity::mob::spawn::SpawnGroupData> {
        if rand::random::<f32>() < 0.2 {
            self.set_baby(true);
        }
        self.mob_entity.finalize_spawn_base();
        group_data
    }

    fn spawn_as_baby(&self) -> bool {
        self.set_baby(true);
        true
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_bool("IsBaby", self.is_baby());
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.set_baby(nbt.get_bool("IsBaby").unwrap_or(false));
    }

    /// Vanilla `Zoglin.doHurtTarget`.
    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        if target.get_living_entity().is_none() {
            return false;
        }
        let entity = self.get_entity();
        entity.world.load().send_entity_status(
            entity,
            pumpkin_data::entity::EntityStatus::StartAttacking,
            pumpkin_protocol::bedrock::server::ActorEventID::None,
        );
        self.make_sound(pumpkin_data::sound::Sound::EntityZoglinAttack);
        hurt_and_throw_target(
            &self.mob_entity.living_entity,
            self,
            target,
            !self.is_baby(),
        )
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::environment_attribute::Activity;
    use pumpkin_util::math::vector3::Vector3;

    use super::*;
    use crate::entity::ai::test_support::world;
    use crate::entity::r#type::from_type;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn zoglin(world: &Arc<World>) -> Arc<ZoglinEntity> {
        let zoglin = ZoglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ZOGLIN,
        ));
        world.spawn_entity(zoglin.clone());
        zoglin
    }

    fn spawn(world: &Arc<World>, entity_type: &'static EntityType, x: f64) -> Arc<dyn EntityBase> {
        let entity = from_type(
            entity_type,
            Vector3::new(x, 64.0, 0.5),
            world,
            uuid::Uuid::new_v4(),
        );
        world.spawn_entity(entity.clone());
        entity
    }

    fn think(zoglin: &Arc<ZoglinEntity>, ticks: usize) {
        for _ in 0..ticks {
            zoglin.custom_server_ai_step(&**zoglin);
        }
    }

    fn attack_target(zoglin: &Arc<ZoglinEntity>) -> Option<i32> {
        zoglin.mob_entity.with_brain(&**zoglin, |brain| {
            brain
                .get(types::ATTACK_TARGET)
                .map(|entity| entity.get_entity().entity_id)
        })
    }

    fn activity(zoglin: &Arc<ZoglinEntity>) -> Option<Activity> {
        zoglin
            .mob_entity
            .with_brain(&**zoglin, |brain| brain.get_active_non_core_activity())
    }

    #[test]
    fn creepers_and_zoglins_are_never_prey() {
        let folder = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let world = world(&folder);
            let creeper = spawn(&world, &EntityType::CREEPER, 2.5);
            let other = spawn(&world, &EntityType::ZOGLIN, 3.5);
            let cow = spawn(&world, &EntityType::COW, 4.5);
            let verdict = (
                zoglin_ai::is_valid_prey(creeper.as_ref()),
                zoglin_ai::is_valid_prey(other.as_ref()),
                zoglin_ai::is_valid_prey(cow.as_ref()),
            );
            world.level.shutdown().await;
            assert_eq!(verdict, (false, false, true));
        });
    }

    #[tokio::test]
    async fn it_goes_for_the_nearest_living_thing_that_is_not_a_creeper() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let _creeper = spawn(&world, &EntityType::CREEPER, 2.5);
        let hunter = zoglin(&world);
        // The living-entity sensor runs once a second.
        think(&hunter, 40);
        let before = activity(&hunter);
        let cow = spawn(&world, &EntityType::COW, 5.5);
        think(&hunter, 40);
        let after = (activity(&hunter), attack_target(&hunter));
        world.level.shutdown().await;

        assert_eq!(before, Some(Activity::Idle));
        assert_eq!(
            after,
            (Some(Activity::Fight), Some(cow.get_entity().entity_id))
        );
        Ok(())
    }

    #[tokio::test]
    async fn it_turns_on_whoever_hurt_it() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let hunter = zoglin(&world);
        think(&hunter, 2);
        // Out of the sensor's sight when it was last run: only the hit points at it.
        let golem = spawn(&world, &EntityType::IRON_GOLEM, 3.5);
        hunter.on_damage_with_context(DamageType::MOB_ATTACK, None, Some(golem.as_ref()));
        think(&hunter, 1);
        let provoked = (activity(&hunter), attack_target(&hunter));
        world.level.shutdown().await;

        assert_eq!(
            provoked,
            (Some(Activity::Fight), Some(golem.get_entity().entity_id))
        );
        Ok(())
    }
}
