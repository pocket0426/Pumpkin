use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_protocol::java::client::play::{CGameEvent, GameEvent};
use pumpkin_util::GameMode;

use crate::entity::mob::guardian::{
    GuardianData, initialize_guardian_movement, register_guardian_goals,
};
use crate::entity::{
    Entity, EntityBase,
    mob::{Mob, MobEntity},
};

const EFFECT_INTERVAL: i32 = 1200;
const EFFECT_RADIUS: f64 = 50.0;
const EFFECT_DURATION: i32 = 6000;
const EFFECT_AMPLIFIER: u8 = 2;
/// Blocks an elder guardian strays from where it first ticked.
const HOME_RADIUS: i32 = 16;

/// Vanilla `MobEffectUtil.addEffectToPlayersAround`: a player is cursed again only when the
/// effect they have is weaker or about to run out. `existing` is (amplifier, ticks left).
#[must_use]
pub const fn needs_curse(existing: Option<(u8, i32)>) -> bool {
    match existing {
        None => true,
        Some((amplifier, remaining)) => amplifier < EFFECT_AMPLIFIER || remaining < EFFECT_INTERVAL,
    }
}

pub struct ElderGuardianEntity {
    pub mob_entity: MobEntity,
    data: GuardianData,
}

impl ElderGuardianEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let mut mob_entity = MobEntity::new(entity);
        initialize_guardian_movement(&mut mob_entity);
        let mob_arc = Arc::new(Self {
            mob_entity,
            data: GuardianData::new(true),
        });
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };
        register_guardian_goals(&mob_arc.mob_entity, &mob_weak);
        mob_arc
    }

    /// Mining Fatigue III for survival players within fifty blocks, with the apparition.
    fn curse_players(&self) {
        let entity = self.get_entity();
        let world = entity.world.load();
        let volume = if entity.is_silent() { 0.0 } else { 1.0 };
        let packet = CGameEvent::new(GameEvent::PlayElderGuardianMobAppearance, volume);
        for player in world.get_nearby_players(entity.pos.load(), EFFECT_RADIUS) {
            if !matches!(
                player.gamemode.load(),
                GameMode::Survival | GameMode::Adventure
            ) || (self as &dyn EntityBase).is_allied_to(player.as_ref())
            {
                continue;
            }
            let existing = player
                .living_entity
                .get_effect(&StatusEffect::MINING_FATIGUE)
                .map(|effect| (effect.amplifier, effect.duration));
            if !needs_curse(existing) {
                continue;
            }
            player.add_effect_with_source(
                Effect {
                    effect_type: &StatusEffect::MINING_FATIGUE,
                    duration: EFFECT_DURATION,
                    amplifier: EFFECT_AMPLIFIER,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                },
                self,
            );
            player.try_send_client_packet(&packet);
        }
    }
}

impl Mob for ElderGuardianEntity {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        let entity = &self.mob_entity.living_entity.entity;
        if !entity.is_alive() {
            return;
        }
        if (entity.tick_count.load(Ordering::Relaxed) + entity.entity_id) % EFFECT_INTERVAL == 0 {
            self.curse_players();
        }
        if !self.mob_entity.has_position_target() {
            self.mob_entity
                .set_home_to(entity.block_pos.load(), HOME_RADIUS);
        }
    }

    crate::guardian_mob_hooks!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_curse_skips_players_who_already_carry_it_for_long_enough() {
        assert!(needs_curse(None));
        assert!(needs_curse(Some((1, 6000))), "a weaker effect is replaced");
        assert!(needs_curse(Some((2, 1199))), "one about to end is renewed");
        assert!(!needs_curse(Some((2, 1200))));
        assert!(!needs_curse(Some((3, 5000))), "a stronger one stays");
    }
}
