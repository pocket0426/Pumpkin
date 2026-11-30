use std::sync::Arc;

use pumpkin_core::{
    entity::{
        Entity, EntityBase,
        mob::{Mob, elder_guardian::ElderGuardianEntity},
    },
    server::Server,
    world::BlockFlags,
};
use pumpkin_data::{Block, dimension::Dimension, effect::StatusEffect, entity::EntityType};
use pumpkin_util::{GameMode, math::vector3::Vector3};

/// An elder guardian puts its beam on a survival player in sight and hurts when the beam
/// has charged. An elder is used because it holds the beam at any distance, so its flopping
/// about on dry land cannot end the attack.
pub fn run_guardian_beam_test(
    server: &Arc<Server>,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let player = world
        .get_player_by_name("TestBot1")
        .ok_or("Could not find TestBot1 for the guardian test")?;
    let bystander = world.get_player_by_name("TestBot2");
    let bystander_gamemode = bystander.as_ref().map(|other| other.gamemode.load());
    if let Some(other) = &bystander {
        other.set_gamemode(GameMode::Creative);
    }
    let origin = player.get_entity().block_pos.load();
    super::wait_for_neighbour_chunks(server, &world, origin)?;
    // A walled stone pen: the player at one end, the guardian at the other, nothing between.
    let mut previous = Vec::new();
    for dx in -2..=9i32 {
        for dz in -3..=3i32 {
            for dy in -1..=3 {
                let pos = origin.offset(Vector3::new(dx, dy, dz));
                let wall = dx == -2 || dx == 9 || dz.abs() == 3;
                let block = if dy == -1 || wall {
                    &Block::STONE
                } else {
                    &Block::AIR
                };
                previous.push((pos, world.get_block_state_id(&pos)));
                world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
            }
        }
    }

    let guardian = ElderGuardianEntity::new(Entity::new(
        world.clone(),
        origin.to_f64().add_raw(6.5, 0.0, 0.5),
        &EntityType::ELDER_GUARDIAN,
    ));
    if !world.spawn_entity(guardian.clone()) {
        return Err("Could not spawn the test guardian".into());
    }
    player.set_gamemode(GameMode::Survival);
    let health_before = player.living_entity.health.load();

    let mut beam_on_player = false;
    let mut hurt_at = None;
    for tick in 0..400 {
        server.tick();
        beam_on_player |= guardian.as_guardian().is_some_and(
            pumpkin_core::entity::mob::guardian::GuardianData::has_active_attack_target,
        );
        if player.living_entity.health.load() < health_before {
            hurt_at = Some(tick);
            break;
        }
    }
    let guardian_pos = guardian.get_entity().pos.load();

    guardian.get_entity().remove();
    player.set_gamemode(GameMode::Creative);
    player.living_entity.set_health(health_before);
    player.remove_effect(&StatusEffect::MINING_FATIGUE);
    if let (Some(other), Some(gamemode)) = (&bystander, bystander_gamemode) {
        other.set_gamemode(gamemode);
    }
    for (pos, state) in previous {
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
    }
    // The beam needs ten ticks to lock on and sixty more to charge.
    if !beam_on_player || hurt_at.is_none_or(|tick| tick < 60) {
        return Err(format!(
            "Elder guardian facing a survival player: beam on the player={beam_on_player} (expected true), player hurt at tick {hurt_at:?} (expected after the beam charged, tick 60 or later); guardian ended at {guardian_pos:?}, player at {origin:?}"
        ));
    }

    summary_lines.push("[PASS] bot:elder_guardian_beam_hurts_player".into());
    Ok(())
}
