use std::sync::Arc;

use pumpkin_data::sound::Sound;

use crate::entity::{
    Entity, EntityBase,
    custom_sound::CustomSound,
    mob::{Mob, MobEntity, slime::SlimeEntity},
};

pub struct MagmaCubeEntity {
    pub slime: Arc<SlimeEntity>,
}

impl MagmaCubeEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        // The slime inside knows it is a magma cube from its entity type.
        Arc::new(Self {
            slime: SlimeEntity::new(entity),
        })
    }
}

impl CustomSound for MagmaCubeEntity {
    fn death_sound(&self) -> Option<Sound> {
        self.slime.death_sound()
    }
    fn hurt_sound(&self) -> Option<Sound> {
        self.slime.hurt_sound()
    }
}

impl Mob for MagmaCubeEntity {
    fn xp_reward(&self) -> u32 {
        self.slime.xp_reward()
    }

    fn get_mob_entity(&self) -> &MobEntity {
        self.slime.get_mob_entity()
    }

    fn mob_passenger_attachment_point(
        &self,
        passenger: &dyn crate::entity::EntityBase,
        index: usize,
    ) -> Option<pumpkin_util::math::vector3::Vector3<f64>> {
        self.slime.mob_passenger_attachment_point(passenger, index)
    }

    fn mob_metadata(&self) -> Option<crate::entity::mob::MobMetadata> {
        self.slime.mob_metadata()
    }

    fn mob_tick(&self, caller: &dyn EntityBase) {
        self.slime.mob_tick(caller);
    }

    fn post_tick(&self) {
        self.slime.post_tick();
    }

    fn mob_receives_player_touch(&self) -> bool {
        true
    }

    fn mob_player_collision(&self, player: &Arc<crate::entity::player::Player>) {
        self.slime.mob_player_collision(player);
    }

    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }

    fn mob_write_nbt(&self, nbt: &mut pumpkin_nbt::compound::NbtCompound) {
        self.slime.mob_write_nbt(nbt);
    }

    fn mob_read_nbt(&self, nbt: &pumpkin_nbt::compound::NbtCompound) {
        self.slime.mob_read_nbt(nbt);
    }

    fn on_jump_from_ground(&self) {
        self.slime.on_jump_from_ground();
    }

    fn jump_in_liquid(&self, in_lava: bool) -> bool {
        self.slime.jump_in_liquid(in_lava)
    }
}
