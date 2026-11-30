use std::sync::Arc;

use pumpkin_core::{
    entity::{Entity, EntityBase, mob::slime::SlimeEntity},
    server::Server,
    world::BlockFlags,
};
use pumpkin_data::{Block, dimension::Dimension, entity::EntityType};
use pumpkin_util::{GameMode, math::vector3::Vector3};

/// A slime hops up to a survival player standing west of it and hurts them on contact.
/// The player is off to the side on the x axis on purpose: a yaw mirrored on that axis
/// sends the slime into the far wall instead.
pub fn run_slime_chase_test(
    server: &Arc<Server>,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let player = world
        .get_player_by_name("TestBot1")
        .ok_or("Could not find TestBot1 for the slime test")?;
    let bystander = world.get_player_by_name("TestBot2");
    let bystander_gamemode = bystander.as_ref().map(|other| other.gamemode.load());
    if let Some(other) = &bystander {
        other.set_gamemode(GameMode::Creative);
    }
    let origin = player.get_entity().block_pos.load();
    super::wait_for_neighbour_chunks(server, &world, origin)?;
    // A walled stone pen: the player at the west end, the slime at the east end.
    let mut previous = Vec::new();
    for dx in -2..=9i32 {
        for dz in -3..=3i32 {
            for dy in -1..=4 {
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

    let start = origin.to_f64().add_raw(6.5, 0.0, 0.5);
    let slime = SlimeEntity::new(Entity::new(world.clone(), start, &EntityType::SLIME));
    slime.set_size(2, true);
    if !world.spawn_entity(slime.clone()) {
        return Err("Could not spawn the test slime".into());
    }
    player.set_gamemode(GameMode::Survival);
    let health_before = player.living_entity.health.load();

    let mut hurt_at = None;
    let mut closest = f64::MAX;
    for tick in 0..500 {
        server.tick();
        let offset = slime.get_entity().pos.load() - player.get_entity().pos.load();
        closest = closest.min(offset.x.hypot(offset.z));
        if player.living_entity.health.load() < health_before {
            hurt_at = Some(tick);
            break;
        }
    }
    let slime_pos = slime.get_entity().pos.load();

    slime.get_entity().remove();
    player.set_gamemode(GameMode::Creative);
    player.living_entity.set_health(health_before);
    if let (Some(other), Some(gamemode)) = (&bystander, bystander_gamemode) {
        other.set_gamemode(gamemode);
    }
    for (pos, state) in previous {
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
    }
    if hurt_at.is_none() {
        return Err(format!(
            "Slime of size 2 six blocks east of a survival player: player never hurt in 500 ticks (expected the slime to hop over and touch them); slime started at {start:?}, ended at {slime_pos:?}, came within {closest:.2} blocks of the player at {origin:?}"
        ));
    }

    summary_lines.push("[PASS] bot:slime_hops_to_player_and_hurts".into());
    Ok(())
}
